//! A prompt.
//!
//! The point is not that a kernel should have a command line. It is
//! that every measurement so far cost an edit, a rebuild, a copy to a
//! USB stick, a reboot and a photograph. A command that runs on demand
//! turns that loop from minutes into a keystroke, and everything after
//! this gets cheaper for it.

use alloc::string::String;
use alloc::vec::Vec;

const PROMPT: &str = "muninn> ";
const MAX: usize = 120;

pub struct Shell {
    line: String,
    /// What has been typed before, newest last.
    history: Vec<String>,
    /// How long a program the shell starts may run before the shell
    /// stops waiting for it, in seconds - set for each line of an
    /// autorun, and nothing at the prompt, where the person waiting can
    /// see for themselves and has another terminal to act from.
    limit: Option<u64>,
    /// Whether what is being run now is a line of a file of commands.
    in_script: bool,
}

/// How long an autorun line's program gets when the line does not say.
///
/// Two minutes: the slowest thing the laptop's autorun starts on purpose
/// is a program that shows a window for thirty seconds, and a program
/// that has said nothing for four times that is not going to.
const AUTORUN_LIMIT: u64 = 120;

/// How often the log is written to the stick while a program runs long.
/// A machine that freezes outright mid-program then still leaves every
/// line up to the last half minute.
const SAVE_EVERY_MS: u64 = 30_000;

/// How long a program runs before its processor profile is taken
/// (cpuprof.rs): past a game's loading, into its steady frames.
const PROFILE_AT_MS: u64 = 45_000;

/// What a command is given and what it may use.
pub struct Ctx<'a> {
    pub mapper: &'a mut x86_64::structures::paging::OffsetPageTable<'static>,
    pub frames: &'a mut crate::memory::GlobalFrames,
    pub cores: u32,
    /// A page for disk transfers, mapped once. Mapping it per command
    /// fails the second time, because the address is already taken —
    /// which is why `cat` worked exactly as often as it was the first
    /// disk command of a session.
    pub scratch: Option<(x86_64::VirtAddr, u64)>,
}

pub struct Command {
    pub name: &'static str,
    pub help: &'static str,
    pub run: fn(&[&str], &mut Ctx),
}

impl Shell {
    pub fn new() -> Self {
        Self { line: String::new(), history: Vec::new(), limit: None, in_script: false }
    }

    /// Runs until told to stop. Polls rather than waits on an interrupt,
    /// which is the same bargain the keyboard driver already made.
    pub fn run(&mut self, table: &[Command], ctx: &mut Ctx) {
        crate::i8042::drain();
        crate::blackbox::open();
        crate::watch::start();
        if self.autorun(table, ctx) {
            return;
        }
        self.run_at(table, ctx, 0);
    }

    /// The same prompt, bound to a terminal: input from that
    /// session's queue, echo through the calling thread's binding.
    /// The console is session 0; its input falls back to the
    /// hardware until the desktop routes keys.
    pub fn run_at(&mut self, table: &[Command], ctx: &mut Ctx,
                  session: usize) {
        crate::serial_print!("\n{}", PROMPT);
        // Green on the glass, plain down the wire: BOOT.LOG is
            // read by people and tools that do not want escapes in it.
            crate::terminal::print(
                format_args!("\x1b[92m{}\x1b[0m", PROMPT));

        loop {
            // Three sources behind terminal::key for the console -
            // serial, PS/2, USB - and the session queue for everyone
            // else. Asleep between polls rather than spinning: a
            // terminal that waits ought to cost nothing.
            let Some(ch) = crate::terminal::key(session) else {
                crate::thread::arm(crate::thread::Wait::Until(
                    crate::time::cycles() + crate::time::ms(4)));
                crate::thread::sleep();
                continue;
            };

            match ch {
                '\n' => {
                    crate::serial_println!("");
                    let line = core::mem::take(&mut self.line);
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        self.history.push(String::from(trimmed));
                        if self.dispatch(trimmed, table, ctx) {
                            return;
                        }
                    }
                    crate::serial_print!("{}", PROMPT);
                    // Green on the glass, plain down the wire: BOOT.LOG is
            // read by people and tools that do not want escapes in it.
            crate::terminal::print(
                format_args!("\x1b[92m{}\x1b[0m", PROMPT));
                }
                '\x1b' => {
                    crate::serial_println!("");
                    crate::serial_println!("  bye.");
                    return;
                }
                '\x08' => {
                    if self.line.pop().is_some() {
                        // Both outputs. The screen is the only one that
                        // exists on the machine this is for.
                        crate::terminal::backspace();
                    }
                }
                c if self.line.len() < MAX => {
                    self.line.push(c);
                    // Echo, because nothing else will. There is no line
                    // discipline underneath this.
                    crate::serial_print!("{}", c);
                    crate::terminal::print(format_args!("{}", c));
                }
                _ => {}
            }
        }
    }

    /// Returns true if the shell should exit.
    fn dispatch(&mut self, line: &str, table: &[Command], ctx: &mut Ctx) -> bool {
        // Into the transcript, because the prompt and the keystrokes
        // reach the screen and the serial port and neither of those is
        // what gets written to the disk. Without this a hardware
        // session reads back as a list of answers with the questions
        // missing.
        crate::serial_note!("{}{}", PROMPT, line);
        let parts: Vec<&str> = split_words(line);
        let Some(&name) = parts.first() else { return false };

        if name == "exit" || name == "quit" {
            return true;
        }
        if name == "help" || name == "?" {
            crate::serial_println!("  commands:");
            for c in table {
                crate::serial_println!("    {:<10} {}", c.name, c.help);
            }
            crate::serial_println!("    {:<10} {}", "script", "script <FILE> - run the commands in a file, a line each, as AUTORUN.TXT is run at boot");
            crate::serial_println!("    {:<10} {}", "help", "this");
            crate::serial_println!("    {:<10} {}", "exit", "leave the shell");
            return false;
        }
        // A file of commands, as the boot runs AUTORUN.TXT: so that what a
        // boot is to do after something only a person may say - `settle`
        // is one - is one word to type and not forty lines.
        if name == "script" {
            return match parts.get(1) {
                Some(file) if !file.eq_ignore_ascii_case("AUTORUN.TXT") || !self.in_script => {
                    let file = String::from(*file);
                    self.run_lines(&file, table, ctx)
                }
                Some(_) => {
                    crate::println!("  a script does not run itself");
                    false
                }
                None => {
                    crate::println!("  script <FILE>");
                    false
                }
            };
        }
        if name == "history" {
            for (i, h) in self.history.iter().enumerate() {
                crate::serial_println!("    {:>3}  {}", i + 1, h);
            }
            return false;
        }

        match table.iter().find(|c| c.name == name) {
            Some(c) => (c.run)(&parts[1..], ctx),
            // Not a built-in, so look for a program of that name.
            //
            // This is the line that makes it a shell rather than a menu.
            // Everything it needs arrived today - a loader that can be
            // asked from outside the kernel's own startup, directories
            // to look in, a command line to hand over - and before any of
            // that the only answer possible was "no such command",
            // however much the program sitting on the disk might have
            // disagreed.
            None => {
                if !run_program(line, name, ctx, self.limit) {
                    crate::serial_println!("  no such command or program: {}. try help.", name);
                }
            }
        }
        false
    }
}

/// Parses a number, accepting 0x for hex because half of what gets
/// typed at a kernel prompt is an address.
impl Shell {
    /// Run a list of commands from the volume before the prompt opens.
    ///
    /// A boot of the machine this is really for costs a reboot and a
    /// walk back to the desk, and for most of a night that bought one
    /// command's worth of answer each time. It does not have to: the
    /// expensive part is the trip, not the typing, so a trip should be
    /// able to carry a whole experiment.
    ///
    /// `AUTORUN.TXT` in the root of any mounted volume, one command per
    /// line. Blank lines and lines beginning with `#` are ignored, and
    /// each command is echoed with the prompt in front of it so the
    /// boot log reads exactly like a session somebody sat and typed.
    /// A command that ends the shell ends the run, which is how a
    /// script finishes with `poweroff` and the machine puts itself
    /// away.
    ///
    /// A program an autorun line starts gets two minutes. A line can say
    /// otherwise by beginning with `limit <seconds>`:
    ///
    /// ```text
    /// limit 300 D3DTEST.EXE
    /// ```
    ///
    /// While it runs the log is written to the stick every thirty
    /// seconds. If it is still running at its limit, the shell says so,
    /// reports where every one of its threads is (`hang` at the prompt
    /// prints the same report), writes the log, stops the program and
    /// goes on to the next line. Before this an autorun waited on each
    /// program for ever and wrote the log only once every line had
    /// finished - so the one boot where Direct3D's test hung left a log
    /// that ended well before it, and said nothing about where.
    ///
    /// Only programs are timed. A built-in command runs to its end as it
    /// always did; the kernel's own commands each bound their own waits.
    ///
    /// Returns whether the shell should stop rather than open a prompt.
    fn autorun(&mut self, table: &[Command], ctx: &mut Ctx) -> bool {
        // The stick is where AUTORUN.TXT lives. If the boot's look at the
        // ports missed it - a USB 3 link still training, a stick put back
        // in - it is looked for again, for a while, before giving up on
        // the autorun: a bare prompt with nothing saved is the worst way
        // a boot can end.
        if !crate::vfs::volumes().iter().any(|(_, internal)| !internal) {
            crate::println!("  no usb disk mounted yet - watching the ports for up to {} s", STICK_WAIT_MS / 1000);
            let began = crate::time::cycles();
            loop {
                crate::usb::rescan();
                if crate::vfs::mount_new_sticks() > 0 {
                    break;
                }
                if crate::time::ms_since(began) >= STICK_WAIT_MS {
                    crate::println!("  no usb disk came - `usb rescan` looks again by hand");
                    break;
                }
                let pause = crate::time::cycles();
                while crate::time::ms_since(pause) < 100 {
                    crate::thread::yield_now();
                }
            }
        }
        self.run_lines("AUTORUN.TXT", table, ctx)
    }

    /// The commands in a file, a line each: `autorun`'s, and `script`'s.
    fn run_lines(&mut self, file: &str, table: &[Command], ctx: &mut Ctx) -> bool {
        let Some(bytes) = crate::vfs::read(file) else {
            if file != "AUTORUN.TXT" {
                crate::println!("  no {} on any volume", file);
            }
            return false;
        };
        let Ok(text) = core::str::from_utf8(&bytes) else {
            crate::println!("  {} is not text, so it was not run.", file);
            return false;
        };
        // One inside another is run; one that names itself would never end.
        let was = core::mem::replace(&mut self.in_script, true);
        let stop = self.run_text(file, text, table, ctx);
        self.in_script = was;
        stop
    }

    fn run_text(&mut self, file: &str, text: &str, table: &[Command], ctx: &mut Ctx) -> bool {

        let lines: alloc::vec::Vec<&str> = text
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        if lines.is_empty() {
            return false;
        }
        crate::serial_println!("");
        crate::println!("  {}: {} command(s)", file, lines.len());

        for line in lines {
            crate::serial_println!("");
            crate::serial_print!("{}", PROMPT);
            crate::serial_println!("{}", line);
            crate::screen::_print(format_args!("\n{}{}\n", PROMPT, line));
            self.history.push(String::from(line));
            let (offline_first, line) = take_offline(line);
            let (limit, line) = match take_limit(line) {
                Ok(split) => split,
                Err(why) => {
                    crate::serial_println!("  {} - the line was not run", why);
                    continue;
                }
            };
            let (offline_after, line) = take_offline(line);
            let offline = offline_first || offline_after;
            if offline {
                crate::serial_println!("  offline: no socket or name lookup for this program or any it starts");
            }
            let began = crate::serial::uptime_tenths();
            self.limit = Some(limit);
            let spawn = offline.then(crate::process::OfflineSpawn::begin);
            let stop = self.dispatch(line, table, ctx);
            drop(spawn);
            self.limit = None;
            if stop {
                return true;
            }
            let took = crate::serial::uptime_tenths() - began;
            crate::log_println!("  ({} took {}.{} s; {}.{} s since power on)",
                                line, took / 10, took % 10,
                                crate::serial::uptime_tenths() / 10,
                                crate::serial::uptime_tenths() % 10);
        }
        // Written now, so a session that ends in a freeze still leaves
        // everything the boot did on the stick.
        crate::serial::save_now(if file == "AUTORUN.TXT" { "after AUTORUN" } else { "after a script" });
        false
    }
}

/// How long the autorun waits for a USB disk the boot's scan missed.
const STICK_WAIT_MS: u64 = 10_000;

/// Whether an autorun line begins with `offline`, and the rest of it.
/// `offline` may come before or after a `limit`.
///
/// A program on such a line, and every program it starts, can make no
/// socket and resolve no name: its network calls fail the way they do
/// on a machine with no network. For a program whose servers' owners
/// have not agreed to a client on this system talking to them.
fn take_offline(line: &str) -> (bool, &str) {
    match line.strip_prefix("offline ") {
        Some(rest) => (true, rest.trim_start()),
        None => (false, line),
    }
}

/// An autorun line's own limit, if it begins with one, and the rest of
/// the line. `limit 300 D3DTEST.EXE` is three hundred seconds for
/// D3DTEST; a line without the word gets the default. A `limit` that is
/// not followed by a number of seconds and a command is a mistake in the
/// file, and is said to be rather than run as a command called `limit`.
fn take_limit(line: &str) -> Result<(u64, &str), &'static str> {
    let Some(rest) = line.strip_prefix("limit ") else {
        return Ok((AUTORUN_LIMIT, line));
    };
    let rest = rest.trim_start();
    let (seconds, command) = rest.split_once(char::is_whitespace)
        .ok_or("`limit` needs seconds and a command after it")?;
    let seconds: u64 = seconds.parse()
        .map_err(|_| "`limit` needs a whole number of seconds")?;
    if seconds == 0 {
        return Err("`limit 0` would stop the program before it started");
    }
    Ok((seconds, command.trim()))
}

pub fn number(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix("0x") {
        u64::from_str_radix(h, 16).ok()
    } else {
        s.parse().ok()
    }
}

/// Finds a program by name and runs it, with the whole line as its
/// command line. Returns whether anything was found to run.
///
/// `.EXE` is appended when the name has no extension, because typing
/// `args` and meaning `ARGS.EXE` is what everybody expects and spelling
/// out the extension every time is what nobody does. The bare name is
/// tried first, so a file that really is called `args` still wins.
///
/// The shell waits. A prompt that came back before the program finished
/// would interleave two programs' output on one screen and leave the
/// user typing into whichever read first - and there is nothing here yet
/// that could sort that out.
///
/// Unless there is a `limit`, which the autorun sets: then the program is
/// started on a thread of its own rather than this one, and the shell
/// watches it - see `watch` - so a program that never ends cannot take
/// the rest of the autorun with it.
fn run_program(line: &str, name: &str, ctx: &mut Ctx, limit: Option<u64>) -> bool {
    let candidates: [alloc::string::String; 2] = [
        alloc::string::String::from(name),
        alloc::format!("{}.EXE", name),
    ];
    for candidate in candidates.iter() {
        // Opened, not read, as the loader does (`user::spawn_process_on`):
        // a program can be larger than the heap has room for.
        let Some(source) = crate::image::Source::open(candidate) else { continue };

        // Which loader, from what the file is rather than what it is
        // called. A name is not evidence.
        let mut magic = [0u8; 4];
        if crate::pe::Bytes::read(&source, 0, &mut magic) && crate::elf::looks_like_elf(&magic) {
            drop(source);
            if let Some(seconds) = limit {
                start_and_watch(candidate, line, seconds);
                return true;
            }
            let Some(bytes) = crate::vfs::read(candidate) else {
                crate::serial_println!("  {} could not be read", candidate);
                return true;
            };
            let image = match crate::elf::parse(&bytes) {
                Ok(i) => i,
                Err(why) => {
                    crate::serial_println!("  {} refused: {}", candidate, why.why());
                    return true;
                }
            };
            let phys = crate::memory::phys_offset();
            match crate::user::prepare_elf(phys, ctx.frames, &image, &bytes) {
                Some(p) => {
                    let status = unsafe { crate::user::run_prepared(p) };
                    unsafe { crate::user::release(p, ctx.frames) };
                    report(candidate, status);
                }
                None => crate::serial_println!("  {} could not be laid out", candidate),
            }
            return true;
        }

        if !crate::win32::load() {
            crate::serial_println!("  no kernel32 shim - a windows program cannot start");
            return true;
        }
        // The reason, not just the refusal. "Not a program this loader
        // will take" is the least useful sentence available about a
        // program that was downloaded rather than written here - the
        // whole point of running one is to find out what is missing.
        let image = match crate::pe::parse(&source) {
            Ok(i) => i,
            Err(why) => {
                crate::serial_println!("  {} refused: {}", candidate, why.why());
                return true;
            }
        };
        if image.is_dll {
            crate::serial_println!("  {} is a library, not a program", candidate);
            return true;
        }
        // A program that puts up windows gets them as panes on the
        // desktop and runs on its own; the prompt comes straight back,
        // as it does when a Windows shell starts a GUI program. On the
        // bare console there is nowhere else for it to be, so it has
        // the screen until it ends, as before.
        if let Some(seconds) = limit {
            drop(source);
            start_and_watch(candidate, line, seconds);
            return true;
        }
        if image.subsystem == crate::pe::SUBSYSTEM_WINDOWS
            && crate::commands::desktop_routes_input()
        {
            // Saved before it starts: if what follows freezes the
            // machine, the log still says what was started and why.
            crate::serial::save_now("before starting a windowed program");
            match unsafe { crate::user::spawn_process(candidate, line) } {
                Some(_) => crate::serial_println!(
                    "  {} is running in its own window - the prompt is yours. \
                     `close` asks the top window to close.", candidate),
                None => crate::serial_println!("  {} could not be started", candidate),
            }
            return true;
        }
        let phys = crate::memory::phys_offset();
        let status = crate::user::run_pe_with(phys, ctx.frames, &image, &source, line);
        report(candidate, status);
        return true;
    }
    false
}

fn report(name: &str, status: Option<u64>) {
    match status {
        Some(crate::user::KILLED) => crate::serial_println!("  {} was stopped", name),
        Some(code) => crate::serial_println!("  {} exited with {}", name, code),
        None => crate::serial_println!("  {} did not finish", name),
    }
}

/// Starts a program on a thread of its own and watches it.
fn start_and_watch(name: &str, line: &str, seconds: u64) {
    // Saved before it starts, as for a windowed program: if what
    // follows freezes the machine, the log still says what was started.
    crate::serial::save_now("before starting a program");
    match unsafe { crate::user::spawn_process_here(name, line) } {
        Some(thread) => {
            let status = watch(name, thread, seconds);
            report(name, status);
        }
        None => crate::serial_println!("  {} could not be started", name),
    }
}

/// Waits for a program the shell started, for at most `seconds`.
///
/// Returns what it exited with, or nothing if it is still there.
///
/// Waiting here rather than on the program's own thread is the point:
/// the shell's thread stays the shell's, so it can notice the time.
/// While it waits it writes the log every thirty seconds. At the limit
/// it reports where every thread of the program is, writes the log,
/// and ends the program - every thread of it, and everything its exit
/// would have released.
///
/// The log is written through `last_words_now`, which never waits for
/// a lock: a stuck program may be stuck holding the disk, and a shell
/// that waited for it would be stuck with it.
fn watch(name: &str, thread: crate::thread::Handle, seconds: u64) -> Option<u64> {
    let began = crate::time::cycles();
    let mut next_save = SAVE_EVERY_MS;
    let mut profile: Option<crate::cpuprof::Profile> = None;
    let mut profiled = false;
    loop {
        if crate::thread::finished(thread) {
            return Some(crate::thread::status(thread));
        }
        let step = if profile.is_some() { crate::cpuprof::EVERY_MS } else { 50 };
        crate::thread::arm(crate::thread::Wait::Until(
            crate::time::cycles() + crate::time::ms(step)));
        crate::thread::sleep();
        crate::thread::disarm();
        // A picture of the screen a present copied, written here and not
        // in the present (shots.rs).
        crate::shots::save_pending();
        let ran = crate::time::ms_since(began);
        if ran >= seconds * 1000 {
            break;
        }
        // Once, a program that runs this long: where its processor time
        // goes, thread by thread.
        if !profiled && ran >= PROFILE_AT_MS {
            let pr = profile.get_or_insert_with(crate::cpuprof::Profile::new);
            crate::process::with_running(thread, |p| pr.sample(p));
            if pr.taken() >= crate::cpuprof::SAMPLES {
                crate::process::with_running(thread, |p| pr.report(p));
                profile = None;
                profiled = true;
            }
        }
        if ran >= next_save {
            next_save += SAVE_EVERY_MS;
            crate::log_println!("  {} is still running, {} s in", name, ran / 1000);
            let _ = crate::serial::last_words_now("a program is running long");
        }
    }

    crate::serial_println!("");
    if crate::commands::presenting() {
        // Not stuck: its frames are coming. Where its threads are says
        // nothing then, and saying it and saving it took three seconds of
        // the core its main thread is on - the picture stood still, then
        // ran on for a moment before the window closed (2026-12-28).
        crate::serial_println!("  {} is still drawing after {} s, and its time is up", name, seconds);
    } else {
        crate::serial_println!("  {} is still running after {} s. Where it is:", name, seconds);
        let reported = crate::process::with_running(thread, |p| {
            crate::hang::report(p);
            p.id
        });
        if reported.is_none() && crate::thread::finished(thread) {
            // It ended in the moment between the last look and this one.
            return Some(crate::thread::status(thread));
        }
        save_soon("a program stopped answering");
    }

    // Stopped: every thread leaves at its next way back to ring 3, the
    // thread that started it frees what it held, and that thread
    // finishing is the sign it is all done.
    crate::process::with_running(thread, |p| p.end(crate::user::KILLED));
    let stopping = crate::time::cycles();
    while !crate::thread::finished(thread) {
        if crate::time::ms_since(stopping) > 5000 {
            crate::serial_println!("  {} did not stop within five seconds of being told; \
                                    it is left running, and the autorun goes on without it",
                                   name);
            save_soon("a program would not stop");
            return None;
        }
        crate::thread::arm(crate::thread::Wait::Until(
            crate::time::cycles() + crate::time::ms(10)));
        crate::thread::sleep();
        crate::thread::disarm();
    }
    // Said as it is: a thread of it that had not left keeps its files and
    // windows held until it has, and the log says when that is.
    if crate::user::late() == 0 {
        crate::serial_println!("  {} is stopped, and everything it held is released", name);
    } else {
        crate::serial_println!("  {} is stopped; a thread of it had not left yet, and what it held \
                                is released when it has", name);
    }
    save_soon("a program was stopped");
    Some(crate::thread::status(thread))
}

/// The log to the stick now, through locks that are free - tried for a
/// second if the disk is busy, then given up on until the next save.
fn save_soon(why: &str) {
    for _ in 0..20 {
        if crate::serial::last_words_now(why) {
            return;
        }
        crate::thread::arm(crate::thread::Wait::Until(
            crate::time::cycles() + crate::time::ms(50)));
        crate::thread::sleep();
        crate::thread::disarm();
    }
}

/// Splits a line into words, keeping a quoted run together.
///
/// `split_whitespace` was enough until a command needed an argument with
/// a space in it - `run BUSYBOX6.EXE ash -c "for i in 1 2 3; do echo $i;
/// done"` is one word to the program and six to anything that splits on
/// spaces. Without this there was no way to hand a shell a script from
/// this prompt at all.
///
/// Single and double quotes both group and neither is interpreted
/// inside the other, which is the simple half of what a real shell does.
/// There is no escaping: a quote cannot appear inside a quoted word.
/// Said plainly rather than half-implemented, because a backslash rule
/// that only sometimes works is worse than none.
fn split_words(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            out.push(&line[start..i]);
            // Past the closing quote, or past the end if there was none -
            // an unterminated quote takes the rest of the line, which is
            // the least surprising thing to do with a typo.
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        out.push(&line[start..i]);
    }
    out
}
