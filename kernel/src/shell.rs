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
}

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
        Self { line: String::new(), history: Vec::new() }
    }

    /// Runs until told to stop. Polls rather than waits on an interrupt,
    /// which is the same bargain the keyboard driver already made.
    pub fn run(&mut self, table: &[Command], ctx: &mut Ctx) {
        crate::i8042::drain();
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
            crate::serial_println!("    {:<10} {}", "help", "this");
            crate::serial_println!("    {:<10} {}", "exit", "leave the shell");
            return false;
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
                if !run_program(line, name, ctx) {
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
    /// Returns whether the shell should stop rather than open a prompt.
    fn autorun(&mut self, table: &[Command], ctx: &mut Ctx) -> bool {
        let Some(bytes) = crate::vfs::read("AUTORUN.TXT") else {
            return false;
        };
        let Ok(text) = core::str::from_utf8(&bytes) else {
            crate::println!("  AUTORUN.TXT is not text, so it was not run.");
            return false;
        };

        let lines: alloc::vec::Vec<&str> = text
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        if lines.is_empty() {
            return false;
        }
        crate::serial_println!("");
        crate::println!("  AUTORUN.TXT: {} command(s)", lines.len());

        for line in lines {
            crate::serial_println!("");
            crate::serial_print!("{}", PROMPT);
            crate::serial_println!("{}", line);
            crate::screen::_print(format_args!("\n{}{}\n", PROMPT, line));
            self.history.push(String::from(line));
            let began = crate::serial::uptime_tenths();
            if self.dispatch(line, table, ctx) {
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
        crate::serial::save_now("after AUTORUN");
        false
    }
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
fn run_program(line: &str, name: &str, ctx: &mut Ctx) -> bool {
    let candidates: [alloc::string::String; 2] = [
        alloc::string::String::from(name),
        alloc::format!("{}.EXE", name),
    ];
    for candidate in candidates.iter() {
        let Some(bytes) = crate::vfs::read(candidate) else { continue };

        // Which loader, from what the file is rather than what it is
        // called. A name is not evidence.
        if crate::elf::looks_like_elf(&bytes) {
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
        let image = match crate::pe::parse(&bytes) {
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
        if image.subsystem == crate::pe::SUBSYSTEM_WINDOWS
            && crate::commands::desktop_routes_input()
        {
            // Saved before it starts: if what follows freezes the
            // machine, the log still says what was started and why.
            crate::serial::save_now("before starting a windowed program");
            crate::serial::keep_log_saved();
            match unsafe { crate::user::spawn_process(candidate, line) } {
                Some(_) => crate::serial_println!(
                    "  {} is running in its own window - the prompt is yours. \
                     `close` asks the top window to close.", candidate),
                None => crate::serial_println!("  {} could not be started", candidate),
            }
            return true;
        }
        let phys = crate::memory::phys_offset();
        let status = crate::user::run_pe_with(phys, ctx.frames, &image, &bytes, line);
        report(candidate, status);
        return true;
    }
    false
}

fn report(name: &str, status: Option<u64>) {
    match status {
        Some(code) => crate::serial_println!("  {} exited with {}", name, code),
        None => crate::serial_println!("  {} did not finish", name),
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
