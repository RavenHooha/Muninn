//! What the prompt can do.
//!
//! Each of these was an edit-rebuild-reboot cycle an hour ago.

use crate::shell::{number, Command, Ctx};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

pub const TABLE: &[Command] = &[
    Command { name: "mem", help: "memory and the heap", run: mem },
    Command { name: "bench", help: "bench - what the kernel's own small acts cost here, in cycles: an allocation, a lock", run: bench_cmd },
    Command { name: "cpus", help: "cores, and who holds them", run: cpus },
    Command { name: "lease", help: "lease <cores> [ways] [quiet]", run: lease_cmd },
    Command { name: "free", help: "release every lease", run: free_cmd },
    Command { name: "chase", help: "chase <KiB> - latency of a working set", run: chase },
    Command { name: "contend", help: "contend <KiB> - the same, with neighbours", run: contend },
    Command { name: "ls", help: "ls [path] - list a directory, or every root", run: ls },
    Command { name: "mkdir", help: "mkdir <name> - make a directory", run: mkdir },
    Command { name: "rm", help: "rm <name> - delete a file or empty directory", run: rm },
    Command { name: "mv", help: "mv <name> <newname> - rename within a directory", run: mv },
    Command { name: "append", help: "append <name> <text> - add a line to a file", run: append },
    Command { name: "cat", help: "cat <name> - print a file", run: cat_cmd },
    Command { name: "run", help: "run <NAME.EXE> [args] - start a program", run: run_cmd },
    Command { name: "disk", help: "the controller and its geometry", run: disk },
    Command { name: "windows", help: "the Windows drive: label, serial, state, and hashes to compare on Windows", run: windows_drive },
    Command { name: "uptime", help: "how long since boot", run: uptime },
    Command { name: "write", help: "write <NAME.EXT> <text> - make a file", run: write_cmd },
    Command { name: "report", help: "write the verdict to VERDICT.TXT", run: report },
    Command { name: "usb", help: "usb [rescan] - the usb bus, port by port; rescan looks again and mounts a late stick", run: usb },
    Command { name: "input", help: "every bus a keyboard can be on", run: input },
    Command { name: "verdict", help: "write VERDICT.TXT to the stick again", run: verdict },
    Command { name: "keys", help: "dump raw keyboard reports for 10 seconds", run: keys },
    Command { name: "mouse", help: "watch the mouse move for 5 seconds", run: mouse },
    Command { name: "ui", help: "watch the machine - escape returns", run: ui },
    Command { name: "diag", help: "the hardware dump again, a page at a time", run: diag },
    Command { name: "trace", help: "trace [n] - the last n events, oldest first", run: trace },
    Command { name: "box", help: "box - the black box: whether there is one, and what it costs", run: box_cmd },
    Command { name: "watch", help: "watch [clear] - how long each core has been silent, and what has waited for which lock", run: watch_cmd },
    Command { name: "sync", help: "sync - puts everything written so far on the sticks, and says what of them is in memory", run: sync_cmd },
    Command { name: "libs", help: "libs - how much of the libraries is in memory once for every program", run: libs_cmd },
    Command { name: "crash", help: "crash <pf|gp|ud|div|panic|freeze> - go down on purpose", run: crash },
    Command { name: "ps2", help: "ps2 [seconds] - does the legacy port deliver keys", run: ps2 },
    Command { name: "reg", help: "reg <path> [: <name> [= <text>]] - the registry", run: reg_cmd },
    Command { name: "net", help: "the card, the link and the addresses", run: net_cmd },
    Command { name: "nic", help: "the card's registers and rings, and a test frame", run: nic_cmd },
    Command { name: "dhcp", help: "ask the network for an address again", run: dhcp_cmd },
    Command { name: "ping", help: "ping <address> - or the gateway if none given", run: ping_cmd },
    Command { name: "dns", help: "dns <name> - look a name up", run: dns_cmd },
    Command { name: "fetch", help: "fetch <name> - get a page over TCP", run: fetch_cmd },
    Command { name: "https", help: "https <name> - get a page over TLS", run: https_cmd },
    Command { name: "roots", help: "roots [word] - the certificate authorities this machine trusts", run: roots_cmd },
    Command { name: "date", help: "what the battery-backed clock says", run: date_cmd },
    Command { name: "acpi", help: "acpi [dump] - the firmware's tables, and write them out", run: acpi_cmd },
    Command { name: "aml", help: "aml [name | find <word> | read <name> | run <name> | trace <name>] - the firmware's bytecode", run: aml_cmd },
    Command { name: "gpu", help: "gpu [sweep | read <offset> | rom | gsp | intr | ask | memory | channel | compress [on | off] | power [auto | ceiling <1-5> | watch <seconds>] | display [ask | on | take | core | window | same | desktop | ours]] - what the graphics card says about itself; ask puts a question to the running firmware, memory tests the after-boot heap, channel builds a second channel, proves it and takes it down, compress says whether programs get compressed render targets, power says how fast the card runs and whether it slows down by itself with nothing to do", run: gpu_cmd },
    Command { name: "asus", help: "asus [list | names | read <id> | set <id> <value>] - the vendor interface, through WMNB", run: asus_cmd },
    Command { name: "own", help: "own [all | trip] - the kernel's own code against the copy kept of it: how much is watched and what was found changed; all compares everything now; trip changes one bit of a line nothing reads, for the watcher to find", run: own_cmd },
    Command { name: "arith", help: "arith [seconds | trip] - whether the processor multiplies right: the sum the mixer once got wrong, millions of times, with the cores asleep in between and not, with boost and without", run: arith_cmd },
    Command { name: "boost", help: "boost [auto | on | off | cap <MHz> | sweep <seconds>] - whether the processor may run above its rated clock, and how fast it runs; auto, as at boot, gives it up while the card is too hot; sweep tries a few limits under the next program that draws", run: boost_cmd },
    Command { name: "fan", help: "fan [auto | silent | balanced | turbo] - how hot the processor is and how fast the fans turn; with a mode, that curve of ASUS's until there is heavy work, and again after; auto, leave them to the controller", run: fan_cmd },
    Command { name: "idle", help: "idle [spin | halt | deep | measure] - what a core with nothing to do does; measure tries each and says the watts", run: idle_cmd },
    Command { name: "uefi", help: "uefi [dump | set <name> <hex> | name [guid]] - the firmware's own variables", run: uefi_cmd },
    Command { name: "wmi", help: "what the firmware offers through WMI, out of _WDG", run: wmi_cmd },
    Command { name: "hpet", help: "the high precision timer - found in bytecode, checked against the tsc", run: hpet_cmd },
    Command { name: "vbios", help: "vbios [save] - the graphics card's own ROM, through the method the platform provides", run: vbios_cmd },
    Command { name: "amd", help: "amd [sweep [step] | read <offset> | mem <address> | discover] - the integrated graphics, read-only", run: amd_cmd },
    Command { name: "audio", help: "audio [mixer | volume [0-100] | play [hz] [ms] [pin] | sweep | gpio <pin> [bits] | hdmi | why] - the codec's graph, and a tone out of it; why: all that is tried and said when no codec answers", run: audio_cmd },
    Command { name: "tlbcost", help: "what an address-space switch costs in cycles", run: tlbcost_cmd },
    Command { name: "ps", help: "every program running and every thread on every core, and the time it has held one", run: ps_cmd },
    Command { name: "hang", help: "hang <id | name> - where every thread of a running program is: its wait, its system call, its call stack", run: hang_cmd },
    Command { name: "kill", help: "kill <id | name> - stop a running program, every thread of it", run: kill_cmd },
    Command { name: "focus", help: "focus [name] - weight a program's threads for the core; alone, even-handed again", run: focus_cmd },
    Command { name: "log", help: "log [word] - page back through the boot, or just the lines holding a word", run: log_cmd },
    Command { name: "desktop", help: "how the resident desktop is doing - frames composed, and a live witness read off the glass", run: desktop_cmd },
    Command { name: "colours", help: "the sixteen colours a program can ask for, and what they look like here", run: colours_cmd },
    Command { name: "pane", help: "pane [new | close | list] - another view of this one console (sessions come later); drag the strip to move, the corner to resize", run: pane_cmd },
    Command { name: "close", help: "close - ask the program in the top window pane to close its window; asked again after 2 s untaken, it is ended", run: close_cmd },
    Command { name: "resize", help: "resize <w> <h> - ask the program in the top window to take this size, as dragging its pane's corner does", run: resize_cmd },
    Command { name: "checks", help: "checks - run the whole suite now, as a full boot does, and save the verdict", run: checks_cmd },
    Command { name: "sums", help: "sums <LIST> - read every file a list names and hold it to the list's sum for it (a line a file: CRC-32, length, path - as SYSTEM.MAN is)", run: sums_cmd },
    Command { name: "settle", help: "settle [over | state | bring] - make Muninn's partition of the internal disk a volume of its own and bring the system to it from the stick; over: even where it holds a volume of another kind, which is gone then; state: where it is and what is on it, and nothing done; bring: up to date from the stick now", run: settle_cmd },
    Command { name: "poweroff", help: "stop everything and turn the machine off", run: poweroff },
];

/// `sums <LIST>`: every file a list names, read whole and held to the
/// sum the list gives for it. The list is as `SYSTEM.MAN` is
/// (`sysman.rs`): a line a file, the CRC-32 of its bytes, its length, its
/// path. For files somebody else can read too - Windows, of the files on
/// its own drive that it keeps compressed - so that what is read here can
/// be held against what they read.
fn sums_cmd(args: &[&str], _: &mut Ctx) {
    let Some(list) = args.first() else {
        crate::println!("  sums <LIST>");
        return;
    };
    let Some(all) = crate::vfs::read(list).and_then(|text| crate::sysman::parse(&text)) else {
        crate::println!("  {} is not there, or is not a whole list", list);
        return;
    };
    let began = crate::time::cycles();
    // At most a megabyte at a time.
    let Some(mut buf) = crate::heap::filled(1 << 20, 0u8) else { return };
    let (mut same, mut bytes) = (0usize, 0u64);
    let mut wrong: Vec<alloc::string::String> = Vec::new();
    for c in all.iter() {
        let got = (|| {
            let h = crate::vfs::open(&c.path)?;
            let size = crate::vfs::size(h);
            let (mut at, mut sum) = (0u64, !0u32);
            while let Some(n) = crate::vfs::read_at(h, at, &mut buf).filter(|&n| n > 0) {
                sum = crate::journal::more(sum, &buf[..n]);
                at += n as u64;
            }
            crate::vfs::close(h);
            Some((size.unwrap_or(0), at, !sum))
        })();
        match got {
            Some((size, read, sum)) if size == c.size && read == c.size && sum == c.sum => {
                same += 1;
                bytes += read;
            }
            Some((size, read, sum)) => wrong.push(alloc::format!(
                "{}: {} bytes long and {} read, sum {:08x}; the list has {} bytes, sum {:08x}", c.path, size, read, sum, c.size, c.sum)),
            None => wrong.push(alloc::format!("{}: could not be opened", c.path)),
        }
    }
    for line in wrong.iter().take(12) {
        crate::println!("    {}", line);
    }
    crate::println!("  sums: {} of {} files are what {} says, {} KiB read in {} ms{}", same, all.len(), list, bytes >> 10,
        crate::time::ms_since(began), if wrong.is_empty() { "" } else { " - THE REST ARE NOT" });
}

/// `settle`: the one command that begins writing to the internal disk.
fn settle_cmd(args: &[&str], _: &mut Ctx) {
    match args {
        [] | ["over"] => match crate::settle::make(args == ["over"]) {
            Ok(done) => crate::println!("  {}", done),
            Err(why) => crate::println!("  {}", why),
        },
        ["state"] => crate::settle::say(),
        ["bring"] => crate::println!("  {}", crate::settle::bring()),
        _ => crate::println!("  settle, settle over, settle state or settle bring"),
    }
}

/// The palette, as a program would get it.
///
/// Here because a feature nobody can see is a feature nobody can
/// check: the console learned the escape sequences, and this is the
/// one place in the boot that uses them, so a glance says whether
/// they work.
fn colours_cmd(_: &[&str], _: &mut Ctx) {
    crate::println!("  the eight, then the eight bright:");
    for row in 0..2 {
        let mut line = ::alloc::string::String::from("  ");
        for i in 0..8 {
            let code = if row == 0 { 30 + i } else { 90 + i };
            line.push_str(&::alloc::format!(
                "\x1b[{}m  {:>3}  \x1b[0m", code, code));
        }
        crate::println!("{}", line);
    }
    crate::println!("  and on a background:");
    let mut line = ::alloc::string::String::from("  ");
    for i in 0..8 {
        line.push_str(&::alloc::format!(
            "\x1b[{};{}m {} \x1b[0m", 40 + i, 97, 40 + i));
    }
    crate::println!("{}", line);
}

/// Another view of the console, or one fewer.
///
/// Views, not sessions: every pane samples the same shadow and the
/// keyboard still feeds the one shell. Real second sessions are a
/// later rung; what this one buys is the window habit - move, size,
/// raise, close - on the compositor that already never stops.
/// The topmost pane that is a program's window, asked to close. The
/// program is told; whether it closes is up to it, as on Windows -
/// PuTTY's configuration box hears Cancel. There is no forcing yet: the
/// kernel cannot end another process.
fn checks_cmd(_: &[&str], _: &mut Ctx) {
    use core::sync::atomic::Ordering;
    if crate::FULL_CHECKS.load(Ordering::Relaxed) {
        crate::println!("  this boot already ran them - the verdict is above \
                         and in VERDICT.TXT. Running them again anyway.");
    }
    crate::run_checks();
}

fn close_cmd(_: &[&str], _: &mut Ctx) {
    let top = PANES.lock().iter().rev()
        .find(|p| p.session >= 10)
        .map(|p| p.session as usize - 10);
    match top {
        Some(k) => match crate::window::ask_close(k) {
            crate::window::Closing::Asked => crate::println!(
                "  asked the window on surface {} to close. If its program does not \
                 take that within {} s, `close` again ends it.", k,
                crate::window::UNANSWERED_MS / 1000),
            crate::window::Closing::StillAsked => crate::println!(
                "  the window on surface {} was asked a moment ago and has not taken \
                 it yet - `close` again after {} s ends its program.", k,
                crate::window::UNANSWERED_MS / 1000),
            crate::window::Closing::Ended(id, name) => crate::println!(
                "  {} (process {}) never took the close, so it is not reading its \
                 input: it is ended.", name, id),
            crate::window::Closing::Nothing => crate::println!(
                "  nothing is on surface {} any more.", k),
        },
        None => crate::println!("  no program has a window on the desktop."),
    }
}

/// What dragging a window pane's corner does, typed: the program is asked
/// to take the size and follows if it agrees.
fn resize_cmd(words: &[&str], _: &mut Ctx) {
    let size = match words {
        [w, h] => w.parse::<usize>().ok().zip(h.parse::<usize>().ok()),
        _ => None,
    };
    let Some((w, h)) = size.filter(|&(w, h)| (64..4096).contains(&w) && (32..4096).contains(&h)) else {
        crate::println!("  resize <width> <height>, from 64x32 up to 4095x4095.");
        return;
    };
    let top = PANES.lock().iter().rev()
        .find(|p| p.session >= 10)
        .map(|p| p.session as usize - 10);
    match top {
        Some(k) => {
            crate::window::ask_resize(k, w, h);
            crate::println!("  asked the window on surface {} to be {}x{}.", k, w, h);
        }
        None => crate::println!("  no program has a window to resize."),
    }
}

fn pane_cmd(words: &[&str], _: &mut Ctx) {
    use core::sync::atomic::Ordering;
    if !DESKTOP_RUN.load(Ordering::Acquire) {
        crate::println!("  no desktop is resident, so there is \
            nothing to open a pane on.");
        return;
    }
    match words.first().copied() {
        Some("new") => match open_session_pane() {
            Ok((sid, true)) => crate::println!("  session {}: its own shell, its own \
                text, on top and focused.", sid),
            Ok((sid, false)) => crate::println!("  session {} reattached, on top and \
                focused.", sid),
            Err(why) => crate::println!("  {}", why),
        },
        Some("close") => {
            let mut held = PANES.lock();
            if held.len() <= 1 {
                crate::println!("  the last pane stays - closing it \
                    would leave the console nowhere to be seen.");
                return;
            }
            if let Some(i) = front_index(&held) {
                held.remove(i);
            }
            drop(held);
            panes_bump();
            fit_panes();
            crate::println!("  the pane in front is closed.");
        }
        _ => {
            let held = PANES.lock();
            let front = front_index(&held);
            for (i, p) in held.iter().enumerate() {
                let kind = match p.session as usize {
                    0 => alloc::string::String::from("the console"),
                    n if n >= 10 =>
                        alloc::format!("window surface {}", n - 10),
                    n => alloc::format!("session {}", n),
                };
                crate::println!("  pane {}: {}, {}x{} at ({}, {}){}",
                    i, kind, p.w, p.h, p.x, p.y,
                    if front == Some(i) { " - focused" } else { "" });
            }
        }
    }
}

/// Splits the focused pane and puts the next free session in the new
/// half, on top and focused, starting its shell if it has never had one.
/// Returns the session and whether its shell is new.
///
/// What `pane new` does, and what the desktop does by itself when it
/// comes up - see `the_resident_desktop`.
fn open_session_pane() -> Result<(usize, bool), &'static str> {
    let mut held = PANES.lock();
    if held.len() >= PANES_MOST {
        return Err("every pane the desktop has room for is on the glass.");
    }
    // The next session that has a canvas and no pane on it.
    // A session once opened persists; a new pane on it is a
    // reattachment, text and all.
    let mut chosen = None;
    for sid in 1..=crate::terminal::EXTRA {
        if !crate::terminal::ready(sid - 1) {
            continue;
        }
        if held.iter().any(|p| p.session as usize == sid) {
            continue;
        }
        chosen = Some(sid);
        break;
    }
    let Some(sid) = chosen else {
        return Err("no session is free - every canvas is either on the glass \
                    already or was never carved this boot.");
    };
    // A split, not a cascade: the focused pane gives up half
    // its ground - side by side when it is wide, stacked
    // when it is tall - which is how a desktop of terminals
    // tiles itself.
    let Some(last) = front_index(&held) else {
        return Err("there is no pane to split.");
    };
    let top = held[last];
    let wide = top.w >= top.h * 13 / 10;
    if (wide && top.w / 2 - 20 < PANE_MIN_W)
        || (!wide && top.h / 2 - 24 < PANE_MIN_H)
    {
        return Err("the focused pane is too small to split; grow it first.");
    }
    let p = if wide {
        let lw = top.w / 2 - 20;
        held[last].w = lw;
        Pane::new(top.x + lw + 40, top.y, top.w - lw - 40, top.h, sid as u8)
    } else {
        let th = top.h / 2 - 24;
        held[last].h = th;
        Pane::new(top.x, top.y + th + 48, top.w, top.h - th - 48, sid as u8)
    };
    held.push(p);
    drop(held);
    panes_bump();
    fit_panes();
    if crate::terminal::live(sid - 1) {
        return Ok((sid, false));
    }
    crate::terminal::set_live(sid - 1);
    crate::thread::spawn_with("session", session_shell, sid as u64);
    Ok((sid, true))
}

/// A session's shell: the same prompt and the same table, bound to
/// its own canvas and its own key queue. It never exits - a session
/// outlives its panes, like the text it holds.
extern "C" fn session_shell() -> ! {
    let id = crate::thread::start_arg() as usize;
    crate::thread::set_terminal(id as u8);
    crate::println!("Muninn session {}. One machine, another \
        prompt.", id);
    let mut mapper = unsafe {
        crate::memory::page_table(crate::memory::phys_offset())
    };
    let mut frames = crate::memory::GlobalFrames;
    let mut ctx = crate::shell::Ctx {
        mapper: &mut mapper,
        frames: &mut frames,
        cores: crate::thread::cores_ready() as u32,
        scratch: None,
    };
    loop {
        let mut shell = crate::shell::Shell::new();
        shell.run_at(TABLE, &mut ctx, id);
        crate::println!("  a session has nowhere to exit to; its \
            prompt returns.");
    }
}

/// Asks the resident desktop to prove itself, from the outside.
///
/// Three facts, none taken on faith: the frame counter moved (the
/// thread is alive and composing), a red square blitted into the
/// console's shadow came back red off the presented glass at the
/// window arithmetic's coordinates (the whole pipeline is live), and
/// the wallpaper corner reads the gradient (the compositor is drawing
/// what it should). The square is erased by the next print's compose,
/// which is this command's own output - tidy by construction.
fn desktop_cmd(_: &[&str], _: &mut Ctx) {
    use core::sync::atomic::Ordering;

    if !DESKTOP_RUN.load(Ordering::Acquire) {
        crate::println!("  no desktop is resident.");
        return;
    }
    let Some((card, sc_pitch, con_h)) = ({
        let held = DESKTOP.lock();
        held.as_ref().and_then(|d| {
            let (_, pitch, _, _) = d.memory.scanout?;
            let (_, _, ch, _) = d.memory.console?;
            Some((crate::nvidia::Card { regs: d.card.regs,
                                        boot0: d.card.boot0 },
                  pitch, ch as i32))
        })
    }) else {
        crate::println!("  no desktop is resident.");
        return;
    };
    let nap = |ms: u64| {
        let until = crate::time::cycles() + crate::time::ms(ms);
        while crate::time::cycles() < until {
            crate::thread::arm(crate::thread::Wait::Until(until));
            crate::thread::sleep();
        }
    };

    let before = DESKTOP_FRAMES.load(Ordering::Acquire);
    // The topmost pane that shows the console, first: the square has to
    // go where that pane is looking. A pane shows the stretch of the
    // console that ends at the cursor (texel for pixel, bottom-anchored
    // to it), not the console's last row - the square used to go near
    // the last row, which at boot is below anything a pane shows, and
    // every boot this check read the dark pane behind it and said
    // "something above is not what it should be" about a desktop that
    // was drawing correctly.
    let Some(p) = PANES.lock().iter().rev().find(|p| p.session == 0).copied() else {
        crate::println!("  no pane shows the console; nothing to \
            witness through.");
        return;
    };
    if p.h < 300 {
        crate::println!("  the top pane is under 300 pixels tall - \
            too short to show the witness square. Make it taller and \
            run `desktop` again.");
        return;
    }
    // The same bottom the compositor crops to.
    let bottom = crate::screen::view_bottom()
        .map_or(con_h, |b| b as i32)
        .clamp(p.h, con_h.max(p.h));
    // The square goes into the shadow with nothing printed after it,
    // so nothing composes it away before the glass is read.
    let mut px = ::alloc::vec![0u8; 64 * 64 * 4];
    for c in px.chunks_exact_mut(4) {
        c.copy_from_slice(&[0, 0, 255, 255]);
    }
    if let Some(s) = crate::screen::SCREEN.lock().as_mut() {
        s.blit_bgra(100, (bottom - 292).max(0) as usize, 64, 64, &px);
    }
    nap(80);
    let after = DESKTOP_FRAMES.load(Ordering::Acquire);
    // The square's heart, 260 rows above the crop's bottom, which on the
    // glass is 260 rows above the pane's bottom edge.
    let (wx, wy) = ((p.x + 132) as u64, (p.y + p.h - 260).max(0) as u64);
    let witness = crate::gsp::regs::pramin::read(
        &card, presented_at() + wy * sc_pitch as u64 + wx * 4);
    let corner = crate::gsp::regs::pramin::read(
        &card, presented_at() + 16 * sc_pitch as u64 + 16 * 4);
    let close = |got: Option<u32>, want: u32| -> bool {
        let Some(got) = got else { return false };
        let d = |sh: u32| {
            ((got >> sh) & 0xff) as i32 - ((want >> sh) & 0xff) as i32
        };
        d(0).abs() <= 3 && d(8).abs() <= 3 && d(16).abs() <= 3
    };
    let composed = after > before;
    // Red, not an exact red: panes are drawn at 88% over the wallpaper
    // since the translucency, so what reaches the glass is the square
    // mixed with whatever is behind it. Plainly red is the question.
    let red_ok = witness.is_some_and(|w| {
        let (r, g, b) = ((w >> 16) & 0xff, (w >> 8) & 0xff, w & 0xff);
        r >= 0xC0 && g <= 0x50 && b <= 0x50
    });
    let corner_ok = close(corner,
                          DESKTOP_CORNER.load(Ordering::Acquire));
    crate::println!("  {} frame(s) composed, {} of them since a red \
        square went into the shadow just now; the square reads \
        {:#010x} off the glass, the wallpaper corner {:#010x}.",
        after, after - before, witness.unwrap_or(0),
        corner.unwrap_or(0));
    if composed && red_ok && corner_ok {
        crate::println!("  the desktop is resident and live.");
    } else {
        crate::println!("  something above is not what it should be.");
    }
    crate::check::record("the desktop stays resident",
        composed && red_ok && corner_ok,
        "a square blitted into the shadow mid-session reached the \
         glass through the window while the thread composed it");
}

/// Pages back through the boot transcript.
///
/// The screen has no memory of what left the top, and on a laptop there
/// is no serial port to have kept a second copy - so a measurement that
/// scrolled past had effectively not been reported. The transcript is
/// the same text the screen was shown, so this shows what was there
/// rather than a reconstruction of it.
fn log_cmd(words: &[&str], _: &mut Ctx) {
    let text = crate::pager::transcript();
    if text.is_empty() {
        crate::serial_println!("  nothing recorded - the transcript starts with the heap");
        return;
    }
    // With a word after it, show only the lines that contain it. For
    // finding one number in sixty thousand bytes.
    let wanted = words.first().copied().unwrap_or("");
    if wanted.is_empty() {
        crate::pager::show(&text);
        return;
    }
    let mut kept = alloc::string::String::new();
    let needle = wanted.to_ascii_lowercase();
    for line in text.lines() {
        if line.to_ascii_lowercase().contains(&needle) {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    if kept.is_empty() {
        crate::serial_println!("  nothing in the transcript matches \"{}\"", wanted);
        return;
    }
    crate::pager::show(&kept);
}

/// Measures what throwing away the cached translations costs.
///
/// Boot prints this once, and the screen has usually scrolled past it by
/// the time anybody wants to read it - there is no scrollback yet, so
/// the log on the stick is otherwise the only copy. Running it again
/// from the prompt costs nothing and gives a fresh set of numbers to
/// read at leisure.
fn tlbcost_cmd(_: &[&str], _: &mut Ctx) {
    crate::bench::flush_cost();
}

/// The threads on every core, and the time each has held one.
///
/// Measured, not sampled: the scheduler charges every switch to the
/// thread that spent the cycles, so these numbers are the ledger
/// itself. A `*` marks a weight above the default - the threads
/// `focus` is currently favouring.
fn ps_cmd(_: &[&str], _: &mut Ctx) {
    let programs = crate::process::live();
    if !programs.is_empty() {
        crate::println!("  id  threads  program");
        for (id, name, threads) in programs {
            crate::println!("  {:2}  {:7}  {}", id, threads, name);
        }
        crate::println!("");
    }
    let hz = crate::time::hz().max(1);
    crate::println!("  core slot  weight     held(ms)  thread");
    for (core, slot, name, weight, cycles, done) in crate::thread::roster() {
        if done {
            continue;
        }
        let ms = cycles / (hz / 1000).max(1);
        crate::println!("  {:4} {:4}  {:4}{}  {:11}  {}",
            core, slot, weight,
            if weight > 1 { "*" } else { " " }, ms, name);
    }
}

/// Where a running program is: every thread's wait, system call and
/// call stack. The report the autorun writes when a program runs past
/// its limit, on demand - from a second terminal, say, while the first
/// is held by the program in question.
fn hang_cmd(words: &[&str], _: &mut Ctx) {
    let Some(&which) = words.first() else {
        crate::println!("  hang <id | name> - `ps` lists the programs running.");
        return;
    };
    if crate::hang::report_named(which).is_none() {
        crate::println!("  no program running is called or numbered {}. `ps` lists them.",
                        which);
    }
}

/// Stops a running program: every thread leaves at its next way back
/// to ring 3, and whoever started it frees what it held, as its own
/// exit would have.
fn kill_cmd(words: &[&str], _: &mut Ctx) {
    let Some(&which) = words.first() else {
        crate::println!("  kill <id | name> - `ps` lists the programs running.");
        return;
    };
    match crate::process::with_live(which, |p| {
        p.end(crate::user::KILLED);
        (p.id, alloc::string::String::from(p.name()))
    }) {
        Some((id, name)) => {
            // Watched for a little while, so the answer is a fact rather
            // than a request.
            let began = crate::time::cycles();
            while crate::time::ms_since(began) < 3000 {
                if crate::process::with_live(&alloc::format!("{}", id), |_| ()).is_none() {
                    crate::println!("  {} (process {}) is stopped.", name, id);
                    return;
                }
                crate::thread::arm(crate::thread::Wait::Until(
                    crate::time::cycles() + crate::time::ms(20)));
                crate::thread::sleep();
                crate::thread::disarm();
            }
            crate::println!("  {} (process {}) was told to stop and is still there after \
                             three seconds - `hang {}` says where it is.", name, id, id);
        }
        None => crate::println!("  no program running is called or numbered {}. `ps` lists them.",
                                which),
    }
}

/// Declares what matters now.
///
/// `focus <name>` finds every live thread whose name contains the
/// word and weights it for the core - extra consecutive timer slices
/// while it has work, granted by the scheduler this kernel owns
/// rather than requested from someone else's. Everything else keeps
/// running, just less often. `focus` alone is even-handed again.
fn focus_cmd(words: &[&str], _: &mut Ctx) {
    match words.first() {
        None => {
            let n = crate::thread::set_weight("", 1);
            crate::println!("  even-handed again, across {} thread(s).", n);
        }
        Some(&word) => {
            // Everyone back to the default first, so two focuses in a
            // row do not leave the first one secretly favoured.
            crate::thread::set_weight("", 1);
            let n = crate::thread::set_weight(word, 8);
            if n == 0 {
                crate::println!("  nothing running has \"{}\" in its \
                    name. `ps` lists what there is.", word);
            } else {
                crate::println!("  focused on \"{}\": {} thread(s) \
                    weighted 8.", word, n);
            }
        }
    }
}

/// The firmware's own tables, listed and optionally written out.
///
/// Most of them are fixed formats this kernel already reads. The ones
/// that matter here are DSDT and SSDT, which are not data but bytecode -
/// the firmware's own procedures, including the ones that switch which
/// graphics adapter owns the panel and the ones that cut power to a
/// device. Calling any of those means executing that bytecode, and how
/// much of an interpreter that takes is a question the bytecode itself
/// answers. So it can be written to the stick and read somewhere with
/// room to think.
/// Reads the DSDT and the SSDTs and says what the namespace holds.
///
/// With a name, looks that one name up instead. Names are written as
/// the firmware writes them: `\\_SB.PCI0`, four characters a segment.
fn aml_cmd(words: &[&str], _: &mut Ctx) {
    let Some(rsdp) = crate::acpi::rsdp() else {
        crate::serial_println!("  the firmware gave no root pointer");
        return;
    };
    let before = crate::heap::room().0;
    let mut space = crate::aml::load_everything(crate::memory::phys_offset(), rsdp);
    let after = crate::heap::room().0;

    // `aml run <name>` executes one method, `aml trace <name>` does the
    // same and narrates it. Running firmware code is a real action - it
    // reads and writes the chipset - so it takes a word of its own
    // rather than happening because a name was typed.
    // A word that belongs to another command, caught before it gets
    // looked up as a name. `aml set dgpu 1` otherwise reports that a
    // name called "set" is missing, which is true and unhelpful.
    if let Some(&word) = words.first() {
        let elsewhere = match word {
            "set" => Some("asus set <device> <value>"),
            "list" | "names" => Some("asus"),
            "dump" => Some("uefi dump"),
            _ => None,
        };
        if let Some(there) = elsewhere {
            crate::println!("  `{}` is not an aml subcommand - you want `{}`", word, there);
            crate::println!("  aml takes: find, read, run, trace, or a name");
            return;
        }
    }

    // `aml find <word>` locates a name without being told where it
    // lives.
    //
    // Worth having on the machine rather than only in the harness,
    // because the thing you want to look at is usually known by its
    // name and not by its path - and a wrong guess at the path costs a
    // reboot. `\\_SB.ATKD.CUMA` was such a guess; the field is at the
    // root, `\\CUMA`, and finding that out took a trip to the laptop
    // and back.
    if words.first() == Some(&"find") {
        let Some(&word) = words.get(1) else {
            crate::serial_println!("  find what?");
            return;
        };
        // Matched on the last segment, and on any part of it, because
        // a name is four characters and the memorable part might be
        // either end of it. Trailing underscores are padding, not
        // part of the name.
        let want = word.trim_end_matches('_').to_ascii_uppercase();
        let mut found = 0;
        for i in 0..space.nodes.len() {
            let full = space.full_name(i);
            let leaf = full.rsplit('.').next().unwrap_or(&full)
                .trim_start_matches('\\')
                .trim_end_matches('_')
                .to_ascii_uppercase();
            if leaf.contains(&want) {
                crate::println!("  {}", space.describe(&full));
                found += 1;
                if found >= 60 {
                    crate::println!("  ... stopping at 60");
                    break;
                }
            }
        }
        if found == 0 {
            crate::println!("  nothing with {} in its name", word);
        }
        return;
    }

    // `aml read <name>` reads one field or value through the
    // interpreter. A field is not a method, so `run` cannot reach one,
    // and a field is exactly the thing worth looking at when a
    // method's answer depends on hardware - the question "what does
    // this firmware actually see right now" has no other answer.
    if words.first() == Some(&"read") {
        let Some(&name) = words.get(1) else {
            crate::serial_println!("  which name?");
            return;
        };
        let Some(node) = find_however_typed(&space, name) else {
            crate::serial_println!("  no such name: {}", name);
            crate::serial_println!("  `aml find {}` looks for it anywhere in the namespace",
                name.trim_start_matches('\\'));
            return;
        };
        let mut machine = crate::aml::Real::new(crate::memory::phys_offset());
        // Describe the node that was found, not the string that was
        // typed - otherwise a name resolved by case prints "missing"
        // on one line and its value on the next.
        let full = space.full_name(node);
        crate::println!("  {}", space.describe(&full));
        match space.read_node(node, &mut machine) {
            Ok(v) => {
                let n = space.as_int(&v);
                let mut text = alloc::string::String::new();
                space.show(&mut text, &v);
                crate::println!("  = {}   ({}, {:#x})", text, n, n);
            }
            Err(e) => crate::println!("  could not read it: {}", e.text()),
        }
        return;
    }

    if let Some(&"run") | Some(&"trace") = words.first() {
        let Some(&name) = words.get(1) else {
            crate::serial_println!("  which method?");
            return;
        };
        let mut space = space;
        let Some(node) = space.find(name) else {
            crate::serial_println!("  no such name: {}", name);
            return;
        };
        space.trace = words.first() == Some(&"trace");
        let mut machine = crate::aml::Real::new(crate::memory::phys_offset());
        match space.run_method(node, &[], &mut machine) {
            Ok(v) => {
                let mut text = alloc::string::String::new();
                space.show(&mut text, &v);
                crate::serial_println!("  {} returned {}", name, text);
            }
            Err(e) => crate::serial_println!("  {} stopped: {}", name, e.text()),
        }
        return;
    }

    // What this machine offers, which is the first thing worth knowing
    // and needs no code to be run to find out.
    if words.first() == Some(&"methods") {
        let filter = words.get(1).copied();
        let mut shown = 0;
        for i in 0..space.nodes.len() {
            let crate::aml::Kind::Method { args, from, to, .. } = space.nodes[i].kind else {
                continue;
            };
            let name = space.full_name(i);
            if let Some(word) = filter {
                if !name.contains(word) {
                    continue;
                }
            }
            crate::serial_println!("  {:<40} {} args, {} bytes", name, args, to - from);
            shown += 1;
        }
        crate::serial_println!("  {} methods", shown);
        return;
    }

    if let Some(&name) = words.first() {
        crate::serial_println!("  {}", space.describe(name));
        // The children too, since looking a device up and being told it
        // exists is less use than being told what it offers.
        if let Some(node) = space.find(name) {
            for &child in &space.nodes[node].children {
                let path = space.full_name(child);
                crate::serial_println!("    {}", space.describe(&path));
            }
        }
        return;
    }

    for line in space.report().lines() {
        crate::serial_println!("  {}", line);
    }
    crate::serial_println!("  namespace    {} KiB of heap", (before - after) / 1024);

    // The check. `_S5_` is read twice by two unrelated methods, and
    // they have to say the same thing.
    match (space.find("\\_S5_"), crate::acpi::power_off()) {
        (Some(node), Some(off)) => {
            let scraped = off.sleep_types();
            if let crate::aml::Kind::Named(crate::aml::Value::Package(p)) =
                &space.nodes[node].kind
            {
                let a = p.first().map(|v| v.as_int()).unwrap_or(0) as u16;
                let b = p.get(1).map(|v| v.as_int()).unwrap_or(0) as u16;
                if (a, b) == scraped {
                    crate::serial_println!(
                        "  _S5_         interpreter and byte scraper agree: {}, {}", a, b);
                } else {
                    crate::serial_println!(
                        "  _S5_         DISAGREE - walked {},{} but scraped {},{}",
                        a, b, scraped.0, scraped.1);
                }
            } else {
                crate::serial_println!("  _S5_         found, but not as a package");
            }
        }
        (None, Some(off)) => {
            let (a, b) = off.sleep_types();
            crate::serial_println!(
                "  _S5_         NOT in the namespace, though the scraper found {},{}", a, b);
        }
        _ => crate::serial_println!("  _S5_         nothing to compare against"),
    }
}

fn acpi_cmd(words: &[&str], _: &mut Ctx) {
    let Some(rsdp) = crate::acpi::rsdp() else {
        crate::serial_println!("  the firmware gave no root pointer");
        return;
    };
    let phys_offset = crate::memory::phys_offset();
    let tables = crate::acpi::tables(phys_offset, rsdp);
    if tables.is_empty() {
        crate::serial_println!("  no tables found");
        return;
    }

    let writing = words.first().copied() == Some("dump");
    let mut bytecode = 0usize;
    for (sig, at, len) in tables.iter() {
        let name = core::str::from_utf8(sig).unwrap_or("????");
        let interesting = sig == b"DSDT" || sig == b"SSDT";
        if interesting {
            bytecode += *len as usize;
        }
        crate::serial_println!("  {}  {:>7} bytes at {:#x}{}",
            name, len, at, if interesting { "   bytecode" } else { "" });

        if writing && interesting {
            // A name the filesystem accepts, numbered because a machine
            // has several SSDTs and they are all called SSDT.
            let mut file = alloc::string::String::new();
            for (n, _) in (0..64).enumerate() {
                let candidate = alloc::format!("{}{}.AML", name, n);
                if crate::vfs::stat(&candidate).is_none() {
                    file = candidate;
                    break;
                }
            }
            if file.is_empty() {
                continue;
            }
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (phys_offset + *at).as_ptr::<u8>(), *len as usize)
            };
            match crate::vfs::write(&file, bytes) {
                Some(on) => crate::serial_println!("      written to {} on {}", file, on),
                None => crate::serial_println!("      could not write {}", file),
            }
        }
    }
    crate::serial_println!("  {} table(s), {} KiB of it bytecode",
        tables.len(), bytecode / 1024);
    if !writing {
        crate::serial_println!("  `acpi dump` writes the bytecode out to be read elsewhere");
    }
}

/// What day it is, which is what a certificate's validity is measured
/// against.
fn date_cmd(_: &[&str], _: &mut Ctx) {
    match crate::clock::now() {
        Some(now) => {
            crate::serial_println!("  {}", crate::clock::text(now));
            crate::serial_println!("  {} seconds since 1970", now);
            crate::serial_println!("  read from the motherboard clock at boot and carried");
            crate::serial_println!("  forward on the cycle counter since. Whether that clock");
            crate::serial_println!("  is set to UTC or to local time is not something the");
            crate::serial_println!("  machine says, so this may be out by a time zone.");
        }
        None => {
            crate::serial_println!("  the clock could not be read at boot");
            crate::serial_println!("  certificate dates cannot be checked without it, so TLS");
            crate::serial_println!("  will refuse every connection rather than skip them");
        }
    }
}

/// The root store, which is the list of everybody who can vouch for a
/// name. Worth being able to read, since it is also the list of
/// everybody who could impersonate one.
fn roots_cmd(words: &[&str], _: &mut Ctx) {
    // Index nought. The shell hands a command `&parts[1..]`, so the
    // command's own name is already gone and the first argument is the
    // first element. This read index one, which meant the filter only
    // ever saw a *second* argument and `roots digicert` listed
    // everything - written, shipped, and never once typed.
    let argument = words.first().copied().unwrap_or("");
    let now = crate::clock::now();
    let wanted = argument.trim();
    let mut shown = 0usize;
    for root in crate::roots::ALL {
        if !wanted.is_empty()
            && !root.name.to_ascii_lowercase().contains(&wanted.to_ascii_lowercase())
        {
            continue;
        }
        shown += 1;
        let Some(parsed) = crate::x509::parse(root.der) else {
            crate::serial_println!("  {:<52} DID NOT PARSE", root.name);
            continue;
        };
        let key = match parsed.key_kind {
            crate::x509::KeyKind::Rsa => {
                // The modulus length, in bits, without building the key.
                let mut reader = crate::asn1::Reader::new(parsed.key);
                let bits = reader
                    .sequence()
                    .and_then(|mut pair| pair.expect(crate::asn1::INTEGER))
                    .and_then(crate::asn1::unsigned)
                    .map(|modulus| modulus.len() * 8)
                    .unwrap_or(0);
                alloc::format!("RSA {}", bits)
            }
            crate::x509::KeyKind::Ec(curve) => {
                alloc::format!("EC P-{}", curve.width() * 8)
            }
        };
        let state = match now {
            Some(now) if now > parsed.not_after => "EXPIRED",
            Some(now) if now < parsed.not_before => "not yet",
            Some(_) => "ok",
            None => "no clock",
        };
        crate::serial_println!("  {:<52} {:<9} to {}  {}", root.name, key,
            &crate::clock::text(parsed.not_after)[..10], state);
    }
    if wanted.is_empty() {
        crate::serial_println!("");
        crate::serial_println!("  {} roots. A chain that does not reach one of these is",
            crate::roots::ALL.len());
        crate::serial_println!("  refused, and the refusal says so rather than failing quietly.");
    } else if shown == 0 {
        crate::serial_println!("  nothing in the store matches \"{}\"", wanted);
    }
}

/// Turns the machine off, properly.
///
/// Holding the button cuts the power with everything still running.
/// This stops the controllers and the disk first and then asks the
/// firmware, which is what an operating system is supposed to do and
/// also removes a variable from a problem we have not solved.
pub(crate) fn poweroff(_: &[&str], ctx: &mut Ctx) {
    let Some(off) = crate::acpi::power_off() else {
        crate::serial_println!("  no acpi power-off method on this machine.");
        return;
    };
    // The log first, as it stands: if anything below hangs, this is
    // what is left (2026-12-23: a stuck firmware conversation held
    // poweroff, and the log of the run that caused it was never written).
    crate::serial::save_now("poweroff begins");
    // What was handed to the fans' controller outlives this kernel.
    {
        let _alone = crate::fan::writing();
        crate::fan::hand_back();
    }
    // The desktop next, while everything it needs still runs: the
    // compositor stops, the console takes the glass back, and the
    // account with the firmware is settled - all of it printed, so it
    // lands in the boot log written below.
    desktop_shutdown();
    crate::song::end();
    crate::sound::silence();
    // The registry, if anything changed it. Written here rather than on
    // every change: a program's startup can set a dozen values, and
    // writing the whole file a dozen times to a FAT volume costs more
    // than everything else that program does.
    if crate::registry::save() {
        crate::serial_println!("  registry written");
    }

    // The transcript again, now that it has everything typed at the
    // prompt in it as well. It was written once at the end of the
    // checks, which left out exactly the part somebody sits down and
    // types - on a machine with no serial port that is the half worth
    // reading.
    let log = crate::serial::log_text();
    if !log.is_empty() {
        match crate::vfs::write("BOOT.LOG", log.as_bytes()) {
            Some(on) => crate::serial_println!("  boot log saved to BOOT.LOG on {} ({} bytes)",
                                               on, log.len()),
            None => crate::serial_println!("  could not write BOOT.LOG"),
        }
    }
    crate::serial_println!("  stopping everything...");
    crate::blackbox::close();
    crate::quiesce();
    // The controller outlives this system: the next one finds the fans as
    // it would have.
    crate::fan::hand_back();
    crate::serial_println!("  off.");
    unsafe { off.now() }
}

/// Asks whether the legacy keyboard controller delivers anything.
///
/// Two windows: one that only enables the port, and if that is silent,
/// one after a full controller reset. Press keys during both.
fn ps2(args: &[&str], _: &mut Ctx) {
    let seconds = args.first().and_then(|a| number(a)).unwrap_or(8);
    crate::i8042::watch(seconds.clamp(1, 60));
}

fn box_cmd(_: &[&str], _: &mut Ctx) {
    let (there, writes, longest, written) = crate::blackbox::state();
    if !there {
        crate::serial_println!("  there is no black box: no stick, or it was taken out");
        return;
    }
    crate::serial_println!("  {} on the stick: {} KiB said, {} KiB of it there, in {} writes of {} ms at most",
        crate::blackbox::NAME, crate::blackbox::upto() / 1024, written / 1024, writes,
        crate::time::us_between(0, longest) / 1000);
}

fn sync_cmd(_: &[&str], _: &mut Ctx) {
    let began = crate::time::cycles();
    let owed = crate::stick::state().iter().map(|s| s.1).sum::<usize>();
    crate::vfs::sync();
    crate::serial_println!("  {} KiB written in {} ms", owed / 1024, crate::time::ms_since(began));
    let keeps = crate::stick::keeps();
    for (i, (kept, _, hits, misses, writes, bytes)) in crate::stick::state().iter().enumerate() {
        crate::serial_println!("  stick {}: {} KiB of it in memory; {} read(s) out of memory, {} from the stick; {} KiB written in {} go(es)",
            i, kept / 1024, hits, misses, bytes / 1024, writes);
        if let Some((most, dropped)) = keeps.get(i) {
            crate::serial_println!("  stick {}: may keep {} MiB that it has too; {} KiB were owed to files that went before they were written",
                i, most >> 20, dropped * 4);
        }
    }
    let [wrote, wrote_ms, wrote_longest, waited, waited_ms, waited_longest] = crate::stick::timings();
    crate::serial_println!("  sticks: everything owed was written {} time(s), {} ms each and {} at the longest; {} asked for it and waited {} ms each, {} at the longest",
        wrote, wrote_ms.checked_div(wrote).unwrap_or(0), wrote_longest, waited, waited_ms.checked_div(waited).unwrap_or(0), waited_longest);
    let [wrote, wrote_ms, wrote_longest, waited, waited_ms, waited_longest] = crate::stick::file_timings();
    crate::serial_println!("  sticks: what somebody's file was owed was written {} time(s), {} ms each and {} at the longest; {} asked for it and waited {} ms each, {} at the longest",
        wrote, wrote_ms.checked_div(wrote).unwrap_or(0), wrote_longest, waited, waited_ms.checked_div(waited).unwrap_or(0), waited_longest);
    let (pages, goes, without) = crate::stick::journals();
    let [sent, commands] = crate::stick::sent();
    crate::serial_println!("  sticks: {} page(s) that say where files are went by way of the journal, in {} go(es), and {} without it; {} KiB went to the sticks in all, in {} command(s)",
        pages, goes, without, sent / 1024, commands);
    let [emptied, emptied_ms, emptied_longest] = crate::stick::emptyings();
    crate::serial_println!("  sticks: told to put their own cache on the medium {} time(s), {} ms each and {} at the longest",
        emptied, emptied_ms.checked_div(emptied).unwrap_or(0), emptied_longest);
    let (gaps, longest) = crate::usb::unread();
    crate::serial_println!("  mouse and keyboard: went unread for more than 20 ms {} time(s), {} ms at the longest", gaps, longest);
    let [away, away_longest, out, out_longest] = crate::usb::pointer_stood();
    crate::serial_println!("  the pointer: whoever draws it was more than 50 ms in coming round {} time(s), {} ms at the longest; it came round and found the devices out of reach and unread {} time(s), {} ms at the longest",
        away, away_longest, out, out_longest);
}

/// The libraries that are in memory once for everybody.
fn libs_cmd(_: &[&str], _: &mut Ctx) {
    let (n, all, idle, made, found) = crate::imgcache::state();
    crate::serial_println!("  {} librar{} in memory once for every program: {} KiB, {} KiB of it nobody's just now; {} made, {} times one was there already",
        n, if n == 1 { "y" } else { "ies" }, all * 4, idle * 4, made, found);
}

fn watch_cmd(args: &[&str], _: &mut Ctx) {
    if args.first() == Some(&"clear") {
        crate::watch::from_here();
        return;
    }
    let ms = |c: u64| crate::time::us_between(0, c) as f64 / 1000.0;
    let (looks, ago, stuck) = crate::watch::state();
    crate::serial_println!("  looked {} time(s), last {:.0} ms ago; {} thing(s) called stuck; {} switch(es) the timer was owed",
        looks, ms(ago), stuck, crate::thread::paid());
    let taken: alloc::vec::Vec<(usize, u64)> = crate::smi::seen().collect();
    if !taken.is_empty() {
        crate::serial_println!("  times the firmware took each core away (`smi.rs`):");
        for row in taken.chunks(8) {
            let mut line = alloc::string::String::new();
            for (core, n) in row {
                let _ = core::fmt::Write::write_fmt(&mut line, format_args!("  core {:>2} {:>8}", core, n));
            }
            crate::serial_println!("  {}", line);
        }
    }
    crate::serial_println!("  the longest each core has been silent, in ms:");
    for (core, longest, ended, rip) in crate::watch::silences() {
        crate::serial_println!("    core {:>2}  {:>9.1}   {:.1} s ago{}", core, ms(longest), ms(crate::time::cycles().saturating_sub(ended)) / 1000.0,
            if rip != 0 { alloc::format!(", found at {:#x}", rip) } else { alloc::string::String::new() });
    }
    let mut waits: Vec<_> = crate::watch::waits().collect();
    waits.sort_unstable_by_key(|w| core::cmp::Reverse(w.3));
    crate::serial_println!("  waited more than a millisecond for a lock, {} place(s): times, longest, altogether, in ms", waits.len());
    for (at, times, longest, total) in waits {
        crate::serial_println!("    {:>6} {:>9.1} {:>10.1}   {}:{}", times, ms(longest), ms(total), at.file(), at.line());
    }
}

/// Something that never ends, on two other cores, to see that it is seen:
/// two threads that each wait for what the other has, or one that lets no
/// interrupt in for 25 s.
fn stick_fast(how: &str) {
    use crate::lock::Mutex;
    static ONE: Mutex<()> = Mutex::new(());
    static TWO: Mutex<()> = Mutex::new(());
    fn both(a: &Mutex<()>, b: &Mutex<()>) -> ! {
        let _first = a.lock();
        crate::time::spin_ms(50);
        let _second = b.lock();
        crate::thread::finish()
    }
    extern "C" fn left() -> ! { both(&ONE, &TWO) }
    extern "C" fn right() -> ! { both(&TWO, &ONE) }
    extern "C" fn deaf() -> ! {
        x86_64::instructions::interrupts::disable();
        crate::time::spin_ms(25_000);
        x86_64::instructions::interrupts::enable();
        crate::thread::finish()
    }
    let last = crate::thread::cores_ready() - 1;
    if how == "deaf" {
        crate::thread::spawn_on(last.min(2), "deaf", deaf);
    } else {
        crate::thread::spawn_on(last, "left", left);
        crate::thread::spawn_on(last.min(2), "right", right);
    }
}

/// Faults deliberately, to see what the handler says about it.
///
/// The register dump is the only debugger this kernel has, and a
/// debugger nobody has ever run is a debugger that does not work. This
/// is how it gets run. Each of these halts the machine, which is the
/// point.
fn crash(args: &[&str], _: &mut Ctx) {
    let which = args.first().copied().unwrap_or("");
    crate::serial_println!("  faulting on purpose: {}", which);
    match which {
        "pf" => {
            // A canonical address nothing is mapped at.
            let p = 0x0000_dead_0000_usize as *mut u64;
            unsafe { core::ptr::write_volatile(p, 0x1234_5678) };
        }
        "gp" => {
            // A segment selector that is not in the GDT.
            unsafe { core::arch::asm!("mov ss, {0:x}", in(reg) 0x30u16) };
        }
        "ud" => unsafe { core::arch::asm!("ud2") },
        "div" => {
            // Written through a volatile read so the compiler cannot
            // fold it into a constant and refuse to emit the divide.
            let zero = unsafe { core::ptr::read_volatile(&0u64 as *const u64) };
            let n = unsafe { core::ptr::read_volatile(&1u64 as *const u64) };
            let r = n / zero;
            crate::serial_println!("  no fault, got {}", r);
        }
        // With something held that whoever says why would want, or with
        // every other core in the middle of something.
        "panic" => match args.get(1).copied().unwrap_or("") {
            "files" => crate::vfs::held(|| panic!("asked for at the prompt, with the volumes held")),
            "memory" => crate::heap::held(|| panic!("asked for at the prompt, with the heap held")),
            "stick" => {
                let _held = crate::usb::STACK.lock();
                panic!("asked for at the prompt, with the stick held")
            }
            "busy" => {
                extern "C" fn busy() -> ! {
                    loop {
                        let mut v = alloc::vec::Vec::new();
                        for i in 0..200usize {
                            // At most 6,000.
                            v.push(alloc::vec![i as u8; 1 + i * 37 % 6000]);
                        }
                        crate::log_println!("  busy on core {}: {}", crate::percpu::core_index(), v.len());
                    }
                }
                for c in crate::percpu::all() {
                    crate::thread::spawn_on(c.index as usize, "busy", busy);
                }
                crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(1500)));
                crate::thread::sleep();
                panic!("asked for at the prompt, with every core busy")
            }
            _ => panic!("asked for at the prompt"),
        },
        "locks" | "deaf" => stick_fast(which),
        "twice" => {
            crate::ending::TWICE.store(true, core::sync::atomic::Ordering::Relaxed);
            unsafe { (8 as *mut u64).write_volatile(0) };
        }
        // Not the machine's end: the next so many times that something
        // comes for a connection, or goes.
        "frame" => crate::net::MISREAD.store(true, core::sync::atomic::Ordering::Relaxed),
        "sound" => {
            let was = crate::sound::begun_again();
            crate::sound::trip();
            let began = crate::time::cycles();
            while crate::sound::begun_again() == was && crate::time::ms_since(began) < 500 {
                crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(10)));
                crate::thread::sleep();
            }
            crate::log_println!("  crash: the mixer began again: {}", crate::sound::begun_again() != was);
        }
        "net" => crate::socket::trip(args.get(1).and_then(|a| a.parse().ok()).unwrap_or(1)),
        // The power goes with a change to the files written down and not done.
        "journal" => {
            crate::log_println!("  crash: the file from before is there: {}", crate::vfs::stat("CUT OFF/a file.txt").is_some());
            crate::vfs::mkdir("CUT OFF");
            crate::vfs::write("CUT OFF/a file.txt", b"written down and not done");
            let done = crate::stick::half_done();
            crate::log_println!("  crash: a change to the files is written down and not done: {}", done);
            crate::blackbox::now();
        }
        "freeze" => {
            crate::serial::save_now("before every core is stopped");
            crate::ending::freeze()
        }
        _ => crate::serial_println!("  crash <pf|gp|ud|div|panic [files|memory|stick|busy]|freeze|locks|deaf|journal|frame|net [times]|sound>"),
    }
}

/// The boot-time dump, on demand.
///
/// It is printed once, during boot, and on a machine with five
/// controllers it is longer than the screen. Paging it there helps only
/// if someone is watching; this is for the times they were not.
fn diag(_: &[&str], _: &mut Ctx) {
    crate::diag::report();
}

/// The event timeline. Defaults to the last forty, which is about one
/// program's life; ask for more when the question is what led up to the
/// thing rather than what the thing was.
fn trace(args: &[&str], _: &mut Ctx) {
    let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(40);
    crate::serial_println!("  {} events recorded since boot", crate::trace::count());
    crate::trace::dump(n);
}

fn mem(_: &[&str], _: &mut Ctx) {
    let (live, peak) = crate::heap::used();
    let s = crate::heap::standing();
    let (_, largest) = crate::heap::room();
    crate::serial_println!("  heap   {} KiB live, {} KiB peak; {} KiB of it frames it grew by", live / 1024, peak / 1024, s.grown / 1024);
    crate::serial_println!("    to 2 KiB   {} KiB live in {} KiB of slabs", s.small / 1024, s.slabs / 1024);
    crate::serial_println!("    to 1 MiB   {} KiB live of {} KiB, {} free block(s), {} walked past at most",
        s.middle / 1024, s.middle_has / 1024, s.middle_blocks, s.middle_walked);
    crate::serial_println!("    above      {} KiB live of {} KiB, {} free block(s), {} walked past at most",
        s.large / 1024, s.large_has / 1024, s.large_blocks, s.large_walked);
    crate::serial_println!("    the largest free block {} KiB; the largest ever asked for {} KiB{}{}",
        largest / 1024, s.largest / 1024,
        if s.kept_back { "" } else { "; WHAT WAS KEPT BACK IS IN USE" },
        if s.nested > 0 { alloc::format!("; {} by interrupts inside another", s.nested) } else { alloc::string::String::new() });
    crate::serial_println!("  frames {} MiB free of {} MiB, {} huge pages left",
        crate::memory::frame_stats().0 / (1024 * 1024),
        crate::memory::frame_stats().1 / (1024 * 1024),
        crate::memory::frame_stats().2);
}

/// The acts everything else is made of. The best of several goes each, since
/// what is asked is what they cost and not what else is running; and the
/// middle one beside it, which says how far to trust it.
fn bench_cmd(_: &[&str], _: &mut Ctx) {
    use alloc::boxed::Box;
    use alloc::vec::Vec;
    use core::hint::black_box;
    fn say(what: &str, each: u64, mut f: impl FnMut()) {
        let mut took: Vec<u64> = (0..15).map(|_| {
            let _still = crate::thread::NoPreempt::new();
            let began = crate::time::cycles();
            f();
            crate::time::cycles() - began
        }).collect();
        took.sort_unstable();
        crate::serial_println!("  {:<58} {:>8} {:>8}", what,
            alloc::format!("{}.{}", took[0] / each, took[0] % each * 10 / each), took[took.len() / 2] / each);
    }
    crate::serial_println!("  {:<58} {:>8} {:>8}", "cycles each", "best", "middle");
    say("nothing, held off from preemption", 1000, || for _ in 0..1000 {
        black_box(crate::thread::NoPreempt::new());
    });
    let lock = crate::lock::Mutex::new(0u64);
    say("a lock nobody else wants", 1000, || for _ in 0..1000 {
        *black_box(&lock).lock() += 1;
    });
    say("a call behind a fence", 1000, || for i in 0..1000u64 {
        black_box(crate::fence::run(|| black_box(i) + 1));
    });
    say("64 bytes taken and given back", 1000, || for _ in 0..1000 {
        black_box(Box::new([0u8; 64]));
    });
    say("the same, 500 of them held", 1000, || {
        let mut held: Vec<Box<[u8; 64]>> = Vec::with_capacity(500);
        for i in 0..1000 {
            let b = Box::new([0u8; 64]);
            if i % 2 == 0 {
                held.push(b);
            }
        }
        black_box(&held);
    });
    say("a vector pushed to 10,000 from nothing", 10_000, || {
        let mut v: Vec<u64> = Vec::new();
        for i in 0..10_000u64 {
            v.push(i);
        }
        black_box(&v);
    });
    // As it is after a day: thirty thousand things of all sizes, and every
    // second one gone.
    let mut dice = 0x9E37_79B9_7F4A_7C15u64;
    let mut roll = |n: u64| {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        dice % n
    };
    let mut held: Vec<Option<Vec<u8>>> = (0..30_000).map(|_| {
        let n = if roll(10) == 0 { 2_000 + roll(6_000) } else { 16 + roll(500) };
        // At most 8,000.
        Some(Vec::with_capacity(n as usize))
    }).collect();
    for h in held.iter_mut().step_by(2) {
        *h = None;
    }
    say("64 bytes, among 15,000 holes", 1000, || for _ in 0..1000 {
        black_box(Box::new([0u8; 64]));
    });
    let sizes: Vec<usize> = (0..1000).map(|_| 16 + roll(500) as usize).collect();
    say("16 to 516 bytes, among them, a thousand at once", 1000, || {
        // At most 516.
        let all: Vec<Vec<u8>> = sizes.iter().map(|n| Vec::with_capacity(*n)).collect();
        black_box(&all);
    });
    say("8 KiB, among them", 100, || for _ in 0..100 {
        black_box(Vec::<u8>::with_capacity(8192));
    });
    drop(held);
    say("22 MiB, not touched", 10, || for _ in 0..10 {
        // At most a screen, to see what it costs.
        black_box(Vec::<u8>::with_capacity(22 << 20));
    });
    crowd();
}

/// Every core allocating at once, a hundred thousand each.
fn crowd() {
    use core::sync::atomic::{AtomicU64, AtomicUsize};
    static WAITING: AtomicUsize = AtomicUsize::new(0);
    static GO: AtomicU64 = AtomicU64::new(0);
    static SPENT: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicUsize = AtomicUsize::new(0);
    const EACH: u64 = 100_000;
    extern "C" fn one() -> ! {
        WAITING.fetch_add(1, Ordering::AcqRel);
        while crate::time::cycles() < GO.load(Ordering::Acquire) {
            core::hint::spin_loop();
        }
        let began = crate::time::cycles();
        for _ in 0..EACH {
            core::hint::black_box(alloc::boxed::Box::new([0u8; 64]));
        }
        SPENT.fetch_add(crate::time::cycles() - began, Ordering::AcqRel);
        DONE.fetch_add(1, Ordering::AcqRel);
        crate::thread::finish()
    }
    let cores = crate::thread::cores_ready();
    WAITING.store(0, Ordering::Release);
    DONE.store(0, Ordering::Release);
    SPENT.store(0, Ordering::Release);
    GO.store(crate::time::cycles() + crate::time::ms(50), Ordering::Release);
    let made = (0..cores).filter(|c| crate::thread::spawn_on(*c, "bench", one).is_some()).count();
    let began = crate::time::cycles();
    while DONE.load(Ordering::Acquire) < made && crate::time::ms_since(began) < 20_000 {
        crate::thread::yield_now();
    }
    crate::serial_println!("  {:<58} {:>8}", alloc::format!("64 bytes, {} cores at once", made),
        SPENT.load(Ordering::Acquire) / (EACH * made.max(1) as u64));
}

fn cpus(_: &[&str], _ctx: &mut Ctx) {
    for c in crate::percpu::all() {
        let owner = crate::lease::owner(c.index);
        crate::serial_println!("  cpu {:<2} apic {:<3} class {}  {}  ran {}",
            c.index, c.apic_id,
            c.want_class.load(Ordering::Relaxed),
            if owner == crate::lease::FREE_POOL { "free " } else { "leased" },
            c.ran.load(Ordering::Relaxed));
    }
}

fn lease_cmd(args: &[&str], ctx: &mut Ctx) {
    let n = args.first().and_then(|s| number(s)).unwrap_or(1) as u32;
    let ways = args.get(1).and_then(|s| number(s)).map(|v| v as u32);
    let quiet = args.iter().any(|a| *a == "quiet");

    let mut set = crate::lease::CoreSet::empty();
    for i in 0..n.min(ctx.cores) {
        set = set.with(i);
    }
    match crate::lease::grant("shell", crate::lease::Request {
        cores: set, cache_ways: ways, quiet,
    }) {
        Ok(l) => crate::serial_println!(
            "  lease {} over {} cores, ways {:?}, quiet {}",
            l.id, l.cores().count(), l.cache_ways(), l.is_quiet()),
        Err(e) => crate::serial_println!("  refused: {:?}", e),
    }
}

fn free_cmd(_: &[&str], _ctx: &mut Ctx) {
    let ids: Vec<u64> = crate::lease::held().map(|l| l.id).collect();
    for id in &ids {
        crate::lease::revoke(*id);
    }
    crate::serial_println!("  released {}", ids.len());
}

fn chase(args: &[&str], _ctx: &mut Ctx) {
    let kib = args.first().and_then(|s| number(s)).unwrap_or(4096) as usize;
    let Some(mut buf) = crate::heap::filled(kib * 1024 / core::mem::size_of::<usize>(), 0usize) else {
        crate::serial_println!("  no memory for {} KiB", kib);
        return;
    };
    let c = crate::bench::chase(&mut buf);
    crate::serial_println!("  {} KiB   {} cycles per access", kib, c);
}

fn contend(args: &[&str], ctx: &mut Ctx) {
    let kib = args.first().and_then(|s| number(s)).unwrap_or(4096) as usize;
    let Some(mut buf) = crate::heap::filled(kib * 1024 / core::mem::size_of::<usize>(), 0usize) else {
        crate::serial_println!("  no memory for {} KiB", kib);
        return;
    };

    // Give every other core something to thrash.
    let mut held: Vec<Vec<u8>> = Vec::new();
    for c in crate::percpu::all() {
        if c.index == 0 {
            continue;
        }
        // At most what the measurement needs, a constant.
        let mut b = vec![0u8; crate::noise::BUF];
        c.noise_buf.store(b.as_mut_ptr() as u64, Ordering::Relaxed);
        held.push(b);
    }

    let quiet = crate::bench::chase(&mut buf);
    crate::noise::HOW_MANY.store(ctx.cores as u64, Ordering::Relaxed);
    crate::noise::RUNNING.store(true, Ordering::Release);
    crate::idle::kick_all();
    crate::wait(crate::time::ms(60));
    let loud = crate::bench::chase(&mut buf);
    crate::noise::RUNNING.store(false, Ordering::Release);

    crate::serial_println!("  {} KiB   alone {}   with {} neighbours {}   {}%",
        kib, quiet, held.len(), loud,
        if quiet > 0 { loud * 100 / quiet } else { 0 });
}

fn cat_cmd(args: &[&str], _: &mut Ctx) {
    let Some(want) = args.first() else {
        crate::serial_println!("  cat <name>");
        return;
    };
    match crate::vfs::read(want) {
        Some(data) => match core::str::from_utf8(&data) {
            Ok(t) => {
                for line in t.lines() {
                    crate::serial_println!("  {}", line);
                }
            }
            Err(_) => crate::serial_println!("  {} bytes, not text", data.len()),
        },
        None => crate::serial_println!("  no such file on any volume"),
    }
}

/// Every file on every volume.
///
/// It used to mount the internal disk by hand, which is why it only
/// ever listed that one - the stick the results are written to was
/// invisible to the command that lists files.
fn ls(args: &[&str], _: &mut Ctx) {
    // With a path, list inside it; without, list every volume's root as
    // it always did. Both are wanted - the second is the only way to see
    // what disks are even there.
    if let Some(path) = args.first() {
        match crate::vfs::list_dir(path) {
            Some((volume, entries)) => {
                for e in entries {
                    if e.name == "." || e.name == ".." {
                        continue;
                    }
                    if e.directory {
                        crate::serial_println!("  {:<12} {:<14} {:>8}", volume, e.name, "<dir>");
                    } else {
                        crate::serial_println!("  {:<12} {:<14} {:>8} bytes",
                                               volume, e.name, e.size);
                    }
                }
            }
            None => crate::serial_println!("  no such directory: {}", path),
        }
        return;
    }

    let files = crate::vfs::list();
    if files.is_empty() {
        crate::serial_println!("  nothing mounted, or nothing on it");
        return;
    }
    for (volume, name, size) in files {
        crate::serial_println!("  {:<12} {:<14} {:>8} bytes", volume, name, size);
    }
}

/// Makes a directory. Nested paths work, as long as the parent exists -
/// one level at a time, like every other `mkdir` without a flag for it.
fn mkdir(args: &[&str], _: &mut Ctx) {
    let Some(path) = args.first() else {
        crate::serial_println!("  mkdir <name>");
        return;
    };
    match crate::vfs::mkdir(path) {
        Some(volume) => crate::serial_println!("  made {} on {}", path, volume),
        None => crate::serial_println!("  could not make {}", path),
    }
}

fn disk(_: &[&str], _: &mut Ctx) {
    match crate::nvme::disk() {
        Some(n) => {
            let model = core::str::from_utf8(&n.model).unwrap_or("?").trim();
            crate::serial_println!("  {}  {} blocks of {} bytes = {} MiB",
                model, n.max_lba, n.block_size,
                n.max_lba * n.block_size as u64 / (1024 * 1024));
            crate::serial_println!("  {} KiB per command, deepest queue {}, write cache {}{}",
                n.max_transfer / 1024,
                crate::nvme::PEAK.load(core::sync::atomic::Ordering::Relaxed),
                if n.volatile_cache { "volatile" } else { "none reported" },
                if n.is_dead() { " - STOPPED after a command timed out" } else { "" });
        }
        None => crate::serial_println!("  no disk"),
    }
    for (label, internal) in crate::vfs::volumes() {
        crate::serial_println!("  mounted {:<12} {}", label,
            if internal { "the internal disk" } else { "a usb disk" });
    }
}

fn windows_drive(_: &[&str], _: &mut Ctx) {
    crate::winchecks::report();
}

fn uptime(_: &[&str], _ctx: &mut Ctx) {
    let hz = crate::time::hz();
    let c = crate::time::cycles();
    if hz == 0 {
        crate::serial_println!("  {} cycles (clock not calibrated)", c);
    } else {
        crate::serial_println!("  {}.{:03} seconds, {} cycles",
            c / hz, (c % hz) * 1000 / hz, c);
    }
}

/// Writes the verdict to the last sectors of the disk.
///
/// Not a file, because writing FAT32 means allocating clusters and
/// keeping two copies of the table honest, and that is a bigger job
/// than this. The end of the disk is past anything the filesystem will
/// hand out for a long time, and tools/readlog.py pulls it back out.
/// The point is only that a measurement stops dying with the power.

fn write_cmd(args: &[&str], ctx: &mut Ctx) {
    let Some(name) = args.first() else {
        crate::serial_println!("  write <NAME.EXT> <text>");
        return;
    };
    let name = alloc::string::String::from(*name);
    let mut text = args[1..].join(" ");
    text.push('\n');
    put(ctx, &name, text.as_bytes());
}

fn report(_: &[&str], ctx: &mut Ctx) {
    let text = crate::check::as_text();
    put(ctx, "VERDICT.TXT", text.as_bytes());
}

fn put(_: &mut Ctx, name: &str, data: &[u8]) {
    match crate::vfs::write(name, data) {
        Some(on) => crate::serial_println!("  {} - {} bytes on {}", name, data.len(), on),
        None => crate::serial_println!("  could not write {}", name),
    }
}

/// The USB bus as the controller sees it right now.
///
/// Printed from the live controller rather than from what boot found, so
/// a device unplugged since then shows as a port that has gone quiet
/// instead of as a device that is still there.
fn usb(args: &[&str], _ctx: &mut Ctx) {
    // `usb rescan`: the ports looked at again, and any USB disk that has
    // come up since mounted - for a stick plugged in at the prompt.
    if args.first() == Some(&"rescan") {
        let up = crate::usb::rescan();
        let mounted = crate::vfs::mount_new_sticks();
        crate::println!("  {} device(s) came up, {} volume(s) mounted", up, mounted);
        return;
    }
    let Some(mut held) = crate::usb::STACK.try_lock() else {
        crate::serial_println!("  the usb stack is busy.");
        return;
    };
    if held.is_empty() {
        crate::serial_println!("  no usb controller came up.");
        return;
    }
    for stack in held.iter_mut() {
        crate::serial_println!("  {:02x}:{:02x}.{}  {} ports, {} slots, {}-byte contexts",
            stack.c.at.bus, stack.c.at.device, stack.c.at.function,
            stack.c.ports, stack.c.slots, stack.c.context_size());
        for port in 1..=stack.c.ports {
            let sc = stack.c.port_status(port);
            let connected = sc & 1 != 0;
            let enabled = sc & 2 != 0;
            // An empty port is the common case on a laptop and printing
            // twenty of them buries the one that matters.
            if !connected {
                continue;
            }
            let named = stack.devices.iter().find(|(p, _)| *p == port);
            crate::serial_println!("    port {:<2} connected {:<8} {:<6} {}",
                port,
                if enabled { "enabled" } else { "not enabled" },
                crate::xhci::Xhci::speed_name((sc >> 10) as u8 & 0xF),
                match named {
                    Some((_, i)) => i.what(),
                    None => "not enumerated",
                });
        }
        if let Some(k) = stack.kbd.as_ref() {
            crate::serial_println!("    keyboard on slot {}, port {}, {} halts recovered",
                                   k.dev.slot, k.dev.port, k.stalls);
        }
        if let Some(m) = stack.mouse.as_ref() {
            crate::serial_println!("    mouse on slot {}, port {}, buttons {:#05b}, {} halts recovered",
                                   m.dev.slot, m.dev.port, m.buttons, m.stalls);
        }
        if let Some(d) = stack.disk.as_ref() {
            crate::serial_println!("    disk {} blocks of {}", d.blocks, d.block_size);
        }
    }
}

/// Ask all three buses again.
///
/// Useful after plugging something in, and useful on a machine where the
/// boot survey scrolled past before it could be read.
fn input(_: &[&str], ctx: &mut Ctx) {
    crate::input::survey(ctx.mapper, ctx.frames);
}

/// Try the verdict write again, by hand, and say what happened.
///
/// The boot-time write scrolls past on a machine with no serial port.
/// This is the same work with the reason printed where it can be read.
fn verdict(_: &[&str], _ctx: &mut Ctx) {
    let Some(mut held) = crate::usb::STACK.try_lock() else {
        crate::serial_println!("  the usb stack is busy.");
        return;
    };
    if held.is_empty() {
        crate::serial_println!("  no usb controller came up.");
        return;
    }
    let text = crate::check::as_text();
    let mut tried = 0;
    for stack in held.iter_mut() {
        let crate::usb::Stack { c, disk, .. } = stack;
        let Some(d) = disk.as_mut() else { continue };
        tried += 1;
        let mut shim = crate::msc::UsbDisk { c, s: d };
        let Some(fs) = crate::fat::Fat::mount(&mut shim) else {
            crate::serial_println!("  disk found, no FAT32 volume we can mount.");
            continue;
        };
        match fs.create(&mut shim, "VERDICT.TXT", text.as_bytes()) {
            Some(n) => {
                crate::serial_println!("  wrote VERDICT.TXT to {} - {} bytes, {} cluster(s)",
                                       fs.label, text.len(), n);
                return;
            }
            None => crate::serial_println!("  {} mounted but would not take the file.", fs.label),
        }
    }
    if tried == 0 {
        crate::serial_println!("  no usb disk on any controller.");
    }
}

/// Print HID reports as they arrive, without interpreting them.
///
/// A key that registers twice is a claim about what the device sends,
/// and the characters coming out the far end cannot settle it - a
/// decoder bug and a device sending two reports look identical from
/// there. This shows the reports.
///
/// Escape stops it early; otherwise it runs for ten seconds.
fn keys(_: &[&str], _ctx: &mut Ctx) {
    let Some(mut held) = crate::usb::STACK.try_lock() else {
        crate::serial_println!("  the usb stack is busy.");
        return;
    };
    let Some(stack) = held.iter_mut().find(|s| s.kbd.is_some()) else {
        crate::serial_println!("  no usb keyboard.");
        return;
    };
    let crate::usb::Stack { c, kbd, .. } = stack;
    let Some(k) = kbd.as_mut() else { return };

    crate::serial_println!("  type - each report is one line, 10 seconds:");
    let deadline = crate::time::cycles() + crate::time::ms(10_000);
    let mut n = 0u32;
    while crate::time::cycles() < deadline {
        let Some((r, got)) = k.next_report(c) else {
            core::hint::spin_loop();
            continue;
        };
        n += 1;
        crate::serial_println!(
            "   {:>3} [{} bytes] {:02x} {:02x} | {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}",
            n, got, r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7]);
        // A keyboard held down can fill the screen faster than it can be
        // read, and the point is to see the first few clearly.
        if n >= 24 {
            crate::serial_println!("  stopping at 24.");
            return;
        }
    }
    crate::serial_println!("  {} reports in 10 seconds.", n);
}

/// Watch the mouse: five seconds of accumulated motion as it arrives.
fn mouse(_: &[&str], _ctx: &mut Ctx) {
    if crate::usb::poll_mouse().is_none() {
        crate::serial_println!("  no usb mouse.");
        return;
    }
    crate::serial_println!("  move it - five seconds, a line a tenth:");
    let deadline = crate::time::cycles() + crate::time::ms(5_000);
    while crate::time::cycles() < deadline {
        if let Some((dx, dy, wheel, buttons, presses)) =
            crate::usb::poll_mouse()
        {
            if dx != 0 || dy != 0 || wheel != 0 || presses != 0 {
                crate::serial_println!(
                    "   dx {:>5} dy {:>5} wheel {:>3} buttons {:#05b} presses {}",
                    dx, dy, wheel, buttons, presses);
            }
        }
        // Pace the prints; the mouse accumulates between them.
        let t = crate::time::cycles();
        while crate::time::ms_since(t) < 100 {
            core::hint::spin_loop();
        }
    }
}

/// The screen, rather than the log.
fn ui(_: &[&str], ctx: &mut Ctx) {
    crate::ui::run(ctx);
}

fn rm(args: &[&str], _: &mut Ctx) {
    let Some(path) = args.first() else {
        crate::serial_println!("  rm <name>");
        return;
    };
    match crate::vfs::remove(path) {
        Some(volume) => crate::serial_println!("  deleted {} from {}", path, volume),
        None => crate::serial_println!("  could not delete {} - missing, or a directory with something in it", path),
    }
}

fn mv(args: &[&str], _: &mut Ctx) {
    if args.len() < 2 {
        crate::serial_println!("  mv <name> <newname>");
        return;
    }
    match crate::vfs::rename(args[0], args[1]) {
        Some(volume) => crate::serial_println!("  {} is now {} on {}", args[0], args[1], volume),
        None => crate::serial_println!("  could not rename - missing, taken, or a path rather than a name"),
    }
}

fn append(args: &[&str], _: &mut Ctx) {
    if args.len() < 2 {
        crate::serial_println!("  append <name> <text>");
        return;
    }
    let mut text = alloc::string::String::new();
    for (i, w) in args[1..].iter().enumerate() {
        if i > 0 {
            text.push(' ');
        }
        text.push_str(w);
    }
    text.push('\n');
    match crate::vfs::append(args[0], text.as_bytes()) {
        Some(volume) => crate::serial_println!("  added {} bytes to {} on {}",
                                               text.len(), args[0], volume),
        None => crate::serial_println!("  could not append to {}", args[0]),
    }
}

/// Starts a program off the disk and waits for it.
///
/// The checks could already do this and the prompt could not, which
/// made the set of programs anyone could try the set compiled into the
/// check list. This is the same `spawn_process` a program calls through
/// `CreateProcess`, reached from the keyboard instead - so a binary
/// that was downloaded rather than built can be pointed at and run, and
/// what it does can be watched rather than inferred from a verdict line.
fn run_cmd(args: &[&str], _: &mut Ctx) {
    let Some(name) = args.first() else {
        crate::println!("  run <NAME.EXE> [args]");
        return;
    };

    // Windows hands a program one string, not an array, and the first
    // word of it is conventionally the program's own name - which is
    // what `GetModuleFileName` reports and what argv[0] becomes.
    let mut line = alloc::string::String::new();
    for (i, word) in args.iter().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        // A word that was quoted at this prompt has to be quoted again
        // on the way out, or the program splits it a second time: the
        // whole point of `ash -c "echo one two"` is that the script is
        // one argument.
        if word.contains(' ') {
            line.push('"');
            line.push_str(word);
            line.push('"');
        } else {
            line.push_str(word);
        }
    }

    let started = unsafe { crate::user::spawn_process(name, &line) };
    let Some(slot) = started else {
        crate::println!("  {} did not start - see the serial log", name);
        return;
    };

    crate::println!("  {} is thread {}", name, slot);
    // Yielding rather than spinning: the program is a thread on this
    // same scheduler, and a busy wait here would be competing with it
    // for the core it needs.
    let began = crate::time::cycles();
    while !crate::thread::finished(slot) {
        crate::thread::yield_now();
        // A program that never exits would hold the prompt forever.
        // Thirty seconds is long enough for anything that works and
        // short enough that a hang is recoverable without a reboot.
        if crate::time::ms_since(began) > 30_000 {
            crate::println!("  still running after 30s - left to run, prompt returned");
            return;
        }
    }
    crate::println!("  {} finished after {} ms", name, crate::time::ms_since(began));
}

// ---- the network, by hand --------------------------------------------
//
// All of this happens once at boot as well. It is here because the card
// that matters is in a laptop with no serial port, and every question
// asked about it by rebooting costs a reboot - so one boot should be
// able to answer as many as it takes.

/// Four bytes out of something written with dots in it.
fn address_from(text: &str) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut parts = 0;
    for (i, part) in text.split('.').enumerate() {
        if i >= 4 {
            return None;
        }
        out[i] = part.parse::<u8>().ok()?;
        parts += 1;
    }
    if parts == 4 { Some(out) } else { None }
}

fn net_cmd(_: &[&str], _ctx: &mut Ctx) {
    if !crate::net::present() {
        crate::serial_println!("  no card is driven on this machine");
        return;
    }
    let mac = crate::net::mac();
    crate::serial_println!("  card      {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                           mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
    crate::serial_println!("  link      {}",
                           if crate::net::link_up() { "up" } else { "down" });
    crate::serial_println!("  address   {}", crate::net::dotted(crate::net::ours()));
    crate::serial_println!("  netmask   {}", crate::net::dotted(*crate::net::NETMASK.lock()));
    crate::serial_println!("  gateway   {}", crate::net::dotted(*crate::net::GATEWAY.lock()));
    crate::serial_println!("  resolver  {}", crate::net::dotted(*crate::net::RESOLVER.lock()));
}

fn dhcp_cmd(_: &[&str], _ctx: &mut Ctx) {
    if !crate::net::present() {
        crate::serial_println!("  no card is driven on this machine");
        return;
    }
    if !crate::net::link_up() {
        crate::serial_println!("  the link is down - nothing would hear the question");
        return;
    }
    crate::serial_println!("  asking...");
    if crate::net::dhcp(8_000) {
        crate::serial_println!("  got {}", crate::net::dotted(crate::net::ours()));
        net_cmd(&[], _ctx);
    } else {
        crate::serial_println!("  nothing answered in eight seconds");
    }
}

fn ping_cmd(args: &[&str], _ctx: &mut Ctx) {
    let target = match args.first() {
        Some(text) => match address_from(text) {
            Some(ip) => ip,
            None if *crate::net::RESOLVER.lock() == [0; 4] => {
                // Said plainly, because the failure is not the name's
                // fault: with no resolver there is nothing to ask, and
                // reporting that the name did not resolve points at the
                // wrong thing entirely.
                crate::serial_println!("  {} is a name, and there is no resolver to ask", text);
                crate::serial_println!("  (no address yet - `dhcp` first, or ping an address)");
                return;
            }
            None => match crate::net::resolve_name(text, 4_000) {
                Some(ip) => {
                    crate::serial_println!("  {} is {}", text, crate::net::dotted(ip));
                    ip
                }
                None => {
                    crate::serial_println!("  {} did not resolve", text);
                    return;
                }
            },
        },
        None => *crate::net::GATEWAY.lock(),
    };
    if target == [0; 4] {
        crate::serial_println!("  nothing to ping - no gateway and none given");
        return;
    }
    // Four, the way every other ping does it, so one lost reply is
    // visible as one rather than as a failure.
    let mut answered = 0;
    for _ in 0..4 {
        match crate::net::ping(target, 2_000) {
            Some(took) => {
                answered += 1;
                crate::serial_println!("  reply from {} in {} ms",
                                       crate::net::dotted(target), took);
            }
            None => crate::serial_println!("  no reply from {}", crate::net::dotted(target)),
        }
    }
    crate::serial_println!("  {} of 4 answered", answered);
}

fn dns_cmd(args: &[&str], _ctx: &mut Ctx) {
    let Some(name) = args.first() else {
        crate::serial_println!("  dns <name>");
        return;
    };
    match crate::net::resolve_name(name, 5_000) {
        Some(ip) => crate::serial_println!("  {} is {}", name, crate::net::dotted(ip)),
        None => crate::serial_println!("  {} did not resolve", name),
    }
}

/// Fetches a page, which is the one command that uses all of it at once.
fn fetch_cmd(args: &[&str], _ctx: &mut Ctx) {
    let name = args.first().copied().unwrap_or("example.com");
    let Some(address) = address_from(name).or_else(|| crate::net::resolve_name(name, 5_000))
    else {
        crate::serial_println!("  {} did not resolve", name);
        return;
    };
    crate::serial_println!("  {} is {}", name, crate::net::dotted(address));
    let Some(link) = crate::socket::kernel_connect((address, 80), 5_000) else {
        crate::serial_println!("  it would not connect");
        return;
    };
    let request = alloc::format!(
        "GET / HTTP/1.0\r\nHost: {}\r\nConnection: close\r\n\r\n", name);
    crate::socket::kernel_send(link, request.as_bytes());

    let mut page = alloc::vec::Vec::new();
    let mut chunk = [0u8; 1024];
    let began = crate::time::cycles();
    while crate::time::ms_since(began) < 10_000 && page.len() < 32 * 1024 {
        let Some(n) = crate::socket::kernel_recv(link, &mut chunk) else { break };
        if n > 0 {
            page.extend_from_slice(&chunk[..n]);
            continue;
        }
        crate::time::spin_ms(2);
    }
    crate::socket::kernel_close(link);

    crate::serial_println!("  {} bytes", page.len());
    // The head of it, which is the part worth reading on a screen that
    // pages.
    for line in core::str::from_utf8(&page[..page.len().min(400)])
        .unwrap_or("<not text>")
        .lines()
        .take(8)
    {
        crate::serial_println!("    {}", line);
    }
}

/// Looks inside the card, and pokes it.
///
/// Sends one broadcast frame of its own making - not ARP, not anything
/// a network would answer, just sixty bytes with this card's address as
/// the sender - and reports the rings before and after. A card that
/// takes the descriptor back has read the ring; one that does not has
/// not, and those are the two halves the next piece of work divides on.
fn nic_cmd(_: &[&str], _ctx: &mut Ctx) {
    if !crate::net::present() {
        crate::serial_println!("  no card is driven on this machine");
        return;
    }
    match crate::net::heard() {
        Some((told, not)) => crate::serial_println!(
            "  it has interrupted {} times; {} times frames were found that it had said nothing of", told, not),
        None => crate::serial_println!("  it does not interrupt, and is asked every millisecond"),
    }
    crate::serial_println!("  before:");
    crate::net::diagnose();

    // A frame addressed to everybody, from us, of a type nothing uses.
    // Nothing should answer it; the question is only whether the card
    // accepts it and says it has gone.
    let mac = crate::net::mac();
    let mut frame = [0u8; 60];
    frame[0..6].copy_from_slice(&[0xFF; 6]);
    frame[6..12].copy_from_slice(&mac);
    frame[12..14].copy_from_slice(&0x88B5u16.to_be_bytes());
    for (i, b) in frame[14..].iter_mut().enumerate() {
        *b = i as u8;
    }
    let went = crate::net::send(&frame);
    crate::serial_println!("  sent a test frame: {}", if went { "taken" } else { "refused" });

    // A moment for the card to do something about it, and for anything
    // arriving to land.
    let began = crate::time::cycles();
    let mut arrived = 0;
    let mut buffer = [0u8; crate::net::FRAME];
    while crate::time::ms_since(began) < 1_000 {
        if let Some(n) = crate::net::poll(&mut buffer) {
            arrived += 1;
            if arrived <= 3 {
                crate::serial_println!(
                    "  a frame of {} bytes, to {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} type {:04x}",
                    n, buffer[0], buffer[1], buffer[2], buffer[3], buffer[4], buffer[5],
                    u16::from_be_bytes([buffer[12], buffer[13]]));
            }
        }
        crate::time::spin_ms(1);
    }
    crate::serial_println!("  {} frame(s) arrived in a second", arrived);

    crate::serial_println!("  after:");
    crate::net::diagnose();
}

/// Fetches a page over TLS.
///
/// Encrypted and authenticated both. The handshake refuses to finish
/// unless the certificate carries this name, is in date, and chains to a
/// root in the store, and unless the server proves it holds the key by
/// signing the transcript. A refusal prints which of those failed.
///
/// This said "encrypted, NOT authenticated" for a while, every time it
/// ran, because the difference between the two is easy to forget and a
/// padlock that means nothing is worse than no padlock. The line is gone
/// because the thing it was warning about is gone.
fn https_cmd(args: &[&str], _ctx: &mut Ctx) {
    let name = args.first().copied().unwrap_or("example.com");
    let Some(address) = crate::net::resolve_name(name, 5_000) else {
        crate::serial_println!("  {} did not resolve", name);
        return;
    };
    crate::serial_println!("  {} is {}", name, crate::net::dotted(address));
    crate::serial_println!("  random from {}", crate::random::describe());

    let began = crate::time::cycles();
    let Some(mut session) = crate::tls::connect(name, address, 443, 10_000) else {
        crate::serial_println!("  the handshake did not complete");
        return;
    };
    crate::serial_println!("  handshake done in {} ms",
                           crate::time::ms_since(began));

    let request = alloc::format!(
        "GET / HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: Muninn\r\n\r\n", name);
    if !session.write(request.as_bytes()) {
        crate::serial_println!("  the request would not go");
        return;
    }

    let mut page = alloc::vec::Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match session.read(&mut chunk, 8_000) {
            Some(0) => break,
            Some(n) => {
                page.extend_from_slice(&chunk[..n]);
                if page.len() > 64 * 1024 {
                    break;
                }
            }
            None => {
                crate::serial_println!("  a record did not verify - stopping");
                break;
            }
        }
    }
    session.close();

    crate::serial_println!("  {} bytes", page.len());
    for line in core::str::from_utf8(&page[..page.len().min(400)])
        .unwrap_or("<not text>")
        .lines()
        .take(8)
    {
        crate::serial_println!("    {}", line);
    }
}

/// Reads or writes the registry.
///
/// A colon separates the key from the value, because registry paths have
/// spaces in them - `Windows NT` is a real key - and without a separator
/// the second word of a path reads as the name of a value. Which is
/// exactly what happened: asking for the Windows version key reported no
/// such value, having taken half the path as one.
///
///   reg <path>                     what is under it
///   reg <path> : <name>            one value
///   reg <path> : <name> = <text>   write one
///   reg save                       write the file now
fn reg_cmd(args: &[&str], _ctx: &mut Ctx) {
    if args.first().is_some_and(|a| a.eq_ignore_ascii_case("save")) {
        crate::serial_println!("  {}",
            if crate::registry::save() { "written" } else { "could not write" });
        return;
    }
    let colon = args.iter().position(|a| *a == ":");
    let path = match colon {
        Some(at) => args[..at].join(" "),
        None => args.join(" "),
    };
    if path.is_empty() {
        crate::serial_println!("  reg <path> [: <name> [= <text>]]");
        crate::serial_println!("  for example: reg HKEY_LOCAL_MACHINE\\SOFTWARE");
        return;
    }

    if let Some(at) = colon {
        let rest = &args[at + 1..];
        let Some(name) = rest.first() else {
            crate::serial_println!("  a name after the colon, please");
            return;
        };
        // An equals sign means write.
        if let Some(eq) = rest.iter().position(|a| *a == "=") {
            let name = rest[..eq].join(" ");
            let value = rest[eq + 1..].join(" ");
            let mut bytes = value.clone().into_bytes();
            bytes.push(0);
            if crate::registry::set(&path, &name, crate::registry::REG_SZ, &bytes) {
                crate::serial_println!("  {}\\{} = \"{}\"", path, name, value);
                crate::serial_println!("  (kept at poweroff, or now with `reg save`)");
            } else {
                crate::serial_println!("  would not write");
            }
            return;
        }
        let name = rest.join(" ");
        match crate::registry::get(&path, &name) {
            Some((kind, data)) => crate::serial_println!("  {} = {}", name, shown(kind, &data)),
            None => crate::serial_println!("  no such value"),
        }
        return;
    }

    let has_subkeys = crate::registry::subkey(&path, 0).is_some();
    if !crate::registry::exists(&path) && !has_subkeys {
        crate::serial_println!("  no such key");
        return;
    }
    let mut at = 0;
    while let Some(name) = crate::registry::subkey(&path, at) {
        crate::serial_println!("  [{}]", name);
        at += 1;
        if at > 64 {
            break;
        }
    }
    let mut at = 0;
    let mut values = 0;
    while let Some((name, kind, data)) = crate::registry::value_at(&path, at) {
        let shown_name = if name.is_empty() { "(default)" } else { name.as_str() };
        crate::serial_println!("  {:<24} {}", shown_name, shown(kind, &data));
        at += 1;
        values += 1;
        if at > 64 {
            break;
        }
    }
    if values == 0 && at == 0 {
        crate::serial_println!("  (no values)");
    }
}

/// A value, written the way its kind means it.
fn shown(kind: u32, data: &[u8]) -> alloc::string::String {
    match kind {
        crate::registry::REG_SZ | crate::registry::REG_EXPAND_SZ => {
            let text = core::str::from_utf8(data).unwrap_or("<not text>");
            alloc::format!("\"{}\"", text.trim_end_matches('\0'))
        }
        crate::registry::REG_DWORD if data.len() >= 4 => {
            alloc::format!("{}", u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
        }
        crate::registry::REG_QWORD if data.len() >= 8 => {
            let mut eight = [0u8; 8];
            eight.copy_from_slice(&data[..8]);
            alloc::format!("{}", u64::from_le_bytes(eight))
        }
        _ => alloc::format!("{} byte(s)", data.len()),
    }
}

/// What the high precision timer is doing, and whether it keeps time.
///
/// Worth its own command because this is the one piece of hardware the
/// kernel reaches through the interpreter rather than through a table,
/// so "is it there" and "is the interpreter right" are the same
/// question on a machine whose firmware leaves the table out.
fn hpet_cmd(_args: &[&str], _ctx: &mut Ctx) {
    let Some(h) = crate::hpet::get() else {
        crate::println!("  no high precision timer was found at boot.");
        return;
    };
    crate::println!("  at {:#x}, vendor {:#06x}, revision {}", h.phys, h.vendor, h.revision);
    crate::println!("  {} comparators, {}-bit counter, {}",
        h.comparators, if h.wide { 64 } else { 32 },
        if h.running() { "running" } else { "stopped" });
    crate::println!("  {} femtoseconds a tick, so {} Hz", h.period, h.hz());

    // Against the TSC, which was itself measured against the PIT - so
    // three clocks, two of them derived from different hardware, and
    // the numbers either line up or something is wrong.
    h.start();
    let t0 = crate::time::cycles();
    let h0 = h.counter();
    crate::time::spin_ms(200);
    let h1 = h.counter();
    let t1 = crate::time::cycles();
    let ticks = h1.wrapping_sub(h0);
    let ns = h.to_nanos(ticks);
    let tsc_ns = (t1 - t0) * 1_000_000_000 / crate::time::hz();
    crate::println!("  over one measured interval:");
    crate::println!("    hpet  {:>12} ticks  = {:>9} us", ticks, ns / 1000);
    crate::println!("    tsc   {:>12} cycles = {:>9} us", t1 - t0, tsc_ns / 1000);
    let (big, small) = if ns > tsc_ns { (ns, tsc_ns) } else { (tsc_ns, ns) };
    let drift = if small == 0 { 100 } else { (big - small) * 10_000 / small };
    crate::println!("    they differ by {}.{:02}%", drift / 100, drift % 100);
}

/// What the firmware offers through WMI, and whether it is all there.
fn wmi_cmd(_args: &[&str], _ctx: &mut Ctx) {
    let Some(rsdp) = crate::acpi::rsdp() else {
        crate::println!("  the firmware gave no root pointer");
        return;
    };
    let space = crate::aml::load_everything(crate::memory::phys_offset(), rsdp);
    let found = crate::wmi::tables(&space);
    if found.is_empty() {
        crate::println!("  this firmware declares no _WDG, so it offers nothing through WMI.");
        return;
    }
    for (device, blocks) in &found {
        crate::println!("  {}  - {} entries", space.full_name(*device), blocks.len());
        for b in blocks {
            crate::println!("    {}", b.guid_text());
            if let Some(k) = b.known() {
                crate::println!("      {}", k);
            }
            match b.notify_id() {
                Some(n) => crate::println!("      event, notification {:#04x}, through _WED", n),
                None => crate::println!("      object id {}, {} instance(s){}",
                    core::str::from_utf8(&b.object_id).unwrap_or("??"),
                    b.instances,
                    if b.is_expensive() { ", expensive" } else { "" }),
            }
            for bound in crate::wmi::bind(&space, *device, b) {
                let name = core::str::from_utf8(&bound.name).unwrap_or("????");
                match (bound.node, bound.is_method) {
                    (Some(_), true) => crate::println!("      {:<18} {} -> {} args, {} bytes",
                        bound.purpose, name, bound.args, bound.body),
                    (Some(_), false) => {
                        crate::println!("      {:<18} {} -> a value of {} bytes",
                            bound.purpose, name, bound.size);
                        // A MOF is compressed class definitions. Left
                        // packed it says nothing; unpacked it names
                        // every method the firmware offers and what
                        // each one is for.
                        if let Some(node) = bound.node {
                            if let crate::aml::Kind::Named(v) = &space.nodes[node].kind {
                                show_mof(&space.bytes_of(v));
                            }
                        }
                    }
                    (None, _) => crate::println!("      {:<18} {} -> not defined", bound.purpose, name),
                }
            }
        }
    }
}

/// Unpack a binary MOF and show what the firmware calls things.
fn show_mof(bytes: &[u8]) {
    if bytes.len() < 16 || &bytes[0..4] != b"FOMB" {
        return;
    }
    match crate::bmof::unpack(bytes) {
        Ok((plain, signed)) => {
            crate::println!("        unpacked to {} bytes{}",
                plain.len(), if signed { "" } else { " (no final sync mark)" });
            // The codec against itself, on real data, on the machine.
            // Compressing what was just decompressed and reading it
            // back exercises both halves - and if the two sizes land
            // near each other, this understands the format the way
            // whatever produced the blob did.
            let again = crate::bmof::pack(&plain);
            let agrees = matches!(crate::bmof::unpack(&again),
                Ok((ref back, _)) if *back == plain);
            crate::println!("        recompressed to {} bytes (theirs: {}), round trip {}",
                again.len(), bytes.len(),
                if agrees { "matches" } else { "DISAGREES" });

            let names = crate::bmof::strings(&plain, 4);
            crate::println!("        {} strings inside:", names.len());
            let mut line = alloc::string::String::new();
            for n in &names {
                if line.len() + n.len() + 2 > 66 {
                    crate::println!("          {}", line);
                    line.clear();
                }
                if !line.is_empty() {
                    line.push_str(", ");
                }
                line.push_str(n);
            }
            if !line.is_empty() {
                crate::println!("          {}", line);
            }
        }
        Err(e) => crate::println!("        could not unpack: {}", e.text()),
    }
}

/// The firmware's own variables - what is in flash rather than in RAM.
///
/// Deliberately a command and not a boot step. Calling firmware
/// runtime code means running it with our page tables and on our
/// stack, and if the mapping is wrong the machine restarts rather than
/// faulting in any reportable way. A command that does that is one
/// crash and a reboot; a boot step that does it is a kernel that no
/// longer boots.
///
/// Reads only. `SetVariable` is in the firmware's table at a known
/// offset and is deliberately not wired up: writing the motherboard's
/// flash with a guessed name or a guessed value is one of the few
/// things this kernel could do that a power cycle would not undo.
fn uefi_cmd(words: &[&str], _ctx: &mut Ctx) {
    let (count, bytes) = crate::uefi::runtime_bytes();
    if count == 0 {
        crate::println!("  the firmware kept no runtime regions.");
        crate::println!("  that means this was a BIOS boot - there are no runtime services.");
        return;
    }
    crate::println!("  {} runtime regions, {} KiB of firmware code and data", count, bytes / 1024);

    let Some(f) = crate::uefi::find() else {
        crate::println!("  no EFI system table found in them.");
        return;
    };
    crate::println!("  system table at {:#x}, revision {}.{}",
        f.table, f.revision >> 16, f.revision & 0xFFFF);
    crate::println!("  runtime services at {:#x}", f.services);

    // The vendor string is UTF-16 in firmware memory, read through the
    // ordinary physical mapping - no runtime call needed, so this is
    // worth printing before anything risky happens.
    if f.vendor_ptr != 0 {
        let p = (crate::memory::phys_offset() + f.vendor_ptr).as_ptr::<u16>();
        let mut name = alloc::string::String::new();
        for i in 0..64 {
            let c = unsafe { core::ptr::read_volatile(p.add(i)) };
            if c == 0 { break }
            if let Some(ch) = char::from_u32(c as u32) { name.push(ch) }
        }
        crate::println!("  firmware vendor: {}", name);
    }

    if !crate::uefi::ready() {
        let mut mapper = unsafe {
            crate::memory::page_table(crate::memory::phys_offset())
        };
        let mut frames = crate::memory::GlobalFrames;
        match crate::uefi::prepare(&mut mapper, &mut frames) {
            Ok(pages) => crate::println!("  mapped {} pages of firmware to themselves", pages),
            Err(e) => { crate::println!("  {}", e); return }
        }
    }

    // One named variable, if asked for one - but not the word that
    // selects the inventory, which would otherwise be looked up as a
    // variable called "dump" and reported as missing.
    if let Some(&name) = words.first().filter(|w| **w != "dump" && **w != "set") {
        // Owned, because a near match replaces what was typed and the
        // corrected spelling has to live as long as the read.
        let mut name: alloc::string::String = name.into();
        // A GUID if one was given, otherwise find the name among the
        // variables the firmware lists and use the GUID it reports.
        //
        // Defaulting to the global namespace was wrong and wasted a
        // trip to the machine: a vendor's variables are in a vendor's
        // namespace, so the one variable this was built to read -
        // `GNVSProtocolDGPM` - would have come back "not found" while
        // sitting plainly in the dump two lines further down.
        let guid = match words.get(1) {
            Some(text) => match parse_guid(text) {
                Some(g) => g,
                None => { crate::println!("  could not read that as a GUID"); return }
            },
            None => match unsafe { crate::uefi::resolve(&f, &name) } {
                Some((e, true)) => e.guid,
                Some((e, false)) => {
                    crate::println!("  reading {} - the nearest name to {}", e.name, name);
                    name = e.name.clone();
                    e.guid
                }
                None => {
                    crate::println!("  no variable called {}", name);
                    suggest(&f, &name);
                    return;
                }
            },
        };
        match unsafe { crate::uefi::read(&f, &name, &guid) } {
            Ok((data, attrs)) => {
                crate::println!("  {} = {} bytes, attributes {:#x}", name, data.len(), attrs);
                crate::println!("    {}", hex_line(&data));
            }
            Err(s) => crate::println!("  {}: {}", name, crate::uefi::why(s)),
        }
        return;
    }

    // `uefi set <name> <hex>` writes one variable back.
    //
    // Deliberately awkward: the variable must already exist, the new
    // value must be exactly as long as the old one, and the GUID and
    // attributes are taken from the firmware's own description rather
    // than from anything typed here. Those three together mean the
    // worst this can do is put a different value of the right shape
    // where a value of that shape already was.
    //
    // It still writes flash, which a power cycle does not undo, so it
    // prints what it is about to do, does it, and reads it back.
    if words.first() == Some(&"set") {
        let (Some(&name), Some(&value)) = (words.get(1), words.get(2)) else {
            crate::println!("  uefi set <name> <hex bytes>, e.g. uefi set GNVSProtocolDGPM 02");
            return;
        };
        let Some(bytes_in) = from_hex(value) else {
            crate::println!("  could not read {:?} as hex bytes", value);
            return;
        };
        // A near match is good enough to read and not good enough to
        // write. Writing flash because a name was almost right is the
        // kind of helpfulness nobody wants.
        let found = match unsafe { crate::uefi::resolve(&f, name) } {
            Some((e, true)) => e,
            Some((e, false)) => {
                crate::println!("  no variable called {} - did you mean {}?", name, e.name);
                crate::println!("  not writing on a near miss. type the name exactly.");
                return;
            }
            None => {
                crate::println!("  no variable called {} - this will not create one", name);
                suggest(&f, name);
                return;
            }
        };
        if found.trouble != 0 {
            crate::println!("  {} cannot be read at runtime ({}), so it will not be written",
                name, crate::uefi::why(found.trouble));
            return;
        }
        if bytes_in.len() != found.size {
            crate::println!("  {} is {} bytes and you gave {} - refusing to change its length",
                name, found.size, bytes_in.len());
            return;
        }
        let before = unsafe { crate::uefi::read(&f, name, &found.guid) };
        crate::println!("  {} [{}]", name, found.guid.text());
        crate::println!("    attributes {:#x} ({}), {} bytes",
            found.attributes, found.flags(), found.size);
        if let Ok((ref old, _)) = before {
            crate::println!("    was: {}", hex_line(old));
        }
        crate::println!("    now: {}", hex_line(&bytes_in));

        match unsafe {
            crate::uefi::write(&f, name, &found.guid, found.attributes, &bytes_in)
        } {
            Ok(()) => {
                // Read back, because a firmware that accepts a write and
                // ignores it reports success either way.
                match unsafe { crate::uefi::read(&f, name, &found.guid) } {
                    Ok((after, _)) if after == bytes_in =>
                        crate::println!("    written, and it reads back as what was written"),
                    Ok((after, _)) =>
                        crate::println!("    the firmware took the write and kept {} instead",
                            hex_line(&after)),
                    Err(e) => crate::println!("    written, but could not read it back: {}",
                        crate::uefi::why(e)),
                }
            }
            Err(e) => crate::println!("    refused: {}", crate::uefi::why(e)),
        }
        return;
    }

    // `uefi dump` reads every variable and prints a fingerprint of
    // each, which is what makes two boots comparable. Printing the
    // bytes would bury the log - a signature database runs to tens of
    // kilobytes - and a number per variable diffs just as well.
    if words.first() == Some(&"dump") {
        match unsafe { crate::uefi::inventory(&f, 1024) } {
            Ok(list) => {
                crate::println!("  {} variables, with a fingerprint of each:", list.len());
                crate::println!("    {:<36} {:>6} {:<22} {}",
                    "name", "bytes", "flags", "fingerprint");
                for e in &list {
                    if e.trouble != 0 {
                        crate::println!("    {:<36} {:>6} {:<22} {}",
                            e.name, "-", "-", crate::uefi::why(e.trouble));
                    } else {
                        crate::println!("    {:<36} {:>6} {:<22} {:016x}",
                            e.name, e.size, e.flags(), e.mark);
                    }
                }
                crate::println!("  guids:");
                let mut seen: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
                for e in &list {
                    let g = e.guid.text();
                    if !seen.contains(&g) {
                        let n = list.iter().filter(|o| o.guid.text() == g).count();
                        crate::println!("    {}  ({} variables)", g, n);
                        seen.push(g);
                    }
                }
            }
            Err(s) => crate::println!("  could not read them: {}", crate::uefi::why(s)),
        }
        return;
    }

    match unsafe { crate::uefi::variables(&f, 1024) } {
        Ok(list) => {
            crate::println!("  {} variables:", list.len());
            for v in &list {
                crate::println!("    {:<34} {}", v.name, v.guid.text());
            }
            crate::println!("  `uefi dump` reads each one and fingerprints it, for comparing boots.");
        }
        Err(s) => crate::println!("  could not list them: {}", crate::uefi::why(s)),
    }
}

fn hex_line(data: &[u8]) -> alloc::string::String {
    let mut s = alloc::string::String::new();
    for b in data.iter().take(32) {
        s.push_str(&alloc::format!("{:02x} ", b));
    }
    if data.len() > 32 {
        s.push_str("...");
    }
    s
}

/// A GUID as people write it, back into the bytes UEFI keeps.
fn parse_guid(text: &str) -> Option<crate::uefi::Guid> {
    let clean: alloc::vec::Vec<u8> = text.bytes()
        .filter(|b| b.is_ascii_hexdigit())
        .collect();
    if clean.len() != 32 {
        return None;
    }
    let nibble = |b: u8| -> u8 {
        match b { b'0'..=b'9' => b - b'0', b'a'..=b'f' => b - b'a' + 10, _ => b - b'A' + 10 }
    };
    let mut raw = [0u8; 16];
    for i in 0..16 {
        raw[i] = nibble(clean[i * 2]) << 4 | nibble(clean[i * 2 + 1]);
    }
    // The first three fields are stored little-endian.
    raw[0..4].reverse();
    raw[4..6].reverse();
    raw[6..8].reverse();
    Some(crate::uefi::Guid(raw))
}

/// Hex bytes as people write them, with or without spaces.
fn from_hex(text: &str) -> Option<alloc::vec::Vec<u8>> {
    let digits: alloc::vec::Vec<u8> = text.bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b':' && *b != b',')
        .collect();
    if digits.is_empty() || digits.len() % 2 != 0 || !digits.iter().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let nibble = |b: u8| -> u8 {
        match b { b'0'..=b'9' => b - b'0', b'a'..=b'f' => b - b'a' + 10, _ => b - b'A' + 10 }
    };
    Some(digits.chunks(2).map(|p| nibble(p[0]) << 4 | nibble(p[1])).collect())
}

/// Names close to one that was not found.
fn suggest(f: &crate::uefi::Firmware, name: &str) {
    let close = unsafe { crate::uefi::near(f, name, 8) };
    if close.is_empty() {
        crate::println!("  nothing with a similar name. `uefi dump` lists them all.");
    } else {
        crate::println!("  did you mean one of these?");
        for n in &close {
            crate::println!("    {}", n);
        }
    }
}

/// The vendor interface, through the firmware's own WMNB method.
///
/// Reads are free: `DSTS` on a device id reports its state and tells
/// the truth about devices this machine does not have. Writes go
/// through `DEVS` and change hardware, so they take the word `set` and
/// an explicit value rather than happening because an id was typed.
fn asus_cmd(words: &[&str], _ctx: &mut Ctx) {
    let Some(rsdp) = crate::acpi::rsdp() else {
        crate::println!("  the firmware gave no root pointer");
        return;
    };
    let mut space = crate::aml::load_everything(crate::memory::phys_offset(), rsdp);
    let mut machine = crate::aml::Real::new(crate::memory::phys_offset());

    if space.find("\\_SB.ATKD.WMNB").is_none() {
        crate::println!("  this firmware has no \\_SB.ATKD.WMNB - nothing to call.");
        return;
    }
    crate::fan::announce(&mut space, &mut machine);

    match (words.first().copied(), words.get(1), words.get(2)) {
        // Every device the firmware's own dispatch chains mention,
        // with what each one answers right now.
        (Some("list"), _, _) | (None, _, _) => {
            let readable = crate::asus::devices(&space, crate::asus::DSTS);
            let writable = crate::asus::devices(&space, crate::asus::DEVS);
            crate::println!("  {} devices can be read, {} can be written",
                readable.len(), writable.len());
            let mut present = 0;
            for id in &readable {
                match crate::asus::read(&mut space, &mut machine, *id) {
                    Ok(a) => {
                        if a.present() { present += 1 }
                        let w = if writable.contains(id) { "rw" } else { "r " };
                        match crate::asus::describe(*id) {
                            Some(k) => crate::println!("    {:<9} {:#010x} {} {}   {}{}",
                                k.name, id, w, a.described(k.inverted), k.what,
                                if k.sure { "" } else { "  [unverified]" }),
                            None if a.present() =>
                                crate::println!("    {:<9} {:#010x} {} {}", "", id, w, a.text()),
                            None => {}
                        }
                    }
                    Err(e) => crate::println!("    {:#010x}    {}", id, e.text()),
                }
            }
            crate::println!("  {} of them are fitted on this machine", present);
            crate::println!("  (ids with nothing fitted are hidden; `asus read <id>` shows any)");
        }
        (Some("names"), _, _) => {
            crate::println!("  names that can be used in place of an id:");
            for k in crate::asus::KNOWN {
                crate::println!("    {:<9} {:#010x}  {}{}",
                    k.name, k.id, k.what,
                    if k.sure { "" } else { "  [unverified]" });
            }
            crate::println!("  [unverified] means the name matches what Linux calls that id,");
            crate::println!("  and was not established on this machine. Fine to read, think");
            crate::println!("  twice before writing.");
        }
        (Some("read"), Some(id), _) => match crate::asus::by_name(id) {
            Some(id) => match crate::asus::read(&mut space, &mut machine, id) {
                Ok(a) => {
                    let inv = crate::asus::describe(id).map_or(false, |k| k.inverted);
                    crate::println!("  {:#010x} = {}", id, a.described(inv));
                    if let Some(k) = crate::asus::describe(id) {
                        crate::println!("    {} - {}", k.name, k.what);
                        if !k.sure {
                            crate::println!("    this name comes from Linux's driver and was \
                                             not established on this machine");
                        }
                    }
                }
                Err(e) => crate::println!("  {}", e.text()),
            },
            None => crate::println!("  could not read {:?} as a number", id),
        },
        (Some("set"), Some(id), Some(value)) => {
            let (Some(id), Some(value)) = (crate::asus::by_name(id), parse_u32(value)) else {
                crate::println!("  could not read those as numbers");
                return;
            };
            if !crate::asus::devices(&space, crate::asus::DEVS).contains(&id) {
                crate::println!("  {:#010x} is not in this firmware's DEVS chain - \
                                 it cannot be written", id);
                return;
            }
            let inv = crate::asus::describe(id).map_or(false, |k| k.inverted);
            if let Ok(a) = crate::asus::read(&mut space, &mut machine, id) {
                crate::println!("  {:#010x} was {}", id, a.described(inv));
            }
            match crate::asus::set(&mut space, &mut machine, id, value) {
                Ok(a) => {
                    crate::println!("  DEVS answered {:#010x}", a.raw);
                    // The write is a request. What the device says
                    // afterwards is the answer.
                    match crate::asus::read(&mut space, &mut machine, id) {
                        Ok(a) => crate::println!("  {:#010x} is now {}", id, a.described(inv)),
                        Err(e) => crate::println!("  could not read it back: {}", e.text()),
                    }
                }
                Err(e) => crate::println!("  {}", e.text()),
            }
        }
        _ => {
            crate::println!("  asus [list | names | read <id> | set <id> <value>]");
            crate::println!("  <id> may be a name from `asus names`, or 0x... , or decimal");
        }
    }
}

/// The kernel's own code against the copy kept of it.
fn own_cmd(words: &[&str], _ctx: &mut Ctx) {
    match words.first().copied() {
        Some("trip") => crate::println!("  own: one bit of a line nothing reads {}", if crate::own::trip() { "is changed; the watcher finds it within seconds" } else { "could not be changed" }),
        Some("all") => match crate::own::look_at_all() {
            Some(n) => crate::println!("  own: everything compared, {} byte(s) changed", n),
            None => crate::println!("  own: there is no copy to compare with"),
        },
        _ => {}
    }
    let (watched, times, bytes) = crate::own::state();
    crate::println!("  own: {} KiB of the kernel watched; found changed {} time(s), {} byte(s) in all", watched / 1024, times, bytes);
    crate::println!("  own: a kernel thread's saved registers found changed {} time(s), {} of them inside the interrupt nothing puts off", crate::own::frames(), crate::own::unsaid());
}

/// Counts wrong answers under each way of running the processor.
fn arith_cmd(words: &[&str], _ctx: &mut Ctx) {
    use crate::idle::{self, Mode};
    if words.first() == Some(&"trip") {
        crate::arith::trip();
        return crate::arith::tell();
    }
    let ms = words.first().and_then(|w| w.parse::<u64>().ok()).unwrap_or(8).clamp(1, 600) * 1000;
    crate::arith::registers();
    let was = idle::mode();
    let try_it = |what: &str, all: bool, flat: bool| {
        let (done, wrong) = crate::arith::ask(all, flat, ms);
        crate::println!("  arith: {:<44} {:>11} answers, {} wrong", what, done, wrong);
        crate::arith::tell();
    };
    idle::set_mode(Mode::Halt);
    try_it("core 0, asleep in between", false, false);
    try_it("every core, asleep in between", true, false);
    idle::set_mode(Mode::Spin);
    idle::kick_all();
    try_it("core 0, no core ever asleep", false, false);
    idle::set_mode(Mode::Halt);
    try_it("core 0, flat out", false, true);
    try_it("every core, flat out", true, true);
    if crate::boost::there() {
        let by_itself = crate::boost::by_itself();
        crate::boost::decide_by_itself(false);
        crate::boost::set(false);
        try_it("core 0, asleep in between, boost off", false, false);
        crate::boost::set(true);
        crate::boost::decide_by_itself(by_itself);
    }
    idle::set_mode(was);
    crate::println!("  arith: {} wrong since the machine was started", crate::arith::wrongs());
}

/// What the cores do with nothing to do, and what it costs.
fn idle_cmd(words: &[&str], _ctx: &mut Ctx) {
    use crate::idle::{self, Mode};
    use core::sync::atomic::Ordering;
    // Over three seconds: the watts, and how much of the time the cores
    // were stopped.
    let measure = |m: Mode| {
        idle::set_mode(m);
        let tally = || {
            idle::TALLY.iter().map(|t| [t.stops.load(Ordering::Relaxed) as u64, t.deep.load(Ordering::Relaxed) as u64,
                t.cycles.load(Ordering::Relaxed), t.kicked.load(Ordering::Relaxed) as u64]).collect::<alloc::vec::Vec<_>>()
        };
        let before = tally();
        crate::power::tenths_of_a_watt();
        let began = crate::time::cycles();
        let until = began + crate::time::ms(3000);
        while crate::time::cycles() < until {
            crate::thread::arm(crate::thread::Wait::Until(until));
            crate::thread::sleep();
        }
        let watts = crate::power::tenths_of_a_watt();
        let took = crate::time::cycles() - began;
        let after = tally();
        let cores = crate::percpu::all().count();
        let by = |i: usize| after.iter().zip(&before).map(|(a, b)| a[i].wrapping_sub(b[i])).sum::<u64>();
        let least = after.iter().zip(&before).take(cores).map(|(a, b)| (a[2] - b[2]) * 100 / took).min().unwrap_or(0);
        crate::println!("  {:<5} {}; stopped {}% of the time over {} cores, the busiest {}%; {} stops a second ({} deep), {} started by another core",
            m.name(),
            match watts { Some(t) => alloc::format!("{}.{} W", t / 10, t % 10), None => "no count of the power here".into() },
            by(2) * 100 / took / cores.max(1) as u64, cores, least, by(0) / 3, by(1) / 3, by(3) / 3);
    };
    let was = idle::mode();
    match words.first().copied() {
        None => {
            match idle::deeper() {
                Some(d) => crate::println!("  the firmware's C2 is port {:#x}, {} us to wake", d.port, d.latency),
                None => crate::println!("  no C2 to use here - deep is halt"),
            }
            measure(was);
        }
        Some("measure") => {
            for m in Mode::ALL {
                measure(m);
            }
            idle::set_mode(was);
            crate::println!("  back on {}", was.name());
        }
        Some(w) => match Mode::ALL.into_iter().find(|m| m.name() == w) {
            Some(m) => {
                idle::set_mode(m);
                idle::kick_all();
                crate::println!("  {} from now on; it was {}", m.name(), was.name());
            }
            None => crate::println!("  idle [spin | halt | deep | measure]"),
        },
    }
}

/// The fans: how they turn, and which of ASUS's curves they follow.
fn boost_cmd(words: &[&str], _ctx: &mut Ctx) {
    use crate::boost;
    if !boost::there() {
        crate::println!("  this processor has no boost this kernel may touch");
        return;
    }
    match words.first() {
        None => {}
        Some(&w @ ("on" | "off")) => {
            boost::decide_by_itself(false);
            let (agreed, cores) = boost::set(w == "on");
            crate::println!("  {} on {} of {} cores, until you say otherwise", w, agreed, cores);
        }
        Some(&"auto") => {
            boost::cap(None);
            boost::decide_by_itself(true);
            crate::println!("  on, but for when the card is hot enough to slow itself down");
        }
        Some(&"cap") if words.get(1).is_some_and(|w| w.parse::<u32>().is_ok()) => {
            let mhz = words[1].parse().unwrap_or(0);
            let (agreed, cores) = boost::cap(Some(mhz).filter(|m| *m != 0));
            crate::println!("  {} on {} of {} cores", boost::limit_text(), agreed, cores);
        }
        Some(&"sweep") => {
            let seconds = words.get(1).and_then(|w| w.parse().ok()).unwrap_or(20u32).clamp(5, 120);
            crate::println!("  {}", if boost::sweep(seconds) { "waiting for a program to draw for twenty seconds" }
                else { "not here, or one is under way" });
            return;
        }
        Some(_) => {
            crate::println!("  boost [auto | on | off | cap <MHz> | sweep <seconds>]");
            return;
        }
    }
    if let Some((s, base)) = boost::scale_here() {
        crate::println!("  this core: {} is {} MHz, it can do {} and little as {}", s.nominal, base, s.highest, s.lowest);
    }
    let mhz = boost::mhz_here();
    crate::println!("  boost is {} here; this core flat out: {} MHz", if boost::on_here() { "on" } else { "off" },
        mhz.map_or("uncounted".into(), |m| alloc::format!("{}", m)));
}

fn fan_cmd(words: &[&str], _ctx: &mut Ctx) {
    use crate::fan::{self, Fan, Mode};
    let wanted = match words.first() {
        Some(&"auto") => {
            let _alone = fan::writing();
            crate::println!("  {}", if fan::hand_back() { "the controller runs the fans by its own judgement" }
                else { "this machine has no fan controller this kernel knows" });
            return;
        }
        Some(w) => match Mode::by_name(w) {
            Some(m) => Some(m),
            None => {
                crate::println!("  fan [auto | silent | balanced | turbo]");
                return;
            }
        },
        None => None,
    };
    // Once to begin counting the power, once to read it.
    fan::now();
    let until = crate::time::cycles() + crate::time::ms(500);
    while crate::time::cycles() < until {
        crate::thread::arm(crate::thread::Wait::Until(until));
        crate::thread::sleep();
    }
    let said = fan::now();
    crate::println!("  {}", if said.is_empty() { "this machine has no gauges this kernel knows" } else { &said });

    let Some(rsdp) = crate::acpi::rsdp() else {
        crate::println!("  the firmware gave no root pointer");
        return;
    };
    let mut space = crate::aml::load_everything(crate::memory::phys_offset(), rsdp);
    let mut machine = crate::aml::Real::new(crate::memory::phys_offset());
    if space.find("\\_SB.ATKD.WMNB").is_none() {
        crate::println!("  this firmware has no \\_SB.ATKD.WMNB - the fans are its own business");
        return;
    }
    fan::announce(&mut space, &mut machine);
    if let Some(mode) = wanted {
        // Whoever kept the last one stops before this one is written.
        let _alone = fan::writing();
        fan::hand_back();
        match fan::follow(&mut space, &mut machine, mode) {
            Ok(curves) => {
                for (f, c) in Fan::BOTH.into_iter().zip(&curves) {
                    crate::println!("  {} fan on {}, read back the same: {}", f.name(), mode.name(), c.text());
                }
                fan::keep();
                crate::println!("  until something is hot, and again half a minute after it");
            }
            Err(why) => {
                crate::println!("  the fans were not put on {}: {}", mode.name(), why);
                return;
            }
        }
        return;
    }
    for f in Fan::BOTH {
        for mode in Mode::ALL {
            match fan::factory(&mut space, &mut machine, f, mode) {
                Ok(c) => crate::println!("  {} fan, {}: {}", f.name(), mode.name(), c.text()),
                Err(why) => crate::println!("  {} fan, {}: {}", f.name(), mode.name(), why),
            }
        }
        if let Some(c) = fan::held(&mut space, &mut machine, f) {
            crate::println!("  {} fan, last handed over: {}", f.name(), c.text());
        }
    }
}

/// A number written as decimal or as hex with 0x in front.
/// The graphics card's own ROM.
///
/// Read through `_ROM` on the graphics device, which is the interface
/// the platform publishes for precisely this - not a shadow copy, not
/// an aperture this kernel enabled, and nothing that touches a card
/// that may be driving the screen.
///
/// What is in it is the reason to want it: the device initialisation
/// scripts in the vendor's own bytecode, the memory timings for the
/// chips actually on this board, the clock and voltage states, and
/// which display outputs exist and how they are wired. It is the
/// particulars that cannot be derived from the chip, written down by
/// the people who built the board.
fn vbios_cmd(words: &[&str], _ctx: &mut Ctx) {
    let Some(rsdp) = crate::acpi::rsdp() else {
        crate::println!("  the firmware gave no root pointer.");
        return;
    };
    let mut space = crate::aml::load_everything(crate::memory::phys_offset(), rsdp);
    let mut machine = crate::aml::Real::new(crate::memory::phys_offset());

    let providers = crate::vbios::rom_providers(&space);
    if providers.is_empty() {
        crate::println!("  no device in the namespace offers a _ROM method.");
    } else {
        crate::println!("  devices offering a ROM:");
        for p in &providers {
            crate::println!("    {}", p);
        }
    }

    // The shadowed copies as well, because they are free and they are a
    // cross-check: two routes to the same bytes that disagree is worth
    // knowing about, and a shadow that is present when _ROM is absent
    // is better than nothing.
    let shadows = crate::vbios::images();
    if shadows.is_empty() {
        crate::println!("  nothing shadowed at 0xc0000.");
    } else {
        for r in &shadows {
            crate::println!("  shadowed at {:#07x}: {} bytes, for {:04x}:{:04x}, \
type {:#04x}{}",
                r.at, r.len, r.vendor, r.device, r.kind,
                if r.last { ", last image" } else { ", more follow" });
        }
    }

    for device in &providers {
        // 128 KiB is more than any video ROM and the method stops
        // short when it runs out, so asking for too much is how you
        // find out how much there is.
        match crate::vbios::through_acpi(&mut space, &mut machine, device, 128 * 1024) {
            Some(bytes) => {
                crate::println!("  {}._ROM returned {} bytes", device, bytes.len());
                let head = bytes.len().min(16);
                let mut line = alloc::string::String::new();
                for b in &bytes[..head] {
                    line.push_str(&alloc::format!("{:02x} ", b));
                }
                crate::println!("    starts {}", line);
                if bytes.len() >= 2 && bytes[0] == 0x55 && bytes[1] == 0xAA {
                    crate::println!("    a valid option ROM signature");
                } else {
                    crate::println!("    NOT an option ROM signature - the method answered \
something, but not a ROM");
                }
                // The marks worth reporting: the vendor string, and the
                // table every NVIDIA ROM carries.
                for (what, mark) in [("NVIDIA", &b"NVIDIA"[..]), ("the BIT table", &b"BIT"[..]),
                                     ("a PCIR structure", &b"PCIR"[..])] {
                    match crate::vbios::find(&bytes, mark) {
                        Some(at) => crate::println!("    {} at {:#x}", what, at),
                        None => crate::println!("    no {}", what),
                    }
                }
                if words.first().copied() == Some("save") {
                    let name = alloc::format!("VBIOS.ROM");
                    match crate::vfs::write(&name, &bytes) {
                        Some(vol) => crate::println!("    written to {} on {}", name, vol),
                        None => crate::println!("    could not write it anywhere"),
                    }
                }
            }
            None => crate::println!("  {}._ROM answered nothing", device),
        }
    }

    if words.first().copied() != Some("save") {
        crate::println!("  `vbios save` writes it to the stick.");
    }
}

/// The integrated graphics, asked about itself.
///
/// Reads only, with one exception named in `amd.rs`: reaching the
/// card's own memory means writing an address register. Nothing here
/// writes anything the card acts on.
fn amd_cmd(words: &[&str], _ctx: &mut Ctx) {
    let all = crate::pci::scan();
    let Some(d) = all.iter().find(|d| d.vendor == 0x1002 && d.class == 0x03) else {
        crate::println!("  no AMD display adapter on this machine.");
        return;
    };
    let mut mapper = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };
    let mut frames = crate::memory::GlobalFrames;
    let Some(card) = crate::amd::open(d, &mut mapper, &mut frames) else {
        crate::println!("  its register window could not be mapped.");
        return;
    };
    crate::println!("  {:02x}:{:02x}.{}  {}",
        d.at.bus, d.at.device, d.at.function, card.describe());

    match words.first().copied() {
        Some("read") => {
            let Some(off) = words.get(1).and_then(|w| parse_u32(w)) else {
                crate::println!("  amd read <offset>, e.g. amd read 0x41000");
                return;
            };
            crate::println!("  {:#07x} = {:#010x}", off, card.read(off as u64));
        }
        Some("mem") => {
            let Some(at) = words.get(1).and_then(|w| parse_u32(w)) else {
                crate::println!("  amd mem <address>, e.g. amd mem 0x1fff0000");
                return;
            };
            crate::println!("  card memory {:#010x} = {:#010x}", at, card.read_memory(at as u64));
        }
        Some("discover") => discover(&card),
        Some("sweep") => {
            let step = words.get(1).and_then(|w| parse_u32(w)).unwrap_or(4096).max(4) as u64;
            let runs = crate::amd::sweep(&card, step);
            crate::println!("  {} regions, one dword per {} bytes:", runs.len(), step);
            for r in &runs {
                crate::println!("    {:#07x}-{:#07x}  {:<9} {}",
                    r.from, r.to + step - 1, r.kind.name(),
                    match r.kind {
                        crate::amd::Answer::Data(_) => alloc::format!("{:#010x}", r.first),
                        _ => alloc::string::String::new(),
                    });
            }
        }
        _ => {
            crate::println!("  amd sweep [step]      sample the register window");
            crate::println!("  amd read <offset>     one register");
            crate::println!("  amd mem <address>     one dword of the card's own memory");
            crate::println!("  amd discover          find the card's description of itself");
        }
    }
}

/// Look for the table in which the card describes its own blocks.
///
/// The table sits a fixed distance below the top of the card's memory,
/// and how much memory there is would normally be read from a register
/// whose address is in the table. So the circle is broken by trying
/// the sizes an integrated adapter is actually given - a carve-out of
/// system memory, always a round number - and looking at the fixed
/// offset below each.
///
/// If none of them hold the signature, a strided scan follows. Slower
/// and less certain, and worth doing because a found table answers
/// every remaining question about this chip at once: which blocks
/// exist, which version each is, and where its registers are. That is
/// the difference between reading a datasheet and asking the hardware.
fn discover(card: &crate::amd::Card) {
    // 64 KiB below the top, which is where the driver that AMD
    // publishes looks for it.
    const BELOW_TOP: u64 = crate::amd::DISCOVERY_BELOW_TOP;
    const MIB: u64 = 1024 * 1024;

    // How much memory there is, measured. Printed first because every
    // other number here is relative to it.
    let size = crate::amd::memory_size(card);
    crate::println!("  the card answers up to {} MiB of its own memory", size / MIB);
    crate::println!("  looking at the usual sizes first:");
    for mb in [256u64, 512, 1024, 2048, 3072, 4096, 6144, 8192] {
        let top = mb * MIB;
        let at = top - BELOW_TOP;
        let v = card.read_memory(at);
        let hit = v == crate::amd::DISCOVERY_SIGNATURE;
        crate::println!("    {:>5} MiB -> {:#012x} = {:#010x}{}", mb, at, v,
            if hit { "   <- found it" } else { "" });
        if hit {
            show_discovery(card, at);
            return;
        }
    }

    crate::println!("  not at any of those. scanning backwards from 4 GiB in 1 MiB steps...");
    let (found, looked) =
        crate::amd::find_discovery(card, 4 * 1024 * MIB - BELOW_TOP, 4 * 1024 * MIB, MIB);
    match found {
        Some(at) => {
            crate::println!("  found at {:#012x} after {} places", at, looked);
            show_discovery(card, at);
        }
        None => {
            crate::println!("  nothing in {} places. either the table is elsewhere, or the", looked);
            crate::println!("  indirect read is not reaching the card's memory - and those");
            crate::println!("  two look identical from here, which is worth saying out loud.");
        }
    }
}

/// The first words of the table, printed raw.
///
/// Not parsed yet. A structure read out of hardware is worth looking at
/// before it is interpreted, because the interpretation is the part
/// most likely to be wrong and the raw bytes are the part that can be
/// checked later.
fn show_discovery(card: &crate::amd::Card, at: u64) {
    // Taken apart first, raw afterwards. The parse is the part most
    // likely to be wrong, so the bytes stay in the log beside it to be
    // checked against.
    match crate::amd::describe(card, at) {
        Some(d) => {
            crate::println!("  the card describes itself: version {}.{}, {} bytes, {} die(s), table version {}", d.major, d.minor, d.size, d.dies, d.table_version);
            for (i, (off, size)) in d.tables.iter().enumerate() {
                if *off != 0 {
                    let what = match i {
                        0 => "the block list",
                        1 => "graphics configuration",
                        2 => "what was harvested",
                        3 => "video engines",
                        4 => "the last-level cache",
                        5 => "memory partitions",
                        _ => "reserved memory",
                    };
                    crate::println!("    table {}: {:#06x}, {} bytes - {}",
                        i, off, size, what);
                }
            }
            crate::println!("  {} blocks:", d.blocks.len());
            for b in &d.blocks {
                let bases: alloc::vec::Vec<alloc::string::String> =
                    b.bases.iter().map(|a| alloc::format!("{:#010x}", a)).collect();
                crate::println!("    {:>3}.{:<2} v{}.{}.{:<2} {:<42} {}",
                    b.hw_id, b.instance, b.major, b.minor, b.revision,
                    b.name(), bases.join(" "));
            }
        }
        None => crate::println!("  the table would not parse."),
    }

    crate::println!("  the table, as it is:");
    // Sixteen rows rather than eight: the header is followed by a list
    // of the tables it points at, and cutting the dump short would
    // print the signature and hide the part that matters.
    for row in 0..16u64 {
        let mut line = alloc::string::String::new();
        for col in 0..4u64 {
            line.push_str(&alloc::format!(" {:08x}",
                card.read_memory(at + (row * 4 + col) * 4)));
        }
        crate::println!("    +{:#05x} {}", row * 16, line);
    }
}

/// `audio mixer`: what the mixer is doing and what it costs.
fn audio_mixer() {
    let Some(about) = crate::sound::ready() else {
        crate::println!("  nothing to play on.");
        return;
    };
    let s = crate::sound::state();
    crate::println!("  codec {:#010x}, {} Hz, {} frames a period; {}", about.codec, about.rate, about.period,
        if s.on { "playing" } else { "stopped" });
    crate::println!("  {} stream(s), {} running", s.streams, s.running);
    crate::println!("  {} interrupts{}, {} times too late, {} times the chip complained",
        s.interrupts, if s.deaf { " (its position is looked at instead)" } else { "" }, s.late, s.trouble);
    crate::println!("  mixes {} frames ahead, of which the chip reads {} early", s.margin + s.fifo, s.fifo);
    if s.goes > 0 {
        crate::println!("  {} us a period on average, {} at most",
            crate::time::us_between(0, s.spent / s.goes), crate::time::us_between(0, s.longest));
    }
}

/// `audio song [on [loudness] | off]`: what is to be heard if the machine
/// stops (`song.rs`).
fn audio_song(words: &[&str]) {
    match words.first().copied() {
        Some("on") => {
            // In thousandths of full scale. Forty is about as loud as
            // somebody talking quietly.
            let loud = words.get(1).and_then(|w| parse_u32(w)).unwrap_or(40).min(500);
            if !crate::song::begin(loud as i32 * 32_767 / 1000) {
                crate::println!("  nothing to sing with.");
                return;
            }
        }
        Some("off") => crate::song::end(),
        _ => {}
    }
    let s = crate::song::state();
    crate::println!("  the song is {}", if s.on { "being held back" } else { "off" });
    if s.pushes > 0 {
        crate::println!("  pushed {} times, {} us each; {} ms at most between two (it is heard after 1200)",
            s.pushes, crate::time::us_between(0, s.spent / s.pushes), crate::time::us_between(0, s.longest) / 1000);
    }
}

/// The sound codec, and a tone through it.
///
/// `audio` on its own surveys: every HD Audio controller on the
/// machine, what each codec's graph looks like, and which way out this
/// kernel would take. `audio play` takes that way out and puts a sine
/// wave down it, which is the only part of audio a machine cannot
/// check for itself.
///
/// All of those want the controller to themselves, so the mixer lets go of
/// it first and takes it up again when a program next plays. `audio mixer`
/// and `audio volume` are about the mixer itself.
fn audio_cmd(words: &[&str], _ctx: &mut Ctx) {
    match words.first().copied() {
        Some("mixer") => return audio_mixer(),
        Some("song") => return audio_song(&words[1..]),
        Some("volume") => {
            if let Some(percent) = words.get(1).and_then(|w| parse_u32(w)) {
                crate::sound::set_volume(percent.min(100));
            }
            let (percent, muted) = crate::sound::volume();
            crate::println!("  volume {}%{}", percent, if muted { ", muted" } else { "" });
            return;
        }
        _ => {}
    }
    if !crate::sound::release() {
        crate::println!("  something is playing. `audio mixer` says how much; try again when it has stopped.");
        return;
    }
    let all = crate::pci::scan();
    let (own, screens) = crate::audio::controllers(&all);
    if own.is_empty() && screens.is_empty() {
        crate::println!("  no HD Audio controller on this machine.");
        return;
    }
    let mut mapper = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };

    // A graphics device's audio function is listed and not opened.
    // Resetting one is resetting part of a working display, and it
    // cost a monitor and a standby-rail drain to learn that. `audio
    // hdmi` opens them anyway, for when that is genuinely the thing
    // you want - but it has to be asked for by name.
    let hdmi = words.first().copied() == Some("hdmi");
    for d in &screens {
        crate::println!("  {:02x}:{:02x}.{}  {:04x}:{:04x}  a display's audio function{}",
            d.at.bus, d.at.device, d.at.function, d.vendor, d.id,
            if hdmi { "" } else { " - not opened; `audio hdmi` if you mean it" });
    }
    let reach: alloc::vec::Vec<&crate::pci::Device> = if hdmi {
        own.iter().chain(screens.iter()).copied().collect()
    } else {
        own.clone()
    };

    // `audio why`: what a start on which no codec answers tries and says,
    // on this one. The link is reset and the controller's power taken and
    // given back, by the firmware too, so it is also whether a codec that
    // works comes through all of that - and, on the laptop, what every
    // line of a bad start reads on a good one.
    if words.first().copied() == Some("why") {
        for d in &own {
            let mut frames = crate::memory::GlobalFrames;
            let Some(mut c) = crate::hda::open(d, &mut mapper, &mut frames) else {
                crate::println!("  {:02x}:{:02x}.{}  would not reset.", d.at.bus, d.at.device, d.at.function);
                continue;
            };
            let before = c.answers;
            // With no codec answering, opening it has just done and said
            // all of it.
            let up = !before || crate::hda::why(&mut c, d);
            crate::println!("  {:02x}:{:02x}.{}  a codec {} before, and {} after all of it{}",
                d.at.bus, d.at.device, d.at.function,
                if before { "answered" } else { "did not answer" },
                if c.answers { "answers" } else { "does not" },
                if up { "" } else { "; the controller would not start again" });
            c.close(&mut mapper);
        }
        return;
    }
    if reach.is_empty() {
        crate::println!("  the only sound device here is part of a display. `audio hdmi` to open it anyway.");
        return;
    }

    let mut rigs: alloc::vec::Vec<(crate::pci::Address, crate::audio::Rig)> =
        alloc::vec::Vec::new();
    for d in &reach {
        let mut frames = crate::memory::GlobalFrames;
        let Some(c) = crate::hda::open(d, &mut mapper, &mut frames) else {
            crate::println!("  {:02x}:{:02x}.{}  would not reset.",
                d.at.bus, d.at.device, d.at.function);
            continue;
        };
        let (out, inp, bidi) = c.streams();
        let present = c.codecs();
        crate::println!("  {:02x}:{:02x}.{}  {:04x}:{:04x}  {} out, {} in, {} bidi streams, \
{} addressing, codecs {:?}",
            d.at.bus, d.at.device, d.at.function, d.vendor, d.id, out, inp, bidi,
            if c.wide_addresses() { "64-bit" } else { "32-bit" }, present);
        match crate::audio::rig(c) {
            Some(r) => rigs.push((d.at, r)),
            None => crate::println!("    nothing playable behind it."),
        }
    }

    rigs.sort_by(|a, b| b.1.score.cmp(&a.1.score));
    let Some((at, rig)) = rigs.first_mut() else {
        crate::println!("  no codec offers a path to a connected output.");
        return;
    };

    let id = rig.controller.parameter(rig.graph.codec, 0, crate::hda::VENDOR_ID).unwrap_or(0);
    crate::println!("  {:02x}:{:02x}.{} codec {}: {:#06x}:{:#06x}, {} widgets under group {}",
        at.bus, at.device, at.function, rig.graph.codec,
        id >> 16, id & 0xFFFF, rig.graph.widgets.len(), rig.graph.group);
    for w in &rig.graph.widgets {
        let pin = match w.pin {
            Some(p) => alloc::format!("   {} / {} / {}{}{}{}  cfg {:#010x} assoc {} seq {}",
                p.device_name(), p.where_name(), p.connection_name(),
                if p.drives_output() { ", output" } else { "" },
                if p.takes_input() { ", input" } else { "" },
                if p.amplified() { ", amplified" } else { "" },
                p.config, p.association(), p.sequence()),
            None => alloc::string::String::new(),
        };
        crate::println!("    {:2}  {:<14} {}ch  <- {:?}{}",
            w.node, w.kind.name(), w.channels, w.inputs, pin);
    }
    for path in &rig.route.paths {
        crate::println!("  path: converter {} -> {:?} -> pin {}, rated {}",
            rig.route.dac,
            path.hops.iter().map(|(n, _)| *n).collect::<alloc::vec::Vec<_>>(),
            path.pin, rig.score);
    }

    // The codec's general purpose pins. Not audio, but on a lot of
    // laptops one of them is the enable line of the chip that actually
    // drives the speakers - so a codec configured perfectly can be
    // silent because of a bit in here, and this is the first place to
    // look when it is.
    let (pins, mask, dir, data) = crate::audio::gpio(&mut rig.controller, &rig.graph);
    if pins > 0 {
        crate::println!("  {} gpio pin(s): enabled {:#04x}, outputs {:#04x}, driving {:#04x}",
            pins, mask, dir, data);
    }

    // Setting a general purpose pin and then playing has to happen in
    // one command, and that is not a convenience.
    //
    // Every `audio` command opens the controller, opening it resets
    // it, and resetting the controller resets the codec link - which
    // clears the codec's general purpose pins. So `audio gpio`
    // followed by `audio play` set the bits and threw them away before
    // a single sample moved. The first version printed
    // `gpio now: enabled 0x01` and returned; the next command printed
    // `enabled 0x00`. That is a whole experiment failing quietly in
    // two lines of a log.
    let mut gpio_bits = None;
    let mut coef_set = None;
    match words.first().copied() {
        Some("play") => {}
        Some("sweep") => return audio_sweep(rig, &mut mapper, words),
        Some("gpio") => {
            // A pin, first and required.
            //
            // The experiment is "does one of these wires wake a pin
            // that is silent", and it can only answer that if the
            // silent pin is the only thing playing. The first version
            // swept the wires with the default route still in place -
            // which by then drove both speaker pairs - so the pair
            // that already works carried every tone and all four
            // attempts sounded identical. A well-formed version of
            // the question needs the pin isolated, so it is asked for
            // rather than guessed.
            let Some(node) = words.get(1).and_then(|w| parse_u32(w)) else {
                crate::println!("  audio gpio <pin> [bits] - drives that pin alone and tries the codec's own wires.");
                crate::println!("  outputs on this codec:");
                for (score, pin) in crate::audio::outputs(&rig.graph) {
                    let what = rig.graph.widget(pin).and_then(|w| w.pin);
                    crate::println!("    {:2}  {} / {}{}  rated {}", pin,
                        what.map(|p| p.device_name()).unwrap_or("?"),
                        what.map(|p| p.where_name()).unwrap_or("?"),
                        if what.map(|p| p.amplified()).unwrap_or(false) {
                            ", amplified" } else { "" },
                        score);
                }
                return;
            };
            match crate::audio::path_to(&rig.graph, node as u8) {
                Some(r) => {
                    crate::println!("  pin {} alone: converter {} -> pin {}",
                        node, r.dac, node);
                    rig.route = r;
                }
                None => {
                    crate::println!("  no path from any converter to node {}.", node);
                    return;
                }
            }
            match words.get(2).and_then(|w| parse_u32(w)) {
                // A third word of `low` holds them low instead of
                // high - the state the sweep exists to reach.
                Some(bits) => gpio_bits = Some((
                    bits,
                    if words.get(3).copied() == Some("low") { 0 } else { bits },
                )),
                // No pattern given: try each wire on its own, then all
                // of them, counting beeps.
                None => return audio_gpio_sweep(rig, &mut mapper),
            }
        }
        Some("eapd") => {
            let Some(node) = words.get(1).and_then(|w| parse_u32(w)) else {
                crate::println!("  audio eapd <pin> - tries the pin's amplifier bits, balanced output among them.");
                return;
            };
            match crate::audio::path_to(&rig.graph, node as u8) {
                Some(r) => {
                    crate::println!("  pin {} alone: converter {} -> pin {}",
                        node, r.dac, node);
                    rig.route = r;
                }
                None => {
                    crate::println!("  no path from any converter to node {}.", node);
                    return;
                }
            }
            return audio_eapd_sweep(rig, &mut mapper);
        }
        Some("coef") => {
            let Some(node) = crate::audio::coef_node(&rig.graph) else {
                crate::println!("  this codec has no vendor widget at 0x20, so it is not a Realtek and these registers are not its.");
                return;
            };
            match (words.get(1).and_then(|w| parse_u32(w)),
                   words.get(2).and_then(|w| parse_u32(w))) {
                (None, _) => return audio_coef_dump(rig, node),
                (Some(i), None) => {
                    let v = crate::audio::read_coef(&mut rig.controller, &rig.graph,
                        node, i as u16);
                    match v {
                        Some(v) => crate::println!("  coef {:#04x} = {:#06x}", i, v),
                        None => crate::println!("  coef {:#04x}: no answer", i),
                    }
                    return;
                }
                (Some(i), Some(v)) => {
                    if let Some(p) = words.get(3).and_then(|w| parse_u32(w)) {
                        match crate::audio::path_to(&rig.graph, p as u8) {
                            Some(r) => {
                                crate::println!("  pin {} alone: converter {} -> pin {}",
                                    p, r.dac, p);
                                rig.route = r;
                            }
                            None => {
                                crate::println!("  no path to node {}.", p);
                                return;
                            }
                        }
                    }
                    coef_set = Some((node, i as u16, v as u16));
                }
            }
        }
        _ => {
            crate::println!("  audio mixer                  what programs are playing, and what mixing it costs");
            crate::println!("  audio volume [0-100]         how loud all of it is");
            crate::println!("  audio play [hz] [ms] [pin]   a tone, out of one pin");
            crate::println!("  audio sweep [ms]             a tone out of every output in turn");
            crate::println!("  audio gpio <pin>             drive that pin alone, trying each of the codec's wires");
            crate::println!("  audio gpio <pin> <bits> [low] drive that pin alone with exactly those wires high, or low");
            crate::println!("  audio eapd <pin>             try that pin's amplifier bits, balanced among them");
            crate::println!("  audio coef                   dump the codec's private registers");
            crate::println!("  audio coef <i> [v] [pin]     read one, or write one and play");
            crate::println!("  audio hdmi                   survey a display's audio too - it resets part of the display");
            return;
        }
    }

    // With `gpio`, the argument after the verb is the bit pattern, so
    // the tone is the default rather than something parsed out of it.
    let (hz, ms, named) = match (gpio_bits.is_some(), coef_set.is_some()) {
        (true, _) | (_, true) => (480, 1200, None),
        _ => (
            words.get(1).and_then(|w| parse_u32(w)).unwrap_or(480).clamp(50, 12_000),
            words.get(2).and_then(|w| parse_u32(w)).unwrap_or(1000).clamp(50, 10_000),
            words.get(3).and_then(|w| parse_u32(w)),
        ),
    };

    // A pin given by hand overrides the ranking. Worth having because
    // the ranking cannot know whether a laptop's speakers are driven
    // by the codec or by an amplifier chip beside it.
    if let Some(node) = named {
        match crate::audio::path_to(&rig.graph, node as u8) {
            Some(r) => {
                crate::println!("  by hand: converter {} -> pin {}", r.dac, node);
                rig.route = r;
            }
            None => {
                crate::println!("  no path from any converter to node {}.", node);
                return;
            }
        }
    }

    const RATE: u32 = 48_000;
    let bytes = seamless((RATE / hz).max(2));

    let Some(fmt) = crate::hda::format(RATE, 16, 2) else { return };
    let index = rig.controller.first_output();
    let tag = 1;
    let Some(mut s) =
        crate::hda::stream(&mut rig.controller, &mut mapper, index, tag, fmt, bytes)
    else {
        crate::println!("  could not take a stream buffer.");
        return;
    };
    let period = crate::audio::tone(&mut s, RATE, hz, 8000, 2);
    crate::println!("  {} Hz as {} frames a cycle, {} bytes round the buffer ({} cycles)",
        RATE / period, period, bytes, bytes as u32 / (period * 4));

    if !crate::audio::route(&mut rig.controller, &rig.graph, &rig.route, tag, fmt, true) {
        crate::println!("  the converter would not take the format or the tag.");
        return;
    }

    // After routing, because routing does not touch these and a codec
    // that has just been told about its pins is the right moment to
    // switch on whatever sits beyond them.
    if let Some((bits, level)) = gpio_bits {
        let (mask, dir, data) =
            crate::audio::set_gpio(&mut rig.controller, &rig.graph, bits, bits, level);
        crate::println!("  gpio {:#04x} driven {}: enabled {:#04x}, outputs {:#04x}, driving {:#04x}",
            bits, if level == 0 { "low" } else { "high" }, mask, dir, data);
    }
    if let Some((node, index, value)) = coef_set {
        match crate::audio::write_coef(&mut rig.controller, &rig.graph, node, index, value) {
            Some(back) => crate::println!("  coef {:#04x} <- {:#06x}, reads {:#06x}{}",
                index, value, back,
                if back == value as u32 { "" } else { "  (did not take)" }),
            None => crate::println!("  coef {:#04x}: no answer", index),
        }
    }
    for (node, gain, steps) in crate::audio::gains(&mut rig.controller, &rig.graph, &rig.route) {
        crate::println!("  node {} output amp set to step {} of {}", node, gain, steps);
    }
    rig.controller.clear_status(index);
    rig.controller.run_stream(index, true);
    crate::println!("  playing for {} ms...", ms);
    crate::time::spin_ms(ms as u64);

    // Read what is in effect before stopping. Asking afterwards
    // reports the state of a silenced codec, which is true and useless.
    let (pin, eapd, conv, select) =
        crate::audio::settings(&mut rig.controller, &rig.graph, &rig.route);
    let where_now = rig.controller.position(index);
    let (dry, bad) = rig.controller.starved(index);
    let done = rig.controller.completed(index);
    rig.controller.run_stream(index, false);
    crate::audio::hush(&mut rig.controller, &rig.graph, &rig.route);

    crate::println!("  stopped at byte {} of {}, descriptor finished {}{}{}",
        where_now, bytes, done,
        if dry { ", ran dry" } else { "" },
        if bad { ", could not read its list" } else { "" });
    crate::println!("  pin control {:#04x}, external amp {:#04x}, converter stream {:#04x}, \
input {:#04x}", pin, eapd, conv, select);
}

/// Try a pin's external amplifier bits, with a tone after each.
///
/// Only one of the three has ever been set here: bit 1, the plain
/// amplifier enable. Bit 0 is balanced output, where a speaker is
/// driven across two pins rather than against ground - which doubles
/// the voltage across the coil and is how a woofer is normally wired.
/// A speaker that clicks when the stream starts and stops but plays
/// nothing in between is what half a bridged pair sounds like.
///
/// Four attempts rather than all seven combinations: the enable on its
/// own, balanced on its own, both, and everything. The route is
/// already narrowed to one pin by the caller.
fn audio_eapd_sweep(
    rig: &mut crate::audio::Rig,
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) {
    const RATE: u32 = 48_000;
    const HZ: u32 = 480;
    let bytes = seamless(RATE / HZ);
    let Some(fmt) = crate::hda::format(RATE, 16, 2) else { return };
    let index = rig.controller.first_output();
    let tag = 1;
    let Some(mut s) =
        crate::hda::stream(&mut rig.controller, mapper, index, tag, fmt, bytes)
    else {
        crate::println!("  could not take a stream buffer.");
        return;
    };
    crate::audio::tone(&mut s, RATE, HZ, 8000, 2);
    if !crate::audio::route(&mut rig.controller, &rig.graph, &rig.route, tag, fmt, true) {
        crate::println!("  the converter would not take the format or the tag.");
        return;
    }

    let pin = rig.route.pin();
    crate::println!("  amplifier bits on pin {}, a tone after each:", pin);
    for (nth, bits) in [0x02u32, 0x01, 0x03, 0x07].iter().enumerate() {
        let beeps = nth + 1;
        let back = crate::audio::set_eapd(&mut rig.controller, &rig.graph, pin, *bits);
        crate::println!("    {:#04x} ({}) reads {:#04x} - {} beep(s)", bits,
            match bits { 0x02 => "enable", 0x01 => "balanced", 0x03 => "both",
                         _ => "everything" },
            back, beeps);
        for beep in 0..beeps {
            rig.controller.clear_status(index);
            rig.controller.run_stream(index, true);
            crate::time::spin_ms(350);
            rig.controller.run_stream(index, false);
            crate::time::spin_ms(if beep + 1 == beeps { 0 } else { 180 });
        }
        crate::time::spin_ms(900);
    }
    crate::audio::set_eapd(&mut rig.controller, &rig.graph, pin, 0x02);
    crate::audio::hush(&mut rig.controller, &rig.graph, &rig.route);
    crate::println!("  done, enable left on and the rest put back.");
}

/// Everything the codec keeps in its private registers.
///
/// Read only, and the reason to read them is that this is where the
/// answer probably is. The HD Audio specification describes a codec
/// that can be driven generically, and then every manufacturer puts
/// the part that actually differs between two laptops somewhere the
/// specification does not reach. For Realtek that is here: an index
/// register, a data register, and a hundred and twenty-eight values
/// that no public document describes.
///
/// Printing them all is not a fix. It is a baseline - the thing to
/// compare against after something changes, and the only way to
/// notice that a register moved.
fn audio_coef_dump(rig: &mut crate::audio::Rig, node: u8) {
    crate::println!("  processing coefficients at node {:#04x}:", node);
    for row in 0..16u16 {
        let mut line = alloc::string::String::new();
        for col in 0..8u16 {
            let i = row * 8 + col;
            match crate::audio::read_coef(&mut rig.controller, &rig.graph, node, i) {
                Some(v) => line.push_str(&alloc::format!(" {:04x}", v)),
                None => line.push_str("  ----"),
            }
        }
        crate::println!("    {:02x}:{}", row * 8, line);
    }
}

/// Try each of the codec's general purpose pins in turn, with a tone.
///
/// The speakers on this laptop are two devices and only one of them
/// makes a sound. There is no I2C amplifier in its ACPI tables, so
/// whatever switches the other pair on is either one of these three
/// wires or nothing reachable from here - and which of three wires is
/// not something a datasheet will say, because it is a board
/// decision.
///
/// So: one wire at a time, exactly that wire, a tone after each, and
/// then all of them together. Beeps counted, because the answer
/// arrives through the ears. None of it survives a power cycle.
///
/// The caller has already narrowed the route to a single pin. That is
/// the part that makes this an experiment rather than a noise: with
/// both speaker pairs driven, the pair that already works answers
/// every attempt and the wires cannot be told apart.
fn audio_gpio_sweep(
    rig: &mut crate::audio::Rig,
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) {
    let (pins, _, _, _) = crate::audio::gpio(&mut rig.controller, &rig.graph);
    if pins == 0 {
        crate::println!("  this codec has no general purpose pins.");
        return;
    }

    const RATE: u32 = 48_000;
    const HZ: u32 = 480;
    let bytes = seamless(RATE / HZ);
    let Some(fmt) = crate::hda::format(RATE, 16, 2) else { return };
    let index = rig.controller.first_output();
    let tag = 1;
    let Some(mut s) =
        crate::hda::stream(&mut rig.controller, mapper, index, tag, fmt, bytes)
    else {
        crate::println!("  could not take a stream buffer.");
        return;
    };
    crate::audio::tone(&mut s, RATE, HZ, 8000, 2);

    if !crate::audio::route(&mut rig.controller, &rig.graph, &rig.route, tag, fmt, true) {
        crate::println!("  the converter would not take the format or the tag.");
        return;
    }

    // Each single pin high, each single pin low, then all of them
    // each way. High and low both, because an enable line is as
    // likely to be active low as active high and the first version of
    // this could only drive high - it wrote the same value to the
    // enable, the direction and the data, so "enabled, an output, and
    // held low" was not a state it could produce. Half the search
    // space, missing, with nothing in the output to say so.
    let mut tries: alloc::vec::Vec<(u32, u32)> = alloc::vec::Vec::new();
    for b in 0..pins {
        tries.push((1u32 << b, 1u32 << b));
        tries.push((1u32 << b, 0));
    }
    if pins > 1 {
        let all = (1u32 << pins) - 1;
        tries.push((all, all));
        tries.push((all, 0));
    }
    crate::println!("  {} gpio pin(s), each driven high then low. a tone after each.", pins);

    for (nth, (bits, level)) in tries.iter().enumerate() {
        let beeps = nth + 1;
        let (mask, dir, data) =
            crate::audio::set_gpio(&mut rig.controller, &rig.graph, *bits, *bits, *level);
        crate::println!("    gpio {:#04x} {:<4}  enabled {:#04x}, outputs {:#04x}, driving {:#04x} - {} beep(s)",
            bits, if level == bits { "high" } else { "low" }, mask, dir, data, beeps);
        for beep in 0..beeps {
            rig.controller.clear_status(index);
            rig.controller.run_stream(index, true);
            crate::time::spin_ms(350);
            rig.controller.run_stream(index, false);
            crate::time::spin_ms(if beep + 1 == beeps { 0 } else { 180 });
        }
        crate::time::spin_ms(900);
    }

    // Back to how it was found, so nothing is left driven.
    crate::audio::set_gpio(&mut rig.controller, &rig.graph, 0, 0, 0);
    crate::audio::hush(&mut rig.controller, &rig.graph, &rig.route);
    crate::println!("  done, and all of them put back to nothing.");
}

/// A tone out of every output the codec has, one after another.
///
/// This exists because the ranking is a guess and the laptop it is
/// guessing about has six pins marked "speaker", three of which can
/// take a converter. Which of them is wired to a cone is board
/// knowledge that lives in the manufacturer's driver, and the codec
/// cannot be asked. So: name each one, play into it, and let an ear
/// settle what no register will.
///
/// One stream, re-routed between pins rather than rebuilt. The engine
/// keeps its buffer and its tag; only the codec's wiring changes,
/// which is both faster and a better test - it proves the path and
/// nothing else is what differs between a pin that sounds and one that
/// does not.
fn audio_sweep(
    rig: &mut crate::audio::Rig,
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
    words: &[&str],
) {
    let ms = words.get(1).and_then(|w| parse_u32(w)).unwrap_or(350).clamp(100, 5_000);
    const RATE: u32 = 48_000;
    const HZ: u32 = 480;
    let bytes = seamless(RATE / HZ);

    let Some(fmt) = crate::hda::format(RATE, 16, 2) else { return };
    let index = rig.controller.first_output();
    let tag = 1;
    let Some(mut s) =
        crate::hda::stream(&mut rig.controller, mapper, index, tag, fmt, bytes)
    else {
        crate::println!("  could not take a stream buffer.");
        return;
    };
    crate::audio::tone(&mut s, RATE, HZ, 8000, 2);

    let pins = crate::audio::outputs(&rig.graph);
    crate::println!("  {} Hz out of each of {} output(s). listen - and count the beeps.",
        HZ, pins.len());

    for (nth, (score, pin)) in pins.into_iter().enumerate() {
        let Some(route) = crate::audio::path_to(&rig.graph, pin) else {
            crate::println!("    pin {:2}  no path from any converter", pin);
            continue;
        };
        let what = rig.graph.widget(pin).and_then(|w| w.pin);
        // Each pin gets its own number of beeps, because watching a
        // screen and listening at the same time is how the last
        // attempt came back as "tone played" with no way to tell
        // which of three it had been. One beep is the first line,
        // two the second. No screen required.
        let beeps = nth + 1;
        crate::println!("    pin {:2}  {} / {}{}  <- converter {}, rated {} - {} beep(s)",
            pin,
            what.map(|p| p.device_name()).unwrap_or("?"),
            what.map(|p| p.where_name()).unwrap_or("?"),
            if what.map(|p| p.amplified()).unwrap_or(false) { ", amplified" } else { "" },
            route.dac, score, beeps);

        if !crate::audio::route(&mut rig.controller, &rig.graph, &route, tag, fmt, true) {
            crate::println!("            the converter would not take the format or the tag");
            continue;
        }
        for (node, gain, steps) in
            crate::audio::gains(&mut rig.controller, &rig.graph, &route)
        {
            crate::println!("            node {} amp at step {} of {}", node, gain, steps);
        }

        let mut moved = false;
        let mut dry = false;
        let mut bad = false;
        for beep in 0..beeps {
            rig.controller.clear_status(index);
            rig.controller.run_stream(index, true);
            crate::time::spin_ms(ms as u64);
            let (d, b) = rig.controller.starved(index);
            dry |= d;
            bad |= b;
            moved |= rig.controller.completed(index);
            rig.controller.run_stream(index, false);
            // Short between beeps, long after the last, so a group of
            // three is heard as a group and not as three pins.
            crate::time::spin_ms(if beep + 1 == beeps { 0 } else { 180 });
        }
        crate::audio::hush(&mut rig.controller, &rig.graph, &route);
        if !moved || dry || bad {
            crate::println!("            engine: completed {}{}{}", moved,
                if dry { ", ran dry" } else { "" },
                if bad { ", could not read its list" } else { "" });
        }
        // A clear gap, so the next pin's group is a separate thing.
        crate::time::spin_ms(900);
    }
    crate::println!("  done. whichever one you heard, `audio play 480 2000 <pin>`.");
}

/// Pick a buffer length that is a whole number of cycles *and* leaves
/// every descriptor 128-byte aligned.
///
/// Both constraints are real. The hardware needs each descriptor's
/// address aligned, which with two descriptors means the whole length
/// must be a multiple of 256. A tone needs the buffer to hold whole
/// cycles, or the wrap puts a step in the waveform and the speaker
/// clicks ten times a second. One frame is four bytes, so the length
/// is `period * 4 * k`, and the smallest `k` that makes that a
/// multiple of 256 is `64 / gcd(period, 64)`.
fn seamless(period: u32) -> usize {
    let mut a = period;
    let mut b = 64u32;
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    let mut k = 64 / a.max(1);
    // And then big enough to be worth a round trip. Doubling keeps
    // both properties.
    while period * k * 4 < 16_384 {
        k *= 2;
    }
    (period * k * 4) as usize
}

fn parse_u32(text: &str) -> Option<u32> {
    let t = text.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u32>().ok()
    }
}

/// Find a name however it was typed.
///
/// Every name in AML is upper case - the encoding has room for four
/// characters out of a restricted alphabet and lower case is not in
/// it - so a lower case name is not a different name, it is the same
/// name typed the easy way. Rejecting `\\cuma` because the table
/// spells it `\\CUMA` is a tool being right and useless at once, and
/// it cost a boot.
fn find_however_typed(space: &crate::aml::Namespace, name: &str) -> Option<usize> {
    space.find(name).or_else(|| {
        let upper: alloc::string::String = name.to_ascii_uppercase();
        space.find(&upper)
    })
}

/// `gpu compress [on [group]... | off]`: whether programs started from now on are
/// offered compressed render targets. One already running keeps what its
/// images have; a new image of it gets none once this is off. Groups after
/// `on` are the only ones compressed (`compression::GROUPS`).
fn compress_cmd(words: &[&str]) {
    use crate::compression as cz;
    let bit = |w: &&str| cz::GROUPS.iter().position(|g| g == w).map(|i| 1u32 << i);
    match words {
        [] => {}
        ["off"] => cz::set(false),
        ["on"] => cz::set(true),
        ["on", which @ ..] if which.iter().all(|w| bit(w).is_some()) =>
            cz::set_groups(which.iter().filter_map(bit).fold(0, |a, b| a | b)),
        _ => {
            crate::println!("  gpu compress [on [{}]... | off]", cz::GROUPS.join(" | "));
            return;
        }
    }
    let state = match (cz::possible(), cz::is_on()) {
        (None, _) => alloc::string::String::from("not possible here - the boot's `compression:` lines say why"),
        (Some(_), _) if cz::in_the_way() => alloc::string::String::from(
            "no: the picture on the screen is in the memory the tags are kept in"),
        (Some(_), false) => alloc::string::String::from("off"),
        (Some(t), true) => alloc::format!("on for {}, in steps of {} KiB, colour {} post-L2 compression",
            cz::GROUPS.iter().enumerate().filter(|(i, _)| cz::groups() >> i & 1 != 0).map(|(_, g)| *g)
                .collect::<Vec<_>>().join(", "), t.page >> 10, if t.plc { "with" } else { "without" }),
    };
    crate::log_println!("  gpu: compressed render targets for programs: {}", state);
    if words.is_empty() {
        let said = with_firmware_within(2000, |fw|
            fw.control(crate::gsp::alloc::OUR_DEVICE, cz::GET_STORE_INFO, &[0u8; cz::STORE_BYTES]));
        match said {
            None => crate::log_println!("  gpu: no firmware to ask where the tags are"),
            Some((0, answer)) => match cz::Store::read(&answer) {
                Some(s) => crate::log_println!("  gpu: the tags are at {:#x}, {:#x} bytes, address space {}; \
                    base {:#x}, the cache's {:#x}, policy {}", s.at, s.bytes, s.space, s.base, s.cbc_base, s.policy),
                None => crate::log_println!("  gpu: {} bytes about where the tags are, not {}", answer.len(),
                                            cz::STORE_BYTES),
            },
            Some((status, _)) => crate::log_println!("  gpu: where the tags are: {}", status_name(status)),
        }
    }
}

/// What the graphics card says about itself.
///
/// A command rather than a boot step, deliberately. Reading a card's
/// register space is reconnaissance into undocumented silicon: a read
/// behind an engine that is not powered can wedge the privilege ring,
/// and a wedged card does not report that, it stops answering. One
/// crash and a reboot is the right price for that; a kernel that no
/// longer boots is not.
fn gpu_cmd(words: &[&str], ctx: &mut Ctx) {
    // Needs nothing of the card, so it is answered before the card is
    // opened: the switch between two runs of one program.
    if words.first() == Some(&"compress") {
        compress_cmd(&words[1..]);
        return;
    }
    // And this holds the card the desktop already opened.
    if words.first() == Some(&"power") {
        crate::cardpower::command(&words[1..]);
        return;
    }
    if words.first() == Some(&"display") {
        crate::scanout::command(&words[1..], ctx);
        return;
    }
    let all = crate::pci::scan();
    let Some(d) = all.iter().find(|d| d.vendor == 0x10DE && d.class == 0x03) else {
        crate::println!("  no NVIDIA display adapter on this machine.");
        return;
    };
    let mut mapper = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };
    let mut frames = crate::memory::GlobalFrames;
    let Some(card) = crate::nvidia::open(d, &mut mapper, &mut frames) else {
        crate::println!("  could not map its register window.");
        return;
    };

    crate::println!("  {:02x}:{:02x}.{}  {:04x}:{:04x}",
        d.at.bus, d.at.device, d.at.function, d.vendor, d.id);
    crate::println!("  PMC_BOOT_0 {:#010x} - {}", card.boot0, card.describe());

    match words.first().copied() {
        Some("ask") => firmware_answers_after_boot(&card),
        Some("memory") => gpu_memory(&card),
        Some("channel") => a_channel_after_boot(&card),
        Some("read") => {
            let Some(off) = words.get(1).and_then(|w| parse_u32(w)) else {
                crate::println!("  gpu read <offset>, e.g. gpu read 0x200");
                return;
            };
            if off as u64 + 4 > card.regs.len {
                crate::println!("  {:#x} is past the end of a {} MiB window",
                    off, card.regs.len / (1024 * 1024));
                return;
            }
            let v = card.read(off as u64);
            crate::println!("  {:#08x}  {}{}", off, crate::nvidia::show(v),
                match crate::nvidia::block(off as u64) {
                    "" => alloc::string::String::new(),
                    b => alloc::format!("   [{}]", b),
                });
        }
        Some("rom") => {
            // The card's own ROM, read out of the register window this
            // command already maps. No configuration write, no
            // aperture enabled, nothing that touches a card which may
            // be driving the screen.
            match card.rom_length() {
                Some(len) => {
                    crate::println!("  a ROM at {:#x}, {} bytes by its own header",
                        crate::nvidia::ROM_WINDOW, len);
                    // Its header length is often short of the real
                    // image, so take the window and trust the marks
                    // inside it rather than the byte that says 127.
                    let bytes = card.rom(crate::nvidia::ROM_SPAN as usize);
                    let mut line = alloc::string::String::new();
                    for b in &bytes[..16.min(bytes.len())] {
                        line.push_str(&alloc::format!("{:02x} ", b));
                    }
                    crate::println!("    starts {}", line);
                    for (what, mark) in [("NVIDIA", &b"NVIDIA"[..]),
                                         ("a PCIR structure", &b"PCIR"[..]),
                                         ("an NPDS structure", &b"NPDS"[..]),
                                         ("the BIT table", &b"BIT"[..])] {
                        match crate::vbios::find(&bytes, mark) {
                            Some(at) => crate::println!("    {} at {:#x}", what, at),
                            None => crate::println!("    no {}", what),
                        }
                    }
                    // The chain, because a dump that parses is not a
                    // dump that is complete - and the only way to know
                    // is to ask the images how many of them there
                    // should be.
                    let images = crate::vbios::images_in(&bytes);
                    crate::println!("    {} image(s) in the chain:", images.len());
                    for (n, i) in images.iter().enumerate() {
                        crate::println!("      {}: {} at {:#x}, {} bytes{}{}",
                            n,
                            match i.code_type {
                                0x00 => "x86",
                                0x03 => "EFI",
                                crate::vbios::EXTENSION => "NVIDIA extension",
                                _ => "unknown kind",
                            },
                            i.at, i.bytes,
                            if i.extended { "" } else { ", no extension structure" },
                            if i.last { ", last" } else { "" });
                    }
                    match images.last() {
                        Some(i) if !i.last => crate::println!(
                            "      the chain does not end - {} bytes read and more to come",
                            bytes.len()),
                        Some(i) if i.at + i.bytes > bytes.len() => crate::println!(
                            "      the last image runs to {:#x} and only {:#x} was read",
                            i.at + i.bytes, bytes.len()),
                        _ => {}
                    }
                    let base = crate::vbios::expansion_rom_offset(&images);
                    crate::println!("    the expansion rom begins at {:#x} - every falcon \
                        microcode pointer counts from there", base);

                    match crate::vfs::write("VBIOS.ROM", &bytes) {
                        Some(vol) => crate::println!("    {} bytes written to VBIOS.ROM on {}",
                            bytes.len(), vol),
                        None => crate::println!("    could not write it anywhere"),
                    }
                }
                None => crate::println!("  no option ROM signature at {:#x} - the window holds {:#010x}", crate::nvidia::ROM_WINDOW, card.read(crate::nvidia::ROM_WINDOW)),
            }
        }
        Some("gsp") => gsp_window(&card),
        Some("intr") => {
            match bring_up_the_tree(&card, d) {
                Some(_) => {
                    crate::println!("  the delivery test needs the card's own \
                        vector table, which only GSP-RM can give - run \
                        `gpu booter 0`.");
                    what_the_tree_did(&card);
                }
                None => crate::println!("  the tree did not come up."),
            }
        }
        Some("echo") => { gsp_echo(&card); }
        Some("reset") => gsp_reset(&card),
        Some("layout") => fb_layout(&card, d),
        Some("fwsec") => fwsec_run(&card, d, words.get(1).and_then(|w| parse_u32(w))),
        Some("booter") => {
            LEAVE_THE_DISPLAY.store(words.contains(&"uefi"), core::sync::atomic::Ordering::Relaxed);
            booter_run(&card, d, words.get(1).and_then(|w| parse_u32(w)), words.contains(&"full"))
        }
        Some("sweep") => {
            crate::println!("  sampling one dword per 4 KiB across {} MiB...",
                card.regs.len / (1024 * 1024));
            let runs = crate::nvidia::sweep(&card, 4096);
            crate::println!("  {} regions:", runs.len());
            crate::println!("    {:<21} {:<8} {}", "range", "answer", "first value / block");
            for r in &runs {
                let span = alloc::format!("{:#08x}-{:#08x}", r.from, r.to + 4095);
                let note = match r.kind {
                    crate::nvidia::Answer::Data(_) | crate::nvidia::Answer::NoAnswer(_) =>
                        alloc::format!("{:#010x}", r.first),
                    _ => alloc::string::String::new(),
                };
                let name = crate::nvidia::block(r.from);
                crate::println!("    {:<21} {:<8} {} {}",
                    span, r.kind.name(), note, name);
            }
            let alive = runs.iter().filter(|r|
                matches!(r.kind, crate::nvidia::Answer::Data(_))).count();
            let quiet = runs.iter().filter(|r|
                matches!(r.kind, crate::nvidia::Answer::NoAnswer(_))).count();
            crate::println!("  {} regions answering with data, {} not answering", alive, quiet);
        }
        None => {
            crate::println!("  PMC_ENABLE  {}",
                crate::nvidia::show(card.read(crate::nvidia::PMC_ENABLE)));
            crate::println!("  PMC_INTR    {}",
                crate::nvidia::show(card.read(crate::nvidia::PMC_INTR)));
            crate::println!("  PMC_INTR_EN {}",
                crate::nvidia::show(card.read(crate::nvidia::PMC_INTR_EN)));
            crate::println!("  `gpu sweep` maps which blocks are powered.");
            crate::println!("  `gpu gsp` reads the firmware processor's registers.");
            crate::println!("  `gpu echo` writes one scratch register and puts it back.");
            crate::println!("  `gpu reset` echoes first, then resets the firmware processor.");
            crate::println!("  `gpu layout` reads where the card's memory regions are.");
            crate::println!("  `gpu fwsec [sig]` runs the card's own signed microcode. \
                This WRITES.");
            crate::println!("  `gpu booter [sig]` runs the signed booter on the \
                security processor. This WRITES.");
        }
        // A word this build does not know is said out loud rather than
        // ignored. It used to fall in with the no-word case and print
        // the summary, which reads exactly like a command that ran -
        // and that is what a stale kernel looks like from the far side
        // of a reboot. `gpu gsp` was typed on hardware against a build
        // from twenty minutes before the command existed, and the
        // summary it printed cost the boot it took to find out.
        Some(other) => {
            crate::println!("  `{}` is not a word this build knows.", other);
            crate::println!("  gpu takes read <offset>, rom, gsp, echo, reset, layout, fwsec, booter or sweep,");
            crate::println!("  or nothing at all for the card's own summary.");
        }
    }
}

/// Read out the firmware processor's registers and say what they mean.
///
/// Reads only. Nothing here writes, which matters more than usual:
/// this is the processor that owns clocks, power and memory on a card
/// that is driving a display, and the first thing a wrong base address
/// does is write somewhere arbitrary. So the base gets confirmed by
/// reading before anything is ever written to it.
///
/// `NV_PGSP` is four pages. The first holds a falcon's registers and
/// is powered whenever the card is; the second is the RISC-V core and
/// its boot ROM, and on a card whose firmware has not been booted that
/// page is not powered at all. This stops at the boundary rather than
/// reading into an unpowered block - a read behind a dead block is how
/// the privilege ring gets wedged, and a wedged card stops answering
/// instead of saying so.
fn gsp_window(card: &crate::nvidia::Card) {
    use crate::gsp::regs;

    let r = |off: u64| card.read(off);
    let hwcfg2 = r(regs::at(regs::falcon::HWCFG2));

    crate::println!("  the firmware processor's window: {:#08x}-{:#08x}, {} KiB",
        regs::BASE, regs::LAST, (regs::LAST + 1 - regs::BASE) / 1024);

    // What the card's own firmware did before we got here. Four reads,
    // and they decide whether the processor can be booted at all or
    // whether a security binary has to run first.
    {
        use crate::gsp::gfw;
        let progress = r(gfw::BOOT_PROGRESS);
        crate::println!("    the card's own firmware: progress {:#04x} ({})",
            progress & 0xFF,
            if progress & 0xFF == gfw::COMPLETED { "finished" } else { "did not finish" });
        let stage = r(gfw::BOOT_STAGE_3);
        crate::println!("    stage three handoff {} ({:#010x})",
            yes_no(stage & gfw::STAGE_3_DONE != 0), stage);
        let asked = r(gfw::FRTS_WPR_SIZE);
        crate::println!("    it was asked to protect {} KiB ({:#010x})",
            gfw::frts_bytes(asked) / 1024, asked);
        let lo = r(gfw::WPR2_LO);
        let hi = r(gfw::WPR2_HI);
        if !crate::nvidia::answered(lo) || !crate::nvidia::answered(hi) {
            crate::println!("    the protected region's bounds did not answer ({}, {})",
                crate::nvidia::show(lo), crate::nvidia::show(hi));
        } else if (hi >> 4) == 0 {
            crate::println!("    no protected region is set up yet (lo {:#010x}, hi {:#010x})",
                lo, hi);
        } else {
            crate::println!("    the protected region runs {:#x} to {:#x}, which is {} KiB",
                gfw::region_address(lo), gfw::region_address(hi),
                (gfw::region_address(hi).saturating_sub(gfw::region_address(lo))) / 1024);
        }
    }

    if !crate::nvidia::answered(hwcfg2) {
        crate::println!("    HWCFG2 {} - this block is not powered, so there is",
            crate::nvidia::show(hwcfg2));
        crate::println!("    nothing here to read and nothing to conclude.");
        return;
    }

    crate::println!("    HWCFG2  {:#010x}  risc-v core {}, memory {}",
        hwcfg2,
        yes_no(hwcfg2 & regs::falcon::HAS_RISCV != 0),
        if hwcfg2 & regs::falcon::SCRUBBING != 0 { "still scrubbing" } else { "scrubbed" });

    if regs::looks_like_gsp(hwcfg2) {
        crate::println!("    both agree - this is the processor, not a page of nothing.");
    } else {
        crate::println!("    those do not agree with each other. Treat the base as unproven.");
    }

    // Reported, not weighed. This bit says the engine will accept a
    // reset this instant; NVIDIA spins on it for a moment before
    // resetting and gives up on a timeout, because their own comment
    // says the hardware sometimes never sets it.
    crate::println!("      reset handshake {} - a moment's state, not a fault",
        if hwcfg2 & regs::falcon::RESET_READY != 0 { "ready" } else { "low" });

    let hwcfg = r(regs::at(regs::falcon::HWCFG));
    crate::println!("    HWCFG   {:#010x}  {} KiB of instruction memory",
        hwcfg, regs::imem_bytes(hwcfg) / 1024);

    // Which of the two control registers is decoded depends on which
    // core is selected, and this read the falcon's unconditionally.
    // Once the booter had started the RISC-V core it printed "CPUCTL
    // 0xbadf5720 not halted" - a statement about bit four of a value
    // that means the read did not land. The booter path was fixed for
    // exactly this and the fix was not carried back here, which is
    // its own small lesson about fixing a thing in one place.
    let cpuctl = r(regs::at(regs::falcon::CPUCTL));
    crate::println!("    CPUCTL  {:#010x}  {}{}",
        cpuctl,
        if !crate::nvidia::answered(cpuctl) {
            "not decoded, which is what this does while the other core runs"
        } else if cpuctl & regs::falcon::HALTED != 0 {
            "halted"
        } else {
            "not halted"
        },
        if crate::nvidia::answered(cpuctl) && cpuctl & regs::falcon::ALIAS_EN != 0 {
            ", start bit handed to the alias"
        } else { "" });

    let dmactl = r(regs::at(regs::falcon::DMACTL));
    crate::println!("    DMACTL  {:#010x}  memories {}",
        dmactl,
        if dmactl & regs::falcon::MEM_SCRUBBING != 0 { "being scrubbed" } else { "clean" });

    let reset = r(regs::at(regs::engine::RESET));
    crate::println!("    ENGINE  {:#010x}  {}",
        reset,
        if reset & 1 != 0 { "held in reset" } else { "out of reset" });

    let os = r(regs::at(regs::falcon::OS));
    crate::println!("    OS      {:#010x}  {}", os,
        if os == 0 { "no firmware has reported a version" } else { "a version is reported" });

    crate::println!("    IRQSTAT {:#010x}, IRQMASK {:#010x}",
        r(regs::at(regs::falcon::IRQSTAT)), r(regs::at(regs::falcon::IRQMASK)));
    crate::println!("    MAILBOX {:#010x} {:#010x}",
        r(regs::at(regs::falcon::MAILBOX0)), r(regs::at(regs::falcon::MAILBOX1)));

    let mut line = alloc::string::String::new();
    for i in 0..regs::engine::MAILBOXES as u64 {
        line.push_str(&alloc::format!("{:#010x} ",
            r(regs::at(regs::engine::MAILBOX + i * 4))));
    }
    crate::println!("    engine mailboxes: {}", line.trim_end());

    let mut line = alloc::string::String::new();
    for i in 0..regs::engine::QUEUE_HEADS as u64 {
        line.push_str(&alloc::format!("{:#x} ",
            r(regs::at(regs::engine::QUEUE_HEAD + i * 8))));
    }
    crate::println!("    doorbells at {:#08x}, eight bytes apart: {}",
        regs::at(regs::engine::QUEUE_HEAD), line.trim_end());

    crate::println!("    FBIF CTL {:#010x}, apertures:",
        r(regs::at_fbif(regs::fbif::CTL)));
    let mut line = alloc::string::String::new();
    for i in 0..regs::fbif::APERTURES as u64 {
        let cfg = r(regs::at_fbif(regs::fbif::TRANSCFG + i * 4));
        line.push_str(&alloc::format!("{} ", match cfg & 3 {
            0 => "card",
            1 => "system",
            _ => "other",
        }));
    }
    crate::println!("      {}", line.trim_end());

    // The second page. One read to find out whether it is there at
    // all, and no further reads if it is not.
    let riscv_ctl = r(regs::at_second(regs::riscv::CPUCTL));
    // Whether the firmware has left a crash report, which is a
    // question this dump has never asked. GA102 enables CrashCat and
    // kgspHealthCheck consults it before anything else; the mailbox
    // error word we had been reading is the fallback for cards where
    // it is off.
    {
        use crate::gsp::crashcat;
        let wfl0 = r(regs::at(crashcat::WAYFINDER));
        let what = if !crate::nvidia::answered(wfl0) {
            alloc::string::String::from("no answer")
        } else if crashcat::published(wfl0) {
            alloc::format!("A CRASH REPORT IS PUBLISHED - version {}, the next \
                level is in scratch group {}", crashcat::version(wfl0),
                crashcat::group_name(crashcat::next_level_in(wfl0)))
        } else {
            alloc::format!("signature {:#06x}, not {:#06x} - no crash report",
                crashcat::signature(wfl0), crashcat::SIGNATURE)
        };
        crate::println!("    WAYFINDER {}  {}", crate::nvidia::show(wfl0), what);
    }

    crate::println!("  the risc-v core's own registers at {:#08x}:", regs::SECOND);
    if !crate::nvidia::answered(riscv_ctl) {
        // Worth being careful about what this means. NVIDIA's own
        // driver reads a `0xbadf....` here as the privilege level mask
        // refusing the read, and concludes from it that the core *is*
        // in use - the opposite of the obvious reading. Either way the
        // honest statement is that we cannot see the core from where we
        // are standing, so say that and stop rather than pick one.
        crate::println!("    CPUCTL {} - either the core is not powered,",
            crate::nvidia::show(riscv_ctl));
        crate::println!("    or its privilege level refuses us the read. NVIDIA's own driver");
        crate::println!("    reads this as the core being in use. We cannot tell which from here.");
        crate::println!("    Nothing further read: a read behind a dead block wedges the ring.");
        return;
    }

    crate::println!("    CPUCTL  {:#010x}  {}{}",
        riscv_ctl,
        if riscv_ctl & regs::riscv::HALTED != 0 { "halted" } else { "running" },
        if riscv_ctl & regs::riscv::ACTIVE != 0 { ", active" } else { "" });

    let bcr = r(regs::at_second(regs::riscv::BCR_CTRL));
    crate::println!("    BCR_CTRL {:#010x}  configuration {}, {} selected, manifest fetched by {}",
        bcr,
        if bcr & regs::riscv::BCR_VALID != 0 { "valid" } else { "not valid" },
        if bcr & regs::riscv::CORE_IS_RISCV != 0 { "risc-v" } else { "falcon" },
        if bcr & regs::riscv::BRFETCH != 0 { "the boot rom" } else { "the host" });

    crate::println!("    RPC {:#010x} - not a published register, the name is a \
        guess and only that it changes is known - trace pc {:#x}{:08x}",
        r(regs::at_second(regs::riscv::RPC)),
        r(regs::at_second(regs::riscv::TRACEPC_HI)),
        r(regs::at_second(regs::riscv::TRACEPC_LO)));

    let err = r(regs::at_second(regs::riscv::PRIV_ERR_STAT));
    if err != 0 {
        crate::println!("    a privileged access failed: stat {:#010x}, at {:#x}{:08x}, info {:#010x}",
            err,
            r(regs::at_second(regs::riscv::PRIV_ERR_ADDR_HI)),
            r(regs::at_second(regs::riscv::PRIV_ERR_ADDR)),
            r(regs::at_second(regs::riscv::PRIV_ERR_INFO)));
    }

    let algo = r(regs::at_second(regs::brom::MOD_SEL));
    crate::println!("    the boot rom's algorithm select reads {:#010x} ({})",
        algo,
        if algo & 0xFF == regs::brom::MOD_SEL_RSA3K { "rsa-3k" } else { "something else" });
}

/// "yes" or "no", for a line of prose rather than a table.
fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// The first write this kernel makes to a graphics card.
///
/// It writes one register and puts it back. `MAILBOX0` and `MAILBOX1`
/// on a falcon are scratch: thirty-two bits each that the processor and
/// the host use to pass each other numbers, with no meaning attached by
/// the hardware. Nothing is clocked by them, nothing is gated by them,
/// and the processor that reads them is halted. There is no smaller
/// write available on this card.
///
/// Why bother. Everything after this - resetting the engine, feeding
/// it microcode, starting it - is a write to the same window on the
/// strength of the same base address. That base has been confirmed
/// four ways by reading, and reading proves a register answers, not
/// that a write lands where the write is aimed. A mailbox that takes a
/// value and gives it back is the one experiment that separates those
/// two questions, and it costs nothing if the answer is no.
///
/// The original value is read first and restored last, so the card is
/// left exactly as it was found. It is almost certainly zero - a
/// mailbox on a processor that has never booted usually is - but
/// "almost certainly" is not a reason to throw a number away.
fn gsp_echo(card: &crate::nvidia::Card) -> bool {
    use crate::gsp::regs;

    let at = regs::at(regs::falcon::MAILBOX0);
    crate::println!("  the scratch register is at {:#x}", at);

    // Read it twice before touching it. A register that answers two
    // different values on two reads is not scratch, whatever the
    // header says, and writing to it would be writing to something
    // that is changing on its own.
    let before = card.read(at);
    let again = card.read(at);
    if !crate::nvidia::answered(before) {
        crate::println!("  it reads {} - nothing is there, and nothing will be written.",
            crate::nvidia::show(before));
        return false;
    }
    if before != again {
        crate::println!("  it read {:#010x} then {:#010x} - that is not a scratch \
            register, and nothing will be written.", before, again);
        return false;
    }
    crate::println!("  it holds {:#010x}, twice over", before);

    // Two patterns, because one can be wrong in a way that looks
    // right. A write that does nothing leaves the old value; a window
    // that is not really mapped reads back whatever it likes. Writing
    // 0x5555_5555 and then 0xAAAA_AAAA exercises every bit in both
    // directions, and a register that returns both has stored them.
    let mut held = 0;
    for pattern in [0x5555_5555u32, 0xAAAA_AAAA] {
        card.write(at, pattern);
        let back = card.read(at);
        if back == pattern {
            held += 1;
            crate::println!("  wrote {:#010x}, read {:#010x} - it held", pattern, back);
        } else {
            crate::println!("  wrote {:#010x}, read {:#010x} - it did NOT hold",
                pattern, back);
        }
    }

    // Put it back, and prove it went back. This is the part that
    // matters for a card that is driving a screen: the card has to be
    // left the way it was found, and saying so is not the same as
    // checking.
    card.write(at, before);
    let restored = card.read(at);
    crate::println!("  restored to {:#010x}{}", restored,
        if restored == before { "" } else { " - WHICH IS NOT WHAT IT HELD" });

    let good = held == 2 && restored == before;
    if good {
        crate::println!("  the window is ours and it is writable. \
            The base is confirmed by writing as well as by reading.");
    } else {
        crate::println!("  something is wrong. Nothing further should be written \
            to this card until it is understood.");
    }
    good
}

/// Reset the firmware processor, having first proved that a write to
/// it lands at all.
///
/// The echo runs first and this stops if it fails. That ordering is
/// the point of the command: a priv level mask can allow host reads
/// and refuse host writes, and if that is the case here then every
/// write in the whole bring-up sequence does nothing while reporting
/// success. Finding that out from a scratch register costs nothing.
/// Finding it out from a reset that appears to work and did not is
/// an afternoon.
///
/// The reset itself, from `kgspResetHw_TU102`, which Ampere does not
/// override: assert `ENGINE RESET`, read the register back a few times
/// for the signal to propagate, deassert, read it back again. NVIDIA
/// reads it `FLCN_RESET_PROPAGATION_DELAY_COUNT` times and that
/// constant is in a header this work has not been able to find, so
/// this reads it more times than any plausible value of it and then
/// waits on the thing that actually reports the reset finished -
/// `HWCFG2 MEM_SCRUBBING` going to done, which is what
/// `kflcnWaitForResetToFinish_GA102` polls. A poll on a real signal
/// beats a guess at a count.
///
/// What this deliberately does not do: program `BCR_CTRL`. A reset
/// leaves the core in falcon mode, which is the mode it was found in,
/// so the card is left as it started. Selecting the RISC-V core is the
/// next rung and belongs with the microcode that core would run.
fn gsp_reset(card: &crate::nvidia::Card) {
    use crate::gsp::regs;

    let engine = regs::at(regs::engine::RESET);
    let hwcfg2 = regs::at(regs::falcon::HWCFG2);
    let cpuctl = regs::at(regs::falcon::CPUCTL);

    // The first version of this ran the mailbox echo as a gate and
    // refused to go on when the mailbox would not hold a value. The
    // mailbox did not hold a value, and the gate was wrong: NVIDIA
    // resets the engine before it touches anything else, and the
    // falcon this card's own firmware left behind appears to refuse
    // host writes until it has been. A gate on a register that is
    // expected to be locked at that moment is a gate on the wrong
    // thing.
    //
    // So the reset goes first, and the register it writes is its own
    // test. Writing RESET and reading it back while it is asserted
    // says whether the write landed, on the one register that has to
    // accept a write for any of the rest to matter. A write that is
    // dropped does nothing at all, which is why trying it costs
    // nothing.
    crate::println!("  the engine register is at {:#x}", engine);
    let was = card.read(engine);
    if !crate::nvidia::answered(was) {
        crate::println!("  it reads {} - nothing is there.", crate::nvidia::show(was));
        return;
    }
    crate::println!("  it holds {:#010x} - reset is {}", was,
        if was & 1 != 0 { "asserted already" } else { "not asserted" });

    // The handshake NVIDIA waits on first. This card does not raise it
    // and their own comment says the hardware sometimes never does, so
    // this gives it a bounded moment and goes on either way.
    let began = crate::time::cycles();
    let mut ready = false;
    while crate::time::ms_since(began) < 10 {
        if card.read(hwcfg2) & regs::falcon::RESET_READY != 0 {
            ready = true;
            break;
        }
        core::hint::spin_loop();
    }
    crate::println!("  the reset handshake {} within 10 ms{}",
        if ready { "came up" } else { "did not come up" },
        if ready { "" } else { " - which is known and allowed for" });

    crate::println!("  asserting reset");
    card.write(engine, was | 1);
    for _ in 0..64 {
        let _ = card.read(engine);
    }
    let held = card.read(engine);
    let landed = held & 1 != 0;
    crate::println!("  the engine register reads {:#010x} with reset asserted - \
        the write {}", held, if landed { "LANDED" } else { "did not land" });

    if !landed {
        crate::println!("  host writes are refused on this engine's own reset \
            register, so nothing has been changed and nothing can be.");
        crate::println!("  the card is as it was found. This is a privilege \
            question, not a wiring one - the same write path drives the audio \
            controller and the other card.");
        return;
    }

    crate::println!("  releasing reset");
    card.write(engine, was & !1);
    for _ in 0..64 {
        let _ = card.read(engine);
    }
    crate::println!("  the engine register reads {:#010x} after release",
        card.read(engine));

    // A falcon scrubs its memories on coming out of reset and must not
    // be touched until it says it is done.
    let began = crate::time::cycles();
    let mut scrubbed = false;
    let mut last = 0;
    while crate::time::ms_since(began) < 150 {
        last = card.read(hwcfg2);
        if crate::nvidia::answered(last) && last & regs::falcon::SCRUBBING == 0 {
            scrubbed = true;
            break;
        }
        core::hint::spin_loop();
    }
    let took = crate::time::ms_since(began);
    if !scrubbed {
        crate::println!("  it did not finish scrubbing in 150 ms - HWCFG2 reads {}",
            crate::nvidia::show(last));
        crate::println!("  the processor is in an unknown state. Write nothing \
            further to this card.");
        return;
    }
    crate::println!("  memories scrubbed after {} ms, HWCFG2 {:#010x}", took, last);

    // Which core is selected decides which of two control registers is
    // the one to read, and the first version of this read the wrong
    // one and then described what it found. After a reset this part
    // comes up with the RISC-V core selected, and in that mode the
    // falcon's own CPUCTL at 0x110100 is not decoded at all - it
    // answered 0xbadf5620, which is the card saying the read did not
    // land, and the code reported "NOT halted" because it looked at a
    // bit of a number that was never a number.
    let bcr = card.read(regs::at_second(regs::riscv::BCR_CTRL));
    let is_riscv = bcr & regs::riscv::CORE_IS_RISCV != 0;
    crate::println!("  BCR_CTRL {:#010x} - {} selected, configuration {}, \
        manifest fetched by {}", bcr,
        if is_riscv { "risc-v" } else { "falcon" },
        if bcr & regs::riscv::BCR_VALID != 0 { "valid" } else { "NOT valid" },
        if bcr & regs::riscv::BRFETCH != 0 { "the boot rom" } else { "the host" });

    let which = if is_riscv { regs::at_second(regs::riscv::CPUCTL) } else { cpuctl };
    let after = card.read(which);
    crate::println!("  CPUCTL at {:#x} reads {:#010x} - {}", which, after,
        if !crate::nvidia::answered(after) {
            "the read did not land, which is what the other core's control \
             register does while this one is selected"
        } else if after & regs::falcon::HALTED != 0 {
            "halted"
        } else {
            "running"
        });
    crate::println!("  OS {:#010x}", card.read(regs::at(regs::falcon::OS)));

    // And now the question the echo was asking, at the moment it is
    // worth asking: whether a reset engine will hold a value.
    crate::println!("  now, with the engine reset, whether a scratch register holds:");
    let writable = gsp_echo(card);

    if writable {
        // Say what was read, not what was hoped for. The line this
        // replaced claimed the processor was "halted, in falcon mode"
        // on a run where the registers said neither - it was a
        // sentence written when the sequence was designed and never
        // checked against a sequence that had run.
        crate::println!("  the reset cleared it: this engine refused host writes \
            before the reset and takes them after.");
        crate::println!("  it came back with the {} core selected and its \
            configuration {}.",
            if is_riscv { "risc-v" } else { "falcon" },
            if bcr & regs::riscv::BCR_VALID != 0 { "valid" } else { "not yet valid" });
    } else {
        crate::println!("  the reset landed and the scratch register still will not \
            hold. Writing is permitted on some registers of this engine and not \
            others, which is what a privilege level mask looks like.");
    }
}

/// Where the card's memory regions are, read and not written.
///
/// This exists because of the one number the FRTS step needs and
/// cannot derive. FWSEC carves a write-protected megabyte out of this
/// card's memory, and the driver chooses where: NVIDIA computes it as
/// the top of usable memory, less the VGA workspace, less any region
/// the video BIOS already locked, aligned down to 128 KiB, less the
/// megabyte itself. Every term in that is a register read, and the
/// registers it reads - usable memory size, the MMU lock bounds - are
/// not in any header NVIDIA publishes.
///
/// Getting it wrong means write-protecting a megabyte of the memory
/// this card is currently scanning a display out of. So it is not
/// going to be guessed. This reads the neighbourhood those registers
/// live in and prints it, and the arithmetic happens afterwards with
/// the answers in hand.
///
/// Reading here is safe and that is established rather than assumed:
/// `gpu gsp` already read 0x1fa824 and 0x1fa828 on this card and got
/// real values back. Which is also why this command exists in this
/// shape - the sweep reports that whole page as dead, because none of
/// the four offsets it probes lands on a register there. Two commands
/// in one boot log disagreeing about whether a page is alive is worth
/// more than either of them alone.
fn fb_layout(card: &crate::nvidia::Card, d: &crate::pci::Device) {
    // What the host can see of the card's memory through the bus. Not
    // the same as how much memory the card has - a window can be
    // smaller than what it looks through - but it is a floor, and it
    // comes from configuration space rather than from a guess.
    for n in [1u8, 3] {
        if let (Some(base), Some(size)) = (d.bar(n), d.bar_size(n)) {
            if size > 0 {
                crate::println!("  BAR{} is {} MiB at {:#x}", n, size / (1024 * 1024), base);
            }
        }
    }

    // The block the write-protected region descriptors live in. WPR2's
    // bounds are at 0x1fa824 and 0x1fa828 and are known; everything
    // else here is unlabelled on purpose, because naming a register
    // from its neighbours is how a guess becomes a fact nobody checks.
    crate::println!("  the region descriptor block at 0x1fa800:");
    let mut live = 0;
    for row in 0..16u64 {
        let at = 0x1fa800 + row * 16;
        let v: [u32; 4] = [
            card.read(at), card.read(at + 4), card.read(at + 8), card.read(at + 12),
        ];
        if v.iter().all(|x| !crate::nvidia::answered(*x)) {
            continue;
        }
        live += 1;
        crate::println!("    {:#08x}  {:08x} {:08x} {:08x} {:08x}{}",
            at, v[0], v[1], v[2], v[3],
            match at {
                0x1fa820 => "   <- WPR2 lo at +4, hi at +8",
                _ => "",
            });
    }
    if live == 0 {
        crate::println!("    nothing in that block answered");
    }

    // Candidates for the usable memory size. nouveau reads a register
    // in this neighbourhood that encodes it; this prints what is there
    // without claiming which one it is.
    crate::println!("  memory sizing candidates:");
    for at in [0x100ce0u64, 0x100ce4, 0x100ce8, 0x100cec, 0x1fa000, 0x1fa004] {
        let v = card.read(at);
        crate::println!("    {:#08x}  {}", at, crate::nvidia::show(v));
    }

    // And the two this work already knows how to read, repeated here
    // so one command's output is enough to do the arithmetic from.
    let frts = card.read(crate::gsp::gfw::FRTS_WPR_SIZE);
    crate::println!("  the card was asked to protect {} KiB",
        crate::gsp::gfw::frts_bytes(frts) / 1024);
    let lo = card.read(crate::gsp::gfw::WPR2_LO);
    let hi = card.read(crate::gsp::gfw::WPR2_HI);
    crate::println!("  WPR2 lo {:#010x} hi {:#010x} - {}", lo, hi,
        if crate::gsp::gfw::region_address(lo) > crate::gsp::gfw::region_address(hi) {
            "empty, nothing has been protected"
        } else {
            "a region exists"
        });
}

/// Where the video BIOS has locked the card's memory, if it has.
const MMU_LOCK_LO: u64 = 0x001F_A82C;
const MMU_LOCK_HI: u64 = 0x001F_A830;

/// Where the firmware's region belongs: immediately below the video
/// BIOS's workspace, at the **top** of the card's memory.
///
/// The first placement put it at the bottom, 255 MiB in, below the MMU
/// lock - and that rule turned out to be a GA100-only branch applied
/// to a GA106. Neither reference driver reads the lock on this part at
/// all. The vendor flow is: wait for the GFW's boot-complete handshake,
/// read where the VGA workspace sits, and hang everything from there -
/// inside the top 256 MiB, which is the only memory contractually
/// scrubbed at boot. The lock, it turned out, was the fence over the
/// *unscrubbed middle*, which the firmware scrubs and clears during its
/// own init; placing below it meant telling the firmware its carveout
/// began at 76 MiB, and its convention - carveout runs from there to
/// the end - wrote off 6071 of 6144 MiB.
///
/// Returns the card's memory size and the anchor, or speaks and
/// returns nothing.
fn where_the_region_belongs(card: &crate::nvidia::Card)
    -> Option<(u64, u64)>
{
    const MB: u64 = 1 << 20;

    let range = card.read(0x0010_0CE0);
    let Some(fb_bytes) = crate::gsp::usable_memory(range) else {
        crate::println!("  the memory size register reads {} and does not \
            decode. Stopping.", crate::nvidia::show(range));
        return None;
    };

    // The GFW handshake: its scratch group's privilege mask must have
    // been opened by FWSEC-at-POST, and the progress byte must read
    // complete. Both drivers poll this before touching memory; by the
    // time this kernel runs it is long settled, so a single read each
    // is a check, not a wait.
    const GFW_PLM: u64 = 0x0011_8128;
    const GFW_BOOT: u64 = 0x0011_8234;
    let plm = card.read(GFW_PLM);
    let progress = card.read(GFW_BOOT);
    if !crate::nvidia::answered(plm) || plm & 1 == 0 {
        crate::println!("  the GFW scratch registers are not readable \
            (mask {}), so boot-complete cannot be checked. Stopping.",
            crate::nvidia::show(plm));
        return None;
    }
    if progress & 0xff != 0xff {
        crate::println!("  the GFW reports boot progress {:#04x}, not \
            complete - the card's own firmware is still working. Stopping.",
            progress & 0xff);
        return None;
    }

    // The workspace. STATUS is bit 3; the address is bits 31:8 in
    // 64 KiB units. The vendor's rule: a valid address is kept unless
    // it sits below (memory - 1 MiB), in which case memory - 128 KiB;
    // no valid address at all means memory - 1 MiB.
    const VGA_WORKSPACE: u64 = 0x0062_5F04;
    let raw = card.read(VGA_WORKSPACE);
    let anchor = if crate::nvidia::answered(raw) && raw & (1 << 3) != 0 {
        let at = ((raw & 0xffff_ff00) as u64) << 8;
        if at < fb_bytes - MB {
            crate::println!("  the VGA workspace claims {:#x}, below the \
                last megabyte - the vendor's rule for that is the top 128 \
                KiB instead.", at);
            fb_bytes - 128 * 1024
        } else {
            crate::println!("  the VGA workspace is at {:#x}, {} KiB under \
                the top of {} MiB", at, (fb_bytes - at) / 1024,
                fb_bytes / (1024 * 1024));
            at
        }
    } else {
        crate::println!("  the VGA workspace register reads {} - no display, \
            or not valid - so the anchor is the top megabyte.",
            crate::nvidia::show(raw));
        fb_bytes - MB
    };

    // The lock is no longer the rule, but it still marks memory the
    // card's firmware considers unscrubbed, and the region must not
    // intersect it. Gated on its own privilege mask; an unreadable
    // lock is reported and not trusted either way.
    const LOCK_PLM: u64 = 0x001F_A7C8;
    let lock_plm = card.read(LOCK_PLM);
    if crate::nvidia::answered(lock_plm) && lock_plm & 1 != 0 {
        let lo = crate::gsp::gfw::region_address(card.read(MMU_LOCK_LO));
        let hi = crate::gsp::gfw::region_address(card.read(MMU_LOCK_HI));
        if lo < hi {
            let region_at = crate::gsp::fwsec::region_below(anchor);
            if region_at < hi && anchor > lo {
                crate::println!("  the locked range {:#x}..{:#x} overlaps \
                    the region at {:#x} - the top of memory is not \
                    scrubbed on this card, and placing there would write \
                    into memory the firmware has fenced. Stopping.",
                    lo, hi, region_at);
                return None;
            }
            crate::println!("  the lock reads {:#x}..{:#x} and the region \
                clears it.", lo, hi);
        } else {
            crate::println!("  the lock reads empty - the whole of memory \
                is scrubbed.");
        }
    }

    Some((fb_bytes, anchor))
}

/// What the memory lock reads right now, and whether it is moving.
///
/// The one reading this driver has - 0x10000000 to 0x16ffff000, taken
/// early in one boot - is a strange shape for a permanent reservation:
/// the middle five and a half gigabytes of the card, with a quarter
/// gigabyte free at each end. It is not a strange shape for a scrubber
/// that is still running, and which end of that question the truth is
/// on decides where the firmware's carveout belongs. So: read it twice,
/// half a second apart, every time the GSP work starts and again when
/// it finishes. A lock that shrinks between readings is a progress bar,
/// not a wall; a lock that never moves across minutes is a wall.
fn what_the_lock_reads(card: &crate::nvidia::Card, when: &str) {
    let read = || {
        let lo = card.read(MMU_LOCK_LO);
        let hi = card.read(MMU_LOCK_HI);
        if !crate::nvidia::answered(lo) || !crate::nvidia::answered(hi) {
            return None;
        }
        Some((crate::gsp::gfw::region_address(lo),
              crate::gsp::gfw::region_address(hi)))
    };
    let Some((at, end)) = read() else {
        crate::println!("  the lock registers did not answer ({})", when);
        return;
    };
    crate::time::spin_ms(500);
    let Some((at2, end2)) = read() else { return };
    if at == 0 && end == 0 {
        crate::println!("  the memory lock reads empty ({}).", when);
    } else {
        crate::println!("  the memory lock reads {:#x} to {:#x} ({}){}",
            at2, end2, when,
            if (at, end) != (at2, end2) {
                alloc::format!(" - and it MOVED in half a second, from \
                    {:#x}..{:#x}. That is a scrubber, not a reservation.",
                    at, end)
            } else {
                alloc::string::String::from(" - and did not move in half \
                    a second.")
            });
    }
}

/// Load the card's own signed microcode and have it carve the
/// write-protected region the booter needs.
///
/// This writes to the card. Everything it writes is either a falcon
/// register this work has read and named, or the contents of the
/// card's own memory above the 255-megabyte mark - which is 232
/// megabytes clear of the framebuffer the firmware is scanning out of,
/// and that separation is read from registers at the start of every
/// run rather than assumed.
///
/// The sequence, from `kgspExecuteHsFalcon_GA102`: reset the engine,
/// stop it demanding a context, point its first aperture at coherent
/// system memory addressed physically, transfer the instruction half
/// and then the data half 256 bytes at a time, tell the boot ROM where
/// the signature is and which microcode this claims to be, point the
/// entry vector at the start, and start it. Then wait for it to halt
/// and ask the card what happened.
///
/// The optional argument picks which of the three signatures to use.
/// Which one is right is decided by a fuse this work cannot read, and
/// a wrong one is refused by the boot ROM rather than acted on, so the
/// cost of guessing is a run that reports a rejection. Zero is right
/// for a card whose microcode has never been revoked.
fn fwsec_run(card: &crate::nvidia::Card, d: &crate::pci::Device,
             which_signature: Option<u32>) {
    use crate::gsp::{fwsec, regs};
    // The microcode in the video ROM runs on the firmware processor
    // itself. The booter does not - see `booter_run`.
    let engine = crate::gsp::GSP;

    // ---- where the region may go, read before anything is written ----
    //
    // A region from a previous session that was never torn down would
    // make FWSEC refuse or, worse, build on top of it. Cold boots
    // clear it; this check is for every other kind of boot.
    let wpr2_hi = card.read(crate::gsp::gfw::WPR2_HI);
    if crate::nvidia::answered(wpr2_hi) && wpr2_hi & 0xffff_fff0 != 0 {
        crate::println!("  a protected region is already up (WPR2 hi reads \
            {:#010x}) - a previous session's, never torn down. FWSEC will \
            not place a second one. Stopping; a cold boot clears it.",
            wpr2_hi);
        return;
    }
    let Some((fb_bytes, anchor)) = where_the_region_belongs(card) else {
        return;
    };
    let region_at = fwsec::region_below(anchor);
    crate::println!("  so the region goes at {:#x} - {} KiB under the top \
        of {} MiB", region_at, (fb_bytes - region_at) / 1024,
        fb_bytes / (1024 * 1024));

    // The one collision that would matter, checked against the screen
    // this machine actually has rather than against a resolution
    // written down here. The firmware left its screen at the base of
    // this card's memory window, so the surface's offset into the
    // card's memory is zero and it runs for as long as the surface
    // does. Doubled, because a surface can be scanned from a back
    // buffer above the one being drawn into.
    let (_, screen_bytes) = crate::screen::where_it_is();
    let keep_clear = screen_bytes.saturating_mul(2);
    if region_at < keep_clear {
        crate::println!("  the screen the firmware left runs to {:#x} and the region \
            would go at {:#x}. Stopping.", keep_clear, region_at);
        return;
    }
    crate::println!("  the firmware's screen is {} KiB from the base of that memory, \
        so the region clears it by {} MiB", screen_bytes / 1024,
        (region_at - keep_clear) / (1024 * 1024));

    // ---- the microcode, from the stick --------------------------------
    // In the firmware folder, or beside the kernel. A bare name only
    // looks in the root - the path walker stops there when there is no
    // separator - and the extraction puts these in FIRMWARE, so asking
    // for the bare name alone finds nothing and reports it as a missing
    // file rather than as a name looked for in the wrong place.
    let fetch = |name: &str| -> Option<alloc::vec::Vec<u8>> {
        crate::vfs::read(&alloc::format!("FIRMWARE\\{}", name))
            .or_else(|| crate::vfs::read(name))
    };
    let (Some(image), Some(desc_bytes), Some(signatures)) = (
        fetch("FWSIMG.BIN"), fetch("FWSDESC.BIN"), fetch("FWSSIG.BIN"),
    ) else {
        crate::println!("  FWSIMG.BIN, FWSDESC.BIN and FWSSIG.BIN are not all in \
            FIRMWARE or in the root of this volume. `tools/fwsec.py` writes them \
            out of a ROM dump.");
        return;
    };
    let Some(desc) = fwsec::parse(&desc_bytes) else {
        crate::println!("  that descriptor is not a version 3 descriptor.");
        return;
    };
    if !desc.adds_up() {
        crate::println!("  the descriptor does not account for its own image.");
        return;
    }
    if image.len() < desc.stored_size as usize {
        crate::println!("  the image is {} bytes and the descriptor says {}.",
            image.len(), desc.stored_size);
        return;
    }
    let sig_size = signatures.len() / desc.signatures.max(1) as usize;

    // Which signature, decided by a fuse rather than by hope.
    //
    // This defaulted to zero on the reasoning that a card whose
    // microcode has never been revoked is at version zero, and that
    // much is probably true - but the index is not the version. Two
    // independent implementations count from the other end: NVIDIA's
    // booter path takes `numSigs - 1 - fuseVersion`, and nouveau, for
    // this exact VBIOS image on this exact family, takes the last
    // signature when the fuse reads zero. Both give 2 here, not 0.
    //
    // The fuse register is not published. For an engine mask of 0x400
    // it sits at 0x8241c0 indexed by microcode id, which puts id 9 at
    // 0x8241e0. Read it and say what it says; an argument still wins
    // over it, because a wrong signature is refused rather than acted
    // on and trying all three by hand costs nothing.
    let fuse_at = 0x0082_41C0u64 + (desc.ucode_id.saturating_sub(1) as u64) * 4;
    let fuse = card.read(fuse_at);
    let from_fuse = if crate::nvidia::answered(fuse) {
        fwsec::signature_for(fuse, desc.signature_versions, desc.signatures)
    } else {
        None
    };
    crate::println!("  the version fuse at {:#x} reads {} - {} bit(s) set, so \
        version {}; signatures carried {:#06x}; {}",
        fuse_at, crate::nvidia::show(fuse), fuse.count_ones(), fuse.count_ones(),
        desc.signature_versions,
        match from_fuse {
            Some(i) => alloc::format!("that is signature {}", i),
            None => alloc::string::String::from("which picks none of them"),
        });

    let index = which_signature
        .map(|n| n as usize)
        .or(from_fuse)
        .unwrap_or(0);
    if index >= desc.signatures as usize {
        crate::println!("  there are {} signatures, so {} is not one of them.",
            desc.signatures, index);
        return;
    }
    crate::println!("  microcode {} bytes: {:#x} of instructions, {:#x} of data",
        desc.stored_size, desc.imem_bytes, desc.dmem_bytes);
    crate::println!("  ucode id {}, engine mask {:#x}, signature {} of {} at {:#x} \
        in the data", desc.ucode_id, desc.engine_mask, index, desc.signatures,
        desc.signature_at);

    // ---- build the image this card will be given ----------------------
    // Written into memory of our own first, patched there, and only
    // then handed over. Nothing is assembled on the card.
    let pages = (desc.stored_size as u64 + 4095) / 4096;
    let Some(frame) = crate::memory::allocate_run(pages, 4096) else {
        crate::println!("  could not find {} contiguous pages for it.", pages);
        return;
    };
    let phys = frame.start_address().as_u64();
    let virt = crate::memory::phys_offset().as_u64() + phys;
    let staged = unsafe {
        core::slice::from_raw_parts_mut(virt as *mut u8, desc.stored_size as usize)
    };
    staged.copy_from_slice(&image[..desc.stored_size as usize]);

    let data_at = desc.data_at();
    let data = &mut staged[data_at..];

    // The signature goes where the descriptor says, in the data half.
    let from = index * sig_size;
    if from + sig_size > signatures.len()
        || desc.signature_at as usize + sig_size > data.len() {
        crate::println!("  the signature does not fit where it is meant to go.");
        return;
    }
    data[desc.signature_at as usize..desc.signature_at as usize + sig_size]
        .copy_from_slice(&signatures[from..from + sig_size]);

    // And the command, into the structure that announces itself DMAP.
    let Some(mapper) = fwsec::find_mapper(data, desc.interface_at as usize) else {
        crate::println!("  no DMAP structure at interface offset {:#x} - the image \
            is not laid out the way this expects.", desc.interface_at);
        return;
    };
    let at = |n: usize| -> usize { mapper + n };
    let cmd_buffer = u32::from_le_bytes([
        data[at(fwsec::mapper::CMD_IN_OFFSET)],
        data[at(fwsec::mapper::CMD_IN_OFFSET) + 1],
        data[at(fwsec::mapper::CMD_IN_OFFSET) + 2],
        data[at(fwsec::mapper::CMD_IN_OFFSET) + 3]]) as usize;
    let room = u32::from_le_bytes([
        data[at(fwsec::mapper::CMD_IN_SIZE)],
        data[at(fwsec::mapper::CMD_IN_SIZE) + 1],
        data[at(fwsec::mapper::CMD_IN_SIZE) + 2],
        data[at(fwsec::mapper::CMD_IN_SIZE) + 3]]) as usize;
    let command = fwsec::frts_command(region_at);
    crate::println!("  DMAP structure at {:#x} in the data, arguments go to {:#x} \
        with {:#x} of room for {} bytes", mapper, cmd_buffer, room, command.len());
    if room < command.len() || cmd_buffer + command.len() > data.len() {
        crate::println!("  the arguments do not fit. Stopping.");
        return;
    }
    data[at(fwsec::mapper::INIT_CMD)..at(fwsec::mapper::INIT_CMD) + 4]
        .copy_from_slice(&fwsec::CMD_FRTS.to_le_bytes());
    data[cmd_buffer..cmd_buffer + command.len()].copy_from_slice(&command);

    // ---- from here on, the card -------------------------------------
    crate::println!("  --- writing to the card now ---");

    if !reset_the_falcon(card, engine) {
        return;
    }
    if !switch_to_falcon(card, engine) {
        return;
    }

    // Stop it demanding a context for its transfers, and point its
    // first aperture at memory of ours, addressed physically.
    //
    // Both reads are checked before either write. The first attempt at
    // this did not check them: it read 0xbadf5620 from the aperture
    // register, printed that, and wrote to it anyway - because the
    // core had come out of reset as a RISC-V and the falcon's DMA
    // registers are not decoded in that mode. The writes went nowhere,
    // the transfer then had nothing to work with, and the failure
    // surfaced three steps later as a transfer that would not finish.
    // The value that explained it was on the screen the whole time.
    let dmactl = regs::at(regs::falcon::DMACTL);
    let transcfg = regs::at_fbif(regs::fbif::TRANSCFG);
    let (before_dma, before_cfg) = (card.read(dmactl), card.read(transcfg));
    if !crate::nvidia::answered(before_dma) || !crate::nvidia::answered(before_cfg) {
        crate::println!("  the transfer registers do not answer - DMACTL {}, \
            aperture {}", crate::nvidia::show(before_dma),
            crate::nvidia::show(before_cfg));
        crate::println!("  nothing has been written to them. Stopping.");
        return;
    }

    // Three writes, not two. `kflcnDisableCtxReq_TU102` sets
    // ALLOW_PHYS_NO_CTX in the aperture block's control register and
    // then writes DMACTL to zero outright - and the first of those is
    // the one that gives the engine permission to address memory
    // physically with no context bound. Doing only the second gets a
    // transfer that starts and then stops: the queue takes thirty-two
    // requests, none of them is permitted, nothing drains, and the
    // engine reports itself full forever. That is what 8192 of 57600
    // bytes looked like.
    let fbif_ctl = regs::at_fbif(regs::fbif::CTL);
    let before_ctl = card.read(fbif_ctl);
    if !crate::nvidia::answered(before_ctl) {
        crate::println!("  the aperture control register does not answer - {}",
            crate::nvidia::show(before_ctl));
        return;
    }
    card.write(fbif_ctl, before_ctl | regs::fbif::ALLOW_PHYS_NO_CTX);

    card.write(dmactl, 0);
    let mut cfg = before_cfg;
    cfg &= !0x3;
    cfg |= regs::fbif::TARGET_COHERENT_SYSMEM;
    cfg |= regs::fbif::MEM_TYPE_PHYSICAL;
    card.write(transcfg, cfg);

    // And read them all back, because a write that is refused is silent.
    let (after_dma, after_cfg) = (card.read(dmactl), card.read(transcfg));
    let after_ctl = card.read(fbif_ctl);
    crate::println!("  DMACTL {:#010x} -> {:#010x}, aperture 0 {:#010x} -> {:#010x}",
        before_dma, after_dma, before_cfg, after_cfg);
    crate::println!("  aperture control {:#010x} -> {:#010x}, physical access \
        without a context {}", before_ctl, after_ctl,
        yes_no(after_ctl & regs::fbif::ALLOW_PHYS_NO_CTX != 0));
    if after_cfg != cfg || after_dma & 1 != 0
        || after_ctl & regs::fbif::ALLOW_PHYS_NO_CTX == 0 {
        crate::println!("  they did not take those values. Stopping.");
        return;
    }
    crate::println!("  memory for the transfer at {:#x}", phys);

    // The card has to be allowed to fetch from our memory at all.
    //
    // Everything up to here is the host reaching the card, which needs
    // only its memory decode - and firmware left that on, because the
    // card is driving a display. A transfer is the opposite direction:
    // the card reaching our memory, which needs bus mastering, and
    // nothing in this kernel had ever turned it on for this device.
    // `nvidia::open` calls `wake` and not `enable`, so the card could
    // be read and written all evening and still not fetch a byte.
    //
    // The failure that cost was silent. The engine simply never
    // completed, and "the instruction transfer did not finish" is what
    // a device that is not permitted to fetch looks like from here.
    let command = d.at.read(0x04) & 0xFFFF;
    crate::println!("  the card's command register reads {:#06x} - memory {}, \
        bus mastering {}", command,
        yes_no(command & (1 << 1) != 0), yes_no(command & (1 << 2) != 0));
    if command & (1 << 2) == 0 {
        d.at.write(0x04, command | (1 << 2));
        let now = d.at.read(0x04) & 0xFFFF;
        if now & (1 << 2) == 0 {
            crate::println!("  it would not take bus mastering. Stopping.");
            return;
        }
        crate::println!("  bus mastering turned on, it now reads {:#06x}", now);
    }

    // The instruction half, then the data half.
    if !dma_into_falcon(card, engine, phys, desc.imem_phys, desc.imem_virt,
                        desc.imem_bytes, true) {
        crate::println!("  the instruction transfer did not finish. Stopping.");
        return;
    }
    if !dma_into_falcon(card, engine, phys + desc.imem_bytes as u64,
                        desc.dmem_phys, 0, desc.dmem_bytes, false) {
        crate::println!("  the data transfer did not finish. Stopping.");
        return;
    }
    crate::println!("  {} bytes transferred", desc.stored_size);

    // What the boot ROM needs to check the signature.
    card.write(regs::at_second(regs::brom::PARAADDR), desc.signature_at);
    card.write(regs::at_second(regs::brom::ENGIDMASK), desc.engine_mask);
    card.write(regs::at_second(regs::brom::CURR_UCODE_ID), desc.ucode_id);
    card.write(regs::at_second(regs::brom::MOD_SEL), regs::brom::MOD_SEL_RSA3K);
    crate::println!("  the boot rom is told: signature at {:#x}, engine mask {:#x}, \
        ucode id {}, rsa-3k", desc.signature_at, desc.engine_mask, desc.ucode_id);

    // Where to begin, and two mailboxes cleared so whatever is in them
    // afterwards was put there by the microcode.
    // A value nothing would write by accident, so that an untouched
    // mailbox is recognisable as untouched.
    //
    // This cleared the mailboxes to zero, then read zero afterwards,
    // and zero is also what a successful run leaves - so the reading
    // was worthless either way. nouveau writes 0xcafebeef here for
    // exactly this reason. It is the difference between "nothing
    // happened" and "something happened and reported success", which
    // are currently indistinguishable in this command's output.
    const SENTINEL: u32 = 0xCAFE_BEEF;
    card.write(regs::at(regs::falcon::BOOTVEC), desc.imem_virt);
    card.write(regs::at(regs::falcon::MAILBOX0), SENTINEL);
    card.write(regs::at(regs::falcon::MAILBOX1), SENTINEL);

    // Starting it is two different writes depending on one bit.
    //
    // `kflcnStartCpu_TU102` reads `CPUCTL` and, if `ALIAS_EN` is set,
    // writes the start bit to `CPUCTL_ALIAS` at 0x130 instead of to
    // `CPUCTL` at 0x100. This wrote `CPUCTL` unconditionally, which on
    // a part with aliasing enabled starts nothing at all and reports
    // nothing either - the start field is write-only, so there is not
    // even a value to read back and notice.
    //
    // Found by reading ahead rather than by a boot, which is the whole
    // argument for reading ahead.
    let cpuctl = regs::at(regs::falcon::CPUCTL);
    let state = card.read(cpuctl);
    if !crate::nvidia::answered(state) {
        crate::println!("  the control register does not answer - {}",
            crate::nvidia::show(state));
        return;
    }
    let aliased = state & regs::falcon::ALIAS_EN != 0;
    let start_at = if aliased {
        regs::at(regs::falcon::CPUCTL_ALIAS)
    } else {
        cpuctl
    };
    crate::println!("  starting it: CPUCTL {:#010x}, aliasing {}, so the start goes \
        to {:#x}", state, yes_no(aliased), start_at);
    card.write(start_at, regs::falcon::STARTCPU);

    // Whether it ran at all, which is a different question from
    // whether it halted.
    //
    // A falcon is halted before it is started. Waiting for the halted
    // bit to be set therefore returns immediately whether the core ran
    // or not, and the first version of this did exactly that: it
    // reported "it halted after 1 ms" about a core that had never
    // left the state it was already in. The honest test is whether the
    // bit ever cleared.
    let began = crate::time::cycles();
    let mut ran = false;
    let mut seen = 0;
    while crate::time::ms_since(began) < 50 {
        seen = card.read(cpuctl);
        if crate::nvidia::answered(seen) && seen & regs::falcon::HALTED == 0 {
            ran = true;
            break;
        }
        core::hint::spin_loop();
    }
    let started_in = crate::time::ms_since(began);

    // And then for it to finish, if it started.
    let mut took = 0;
    let mut state = seen;
    if ran {
        let began = crate::time::cycles();
        let mut halted = false;
        while crate::time::ms_since(began) < 1000 {
            state = card.read(cpuctl);
            if crate::nvidia::answered(state) && state & regs::falcon::HALTED != 0 {
                halted = true;
                break;
            }
            core::hint::spin_loop();
        }
        took = crate::time::ms_since(began);
        crate::println!("  it started in {} ms and {} after {} ms, CPUCTL {:#010x}",
            started_in,
            if halted { "halted" } else { "was still running" }, took, state);
    } else {
        // Careful with this one. A boot rom that refuses a signature
        // halts the core in microseconds, which from here is
        // indistinguishable from a core that never left the halted
        // state at all. An earlier version of this said flatly that
        // the core did not start, and the evidence did not support
        // the difference. The mailbox sentinel below is what settles
        // it.
        crate::println!("  the halted bit never cleared in 50 ms - CPUCTL {:#010x}. \
            Either it never started, or the boot rom refused it and halted it \
            faster than this can see.", seen);
    }

    // Everything the card will say about why, whether it ran or not.
    let mailbox0 = card.read(regs::at(regs::falcon::MAILBOX0));
    let mailbox1 = card.read(regs::at(regs::falcon::MAILBOX1));
    crate::println!("  mailboxes {:#010x} {:#010x} - {}", mailbox0, mailbox1,
        if mailbox0 == SENTINEL && mailbox1 == SENTINEL {
            "both untouched, so nothing wrote to them"
        } else {
            "written to, so something ran"
        });
    crate::println!("  OS {:#010x}, DEBUGINFO {:#010x}, IRQSTAT {:#010x}",
        card.read(regs::at(regs::falcon::OS)),
        card.read(regs::at(regs::falcon::DEBUGINFO)),
        card.read(regs::at(regs::falcon::IRQSTAT)));

    // What the boot rom was told, read back. These were written and
    // never checked, and a write that is refused on this card is
    // silent - which has been the lesson of the whole evening.
    crate::println!("  the boot rom now reads: signature at {:#010x}, mask {:#010x}, \
        ucode id {:#010x}, algorithm {:#010x}",
        card.read(regs::at_second(regs::brom::PARAADDR)),
        card.read(regs::at_second(regs::brom::ENGIDMASK)),
        card.read(regs::at_second(regs::brom::CURR_UCODE_ID)),
        card.read(regs::at_second(regs::brom::MOD_SEL)));
    crate::println!("  privilege errors: stat {:#010x} info {:#010x} addr {:#010x}",
        card.read(regs::at_second(regs::riscv::PRIV_ERR_STAT)),
        card.read(regs::at_second(regs::riscv::PRIV_ERR_INFO)),
        card.read(regs::at_second(regs::riscv::PRIV_ERR_ADDR)));

    if !ran {
        crate::println!("  nothing ran, so nothing below is a result - it is the \
            state the card was left in.");
    }

    // ---- and what it did ---------------------------------------------
    let result = card.read(fwsec::RESULT_SCRATCH);
    let code = (result >> 16) & 0xFFFF;
    crate::println!("  the card's result register reads {:#010x} - error code {:#x}{}",
        result, code, if code == 0 { " (none)" } else { "" });

    let lo = card.read(crate::gsp::gfw::WPR2_LO);
    let hi = card.read(crate::gsp::gfw::WPR2_HI);
    let at = crate::gsp::gfw::region_address(lo);
    let end = crate::gsp::gfw::region_address(hi);
    crate::println!("  WPR2 now reads lo {:#010x} hi {:#010x}", lo, hi);

    // The vendor checks three things here and so does this: that the
    // upper bound is no longer zero, that a region exists at all, and
    // that it begins exactly where it was asked to. The last one
    // matters - microcode that carved a megabyte somewhere else has
    // not done what was wanted, and a region in the wrong place is
    // worse than none.
    let want_field = (region_at >> 12) as u32;
    let got_field = lo >> 4;
    if hi >> 4 == 0 {
        crate::println!("  the upper bound is still zero - no region was created.");
    } else if at >= end {
        crate::println!("  the bounds do not describe a region: {:#x} to {:#x}", at, end);
    } else if got_field != want_field {
        crate::println!("  a region exists but at {:#x}, and {:#x} was asked for.",
            at, region_at);
    } else {
        crate::println!("  a protected region exists: {:#x} to {:#x}, {} KiB, \
            exactly where it was asked for", at, end, (end - at) / 1024);
        if code == 0 {
            crate::println!("  FWSEC ran. The region the booter needs is there.");
        }
    }
}

/// Reset the falcon and report whether it came back. Shared by the
/// reset command and the microcode loader, because a reset that is
/// written twice is a reset that differs in one place eventually.
fn reset_the_falcon(card: &crate::nvidia::Card, e: crate::gsp::Engine) -> bool {
    use crate::gsp::regs;
    let engine = e.at(regs::engine::RESET);
    let hwcfg2 = e.at(regs::falcon::HWCFG2);

    let was = card.read(engine);
    if !crate::nvidia::answered(was) {
        crate::println!("  the engine register did not answer.");
        return false;
    }

    // Ask first whether it is ready to be reset.
    //
    // `kflcnPreResetWait_GA10X` polls `HWCFG2_RESET_READY` before
    // touching the reset, and resets anyway if it never arrives - the
    // timeout path returns NV_OK and simply breaks out. So this is a
    // courtesy rather than a gate, which is why it is not fatal here
    // either; it was missing entirely, and an engine reset issued
    // while the engine says it is not ready is the kind of thing that
    // works until it does not.
    let began = crate::time::cycles();
    let mut ready = false;
    while crate::time::ms_since(began) < 150 {
        let v = card.read(hwcfg2);
        if crate::nvidia::answered(v) && v & regs::falcon::RESET_READY != 0 {
            ready = true;
            break;
        }
        core::hint::spin_loop();
    }
    if !ready {
        crate::println!("  it never said it was ready to reset; resetting anyway, \
            which is what the vendor does too.");
    }

    card.write(engine, was | 1);
    for _ in 0..64 {
        let _ = card.read(engine);
    }
    if card.read(engine) & 1 == 0 {
        crate::println!("  the reset write was refused.");
        return false;
    }
    card.write(engine, was & !1);
    for _ in 0..64 {
        let _ = card.read(engine);
    }

    let began = crate::time::cycles();
    while crate::time::ms_since(began) < 150 {
        let v = card.read(hwcfg2);
        if crate::nvidia::answered(v) && v & regs::falcon::SCRUBBING == 0 {
            crate::println!("  the engine was reset and finished scrubbing in {} ms",
                crate::time::ms_since(began));
            // What the vendor leaves in the engine's spare register
            // after every reset: the chip's own identity, from
            // PMC_BOOT_0. Microcode reads it to know what it is
            // running on. Costless to match them on, and the kind of
            // thing whose absence would be very hard to attribute.
            card.write(e.at(regs::falcon::RM), card.boot0);
            return true;
        }
        core::hint::spin_loop();
    }
    crate::println!("  it did not finish scrubbing within 150 ms.");
    false
}

/// Put the core back into falcon mode, which is how FWSEC must run.
///
/// A reset does not leave this part where it was found. It comes back
/// with the RISC-V core selected and its configuration not yet valid,
/// and in that state the falcon's own control, DMA and aperture
/// registers are not decoded - they answer `0xbadf....`, the same as a
/// block that is not there. Engine-level registers like `HWCFG2` and
/// the reset itself keep answering throughout, which is what makes the
/// half-dead window confusing to read.
///
/// `kflcnSwitchToFalcon_GA102`: write the core select field as falcon
/// and wait for the part to report its configuration valid again. Its
/// comment notes this also releases privilege lockdown, which fits
/// what this card does - it refuses host writes until it has been
/// reset.
fn switch_to_falcon(card: &crate::nvidia::Card, e: crate::gsp::Engine) -> bool {
    use crate::gsp::regs;
    let at = e.at_second(regs::riscv::BCR_CTRL);

    let bcr = card.read(at);
    if !crate::nvidia::answered(bcr) {
        crate::println!("  the boot configuration register did not answer.");
        return false;
    }
    if bcr & regs::riscv::CORE_IS_RISCV == 0 {
        crate::println!("  the falcon core is already selected (BCR {:#010x})", bcr);
        return true;
    }

    // Core select falcon is zero, and nothing else in the register is
    // ours to set here.
    card.write(at, 0);
    let began = crate::time::cycles();
    while crate::time::ms_since(began) < 100 {
        let now = card.read(at);
        if crate::nvidia::answered(now)
            && now & regs::riscv::CORE_IS_RISCV == 0
            && now & regs::riscv::BCR_VALID != 0 {
            crate::println!("  switched to the falcon core in {} ms, BCR {:#010x}",
                crate::time::ms_since(began), now);
            return true;
        }
        core::hint::spin_loop();
    }
    crate::println!("  it would not switch to the falcon core - BCR {}",
        crate::nvidia::show(card.read(at)));
    false
}

/// Transfer one half of a microcode image into the falcon's memory.
///
/// The engine reads from our memory itself; nothing is pushed into it a
/// word at a time. `DMATRFBASE` takes the source address shifted right
/// eight, which is why the staging memory is page-aligned, and the
/// transfer then proceeds 256 bytes at a time with a destination
/// offset, a source offset and a command written per block.
///
/// The polling is not optional and the reason is in NVIDIA's comment:
/// writing the control registers while the request queue is full
/// corrupts the transfer rather than stalling it.
fn dma_into_falcon(card: &crate::nvidia::Card, e: crate::gsp::Engine,
                   source: u64, dest: u32,
                   source_offset: u32, bytes: u32, into_imem: bool) -> bool {
    use crate::gsp::regs;
    const BLOCK: u32 = 256;

    let cmd_reg = e.at(regs::falcon::DMATRFCMD);
    let queue_has_room = |card: &crate::nvidia::Card| -> Result<(), u32> {
        let began = crate::time::cycles();
        let mut last = 0;
        while crate::time::ms_since(began) < 100 {
            last = card.read(cmd_reg);
            if crate::nvidia::answered(last) && last & 1 == 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(last)
    };

    // Which wait gave up, and what the register said while it did.
    // The first version of this returned a bare false from three
    // different places, so a failure meant one boot spent finding out
    // which of them it was.
    if let Err(v) = queue_has_room(card) {
        crate::println!("    the queue was not ready before it started - \
            DMATRFCMD {}", crate::nvidia::show(v));
        return false;
    }
    card.write(e.at(regs::falcon::DMATRFBASE), (source >> 8) as u32);
    card.write(e.at(regs::falcon::DMATRFBASE1),
        ((source >> 8) >> 32) as u32 & 0x1FF);
    let base_back = card.read(e.at(regs::falcon::DMATRFBASE));
    if base_back != (source >> 8) as u32 {
        crate::println!("    the source register reads {:#010x}, not {:#010x}",
            base_back, (source >> 8) as u32);
        return false;
    }

    let command = crate::gsp::booter::dma_command(into_imem, false);
    let mut done = 0;
    let mut to = dest;
    let mut from = source_offset;
    while done < bytes {
        if let Err(v) = queue_has_room(card) {
            crate::println!("    the queue stayed full after {} of {} bytes - \
                DMATRFCMD {}", done, bytes, crate::nvidia::show(v));
            return false;
        }
        card.write(e.at(regs::falcon::DMATRFMOFFS), to);
        card.write(e.at(regs::falcon::DMATRFFBOFFS), from);
        card.write(cmd_reg, command);
        done += BLOCK;
        to += BLOCK;
        from += BLOCK;
    }

    // And wait for the engine itself to go idle, which on this
    // generation has to happen before the next transfer starts.
    let began = crate::time::cycles();
    let mut last = 0;
    while crate::time::ms_since(began) < 200 {
        last = card.read(cmd_reg);
        if crate::nvidia::answered(last) && last & (1 << 1) != 0 {
            crate::println!("    {} bytes in {} blocks, idle after {} ms",
                bytes, bytes / BLOCK, crate::time::ms_since(began));
            return true;
        }
        core::hint::spin_loop();
    }
    crate::println!("    every block was written and it never went idle - \
        DMATRFCMD {}", crate::nvidia::show(last));
    false
}

/// Run the signed booter on the security processor.
///
/// This is the binary NVIDIA publishes and linux-firmware distributes,
/// byte for byte the same in both, and the one thing that has to run
/// with a genuine signature before the firmware processor will accept
/// anything. It has been extracted and verified for a long time; what
/// was missing was the region it refuses to run without, and FWSEC has
/// now made that.
///
/// It does not run on the firmware processor. `kgspExecuteBooterLoad`
/// resets the security processor and runs it there, which makes sense
/// the moment it is said out loud - the booter's job is to set the
/// firmware processor up, so it cannot be the thing running on it. The
/// whole sequence is the one FWSEC just used, pointed at a different
/// engine.
///
/// What this does not yet do is hand it the layout of the firmware it
/// is meant to install. That goes in the mailboxes as the physical
/// address of a 256-byte structure describing where everything sits in
/// the card's memory, and building it needs the firmware image laid
/// out with its page tables first. Running without it will not get a
/// working processor. It will say whether the booter authenticates and
/// executes on this card, which is the part that has never been tried,
/// and its complaint will come back in a mailbox.
/// Whether this `gpu booter` asked for the demonstrations and
/// experiments as well as the bring-up.
static GPU_FULL: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// `gpu booter 0 uefi`: the display is left as the UEFI had it.
static LEAVE_THE_DISPLAY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn booter_run(card: &crate::nvidia::Card, d: &crate::pci::Device,
              which_signature: Option<u32>, full: bool) {
    // For the steps that cannot see `full` directly.
    GPU_FULL.store(full, core::sync::atomic::Ordering::Relaxed);
    // Built below, out of the firmware on the stick.
    let layout_address: Option<u64>;
    use crate::gsp::{booter_load, regs};
    let engine = crate::gsp::SEC2;
    crate::println!("  this runs on {} at {:#x}", engine.name, engine.base);

    // The region the booter will not run without. Reading it first
    // means a run that was never going to work says so before it
    // touches anything.
    let lo = card.read(crate::gsp::gfw::WPR2_LO);
    let hi = card.read(crate::gsp::gfw::WPR2_HI);
    let region = crate::gsp::gfw::region_address(lo);
    let region_end = crate::gsp::gfw::region_address(hi);
    if !crate::nvidia::answered(lo) || region >= region_end {
        crate::println!("  there is no protected region - WPR2 reads lo {:#010x} \
            hi {:#010x}. Run `gpu fwsec` first.", lo, hi);
        return;
    }
    crate::println!("  the protected region is {:#x} to {:#x}, {} KiB",
        region, region_end, (region_end - region) / 1024);

    // The interrupt tree before the firmware, which is the order the
    // working driver uses: nouveau sets the tree up at 131.374 in the
    // trace and does not start the firmware processor until 133.1. A
    // tree brought up afterwards would have to clear whatever the
    // firmware had already raised, and could not tell that from
    // whatever the video BIOS and the booter left.
    //
    // Here rather than in `fwsec_run`, which also has the device to
    // hand: this is the command that starts the firmware, and a tree
    // that only exists when `gpu fwsec` ran first would be a tree that
    // works for the autorun file and nowhere else.
    // The test that needs the card's table is not here. Before the
    // firmware runs there is no table, so the only vectors available to
    // raise are guesses - and the first guess, a bit in a leaf that
    // read zero, was wrong precisely because it read zero.
    bring_up_the_tree(card, d);

    // The engine has to be there before anything is read off a disk
    // for it.
    let hwcfg2 = card.read(engine.at(regs::falcon::HWCFG2));
    if !crate::nvidia::answered(hwcfg2) {
        crate::println!("  {} does not answer at {:#x} - {}", engine.name,
            engine.at(regs::falcon::HWCFG2), crate::nvidia::show(hwcfg2));
        return;
    }
    crate::println!("  its HWCFG2 reads {:#010x}, {} KiB of instruction memory",
        hwcfg2, regs::imem_bytes(card.read(engine.at(regs::falcon::HWCFG))) / 1024);

    let fetch = |name: &str| -> Option<alloc::vec::Vec<u8>> {
        crate::vfs::read(&alloc::format!("FIRMWARE\\{}", name))
            .or_else(|| crate::vfs::read(name))
    };
    let (Some(image), Some(header_bytes), Some(signatures),
         Some(meta), Some(loc)) = (
        fetch("BTRIMG.BIN"), fetch("BTRHDR.BIN"), fetch("BTRSIG.BIN"),
        fetch("BTRMETA.BIN"), fetch("BTRLOC.BIN"),
    ) else {
        crate::println!("  the booter's five files are not all here - BTRIMG, \
            BTRHDR, BTRSIG, BTRMETA and BTRLOC. `tools/booter.py` writes them.");
        return;
    };
    let Some(header) = booter_load::parse(&header_bytes) else {
        crate::println!("  that header is not nine words.");
        return;
    };
    if !header.accounts_for(image.len()) {
        crate::println!("  the header does not account for a {} byte image - \
            {} applications, data {:#x} for {:#x}", image.len(), header.apps,
            header.os_data_at, header.os_data_bytes);
        return;
    }
    let word = |b: &[u8], n: usize| -> u32 {
        u32::from_le_bytes([b[n * 4], b[n * 4 + 1], b[n * 4 + 2], b[n * 4 + 3]])
    };
    if meta.len() < 12 || loc.len() < 4 {
        crate::println!("  the patch metadata is too short.");
        return;
    }
    let (fuse_version, engine_id, ucode_id) =
        (word(&meta, 0), word(&meta, 1), word(&meta, 2));
    let patch_at = word(&loc, 0);
    let Some(signature_at) = header.signature_at(patch_at) else {
        crate::println!("  the signature's place, {:#x}, is not inside the data \
            half.", patch_at);
        return;
    };

    crate::println!("  booter {} bytes: code {:#x} for {:#x}, data {:#x} for {:#x}",
        image.len(), header.imem_at(), header.imem_bytes(),
        header.data_at(), header.dmem_bytes());
    crate::println!("  fuse version {}, engine id {}, ucode id {}, signature {:#x} \
        into the data", fuse_version, engine_id, ucode_id, signature_at);

    // Two signatures are published for this one. Which is right is
    // decided by a fuse for this engine, and the rule the booter uses
    // is not the rule the video ROM's microcode uses: NVIDIA's booter
    // path takes `count - 1 - version` where the other walks a
    // bitmask. Rather than assume either, the default is what that
    // rule gives for an unrevoked part and the argument overrides it -
    // and with two to choose from, trying both costs one line of a
    // script.
    let count = (signatures.len() / 384).max(1);
    let index = which_signature.map(|n| n as usize).unwrap_or(count - 1);
    if index >= count {
        crate::println!("  there are {} signatures, so {} is not one of them.",
            count, index);
        return;
    }
    crate::println!("  {} signatures of 384, using {}", count, index);

    // Stage and patch in our memory, as before.
    let pages = (image.len() as u64 + 4095) / 4096;
    let Some(frame) = crate::memory::allocate_run(pages, 4096) else {
        crate::println!("  could not find {} contiguous pages.", pages);
        return;
    };
    let phys = frame.start_address().as_u64();
    let virt = crate::memory::phys_offset().as_u64() + phys;
    let staged = unsafe {
        core::slice::from_raw_parts_mut(virt as *mut u8, image.len())
    };
    staged.copy_from_slice(&image);
    let at = patch_at as usize;
    if at + 384 > staged.len() {
        crate::println!("  the signature does not fit at {:#x}.", at);
        return;
    }
    staged[at..at + 384].copy_from_slice(&signatures[index * 384..index * 384 + 384]);

    // Is the card's clock running, and is it where we think it is?
    //
    // `kgspInitRm` writes the wall clock into the card's nanosecond
    // timer before the firmware is loaded, and we have never done it.
    // The addresses are not in the published headers - only
    // ALARM_INTR is - so they are read and checked here rather than
    // written to. A clock will be counting; a wrong address will not.
    look_at_the_card_s_clock(card);

    // ---- what the booter is being asked to install -------------------
    //
    // All of this is in our memory and none of it touches the card.
    // If any of it is not right the run stops here, which is cheaper
    // than a run that starts an engine first.
    let app_version;
    layout_address = match build_the_firmware_layout(card, region, region_end) {
        Some((at, version)) => {
            app_version = version;
            Some(at)
        }
        None => return,
    };

    // Where the firmware is to post its messages, told to the
    // firmware processor and not to this one.
    //
    // `kgspProgramLibosBootArgsAddr_TU102` writes the address into
    // NV_PGSP_FALCON_MAILBOX0 and 1 - the firmware processor's
    // mailboxes - before the booter runs. The booter's own mailboxes
    // carry its own argument and are a different pair of registers on
    // a different engine. Confusing the two gives a firmware that
    // boots and has nowhere to talk.
    let Some((queues_at, block_at)) = build_the_message_queues() else {
        return;
    };

    // Then fill the queue before anything can read it.
    if !stuff_the_queue(d, block_at) {
        return;
    }
    let gsp = crate::gsp::GSP;

    // And the step before that, which was missing entirely.
    //
    // `kgspBootstrap` calls `kflcnResetIntoRiscv` *then*
    // `kgspProgramLibosBootArgsAddr`. The reset matters for two
    // reasons. It leaves the core selected and configured the way the
    // booter expects to find it - risc-v, valid, with the boot rom
    // fetching the manifest. And it clears the privilege lockdown the
    // engine falls back into after a secure microcode has run on it,
    // which FWSEC just did.
    //
    // Without it the mailboxes still held 0xcafebeef from FWSEC's own
    // run and the write to them was refused in silence, which is the
    // same wall this evening opened with.
    crate::println!("  resetting {} into risc-v first", gsp.name);
    if !reset_the_falcon(card, gsp) {
        return;
    }
    let bcr_at = gsp.at_second(regs::riscv::BCR_CTRL);
    card.write(bcr_at, crate::gsp::booter::boot_control(true));
    let began = crate::time::cycles();
    let mut bcr = 0;
    while crate::time::ms_since(began) < 100 {
        bcr = card.read(bcr_at);
        if crate::nvidia::answered(bcr) && bcr & regs::riscv::BCR_VALID != 0 {
            break;
        }
        core::hint::spin_loop();
    }
    crate::println!("  BCR_CTRL {:#010x} - {} selected, configuration {}", bcr,
        if bcr & regs::riscv::CORE_IS_RISCV != 0 { "risc-v" } else { "falcon" },
        if bcr & regs::riscv::BCR_VALID != 0 { "valid" } else { "NOT valid" });
    if bcr & regs::riscv::BCR_VALID == 0
        || bcr & regs::riscv::CORE_IS_RISCV == 0 {
        crate::println!("  it would not come up as a risc-v. Stopping.");
        return;
    }

    card.write(gsp.at(regs::falcon::MAILBOX0), queues_at as u32);
    card.write(gsp.at(regs::falcon::MAILBOX1), (queues_at >> 32) as u32);
    let back = (card.read(gsp.at(regs::falcon::MAILBOX1)) as u64) << 32
        | card.read(gsp.at(regs::falcon::MAILBOX0)) as u64;
    crate::println!("  the firmware processor is told its arguments are at \
        {:#x}, and reads back {:#x}", queues_at, back);
    if back != queues_at {
        crate::println!("  it did not take that. Stopping.");
        return;
    }

    crate::println!("  --- writing to {} now ---", engine.name);
    if !reset_the_falcon(card, engine) {
        return;
    }
    if !switch_to_falcon(card, engine) {
        return;
    }

    let dmactl = engine.at(regs::falcon::DMACTL);
    let transcfg = engine.at_fbif(regs::fbif::TRANSCFG);
    let fbif_ctl = engine.at_fbif(regs::fbif::CTL);
    let (b_dma, b_cfg, b_ctl) =
        (card.read(dmactl), card.read(transcfg), card.read(fbif_ctl));
    if !crate::nvidia::answered(b_dma) || !crate::nvidia::answered(b_cfg)
        || !crate::nvidia::answered(b_ctl) {
        crate::println!("  its transfer registers do not answer - DMACTL {}, \
            aperture {}, control {}", crate::nvidia::show(b_dma),
            crate::nvidia::show(b_cfg), crate::nvidia::show(b_ctl));
        return;
    }
    card.write(fbif_ctl, b_ctl | regs::fbif::ALLOW_PHYS_NO_CTX);
    card.write(dmactl, 0);
    let cfg = (b_cfg & !0x3) | regs::fbif::TARGET_COHERENT_SYSMEM
        | regs::fbif::MEM_TYPE_PHYSICAL;
    card.write(transcfg, cfg);
    let (a_dma, a_cfg, a_ctl) =
        (card.read(dmactl), card.read(transcfg), card.read(fbif_ctl));
    crate::println!("  DMACTL {:#010x}, aperture {:#010x}, control {:#010x}",
        a_dma, a_cfg, a_ctl);
    if a_cfg != cfg || a_dma & 1 != 0
        || a_ctl & regs::fbif::ALLOW_PHYS_NO_CTX == 0 {
        crate::println!("  they did not take those values. Stopping.");
        return;
    }

    let command = d.at.read(0x04) & 0xFFFF;
    if command & (1 << 2) == 0 {
        d.at.write(0x04, command | (1 << 2));
    }
    crate::println!("  the card's command register reads {:#06x}",
        d.at.read(0x04) & 0xFFFF);

    // The instruction half is the application's code, and unlike the
    // video ROM's microcode it is not loaded at zero: it goes to
    // instruction address zero but is read from its own offset in the
    // image, and that offset is also where execution begins.
    if !dma_into_falcon(card, engine, phys, 0, header.imem_at(),
                        header.imem_bytes(), true) {
        crate::println!("  the instruction transfer did not finish. Stopping.");
        return;
    }
    if !dma_into_falcon(card, engine, phys + header.data_at() as u64, 0, 0,
                        header.dmem_bytes(), false) {
        crate::println!("  the data transfer did not finish. Stopping.");
        return;
    }

    card.write(engine.at_second(regs::brom::PARAADDR), signature_at);
    card.write(engine.at_second(regs::brom::ENGIDMASK), engine_id);
    card.write(engine.at_second(regs::brom::CURR_UCODE_ID), ucode_id);
    card.write(engine.at_second(regs::brom::MOD_SEL), regs::brom::MOD_SEL_RSA3K);
    crate::println!("  the boot rom is told: signature at {:#x}, engine id {}, \
        ucode id {}, rsa-3k", signature_at, engine_id, ucode_id);

    // Execution begins at the application's offset, not at zero.
    //
    // The mailboxes are the booter's argument, not a scratch pad. They
    // carry the physical address of the structure describing the
    // firmware it is to install - low half in one, high half in the
    // other. The first version of this wrote 0xcafebeef into both as a
    // sentinel for detecting execution, which worked and also handed
    // the booter 0xcafebeefcafebeef as an address. It read it, hated
    // it, and said 0x89. That error was mine.
    //
    // There is no sentinel here now and none is needed: a run leaves
    // DEBUGINFO at 0xda550000 and a boot rom refusal leaves 0x007x0009,
    // which has now held across two engines and two signed binaries.
    // The argument is zero until the structure exists to point at.
    let argument = layout_address.unwrap_or(0);
    card.write(engine.at(regs::falcon::BOOTVEC), header.imem_at());
    card.write(engine.at(regs::falcon::MAILBOX0), argument as u32);
    card.write(engine.at(regs::falcon::MAILBOX1), (argument >> 32) as u32);
    crate::println!("  its argument is {:#x}{}", argument,
        if argument == 0 {
            " - no layout structure has been built yet, so it is told nothing"
        } else {
            ""
        });

    let cpuctl = engine.at(regs::falcon::CPUCTL);
    let state = card.read(cpuctl);
    let start_at = if state & regs::falcon::ALIAS_EN != 0 {
        engine.at(regs::falcon::CPUCTL_ALIAS)
    } else {
        cpuctl
    };
    crate::println!("  starting it at {:#x}, CPUCTL {:#010x}, start goes to {:#x}",
        header.imem_at(), state, start_at);
    card.write(start_at, regs::falcon::STARTCPU);

    let began = crate::time::cycles();
    let mut ran = false;
    while crate::time::ms_since(began) < 50 {
        let v = card.read(cpuctl);
        if crate::nvidia::answered(v) && v & regs::falcon::HALTED == 0 {
            ran = true;
            break;
        }
        core::hint::spin_loop();
    }
    let mut took = 0;
    if ran {
        let began = crate::time::cycles();
        while crate::time::ms_since(began) < 2000 {
            let v = card.read(cpuctl);
            if crate::nvidia::answered(v) && v & regs::falcon::HALTED != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        took = crate::time::ms_since(began);
    }

    let mailbox0 = card.read(engine.at(regs::falcon::MAILBOX0));
    let mailbox1 = card.read(engine.at(regs::falcon::MAILBOX1));
    let debug = card.read(engine.at(regs::falcon::DEBUGINFO));
    crate::println!("  it {} and ran for {} ms, CPUCTL {:#010x}",
        if ran { "started" } else { "never left the halted state" },
        took, card.read(cpuctl));
    crate::println!("  mailboxes {:#010x} {:#010x}", mailbox0, mailbox1);

    // Not a published register, and these are not decoded values -
    // they are two readings that have now been seen on two engines
    // running two different signed binaries, and they have never
    // disagreed with what the rest of the run said happened.
    let refused = debug & 0xFF00_FFFF == 0x0000_0009;
    crate::println!("  DEBUGINFO {:#010x} - {}, OS {:#010x}", debug,
        if debug == 0xDA55_0000 {
            "the shape this takes when the code has run"
        } else if refused {
            "the shape this takes when the boot rom has refused a signature"
        } else {
            "a value this work has not seen before"
        },
        card.read(engine.at(regs::falcon::OS)));

    // The booter's verdict is mailbox zero, and zero means it worked.
    // A one-millisecond run with the mailbox untouched is the boot rom
    // refusing the signature - that is what the three wrong signatures
    // looked like on the other engine, against 227 ms for the right
    // one.
    if refused {
        crate::println!("  the boot rom refused this signature. Try the other one.");
    } else if mailbox0 == 0 {
        crate::println!("  the booter reports success.");
    } else {
        crate::println!("  the booter reports error {:#010x}.", mailbox0);
    }
    // What the firmware is told it is running, which GA102 does and
    // Turing does not: `kgspBootstrapRiscvOSEarly_GA102` writes the
    // boot ucode descriptor's `appVersion` into `FALCON_OS` after the
    // booter has finished. On this release that number is zero, so
    // the write changes nothing - but the step was missing rather
    // than deliberately skipped, and a later firmware would notice.
    card.write(crate::gsp::GSP.at(regs::falcon::OS), app_version);
    crate::println!("  the firmware processor is told it is version {:#x}, and \
        its OS register reads {:#010x}", app_version,
        card.read(crate::gsp::GSP.at(regs::falcon::OS)));

    // And whether it has said anything.
    if mailbox0 == 0 {
        what_the_lock_reads(card, "before the firmware is waited on");
        arm_before_the_firmware_speaks(card);
        wait_for_the_firmware(card, queues_at, app_version, full);
        what_the_lock_reads(card, "after the goodbye");
    }
}

/// Lay out the memory the firmware and this kernel pass messages
/// through, and the arguments that tell it where they are.
///
/// Four regions: three log buffers that the firmware writes its own
/// diagnostics into, and the arguments, which carry the address of
/// the shared block and the offsets of the two queues inside it. The
/// log buffers come first and `LOGINIT` first of those, because
/// NVIDIA's comment says early logging does not work otherwise - the
/// sort of requirement whose absence produces a firmware that boots
/// and is silent.
///
/// Returns the physical address of the argument array.
/// Put the firmware's preconditions into the queue before it starts.
///
/// Two calls, in NVIDIA's order: what machine this is, and what to
/// override about it. Neither is answered and neither needs to be -
/// they are asynchronous, they are written while the processor is
/// still halted, and the firmware reads them as the first thing it
/// does once the booter lets it run.
///
/// There is no doorbell here, which is the part that reads oddly.
/// NVIDIA rings one from `_kgspRpcSendMessage` for every call, this
/// one included, and at this point in the sequence that write goes to
/// an engine that is not running. It is a write into the void and
/// costs nothing; what carries the message is the write pointer,
/// sitting in memory, waiting to be read.
fn stuff_the_queue(d: &crate::pci::Device, block_at: u64) -> bool {
    use crate::gsp::{gsp_system_info, registry, send, shared};

    let plan = shared::plan();
    let command_at = crate::memory::phys_offset().as_u64() + block_at + plan.command_at;

    // The card's three windows, found the way the host driver finds
    // them: walk the slots in order, and a sixty-four bit window eats
    // the slot above it. Taking slots 0, 1 and 2 would read the top
    // half of the framebuffer window's address as though it were the
    // instance window's.
    let mut windows = [0u64; 3];
    let mut found = 0;
    let mut slot = 0u8;
    while slot < 6 && found < 3 {
        if let Some(address) = d.bar(slot) {
            windows[found] = address;
            found += 1;
            if d.bar_is_64(slot) {
                slot += 1;
            }
        }
        slot += 1;
    }
    if found < 3 {
        crate::println!("  the card has {} memory windows, not three.", found);
        return false;
    }
    let max_user_va = crate::process::USER_BASE + crate::process::SLOT_SIZE;

    crate::println!("  telling it what machine this is:");
    crate::println!("    registers {:#x}, framebuffer {:#x}, instance {:#x}",
        windows[0], windows[1], windows[2]);
    crate::println!("    bus {:02x}:{:02x}.{}, so its address is {:#x}",
        d.at.bus, d.at.device, d.at.function,
        gsp_system_info::bus_address(0, d.at.bus, d.at.device,
                                     d.at.function));
    crate::println!("    its own config space mirrored at {:#x} for {:#x}, \
        user memory ends {:#x}. The console size and the hypervisor type \
        are left zero, as nouveau leaves them.",
        gsp_system_info::PCI_MIRROR_BASE_VALUE,
        gsp_system_info::PCI_MIRROR_SIZE_VALUE, max_user_va);

    let mut info = [0u8; gsp_system_info::BYTES];
    let Some(info_len) = gsp_system_info::build(
        &mut info, windows[0], windows[1], windows[2],
        0, d.at.bus, d.at.device, d.at.function, max_user_va) else {
        crate::println!("  the machine description would not build.");
        return false;
    };

    let mut table = [0u8; registry::BYTES];
    let Some(table_len) = registry::build(&mut table) else {
        crate::println!("  the registry table would not build.");
        return false;
    };

    // Both into the queue, back to back, and the pointer moved once
    // at the end. Nothing is reading it yet, so the ordering is for
    // our own sake rather than the firmware's.
    let slots = unsafe {
        core::ptr::read_volatile(
            (command_at + crate::gsp::tx::MSG_COUNT as u64) as *const u32)
    };
    let mut write_ptr = 0u32;
    for (what, function, call) in [
        ("the machine", send::GSP_SET_SYSTEM_INFO, &info[..info_len]),
        ("the registry", send::SET_REGISTRY, &table[..table_len]),
    ] {
        // The counter, not the write pointer. These two coincided
        // here - one slot each, starting from zero - which is how they
        // came to be the same argument, and they are not the same
        // thing. After these two the firmware's counter stands at two,
        // and that is the number the first command after the resume
        // has to carry.
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let Some(used) = put_in_the_queue(command_at, write_ptr, sequence,
                                          send::Waiting::NotAtAll,
                                          function, call)
        else {
            crate::println!("  {} would not go into the queue.", what);
            return false;
        };
        crate::println!("    {} into slot {} as sequence {}, {} slot(s), \
            {} bytes", what, write_ptr, sequence, used, call.len());
        write_ptr = crate::gsp::recv::advance(write_ptr, used as u32, slots);
    }

    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    unsafe {
        core::ptr::write_volatile(
            (command_at + crate::gsp::tx::WRITE_PTR as u64) as *mut u32,
            write_ptr);
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    crate::println!("  the queue holds {} slot(s), waiting to be read.", write_ptr);
    true
}

/// Frame one call into the slot a write pointer names, and verify it.
///
/// Returns how many slots it took. Does not move the pointer - the
/// caller does that, once, after everything is written.
fn put_in_the_queue(command_at: u64, write_ptr: u32, sequence: u32,
                    waiting: crate::gsp::send::Waiting, function: u32,
                    call: &[u8]) -> Option<usize> {
    use crate::gsp::{send, tx, PAGE};

    let slots = unsafe {
        core::ptr::read_volatile((command_at + tx::MSG_COUNT as u64) as *const u32)
    };
    if slots == 0 {
        return None;
    }
    let want = send::slots(call.len());
    let slot = write_ptr % slots;
    // An element is written as one run of slots, so one that starts
    // near the end of the ring would be written off the end of it.
    // NVIDIA takes the slots one at a time for exactly this reason.
    // Nothing sent so far is more than one slot and the ring is
    // sixty-three long, so this has never been reachable - which is
    // the kind of thing that stays unreachable until it isn't.
    if slot as usize + want > slots as usize {
        return None;
    }
    let at = command_at + PAGE as u64 + slot as u64 * PAGE as u64;
    let element = unsafe {
        core::slice::from_raw_parts_mut(at as *mut u8, want * PAGE as usize)
    };
    let used = send::frame(element, send::SIGNATURE, function, sequence,
                           waiting, call)?;
    if !send::verify(element) {
        return None;
    }
    Some(used)
}

fn build_the_message_queues() -> Option<(u64, u64)> {
    use crate::gsp::{libos, shared, init_args};

    let page = |pages: u64| -> Option<(u64, &'static mut [u8])> {
        let frame = crate::memory::allocate_run(pages, 4096)?;
        let at = frame.start_address().as_u64();
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(
                (crate::memory::phys_offset().as_u64() + at) as *mut u8,
                (pages * 4096) as usize)
        };
        for b in bytes.iter_mut() {
            *b = 0;
        }
        Some((at, bytes))
    };

    // The queues themselves.
    let plan = shared::plan();
    let (block_at, block) = page(plan.total / 4096)?;
    if !shared::write_into(block_at, block, &plan) {
        crate::println!("  the shared block would not lay out.");
        return None;
    }
    crate::println!("  the queues are at {:#x}: {} pages, a table of {} entries, \
        commands at {:#x}, status at {:#x}", block_at, plan.total / 4096,
        plan.entries, plan.command_at, plan.status_at);

    // The arguments that describe them.
    let (args_at, args) = page(1)?;
    fn put(args: &mut [u8], off: usize, v: u64) {
        args[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    put(args, init_args::SHARED_MEM_PHYS, block_at);
    args[init_args::PAGE_TABLE_ENTRIES..init_args::PAGE_TABLE_ENTRIES + 4]
        .copy_from_slice(&(plan.entries as u32).to_le_bytes());
    put(args, init_args::CMD_QUEUE_OFFSET, plan.command_at);
    put(args, init_args::STAT_QUEUE_OFFSET, plan.status_at);
    put(args, init_args::LOCKLESS_CMD_OFFSET, 0);
    put(args, init_args::LOCKLESS_STAT_OFFSET, 0);

    // Three log buffers and then the arguments, in that order.
    let (regions_at, regions) = page(1)?;
    let mut n = 0;
    for (tag, bytes) in libos::LOGS {
        let (log_at, _) = page(bytes / 4096)?;
        libos::entry(regions, n, tag, log_at, bytes);
        crate::println!("  {} at {:#x}, {} KiB", tag, log_at, bytes / 1024);
        n += 1;
    }
    libos::entry(regions, n, libos::ARGUMENTS, args_at, 4096);
    crate::println!("  {} at {:#x}; {} regions in all at {:#x}",
        libos::ARGUMENTS, args_at, n + 1, regions_at);

    Some((regions_at, block_at))
}

/// Watch the status queue for the firmware's first word.
///
/// Nothing is sent. The firmware posts of its own accord once it is
/// up, and the only question here is whether anything arrives - a
/// write pointer that moves off zero is the firmware saying it has
/// something, and is the first thing it will ever have said to us.
fn wait_for_the_firmware(card: &crate::nvidia::Card, regions_at: u64,
                         app_version: u32, full: bool) {
    use crate::gsp::{init_args, shared, tx};

    // Back out of the arguments to find the status queue, rather than
    // recomputing it - if the firmware was told something different
    // from what is read here, reading here is the one that is wrong.
    let at = |phys: u64| -> *const u8 {
        (crate::memory::phys_offset().as_u64() + phys) as *const u8
    };
    let plan = shared::plan();
    let args_at = unsafe {
        let regions = core::slice::from_raw_parts(at(regions_at), 4096);
        // The arguments are the fourth region.
        let base = 3 * crate::gsp::libos::ENTRY_BYTES + crate::gsp::libos::PA;
        u64::from_le_bytes(regions[base..base + 8].try_into().unwrap())
    };
    let (block_at, status_at) = unsafe {
        let args = core::slice::from_raw_parts(at(args_at), 4096);
        (u64::from_le_bytes(
            args[init_args::SHARED_MEM_PHYS..init_args::SHARED_MEM_PHYS + 8]
                .try_into().unwrap()),
         u64::from_le_bytes(
            args[init_args::STAT_QUEUE_OFFSET..init_args::STAT_QUEUE_OFFSET + 8]
                .try_into().unwrap()))
    };
    crate::println!("  watching the status queue at {:#x} + {:#x}",
        block_at, status_at);

    let read_u32 = |off: u64| -> u32 {
        unsafe {
            core::ptr::read_volatile(
                at(block_at + status_at + off) as *const u32)
        }
    };

    // Wait for the firmware to write its own header there.
    //
    // Not for the write pointer to move - that was watching the wrong
    // thing. The status queue is the firmware's transmit side and it
    // starts as four pages of zero; the firmware running its own init
    // on it is what `msgqRxLink` spins for, and a size appearing
    // where there was none is that having happened.
    let began = crate::time::cycles();
    let mut size = 0u32;
    while crate::time::ms_since(began) < 8000 {
        size = read_u32(tx::SIZE as u64);
        if size != 0 {
            break;
        }
        crate::lock::wait_a_little();
    }
    let took = crate::time::ms_since(began);
    let mut moved = read_u32(tx::WRITE_PTR as u64);

    crate::println!("  after {} ms the status queue says it is {:#x} bytes, \
        write pointer {}", took, size, moved);
    if size == 0 {
        crate::println!("  the firmware has not set up its end of the queue.");
        crate::println!("  it is running, and it took the address out of the \
            mailboxes, so what it has not done is finish starting.");
        return;
    }
    crate::println!("  its header: version {}, size {:#x}, element {:#x}, \
        slots {}, entries begin {:#x}",
        read_u32(tx::VERSION as u64), read_u32(tx::SIZE as u64),
        read_u32(tx::MSG_SIZE as u64), read_u32(tx::MSG_COUNT as u64),
        read_u32(tx::ENTRY_OFF as u64));
    // The two fields this used to leave unprinted, which are the two
    // we have no independent way to check. The firmware's own header
    // is a worked example of the format sitting in our memory: if it
    // disagrees with what we wrote into ours, it is us that is wrong.
    crate::println!("    its flags {:#x}, read pointer {:#x} in - ours say \
        {:#x} and {:#x}",
        read_u32(tx::FLAGS as u64), read_u32(tx::RX_HDR_OFF as u64),
        crate::gsp::msgq::SWAP_RX, crate::gsp::tx::BYTES);

    // How far it has got through what we left for it.
    //
    // With the swap flag set on both sides, the firmware's progress
    // through *our* queue is recorded in *its* block, immediately
    // after its own header. Two slots consumed means it read both of
    // the messages that were waiting when it started.
    // Where its read pointer is, as it says, rather than where the
    // field that says so lives. RX_HDR_OFF is the offset *of* the
    // field in the header - 24 - and the pointer is at the value it
    // holds - 32. Reading at 24 reads the field itself, which is a
    // plausible small number and would have been printed as progress.
    let rx_at = read_u32(tx::RX_HDR_OFF as u64) as u64;
    let eaten = read_u32(rx_at + crate::gsp::rx::READ_PTR as u64);
    crate::println!("  it has read {} slot(s) of the two we left it.", eaten);

    if moved == 0 {
        crate::println!("  its end of the queue is set up and empty.");
        // And now wait to be greeted, which is the right way round.
        //
        // `kgspBootstrapRiscvOSEarly` ends in `kgspWaitForRmInitDone`,
        // which blocks on `GSP_INIT_DONE` arriving - the firmware
        // speaks first, unprompted, once it has read the messages
        // that were stuffed in before it started and built its idea
        // of the machine from them. This used to print that nothing
        // would be said until the firmware was asked something, and
        // then ask it something, which had the conversation exactly
        // backwards and papered over a queue we had never filled.
        let began = crate::time::cycles();
        while crate::time::ms_since(began) < 15000 {
            moved = read_u32(tx::WRITE_PTR as u64);
            if moved != 0 {
                break;
            }
            crate::lock::wait_a_little();
        }
        if moved == 0 {
            crate::println!("  it said nothing in {} ms. It has read {} slot(s).",
                crate::time::ms_since(began),
                read_u32(rx_at + crate::gsp::rx::READ_PTR as u64));
            read_the_firmware_s_log(card, regions_at);
            return;
        }
        crate::println!("  it spoke after {} ms.", crate::time::ms_since(began));
    }

    // And now read everything it has to say until it greets us.
    //
    // The firmware does not answer and stop. It posts events as it
    // comes up and the greeting arrives somewhere after them - on
    // this card, after a GSP_SEND_USER_SHARED_DATA. Reading the first
    // message and judging it was how this read 0x101b as "something
    // else happened first" when nothing had gone wrong at all.
    let Some(mut link) = Link::open(block_at, status_at) else {
        return;
    };
    if drain_until(card, &mut link, &plan, regions_at, app_version,
                   crate::gsp::send::GSP_INIT_DONE, 20000).is_none() {
        return;
    }
    crate::println!("  the firmware is up and ready to be used.");
    // Worth seeing on a boot that worked, not only on one that did
    // not: the buffers are the only view into what the firmware is
    // doing, and comparing a good boot against a bad one needs the
    // good one to have been recorded.
    read_the_firmware_s_log(card, regions_at);

    // What the card is, first.
    //
    // This used to send SET_GUEST_SYSTEM_INFO first, because that is
    // what `kgspInitRm` does, and four boots went by waiting for a
    // reply to it. nouveau sends five functions in its whole
    // lifetime - GSP_SET_SYSTEM_INFO and SET_REGISTRY stuffed before
    // boot, GET_GSP_STATIC_INFO as the first call after the greeting,
    // UNLOADING_GUEST_DRIVER at teardown, and CONTINUATION_RECORD for
    // framing - and SET_GUEST_SYSTEM_INFO is not among them.
    //
    // Function 1 is a vGPU call: a guest driver announcing itself to a
    // hypervisor. NVIDIA's host sends it because RM shares code
    // between the GSP-client path and the vGPU-guest path. A driver
    // that is only a GSP client, which is what this is and what
    // nouveau is, has no reason to.
    ask_what_it_is(card, block_at, &plan, &mut link, regions_at, app_version);

    // And then the call that went unanswered, kept and sent last
    // rather than deleted.
    //
    // If the static info above came back, everything needed is already
    // in hand and this costs a few seconds to settle a question: does
    // it go unconsumed because the firmware has no handler for it, or
    // for some other reason? Sending it after the thing that works
    // means the answer is about this call and not about the queue.
    crate::println!("  and the call that went unanswered, now that something \
        else has worked:");
    say_hello(card, block_at, &plan, &mut link, regions_at, app_version);

    // Last, because by now the firmware has had every reason to raise
    // one: whether anything actually arrived.
    what_the_tree_did(card);

    // Everything left that only this card can answer, in one pass - on
    // `gpu booter 0 full`. On a plain boot they were twelve seconds of
    // listening to firmware that had nothing to say, ten of them in one
    // window, out of the twenty-six the step took on the laptop.
    if full {
        run_the_experiments(card, &mut link);
    }

    // And the first thing this driver has ever asked the firmware to
    // make, rather than to describe.
    let resident = make_our_own_objects(card, block_at, &plan, &mut link,
                                        regions_at, app_version, full);

    if resident {
        // No goodbye: the desktop holds the card, and the conversation's
        // cursor is parked so poweroff can finish it - the unschedule,
        // the frees, and the goodbye itself, in that order.
        *DESKTOP_RPC.lock() = Some(DesktopRpc {
            block_at,
            link,
            regions_at,
            app_version,
        });
        crate::println!("  no goodbye yet: the desktop holds the card, \
            and poweroff says it.");
        // The kernel's own channel, and the card's free memory scrubbed
        // with it before any program can be handed some.
        // The panel is on memory of ours before that, if it will go.
        let ours = !LEAVE_THE_DISPLAY.load(core::sync::atomic::Ordering::Relaxed)
            && crate::scanout::at_boot();
        crate::gpu::vram_boot();
        let_the_desktop_draw();
        if ours {
            crate::scanout::settle_at_boot();
        }
    } else {
        // And then say goodbye, which this driver has never done.
        say_goodbye(card, block_at, &plan, &mut link, regions_at,
                    app_version);
    }
}

/// Every question left that only this card can answer, asked in one
/// pass.
///
/// Each of these was going to cost its own boot, and a boot costs a
/// working display and ten minutes. A question that needs its own boot
/// is a question nobody asks, so they are all here and none of them
/// needs anything typed.
///
/// They run after everything that matters has already worked, so a
/// failure in here cannot cost the boot its result, and in an order
/// where nothing earlier disturbs anything later.
fn run_the_experiments(card: &crate::nvidia::Card, link: &mut Link) {
    use crate::gsp::{regs, GSP};
    use crate::nvintr;

    let Some(vector) = gsp_vector() else {
        crate::println!("  no experiments: the firmware's vector is unknown.");
        return;
    };
    let leaf_index = nvintr::leaf_of(vector);
    let bit = nvintr::bit_of(vector);
    let falcon = |off: u64| card.read(GSP.at(off));
    crate::println!("  four questions this card has to answer:");

    // ---- one: is the leaf bit its own latch, or a mirror of SWGEN0?
    //
    // Everything concluded about the firmware not announcing its
    // replies rests on "the leaf would have latched and stayed
    // latched". If the bit instead tracks SWGEN0's level, a signal the
    // firmware raised and cleared itself would leave no trace at all,
    // and the whole negative result is an artifact.
    //
    // Three accesses settle it: raise SWGEN0, confirm the leaf
    // followed, then clear SWGEN0 *alone* and read the leaf without
    // writing it.
    crate::println!("    1. is leaf {} bit {} its own latch, or a mirror of \
        SWGEN0?", leaf_index, vector % 32);
    card.write(GSP.at(regs::falcon::IRQSCLR), regs::falcon::SWGEN0);
    card.write(nvintr::leaf(leaf_index), bit);
    card.write(GSP.at(regs::falcon::IRQSSET), regs::falcon::SWGEN0);
    let with_source = card.read(nvintr::leaf(leaf_index));
    if with_source & bit == 0 {
        crate::println!("       raising SWGEN0 did not set it this time - leaf \
            {} reads {:#010x}. Nothing below means anything.",
            leaf_index, with_source);
    } else {
        // Clear the source and nothing else.
        card.write(GSP.at(regs::falcon::IRQSCLR), regs::falcon::SWGEN0);
        let after = card.read(nvintr::leaf(leaf_index));
        crate::println!("       SWGEN0 set it ({:#010x}), then clearing SWGEN0 \
            alone left {:#010x} - IRQSTAT now {:#010x}",
            with_source, after, falcon(regs::falcon::IRQSTAT));
        if after & bit != 0 {
            crate::println!("       **its own latch.** The bit outlived the \
                cause, so a signal the firmware raised and withdrew would \
                still have left this bit set. The reply result stands.");
        } else {
            crate::println!("       **a mirror.** The bit followed SWGEN0 down, \
                so a signal raised and withdrawn by the firmware leaves no \
                trace here - and 'the leaf never latched' is not evidence that \
                nothing was raised. The reply result then rests only on the \
                acknowledgement counter, which is still three for three \
                unsolicited messages and zero for every reply.");
        }
        card.write(nvintr::leaf(leaf_index), bit);
    }

    // ---- two: does a retrigger on an idle engine invent an interrupt?
    //
    // The handler writes INTR_RETRIGGER after a pass that cleared
    // everything it read, deliberately not on a pass that found
    // nothing. NVIDIA writes it unconditionally. Whether the
    // conditional version is caution or superstition depends on what an
    // idle engine does with it, which is one measurement.
    crate::println!("    2. does a retrigger on an idle engine invent an \
        interrupt?");
    card.write(GSP.at(regs::falcon::IRQSCLR), regs::falcon::SWGEN0);
    card.write(nvintr::leaf(leaf_index), bit);
    nvintr::close_the_window();
    let empty_before = nvintr::empty_passes();
    let events_before = nvintr::events(vector);
    let was_listening = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::enable();
    for _ in 0..10 {
        let_it_signal_again(card);
        crate::time::spin_us(200);
    }
    if !was_listening {
        x86_64::instructions::interrupts::disable();
    }
    let invented = nvintr::events(vector) - events_before;
    let empties = nvintr::empty_passes() - empty_before;
    crate::println!("       ten retriggers on an engine with nothing pending: \
        {} event(s) on vector {}, {} empty pass(es), leaf {} reads {:#010x}",
        invented, vector, empties, leaf_index,
        card.read(nvintr::leaf(leaf_index)));
    if invented == 0 && empties == 0 {
        crate::println!("       nothing. So a retrigger with no cause behind it \
            is a no-op and the handler's gating is caution rather than \
            necessity - it could be written unconditionally, as the vendor \
            does.");
    } else {
        crate::println!("       it invents them. So the gating is load-bearing: \
            retriggering a pass that found nothing of ours would be a loop \
            this driver builds for itself.");
    }

    // ---- three: what does the handler cost?
    //
    // Every argument that an interrupt is affordable inside the
    // sequencer's ten-millisecond window rests on this being
    // microseconds. It is a dozen MMIO accesses and four of them are
    // reads, which are round trips across the bus.
    crate::println!("    3. what does one service pass cost?");
    let mut worst = 0u64;
    let mut total = 0u64;
    let mut taken = 0u64;
    let was_listening = x86_64::instructions::interrupts::are_enabled();
    for _ in 0..8 {
        let before = nvintr::events(vector);
        let began = crate::time::cycles();
        x86_64::instructions::interrupts::disable();
        nvintr::trigger(vector);
        x86_64::instructions::interrupts::enable();
        let deadline = crate::time::cycles();
        while nvintr::events(vector) == before
            && crate::time::us_since(deadline) < 10_000
        {
            core::hint::spin_loop();
        }
        if nvintr::events(vector) != before {
            let took = crate::time::us_since(began);
            total += took;
            taken += 1;
            if took > worst {
                worst = took;
            }
        }
    }
    if !was_listening {
        x86_64::instructions::interrupts::disable();
    }
    if taken == 0 {
        crate::println!("       none of eight triggers came back, which \
            contradicts the delivery test above.");
    } else {
        crate::println!("       {} of 8 triggers delivered; {} us on average \
            from trigger to handler finished, worst {} us. The sequencer's \
            window is about 10000.", taken, total / taken, worst);
    }

    // ---- four: does the firmware ever announce anything unprompted?
    //
    // The question the whole interrupt path exists for, and the one
    // every previous attempt has failed to actually ask: the last
    // listening window exited on its first event and the event was this
    // driver's own. Nothing pending, nothing asked of the card, ten
    // seconds, and the write pointer watched alongside the interrupts -
    // because a message that arrives without an interrupt and an
    // interrupt that arrives without a message mean opposite things.
    crate::println!("    4. does the firmware say anything unprompted in ten \
        seconds?");
    card.write(GSP.at(regs::falcon::IRQSCLR), regs::falcon::SWGEN0);
    card.write(nvintr::leaf(leaf_index), bit);
    card.write(regs::config_mirror::REARM_MSI, 0);
    nvintr::close_the_window();
    let queue_before = link.write_ptr();
    let events_before = nvintr::events(vector);
    let was_listening = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::enable();
    let began = crate::time::cycles();
    let mut moved_at = None;
    while crate::time::us_since(began) < 10_000_000 {
        if moved_at.is_none() && link.write_ptr() != queue_before {
            moved_at = Some(crate::time::us_since(began));
        }
        core::hint::spin_loop();
    }
    if !was_listening {
        x86_64::instructions::interrupts::disable();
    }
    let events = nvintr::events(vector) - events_before;
    let queue_after = link.write_ptr();
    crate::println!("       write pointer {} -> {}, {} event(s) on vector {}, \
        {} pass(es), falcon IRQSTAT {:#010x}, leaf {} {:#010x}",
        queue_before, queue_after, events, vector, nvintr::close_the_window(),
        falcon(regs::falcon::IRQSTAT), leaf_index,
        card.read(nvintr::leaf(leaf_index)));
    match (queue_after != queue_before, events > 0) {
        (true, true) => crate::println!("       **it announces its own \
            messages.** The queue moved{} and the interrupt came with it. \
            Polling is a choice from here.",
            match moved_at { Some(us) => alloc::format!(" after {} us", us),
                             None => alloc::string::String::new() }),
        (true, false) => crate::println!("       it posted a message and said \
            nothing. So the queue has to be watched, and an interrupt is not \
            how this firmware tells anyone about it."),
        (false, true) => crate::println!("       an interrupt with no message \
            behind it, and nothing of ours raised one this time - worth \
            knowing what else can."),
        (false, false) => crate::println!("       silence, and an empty queue. \
            The firmware had nothing to say in ten seconds, which is not \
            evidence either way - it is the absence of a sample."),
    }
}

/// Arm the firmware's interrupt, just before it starts talking.
///
/// ## Why here and not earlier
///
/// ## It refuses, and the refusal is the answer
///
/// This was written to catch three signals the firmware raises while it
/// comes up - one for each of two `GSP_SEND_USER_SHARED_DATA` and one
/// for `GSP_INIT_DONE`, every one of them latched and discarded because
/// nothing was armed until four hundred lines later.
///
/// It does not catch them, and it cannot. On the first boot with the
/// routing check in place:
///
/// ```text
/// the firmware routes 0x01000000 to this host
///   (IRQMASK 0x01040002 and IRQDEST 0x01000000)
///   and SWGEN0 is not in it, so arming vector 155 would arm something
///   that cannot fire. Not armed.
/// ```
///
/// and after GSP-RM has initialised, the same registers read
/// `0x01049042 & 0x01000040 = 0x01000040` - bit 6 present. **The
/// firmware does not route its own signal to the host until it has
/// programmed that routing itself**, which happens inside the
/// initialisation these three signals are reporting the progress of.
///
/// So the signals are real - the drain acknowledges three of them every
/// boot - and they are unroutable while they happen. No arming time
/// would have delivered them. The benefit this function was moved
/// earlier to collect does not exist, and the two register reads below
/// are what found that out, on a path that would otherwise have armed a
/// vector and reported success.
///
/// Kept rather than deleted: it costs two reads, it says plainly why it
/// is not arming, and a firmware that routed earlier would be caught by
/// the same code without anybody having to notice.
///
/// The first attempt at fixing that armed in `bring_up_the_tree`,
/// before the booter loads anything, on the reasoning that earlier is
/// safer. It is not earlier in any way that helps: **GSP-RM raises
/// those signals, so they cannot happen before the RISC-V core is
/// running.** Arming before the booter buys nothing over arming here
/// and costs three things:
///
/// - twenty early returns in `booter_run` sit between there and the
///   point where the guessed vector gets checked, so on every path
///   where the guess matters it is never checked at all;
/// - `reset_the_falcon` runs twice in between, and a posted write to
///   the falcon's `IRQSCLR` while it is in reset is silently dropped -
///   which is exactly the input to a storm, since the handler would
///   then clear the leaf under a cause that never cleared;
/// - the rate window is closed by `drain_until`, which does not run
///   until after the booter, so that whole stretch has no rate guard.
///
/// Here, both resets are behind us, `BCR_CTRL` is valid, the engine is
/// out of reset, and all three signals are still ahead. All of the
/// benefit, almost none of the exposure.
///
/// ## Why the vector is not simply trusted
///
/// It cannot be asked for: the assignment is the firmware's and reading
/// it needs GSP-RM up, which is what this is waiting for. So the number
/// is a constant and the constant is a memory.
///
/// What makes that honest is not the later comparison - that only runs
/// when everything already worked. It is the read below: the
/// host-visible cause set on a RISC-V falcon is
/// `IRQSTAT & RISCV_IRQMASK & RISCV_IRQDEST`, the firmware owns all
/// three, and if `SWGEN0` is not in it then nothing this driver arms
/// can ever fire. That turns "what this card said last boot" into "what
/// this card is routing right now", which is a fact rather than a
/// recollection - and it refuses rather than arming on a card that
/// disagrees.
fn arm_before_the_firmware_speaks(card: &crate::nvidia::Card) {
    use crate::gsp::regs;
    use core::sync::atomic::Ordering;

    if !crate::nvintr::is_up() {
        return;
    }
    let mask = card.read(regs::SECOND + regs::riscv::IRQMASK);
    let dest = card.read(regs::SECOND + regs::riscv::IRQDEST);
    if !crate::nvidia::answered(mask) || !crate::nvidia::answered(dest) {
        crate::println!("  the risc-v core's interrupt routing does not answer \
            yet ({}), so nothing is armed.", crate::nvidia::show(mask));
        return;
    }
    let routed = mask & dest;
    crate::println!("  the firmware routes {:#010x} to this host (IRQMASK \
        {:#010x} and IRQDEST {:#010x})", routed, mask, dest);
    if routed & regs::falcon::SWGEN0 == 0 {
        crate::println!("    and SWGEN0 is not in it, so arming vector {} \
            would arm something that cannot fire. Not armed.",
            EXPECTED_GSP_VECTOR);
        return;
    }
    if !register_what_the_handler_needs(card, EXPECTED_GSP_VECTOR) {
        return;
    }
    crate::nvintr::arm(EXPECTED_GSP_VECTOR);
    card.write(regs::config_mirror::REARM_MSI, 0);
    ARMED_EARLY.store(1, Ordering::SeqCst);
    crate::println!("    vector {} armed, and the card is routing SWGEN0. The \
        table will be asked once the firmware is up and this corrected if it \
        disagrees.", EXPECTED_GSP_VECTOR);
}

/// Make something, rather than ask about something.
///
/// The first allocation this driver has ever sent. Everything up to now
/// has been `GSP_RM_CONTROL` - questions about objects GSP-RM made for
/// itself - and the card has answered all of them. This is the other
/// door: `GSP_RM_ALLOC`, function 103, which creates.
///
/// ## Why a client of our own
///
/// GSP-RM has already made a client, a device and a subdevice, and
/// `GET_GSP_STATIC_INFO` handed us all three handles. Control calls go
/// through them and work. So this is not about getting *a* handle - it
/// is about owning one.
///
/// The internal client is the firmware's. Objects under it are
/// GSP-RM's own accounting, and a host that allocates there is writing
/// into somebody else's namespace and relying on the numbers not
/// colliding. A driver that is going to allocate memory, an address
/// space and a channel needs a namespace it controls, and the root of
/// one is `NV01_ROOT`.
///
/// ## The three handles are names we choose
///
/// Not addresses, and not handed out by the firmware: the host picks
/// them, and the only rules are uniqueness within a client and that the
/// parent exists first. So the failure this is most likely to produce
/// is not a crash but `NV_ERR_INVALID_OBJECT_PARENT` or
/// `NV_ERR_INSUFFICIENT_PERMISSIONS`, and either of those is an answer.
/// Hand the firmware our page directory.
///
/// `NV0080_CTRL_CMD_DMA_SET_PAGE_DIRECTORY` on the **device**, naming
/// an address space allocated `IS_EXTERNALLY_OWNED`. On the firmware's
/// side of this call there is almost nothing: the externally-owned
/// branch stores the root's address against the address space and
/// returns - no walk, no copying, no translation shootdown. From then
/// on, any channel built on that address space gets its instance block
/// programmed with **our** root, and every PDE and PTE below it is
/// already ours. That is the entire division of labour in GSP mode;
/// there is no map RPC and there are no memory objects, so this call
/// is the one door through which a host page becomes visible to the
/// GPU.
///
/// `numEntries` is 4 and cannot be less: the firmware checks that the
/// handed-over root covers the space's whole internal limit, which for
/// a default-sized space is 2^49 - 1, and one root entry covers 2^47.
/// Four entries of eight bytes - the root the handover describes is 32
/// bytes of the 4096 this driver allocated for it.
///
/// Whether the firmware's device object even exports this control is
/// the one link nobody could prove from source - the export tables are
/// generated per build and the firmware's is not in the open tree. So
/// the refusal is reported in full, because "not exported" and
/// "exported but unhappy" lead different places.
fn hand_over_the_page_directory(card: &crate::nvidia::Card, block_at: u64,
                                plan: &crate::gsp::shared::Plan,
                                link: &mut Link, regions_at: u64,
                                app_version: u32, root_at: u64,
                                vaspace: u32) -> bool
{
    use crate::gsp::{alloc, control, send};

    crate::println!("    handing over the page directory: root {:#x}, 4 \
        entries, coherent system memory, for address space {:#010x}",
        root_at, vaspace);
    let mut p = [0u8; control::dma::BYTES];
    let Some(n) = control::dma::set_page_directory(
        &mut p, root_at, 4, control::dma::APERTURE_SYSMEM_COHERENT, vaspace)
    else {
        return false;
    };
    let mut call = [0u8; control::BYTES + control::dma::BYTES];
    let Some(len) = control::build(&mut call, alloc::OUR_CLIENT,
                                   alloc::OUR_DEVICE,
                                   control::dma::SET_PAGE_DIRECTORY, &p[..n])
    else {
        return false;
    };
    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link,
                                            regions_at, app_version,
                                            send::GSP_RM_CONTROL, &call[..len],
                                            8000) else {
        return false;
    };
    match control::answer(&reply) {
        Some((0, _)) => {
            crate::println!("      **taken.** The GPU's view of that address \
                space is now the page tables this kernel built in its own \
                memory - the mapping question is closed.");
            true
        }
        Some((status, _)) => {
            crate::println!("      refused: {:#010x} ({}){}", status,
                send::result_name(status),
                if status == 0x56 {
                    " - NOT_SUPPORTED from a device control most likely \
                     means the firmware's device object does not export \
                     it, which was the one unprovable link"
                } else {
                    ""
                });
            false
        }
        None => false,
    }
}

/// And take it back, before the memory under it stops meaning anything.
fn take_back_the_page_directory(card: &crate::nvidia::Card, block_at: u64,
                                plan: &crate::gsp::shared::Plan,
                                link: &mut Link, regions_at: u64,
                                app_version: u32, vaspace: u32)
{
    use crate::gsp::{alloc, control, send};

    let mut p = [0u8; control::dma::UNSET_BYTES];
    let Some(n) = control::dma::unset_page_directory(&mut p, vaspace) else {
        return;
    };
    let mut call = [0u8; control::BYTES + control::dma::UNSET_BYTES];
    let Some(len) = control::build(&mut call, alloc::OUR_CLIENT,
                                   alloc::OUR_DEVICE,
                                   control::dma::UNSET_PAGE_DIRECTORY,
                                   &p[..n])
    else {
        return;
    };
    if let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link,
                                               regions_at, app_version,
                                               send::GSP_RM_CONTROL,
                                               &call[..len], 8000) {
        match control::answer(&reply) {
            Some((0, _)) => crate::println!("    the page directory is handed \
                back."),
            Some((status, _)) => crate::println!("    the page directory \
                would not go back: {:#010x} ({})", status,
                send::result_name(status)),
            None => {}
        }
    }
}

/// `NV2080_CTRL_CMD_FB_GET_FB_REGION_INFO` - the region table as the
/// firmware would show it to a client, reserved regions filtered out.
///
/// 776 bytes: a count, four bytes of alignment padding, then sixteen
/// 48-byte entries of the same shape the static info carries.
fn ask_for_the_public_map(card: &crate::nvidia::Card, block_at: u64,
                          plan: &crate::gsp::shared::Plan, link: &mut Link,
                          regions_at: u64, app_version: u32) {
    use crate::gsp::{alloc, control, send};

    const CMD: u32 = 0x2080_1320;
    const BYTES: usize = 776;
    const FIRST: usize = 8;
    const PER: usize = 48;

    crate::println!("  the public view of the same map:");
    // Fixed rather than heap: `gsp::alloc` shadows the `alloc` crate
    // in this function, which is the same collision written down once
    // already - and 800 bytes of stack is nothing.
    let mut call = [0u8; control::BYTES + BYTES];
    let params = [0u8; BYTES];
    let Some(len) = control::build(&mut call, alloc::OUR_CLIENT,
                                   alloc::OUR_SUBDEVICE, CMD, &params) else {
        return;
    };
    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link,
                                            regions_at, app_version,
                                            send::GSP_RM_CONTROL, &call[..len],
                                            8000) else {
        return;
    };
    let Some((status, answer)) = control::answer(&reply) else { return };
    if status != 0 {
        crate::println!("    refused: {:#010x} ({}){}", status,
            send::result_name(status),
            if status == 0x56 {
                " - and NOT_SUPPORTED here has a precise meaning: the \
                 handler returns it when no region survives the filter, \
                 so the firmware is saying it has nothing to offer a \
                 client"
            } else {
                ""
            });
        return;
    }
    let word = |at: usize| -> Option<u32> {
        answer.get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
    };
    let long = |at: usize| -> Option<u64> {
        answer.get(at..at + 8)
            .and_then(|b| b.try_into().ok())
            .map(u64::from_le_bytes)
    };
    let Some(count) = word(0) else { return };
    crate::println!("    {} region(s) survive the firmware's own filter:",
        count);
    for n in 0..count.min(16) as usize {
        let at = FIRST + n * PER;
        let (Some(base), Some(limit), Some(reserved)) =
            (long(at), long(at + 8), long(at + 16)) else { break };
        crate::println!("      {:#x} to {:#x}, reserved {:#x}", base, limit,
            reserved);
    }
}

fn make_our_own_objects(card: &crate::nvidia::Card, block_at: u64,
                        plan: &crate::gsp::shared::Plan, link: &mut Link,
                        regions_at: u64, app_version: u32,
                        full: bool) -> bool {
    // Whether the desktop took the channel resident, in which case the
    // client stays alive and the caller skips its goodbye: poweroff
    // settles the whole account.
    let mut made_resident = false;
    use crate::gsp::{alloc, send};

    crate::println!("  making objects of our own, through GSP_RM_ALLOC ({}):",
        send::GSP_RM_ALLOC);

    // One helper, because all three allocations are the same shape and
    // the differences are the interesting part.
    let mut make = |what: &str, parent: u32, object: u32, class: u32,
                    params: &[u8], link: &mut Link| -> bool {
        // Fixed rather than heap: the largest of the three parameter
        // structures is the client's 120 bytes, and `gsp::alloc` shadows
        // the `alloc` crate inside this function anyway.
        const ROOM: usize = alloc::BYTES + alloc::root::BYTES + 32;
        let mut body = [0u8; ROOM];
        let mut call;
        match alloc::build(&mut body, alloc::OUR_CLIENT, parent, object,
                           class, params) {
            Some(n) => call = n,
            None => {
                crate::println!("    the {} would not build.", what);
                return false;
            }
        }
        crate::println!("    {}: handle {:#010x}, class {:#06x}, parent \
            {:#010x}, {} byte(s) of parameters", what, object, class, parent,
            params.len());

        let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link,
                                           regions_at, app_version,
                                           send::GSP_RM_ALLOC, &body[..call],
                                           8000) else {
            return false;
        };
        let Some((status, made)) = alloc::answer(&reply) else {
            crate::println!("      the reply is {} bytes, too short to be an \
                allocation answer.", reply.len());
            return false;
        };
        if status != 0 {
            crate::println!("      it refused with {:#010x} ({}).",
                status, send::result_name(status));
            return false;
        }
        if made != object {
            crate::println!("      it reports handle {:#010x} where {:#010x} \
                was asked for, so the reply is not about what was sent.",
                made, object);
            return false;
        }
        crate::println!("      made. {:#010x} exists and is ours.", object);
        true
    };

    // The root of our own namespace. Its parent is itself: a client has
    // nothing above it, and the reference driver passes the client's own
    // handle for both.
    let mut params = [0u8; alloc::root::BYTES];
    let Some(n) = alloc::root::build(&mut params, alloc::OUR_CLIENT, "muninn")
    else {
        crate::println!("    the client's parameters would not build.");
        return false;
    };
    if !make("a client", alloc::OUR_CLIENT, alloc::OUR_CLIENT,
             alloc::NV01_ROOT, &params[..n], link) {
        crate::println!("    so there is no namespace to hang anything in, \
            and nothing below would mean anything.");
        return false;
    }

    // The card, under our client.
    let mut params = [0u8; alloc::device::BYTES];
    let Some(n) = alloc::device::build(&mut params, 0) else { return false };
    if !make("a device", alloc::OUR_CLIENT, alloc::OUR_DEVICE,
             alloc::NV01_DEVICE_0, &params[..n], link) {
        return false;
    }

    // And the GPU within it, which is where control calls are
    // addressed - so the next thing is to ask our own subdevice a
    // question we have already had answered through the firmware's.
    let mut params = [0u8; alloc::subdevice::BYTES];
    let Some(n) = alloc::subdevice::build(&mut params, 0) else { return false };
    if !make("a subdevice", alloc::OUR_DEVICE, alloc::OUR_SUBDEVICE,
             alloc::NV20_SUBDEVICE_0, &params[..n], link) {
        return false;
    }

    // The check that makes the three worth making.
    //
    // A handle the firmware accepted is not yet a handle that works.
    // The cluster question has already been answered once through
    // GSP-RM's own subdevice and the answer was three, which agrees with
    // what PMC_BOOT_0 says this part is. Asking the same question
    // through a subdevice this driver created, under a client this
    // driver created, is the difference between "the firmware took our
    // allocation" and "our allocation is a usable object".
    crate::println!("    asking our own subdevice the question the firmware's \
        has already answered:");
    ask_it_a_question(card, block_at, plan, link, regions_at, app_version,
                      alloc::OUR_CLIENT, alloc::OUR_SUBDEVICE);

    // And then take them down, because we are the ones who put them up.
    //
    // Freeing the client frees everything under it, so this is one call
    // for three objects. It is done rather than left to
    // `UNLOADING_GUEST_DRIVER`, which would also clean them up: a
    // driver that tells the firmware it is leaving while still holding
    // objects is asking the firmware to tidy up after it, and the whole
    // reason for owning a namespace is being the one who closes it.
    //
    // It is also the only check available on whether the handles were
    // ever real. The firmware cannot free an object it does not
    // believe in, so a refusal here would say the three successes above
    // were about a reply and not about an object.
    let mut body = [0u8; alloc::free::BYTES];
    // `hObjectParent` is zero, not the parent. Both reference drivers
    // set `NV01_NULL_OBJECT` here whatever is being freed.
    let Some(n) = alloc::free::build(&mut body, alloc::OUR_CLIENT, 0,
                                     alloc::OUR_CLIENT)
    else {
        return false;
    };
    // Before taking the namespace down, use it for something.
    //
    // The memory attempt is gone from here. It was answered: both
    // classes returned NOT_SUPPORTED, a parameterless class succeeded
    // in the same boot, and the division of labour is settled - the
    // firmware reports the map, the host owns the heap. Re-earning two
    // 0x56s would cost a reboot and teach nothing, which is the whole
    // objection this project has to silent failures.
    // The same map, through the public door. The static-info table is
    // GSP-RM's *internal* region list; `NV2080_CTRL_CMD_FB_GET_FB_REGION_INFO`
    // is the public one, and CPU-RM's handler for it filters out
    // reserved and internal-only regions before answering. So the two
    // views differ on purpose, and the difference is the diagnosis:
    // if the public view returns one region that matches our region 1,
    // the firmware stands by its table. If it returns NOT_SUPPORTED,
    // the firmware believes there is no publicly allocatable memory on
    // this card at all - which, with 33 usable MiB out of 6144, is
    // close to what it already said.
    ask_for_the_public_map(card, block_at, plan, link, regions_at,
                           app_version);

    // What a channel will need, before anything tries to build one -
    // and then the memory itself, which needs the method buffer size
    // that call returns and the region table from the static info.
    if let Some((usermode, method_bytes, runlist)) =
        what_a_channel_needs_to_know(card, block_at, plan, link, regions_at,
                                     app_version, alloc::OUR_CLIENT,
                                     alloc::OUR_SUBDEVICE)
    {
        {
            use core::sync::atomic::Ordering::Release;
            CHANNEL_FACTS.0.store(usermode, Release);
            CHANNEL_FACTS.1.store(method_bytes, Release);
            CHANNEL_FACTS.2.store(runlist | 0x8000_0000, Release);
        }
        ask_about_compression(card, block_at, plan, link, regions_at, app_version);
        // The graphics context's sizes, before the layout that carves
        // for them. Refusal is spoken and survivable: the boot then
        // proves everything except graphics, exactly as it did before
        // graphics existed.
        let context = ask_for_the_context_sizes(card, block_at, plan, link,
                                                regions_at, app_version);
        if let Some(c) = context.as_ref() {
            *GR_CONTEXT.lock() = Some(c.buffers);
        }
        if let Some(memory) = lay_out_the_channels_memory(card, method_bytes,
                                                          context.as_ref())
        {
            crate::println!("    all of it: instance block {:#x} in the card, \
                userd {:#x}, method buffer {:#x}, shared page {:#x} seen at \
                {:#x}, page directory {:#x}", memory.instance_at,
                memory.userd.phys, memory.method_buffer.phys,
                memory.shared.phys, memory.shared_va, memory.page_directory);

            // The address space - externally owned, because that is
            // what GSP mode *is*: there are no memory objects in this
            // firmware and no map RPC on this part, so the only way a
            // host page becomes visible to the GPU is for the host to
            // own the page tables outright and hand the firmware the
            // root. Which this driver can do, because the tables are
            // already built and verified above.
            let mut free_the_space = |vaspace: u32, link: &mut Link| {
                // The free is still the check it always was: the
                // firmware cannot destroy an object it does not
                // believe in.
                let mut fb = [0u8; alloc::free::BYTES];
                if let Some(fl) = alloc::free::build(&mut fb,
                                                     alloc::OUR_CLIENT, 0,
                                                     vaspace) {
                    if let Some((_, r)) = ask_the_firmware(card, block_at,
                                                            plan, link,
                                                            regions_at,
                                                            app_version,
                                                            send::FREE,
                                                            &fb[..fl], 8000) {
                        match alloc::free::answer(&r) {
                            Some(0) => crate::println!("    the address space \
                                {:#010x} is freed.", vaspace),
                            Some(e) => crate::println!("    the address space \
                                would not free: {:#010x} ({})", e,
                                send::result_name(e)),
                            None => {}
                        }
                    }
                }
            };

            let mut handed = false;
            let vaspace = match ask_for_an_address_space(
                card, block_at, plan, link, regions_at, app_version,
                crate::gsp::alloc::vaspace::IS_EXTERNALLY_OWNED,
                "externally owned - the page tables are ours")
            {
                Some(v) => {
                    handed = hand_over_the_page_directory(
                        card, block_at, plan, link, regions_at, app_version,
                        memory.page_directory, v);
                    if handed {
                        Some(v)
                    } else {
                        // The structure test should not die with the
                        // handover. An externally-owned space whose
                        // root was never handed over would fail the
                        // channel's own construction - the firmware
                        // checks the root exists before it builds a
                        // subcontext - so fall back to a plain space.
                        // The ring address is then unmapped, and that
                        // is survivable for the same reason as before:
                        // nothing is submitted, so nothing is fetched,
                        // so nothing is translated.
                        crate::println!("    falling back to a plain address \
                            space so the channel structure is still \
                            exercised; its ring will be unmapped and \
                            nothing will be submitted to it.");
                        free_the_space(v, link);
                        ask_for_an_address_space(
                            card, block_at, plan, link, regions_at,
                            app_version,
                            crate::gsp::alloc::vaspace::NO_FLAGS,
                            "plain - the firmware's own tables")
                    }
                }
                None => None,
            };

            let mut park: Option<(u32, bool)> = None;
            if let Some(vaspace) = vaspace {
                let (_, resident) = build_a_channel(
                    card, block_at, plan, link, regions_at,
                    app_version, &memory, vaspace,
                    memory.shared_va + shared_page::RING_AT,
                    alloc::ENGINE_COPY0, runlist, usermode,
                    handed, full);

                // The channel proved the desktop; build it a rig of
                // its own - fresh TICs, fresh geometry, its own head -
                // here, before any second thread exists, so nothing
                // ever races the PRAMIN window.
                if let Some((token, gr, ce)) = resident {
                    let mouse = crate::usb::poll_mouse().is_some();
                    match Rig::build(card, &memory, usermode, token, gr,
                                     Some(ce), mouse) {
                        RigBuild::Ready(rig) => {
                            *DESKTOP_RIG.lock() = Some(rig);
                            park = Some((vaspace, handed));
                        }
                        _ => crate::println!("    the rig would not \
                            build again for residency; the channel \
                            comes down with the boot after all."),
                    }
                }
                if park.is_none() {
                    if handed {
                        // Before the space goes, take the root back -
                        // the firmware should not keep an address into
                        // host memory that this kernel is about to
                        // stop meaning.
                        take_back_the_page_directory(card, block_at,
                                                     plan, link,
                                                     regions_at,
                                                     app_version,
                                                     vaspace);
                    }
                    free_the_space(vaspace, link);
                }
            }

            match park {
                Some((vaspace, handed)) => {
                    use core::sync::atomic::Ordering;
                    // The memory moves in whole; it would have been
                    // leaked two lines down anyway, and parked it can
                    // still be found.
                    *DESKTOP.lock() = Some(Desktop {
                        card: crate::nvidia::Card { regs: card.regs,
                                                    boot0: card.boot0 },
                        memory,
                        vaspace,
                        handed,
                    });
                    DESKTOP_STOPPED.store(false, Ordering::Release);
                    DESKTOP_RUN.store(true, Ordering::Release);
                    if crate::thread::cores_ready() > 1 {
                        let _ = crate::thread::spawn_on(
                            1, "desktop", desktop_thread);
                    } else {
                        crate::thread::spawn("desktop", desktop_thread);
                    }
                    crate::cooling::start();
                    crate::cardpower::start();
                    crate::println!("    the desktop thread is away; \
                        the channel, its memory and the address space \
                        stay up with it.");
                    made_resident = true;
                }
                // Leaked for the same reason the page tables are: the
                // card may hold physical pointers to all of it, and
                // this kernel has no way to know the firmware has
                // finished with them.
                None => core::mem::forget(memory),
            }
        }
    }

    if made_resident {
        crate::println!("    the client stays alive with the desktop; \
            poweroff settles the account.");
        return true;
    }
    crate::println!("    freeing client {:#010x}, which takes the device and \
        the subdevice with it:", alloc::OUR_CLIENT);
    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link, regions_at,
                                       app_version, send::FREE, &body[..n],
                                       8000) else {
        crate::println!("      no answer to the free. The objects outlive this \
            boot, and the unload below will have to account for them.");
        return false;
    };
    match alloc::free::answer(&reply) {
        Some(0) => crate::println!("      freed. The firmware knew what we were \
            talking about, which is the last thing those three handles had \
            left to prove."),
        Some(status) => crate::println!("      it refused with {:#010x} ({}) - \
            so whatever was made above, the firmware does not think it is \
            ours to destroy.", status, send::result_name(status)),
        None => crate::println!("      the reply is {} bytes, too short to hold \
            a status.", reply.len()),
    }
    false
}

/// Ask the card for a piece of its own memory.
///
/// The first allocation with a body worth reading. The client, device
/// and subdevice came back as a status and an echoed handle; this class
/// has seven `[IN/OUT]` fields - `size`, `offset`, `pitch`, `attr`,
/// `attr2`, `format` and `comprCovg` - so the reply says what was
/// actually given, not merely that something was.
///
/// ## Several attempts, on purpose
///
/// The parameter words for this class are mostly zero, and a structure
/// whose right answer is mostly zeros is where a missing required field
/// hides. Rather than guess once and spend a boot finding out, this
/// tries the plausible variants in order and stops at the first that
/// works, printing the refusal for each that does not. Every attempt is
/// one RPC, each takes about forty milliseconds, and a refusal is an
/// answer - so four attempts cost a sixth of a second and settle four
/// questions instead of one.
///
/// The variants differ in exactly one thing each, so a success names
/// its own cause:
///
/// 1. the obvious reading - contiguous video memory, size and nothing
///    else;
/// 2. the same with `IGNORE_BANK_PLACEMENT`, which the reference driver
///    sets almost everywhere and which may not be optional;
/// 3. the same addressed to the subdevice rather than the device, in
///    case this class hangs under the GPU and not the card;
/// 4. host memory instead of card memory, which would say the
///    framebuffer heap is not a GSP client's to draw on.
fn ask_for_some_memory(card: &crate::nvidia::Card, block_at: u64,
                       plan: &crate::gsp::shared::Plan, link: &mut Link,
                       regions_at: u64, app_version: u32,
                       device: u32, subdevice: u32) -> bool {
    use crate::gsp::alloc::{self, memory};
    use crate::gsp::send;

    /// A megabyte: big enough to be a real allocation, small enough
    /// that a framebuffer with six thousand of them will not notice.
    /// Sixty-four kilobytes, not a megabyte and not a page.
    ///
    /// That is the granularity the heap actually works in - PMA's
    /// minimum is 64 KiB and the page size for a client allocation with
    /// no page-size attribute lands on BIG, which is 64 KiB on a GA106.
    /// Asking for 4096 would come back as 65536 and muddy the one
    /// number worth checking.
    const WANT: u64 = 64 * 1024;
    /// `NV20_SUBDEVICE_DIAG`, which takes no parameters at all.
    const NV20_SUBDEVICE_DIAG: u32 = 0x0000_208f;

    // Three attempts, each answering something the others cannot.
    //
    // The previous version had four and two of them were going to fail
    // for reasons unrelated to what they varied: `owner` was zero,
    // which `standard_mem.c` rejects outright with INVALID_OWNER, and
    // `rangeHi` was all ones. That second one was reasoned as "name
    // everything, which means the same under either reading of a zero".
    // It is neither reading: when `USE_BEGIN_END` is clear there is an
    // assert that **both** range fields are zero, so all ones is
    // refused before anything looks at it. Four attempts, four
    // refusals, nothing learned - exactly the failure that having four
    // was supposed to avoid.
    let attempts: [(&str, u32, u32, u32, usize); 3] = [
        // By the book, from the 535 source: contiguous video memory,
        // owner non-zero, ranges zero, no flags, size at the 64 KiB
        // granularity the heap actually uses.
        ("video memory, by the book",
         alloc::NV01_MEMORY_LOCAL_USER, device, memory::ATTR_CONTIGUOUS,
         memory::BYTES),
        // The discriminator, and the reason this boot is worth taking.
        //
        // NV20_SUBDEVICE_DIAG is RS_NONE - zero parameter bytes, so
        // nothing in it can be the wrong shape - and its flags in
        // resource_list.h include RS_FLAGS_ALLOC_RPC_TO_ALL, so the
        // reference driver demonstrably sends this one to GSP and GSP
        // demonstrably implements it. NV01_MEMORY_LOCAL_USER carries no
        // RPC flag at all.
        //
        // So if the memory class is refused and this one is accepted in
        // the same boot, that separates "the firmware does not serve
        // memory classes" from "this driver's allocation path is
        // broken" - and those two have completely different next steps.
        ("a diagnostic object, which has no parameters at all",
         NV20_SUBDEVICE_DIAG, subdevice, 0, 0),
        // And host memory, to say whether it is memory classes in
        // general or video memory in particular.
        ("host memory rather than the card's",
         alloc::NV01_MEMORY_SYSTEM, device, memory::ATTR_CONTIGUOUS,
         memory::BYTES),
    ];

    let handle = alloc::OUR_PREFIX | 0x0010;
    for (n, (what, class, parent, attr, params_len)) in
        attempts.iter().enumerate()
    {
        let mut params = [0u8; memory::BYTES];
        if *params_len > 0 {
            let put = |p: &mut [u8], at: usize, v: u32| {
                p[at..at + 4].copy_from_slice(&v.to_le_bytes());
            };
            let put64 = |p: &mut [u8], at: usize, v: u64| {
                p[at..at + 8].copy_from_slice(&v.to_le_bytes());
            };
            // Non-zero, not all ones, and outside the reserved
            // 0xdeaf0000..0xdeaf0009 range, or it is INVALID_OWNER
            // before anything else is looked at. The client handle is
            // legal and says in a log who asked.
            put(&mut params, memory::OWNER, alloc::OUR_CLIENT);
            put(&mut params, memory::TYPE, memory::TYPE_IMAGE);
            // No flags. `size` is read unconditionally - there is no
            // flag that makes it meaningful - and `alignment` is
            // ignored unless an alignment flag is set, which is why it
            // is left zero rather than set to a page size.
            put(&mut params, memory::FLAGS, 0);
            put(&mut params, memory::ATTR, *attr);
            put64(&mut params, memory::SIZE, WANT);
            // rangeLo and rangeHi stay zero: with USE_BEGIN_END clear
            // there is an assert that both are, and a non-zero value is
            // refused rather than interpreted.
            put(&mut params, memory::TAG, 0);
        }
        let params = &params[..*params_len];

        crate::println!("    attempt {}: {} - class {:#06x}, parent {:#010x}, \
            attr {:#010x}, {} byte(s) of parameters",
            n + 1, what, class, parent, attr, params.len());

        let mut body = [0u8; alloc::BYTES + memory::BYTES];
        let Some(len) = alloc::build(&mut body, alloc::OUR_CLIENT, *parent,
                                     handle, *class, params) else {
            crate::println!("      it would not build.");
            continue;
        };
        let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link,
                                           regions_at, app_version,
                                           send::GSP_RM_ALLOC, &body[..len],
                                           8000) else {
            continue;
        };
        let Some((status, _)) = alloc::answer(&reply) else {
            crate::println!("      the reply is {} bytes, too short.",
                reply.len());
            continue;
        };
        if status != 0 {
            crate::println!("      refused: {:#010x}{}", status,
                why_a_memory_request_fails(status));
            continue;
        }

        if params.is_empty() {
            crate::println!("      **made**, and it has no parameters to get \
                wrong - so the firmware does serve a class this driver \
                allocates, and anything refused above is about the class and \
                not about this path.");
            let mut free_body = [0u8; alloc::free::BYTES];
            if let Some(fl) = alloc::free::build(&mut free_body,
                                                alloc::OUR_CLIENT, 0, handle) {
                let _ = ask_the_firmware(card, block_at, plan, link,
                                         regions_at, app_version, send::FREE,
                                         &free_body[..fl], 8000);
            }
            continue;
        }

        crate::println!("      **made.** {:#010x} is {} byte(s) of memory, and \
            ours.", handle, WANT);
        let at = |o: usize| alloc::PARAMS + o;
        if let (Some(size), Some(offset), Some(limit)) = (
            memory::read(&reply, at(memory::SIZE)),
            memory::read(&reply, at(memory::OFFSET)),
            memory::read(&reply, at(memory::LIMIT))) {
            crate::println!("      it gave {} byte(s) at offset {:#x}, limit \
                {:#x}", size, offset, limit);
            // The strongest check, and it needs no outside fact: the
            // firmware sets limit to size - 1, so these two agreeing
            // means the field offsets are right. One wrong offset
            // breaks it.
            if size > 0 && limit == size - 1 {
                crate::println!("        limit is size minus one, which is what \
                    the firmware sets it to - so the three fields were read \
                    from the right places.");
            } else {
                crate::println!("        but limit is not size minus one, so \
                    one of these is being read from the wrong offset and none \
                    of them should be believed.");
            }
            if size == WANT {
                crate::println!("        and exactly what was asked for.");
            } else if size > WANT {
                crate::println!("        rounded up by {} byte(s).",
                    size - WANT);
            }
            // And the one fact from elsewhere: a real offset into the
            // card's own memory has to be inside what the card said it
            // has, which came from a different call entirely.
            const FB: u64 = 6144 * 1024 * 1024;
            if *class == alloc::NV01_MEMORY_LOCAL_USER {
                if offset + size <= FB && offset % WANT == 0 {
                    crate::println!("        it lies inside the {} MiB the card \
                        reported and is {} KiB aligned - neither of which this \
                        reply had to agree with.", FB / (1024 * 1024),
                        WANT / 1024);
                } else {
                    crate::println!("        but that does not fit inside the \
                        {} MiB the card reported, so one of the two is wrong.",
                        FB / (1024 * 1024));
                }
            }
        }
        if let Some(attr_out) = memory::word(&reply, at(memory::ATTR)) {
            crate::println!("      attr came back {:#010x} where {:#010x} went \
                out", attr_out, attr);
        }

        let mut free_body = [0u8; alloc::free::BYTES];
        if let Some(fl) = alloc::free::build(&mut free_body, alloc::OUR_CLIENT,
                                            0, handle) {
            if let Some((_, r)) = ask_the_firmware(card, block_at, plan, link,
                                              regions_at, app_version,
                                              send::FREE, &free_body[..fl],
                                              8000) {
                match alloc::free::answer(&r) {
                    Some(0) => crate::println!("      and given back."),
                    Some(e) => crate::println!("      but it would not take it \
                        back: {:#010x}", e),
                    None => {}
                }
            }
        }
        return true;
    }

    crate::println!("    none of the three were accepted.");
    false
}

/// What a refusal means, from `nvstatuscodes.h` for this firmware.
///
/// Every value in the first version of this was guessed and every one
/// was wrong - `INVALID_ARGUMENT` was written as `0x1` and is `0x1f`,
/// and `0x1a`, labelled "wrong parent", is actually
/// `INSUFFICIENT_RESOURCES`. A confidently wrong sentence beside a
/// correct code is worse than the bare code, because the code can still
/// be looked up and the sentence sends the reader somewhere else.
fn why_a_memory_request_fails(status: u32) -> &'static str {
    match status {
        0x0000_0056 => " - NOT_SUPPORTED: this build of the firmware has no \
            kernel layer, so no client memory resources. Not a parameter \
            problem, and no retry will help",
        0x0000_0022 => " - INVALID_CLASS: the firmware has no descriptor for \
            this class at all",
        0x0000_0036 => " - INVALID_OBJECT_PARENT: an object-graph problem, not \
            a parameter one",
        0x0000_0039 => " - INVALID_OWNER: owner is zero, all ones, or inside \
            the reserved 0xdeaf0000 range",
        0x0000_001f => " - INVALID_ARGUMENT: a field is wrong rather than the \
            idea",
        0x0000_001b => " - INSUFFICIENT_PERMISSIONS",
        0x0000_0040 => " - INVALID_STATE: the code is there and the heap is \
            not",
        0x0000_0051 => " - NO_MEMORY: an internal allocation failed",
        0x0000_001a => " - INSUFFICIENT_RESOURCES: the heap is real and has no \
            block that fits, which is the only refusal here that would mean \
            the path works",
        _ => "",
    }
}

/// The first region of the card's memory the host may allocate from,
/// as base and inclusive limit, or zeros if the table has not been read.
///
/// Recorded rather than re-fetched: the table arrives inside
/// `GET_GSP_STATIC_INFO`, which is sent once, and the code that needs
/// an address is three functions away from the code that has the reply.
/// The card's memory, handed out from the top down.
///
/// A bump allocator and nothing more: `next` is the lowest byte still
/// free, `floor` is where the region (or the console) begins, and
/// every take moves down. Nothing is ever given back - everything
/// carved here is for structures the GPU holds pointers into for the
/// life of a session, and a session ends with the firmware unloading,
/// not with frees. Tops out where the instance block went, since that
/// was placed first at the very top of the usable region.
///
/// Memory from here is NOT zeroed by the allocator. The firmware
/// scrubbed the whole region during its init - that is what the lock
/// over the middle of memory meant - and zeroing tens of megabytes
/// through the one-megabyte PRAMIN window costs seconds per buffer.
/// A caller that needs guaranteed zeros for a small structure zeroes
/// it itself.
struct FbCarve {
    next: u64,
    floor: u64,
}

impl FbCarve {
    /// From the usable region's bounds and the first thing already
    /// placed in it (the instance block, at the top).
    fn under(instance_at: u64, region_base: u64, console_end: u64) -> Self {
        FbCarve {
            next: instance_at,
            floor: region_base.max(console_end),
        }
    }

    /// Carve `bytes`, aligned down to `align`, or say what was left.
    fn take(&mut self, bytes: u64, align: u64, what: &str) -> Option<u64> {
        let at = self.next.checked_sub(bytes)? & !(align - 1);
        if at < self.floor {
            crate::println!("    {} wants {} KiB and only {} KiB remain \
                above the floor.", what, bytes / 1024,
                (self.next - self.floor) / 1024);
            return None;
        }
        self.next = at;
        crate::println!("    {} KiB for {} at {:#x}", bytes / 1024, what, at);
        Some(at)
    }
}

/// The card's memory the boot's carve left, as a heap that frees.
///
/// `FbCarve` only moves down and never gives back, which is right for
/// what the boot builds - those live as long as the firmware does - and
/// wrong for anything made later: a program's channel, its buffers,
/// anything that ends. This is the same first-fit range bookkeeping the
/// card's address spaces use, over physical memory instead.
///
/// Nothing here zeroes. The firmware scrubbed the region at its init,
/// but memory given back and taken again holds whatever its last owner
/// left; a caller that needs zeros writes them.
static VRAM: crate::lock::Mutex<Option<crate::gpuvm::Space>> = crate::lock::Mutex::new(None);

/// Take `bytes` of the card's memory, aligned. None before the desktop's
/// boot has run, or when nothing large enough is free. Whatever the
/// scrubber has finished with rejoins the pool first.
pub fn vram_take(bytes: u64, align: u64, what: &'static str) -> Option<u64> {
    crate::gpu::reap();
    VRAM.lock().as_mut()?.reserve(bytes, align, what)
}

/// Give back what `vram_take` returned. The caller owes the card's
/// silence first: no page table may still point here, no engine still be
/// working in it.
///
/// Once the boot's scrub has run, nothing comes back as it is: it is
/// filled with zeros by the kernel's channel and rejoins the pool when
/// the fill is done (`gpu::quarantine`), so whatever its last owner left
/// - a program's pixels, a context image, an instance block - never
/// reaches the next. A fill that cannot be queued keeps the memory out
/// of the pool for good. Before the scrub has run - nothing has ever
/// handed a program VRAM, and what the boot's own users took they
/// zeroed themselves - it goes straight back.
pub fn vram_give(at: u64) -> bool {
    if crate::gpu::scrubbing() {
        // The handle `vram_take` gave and nothing inside it: a fill from
        // an address in the middle for the whole length would run into
        // the next owner's memory.
        let bytes = VRAM.lock().as_ref().and_then(|h| h.whose(at).filter(|a| a.gpu == at).map(|a| a.bytes));
        return match bytes {
            Some(b) => crate::gpu::quarantine(at, b),
            None => false,
        };
    }
    vram_give_now(at)
}

/// Back into the pool at once: memory known to be clean (the scrubber's,
/// once its fill is done), or the kernel channel's own instance block,
/// which nothing else will see before poweroff.
pub fn vram_give_now(at: u64) -> bool {
    VRAM.lock().as_mut().and_then(|h| h.release(at)).is_some()
}

/// Exactly `[at, at + bytes)` taken, if all of it is free: for fencing off
/// a range the scrubber may still be writing.
pub fn vram_take_at(at: u64, bytes: u64, what: &'static str) -> Option<u64> {
    VRAM.lock().as_mut()?.reserve_at(at, bytes, what)
}

/// The pool's bounds, [base, limit): what BAR1 maps (gpu.rs `bar1_build`).
pub fn vram_bounds() -> Option<(u64, u64)> {
    VRAM.lock().as_ref().map(|h| (h.base, h.limit))
}

/// The pool's size and what of it is free, in bytes.
pub fn vram_sizes() -> (u64, u64) {
    VRAM.lock().as_ref().map(|h| (h.limit - h.base, h.gaps().iter().map(|g| g.1).sum())).unwrap_or((0, 0))
}

/// The pool's free ranges, (start, bytes), 4 KiB-aligned: what the boot's
/// scrub fills.
pub fn vram_gaps() -> alloc::vec::Vec<(u64, u64)> {
    VRAM.lock().as_ref().map(|h| h.gaps()).unwrap_or_default()
}

/// `gpu memory`: the heap's state, then a take, a write and readback at
/// both ends through the window, a give, and a take again that must land
/// where the first one did - which is the only proof that giving back
/// does anything.
fn gpu_memory(card: &crate::nvidia::Card) {
    use crate::gsp::regs::pramin;
    {
        let held = VRAM.lock();
        let Some(heap) = held.as_ref() else {
            crate::println!("  no heap: the desktop's boot did not run on \
                the card, so nothing was carved and nothing is left over.");
            return;
        };
        crate::println!("  the card's memory after boot: {:#x}..{:#x}, {} \
            MiB, {} KiB taken in {} piece(s), largest free run {} MiB",
            heap.base, heap.limit, (heap.limit - heap.base) >> 20,
            heap.used() >> 10, heap.areas().len(), heap.largest_gap() >> 20);
        for a in heap.areas() {
            crate::println!("    {:#x} {:>8} KiB  {}", a.gpu, a.bytes >> 10,
                a.what);
        }
    }
    const BYTES: u64 = 1 << 20;
    let Some(at) = vram_take(BYTES, 0x10000, "the memory test") else {
        crate::println!("  could not take a megabyte.");
        return;
    };
    let head = 0x600d_0000u32 | (at >> 20) as u32 & 0xffff;
    let tail = !head;
    let ok_write = pramin::write(card, at, &head.to_le_bytes())
        && pramin::write(card, at + BYTES - 4, &tail.to_le_bytes());
    let got = (pramin::read(card, at), pramin::read(card, at + BYTES - 4));
    let ok_read = got == (Some(head), Some(tail));
    crate::println!("  took 1 MiB at {:#x}; wrote {:#010x} at its start and \
        {:#010x} at its end, read back {:x?} - {}", at, head, tail, got,
        if ok_write && ok_read { "the memory is ours" } else { "WRONG" });
    let gave = vram_give(at);
    // Given back through the scrubber: back in the pool once its fill is
    // done.
    let began = crate::time::cycles();
    while crate::gpu::scrubbing() && VRAM.lock().as_ref().is_some_and(|h| h.whose(at).is_some())
          && crate::time::us_since(began) < 1_000_000 {
        crate::gpu::reap();
        core::hint::spin_loop();
    }
    let again = vram_take(BYTES, 0x10000, "the memory test, again");
    let same = again == Some(at);
    crate::println!("  gave it back ({}), took again: {:x?} - {}",
        if gave { "accepted" } else { "REFUSED" }, again,
        if gave && same { "the same place, so giving back works" }
        else { "WRONG: not where the first one was" });
    if let Some(a) = again {
        vram_give(a);
    }
}

/// What the boot learned that every channel needs: the usermode region
/// (where the doorbell is), the method buffer size the firmware wants,
/// and the copy engine's runlist with bit 31 set so zero means unknown.
static CHANNEL_FACTS: (core::sync::atomic::AtomicU32,
                       core::sync::atomic::AtomicU32,
                       core::sync::atomic::AtomicU32) =
    (core::sync::atomic::AtomicU32::new(0),
     core::sync::atomic::AtomicU32::new(0),
     core::sync::atomic::AtomicU32::new(0));

/// The firmware conversation borrowed for a run of calls: the parked
/// cursor, the card, and three verbs. Every call made after boot goes
/// through one of these, which holds the conversation for its whole
/// life - a channel's calls are a sequence, and another caller's calls
/// landing between them would be answered out of order.
pub(crate) struct Firmware<'a> {
    card: &'a crate::nvidia::Card,
    rpc: &'a mut DesktopRpc,
    plan: crate::gsp::shared::Plan,
}

/// The firmware, borrowed for a run of calls by anything after boot.
/// None when there is no conversation to borrow - no desktop on the
/// card this boot, or poweroff has said goodbye.
pub(crate) fn with_firmware<R>(f: impl FnOnce(&mut Firmware) -> R) -> Option<R> {
    let card = desktop_card()?;
    // Taken with `hold`, not spun for: a call waits for its answer with
    // interrupts let in, so the holder can be preempted, and a thread of
    // the same core spinning for the lock with interrupts off would never
    // let it run again (2026-12-23: a lost D3D11 program froze the
    // machine, poweroff included). `hold` yields to it instead.
    let mut held = crate::thread::hold(&DESKTOP_RPC);
    let rpc = held.as_mut()?;
    let mut fw = Firmware { card: &card, rpc, plan: crate::gsp::shared::plan() };
    Some(f(&mut fw))
}

/// `with_firmware`, giving up when the conversation is not had in `ms`
/// milliseconds: for poweroff, which must finish either way.
pub(crate) fn with_firmware_within<R>(ms: u64, f: impl FnOnce(&mut Firmware) -> R) -> Option<R> {
    let card = desktop_card()?;
    let mut held = crate::thread::hold_for(&DESKTOP_RPC, ms)?;
    let rpc = held.as_mut()?;
    let mut fw = Firmware { card: &card, rpc, plan: crate::gsp::shared::plan() };
    Some(f(&mut fw))
}

/// The root of BAR1's address space, as the firmware reports it
/// (`bar1PdeBase`): a page of the card's memory. Under GSP the host owns
/// what hangs below it. 0 until the static info has been read.
static BAR1_ROOT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(crate) fn bar1_root() -> Option<u64> {
    let v = BAR1_ROOT.load(core::sync::atomic::Ordering::Acquire);
    (v != 0).then_some(v)
}

/// The card the desktop holds, as a register window anything may read
/// and write through. Registers, not state: holding a copy is harmless.
pub(crate) fn desktop_card() -> Option<crate::nvidia::Card> {
    // Asked by threads the timer can stop and by system calls, on one core.
    let _here = crate::thread::NoPreempt::new();
    let held = DESKTOP.lock();
    held.as_ref().map(|d| crate::nvidia::Card { regs: d.card.regs, boot0: d.card.boot0 })
}

/// The copy engine the kernel's own channel runs on: bit 31 set, the
/// engine type in 30:16, its runlist in 15:0. Zero until the boot found
/// one whose runlist is not the graphics engine's.
static KERNEL_COPY: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// (engine type, runlist) for the kernel's own channel, once known.
pub(crate) fn kernel_copy_engine() -> Option<(u32, u32)> {
    let v = KERNEL_COPY.load(core::sync::atomic::Ordering::Acquire);
    (v != 0).then_some(((v >> 16) & 0x7fff, v & 0xffff))
}

/// What the boot learned that every channel needs, once it has: the
/// usermode region, the method buffer size, and the copy engine's
/// runlist.
pub(crate) fn channel_facts() -> Option<(u32, u32, u32)> {
    use core::sync::atomic::Ordering::Acquire;
    let (u, m, r) = (CHANNEL_FACTS.0.load(Acquire), CHANNEL_FACTS.1.load(Acquire),
                     CHANNEL_FACTS.2.load(Acquire));
    (u != 0 && m != 0 && r != 0).then_some((u, m, r & 0x7fff_ffff))
}

/// Whether the firmware was found not to answer while the display was being
/// taken. Every call then waits eight seconds for nothing, and with a black
/// panel in front of somebody the way out must be short.
static FIRMWARE_GONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub(crate) fn firmware_gone() -> bool {
    FIRMWARE_GONE.load(core::sync::atomic::Ordering::Acquire)
}

pub(crate) fn give_the_firmware_up() {
    crate::log_println!("  the firmware does not answer; it is asked nothing more this boot");
    FIRMWARE_GONE.store(true, core::sync::atomic::Ordering::Release);
}

impl Firmware<'_> {
    /// Hand an externally-owned address space our page directory.
    pub(crate) fn hand_over(&mut self, root: u64, space: u32) -> bool {
        hand_over_the_page_directory(self.card, self.rpc.block_at, &self.plan,
                                     &mut self.rpc.link, self.rpc.regions_at,
                                     self.rpc.app_version, root, space)
    }

    /// And take it back, before the space is freed.
    pub(crate) fn take_back(&mut self, space: u32) {
        take_back_the_page_directory(self.card, self.rpc.block_at, &self.plan,
                                     &mut self.rpc.link, self.rpc.regions_at,
                                     self.rpc.app_version, space);
    }

    fn call(&mut self, function: u32, body: &[u8]) -> Option<::alloc::vec::Vec<u8>> {
        if firmware_gone() {
            return None;
        }
        ask_the_firmware(self.card, self.rpc.block_at, &self.plan,
                         &mut self.rpc.link, self.rpc.regions_at,
                         self.rpc.app_version, function, body, 8000)
            .map(|(_, reply)| reply)
    }

    /// Make an object. The status, or u32::MAX when nothing came back.
    pub(crate) fn make(&mut self, parent: u32, handle: u32, class: u32, params: &[u8]) -> u32 {
        use crate::gsp::{alloc, send};
        let mut body = [0u8; alloc::BYTES + 512];
        let Some(len) = alloc::build(&mut body, alloc::OUR_CLIENT, parent,
                                     handle, class, params) else { return u32::MAX };
        let Some(reply) = self.call(send::GSP_RM_ALLOC, &body[..len]) else {
            return u32::MAX;
        };
        match alloc::answer(&reply) {
            Some((0, made)) if made != handle => u32::MAX - 1,
            Some((status, _)) => status,
            None => u32::MAX,
        }
    }

    /// A control call on an object. The status and the answer.
    pub(crate) fn control(&mut self, handle: u32, cmd: u32, params: &[u8])
        -> (u32, ::alloc::vec::Vec<u8>)
    {
        use crate::gsp::alloc;
        self.control_as(alloc::OUR_CLIENT, handle, cmd, params)
    }

    /// A control call on the firmware's own subdevice, as its own client:
    /// the calls NVIDIA's kernel half makes for itself. u32::MAX when the
    /// boot never saw those handles.
    pub(crate) fn internal(&mut self, cmd: u32, params: &[u8]) -> (u32, ::alloc::vec::Vec<u8>) {
        use core::sync::atomic::Ordering::Relaxed;
        match (INTERNAL_CLIENT.load(Relaxed), INTERNAL_SUBDEVICE.load(Relaxed)) {
            (0, _) | (_, 0) => (u32::MAX, ::alloc::vec::Vec::new()),
            (client, subdevice) => self.control_as(client, subdevice, cmd, params),
        }
    }

    fn control_as(&mut self, client: u32, handle: u32, cmd: u32, params: &[u8])
        -> (u32, ::alloc::vec::Vec<u8>)
    {
        use crate::gsp::{control, send};
        // Room for the largest parameters asked so far: the graphics
        // context's promote, 560 bytes. A call that does not fit is
        // never sent - which twice came back as "no answer", which it
        // was not.
        let mut body = [0u8; control::BYTES + 640];
        let Some(len) = control::build(&mut body, client, handle,
                                       cmd, params) else { return (u32::MAX, ::alloc::vec::Vec::new()) };
        match self.call(send::GSP_RM_CONTROL, &body[..len])
            .as_ref().and_then(|r| control::answer(r).map(|(s, a)| (s, a.to_vec())))
        {
            Some(answer) => answer,
            None => (u32::MAX, ::alloc::vec::Vec::new()),
        }
    }

    /// Free an object. The status.
    pub(crate) fn free(&mut self, handle: u32) -> u32 {
        use crate::gsp::{alloc, send};
        let mut body = [0u8; alloc::free::BYTES];
        let Some(len) = alloc::free::build(&mut body, alloc::OUR_CLIENT, 0,
                                           handle) else { return u32::MAX };
        self.call(send::FREE, &body[..len])
            .and_then(|r| alloc::free::answer(&r))
            .unwrap_or(u32::MAX)
    }
}

pub(crate) fn status_name(s: u32) -> ::alloc::string::String {
    match s {
        0 => "NV_OK".into(),
        u32::MAX => "no answer".into(),
        x if x == u32::MAX - 1 => "made something other than what was asked".into(),
        x if x == u32::MAX - 2 => "refused a step".into(),
        e => ::alloc::format!("{:#010x} ({})", e, crate::gsp::send::result_name(e)),
    }
}

/// `gpu channel`: a channel built after boot while the desktop's keeps
/// running, through the same code a program's `open` uses - its own
/// address space and page tables, an instance block from the heap, a
/// copy engine, bound and scheduled. Then one submission, whose fence
/// the kernel writes, waited for, and the channel closed with
/// everything given back. Run twice in a row, the second run proves the
/// first one's teardown was complete.
fn a_channel_after_boot(_card: &crate::nvidia::Card) {
    // Saved first: if the card stops answering, the log still says what
    // was being built.
    crate::serial::save_now("before building a channel after boot");
    let began = crate::time::cycles();
    let slot = match crate::gpu::open(crate::gpu::KERNEL) {
        Ok(s) => s,
        Err(why) => {
            crate::println!("  no channel: {}", why);
            return;
        }
    };
    crate::println!("  channel open in slot {} (id {}), {} ms", slot, slot + 1,
        crate::time::us_since(began) / 1000);
    let fenced = crate::gpu::submit(crate::gpu::KERNEL, 0, 0)
        .and_then(|seq| {
            let t = crate::time::cycles();
            crate::gpu::wait(crate::gpu::KERNEL, seq, 2000)
                .map(|_| (seq, crate::time::us_since(t)))
        });
    match fenced {
        Ok((seq, us)) => crate::println!("  **fence {} landed {} us after the \
            doorbell**", seq, us),
        Err(why) => crate::println!("  the submission did not finish: {} - WRONG", why),
    }
    match crate::gpu::close(crate::gpu::KERNEL) {
        Ok(()) => crate::println!("  closed, everything given back. {} ms in all.",
            crate::time::us_since(began) / 1000),
        Err(why) => crate::println!("  the close was not clean: {}", why),
    }
}

/// A question for the firmware after boot, through the conversation the
/// desktop parked.
///
/// Until now every call to the firmware happened inside the boot step
/// that started it, or at poweroff. A program that draws with the card
/// will need to ask for channels and memory while the desktop runs, so
/// the first thing to prove is that the conversation can be picked up
/// mid-session - its cursor intact, the firmware still listening - and
/// put down again for the next caller.
///
/// The question is the cluster mask, asked at boot already: a GA106 has
/// three, so the answer is known and anything else is a broken pickup.
fn firmware_answers_after_boot(card: &crate::nvidia::Card) {
    use crate::gsp::{alloc, control, send};
    let mut held = crate::thread::hold(&DESKTOP_RPC);
    let Some(rpc) = held.as_mut() else {
        crate::println!("  nothing is talking to the firmware: the desktop \
            did not come up on the card this boot, or poweroff has already \
            said goodbye.");
        return;
    };
    let plan = crate::gsp::shared::plan();
    let mut call = [0u8; control::BYTES + control::GPC_INFO_BYTES];
    let params = [0u8; control::GPC_INFO_BYTES];
    let Some(len) = control::build(&mut call, alloc::OUR_CLIENT,
                                   alloc::OUR_SUBDEVICE,
                                   control::GET_FERMI_GPC_INFO, &params) else {
        crate::println!("  the question would not build.");
        return;
    };
    crate::println!("  asking the running firmware which graphics clusters \
        are enabled (the boot asked the same; a GA106 has three):");
    let answered = ask_the_firmware(card, rpc.block_at, &plan, &mut rpc.link,
                                    rpc.regions_at, rpc.app_version,
                                    send::GSP_RM_CONTROL, &call[..len], 8000);
    match answered.as_ref().and_then(|(_, r)| control::answer(r)) {
        Some((0, p)) if p.len() >= 4 => {
            let mask = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            crate::println!("  NV_OK: mask {:#x}, {} cluster(s) - {}", mask,
                mask.count_ones(),
                if mask.count_ones() == 3 {
                    "the conversation picks up after boot"
                } else {
                    "an answer, but not the card's"
                });
        }
        Some((0, p)) => crate::println!("  NV_OK with {} byte(s) of answer, \
            too few for the mask.", p.len()),
        Some((e, _)) => crate::println!("  refused: {:#010x} ({})", e,
            send::result_name(e)),
        None => crate::println!("  no answer."),
    }
}

/// The firmware's own three handles, stashed when the static info
/// passes through. Internal controls - the context-buffer sizes among
/// them - are served only to the client the firmware made for itself,
/// and these are its names for it.
static INTERNAL_CLIENT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static INTERNAL_SUBDEVICE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

static USABLE_FROM: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
static USABLE_TO: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
/// What the firmware keeps for itself: (first byte, bytes).
static KEPT: crate::lock::Mutex<Vec<(u64, u64)>> = crate::lock::Mutex::new(Vec::new());
/// Whether the firmware says that region may be compressed.
static USABLE_COMPRESSED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// The map of the card's memory, out of a reply already in hand.
///
/// `fbRegionInfoParams` is at byte 840 of `GspStaticConfigInfo`, inside
/// the 2168 bytes `GET_GSP_STATIC_INFO` returns - so this table has
/// been arriving every boot since that call started working and nobody
/// read it. No RPC, no reboot, no risk.
///
/// It matters because the division of labour is the reverse of what
/// this driver assumed. Asking the firmware for memory returned
/// `NV_ERR_NOT_SUPPORTED` twice: the firmware reports the map and the
/// host owns the heap. This is the table CPU-RM's own
/// `memmgrInitBaseFbRegions_FWCLIENT` consumes, and taking that
/// function's job is the work in front of us.
fn where_the_memory_is(reply: &[u8]) {
    use crate::gsp::static_config::{self as sc, fb_regions as fb};

    // The internal handles ride in the same reply, 300 bytes after the
    // name this driver has read from it every boot.
    let handle = |at: usize| reply.get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .unwrap_or(0);
    let (hc, hs) = (handle(sc::INTERNAL_CLIENT),
                    handle(sc::INTERNAL_SUBDEVICE));
    if hc != 0 && hs != 0 {
        INTERNAL_CLIENT.store(hc, core::sync::atomic::Ordering::Relaxed);
        INTERNAL_SUBDEVICE.store(hs, core::sync::atomic::Ordering::Relaxed);
        crate::println!("  the firmware's internal client is {:#010x}, its \
            subdevice {:#010x} - the address internal controls answer to",
            hc, hs);
    }

    let Some(count) = fb::count(reply) else {
        crate::println!("  the memory map is not where it was expected, or \
            reports a count it cannot have.");
        return;
    };
    crate::println!("  the card's memory, in {} region(s) as the firmware \
        reports them:", count);

    let mut usable = 0u64;
    let mut reserved_bytes = 0u64;
    KEPT.lock().clear();
    for n in 0..count as usize {
        let Some(at) = fb::at(reply, n) else { break };
        let base = fb::long(reply, at + fb::BASE);
        let limit = fb::long(reply, at + fb::LIMIT);
        let reserved = fb::long(reply, at + fb::RESERVED);
        // base and limit are inclusive, so the span is limit - base + 1.
        let span = limit.saturating_sub(base).saturating_add(1);
        crate::println!("    {}: {:#x} to {:#x}, {} MiB{}", n, base, limit,
            span / (1024 * 1024),
            if reserved == span {
                alloc::format!(" - reserved = {:#x}, exactly the region's \
                    size, so the whole region is out", reserved)
            } else if reserved != 0 {
                // A number smaller than the region would mean the
                // firmware wants a piece, not the whole - CPU-RM still
                // excludes the region, but the right response would be
                // a split. Printed exactly because the two cases call
                // for different code.
                alloc::format!(" - reserved = {:#x} of {:#x}, a piece rather \
                    than the whole, which the exclusion rule rounds up", 
                    reserved, span)
            } else {
                alloc::string::String::new()
            });
        crate::println!("       performance {}, compressed {}, iso {}, \
            protected {}", fb::word(reply, at + fb::PERFORMANCE),
            yes_no(fb::flag(reply, at + fb::SUPPORT_COMPRESSED)),
            yes_no(fb::flag(reply, at + fb::SUPPORT_ISO)),
            yes_no(fb::flag(reply, at + fb::PROTECTED)));
        if reserved == 0 {
            usable += span;
            if USABLE_TO.load(core::sync::atomic::Ordering::Relaxed) == 0 {
                USABLE_FROM.store(base, core::sync::atomic::Ordering::Relaxed);
                USABLE_TO.store(limit, core::sync::atomic::Ordering::Relaxed);
                USABLE_COMPRESSED.store(fb::flag(reply, at + fb::SUPPORT_COMPRESSED),
                                        core::sync::atomic::Ordering::Relaxed);
            }
        } else {
            reserved_bytes += span;
            KEPT.lock().push((base, span));
        }
    }

    // The cross-check, against a number from a different field of the
    // same structure rather than from this table's own arithmetic.
    //
    // `fb_length` is the gross size of the card's memory. The regions
    // are already net of what the firmware kept for itself, so the two
    // are *supposed* to disagree, and the size of the disagreement
    // should land near the reserved region this driver placed itself.
    // Agreement to the byte would be the surprising result.
    if let Some(gross) = sc::long(reply, sc::FB_LENGTH) {
        crate::println!("    {} MiB usable across the regions, {} MiB in \
            reserved ones, against {} MiB the card reports in total",
            usable / (1024 * 1024), reserved_bytes / (1024 * 1024),
            gross / (1024 * 1024));
        let short_by = gross.saturating_sub(usable + reserved_bytes);
        crate::println!("      so {} MiB is accounted for nowhere in the \
            table, which is the firmware's own carve-out at the top of \
            memory.", short_by / (1024 * 1024));
    }
}

/// Ask the card for an address space to see memory through.
///
/// The first object on the only road to running code - VA space, then a
/// channel group, then a channel, then an engine - and the first thing
/// this driver has asked the firmware to build that holds state.
///
/// `NV20_SUBDEVICE_DIAG` proved the transport. It does not prove this:
/// a parameterless diagnostic shim and a stateful, engine-backed
/// address space are different asks, and only one of them is on the
/// path to a triangle.
///
/// ## Why the reply is worth more than its status
///
/// `vaBase` and `vaSize` are `[in, out]`. Sent as zero, they come back
/// holding the base and size the firmware actually chose. That is the
/// same class of evidence as `limit == size - 1` on a memory handle: a
/// reply the firmware had no reason to make self-consistent unless it
/// parsed the structure it was sent. A status of `NV_OK` beside two
/// zeros would mean something took the message and filled in nothing.
fn ask_for_an_address_space(card: &crate::nvidia::Card, block_at: u64,
                            plan: &crate::gsp::shared::Plan, link: &mut Link,
                            regions_at: u64, app_version: u32, flags: u32,
                            what: &str) -> Option<u32> {
    use crate::gsp::alloc::{self, vaspace};
    use crate::gsp::send;

    let mut params = [0u8; vaspace::BYTES];
    let Some(n) = vaspace::build(&mut params, flags) else {
        crate::println!("    the address space's parameters would not build.");
        return None;
    };
    let handle = alloc::OUR_PREFIX | 0x0020;
    crate::println!("    asking for an address space: handle {:#010x}, class \
        {:#06x}, parent {:#010x}, index {} (a new one), flags {:#x} ({}), big \
        page size 0 (the system's default)",
        handle, alloc::FERMI_VASPACE_A, alloc::OUR_DEVICE, vaspace::NEW,
        flags, what);

    let mut body = [0u8; alloc::BYTES + vaspace::BYTES];
    let Some(len) = alloc::build(&mut body, alloc::OUR_CLIENT,
                                 alloc::OUR_DEVICE, handle,
                                 alloc::FERMI_VASPACE_A, &params[..n]) else {
        crate::println!("    the allocation would not build.");
        return None;
    };
    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link,
                                            regions_at, app_version,
                                            send::GSP_RM_ALLOC, &body[..len],
                                            8000) else {
        return None;
    };
    let Some((status, _)) = alloc::answer(&reply) else {
        crate::println!("      the reply is {} bytes, too short to be an \
            allocation answer.", reply.len());
        return None;
    };
    if status != 0 {
        crate::println!("      refused: {:#010x} ({}){}", status,
            send::result_name(status), why_a_memory_request_fails(status));
        return None;
    }

    // What it chose, out of the two fields it fills in.
    let at = |o: usize| alloc::PARAMS + o;
    let base = vaspace::long(&reply, at(vaspace::VA_BASE));
    let size = vaspace::long(&reply, at(vaspace::VA_SIZE));
    let big = vaspace::word(&reply, at(vaspace::BIG_PAGE_SIZE));
    crate::println!("      **made.** {:#010x} is an address space, and ours.",
        handle);
    match (base, size) {
        (Some(b), Some(sz)) if sz != 0 => {
            crate::println!("      it chose base {:#x} and {} GiB of address \
                space, ending at {:#x}", b, sz / (1024 * 1024 * 1024),
                b.wrapping_add(sz).wrapping_sub(1));
            // The card's own memory is six gibibytes. An address space
            // far larger than that is the expected answer and the
            // interesting one: it means this is a *virtual* range the
            // card will map into, not a view of what it physically has.
            const FB: u64 = 6144 * 1024 * 1024;
            if sz > FB {
                crate::println!("        which is larger than the {} MiB the \
                    card physically has - so this is a range to map into \
                    rather than a window onto what exists, which is what an \
                    address space is for.", FB / (1024 * 1024));
            }
        }
        (Some(_), Some(_)) => crate::println!("      but it filled in a size of \
            zero, so something took the message and chose nothing. The status \
            says yes and the body says nothing was decided."),
        _ => crate::println!("      and the reply is too short to hold the base \
            and size it chose."),
    }
    match big {
        // Zero is what was sent, and the header says zero means the
        // system default - so an echoed zero is the firmware declining
        // to name it rather than choosing nothing. The first version of
        // this line read it as a disagreement with the page tables,
        // which is the same confident-wrong-sentence mistake again.
        Some(0) => crate::println!("      and it echoed back a big page size \
            of zero, which is what was sent and means the system's default. \
            It does not say what that default is, so the 64 KiB this \
            driver's page tables assume is still unconfirmed from the card."),
        Some(b) if b as u64 == crate::nvmmu::BIG_PAGE => crate::println!(
            "      big page size {} KiB, which is what this driver's page \
            tables already assume", b / 1024),
        Some(b) => crate::println!("      big page size {} KiB, which is not \
            the {} KiB this driver's page tables assume", b / 1024,
            crate::nvmmu::BIG_PAGE / 1024),
        None => {}
    }

    // Deliberately *not* freed here any more. A channel is built on an
    // address space and cannot outlive it, so the free moved out to the
    // caller - which now has something to do with the handle in
    // between. Proving the firmware will destroy it is still worth
    // having; it just happens later.
    Some(handle)
}

/// What a graphics context is made of, by the firmware's own account.
///
/// The nine buffers the client owes the graphics engine, with the
/// sizes and alignments the firmware wants for them. Asked through the
/// internal subdevice - the firmware's own, named in the static info -
/// because this control is one the firmware only answers to itself.
/// The graphics context's nine buffers as the firmware sized them,
/// kept for channels made after boot: the question can only be put to
/// the firmware's internal client, which runtime calls do not speak as.
static GR_CONTEXT: crate::lock::Mutex<Option<[(u16, u64, u64, bool, bool); 9]>> =
    crate::lock::Mutex::new(None);

/// The boot channel's own nine, as promoted: (id, card memory, address
/// in its space or 0, bytes, initialised). A buffer the firmware keeps
/// for the whole engine can be shared from here.
static BOOT_CONTEXT: crate::lock::Mutex<Option<[(u16, u64, u64, u64, bool); 9]>> =
    crate::lock::Mutex::new(None);

pub(crate) fn boot_context() -> Option<[(u16, u64, u64, u64, bool); 9]> {
    *BOOT_CONTEXT.lock()
}

/// (promote id, size, alignment, needs zeroing, mapped) for each of the
/// nine, or None when the boot never asked.
pub(crate) fn context_sizes() -> Option<[(u16, u64, u64, bool, bool); 9]> {
    *GR_CONTEXT.lock()
}

struct ContextSizes {
    /// (promote id, table index, needs zeroing, mapped into the VAS)
    /// resolved to (id, size, alignment, zero, mapped).
    buffers: [(u16, u64, u64, bool, bool); 9],
}

/// Ask the firmware how the card's memory system is set up, for one
/// reason: whether programs may have compressed render targets
/// (compression.rs says why the answer settles it). Any refusal, and
/// anything in the answer other than what is needed, leaves every kind
/// uncompressed, as it was before this was asked.
fn ask_about_compression(card: &crate::nvidia::Card, block_at: u64,
                         plan: &crate::gsp::shared::Plan, link: &mut Link,
                         regions_at: u64, app_version: u32) {
    use crate::compression::{self as cz, Config};
    use crate::gsp::{control, send};
    use core::sync::atomic::Ordering::Relaxed;

    let (client, subdevice) = (INTERNAL_CLIENT.load(Relaxed), INTERNAL_SUBDEVICE.load(Relaxed));
    if client == 0 || subdevice == 0 {
        crate::println!("  compression: the firmware's internal handles were never seen, so it cannot be \
            asked - render targets stay uncompressed");
        return;
    }
    crate::println!("  asking how the memory system is set up, for compression:");
    // At most a control call's body.
    let mut call = alloc::vec![0u8; control::BYTES + cz::BYTES];
    let Some(len) = control::build(&mut call, client, subdevice, cz::GET_STATIC_CONFIG,
                                   &[0u8; cz::BYTES]) else { return };
    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link, regions_at, app_version,
                                            send::GSP_RM_CONTROL, &call[..len], 8000) else { return };
    let Some((status, answer)) = control::answer(&reply) else { return };
    if status != 0 {
        crate::println!("  compression: the firmware refused the question, {:#010x} ({}) - render \
            targets stay uncompressed", status, send::result_name(status));
        return;
    }
    let Some(c) = Config::read(answer) else {
        crate::println!("  compression: {} byte(s) of answer where {} were due - render targets stay \
            uncompressed", answer.len(), cz::BYTES);
        return;
    };
    crate::println!("  compression: raw mode {}, one to one {}, one to four {}, tags backed {}, \
        post-L2 {}, bug 3046774 {}, a tag's page {} KiB (shift {}); l2 {} KiB, ram type {}, {} slice(s)",
        yes_no(c.raw_mode), yes_no(c.one_to_one), yes_no(c.one_to_four), yes_no(!c.no_backing),
        yes_no(!c.no_plc), yes_no(c.plc_bug), c.page >> 10, c.page_shift, c.l2_bytes >> 10,
        c.ram_type, c.slices);
    match c.terms(USABLE_COMPRESSED.load(Relaxed)) {
        Ok(t) => {
            cz::learned(t);
            // The panel scans from zero until this kernel has a display
            // driver (`carve`'s own rule, above the instance block).
            let (_, picture) = crate::screen::where_it_is();
            cz::set_in_the_way(cz::overlaps((0, picture as u64), &KEPT.lock()));
            crate::println!("  compression: programs' render targets in VRAM can be compressed, in \
                steps of {} KiB, colour {} post-L2 compression - {}",
                t.page >> 10, if t.plc { "with" } else { "without" },
                if cz::in_the_way() { "but are not: the picture on the screen is in memory the firmware keeps, \
                    where the tags are" } else { "unless `gpu compress off` says not" });
        }
        Err(why) => crate::println!("  compression: {} - render targets stay uncompressed", why),
    }
}

fn ask_for_the_context_sizes(card: &crate::nvidia::Card, block_at: u64,
                             plan: &crate::gsp::shared::Plan,
                             link: &mut Link, regions_at: u64,
                             app_version: u32) -> Option<ContextSizes> {
    use crate::gsp::control::{self, gr};
    use crate::gsp::send;
    use core::sync::atomic::Ordering;

    let client = INTERNAL_CLIENT.load(Ordering::Relaxed);
    let subdevice = INTERNAL_SUBDEVICE.load(Ordering::Relaxed);
    if client == 0 || subdevice == 0 {
        crate::println!("  the firmware's internal handles were never seen, \
            so the context sizes cannot be asked for.");
        return None;
    }

    crate::println!("  asking what a graphics context is made of:");
    // At most a control call's body.
    let mut call = alloc::vec![0u8; control::BYTES + gr::INFO_BYTES];
    let params = alloc::vec![0u8; gr::INFO_BYTES];
    let len = control::build(&mut call, client, subdevice,
                             gr::CONTEXT_BUFFERS_INFO, &params)?;
    let (_, reply) = ask_the_firmware(card, block_at, plan, link, regions_at,
                                      app_version, send::GSP_RM_CONTROL,
                                      &call[..len], 8000)?;
    let (status, answer) = control::answer(&reply)?;
    if status != 0 {
        crate::println!("    refused: {:#010x} ({})", status,
            send::result_name(status));
        return None;
    }

    // Engine 0 is GR0. Print the whole table once - every row is a
    // fact about this part nobody outside NVIDIA has written down.
    for n in 0..25 {
        if let Some((size, align)) = gr::info(answer, n) {
            if size != 0 && size != u32::MAX {
                crate::println!("    buffer {:#04x}: {} KiB, aligned {:#x}",
                    n, size / 1024, align);
            }
        }
    }

    // The nine, in promote order. PRIV_ACCESS appears twice - the
    // unrestricted copy is the same size - and is the one buffer that
    // goes over unmapped.
    let want: [(u16, usize, bool, bool); 9] = [
        (gr::ID_MAIN, gr::IDX_MAIN, true, true),
        (gr::ID_PATCH, gr::IDX_PATCH, true, true),
        (gr::ID_BUNDLE_CB, gr::IDX_BUNDLE_CB, false, true),
        (gr::ID_PAGEPOOL, gr::IDX_PAGEPOOL, false, true),
        (gr::ID_ATTRIBUTE_CB, gr::IDX_ATTRIBUTE_CB, false, true),
        (gr::ID_RTV_CB, gr::IDX_RTV_CB, false, true),
        (gr::ID_FECS_EVENT, gr::IDX_FECS_EVENT, true, true),
        (gr::ID_PRIV_ACCESS, gr::IDX_PRIV_ACCESS, true, false),
        (gr::ID_UNRESTRICTED, gr::IDX_PRIV_ACCESS, true, true),
    ];
    let mut buffers = [(0u16, 0u64, 0u64, false, false); 9];
    for (n, (id, index, zero, mapped)) in want.iter().enumerate() {
        let (size, align) = gr::info(answer, *index)?;
        if size == 0 || size == u32::MAX {
            crate::println!("    buffer index {:#04x} reads {:#x}, which \
                means this part does not have it - and the set was \
                supposed to be universal. Stopping.", index, size);
            return None;
        }
        let mut size = size as u64;
        // The main context gets the subcontext headers appended: 64
        // VEIDs, each header page-aligned, after the context itself is
        // page-aligned - the reference drivers both do this arithmetic
        // and the firmware expects its result.
        if *id == gr::ID_MAIN {
            size = ((size + 0xfff) & !0xfff) + 64 * 0x1000;
        }
        buffers[n] = (*id, size, (align as u64).max(0x1000), *zero, *mapped);
    }
    let total: u64 = buffers.iter().map(|b| b.1).sum();
    crate::println!("    nine buffers, {} KiB in all, the main context \
        carrying 64 subcontext headers", total / 1024);
    Some(ContextSizes { buffers })
}

/// Ask the card the three things a channel needs to know.
///
/// None of this builds anything. It is the layer under the channel, and
/// it goes first because every one of these answers is a number that
/// would otherwise be a constant in the source - and a constant that
/// should have been a question is how this driver has lost most of its
/// days.
///
/// - **Where the doorbell is.** `regBases[USERMODE]` rather than a
///   hardcoded `0x810000`.
/// - **How big the method buffer is.** The firmware asserts the
///   descriptor has a non-zero size, and the size is its to state.
/// - **Which runlist the copy engine is on.** That id goes into the
///   doorbell token, so a wrong one rings a bell nobody is listening
///   for - silently, which is this project's recurring failure.
///
/// Returns what it learned, or nothing if any of it could not be had.
fn what_a_channel_needs_to_know(card: &crate::nvidia::Card, block_at: u64,
                                plan: &crate::gsp::shared::Plan,
                                link: &mut Link, regions_at: u64,
                                app_version: u32, client: u32,
                                subdevice: u32)
    -> Option<(u32, u32, u32)>
{
    use crate::gsp::control::discovery as d;
    use crate::gsp::{control, send};

    crate::println!("  asking what a channel needs to know:");

    // A control call with a body of `n` zero bytes, answered or not.
    let mut ask = |what: &str, cmd: u32, params_len: usize,
                   link: &mut Link| -> Option<alloc::vec::Vec<u8>> {
        // At most a control call's body.
        let mut call = alloc::vec![0u8; control::BYTES + params_len];
        // At most a control call's body.
        let params = alloc::vec![0u8; params_len];
        let len = control::build(&mut call, client, subdevice, cmd, &params)?;
        let (_, reply) = ask_the_firmware(card, block_at, plan, link,
                                         regions_at, app_version,
                                         send::GSP_RM_CONTROL, &call[..len],
                                         8000)?;
        let (status, answer) = control::answer(&reply)?;
        if status != 0 {
            crate::println!("    {}: refused, {:#010x} ({})", what, status,
                send::result_name(status));
            return None;
        }
        Some(answer.to_vec())
    };

    // ---- where the doorbell is ---------------------------------------
    let chip = ask("the chip's register bases", d::CHIP_INFO, d::chip::BYTES,
                   link)?;
    let usermode = d::chip::reg_base(&chip, d::chip::USERMODE)?;
    crate::println!("    the usermode register base is {:#x}, so the doorbell \
        is at {:#x}", usermode, usermode + DOORBELL_IN_USERMODE);
    // Free, and from a path that shares nothing with this one: the
    // device id this call reports has to be the one found in
    // configuration space before any of this existed.
    let word = |at: usize| -> Option<u32> {
        chip.get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
    };
    // This word is PCI configuration dword zero - `(device << 16) |
    // vendor` - and the reference driver pulls both halves out of it.
    // The first version of this masked the low half, printed NVIDIA's
    // vendor id 0x10de, and declared that one of the two readings must
    // be wrong. The data was right and the reading was not, which is
    // the exact shape of mistake this project spent a day writing down:
    // a confident line that sends the reader somewhere else.
    if let Some(ids) = word(d::chip::PCI_DEVICE_ID) {
        let (vendor, device) = (ids & 0xFFFF, ids >> 16);
        crate::println!("    it calls itself {:04x}:{:04x}{}", vendor, device,
            if (vendor, device) == (0x10de, 0x2520) {
                " - the same pair read out of configuration space before any \
                 of this existed, by a path that shares nothing with it"
            } else {
                " - which is not the 10de:2520 configuration space reported"
            });
    }
    // In megabytes, not bytes. Dividing by a mebibyte turned this
    // card's 8192 into the zero the first run printed.
    if let Some(bar1) = word(d::chip::BAR1_SIZE) {
        crate::println!("    and bar1 is {} MiB{}", bar1,
            if bar1 == 8192 {
                " - which is what the bar itself measures, so the firmware \
                 and the bus agree"
            } else {
                ""
            });
    }

    // ---- how big the method buffer is --------------------------------
    let mb = ask("the copy engine's method buffer size",
                 d::CE_METHOD_BUFFER_SIZE, d::METHOD_BUFFER_BYTES, link)?;
    let method_bytes = u32::from_le_bytes(mb.get(..4)?.try_into().ok()?);
    crate::println!("    a copy engine's fault method buffer wants {} byte(s)",
        method_bytes);
    if method_bytes == 0 {
        crate::println!("      which is zero, and the firmware asserts this \
            is not zero when a channel is built. Something is wrong with the \
            question rather than the answer.");
        return None;
    }

    // ---- which runlist the copy engine is on -------------------------
    let table = ask("the engine table", d::DEVICE_INFO_TABLE,
                    d::devices::BYTES, link)?;
    let count = d::devices::count(&table)?;
    crate::println!("    {} engine(s) on this card:", count);
    let mut copy0 = None;
    let mut graphics = None;
    let mut copies: Vec<(u32, u32)> = Vec::new();
    for n in 0..count {
        let kind = d::devices::data(&table, n, d::devices::RM_ENGINE_TYPE)
            .unwrap_or(0);
        let runlist = d::devices::data(&table, n, d::devices::RUNLIST)
            .unwrap_or(0);
        let name = d::devices::name(&table, n);
        crate::println!("      {:<10} engine type {:>3}, runlist {}",
            name, kind, runlist);
        if kind == crate::gsp::alloc::ENGINE_COPY0 && copy0.is_none() {
            copy0 = Some(runlist);
        }
        if kind == 1 && graphics.is_none() {
            graphics = Some(runlist);
        }
        // NV2080_ENGINE_TYPE_COPY0..COPY9 are 9..18.
        if (9..=18).contains(&kind) {
            copies.push((kind, runlist));
        }
    }
    // The kernel's own channel - TLB invalidates for every program's
    // address space - goes on a copy engine whose runlist is not the
    // graphics one, so it never waits behind a program's draws or
    // takes the 3D engine's time.
    match (graphics, copies.iter().find(|c| Some(c.1) != graphics)) {
        (Some(_), Some(&(kind, runlist))) => {
            crate::println!("    the kernel's own channel will use copy engine type {} \
                on runlist {}, away from the graphics runlist", kind, runlist);
            KERNEL_COPY.store(0x8000_0000 | (kind << 16) | runlist,
                              core::sync::atomic::Ordering::Release);
        }
        _ => crate::println!("    no copy engine off the graphics runlist, so no \
            channel of the kernel's own - programs will get no card"),
    }
    let Some(runlist) = copy0 else {
        crate::println!("    but no copy engine is in the table, and that is \
            the engine a first channel was going to be bound to.");
        return None;
    };
    crate::println!("    the first copy engine is on runlist {}, so a channel \
        on it is woken with token {:#010x}", runlist,
        (runlist << 16) | 0);

    Some((usermode, method_bytes, runlist))
}

/// `NVC361_NOTIFY_CHANNEL_PENDING`, the offset of the doorbell inside
/// the usermode aperture. The base is asked for; this is fixed.
pub(crate) const DOORBELL_IN_USERMODE: u32 = 0x90;

/// Everything a channel needs to exist, laid out in memory.
///
/// Nothing here talks to the firmware. It allocates, it zeroes, it
/// builds page tables, and it checks its own work - all of which can be
/// wrong in ways a boot would not report, so all of which is verified
/// here where saying so costs nothing.
///
/// ## Where each piece has to live, and why
///
/// The **instance block** must be in the card's own memory: the
/// firmware requires it of a GSP client, and the GPU reaches it
/// physically through the channel's instance pointer rather than
/// through any address space. So the host's only job is to put 4 KiB
/// of zeros there, which the PRAMIN window does without needing
/// anything built first. RAMFC is the first 512 bytes of that same
/// block, not a separate allocation.
///
/// **USERD**, the **method buffer**, the **GPFIFO ring**, the
/// **pushbuffer** and the **semaphore** can all be in host memory. Of
/// those, only the last three are read by the GPU through its own
/// address space, so only they need page-table entries - and they fit
/// in one 4 KiB page, which is one leaf entry under five levels.
///
/// That is the whole reason this is smaller than it looked: a BAR1
/// mapping would be faster and is what a real driver uses, but nothing
/// here needs one.
struct ChannelMemory {
    /// In the card's memory. Physical, because that is how it is used.
    instance_at: u64,
    /// In the host's. Physical for the firmware, virtual for us.
    userd: crate::dma::Buffer,
    method_buffer: crate::dma::Buffer,
    /// Ring, pushbuffer and semaphore, in one page.
    shared: crate::dma::Buffer,
    /// Where the card will see that page.
    shared_va: u64,
    /// The top of the page tables, for `SET_PAGE_DIRECTORY`.
    page_directory: u64,
    /// The graphics context's nine buffers, if sizes were known:
    /// (promote id, physical, virtual or 0 for the unmapped one, size,
    /// initialise).
    context: Option<[(u16, u64, u64, u64, bool); 9]>,
    /// An offscreen render target, carved and mapped when the context
    /// was: (physical, virtual, pitch in bytes, width, height).
    rt: Option<(u64, u64, u32, u32, u32)>,
    /// The live scanout, mapped into the same address space:
    /// (virtual, pitch in bytes, width, height). Physical is zero -
    /// the GOP surface sits at the bottom of the card's memory.
    scanout: Option<(u64, u32, u32, u32)>,
    /// The draw streams' own page, mapped right behind the shared one.
    push2: crate::dma::Buffer,
    /// The pages behind that, for the panes' streams - chrome, corners,
    /// content, title and close box per pane, rebuilt every composed
    /// frame (`deskplan::span`).
    push3: crate::dma::Buffer,
    /// And the panes' vertices behind those, a slot a pane.
    push4: crate::dma::Buffer,
    /// Where the two shaders sit in the card's address space -
    /// (vertex, fragment) - once the compiled bytes are in the build
    /// and uploaded.
    shaders: Option<(u64, u64)>,
    /// The compute page - (physical, virtual) - code then QMD.
    compute: Option<(u64, u64)>,
    /// The back buffer: a full screen's worth of the card's memory,
    /// mapped but never scanned out. Frames are drawn here and
    /// copied to the glass whole.
    back: Option<u64>,
    /// The texture page - (physical, virtual) - checkerboard, TIC
    /// pool, TSC pool, descriptor buffer.
    texture: Option<(u64, u64)>,
    /// The quad shaders' addresses, when aboard: (vertex, fragment).
    quad_shaders: Option<(u64, u64)>,
    /// The colour pair's, likewise.
    col_shaders: Option<(u64, u64)>,
    /// The console's shadow, mapped page by page out of host memory:
    /// (virtual, width, height, pitch in bytes). The CPU keeps writing
    /// text into it at RAM speed; the copy engine reads the same pages,
    /// so a frame staged from this is the live console and not a
    /// capture.
    console: Option<(u64, u32, u32, u32)>,
    /// The staging surface the copy engine fills from the shadow, in
    /// the card's memory where the sampler is at home.
    staging: Option<u64>,
    /// The wallpaper, when WALLPAPR.RAW was on the boot volume at
    /// panel size: the file's pages mapped for the card, the video
    /// memory carved for the sampler's copy, and the corner pixel the
    /// witnesses will expect - (file va, video va, corner).
    wallpaper: Option<(u64, u64, u32)>,
    /// The file's bytes, held for as long as the card's mapping of
    /// them exists.
    wallpaper_pages: Option<crate::screen::Pages>,
    /// The extra sessions: (canvas va, staging va) per session whose
    /// surface was carved and mapped. The canvas pages themselves are
    /// leaked into 'static and adopted by the terminal module.
    sessions: [Option<(u64, u64)>; crate::terminal::EXTRA],
    /// Win32 window surfaces, same shape, adopted by the window
    /// module: a program's window pixels are copied in, the sampler
    /// reads them out, and the window becomes a pane.
    win_surfaces: [Option<(u64, u64)>; crate::window::SURFACES],
    /// The title labels' home: (physical, virtual) of a strip for each
    /// thing a pane can show, and the corners' atlas behind them.
    labels: Option<(u64, u64)>,
}

/// Where in the card's address space the context buffers are seen.
/// Above the shared page's 128 GiB, clear of everything else, and with
/// room under it for the attribute buffer's power-of-two alignment.
const CONTEXT_VA: u64 = 0x30_0000_0000;

/// Where the offscreen render target is seen. Its own region, so a
/// clear that runs wild cannot reach the context buffers below it.
const RT_VA: u64 = 0x40_0000_0000;

/// Where the live scanout is seen - the console's own pixels, mapped
/// so the 3D engine can paint where the panel is looking.
const SCANOUT_VA: u64 = 0x50_0000_0000;

/// And where a screen's worth of the card's memory is seen that is ours to
/// show, once the display is (scanout.rs).
const GLASS_VA: u64 = SCANOUT_VA + 0x1_0000_0000;

/// Where the two screens the desktop is drawn in and shown from are in the
/// card's memory, one after the other: the bottom of the pool, kept out of it
/// from the start, so that the display and BAR1 reach both. The first is seen
/// at `GLASS_VA` and the second at `BACK_VA`. 0: could not be mapped. With no
/// second the back buffer is elsewhere, and is copied from.
static SCREENS: [core::sync::atomic::AtomicU64; 2] = [const { core::sync::atomic::AtomicU64::new(0) }; 2];
const SCREEN_VAS: [u64; 2] = [GLASS_VA, BACK_VA];
/// Which of them is on the glass, or will be when the display is ours. The
/// compositor's to change.
static FRONT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

pub(crate) fn glass() -> Option<u64> {
    use core::sync::atomic::Ordering::Acquire;
    let at = SCREENS[FRONT.load(Acquire)].load(Acquire);
    (at != 0).then_some(at)
}

pub(crate) fn is_a_screen(at: u64) -> bool {
    at != 0 && SCREENS.iter().any(|s| s.load(core::sync::atomic::Ordering::Acquire) == at)
}

/// Whether the desktop can be shown from where it was drawn.
pub(crate) fn two_screens() -> bool {
    SCREENS.iter().all(|s| s.load(core::sync::atomic::Ordering::Acquire) != 0)
}

/// Whether the desktop's frames are for the screens above, or are copied to
/// the UEFI's picture.
static PRESENTS_OURS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Somebody wants a frame presented whole, and how many have been.
static WHOLE_WANTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static WHOLE_DONE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Where in the card's memory the desktop's frames go.
fn presented_at() -> u64 {
    if PRESENTS_OURS.load(core::sync::atomic::Ordering::Acquire) { glass().unwrap_or(0) } else { 0 }
}

/// Have the desktop draw into memory of ours, or into the UEFI's picture
/// again, and wait until a whole frame is there. Whatever the panel shows
/// stands still until it is pointed at it.
pub(crate) fn desktop_draws_to(ours: bool) -> bool {
    use core::sync::atomic::Ordering::SeqCst;
    if ours && glass().is_none() {
        return false;
    }
    let before = WHOLE_DONE.load(SeqCst);
    // In this order: whoever sees the wish sees where to.
    PRESENTS_OURS.store(ours, SeqCst);
    WHOLE_WANTED.store(true, SeqCst);
    // At boot this is what it waits for.
    let_the_desktop_draw();
    let began = crate::time::cycles();
    while WHOLE_DONE.load(SeqCst) == before {
        if crate::time::ms_since(began) > 2000 || !DESKTOP_RUN.load(SeqCst) {
            return false;
        }
        crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(2)));
        crate::thread::sleep();
    }
    true
}

/// Where the two shaders are seen, header-first, 128-aligned.
const SHADER_VA: u64 = 0x60_0000_0000;

/// Where the compute page is seen: the kernel's code at the bottom,
/// the QMD at +0x100.
const COMPUTE_VA: u64 = 0x70_0000_0000;

/// Where the back buffer is seen - a full screen the panel never
/// scans, so a frame is only ever copied to the glass finished.
const BACK_VA: u64 = 0x80_0000_0000;

/// Where the texture page is seen: 256 KiB of checkerboard, then the
/// TIC pool, the TSC pool and the descriptor buffer in one page.
const TEXTURE_VA: u64 = 0x90_0000_0000;
/// The console shadow's pages, read-only to the card.
const CONSOLE_VA: u64 = 0xa0_0000_0000;
/// A screen-sized staging surface in the card's own memory: the copy
/// engine fills it from the console's shadow each frame, and the
/// sampler reads it at video-memory speed.
const STAGING_VA: u64 = 0xb0_0000_0000;
/// The wallpaper file's pages, read-only to the card: the source of
/// one staging copy at rig build, never read again after it.
const WALLPAPER_VA: u64 = 0xc0_0000_0000;
/// A screen's worth of the card's memory holding the wallpaper, where
/// the sampler reads it every composed frame.
const WALLPAPER_VRAM_VA: u64 = 0xd0_0000_0000;
/// The extra sessions' canvases, read-only host pages like the
/// console's shadow, one slot of address space per session.
const fn session_va(i: usize) -> u64 {
    0xe0_0000_0000 + i as u64 * 0x1_0000_0000
}
/// And their staging surfaces in the card's own memory.
const fn session_staging_va(i: usize) -> u64 {
    0xe8_0000_0000 + i as u64 * 0x1_0000_0000
}
/// Win32 windows' surfaces - the pages a program's window pixels are
/// copied into so the sampler can read them - and their staging. Where
/// they are, and that none lies on another, is `deskplan`'s.
const fn win_va(i: usize) -> u64 {
    crate::deskplan::va::window(i)
}
const fn win_staging_va(i: usize) -> u64 {
    crate::deskplan::va::window_staging(i)
}
/// The pane title labels: 512x20 RGBA strips in video memory, one for
/// each thing a pane can show, rendered once and sampled forever; and
/// the corners' atlas behind the last.
const LABEL_VA: u64 = crate::deskplan::va::LABELS_AT;
const LABEL_BYTES: u64 = crate::deskplan::va::LABEL_BYTES;
const LABELS: usize = crate::deskplan::LABELS;
// The sessions' staging surfaces are the last thing below the windows'.
const _: () = assert!(crate::deskplan::SESSIONS == crate::terminal::EXTRA
    && session_staging_va(crate::terminal::EXTRA) <= win_va(0));

/// What the render target is filled with before the clear, so a
/// readback can tell a cleared pixel from an untouched one. Not a
/// plausible colour, address or count.
const RT_SENTINEL: u32 = 0xa5a5_a5a5;

/// Where in the card's memory the instance block goes.
///
/// Derived, not chosen. The region table says which memory is the
/// host's to hand out; the rest is what this driver has already worked
/// out about the card and must stay clear of.
const INSTANCE_BLOCK_BYTES: u64 = 4096;

/// Where the card will see the shared page.
///
/// High, and deliberately so. The firmware reserves 512 MiB at 4 GiB in
/// every address space when it is splitting the range with the host, so
/// anything below 4.5 GiB risks colliding with memory that is not ours.
/// 128 GiB is clear of it by any reading.
const SHARED_PAGE_VA: u64 = 0x20_0000_0000;

fn lay_out_the_channels_memory(card: &crate::nvidia::Card, method_bytes: u32,
                               context: Option<&ContextSizes>)
    -> Option<ChannelMemory>
{
    use core::sync::atomic::Ordering;

    crate::println!("  laying out what a channel needs:");

    // ---- a page of the card's own memory, for the instance block ----
    //
    // Chosen from the table rather than from a constant, and then moved
    // past everything this driver already knows is spoken for. Each of
    // those exclusions is a number measured on this card, not a guess:
    // the firmware's own reserve, the region the video BIOS locked, and
    // the console the panel is still scanning.
    let (base, limit) = (USABLE_FROM.load(Ordering::Relaxed),
                         USABLE_TO.load(Ordering::Relaxed));
    if limit == 0 {
        crate::println!("    the memory map has not been read, so there is no \
            region to take a page from.");
        return None;
    }
    // From the top of the usable region, downwards.
    //
    // The first version took the bottom and moved up past twice the
    // console, on the reasoning that a surface can be scanned from a
    // back buffer above the one being drawn into. On this card that
    // arithmetic excludes the whole region: the screen is 23,040 KiB -
    // the framebuffer's stride is padded to 4096 pixels, not the 2560
    // it displays - and twice that is 45 MiB against a usable region
    // ending at 35.
    //
    // The table is also stranger than expected. Region 1 is the only
    // one the firmware offers, `0x1c0000` to `0x22dffff`, and the
    // console occupies zero to 22.5 MiB - *inside* it. So the
    // firmware's idea of usable does not account for the console the
    // panel is scanning, and a driver that trusted the table alone
    // would allocate on top of the picture.
    //
    // Taking the top of the region answers both: it is inside what the
    // firmware says is ours, and it is as far from the console as the
    // region allows. The console is still checked explicitly rather
    // than assumed to be below, because "as far as possible" is not the
    // same as "clear".
    let (_, screen) = crate::screen::where_it_is();
    let stride = crate::gsp::regs::pramin::STRIDE;
    // The last stride-aligned block that fits inside the region.
    let top = (limit + 1).saturating_sub(INSTANCE_BLOCK_BYTES) & !(stride - 1);
    let chosen = if top < base {
        crate::println!("    the usable region {:#x}..{:#x} is smaller than \
            the window's stride, so nothing stride-aligned fits in it.",
            base, limit);
        None
    } else if top < screen {
        crate::println!("    the top of the usable region is {:#x}, which is \
            still inside the {} KiB the panel is scanning from zero. There is \
            nowhere in this region that is both the firmware's to give and \
            not on screen.", top, screen / 1024);
        None
    } else {
        crate::println!("    the usable region is {:#x}..{:#x} and the console \
            runs to {:#x}, so the top of the region clears it by {} MiB",
            base, limit, screen, (top - screen) / (1024 * 1024));
        Some((0usize, top))
    };
    let (region, instance_at) = chosen?;
    let _ = region;
    crate::println!("    the instance block goes at {:#x} in the card's own \
        memory - the top of the only region the firmware offers, and {} MiB \
        clear of the picture", instance_at, (instance_at - screen) / (1024 * 1024));

    // Zeroed, because the firmware requires it of an instance block and
    // says so in as many words.
    if !crate::gsp::regs::pramin::fill(card, instance_at,
                                      INSTANCE_BLOCK_BYTES, 0) {
        crate::println!("    but the window would not reach it, so it could \
            not be zeroed and a channel built on it would start from \
            whatever was there.");
        return None;
    }
    // And read back, because a write through a sliding window that was
    // aimed wrongly lands somewhere real and says nothing.
    let window = crate::gsp::regs::pramin::aim(card, instance_at)?;
    let first = card.read(window);
    let last = card.read(window + INSTANCE_BLOCK_BYTES - 4);
    if first != 0 || last != 0 {
        crate::println!("    but it still reads {:#010x}..{:#010x} - the \
            window was aimed somewhere else and the zeros went there.",
            first, last);
        return None;
    }
    crate::println!("    zeroed, and it reads back zero at both ends.");

    // ---- the host's share ------------------------------------------
    let mut mapper = unsafe {
        crate::memory::page_table(crate::memory::phys_offset())
    };
    // USERD is 512 bytes, 512-aligned, and the processor writes GPPut
    // into it on every submission - so uncached, not write-combined: a
    // combine buffer holding the one word that says "look now" is the
    // whole bug.
    let userd = crate::dma::alloc(512, 512, crate::dma::Caching::Uncached,
                                  &mut mapper)?;
    let method_buffer = crate::dma::alloc(method_bytes as usize, 4096,
                                          crate::dma::Caching::WriteBack,
                                          &mut mapper)?;
    let shared = crate::dma::alloc(4096, 4096, crate::dma::Caching::Uncached,
                                   &mut mapper)?;
    // A second page, right behind the first in the card's view: the
    // draw streams are too long to share the first page with the ring,
    // the release, the two clears and the semaphores.
    let push2 = crate::dma::alloc(4096, 4096, crate::dma::Caching::Uncached,
                                  &mut mapper)?;
    // The pages for the panes' streams: a pane with its frame is five
    // draws - chrome, corners, content, title, close box - of about a
    // kibibyte of methods each. And the pages for their vertices, which
    // outgrew the first page's spare corners when the skin arrived. How
    // many of each is `deskplan`'s to say: as many as every pane the
    // desktop holds can need.
    let push3 = crate::dma::alloc(shared_page::PANE_PUSH_BYTES as usize, 4096,
                                  crate::dma::Caching::Uncached,
                                  &mut mapper)?;
    let push4 = crate::dma::alloc(shared_page::PANE_VERTS_BYTES as usize, 4096,
                                  crate::dma::Caching::Uncached,
                                  &mut mapper)?;
    crate::println!("    userd at {:#x}, a {} byte method buffer at {:#x}, \
        and one page at {:#x} for the ring, the pushbuffer and the semaphore",
        userd.phys, method_bytes, method_buffer.phys, shared.phys);

    // Zeroed by hand. `dma::alloc` does not promise it, and a ring with
    // anything in it is a ring the host may try to execute.
    unsafe {
        core::ptr::write_bytes(userd.at.as_mut_ptr::<u8>(), 0, userd.len);
        core::ptr::write_bytes(method_buffer.at.as_mut_ptr::<u8>(), 0,
                               method_buffer.len);
        core::ptr::write_bytes(shared.at.as_mut_ptr::<u8>(), 0, shared.len);
        core::ptr::write_bytes(push2.at.as_mut_ptr::<u8>(), 0, push2.len);
        core::ptr::write_bytes(push3.at.as_mut_ptr::<u8>(), 0, push3.len);
        core::ptr::write_bytes(push4.at.as_mut_ptr::<u8>(), 0, push4.len);
    }

    // ---- what the card has to be able to see ------------------------
    //
    // One page, one leaf entry, five levels above it. Small pages
    // rather than big: the page is 4 KiB and a 64 KiB leaf would claim
    // sixty more that nothing owns.
    let mut tables = crate::nvmmu::Builder::new(false);
    let mut table_memory: alloc::vec::Vec<crate::dma::Buffer> =
        alloc::vec::Vec::new();
    let mut place = |_level: usize, bytes: u64| -> Option<u64> {
        let mut own = unsafe {
            crate::memory::page_table(crate::memory::phys_offset())
        };
        let buffer = crate::dma::alloc(bytes as usize, bytes,
                                       crate::dma::Caching::Uncached,
                                       &mut own)?;
        unsafe {
            core::ptr::write_bytes(buffer.at.as_mut_ptr::<u8>(), 0, buffer.len);
        }
        let at = buffer.phys;
        table_memory.push(buffer);
        Some(at)
    };
    // Writable, because the semaphore is the card writing into host
    // memory - a read-only mapping would make the one observation this
    // whole exercise is built around impossible.
    let mut mapped = tables.map(SHARED_PAGE_VA, shared.phys,
                                crate::nvmmu::Aperture::SystemCoherent, true,
                                false, &mut place)
        && tables.map(SHARED_PAGE_VA + 0x1000, push2.phys,
                      crate::nvmmu::Aperture::SystemCoherent, true,
                      false, &mut place);
    // The panes' streams and then their vertices, page after page, where
    // `Rig::page_at` looks for them.
    for (at, buffer) in [(shared_page::PANE_PUSH_AT, &push3), (shared_page::PANE_VERTS_AT, &push4)] {
        for page in 0..buffer.len as u64 / 0x1000 {
            mapped = mapped
                && tables.map(SHARED_PAGE_VA + at + page * 0x1000, buffer.phys + page * 0x1000,
                              crate::nvmmu::Aperture::SystemCoherent, true,
                              false, &mut place);
        }
    }

    // The console's shadow, page by page and read-only: the desktop
    // samples the live console as a texture while the CPU goes on
    // writing text into the same pages at RAM speed. The shadow sits
    // in ordinary heap memory, so each page's physical address is its
    // own question - walked here through the kernel's own tables.
    let mut console: Option<(u64, u32, u32, u32)> = None;
    if mapped {
        if let Some((addr, w, h, pitch)) = crate::screen::console_surface() {
            use x86_64::structures::paging::Translate;
            let bytes = pitch as u64 * h as u64;
            let mut ok = true;
            let mut page = 0u64;
            let mut translation_lies = 0u32;
            while page * 4096 < bytes {
                let virt = x86_64::VirtAddr::new(addr as u64 + page * 4096);
                match mapper.translate_addr(virt) {
                    Some(phys) => {
                        // The translation, cross-examined: the same
                        // physical page through the offset map must
                        // show the same bytes the heap pointer shows.
                        // A translation that lies here is a mapping
                        // that points the card at someone else's
                        // memory - which reads as zeros, not a fault.
                        if page < 8 {
                            let via = crate::memory::phys_offset()
                                + phys.as_u64();
                            let a = unsafe {
                                core::ptr::read_volatile(
                                    virt.as_u64() as *const u64)
                            };
                            let b = unsafe {
                                core::ptr::read_volatile(
                                    via.as_u64() as *const u64)
                            };
                            if a != b {
                                translation_lies += 1;
                            }
                        }
                        ok &= tables.map(
                            CONSOLE_VA + page * 4096, phys.as_u64(),
                            crate::nvmmu::Aperture::SystemCoherent,
                            false, false, &mut place);
                    }
                    None => {
                        ok = false;
                    }
                }
                if !ok {
                    break;
                }
                page += 1;
            }
            if translation_lies != 0 {
                crate::println!("    {} of the first 8 shadow pages read \
                    differently through the offset map than through the \
                    heap pointer - the translation is wrong and the \
                    card will sample someone else's memory.",
                    translation_lies);
            }
            if ok {
                console = Some((CONSOLE_VA, w, h, pitch));
                crate::println!("    the console's shadow - {} pages of \
                    host memory - is mapped at {:#x}, read-only: the \
                    live console, as a texture", page, CONSOLE_VA);
            } else {
                crate::println!("    the console's shadow would not map; \
                    the desktop will run without its window.");
            }
        }
    }
    if !mapped || tables.refused != 0 {
        crate::println!("    the page tables would not build - {} entry(s) \
            refused for want of memory above them.", tables.refused);
        return None;
    }
    let page_directory = tables.root()?;
    crate::println!("    {} page table(s) built, directory at {:#x}, mapping \
        {:#x} to {:#x}", tables.tables.len(), page_directory, SHARED_PAGE_VA,
        shared.phys);

    // The check that is worth more than the build succeeding: walk the
    // tables back the way the card would. `resolve` is written from the
    // entry formats rather than from the builder, so a mistake in the
    // builder does not appear in both.
    match tables.resolve(SHARED_PAGE_VA) {
        Some(found) if found == shared.phys => {
            crate::println!("      and walking them back the way the card \
                would gives {:#x}, which is where the page actually is. The \
                resolver is written from the entry formats and not from the \
                builder, so this is two readings and not one.", found);
        }
        Some(found) => {
            crate::println!("      but walking them back gives {:#x} where \
                the page is at {:#x}, so the tables are wrong and the card \
                would fault.", found, shared.phys);
            return None;
        }
        None => {
            crate::println!("      but walking them back finds nothing, so \
                there is a level missing.");
            return None;
        }
    }

    // ---- the graphics context's nine buffers --------------------------
    //
    // The client owes the graphics engine its entire context before
    // the first 3D object can exist: the firmware allocates none of
    // it. Nine buffers, sized by the firmware's own table, carved from
    // the card's memory below the instance block, the ones the
    // contract says start zeroed zeroed through the window, and all
    // but one mapped into this address space with privileged entries -
    // the engine reaches them as the firmware's agent, not as user
    // work. The one unmapped buffer is the priv-access map, which the
    // golden pass hands over by physical address alone.
    let mut gr_entries: Option<[(u16, u64, u64, u64, bool); 9]> = None;
    let mut rt: Option<(u64, u64, u32, u32, u32)> = None;
    let mut scanout: Option<(u64, u32, u32, u32)> = None;
    let mut shader_slot: Option<(u64, u64)> = None;
    let mut compute_slot: Option<(u64, u64)> = None;
    let mut back = None;
    let mut staging = None;
    let mut wallpaper: Option<(u64, u64, u32)> = None;
    let mut wallpaper_pages: Option<crate::screen::Pages> = None;
    let mut sessions: [Option<(u64, u64)>; crate::terminal::EXTRA] =
        [None; crate::terminal::EXTRA];
    let mut win_surfaces: [Option<(u64, u64)>; crate::window::SURFACES] =
        [None; crate::window::SURFACES];
    let mut labels: Option<(u64, u64)> = None;
    let mut texture_slot: Option<(u64, u64)> = None;
    let mut quad_shaders: Option<(u64, u64)> = None;
    let mut col_shaders: Option<(u64, u64)> = None;
    if let Some(sizes) = context {
        use crate::gsp::control::gr;
        crate::println!("    the graphics context's buffers:");
        let mut carve = FbCarve::under(instance_at, base, screen as u64);
        let mut entries = [(0u16, 0u64, 0u64, 0u64, false); 9];
        let mut va = CONTEXT_VA;
        for (n, (id, size, align, zero, mapped)) in
            sizes.buffers.iter().enumerate()
        {
            let name = match *id {
                gr::ID_MAIN => "the main context",
                gr::ID_PATCH => "the patch buffer",
                gr::ID_BUNDLE_CB => "the bundle buffer",
                gr::ID_PAGEPOOL => "the page pool",
                gr::ID_ATTRIBUTE_CB => "the attribute buffer",
                gr::ID_RTV_CB => "the render-target-view buffer",
                gr::ID_FECS_EVENT => "the FECS event buffer",
                gr::ID_PRIV_ACCESS => "the priv access map",
                _ => "the unrestricted priv access map",
            };
            let at = carve.take(*size, *align, name)?;
            if *zero {
                let began = crate::time::cycles();
                if !crate::gsp::regs::pramin::fill(card, at, *size, 0) {
                    crate::println!("      {} would not zero through the \
                        window.", name);
                    return None;
                }
                crate::println!("      zeroed in {} ms",
                    crate::time::ms_since(began));
            }
            let mut seen = 0u64;
            if *mapped {
                // The attribute buffer's address must be aligned to
                // the next power of two of its size; everything else
                // to its own alignment. In the *virtual* space, where
                // alignment costs nothing but address range.
                let va_align = if *id == gr::ID_ATTRIBUTE_CB {
                    size.next_power_of_two()
                } else {
                    (*align).max(0x1000)
                };
                va = (va + va_align - 1) & !(va_align - 1);
                seen = va;
                let pages = (*size + 0xfff) / 0x1000;
                // The unrestricted priv map is mapped read-only; the
                // rest the engine writes.
                let writable = *id != gr::ID_UNRESTRICTED;
                for page in 0..pages {
                    if !tables.map(va + page * 0x1000, at + page * 0x1000,
                                   crate::nvmmu::Aperture::Video, writable,
                                   true, &mut place) {
                        crate::println!("      {} would not map at {:#x}.",
                            name, va + page * 0x1000);
                        return None;
                    }
                }
                va += pages * 0x1000;
            }
            // Only the buffers the contract says start zeroed are
            // *initialised* - physical address, size and aperture
            // travel. The four global circular buffers go over as a
            // virtual address alone, even in the golden pass: the
            // reference GSP client never sets bInitialize on them, and
            // the firmware refused the whole promote as
            // INVALID_ARGUMENT when this driver did.
            entries[n] = (*id, at, seen, *size, *zero);
        }
        crate::println!("      all nine placed; the card's memory now holds \
            a graphics context nobody has built yet.");
        gr_entries = Some(entries);
        *BOOT_CONTEXT.lock() = Some(entries);

        // ---- an offscreen render target, and the scanout ------------
        //
        // The target the clear is verified against: 256 by 256, pitch
        // 1024 - base and pitch both past the 128-byte floor the
        // linear-layout path requires. Pre-filled with a sentinel so
        // the readback can tell "cleared" from "never touched": a
        // clear that silently no-ops leaves the sentinel, a clip or
        // pitch mistake leaves some of it, and only the real thing
        // leaves none.
        const RT_PITCH: u32 = 1024;
        const RT_SIDE: u32 = 256;
        let rt_bytes = (RT_PITCH as u64) * (RT_SIDE as u64);
        let rt_at = carve.take(rt_bytes, 0x1000, "the render target")?;
        if !crate::gsp::regs::pramin::fill(card, rt_at, rt_bytes,
                                           RT_SENTINEL) {
            crate::println!("      the render target would not take the \
                sentinel through the window.");
            return None;
        }
        for page in 0..(rt_bytes / 0x1000) {
            if !tables.map(RT_VA + page * 0x1000, rt_at + page * 0x1000,
                           crate::nvmmu::Aperture::Video, true, false,
                           &mut place) {
                crate::println!("      the render target would not map at \
                    {:#x}.", RT_VA + page * 0x1000);
                return None;
            }
        }
        rt = Some((rt_at, RT_VA, RT_PITCH, RT_SIDE, RT_SIDE));
        crate::println!("    a {}x{} render target at {:#x}, seen at {:#x}, \
            filled with the sentinel {:#010x}", RT_SIDE, RT_SIDE, rt_at,
            RT_VA, RT_SENTINEL);

        // The scanout: the pixels the panel is showing, from the
        // bottom of the card's memory, mapped so a verified clear can
        // then be pointed at the screen itself. Mapping is harmless -
        // whether anything is ever drawn through it is decided later,
        // and only after the offscreen target verifies.
        let (w, h, _, _) = crate::screen::geometry();
        if w != 0 && h != 0 && screen as u64 % h as u64 == 0 {
            let pitch = (screen as u64 / h as u64) as u32;
            let pages = (screen as u64 + 0xfff) / 0x1000;
            let mut held = true;
            for page in 0..pages {
                if !tables.map(SCANOUT_VA + page * 0x1000, page * 0x1000,
                               crate::nvmmu::Aperture::Video, true, false,
                               &mut place) {
                    held = false;
                    break;
                }
            }
            if held {
                scanout = Some((SCANOUT_VA, pitch, w as u32, h as u32));
                crate::println!("    the scanout - {}x{}, pitch {} - mapped \
                    at {:#x}: {} pages of the picture itself", w, h, pitch,
                    SCANOUT_VA, pages);
            } else {
                crate::println!("    the scanout would not map; the screen \
                    stays out of reach this boot.");
            }
            // Twice as much of the pool's bottom, for when the display is
            // ours: taken out of the pool as soon as there is one.
            let each = (pages * 0x1000).next_multiple_of(0x1_0000);
            FRONT.store(0, Ordering::Release);
            for (n, (screen, va)) in SCREENS.iter().zip(SCREEN_VAS).enumerate() {
                let at = carve.floor + n as u64 * each;
                held = held && at % 0x1_0000 == 0 && carve.next > at + each
                    && (0..pages).all(|page| tables.map(va + page * 0x1000, at + page * 0x1000,
                                                        crate::nvmmu::Aperture::Video, true, false, &mut place));
                screen.store(if held { at } else { 0 }, Ordering::Release);
                if held {
                    crate::println!("    a screen of our own at {:#x}, mapped at {:#x}", at, va);
                }
            }
        }

        // ---- the shaders' ground ------------------------------------
        //
        // Carved and mapped whether or not the compiled bytes are in
        // the build yet, so the layout is identical either way and the
        // one difference between a clear boot and a draw boot is the
        // draw. Read-only: the engine fetches instructions from it and
        // writes nothing.
        const SHADER_BYTES: u64 = 64 * 1024;
        if let Some(slot_at) = carve.take(SHADER_BYTES, 0x1000,
                                          "the shaders") {
            let mut held = true;
            for page in 0..(SHADER_BYTES / 0x1000) {
                if !tables.map(SHADER_VA + page * 0x1000,
                               slot_at + page * 0x1000,
                               crate::nvmmu::Aperture::Video, false, false,
                               &mut place) {
                    held = false;
                    break;
                }
            }
            if held && crate::shaders::READY {
                // Each blob is its 128-byte header then the code,
                // 128-aligned as the hardware requires. Written through
                // the window and read back word for word. The quad
                // pair rides at fixed offsets past the triangle's.
                let vs_at = slot_at;
                let fs_at = slot_at
                    + ((crate::shaders::VERTEX.len() as u64 + 255) & !255);
                let qv_at = slot_at + 0x1000;
                let qf_at = slot_at + 0x1000
                    + ((crate::shaders::QUAD_VERTEX.len() as u64 + 255)
                       & !255);
                let cv_at = slot_at + 0x2000;
                let cf_at = slot_at + 0x2000
                    + ((crate::shaders::COL_VERTEX.len() as u64 + 255)
                       & !255);
                if cf_at + crate::shaders::COL_FRAGMENT.len() as u64
                    <= slot_at + SHADER_BYTES
                    && crate::gsp::regs::pramin::write(
                        card, vs_at, crate::shaders::VERTEX)
                    && crate::gsp::regs::pramin::write(
                        card, fs_at, crate::shaders::FRAGMENT)
                    && crate::gsp::regs::pramin::write(
                        card, qv_at, crate::shaders::QUAD_VERTEX)
                    && crate::gsp::regs::pramin::write(
                        card, qf_at, crate::shaders::QUAD_FRAGMENT)
                    && crate::gsp::regs::pramin::write(
                        card, cv_at, crate::shaders::COL_VERTEX)
                    && crate::gsp::regs::pramin::write(
                        card, cf_at, crate::shaders::COL_FRAGMENT)
                {
                    shader_slot = Some((SHADER_VA,
                                        SHADER_VA + (fs_at - slot_at)));
                    quad_shaders = Some((SHADER_VA + (qv_at - slot_at),
                                         SHADER_VA + (qf_at - slot_at)));
                    col_shaders = Some((SHADER_VA + (cv_at - slot_at),
                                        SHADER_VA + (cf_at - slot_at)));
                    crate::println!("    the shaders are aboard: triangle \
                        pair at {:#x}, quad pair at {:#x}, colour pair \
                        at {:#x}, written through the window and read \
                        back equal", SHADER_VA,
                        SHADER_VA + (qv_at - slot_at),
                        SHADER_VA + (cv_at - slot_at));
                } else {
                    crate::println!("    the shaders would not upload; the \
                        draw stays off this boot.");
                }
            } else if held {
                crate::println!("    the shader slot is mapped at {:#x} and \
                    empty - the draw waits for the capture from the Linux \
                    side (tools/tridump).", SHADER_VA);
            }
        }

        // ---- the compute page -----------------------------------------
        //
        // One page of the card's memory: the five-instruction kernel
        // at the bottom, the QMD at +0x100. Writable mapping - the
        // scheduler owns the descriptor once handed over, and whether
        // it writes back is its business, not an assumption.
        if let Some(at) = carve.take(0x1000, 0x1000, "the compute page") {
            let mut held = true;
            if !tables.map(COMPUTE_VA, at, crate::nvmmu::Aperture::Video,
                           true, false, &mut place) {
                held = false;
            }
            if held {
                compute_slot = Some((at, COMPUTE_VA));
                crate::println!("    a compute page at {:#x}, seen at \
                    {:#x}: code at the bottom, the QMD at +0x100", at,
                    COMPUTE_VA);
            }
        }

        // ---- the back buffer ------------------------------------------
        //
        // The same size as what the panel scans, in memory the panel
        // never reads. Drawing straight into the scanout raced the
        // beam - the vibrating bars were the clear and the triangle
        // caught mid-sweep - so frames are composed here and moved to
        // the glass by the copy engine in one pass.
        if w != 0 && h != 0 {
            let bytes = screen as u64;
            if two_screens() {
                back = Some(BACK_VA);
            } else if let Some(at) = carve.take(bytes, 0x1000, "the back buffer") {
                let pages = (bytes + 0xfff) / 0x1000;
                let mut held = true;
                for page in 0..pages {
                    if !tables.map(BACK_VA + page * 0x1000,
                                   at + page * 0x1000,
                                   crate::nvmmu::Aperture::Video, true,
                                   false, &mut place) {
                        held = false;
                        break;
                    }
                }
                if held {
                    back = Some(BACK_VA);
                    crate::println!("    a back buffer at {:#x}, seen at \
                        {:#x}: {} pages the panel never scans", at,
                        BACK_VA, pages);
                }
            }
            // And a second screen's worth for the console: the copy
            // engine stages the shadow here each frame, and the
            // sampler reads video memory instead of reaching across
            // the bus per texel.
            if let Some(at) = carve.take(bytes, 0x1000,
                                         "the console staging surface") {
                let pages = (bytes + 0xfff) / 0x1000;
                let mut held = true;
                for page in 0..pages {
                    if !tables.map(STAGING_VA + page * 0x1000,
                                   at + page * 0x1000,
                                   crate::nvmmu::Aperture::Video, true,
                                   false, &mut place) {
                        held = false;
                        break;
                    }
                }
                if held {
                    staging = Some(STAGING_VA);
                    crate::println!("    a console staging surface at \
                        {:#x}, seen at {:#x}", at, STAGING_VA);
                }
            }
        }

        // ---- the texture page -----------------------------------------
        //
        // 256 KiB of image and the pages of descriptors behind it. The
        // bring-up's draws have the TIC pool at +0x40000, the TSC pool
        // at +0x40100 and the handle buffer at +0x40200; where the
        // desktop keeps its own is `deskplan::texture`. Mapped
        // read-only - the sampler reads, the window writes.
        if let Some(at) = carve.take(crate::deskplan::texture::BYTES, 0x1000, "the texture page") {
            let mut held = true;
            for page in 0..(crate::deskplan::texture::BYTES / 0x1000) {
                if !tables.map(TEXTURE_VA + page * 0x1000,
                               at + page * 0x1000,
                               crate::nvmmu::Aperture::Video, false, false,
                               &mut place) {
                    held = false;
                    break;
                }
            }
            if held {
                texture_slot = Some((at, TEXTURE_VA));
                crate::println!("    a texture page at {:#x}, seen at \
                    {:#x}: image, pools, and the handle word", at,
                    TEXTURE_VA);
            }
        }

        // ---- the wallpaper ------------------------------------------
        //
        // Read off the boot volume, if anyone put one there. The file
        // is raw BGRA at panel size under a sixteen-byte header,
        // written by tools/wallpaper.py on the other machine - this
        // kernel decodes nothing. Its pages are mapped read-only the
        // way the console's shadow is, a screen's worth of video
        // memory is carved beside the staging surface, and the rig
        // copies it across once when it builds. Absent, malformed or
        // the wrong size, the gradient stands and nothing else cares.
        if let Some((_, _, sw, sh)) = scanout {
            if let Some(raw) = crate::vfs::read("WALLPAPR.RAW") {
                let ok_head = raw.len() >= 16 && raw[..4] == *b"MNWP";
                let (fw, fh) = if ok_head {
                    (u32::from_le_bytes(raw[4..8].try_into().unwrap()),
                     u32::from_le_bytes(raw[8..12].try_into().unwrap()))
                } else {
                    (0, 0)
                };
                let body = fw as usize * fh as usize * 4;
                if ok_head && fw == sw && fh == sh
                    && raw.len() >= 16 + body
                {
                    use x86_64::structures::paging::Translate;
                    // At most a screen, checked above.
                    let mut held =
                        crate::screen::Pages::zeroed(body);
                    held[..body]
                        .copy_from_slice(&raw[16..16 + body]);
                    let corner = u32::from_le_bytes(
                        held[(16 * fw as usize + 16) * 4..][..4]
                            .try_into().unwrap());
                    let mut ok = true;
                    let mut page = 0u64;
                    while (page * 4096) < body as u64 {
                        let virt = x86_64::VirtAddr::new(
                            held.addr() as u64 + page * 4096);
                        match mapper.translate_addr(virt) {
                            Some(phys) => ok &= tables.map(
                                WALLPAPER_VA + page * 4096,
                                phys.as_u64(),
                                crate::nvmmu::Aperture::SystemCoherent,
                                false, false, &mut place),
                            None => ok = false,
                        }
                        if !ok {
                            break;
                        }
                        page += 1;
                    }
                    let vram = if ok {
                        carve.take(body as u64, 0x1000, "the wallpaper")
                    } else {
                        None
                    };
                    if let Some(at) = vram {
                        let mut held_map = true;
                        for p in 0..((body as u64 + 0xfff) / 0x1000) {
                            if !tables.map(
                                WALLPAPER_VRAM_VA + p * 0x1000,
                                at + p * 0x1000,
                                crate::nvmmu::Aperture::Video,
                                true, false, &mut place)
                            {
                                held_map = false;
                                break;
                            }
                        }
                        if held_map {
                            wallpaper = Some((WALLPAPER_VA,
                                              WALLPAPER_VRAM_VA,
                                              corner));
                            wallpaper_pages = Some(held);
                            crate::println!("    a wallpaper - {}x{}, \
                                {} pages off the boot volume - mapped \
                                at {:#x}, with video memory for it at \
                                {:#x}", fw, fh, page, WALLPAPER_VA,
                                WALLPAPER_VRAM_VA);
                        }
                    }
                    if wallpaper.is_none() {
                        crate::println!("    the wallpaper would not \
                            map; the gradient stands.");
                    }
                } else {
                    crate::println!("    WALLPAPR.RAW is on the volume \
                        but it is not {}x{} raw BGRA under a MNWP \
                        header; the gradient stands.", sw, sh);
                }
            }
        }

        // ---- the extra sessions' canvases ---------------------------
        //
        // Carved now because mappings are made now: each session is a
        // screen-sized surface the GPU reads like the console's
        // shadow, plus a staging surface in video memory. The pages
        // are leaked into 'static and handed to the terminal module,
        // which draws a whole Screen over them - same glyphs, same
        // pixel format, its own prompt. Frames, not heap: what is the
        // size of a screen does not come out of a fixed heap.
        if let Some((_, pitch, _, sh)) = scanout {
            use x86_64::structures::paging::Translate;
            for i in 0..crate::terminal::EXTRA {
                let bytes = pitch as usize * sh as usize;
                let Some(mut held) = crate::screen::Pages::if_there_is_room(bytes) else {
                    crate::println!("    session {} has no memory for a \
                        canvas; its pane will refuse.", i + 1);
                    continue;
                };
                let addr = held.addr();
                let mut ok = true;
                let mut page = 0u64;
                while (page * 4096) < bytes as u64 {
                    let virt = x86_64::VirtAddr::new(
                        addr as u64 + page * 4096);
                    match mapper.translate_addr(virt) {
                        Some(phys) => ok &= tables.map(
                            session_va(i) + page * 4096, phys.as_u64(),
                            crate::nvmmu::Aperture::SystemCoherent,
                            false, false, &mut place),
                        None => ok = false,
                    }
                    if !ok {
                        break;
                    }
                    page += 1;
                }
                let vram = if ok {
                    carve.take(bytes as u64, 0x1000, "a session staging \
                        surface")
                } else {
                    None
                };
                let Some(at) = vram else {
                    crate::println!("    session {} has no surface; \
                        its pane will refuse.", i + 1);
                    continue;
                };
                let mut held_map = true;
                for p in 0..((bytes as u64 + 0xfff) / 0x1000) {
                    if !tables.map(session_staging_va(i) + p * 0x1000,
                                   at + p * 0x1000,
                                   crate::nvmmu::Aperture::Video,
                                   true, false, &mut place) {
                        held_map = false;
                        break;
                    }
                }
                if !held_map {
                    continue;
                }
                sessions[i] = Some((session_va(i), session_staging_va(i)));
                // The buffer becomes the session's framebuffer, for
                // as long as the machine runs.
                let fb: &'static mut [u8] = unsafe {
                    core::slice::from_raw_parts_mut(addr as *mut u8,
                                                    bytes)
                };
                core::mem::forget(held);
                crate::terminal::adopt(i, fb);
                crate::println!("    session {}: a canvas at {:#x}, \
                    staging at {:#x}", i + 1, session_va(i),
                    session_staging_va(i));
            }
        }

        // ---- win32 window surfaces ----------------------------------
        //
        // The same shape again, for programs: a window's pixels are
        // copied here by window::paint instead of into the console's
        // shadow, and the pane machinery does the rest. Carved now
        // for the same reason the sessions' were: mappings are made
        // now. One for every window a program may have on the screen
        // at once (`window::SURFACES`), each a screen of the card's
        // memory and a screen of the machine's for every image.
        if let Some((_, pitch, _, sh)) = scanout {
            use x86_64::structures::paging::Translate;
            let bytes = pitch as usize * sh as usize;
            // Each has a gigabyte of the card's address space to itself.
            let fits = bytes as u64 <= crate::deskplan::va::SURFACE_MOST;
            if !fits {
                crate::println!("    a screen of {} MiB is more than a window surface's \
                    place in the card's address space holds; no program's window will \
                    be on the desktop.", bytes >> 20);
            }
            for i in 0..if fits { crate::window::SURFACES } else { 0 } {
                let Some(held) = crate::screen::Pages::if_there_is_room(bytes) else {
                    crate::println!("    window surface {} has no memory; that is \
                        one window fewer on the desktop at once.", i);
                    continue;
                };
                let addr = held.addr();
                let mut ok = true;
                let mut page = 0u64;
                while (page * 4096) < bytes as u64 {
                    let virt = x86_64::VirtAddr::new(
                        addr as u64 + page * 4096);
                    match mapper.translate_addr(virt) {
                        Some(phys) => ok &= tables.map(
                            win_va(i) + page * 4096, phys.as_u64(),
                            crate::nvmmu::Aperture::SystemCoherent,
                            false, false, &mut place),
                        None => ok = false,
                    }
                    if !ok {
                        break;
                    }
                    page += 1;
                }
                let vram = if ok {
                    carve.take(bytes as u64, 0x1000,
                               "a window staging surface")
                } else {
                    None
                };
                let Some(at) = vram else {
                    crate::println!("    window surface {} missing; that is \
                        one window fewer on the desktop at once.", i);
                    continue;
                };
                let mut held_map = true;
                for pg in 0..((bytes as u64 + 0xfff) / 0x1000) {
                    if !tables.map(win_staging_va(i) + pg * 0x1000,
                                   at + pg * 0x1000,
                                   crate::nvmmu::Aperture::Video,
                                   true, false, &mut place) {
                        held_map = false;
                        break;
                    }
                }
                if !held_map {
                    continue;
                }
                win_surfaces[i] = Some((win_va(i), win_staging_va(i)));
                let fb: &'static mut [u8] = unsafe {
                    core::slice::from_raw_parts_mut(addr as *mut u8,
                                                    bytes)
                };
                core::mem::forget(held);
                crate::window::adopt_surface(i, fb, pitch as usize / 4);
                // The swapchain's other images, mapped beside the first
                // so the compositor can copy whichever is the front
                // without this channel's tables ever changing again.
                for j in 1..crate::window::IMAGES {
                    // The images are counted up to the first missing
                    // one, so none is carved past it: a window with
                    // fewer still presents, only with less overlap.
                    let Some(more) = crate::screen::Pages::if_there_is_room(bytes) else {
                        crate::println!("    window surface {} has no memory for \
                            image {}; its programs present from {}.", i, j, j);
                        break;
                    };
                    let at = more.addr();
                    let mut mapped = true;
                    for page in 0..(bytes as u64).div_ceil(4096) {
                        let virt = x86_64::VirtAddr::new(at as u64 + page * 4096);
                        match mapper.translate_addr(virt) {
                            Some(phys) => mapped &= tables.map(
                                win_va(i) + j as u64 * crate::window::IMAGE_STRIDE
                                    + page * 4096, phys.as_u64(),
                                crate::nvmmu::Aperture::SystemCoherent,
                                false, false, &mut place),
                            None => mapped = false,
                        }
                        if !mapped {
                            break;
                        }
                    }
                    // Kept whatever happened: a table entry may already
                    // point at it.
                    core::mem::forget(more);
                    if mapped {
                        let image: &'static mut [u8] = unsafe {
                            core::slice::from_raw_parts_mut(at as *mut u8, bytes)
                        };
                        crate::window::adopt_image(i, j, image);
                    } else {
                        crate::println!("    window surface {} has no image {}; its \
                            programs present from {}.", i, j, j);
                        break;
                    }
                }
                crate::println!("    window surface {}: pages at \
                    {:#x}, staging at {:#x}", i, win_va(i),
                    win_staging_va(i));
            }
            // Said in one line too: the first question about a window
            // that is not on the screen is how many there was room for.
            crate::println!("    {} of {} window surfaces carved, each {} KiB of the \
                card's memory and up to {} images of {} KiB of the machine's; {} panes at most",
                win_surfaces.iter().flatten().count(), crate::window::SURFACES, bytes >> 10,
                crate::window::IMAGES, bytes >> 10, PANES_MOST);
        }

        // ---- the pane title labels ----------------------------------
        if let Some(at) = carve.take(crate::deskplan::va::LABELS_BYTES, 0x1000,
                                     "the pane labels") {
            let mut held = true;
            for pg in 0..((crate::deskplan::va::LABELS_BYTES + 0xfff) / 0x1000) {
                if !tables.map(LABEL_VA + pg * 0x1000,
                               at + pg * 0x1000,
                               crate::nvmmu::Aperture::Video,
                               false, false, &mut place) {
                    held = false;
                    break;
                }
            }
            if held {
                labels = Some((at, LABEL_VA));
            }
        }

        // What the boot did not carve becomes a heap that gives back,
        // for everything made after boot.
        let mut heap = crate::gpuvm::Space::new(carve.floor, carve.next);
        let kept = SCREENS.iter().map(|s| s.load(Ordering::Acquire)).filter(|at| *at != 0)
            .all(|at| heap.reserve_at(at, (screen as u64 + 0xfff) & !0xfff, "the screen").is_some());
        crate::println!("    {} MiB of the card's memory left for after \
            boot, {:#x}..{:#x}", (carve.next - carve.floor) >> 20,
            carve.floor, carve.next);
        if kept {
            *VRAM.lock() = Some(heap);
        } else {
            crate::println!("    THE SCREENS COULD NOT BE KEPT OUT OF IT; nobody is given any");
        }
    }

    // And now the step four boots went without, which cost each of
    // them: the entries exist only in this kernel's heap until they
    // are written into the pages the card will walk. The builder
    // verified, the resolver verified, and the hardware faulted PDE at
    // the first fetch - because both verifications read the heap and
    // the card read the memory, and the memory was zero.
    let find = |phys: u64| -> Option<*mut u64> {
        table_memory.iter()
            .find(|b| b.phys == phys)
            .map(|b| b.at.as_mut_ptr::<u64>())
    };
    let written = match tables.write_out(find) {
        Ok(n) => n,
        Err(orphan) => {
            crate::println!("    a table claims to live at {:#x} and no \
                buffer was allocated there - nothing was written, and the \
                layout is refused.", orphan);
            return None;
        }
    };
    core::sync::atomic::fence(Ordering::SeqCst);
    // Read every qword back from the real pages. Not sentinels: a full
    // compare also catches a wrong-buffer match, and ~1800 uncached
    // reads cost microseconds. This is the third reading of these
    // tables - and the only one the hardware shares.
    for table in &tables.tables {
        let Some(buffer) = table_memory.iter().find(|b| b.phys == table.at)
        else {
            return None;
        };
        let page = buffer.at.as_ptr::<u64>();
        for (i, entry) in table.entries.iter().enumerate() {
            let got = unsafe { core::ptr::read_volatile(page.add(i)) };
            if got != *entry {
                crate::println!("    the readback disagrees at {:#x} qword \
                    {}: wrote {:#018x}, read {:#018x}. The layout is \
                    refused.", table.at, i, entry, got);
                return None;
            }
        }
    }
    crate::println!("    {} qword(s) written into the real tables and read \
        back equal - the reading the hardware shares.", written);

    // Deliberately leaked. The card will be reading these for as long
    // as the channel exists, and dropping the buffers would unmap
    // memory the GPU still has pointers into.
    for buffer in table_memory {
        core::mem::forget(buffer);
    }

    Some(ChannelMemory {
        instance_at,
        userd,
        method_buffer,
        shared,
        shared_va: SHARED_PAGE_VA,
        page_directory,
        rt,
        scanout,
        push2,
        push3,
        push4,
        shaders: shader_slot,
        compute: compute_slot,
        back,
        staging,
        texture: texture_slot,
        quad_shaders,
        col_shaders,
        console,
        wallpaper,
        wallpaper_pages,
        sessions,
        win_surfaces,
        labels,
        context: gr_entries,
    })
}

/// How the one shared page is divided.
///
/// Three things live in it and all three are read or written by the
/// GPU, so they share a page to share a single page-table entry. The
/// offsets are generous rather than tight: there is no pressure on
/// 4096 bytes, and a semaphore that shares a cache line with a ring the
/// host is writing is a debugging session nobody needs.
mod shared_page {
    /// The GPFIFO ring. Entries are two words each.
    pub const RING_AT: u64 = 0;
    /// Thirty-two entries, 256 bytes. The count must be a power of two
    /// because the hardware wraps `GPPut` by masking rather than by
    /// comparing.
    pub const RING_ENTRIES: u32 = 32;
    /// The pushbuffer - the actual methods.
    pub const PUSH_AT: u64 = 1024;
    /// The semaphore the card will write, and the one observation this
    /// whole exercise is built around.
    pub const SEMAPHORE_AT: u64 = 2048;
    /// Where the *engine's* release lands - separate from the host's,
    /// so the two successes cannot be mistaken for each other.
    pub const ENGINE_SEMAPHORE_AT: u64 = 2064;
    /// And the graphics engine's, separate from both.
    pub const GR_SEMAPHORE_AT: u64 = 2080;
    /// The clear's own pushbuffer segment and semaphore - the release
    /// keeps its 21 words at `PUSH_AT`, the clear gets its own ground.
    pub const CLEAR_PUSH_AT: u64 = 1280;
    pub const CLEAR_SEMAPHORE_AT: u64 = 2096;
    /// The scanout clear's, separate again.
    pub const SCANOUT_PUSH_AT: u64 = 1536;
    pub const SCANOUT_SEMAPHORE_AT: u64 = 2112;
    /// The two draws' semaphores. Their streams live past the first
    /// page - offsets of 4096 and up land in the second pushbuffer
    /// page, mapped right behind this one.
    pub const DRAW_SEMAPHORE_AT: u64 = 2128;
    pub const SCANOUT_DRAW_SEMAPHORE_AT: u64 = 2144;
    pub const DRAW_PUSH_AT: u64 = 4096;
    pub const SCANOUT_DRAW_PUSH_AT: u64 = 4096 + 2048;
    /// The triangle's three vertices, written by the host where the
    /// card already sees the page.
    pub const VERTEX_AT: u64 = 3072;
    /// A zeroed corner, for the vertex-stream substitute address.
    pub const ZERO_AT: u64 = 3328;
    /// The compute dispatch: its stream, the semaphore its QMD
    /// releases, and the word its kernel stores.
    pub const COMPUTE_PUSH_AT: u64 = 1792;
    pub const COMPUTE_SEMAPHORE_AT: u64 = 2160;
    pub const COMPUTE_STORE_AT: u64 = 2176;
    /// The dance's per-frame completion - released by the copy
    /// engine once the finished frame has moved to the glass.
    pub const DANCE_SEMAPHORE_AT: u64 = 2192;
    /// The textured quad's.
    pub const QUAD_SEMAPHORE_AT: u64 = 2208;
    /// The blended quad's.
    pub const BLEND_SEMAPHORE_AT: u64 = 2224;
    /// The desktop frame's.
    pub const DESKTOP_SEMAPHORE_AT: u64 = 2240;
    /// The second quad's six vertices, past the first's slot.
    pub const VERTEX2_AT: u64 = 3200;
    /// The living desktop's standing geometry: the console window's
    /// six (x,y,u,v) vertices, then the wallpaper's and the border's
    /// six (x,y,r,g,b) each. Written once per run; only the cursor's
    /// (in VERTEX2) moves per frame.
    pub const VERTEX3_AT: u64 = 2304;
    pub const VERTEX4_AT: u64 = 2432;
    pub const VERTEX5_AT: u64 = 2560;
    /// Sixty-four bytes the copy engine writes during the console
    /// mapping probe - in this page because this page is proven
    /// writable, which the first probe's destination was not.
    pub const PROBE_AT: u64 = 2688;
    /// The wallpaper image's six (x,y,u,v) vertices - the full
    /// screen, so the sampler reads the picture texel for pixel.
    pub const VERTEX6_AT: u64 = 2816;
    /// When the card did each part of a desktop frame: `TIMES` releases
    /// of sixteen bytes, the clock in each one's second half.
    pub const TIMES_AT: u64 = 2912;
    pub const TIMES: usize = 5;
    /// The panes' push streams from the third page on, and their
    /// vertices in pages of their own behind those: a slot for every
    /// pane the desktop holds, and the heartbeat's quad after the last.
    /// Their sizes follow from how many panes there are, so they are
    /// `deskplan`'s, where the build machine can check them.
    pub use crate::deskplan::span::{
        BACKGROUND_PUSH_BYTES, HEARTBEAT_AT, PANE_CHROME, PANE_CLOSE, PANE_CONTENT, PANE_CORNERS,
        PANE_LABEL, PANE_PUSH_AT, PANE_PUSH_BYTES, PANE_VERTS_AT, PANE_VERTS_BYTES,
    };
    pub use crate::deskplan::span::pane_verts;

    // The background pass has the first half of the second page, and
    // the draw that used to follow it there the other half.
    const _: () = assert!(DRAW_PUSH_AT + BACKGROUND_PUSH_BYTES <= SCANOUT_DRAW_PUSH_AT
        && SCANOUT_DRAW_PUSH_AT + 2048 <= PANE_PUSH_AT);
}

/// Ask the GPU to write one word into host memory, and watch for it.
///
/// The first work this driver has ever submitted. Five methods -
/// semaphore address low and high, payload low and high, and an
/// execute whose operation is RELEASE - written into the pushbuffer,
/// one ring entry naming them, `GPPut` moved from 0 to 1, and the
/// doorbell rung with the token the firmware itself handed back.
///
/// A host semaphore release is the smallest possible round trip
/// through everything built this week: the PBDMA has to fetch the ring
/// entry from host memory (through our page tables), fetch the methods
/// (same), decode them, translate the semaphore's address (same
/// tables, third address), and write the payload back into host
/// memory. No engine is involved - the PBDMA executes semaphore
/// methods itself - so there is nothing on the far end to be
/// misconfigured. If a word arrives, the whole road is real. If it
/// does not, the pointers narrow it without settling it: a `GPGet` at
/// one with no payload means the methods were fetched and the write
/// never landed, but a `GPGet` still at zero says nothing by itself -
/// a first fetch that faults also leaves it at zero, since the
/// hardware's writeback timing is unpublished. The fault record and
/// the events decide, not the pointer.
/// Read what the MMU has to say about the last fault, if anything.
///
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_*` - the same register block the
/// interrupt tree lives in, at +0x3080. A snapshot of the most recent
/// fault: the virtual address that failed, the instance block of the
/// channel it failed in, and an INFO word whose five-bit type says
/// *which level of the walk* refused. That last field is the entire
/// reason this exists: "PDE" versus "PTE" versus "unsupported aperture"
/// localises a page-table bug to one function without burning another
/// boot on a guess.
pub(crate) fn what_the_mmu_faulted_on(card: &crate::nvidia::Card) {
    let info = card.read(fault::INFO);
    if !crate::nvidia::answered(info) {
        crate::println!("      the fault registers did not answer.");
        return;
    }
    if info & (1 << 31) == 0 {
        crate::println!("      the MMU's fault snapshot says no fault is \
            recorded (INFO {:#010x}) - whatever was queued, the snapshot \
            has moved on or the firmware consumed it.", info);
        return;
    }
    let lo = card.read(fault::ADDR_LO);
    let hi = card.read(fault::ADDR_HI);
    let ilo = card.read(fault::INST_LO);
    let ihi = card.read(fault::INST_HI);
    say_what_the_mmu_said(info, lo, hi, ilo, ihi);
}

/// The fault snapshot registers, `NV_VIRTUAL_FUNCTION_PRIV_MMU_FAULT_*`.
mod fault {
    pub const ADDR_LO: u64 = crate::nvintr::BASE + 0x3080;
    pub const ADDR_HI: u64 = crate::nvintr::BASE + 0x3084;
    pub const INST_LO: u64 = crate::nvintr::BASE + 0x3088;
    pub const INST_HI: u64 = crate::nvintr::BASE + 0x308c;
    pub const INFO: u64 = crate::nvintr::BASE + 0x3090;
}

/// Decode a snapshot already in hand - latched mid-poll or read late.
fn say_what_the_mmu_said(info: u32, lo: u32, hi: u32, ilo: u32, ihi: u32) {
    let va = ((hi as u64) << 32) | (lo as u64 & 0xffff_f000);
    let instance = (((ihi as u64) << 32) | (ilo as u64 & 0xffff_f000),
                    ilo as u64 & 0x1ff, (ilo as u64 >> 10) & 0x3);
    let kind = info & 0x1f;
    let name = match kind {
        0x0 => "PDE - a directory entry was invalid",
        0x1 => "PDE_SIZE",
        0x2 => "PTE - the leaf was invalid",
        0x3 => "VA_LIMIT_VIOLATION - past the address space's end",
        0x4 => "UNBOUND_INST_BLOCK",
        0x5 => "PRIV_VIOLATION",
        0x6 => "RO_VIOLATION",
        0x7 => "WO_VIOLATION",
        0x8 => "PITCH_MASK_VIOLATION",
        0x9 => "WORK_CREATION",
        0xa => "UNSUPPORTED_APERTURE",
        0xb => "COMPRESSION_FAILURE",
        0xc => "UNSUPPORTED_KIND",
        0xd => "REGION_VIOLATION",
        0xe => "POISONED",
        0xf => "ATOMIC_VIOLATION",
        _ => "(not in the published list)",
    };
    crate::println!("      the MMU's snapshot of the fault:");
    crate::println!("        at {:#x}, type {} ({}), access {}, client {}",
        va, kind, name, (info >> 16) & 0xf, (info >> 8) & 0x7f);
    crate::println!("        in the channel whose instance block is at \
        {:#x} (aperture {}, engine {})", instance.0, instance.2, instance.1);
}

fn release_a_semaphore(card: &crate::nvidia::Card, memory: &ChannelMemory,
                       usermode: u32, token: u32,
                       class_engine: Option<u32>,
                       gr_class_engine: Option<u32>) -> bool {
    use crate::gsp::gpfifo;
    use core::sync::atomic::{fence, Ordering};

    /// Worth recognising in a hex dump, and not mistakable for an
    /// address or a count.
    const PAYLOAD: u32 = 0x600d_f00d;
    /// The engine's word, distinct from the host's so the two
    /// successes cannot be mistaken for one another.
    const ENGINE_PAYLOAD: u32 = 0xce00_f00d;
    /// The graphics engine's, distinct from both.
    const GR_PAYLOAD: u32 = 0x3d00_f00d;

    let sem_va = memory.shared_va + shared_page::SEMAPHORE_AT;
    let engine_sem_va = memory.shared_va + shared_page::ENGINE_SEMAPHORE_AT;
    let gr_sem_va = memory.shared_va + shared_page::GR_SEMAPHORE_AT;
    let push_va = memory.shared_va + shared_page::PUSH_AT;

    // One segment, two authors: the host's five methods first - the
    // road already proven - then, if the firmware named the object's
    // classEngineID, the copy engine's eight: name the class on the
    // engine's subchannel, say where and what, and launch a transfer
    // of nothing whose side effect is the write.
    let host = gpfifo::release(sem_va, PAYLOAD);
    let mut words = [0u32; 21];
    words[..6].copy_from_slice(&host);
    let mut count = 6;
    if let Some(id) = class_engine {
        words[count..count + 8].copy_from_slice(
            &gpfifo::engine_release(id, engine_sem_va, ENGINE_PAYLOAD));
        count += 8;
    }
    if let Some(id) = gr_class_engine {
        words[count..count + 7].copy_from_slice(
            &gpfifo::gr_release(id, gr_sem_va, GR_PAYLOAD));
        count += 7;
    }
    let words = &words[..count];

    crate::println!("    submitting: the host writes {:#010x} to {:#x}{}, \
        said in {} words at {:#x}", PAYLOAD, sem_va,
        if class_engine.is_some() {
            alloc::format!(", then the copy engine writes {:#010x} to {:#x}",
                ENGINE_PAYLOAD, engine_sem_va)
        } else {
            alloc::string::String::new()
        },
        count, push_va);
    for chunk in words.chunks(6) {
        let mut line = alloc::string::String::from("     ");
        for w in chunk {
            line.push_str(&alloc::format!(" {:#010x}", w));
        }
        crate::println!("{}", line);
    }

    let base = memory.shared.at.as_mut_ptr::<u8>();
    let userd = memory.userd.at.as_mut_ptr::<u8>();
    unsafe {
        // The methods, then the ring entry that names them, then a
        // zero where each payload will land - all in the one uncached
        // page, so every write below is already visible to the device
        // when it looks.
        let push = base.add(shared_page::PUSH_AT as usize) as *mut u32;
        for (n, word) in words.iter().enumerate() {
            core::ptr::write_volatile(push.add(n), *word);
        }
        let engine_sem =
            base.add(shared_page::ENGINE_SEMAPHORE_AT as usize) as *mut u32;
        core::ptr::write_volatile(engine_sem, 0);
        let gr_sem =
            base.add(shared_page::GR_SEMAPHORE_AT as usize) as *mut u32;
        core::ptr::write_volatile(gr_sem, 0);
        let (lo, hi) = gpfifo::entry(push_va, words.len() as u32);
        let ring = base.add(shared_page::RING_AT as usize) as *mut u32;
        core::ptr::write_volatile(ring, lo);
        core::ptr::write_volatile(ring.add(1), hi);
        let sem = base.add(shared_page::SEMAPHORE_AT as usize) as *mut u32;
        core::ptr::write_volatile(sem, 0);
        fence(Ordering::SeqCst);

        // The hardware's half begins here: GPPut says entry 0 is
        // ready, the doorbell says look.
        let put = userd.add(gpfifo::GP_PUT) as *mut u32;
        core::ptr::write_volatile(put, 1);
        fence(Ordering::SeqCst);
    }
    card.write(usermode as u64 + DOORBELL_IN_USERMODE as u64, token);
    crate::println!("      GPPut 0 -> 1, doorbell {:#x} rung with token \
        {:#010x}", usermode + DOORBELL_IN_USERMODE as u32, token);

    // And watch. Two things can move, in order: GPGet when the PBDMA
    // has fetched the entry, and the payload when the release has
    // executed. Both are plain uncached reads from here.
    let began = crate::time::cycles();
    let mut fetched_at = None;
    let mut host_at: Option<u64> = None;
    let mut engine_at: Option<u64> = None;
    let mut gr_at: Option<u64> = None;
    // The fault snapshot, latched the moment it appears. The firmware
    // services the fault interrupt within microseconds and consumes the
    // snapshot, so a read after the two-second poll finds VALID clear -
    // the previous boot proved it. Reading INFO every pass races the
    // firmware for it, and the race is winnable because the poll's
    // whole body is a handful of uncached reads.
    let mut mmu: Option<(u32, u32, u32, u32, u32)> = None;
    loop {
        let get = unsafe {
            core::ptr::read_volatile(userd.add(gpfifo::GP_GET) as *const u32)
        };
        if get != 0 && fetched_at.is_none() {
            fetched_at = Some(crate::time::us_since(began));
        }
        if mmu.is_none() {
            let info = card.read(fault::INFO);
            if crate::nvidia::answered(info) && info & (1 << 31) != 0 {
                mmu = Some((info,
                            card.read(fault::ADDR_LO),
                            card.read(fault::ADDR_HI),
                            card.read(fault::INST_LO),
                            card.read(fault::INST_HI)));
                crate::println!("      an MMU fault appeared {} us after \
                    the doorbell:", crate::time::us_since(began));
                let (i, l, h, il, ih) = mmu.unwrap();
                say_what_the_mmu_said(i, l, h, il, ih);
            }
        }
        let sem = unsafe {
            core::ptr::read_volatile(
                base.add(shared_page::SEMAPHORE_AT as usize) as *const u32)
        };
        if sem == PAYLOAD && host_at.is_none() {
            host_at = Some(crate::time::us_since(began));
            crate::println!("      **the host wrote back.** {:#010x} at \
                {:#x}, {} us after the doorbell{}", sem, sem_va,
                host_at.unwrap(),
                match fetched_at {
                    Some(f) => alloc::format!(", GPGet moved at {} us", f),
                    None => alloc::string::String::from(
                        ", GPGet moving between polls"),
                });
        }
        if class_engine.is_some() && engine_at.is_none() {
            let got = unsafe {
                core::ptr::read_volatile(
                    base.add(shared_page::ENGINE_SEMAPHORE_AT as usize)
                        as *const u32)
            };
            if got == ENGINE_PAYLOAD {
                engine_at = Some(crate::time::us_since(began));
                crate::println!("      **the engine wrote back.** {:#010x} \
                    at {:#x}, {} us after the doorbell - the copy engine \
                    took SET_OBJECT, three semaphore methods and a LAUNCH \
                    of nothing, and did what they said.", got,
                    engine_sem_va, engine_at.unwrap());
            }
        }
        if gr_class_engine.is_some() && gr_at.is_none() {
            let got = unsafe {
                core::ptr::read_volatile(
                    base.add(shared_page::GR_SEMAPHORE_AT as usize)
                        as *const u32)
            };
            if got == GR_PAYLOAD {
                gr_at = Some(crate::time::us_since(began));
                crate::println!("      **the graphics engine wrote back.** \
                    {:#010x} at {:#x}, {} us after the doorbell - the 3D \
                    engine switched in a context this kernel laid out, ran \
                    four report-semaphore methods, and signed its name.",
                    got, gr_sem_va, gr_at.unwrap());
            }
        }
        if host_at.is_some()
            && (class_engine.is_none() || engine_at.is_some())
            && (gr_class_engine.is_none() || gr_at.is_some())
        {
            crate::println!("      every link held, and the last hand on \
                the pen was the {}. The GPU does what this kernel \
                asks, through the machinery games use.",
                if gr_class_engine.is_some() {
                    "3D engine's"
                } else if class_engine.is_some() {
                    "copy engine's"
                } else {
                    "host's"
                });
            return true;
        }
        if crate::time::ms_since(began) > 2000 {
            let get = unsafe {
                core::ptr::read_volatile(
                    userd.add(gpfifo::GP_GET) as *const u32)
            };
            crate::println!("      not everything landed in 2000 ms: \
                GPGet {}, the host's word reads {:#010x}{}{}.", get, sem,
                if host_at.is_some() {
                    " (which did arrive)"
                } else {
                    ""
                },
                if class_engine.is_some() {
                    if engine_at.is_some() {
                        alloc::format!(", the engine's arrived")
                    } else {
                        alloc::format!(", the engine's reads {:#010x} and \
                            never arrived - the host half worked, so \
                            suspect the subchannel, the SET_OBJECT data, \
                            or the launch word", unsafe {
                                core::ptr::read_volatile(base.add(
                                    shared_page::ENGINE_SEMAPHORE_AT
                                    as usize) as *const u32)
                            })
                    }
                } else {
                    alloc::string::String::new()
                });
            crate::println!("      {}", match (get, fetched_at) {
                (0, _) => "GPGet never moved - which does not say where it \
                    stopped: a first fetch that faults also leaves GPGet at \
                    0. With no fault anywhere it is the doorbell, the token \
                    or the schedule; with one - the snapshot above, or the \
                    events the listen below catches - the fetch happened \
                    and a translation failed.",
                _ => "GPGet moved and the write never landed - the methods \
                    were fetched and the semaphore address did not \
                    translate. If the firmware noticed, an RC_TRIGGERED \
                    will surface on the next queue walk, which the \
                    teardown below does.",
            });
            if mmu.is_none() {
                what_the_mmu_faulted_on(card);
            }
            return false;
        }
        core::hint::spin_loop();
    }
}

/// The submission half: write a method stream into its slice of the
/// two pushbuffer pages, zero its semaphore, point the next free ring
/// entry at it, advance GPPut, ring the doorbell. Returns the cycle
/// reading at the doorbell, for whoever waits - the spinner below, or
/// a sleeper with the non-stall interrupt armed.
fn push_on_the_channel(card: &crate::nvidia::Card, memory: &ChannelMemory,
                       usermode: u32, token: u32, words: &[u32],
                       push_at: u64, sem_at: u64, what: &str,
                       quiet: bool) -> Option<u64> {
    use crate::gsp::gpfifo;
    use core::sync::atomic::{fence, Ordering};

    let base = memory.shared.at.as_mut_ptr::<u8>();
    let userd = memory.userd.at.as_mut_ptr::<u8>();
    // The stream's virtual address runs continuously across the two
    // pages; the host pointer does not.
    let (page, offset) = if push_at < 4096 {
        (base, push_at as usize)
    } else {
        (memory.push2.at.as_mut_ptr::<u8>(), push_at as usize - 4096)
    };
    if offset + words.len() * 4 > 4096 {
        crate::println!("      {} is {} words, which does not fit its page \
            slice.", what, words.len());
        return None;
    }
    let push_va = memory.shared_va + push_at;
    let slot = unsafe {
        core::ptr::read_volatile(userd.add(gpfifo::GP_PUT) as *const u32)
    };
    if slot + 1 >= shared_page::RING_ENTRIES {
        crate::println!("      the ring has no entry left for {}.", what);
        return None;
    }
    unsafe {
        let push = page.add(offset) as *mut u32;
        for (n, word) in words.iter().enumerate() {
            core::ptr::write_volatile(push.add(n), *word);
        }
        core::ptr::write_volatile(base.add(sem_at as usize) as *mut u32, 0);
        let (lo, hi) = gpfifo::entry(push_va, words.len() as u32);
        let ring = (base.add(shared_page::RING_AT as usize) as *mut u32)
            .add(slot as usize * 2);
        core::ptr::write_volatile(ring, lo);
        core::ptr::write_volatile(ring.add(1), hi);
        fence(Ordering::SeqCst);
        let put = userd.add(gpfifo::GP_PUT) as *mut u32;
        core::ptr::write_volatile(put, slot + 1);
        fence(Ordering::SeqCst);
    }
    card.write(usermode as u64 + DOORBELL_IN_USERMODE as u64, token);
    if !quiet {
        crate::println!("      GPPut {} -> {}, doorbell rung: {} words for \
            {}", slot, slot + 1, words.len(), what);
    }
    Some(crate::time::cycles())
}

/// One more submission on a channel that is already scheduled.
///
/// Writes a method stream into its slice of the two pushbuffer pages,
/// points the next free ring entry at it, advances GPPut by one, rings
/// the doorbell, and watches one semaphore with the MMU-fault latch
/// running. Returns how long retirement took, or `None` with the
/// diagnosis printed. `quiet` defers the success-path prints: a
/// println scrolls the console, and a scroll rewrites the very pixels
/// some callers go on to verify.
fn submit_on_the_channel(card: &crate::nvidia::Card, memory: &ChannelMemory,
                         usermode: u32, token: u32, words: &[u32],
                         push_at: u64, sem_at: u64, payload: u32,
                         what: &str, quiet: bool) -> Option<u64> {
    use crate::gsp::gpfifo;
    let began = push_on_the_channel(card, memory, usermode, token, words,
                                    push_at, sem_at, what, quiet)?;
    let base = memory.shared.at.as_mut_ptr::<u8>();
    let userd = memory.userd.at.as_mut_ptr::<u8>();
    let mut mmu_seen = false;
    loop {
        let got = unsafe {
            core::ptr::read_volatile(base.add(sem_at as usize) as *const u32)
        };
        if got == payload {
            return Some(crate::time::us_since(began));
        }
        if !mmu_seen {
            let info = card.read(fault::INFO);
            if crate::nvidia::answered(info) && info & (1 << 31) != 0 {
                mmu_seen = true;
                crate::println!("      an MMU fault appeared {} us after \
                    the doorbell:", crate::time::us_since(began));
                say_what_the_mmu_said(info, card.read(fault::ADDR_LO),
                                      card.read(fault::ADDR_HI),
                                      card.read(fault::INST_LO),
                                      card.read(fault::INST_HI));
            }
        }
        if crate::time::ms_since(began) > 3000 {
            let get = unsafe {
                core::ptr::read_volatile(
                    userd.add(gpfifo::GP_GET) as *const u32)
            };
            crate::println!("      {} did not retire in 3000 ms: GPGet {}, \
                its semaphore reads {:#010x}.", what, get, got);
            if !mmu_seen {
                what_the_mmu_faulted_on(card);
            }
            return None;
        }
        core::hint::spin_loop();
    }
}

/// Ask the 3D engine to fill memory with a colour, and look at the memory.
///
/// Two legs. The first clears the 256x256 offscreen target that the
/// layout pre-filled with a sentinel, then reads five points back
/// through the window - four corners and the centre - because the
/// three ways a clear fails are distinguishable there: all-sentinel is
/// a state no-op, a partial clear is the clip or the pitch (and which
/// corners changed says which), and all-colour is the step done. The
/// second leg runs only if the first verified, and points the same
/// methods at the scanout: a band of the screen the panel is showing,
/// painted red by the 3D engine, held for three seconds before the
/// console is allowed to scroll over it.
fn clear_a_surface(card: &crate::nvidia::Card, memory: &ChannelMemory,
                   usermode: u32, token: u32, gr_class_engine: u32) -> bool {
    use crate::gsp::gpfifo;

    let Some((rt_phys, rt_va, rt_pitch, rt_w, rt_h)) = memory.rt else {
        return false;
    };

    // The clear values are f32s - the hardware converts to the target
    // format. An integer 0xFF here would be a denormal, which clears
    // to black and reads as a no-op. Green and red are exact in
    // UNORM8, so the readback compares whole words, no tolerance.
    const ONE: u32 = 0x3f80_0000;
    const GREEN: [u32; 4] = [0, ONE, 0, ONE];
    const GREEN_PIXEL: u32 = 0xff00_ff00;
    const RED: [u32; 4] = [ONE, 0, 0, ONE];
    const RED_PIXEL: u32 = 0xffff_0000;
    const CLEAR_PAYLOAD: u32 = 0xc1ea_0001;
    const SCANOUT_PAYLOAD: u32 = 0xc1ea_0002;

    // ---- the offscreen leg ---------------------------------------------
    crate::println!("    the clear: {}x{} of the offscreen target to green, \
        bounded by the surface clip alone", rt_w, rt_h);
    let target = gpfifo::ClearTarget {
        va: rt_va,
        pitch: rt_pitch,
        height: rt_h,
    };
    let words = gpfifo::gr_clear(
        gr_class_engine, &target, (0, 0, rt_w, rt_h), GREEN,
        memory.shared_va + shared_page::CLEAR_SEMAPHORE_AT, CLEAR_PAYLOAD);
    let Some(took) = submit_on_the_channel(
        card, memory, usermode, token, &words, shared_page::CLEAR_PUSH_AT,
        shared_page::CLEAR_SEMAPHORE_AT, CLEAR_PAYLOAD,
        "the offscreen clear", false)
    else {
        return false;
    };
    crate::println!("      the report semaphore landed {} us after the \
        doorbell - the clear retired. Now the memory:", took);

    let points = [
        (0u64, "top left"),
        ((rt_w as u64 - 1) * 4, "top right"),
        ((rt_h as u64 - 1) * rt_pitch as u64, "bottom left"),
        ((rt_h as u64 - 1) * rt_pitch as u64 + (rt_w as u64 - 1) * 4,
         "bottom right"),
        ((rt_h as u64 / 2) * rt_pitch as u64 + (rt_w as u64 / 2) * 4,
         "centre"),
    ];
    let mut coloured = 0;
    for (offset, name) in points {
        match crate::gsp::regs::pramin::read(card, rt_phys + offset) {
            Some(GREEN_PIXEL) => coloured += 1,
            Some(RT_SENTINEL) => crate::println!("      {} still holds the \
                sentinel", name),
            Some(other) => crate::println!("      {} reads {:#010x}, \
                neither sentinel nor colour", name, other),
            None => crate::println!("      {} would not read through the \
                window", name),
        }
    }
    match coloured {
        5 => crate::println!("      **all five points read {:#010x}.** The \
            3D engine filled memory with a colour this kernel chose - the \
            first pixels this driver has ever made.", GREEN_PIXEL),
        0 => {
            crate::println!("      no point took the colour: the clear \
                retired and touched nothing. A state no-op - the render \
                target or clip words, not the plumbing.");
            return false;
        }
        n => {
            crate::println!("      a partial clear: {} of 5 points took \
                the colour. The clip or the pitch is wrong, and which \
                corners changed says which.", n);
            return false;
        }
    }

    // ---- the visible leg ------------------------------------------------
    let Some((sc_va, sc_pitch, sc_w, sc_h)) = memory.scanout else {
        return true;
    };
    let band = sc_h.min(256);
    crate::println!("    and now the screen itself: a {} pixel band across \
        the top, red, from the 3D engine", band);
    let target = gpfifo::ClearTarget {
        va: sc_va,
        pitch: sc_pitch,
        height: sc_h,
    };
    let words = gpfifo::gr_clear(
        gr_class_engine, &target, (0, 0, sc_w, band), RED,
        memory.shared_va + shared_page::SCANOUT_SEMAPHORE_AT,
        SCANOUT_PAYLOAD);
    // Quiet: between the doorbell and the readback nothing may print,
    // because a print scrolls the console and a scroll rewrites the
    // pixel being verified.
    let Some(took) = submit_on_the_channel(
        card, memory, usermode, token, &words, shared_page::SCANOUT_PUSH_AT,
        shared_page::SCANOUT_SEMAPHORE_AT, SCANOUT_PAYLOAD,
        "the scanout clear", true)
    else {
        return false;
    };
    let pixel = crate::gsp::regs::pramin::read(card, 0);
    // Hold the band on screen before the verdict scrolls over it.
    let shown = crate::time::cycles();
    while crate::time::ms_since(shown) < 3000 {
        core::hint::spin_loop();
    }
    match pixel {
        Some(RED_PIXEL) => {
            crate::println!("      pixel (0,0) read {:#010x} {} us after \
                the doorbell: **the 3D engine painted the screen you were \
                just looking at.**", RED_PIXEL, took);
            true
        }
        Some(other) => {
            crate::println!("      the semaphore landed {} us after the \
                doorbell but pixel (0,0) reads {:#010x}, not the red that \
                was asked for.", took, other);
            false
        }
        None => {
            crate::println!("      pixel (0,0) would not read back through \
                the window.");
            false
        }
    }
}

/// Ask the 3D engine to draw one triangle, and look at the pixels.
///
/// `None` means it never submitted: the compiled shaders are not in
/// the build yet. Two legs otherwise, like the clear: a triangle into
/// the offscreen target the clear just verified - red on green, centre
/// covered, all four corners untouched - then, only on a verified
/// first, the same triangle across the screen, held three seconds.
fn draw_a_triangle(card: &crate::nvidia::Card, memory: &ChannelMemory,
                   usermode: u32, token: u32, gr_class_engine: u32)
    -> Option<bool>
{
    use crate::gsp::gpfifo::{self, draw};

    if !crate::shaders::READY {
        crate::println!("    the draw waits for its shaders - the capture \
            from the Linux side (tools/tridump) fills kernel/src/shaders.rs \
            and flips READY.");
        return None;
    }
    let Some((vs_va, fs_va)) = memory.shaders else {
        crate::println!("    the shaders are in the build but never made it \
            aboard, so the draw stays off.");
        return Some(false);
    };
    let Some((rt_phys, rt_va, rt_pitch, rt_w, rt_h)) = memory.rt else {
        return Some(false);
    };

    const GREEN_PIXEL: u32 = 0xff00_ff00;
    const RED_PIXEL: u32 = 0xffff_0000;
    const DRAW_PAYLOAD: u32 = 0xd4a3_0001;
    const SCANOUT_DRAW_PAYLOAD: u32 = 0xd4a3_0002;

    // The three vertices - clip space, y down, a triangle pointing at
    // the top of the screen - and a zeroed corner for the vertex-stream
    // substitute, both written where the card already looks.
    const VERTICES: [f32; 9] = [
        -0.8,  0.8, 0.0,
         0.8,  0.8, 0.0,
         0.0, -0.8, 0.0,
    ];
    let base = memory.shared.at.as_mut_ptr::<u8>();
    unsafe {
        let vb = base.add(shared_page::VERTEX_AT as usize) as *mut u32;
        for (n, v) in VERTICES.iter().enumerate() {
            core::ptr::write_volatile(vb.add(n), v.to_bits());
        }
        let zero = base.add(shared_page::ZERO_AT as usize) as *mut u32;
        for n in 0..16 {
            core::ptr::write_volatile(zero.add(n), 0u32);
        }
    }

    let mut triangle = draw::Triangle {
        class_engine: gr_class_engine,
        target: gpfifo::ClearTarget {
            va: rt_va,
            pitch: rt_pitch,
            height: rt_h,
        },
        width: rt_w,
        height: rt_h,
        zero_va: memory.shared_va + shared_page::ZERO_AT,
        vertex_buffer_va: memory.shared_va + shared_page::VERTEX_AT,
        vertex_bytes: (VERTICES.len() * 4) as u32,
        vs_va,
        vs_registers: crate::shaders::VERTEX_REGISTERS,
        vs_prefetch: crate::shaders::prefetch(crate::shaders::VERTEX.len()),
        fs_va,
        fs_registers: crate::shaders::FRAGMENT_REGISTERS,
        fs_prefetch: crate::shaders::prefetch(
            crate::shaders::FRAGMENT.len()),
        semaphore_va: memory.shared_va + shared_page::DRAW_SEMAPHORE_AT,
        payload: DRAW_PAYLOAD,
    };

    // ---- the offscreen leg ---------------------------------------------
    crate::println!("    the draw: one triangle into the just-cleared \
        target, red on green");
    let words = draw::stream(&triangle);
    let Some(took) = submit_on_the_channel(
        card, memory, usermode, token, &words, shared_page::DRAW_PUSH_AT,
        shared_page::DRAW_SEMAPHORE_AT, DRAW_PAYLOAD, "the draw", false)
    else {
        return Some(false);
    };
    crate::println!("      the report semaphore landed {} us after the \
        doorbell - the draw retired. Now the pixels:", took);

    // The centre sits inside the triangle; all four corners sit
    // outside it, 8 pixels in from each edge, and must still hold the
    // clear's green.
    let expect = [
        ((rt_h as u64 / 2) * rt_pitch as u64 + (rt_w as u64 / 2) * 4,
         RED_PIXEL, "the centre"),
        (8 * rt_pitch as u64 + 8 * 4, GREEN_PIXEL, "top left"),
        (8 * rt_pitch as u64 + (rt_w as u64 - 9) * 4, GREEN_PIXEL,
         "top right"),
        ((rt_h as u64 - 9) * rt_pitch as u64 + 8 * 4, GREEN_PIXEL,
         "bottom left"),
        ((rt_h as u64 - 9) * rt_pitch as u64 + (rt_w as u64 - 9) * 4,
         GREEN_PIXEL, "bottom right"),
    ];
    let mut agreed = 0;
    for (offset, want, name) in expect {
        match crate::gsp::regs::pramin::read(card, rt_phys + offset) {
            Some(got) if got == want => agreed += 1,
            Some(got) => crate::println!("      {} reads {:#010x}, wanted \
                {:#010x}", name, got, want),
            None => crate::println!("      {} would not read through the \
                window", name),
        }
    }
    if agreed != 5 {
        crate::println!("      {} of 5 points as asked - the draw retired \
            but did not land where the arithmetic says. Clip, viewport or \
            vertex fetch.", agreed);
        return Some(false);
    }
    crate::println!("      **all five points agree.** A triangle, drawn \
        from vertices this kernel wrote, through shaders it carried, into \
        memory it owns - the whole pipeline, end to end.");

    // ---- the visible leg ------------------------------------------------
    let Some((sc_va, sc_pitch, sc_w, sc_h)) = memory.scanout else {
        return Some(true);
    };
    crate::println!("    and now the screen: the same triangle, across \
        everything the panel shows");
    triangle.target = gpfifo::ClearTarget {
        va: sc_va,
        pitch: sc_pitch,
        height: sc_h,
    };
    triangle.width = sc_w;
    triangle.height = sc_h;
    triangle.semaphore_va =
        memory.shared_va + shared_page::SCANOUT_DRAW_SEMAPHORE_AT;
    triangle.payload = SCANOUT_DRAW_PAYLOAD;
    let words = draw::stream(&triangle);
    // Quiet: nothing may print between the doorbell and the readback,
    // because a print scrolls the console over the evidence.
    let Some(took) = submit_on_the_channel(
        card, memory, usermode, token, &words,
        shared_page::SCANOUT_DRAW_PUSH_AT,
        shared_page::SCANOUT_DRAW_SEMAPHORE_AT, SCANOUT_DRAW_PAYLOAD,
        "the scanout draw", true)
    else {
        return Some(false);
    };
    let centre = (sc_h as u64 / 2) * sc_pitch as u64 + (sc_w as u64 / 2) * 4;
    let pixel = crate::gsp::regs::pramin::read(card, centre);
    // Hold the triangle on screen before the verdict scrolls over it.
    let shown = crate::time::cycles();
    while crate::time::ms_since(shown) < 3000 {
        core::hint::spin_loop();
    }
    match pixel {
        Some(RED_PIXEL) => {
            crate::println!("      the centre of the screen read {:#010x} \
                {} us after the doorbell: **a triangle, on the panel, from \
                this kernel's own pipeline.**", RED_PIXEL, took);
            Some(true)
        }
        Some(other) => {
            crate::println!("      the semaphore landed {} us after the \
                doorbell but the screen's centre reads {:#010x}, not the \
                triangle's red.", took, other);
            Some(false)
        }
        None => {
            crate::println!("      the screen's centre would not read back \
                through the window.");
            Some(false)
        }
    }
}

/// Ask a streaming multiprocessor to run five instructions.
///
/// The kernel stores one word at an absolute address and exits; its
/// QMD releases a semaphore once the grid retires, behind a membar
/// that orders the store first. Two independent signals, read in
/// order: the scheduler's semaphore, then the word the SM itself
/// wrote. The code was assembled by hand from NAK's encoder as the
/// format reference - nothing compiled it, and nothing has checked it
/// but this moment.
fn dispatch_a_kernel(card: &crate::nvidia::Card, memory: &ChannelMemory,
                     usermode: u32, token: u32, class_engine: u32) -> bool {
    use crate::gsp::gpfifo::compute;

    let Some((page_phys, page_va)) = memory.compute else {
        return false;
    };

    const VALUE: u32 = 0xcafe_f00d;
    const PAYLOAD: u32 = 0xc0de_0001;
    const REGISTERS: u32 = 16;

    let store_va = memory.shared_va + shared_page::COMPUTE_STORE_AT;
    let sem_va = memory.shared_va + shared_page::COMPUTE_SEMAPHORE_AT;

    // The page's image: code at the bottom, zero padding to 0x100,
    // then the QMD. Written through the window and read back whole.
    let kernel = compute::kernel(store_va, VALUE);
    let qmd = compute::qmd(page_va, REGISTERS, sem_va, PAYLOAD);
    let mut image = [0u8; 512];
    for (n, word) in kernel.iter().enumerate() {
        image[n * 4..n * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    for (n, word) in qmd.iter().enumerate() {
        image[256 + n * 4..256 + n * 4 + 4]
            .copy_from_slice(&word.to_le_bytes());
    }
    if !crate::gsp::regs::pramin::write(card, page_phys, &image) {
        crate::println!("    the compute page would not take the code and \
            the QMD through the window.");
        return false;
    }
    crate::println!("    the dispatch: five hand-assembled instructions at \
        {:#x}, a version 3.0 QMD at {:#x}, one thread in one block, asked \
        to write {:#010x} to {:#x}", page_va, page_va + 0x100, VALUE,
        store_va);

    let base = memory.shared.at.as_mut_ptr::<u8>();
    unsafe {
        core::ptr::write_volatile(
            base.add(shared_page::COMPUTE_STORE_AT as usize) as *mut u32, 0);
    }

    let words = compute::dispatch(class_engine, page_va + 0x100);
    let Some(took) = submit_on_the_channel(
        card, memory, usermode, token, &words,
        shared_page::COMPUTE_PUSH_AT, shared_page::COMPUTE_SEMAPHORE_AT,
        PAYLOAD, "the compute dispatch", false)
    else {
        return false;
    };
    let stored = unsafe {
        core::ptr::read_volatile(
            base.add(shared_page::COMPUTE_STORE_AT as usize) as *const u32)
    };
    if stored == VALUE {
        crate::println!("      the QMD's semaphore landed {} us after the \
            doorbell, and the store slot reads {:#010x}: **a streaming \
            multiprocessor executed instructions this kernel encoded by \
            hand.** No compiler stood between the bits and the silicon.",
            took, stored);
        true
    } else {
        crate::println!("      the QMD's semaphore landed {} us after the \
            doorbell but the store slot reads {:#010x}, not {:#010x} - the \
            grid retired and the store missed. Suspect the ST.E encoding \
            or the membar ordering.", took, stored, VALUE);
        false
    }
}

/// Ask the 3D engine to sample a texture across a quad.
///
/// The compositor's primitive, end to end: a checkerboard written
/// through the window, described by a TIC the kernel packed, sampled
/// through a TSC it packed, found by the shader through one 32-bit
/// handle in a buffer bound at the slot the shader's own binary
/// named. Verified at the four quarter points, where the 2x2 checker
/// puts white, blue, blue, white.
fn draw_a_textured_quad(card: &crate::nvidia::Card,
                        memory: &ChannelMemory, usermode: u32, token: u32,
                        gr_class_engine: u32) -> bool {
    use crate::gsp::gpfifo::{self, draw, tex};

    let Some((tex_phys, tex_va)) = memory.texture else {
        return true;
    };
    let Some((qv_va, qf_va)) = memory.quad_shaders else {
        return true;
    };
    let Some((rt_phys, rt_va, rt_pitch, rt_w, rt_h)) = memory.rt else {
        return true;
    };

    const SIDE: u32 = 256;
    const PITCH: u32 = 1024;
    const BLOCK: u32 = 128;
    const WHITE: u32 = 0xffff_ffff;
    const BLUE: u32 = 0xff00_00ff;
    const PAYLOAD: u32 = 0x7e87_0001;

    crate::println!("    the textured quad: a 2x2 checkerboard, described \
        by a TIC this kernel packed, sampled through its own TSC");

    // The image: 256 KiB of checker, two blocks a side. R8G8B8A8 in
    // memory means bytes R,G,B,A - the u32 below is A<<24|B<<16|G<<8|R
    // little-endian... written as the bytes the format names.
    let mut row = [0u8; (SIDE * 4) as usize];
    for y in 0..SIDE {
        for x in 0..SIDE {
            let white = ((x / BLOCK) + (y / BLOCK)) % 2 == 0;
            let p = (x * 4) as usize;
            row[p] = if white { 255 } else { 0 };
            row[p + 1] = if white { 255 } else { 0 };
            row[p + 2] = 255;
            row[p + 3] = 255;
        }
        if !crate::gsp::regs::pramin::write(
            card, tex_phys + (y * PITCH) as u64, &row) {
            crate::println!("      the checkerboard would not write.");
            return false;
        }
    }

    // The second image: 64x64 of half-transparent red, pitch 256 -
    // the alpha rides in the texture, which is why no new shader is
    // needed to blend.
    let mut red = [0u8; 256];
    for x in 0..64usize {
        red[x * 4] = 255;
        red[x * 4 + 3] = 128;
    }
    for y in 0..64u64 {
        if !crate::gsp::regs::pramin::write(
            card, tex_phys + 0x41000 + y * 256, &red) {
            crate::println!("      the red pane would not write.");
            return false;
        }
    }

    // The descriptors: TIC 0 the checker, TIC 1 the red pane, TSC 0,
    // and two one-word handles - draw one reads the first buffer,
    // draw two the second.
    let tic = tex::tic_2d_linear(tex_va, SIDE, SIDE, PITCH);
    let tic2 = tex::tic_2d_linear(tex_va + 0x41000, 64, 64, 256);
    let tsc = tex::tsc_nearest_clamp();
    let mut page = [0u8; 0x400];
    for (n, w) in tic.iter().enumerate() {
        page[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    for (n, w) in tic2.iter().enumerate() {
        page[0x20 + n * 4..0x20 + n * 4 + 4]
            .copy_from_slice(&w.to_le_bytes());
    }
    for (n, w) in tsc.iter().enumerate() {
        page[0x100 + n * 4..0x100 + n * 4 + 4]
            .copy_from_slice(&w.to_le_bytes());
    }
    page[0x200..0x204].copy_from_slice(&0u32.to_le_bytes());
    page[0x300..0x304].copy_from_slice(&1u32.to_le_bytes());
    if !crate::gsp::regs::pramin::write(card, tex_phys + 0x40000, &page) {
        crate::println!("      the descriptors would not write.");
        return false;
    }

    // Six vertices of (x, y, u, v) in the shared page, past the
    // triangle's slot.
    let verts: [f32; 24] = [
        -0.9, -0.9, 0.0, 0.0,   0.9, -0.9, 1.0, 0.0,
        -0.9,  0.9, 0.0, 1.0,   0.9, -0.9, 1.0, 0.0,
         0.9,  0.9, 1.0, 1.0,  -0.9,  0.9, 0.0, 1.0,
    ];
    let base = memory.shared.at.as_mut_ptr::<u8>();
    unsafe {
        let vb = base.add(shared_page::VERTEX_AT as usize) as *mut u32;
        for (n, v) in verts.iter().enumerate() {
            core::ptr::write_volatile(vb.add(n), v.to_bits());
        }
    }

    // The sentinel again, so untouched and sampled are different
    // colours.
    if !crate::gsp::regs::pramin::fill(card, rt_phys,
                                       (rt_pitch * rt_h) as u64,
                                       RT_SENTINEL) {
        return false;
    }

    let quad = draw::TexturedQuad {
        scissor: None,
        class_engine: gr_class_engine,
        target: gpfifo::ClearTarget {
            va: rt_va,
            pitch: rt_pitch,
            height: rt_h,
        },
        width: rt_w,
        height: rt_h,
        zero_va: memory.shared_va + shared_page::ZERO_AT,
        vertex_buffer_va: memory.shared_va + shared_page::VERTEX_AT,
        vs_va: qv_va,
        vs_registers: crate::shaders::QUAD_VERTEX_REGISTERS,
        vs_prefetch: crate::shaders::prefetch(
            crate::shaders::QUAD_VERTEX.len()),
        fs_va: qf_va,
        fs_registers: crate::shaders::QUAD_FRAGMENT_REGISTERS,
        fs_prefetch: crate::shaders::prefetch(
            crate::shaders::QUAD_FRAGMENT.len()),
        tic_pool_va: tex_va + 0x40000,
        tsc_pool_va: tex_va + 0x40100,
        descriptor_va: tex_va + 0x40200,
        descriptor_slot: crate::shaders::QUAD_TEXTURE_SLOT,
        tic_limit: 1,
        blend: draw::Blend::Off,
        vertices: 6,
        semaphore_va: memory.shared_va + shared_page::QUAD_SEMAPHORE_AT,
        payload: PAYLOAD,
    };
    let words = draw::textured(&quad);
    let Some(took) = submit_on_the_channel(
        card, memory, usermode, token, &words, shared_page::DRAW_PUSH_AT,
        shared_page::QUAD_SEMAPHORE_AT, PAYLOAD, "the textured quad",
        false)
    else {
        return false;
    };
    crate::println!("      the report semaphore landed {} us after the \
        doorbell - the quad retired. Now the pixels:", took);

    // Quarter points. The quad spans 12.8..243.2 of a 256-wide
    // target, so the quarters land well inside distinct checker
    // blocks: white, blue / blue, white.
    let expect = [
        ((rt_h as u64 / 4) * rt_pitch as u64 + (rt_w as u64 / 4) * 4,
         WHITE, "upper left"),
        ((rt_h as u64 / 4) * rt_pitch as u64 + (3 * rt_w as u64 / 4) * 4,
         BLUE, "upper right"),
        ((3 * rt_h as u64 / 4) * rt_pitch as u64 + (rt_w as u64 / 4) * 4,
         BLUE, "lower left"),
        ((3 * rt_h as u64 / 4) * rt_pitch as u64
         + (3 * rt_w as u64 / 4) * 4,
         WHITE, "lower right"),
    ];
    let mut agreed = 0;
    for (offset, want, name) in expect {
        match crate::gsp::regs::pramin::read(card, rt_phys + offset) {
            Some(got) if got == want => agreed += 1,
            Some(got) => crate::println!("      {} reads {:#010x}, wanted \
                {:#010x}", name, got, want),
            None => crate::println!("      {} would not read through the \
                window", name),
        }
    }
    if agreed != 4 {
        crate::println!("      {} of 4 quarters as asked - the quad \
            retired but the sampling went wrong. TIC, TSC, pools or the \
            handle.", agreed);
        return false;
    }
    crate::println!("      **all four quarters agree.** The sampler read \
        a texture this kernel described, through descriptors it packed, \
        found by a handle it placed - the compositor's primitive, whole.");

    // ---- and over it, a half-transparent pane -------------------------
    //
    // The second quad covers the middle of the target, textured with
    // half-alpha red, blended source-over - one window over another,
    // which is the whole compositor in one sentence.
    const BLEND_PAYLOAD: u32 = 0xb1e4_0001;
    let verts2: [f32; 24] = [
        -0.45, -0.45, 0.0, 0.0,   0.45, -0.45, 1.0, 0.0,
        -0.45,  0.45, 0.0, 1.0,   0.45, -0.45, 1.0, 0.0,
         0.45,  0.45, 1.0, 1.0,  -0.45,  0.45, 0.0, 1.0,
    ];
    unsafe {
        let vb = base.add(shared_page::VERTEX2_AT as usize) as *mut u32;
        for (n, v) in verts2.iter().enumerate() {
            core::ptr::write_volatile(vb.add(n), v.to_bits());
        }
    }
    let pane = draw::TexturedQuad {
        scissor: None,
        class_engine: gr_class_engine,
        target: gpfifo::ClearTarget {
            va: rt_va,
            pitch: rt_pitch,
            height: rt_h,
        },
        width: rt_w,
        height: rt_h,
        zero_va: memory.shared_va + shared_page::ZERO_AT,
        vertex_buffer_va: memory.shared_va + shared_page::VERTEX2_AT,
        vs_va: qv_va,
        vs_registers: crate::shaders::QUAD_VERTEX_REGISTERS,
        vs_prefetch: crate::shaders::prefetch(
            crate::shaders::QUAD_VERTEX.len()),
        fs_va: qf_va,
        fs_registers: crate::shaders::QUAD_FRAGMENT_REGISTERS,
        fs_prefetch: crate::shaders::prefetch(
            crate::shaders::QUAD_FRAGMENT.len()),
        tic_pool_va: tex_va + 0x40000,
        tsc_pool_va: tex_va + 0x40100,
        descriptor_va: tex_va + 0x40300,
        descriptor_slot: crate::shaders::QUAD_TEXTURE_SLOT,
        tic_limit: 1,
        blend: draw::Blend::Alpha,
        vertices: 6,
        semaphore_va: memory.shared_va + shared_page::BLEND_SEMAPHORE_AT,
        payload: BLEND_PAYLOAD,
    };
    crate::println!("    and over it, a half-transparent red pane, \
        blended source-over");
    let words = draw::textured(&pane);
    let Some(took) = submit_on_the_channel(
        card, memory, usermode, token, &words, shared_page::DRAW_PUSH_AT,
        shared_page::BLEND_SEMAPHORE_AT, BLEND_PAYLOAD,
        "the blended pane", false)
    else {
        return false;
    };
    crate::println!("      the report semaphore landed {} us after the \
        doorbell. Now the arithmetic:", took);

    // Under the pane, red at half weight over the checker:
    // over white, (255, 127, 127); over blue, (128, 0, 127) - give
    // or take the blend unit's rounding. Outside the pane, the
    // checker untouched.
    let close = |got: u32, want: u32| -> bool {
        let db = (got & 0xff) as i32 - (want & 0xff) as i32;
        let dg = ((got >> 8) & 0xff) as i32 - ((want >> 8) & 0xff) as i32;
        let dr = ((got >> 16) & 0xff) as i32 - ((want >> 16) & 0xff) as i32;
        db.abs() <= 2 && dg.abs() <= 2 && dr.abs() <= 2
    };
    let expect: [(u64, u32, bool, &str); 4] = [
        ((96 * rt_pitch as u64) + 96 * 4, 0xffff_7f7f, true,
         "pane over white"),
        ((96 * rt_pitch as u64) + 160 * 4, 0xff80_007f, true,
         "pane over blue"),
        ((rt_h as u64 / 4) * rt_pitch as u64 + (rt_w as u64 / 4) * 4,
         WHITE, false, "outside, upper left"),
        ((3 * rt_h as u64 / 4) * rt_pitch as u64
         + (3 * rt_w as u64 / 4) * 4,
         WHITE, false, "outside, lower right"),
    ];
    let mut agreed = 0;
    for (offset, want, near, name) in expect {
        match crate::gsp::regs::pramin::read(card, rt_phys + offset) {
            Some(got) if (near && close(got, want))
                || (!near && got == want) => agreed += 1,
            Some(got) => crate::println!("      {} reads {:#010x}, \
                wanted about {:#010x}", name, got, want),
            None => crate::println!("      {} would not read through \
                the window", name),
        }
    }
    if agreed != 4 {
        crate::println!("      {} of 4 points as asked - the pane \
            retired but the arithmetic is off. Blend coefficients or \
            the second TIC.", agreed);
        return false;
    }
    crate::println!("      **the blend arithmetic agrees.** One surface \
        weighted over another by its own alpha - a window over a \
        window. The compositor's second and last primitive, proven.");
    true
}

/// The first desktop frame.
///
/// A wallpaper, a window border, and the console itself - sampled
/// as a texture straight off its own scanout - composed on the back
/// buffer and moved to the glass whole. Nothing here is new
/// machinery; it is the toolkit arranged: two coloured quads, one
/// textured quad whose texture happens to be the screen's own
/// recent past, one copy. Held five seconds, probes taken before
/// anything can print over the evidence.
fn first_desktop_frame(card: &crate::nvidia::Card, memory: &ChannelMemory,
                       usermode: u32, token: u32, gr_class_engine: u32,
                       ce_class_engine: Option<u32>) -> bool {
    use crate::gsp::gpfifo::{self, draw, tex};

    let (Some(back_va), Some(ce), Some((cv_va, cf_va)),
         Some((qv_va, qf_va)), Some((tex_phys, tex_va)),
         Some((sc_va, sc_pitch, sc_w, sc_h))) =
        (memory.back, ce_class_engine, memory.col_shaders,
         memory.quad_shaders, memory.texture, memory.scanout)
    else {
        return true;
    };

    crate::println!("    the first desktop frame: wallpaper, a window \
        border, and the console itself as a texture");

    // The console's TIC - the scanout described as an image - into
    // pool entry 2, and a third handle word naming it. The scanout is
    // A8R8G8B8, bytes B,G,R,A, so this TIC swaps the red and blue
    // sources; the checker and the pane above are R,G,B,A bytes and
    // keep the identity one.
    let console_tic = tex::tic_2d_linear_bgra(sc_va, sc_w, sc_h,
                                              sc_pitch);
    let mut extra = [0u8; 32];
    for (n, w) in console_tic.iter().enumerate() {
        extra[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    if !crate::gsp::regs::pramin::write(card, tex_phys + 0x40040, &extra) {
        return false;
    }
    if !crate::gsp::regs::pramin::write(card, tex_phys + 0x40380,
                                        &2u32.to_le_bytes()) {
        return false;
    }

    let base = memory.shared.at.as_mut_ptr::<u8>();
    let write_verts = |floats: &[f32]| unsafe {
        let vb = base.add(shared_page::VERTEX2_AT as usize) as *mut u32;
        for (n, v) in floats.iter().enumerate() {
            core::ptr::write_volatile(vb.add(n), v.to_bits());
        }
    };
    let vb_va = memory.shared_va + shared_page::VERTEX2_AT;
    let zero_va = memory.shared_va + shared_page::ZERO_AT;
    let sem = shared_page::DESKTOP_SEMAPHORE_AT;
    let sem_va = memory.shared_va + sem;

    let coloured_quad = |vs: u64, fs: u64, payload: u32| {
        draw::ColouredQuad {
            scissor: None,
            class_engine: gr_class_engine,
            target: gpfifo::ClearTarget {
                va: back_va,
                pitch: sc_pitch,
                height: sc_h,
            },
            width: sc_w,
            height: sc_h,
            zero_va,
            vertex_buffer_va: vb_va,
            vs_va: vs,
            vs_registers: crate::shaders::COL_VERTEX_REGISTERS,
            vs_prefetch: crate::shaders::prefetch(
                crate::shaders::COL_VERTEX.len()),
            fs_va: fs,
            fs_registers: crate::shaders::COL_FRAGMENT_REGISTERS,
            fs_prefetch: crate::shaders::prefetch(
                crate::shaders::COL_FRAGMENT.len()),
            blend: draw::Blend::Off,
        vertices: 6,
            semaphore_va: sem_va,
            payload,
        }
    };

    // The wallpaper: a vertical gradient, charcoal-indigo at the top
    // into warm near-black. (x, y, r, g, b) x6.
    const TOP: [f32; 3] = [0.04, 0.06, 0.12];
    const BOT: [f32; 3] = [0.08, 0.06, 0.04];
    write_verts(&[
        -1.0, -1.0, TOP[0], TOP[1], TOP[2],
         1.0, -1.0, TOP[0], TOP[1], TOP[2],
        -1.0,  1.0, BOT[0], BOT[1], BOT[2],
         1.0, -1.0, TOP[0], TOP[1], TOP[2],
         1.0,  1.0, BOT[0], BOT[1], BOT[2],
        -1.0,  1.0, BOT[0], BOT[1], BOT[2],
    ]);
    let words = draw::coloured(&coloured_quad(cv_va, cf_va, 0xde57_0001));
    if submit_on_the_channel(card, memory, usermode, token, &words,
                             shared_page::DRAW_PUSH_AT, sem, 0xde57_0001,
                             "the wallpaper", false).is_none() {
        return false;
    }

    // The border: a slate frame two hundredths wider than the window.
    const SLATE: [f32; 3] = [0.33, 0.36, 0.42];
    write_verts(&[
        -0.86, -0.85, SLATE[0], SLATE[1], SLATE[2],
         0.86, -0.85, SLATE[0], SLATE[1], SLATE[2],
        -0.86,  0.85, SLATE[0], SLATE[1], SLATE[2],
         0.86, -0.85, SLATE[0], SLATE[1], SLATE[2],
         0.86,  0.85, SLATE[0], SLATE[1], SLATE[2],
        -0.86,  0.85, SLATE[0], SLATE[1], SLATE[2],
    ]);
    let words = draw::coloured(&coloured_quad(cv_va, cf_va, 0xde57_0002));
    if submit_on_the_channel(card, memory, usermode, token, &words,
                             shared_page::DRAW_PUSH_AT, sem, 0xde57_0002,
                             "the border", false).is_none() {
        return false;
    }

    // A witness for the sampler: a red block stamped onto the scanout
    // before the capture, 128 pixels square at (256..384, 96..224).
    // Red is the color the first desktop frame's swizzle bug turned
    // blue, so finding this block red inside the window is proof the
    // console TIC reads the scanout's own byte order - a probe can
    // check that; eyes should not have to.
    {
        let mut row = [0u8; 512];
        for px in row.chunks_exact_mut(4) {
            px.copy_from_slice(&0xffff_0000u32.to_le_bytes());
        }
        for y in 96u64..224 {
            if !crate::gsp::regs::pramin::write(
                card, y * sc_pitch as u64 + 256 * 4, &row) {
                return false;
            }
        }
    }

    // The window: the console's own pixels, sampled. The TIC points
    // at the scanout as it stands this instant, so the frame shows
    // the log that built it.
    unsafe {
        let vb = base.add(shared_page::VERTEX2_AT as usize) as *mut u32;
        let quad: [f32; 24] = [
            -0.84, -0.83, 0.0, 0.0,   0.84, -0.83, 1.0, 0.0,
            -0.84,  0.83, 0.0, 1.0,   0.84, -0.83, 1.0, 0.0,
             0.84,  0.83, 1.0, 1.0,  -0.84,  0.83, 0.0, 1.0,
        ];
        for (n, v) in quad.iter().enumerate() {
            core::ptr::write_volatile(vb.add(n), v.to_bits());
        }
    }
    let console = draw::TexturedQuad {
        scissor: None,
        class_engine: gr_class_engine,
        target: gpfifo::ClearTarget {
            va: back_va,
            pitch: sc_pitch,
            height: sc_h,
        },
        width: sc_w,
        height: sc_h,
        zero_va,
        vertex_buffer_va: vb_va,
        vs_va: qv_va,
        vs_registers: crate::shaders::QUAD_VERTEX_REGISTERS,
        vs_prefetch: crate::shaders::prefetch(
            crate::shaders::QUAD_VERTEX.len()),
        fs_va: qf_va,
        fs_registers: crate::shaders::QUAD_FRAGMENT_REGISTERS,
        fs_prefetch: crate::shaders::prefetch(
            crate::shaders::QUAD_FRAGMENT.len()),
        tic_pool_va: tex_va + 0x40000,
        tsc_pool_va: tex_va + 0x40100,
        descriptor_va: tex_va + 0x40380,
        descriptor_slot: crate::shaders::QUAD_TEXTURE_SLOT,
        tic_limit: 2,
        blend: draw::Blend::Off,
        vertices: 6,
        semaphore_va: sem_va,
        payload: 0xde57_0003,
    };
    let words = draw::textured(&console);
    if submit_on_the_channel(card, memory, usermode, token, &words,
                             shared_page::DRAW_PUSH_AT, sem, 0xde57_0003,
                             "the console window", false).is_none() {
        return false;
    }

    // Present, quietly - a print now would scroll the very console
    // the frame just captured.
    let present = gpfifo::ce_blit(ce, back_va, sc_va, sc_pitch, sc_h,
                                  sem_va, 0xde57_0004);
    if submit_on_the_channel(card, memory, usermode, token, &present,
                             shared_page::SCANOUT_DRAW_PUSH_AT, sem,
                             0xde57_0004, "the desktop present", true)
        .is_none()
    {
        return false;
    }

    // Evidence before narration: probe the glass, then let it hang
    // on screen before the verdicts scroll in.
    let corner = crate::gsp::regs::pramin::read(card, 16 * sc_pitch as u64
                                                + 16 * 4);
    let border = crate::gsp::regs::pramin::read(
        card, 115 * sc_pitch as u64 + (sc_w as u64 / 2) * 4);
    // The red block, found again through the sampler. The window maps
    // scanout pixel (px, py) to glass pixel (0.08w + 0.84px,
    // 0.085h + 0.83py) - the quad spans x -0.84..0.84, y -0.83..0.83
    // with the full texture across it - so the block's center (320,
    // 160) lands here, in integer hundredths.
    let wx = (8 * sc_w as u64 + 84 * 320) / 100;
    let wy = (85 * sc_h as u64 + 830 * 160) / 1000;
    let through = crate::gsp::regs::pramin::read(
        card, wy * sc_pitch as u64 + wx * 4);
    let shown = crate::time::cycles();
    while crate::time::ms_since(shown) < 5000 {
        core::hint::spin_loop();
    }

    let close = |got: Option<u32>, want: u32| -> bool {
        let Some(got) = got else { return false };
        let d = |a: u32, b: u32, sh: u32| {
            ((a >> sh) & 0xff) as i32 - ((b >> sh) & 0xff) as i32
        };
        d(got, want, 0).abs() <= 3 && d(got, want, 8).abs() <= 3
            && d(got, want, 16).abs() <= 3
    };
    // 0.04/0.06/0.12 and 0.33/0.36/0.42 in UNORM8, and pure red.
    let wallpaper_ok = close(corner, 0xff0a_0f1f);
    let border_ok = close(border, 0xff54_5c6b);
    let window_ok = close(through, 0xffff_0000);
    crate::println!("      wallpaper corner reads {:#010x}, border \
        {:#010x}, the red block through the sampler {:#010x}",
        corner.unwrap_or(0), border.unwrap_or(0), through.unwrap_or(0));
    if wallpaper_ok && border_ok && window_ok {
        crate::println!("      **that was a desktop.** A wallpaper this \
            kernel shaded, a border it placed, and its own console \
            looking back at it from inside a window - red still red \
            through the glass - composed, synced and presented by the \
            machinery of the last two days.");
        true
    } else {
        crate::println!("      the frame presented but the probes \
            disagree - gradient or border arithmetic, the present \
            missed, or the window's swizzle is lying about red again.");
        false
    }
}

/// The first sleep this kernel takes on the card's word.
///
/// Everything the GPU has done so far was waited for by a spinning
/// read: a core held hostage per frame. The non-stalling interrupt is
/// the other half of the semaphore - a release that also raises the
/// engine's vector, a handler that wakes, a thread that sleeps. The
/// firmware's table named the vectors at boot; nothing anywhere says
/// which of them a given channel's releases raise, so every one is
/// armed and the counters say afterwards which fired.
///
/// Two legs, one per engine: a real copy whose launch asks for the
/// non-blocking interrupt, then a clear whose report carries AWAKEN.
/// Both waits arm before they check and sleep after - a wake landing
/// between the two cancels the sleep instead of being lost - and the
/// sleep's own 1 ms backstop turns a wake that never comes into a slow
/// poll. Memory stays the authority; the interrupt is only the alarm
/// clock.
fn a_wake_instead_of_a_wait(card: &crate::nvidia::Card,
                            memory: &ChannelMemory, usermode: u32,
                            token: u32, gr_class_engine: u32,
                            ce_class_engine: Option<u32>) -> bool {
    use core::sync::atomic::Ordering;
    use crate::gsp::gpfifo;

    let (Some(back_va), Some(ce), Some((sc_va, sc_pitch, _, sc_h))) =
        (memory.back, ce_class_engine, memory.scanout)
    else {
        return true;
    };

    // The vectors the table listed. None stashed means the table call
    // never ran - the emulator - or was refused; either way there is
    // nothing to arm and nothing to prove.
    let mut listed: [usize; 16] = [0; 16];
    let mut n = 0;
    for slot in NON_STALL_VECTORS.iter() {
        let v = slot.load(Ordering::SeqCst);
        if v != 0 && n < listed.len() {
            listed[n] = v as usize - 1;
            n += 1;
        }
    }
    if n == 0 {
        return true;
    }
    let vectors = &listed[..n];

    crate::println!("    a wake instead of a wait: {} vector(s) from the \
        table armed; the channel's own are not in the table, so the \
        leaves will be watched for where the pulses really land", n);
    for &v in vectors {
        crate::nvintr::wake_on(v);
        crate::nvintr::arm(v);
    }

    let base = memory.shared.at.as_mut_ptr::<u8>();
    let wait_asleep = |sem_at: u64, payload: u32, began: u64,
                       what: &str| -> Option<(u64, u32)> {
        let mut sleeps = 0u32;
        loop {
            crate::thread::arm(crate::thread::Wait::Gpu);
            let got = unsafe {
                core::ptr::read_volatile(
                    base.add(sem_at as usize) as *const u32)
            };
            if got == payload {
                crate::thread::disarm();
                return Some((crate::time::us_since(began), sleeps));
            }
            if crate::time::ms_since(began) > 3000 {
                crate::thread::disarm();
                crate::println!("      {} never signalled: its semaphore \
                    reads {:#010x} after 3000 ms.", what, got);
                what_the_mmu_faulted_on(card);
                return None;
            }
            crate::thread::sleep();
            sleeps += 1;
        }
    };
    // All eight leaves, raw. A pulse latches in a leaf's status whether
    // or not anything enabled it - delivery is gated, the latch is not -
    // so the tree itself says where an unlisted vector landed.
    let leaves = || -> [u32; 8] {
        let mut s = [0u32; 8];
        for (i, slot) in s.iter_mut().enumerate() {
            *slot = crate::nvintr::peek(crate::nvintr::leaf(i));
        }
        s
    };
    // What newly latched outside anything already owned.
    let fresh = |before: &[u32; 8], after: &[u32; 8]| {
        let mut found: [usize; 8] = [0; 8];
        let mut count = 0;
        for i in 0..8 {
            let mut new = after[i] & !before[i]
                & !crate::nvintr::owned(i);
            while new != 0 && count < found.len() {
                let bit = new.trailing_zeros() as usize;
                new &= new - 1;
                found[count] = i * 32 + bit;
                count += 1;
            }
        }
        (found, count)
    };
    let sem = shared_page::SCANOUT_SEMAPHORE_AT;
    // Everything this phase has armed, so a pulse landing on a vector
    // a previous lesson armed - one vector per runlist would put the
    // clear's on the copy's - is seen in its counter, not missed
    // because the handler consumed the latch.
    let mut watched: [usize; 24] = [0; 24];
    let mut wcount = 0usize;
    for &v in vectors {
        watched[wcount] = v;
        wcount += 1;
    }
    // One engine's lesson, twice: submit awakened work, see where the
    // pulse landed - a fresh latch in an unowned leaf bit, or a count
    // on something already armed - then submit again and sleep for
    // the wake.
    let mut teach = |what: &str, words: &[u32], payload2: u32,
                     words2: &[u32], watched: &mut [usize; 24],
                     wcount: &mut usize| -> Option<bool> {
        let before = leaves();
        let mut counts: [u64; 24] = [0; 24];
        for (i, &v) in watched[..*wcount].iter().enumerate() {
            counts[i] = crate::nvintr::events(v);
        }
        if push_on_the_channel(card, memory, usermode, token, words,
                               shared_page::SCANOUT_DRAW_PUSH_AT, sem,
                               what, true).is_none() {
            return None;
        }
        // The pulse needs the work done; a plain poll serves this
        // discovery pass. Memory, not the tree, decides "done".
        let mut settled = false;
        let began = crate::time::cycles();
        while crate::time::ms_since(began) < 3000 {
            let got = unsafe {
                core::ptr::read_volatile(
                    base.add(sem as usize) as *const u32)
            };
            if got == payload2.wrapping_sub(1) {
                settled = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !settled {
            crate::println!("      {} never signalled its discovery \
                pass.", what);
            return None;
        }
        let (found, count) = fresh(&before, &leaves());
        for &v in &found[..count] {
            crate::println!("      {}: vector {} (leaf {} bit {}) \
                latched - not in the firmware's table. Arming it.",
                what, v, crate::nvintr::leaf_of(v), v % 32);
            crate::nvintr::wake_on(v);
            crate::nvintr::arm(v);
            if *wcount < watched.len() {
                watched[*wcount] = v;
                *wcount += 1;
            }
        }
        for (i, &v) in watched[..*wcount].iter().enumerate() {
            if count > 0 && found[..count].contains(&v) {
                continue;
            }
            let d = crate::nvintr::events(v).saturating_sub(counts[i]);
            if d != 0 {
                crate::println!("      {}: already-armed vector {} \
                    fired {} time(s) during discovery - the pulse is \
                    live and the handler took it.", what, v, d);
            }
        }
        if count == 0
            && watched[..*wcount].iter().enumerate()
                .all(|(i, &v)| crate::nvintr::events(v) == counts[i])
        {
            crate::println!("      {}: nothing latched anywhere and \
                nothing armed fired - the pulse is gated upstream of \
                the tree, at the runlist.", what);
            return Some(false);
        }
        // The proof pass: the same work, slept on.
        for (i, &v) in watched[..*wcount].iter().enumerate() {
            counts[i] = crate::nvintr::events(v);
        }
        let began = push_on_the_channel(
            card, memory, usermode, token, words2,
            shared_page::SCANOUT_DRAW_PUSH_AT, sem, what, true)?;
        let (us, sleeps) = wait_asleep(sem, payload2, began, what)?;
        let mut fired = 0u64;
        for (i, &v) in watched[..*wcount].iter().enumerate() {
            let d = crate::nvintr::events(v).saturating_sub(counts[i]);
            if d != 0 {
                crate::println!("      {}: vector {} fired {} time(s); \
                    {} us from doorbell to the word, {} sleep(s)",
                    what, v, d, us, sleeps);
                fired += d;
            }
        }
        if fired == 0 {
            crate::println!("      {}: nothing fired on the slept pass \
                - served by the backstop in {} us.", what, us);
        }
        Some(fired != 0)
    };

    // The copy engine: a real copy, scanout to back buffer, nothing
    // the eye can see. Then graphics: a corner clear, report flagged.
    let copy1 = gpfifo::ce_blit_awaken(
        ce, sc_va, back_va, sc_pitch, sc_h,
        memory.shared_va + sem, 0xa3a3_0000);
    let copy2 = gpfifo::ce_blit_awaken(
        ce, sc_va, back_va, sc_pitch, sc_h,
        memory.shared_va + sem, 0xa3a3_0001);
    let Some(ce_woke) = teach("the copy", &copy1, 0xa3a3_0001, &copy2,
                              &mut watched, &mut wcount)
    else {
        return false;
    };
    let target = gpfifo::ClearTarget {
        va: back_va,
        pitch: sc_pitch,
        height: sc_h,
    };
    let clear1 = gpfifo::gr_clear_awaken(
        gr_class_engine, &target, (0, 0, 64, 64), [0, 0, 0, 0x3f80_0000],
        memory.shared_va + sem, 0xa3a3_0002);
    let clear2 = gpfifo::gr_clear_awaken(
        gr_class_engine, &target, (0, 0, 64, 64), [0, 0, 0, 0x3f80_0000],
        memory.shared_va + sem, 0xa3a3_0003);
    let Some(gr_woke) = teach("the clear", &clear1, 0xa3a3_0003, &clear2,
                              &mut watched, &mut wcount)
    else {
        return false;
    };

    if ce_woke || gr_woke {
        crate::println!("      **the card can wake this kernel.** A \
            release that interrupts, a handler that wakes, a thread \
            that slept instead of spinning - a compositor no longer \
            has to hold a core to hold a frame.");
        true
    } else {
        crate::println!("      the waits all completed and no interrupt \
            came: the non-stall pulses never reach the tree, and the \
            gate to open is at the runlist's own registers. That is \
            the next thing to learn.");
        false
    }
}

/// The pointer, drawn: a classic arrow, 12 by 18 cells in a 16 by 24
/// R,G,B,A image, black outline around a white fill, transparent
/// elsewhere. The sampler scales it on the way to the glass, so the
/// image stays one size and the pointer can be any.
pub(crate) fn arrow_pixels() -> [u8; 16 * 24 * 4] {
    const ROWS: [&[u8; 12]; 18] = [
        b"#           ",
        b"##          ",
        b"#.#         ",
        b"#..#        ",
        b"#...#       ",
        b"#....#      ",
        b"#.....#     ",
        b"#......#    ",
        b"#.......#   ",
        b"#........#  ",
        b"#.....##### ",
        b"#..#..#     ",
        b"#.# #..#    ",
        b"##  #..#    ",
        b"#    #..#   ",
        b"     #..#   ",
        b"      ##    ",
        b"            ",
    ];
    let mut out = [0u8; 16 * 24 * 4];
    for (y, row) in ROWS.iter().enumerate() {
        for (x, cell) in row.iter().enumerate() {
            let at = y * 64 + x * 4;
            match cell {
                b'#' => out[at..at + 4].copy_from_slice(&[0, 0, 0, 255]),
                b'.' => out[at..at + 4]
                    .copy_from_slice(&[255, 255, 255, 255]),
                _ => {}
            }
        }
    }
    out
}

/// How a desktop rig build came out.
enum RigBuild {
    /// A piece of equipment is missing - no scanout, no console, no
    /// staging surface. Not a failure: the machine simply is not one
    /// that can hold a desktop, and the caller moves on politely.
    Missing,
    /// The equipment is there but setting it up failed - a PRAMIN
    /// write refused, a push outgrew its slice. A real failure.
    Broken,
    Ready(Rig),
}

/// The desktop's standing equipment.
///
/// One copy of the truth about how a desktop frame is made, shared by
/// the ten-second phase and the resident compositor: the window's TIC,
/// the pointer's image, the standing geometry, the three built push
/// streams, and the fire that submits them with the ring wrapped by
/// hand. Everything in here is plain numbers and built words - the
/// buffers they point into are owned by `ChannelMemory`, which outlives
/// the rig wherever the rig goes.
struct Rig {
    card: crate::nvidia::Card,
    shared_va: u64,
    base: *mut u8,
    push2: *mut u8,
    push3: *mut u8,
    push4: *mut u8,
    userd: *mut u8,
    usermode: u32,
    token: u32,
    sc_va: u64,
    sc_pitch: u32,
    sc_w: u32,
    sc_h: u32,
    con_va: u64,
    /// The surfaces' width in pixels, which is NOT the pitch divided
    /// by four: this panel's stride is 4096 pixels for a 2560-pixel
    /// picture, and texture coordinates are normalised against the
    /// width the TIC names. Inferring one from the other showed each
    /// pane the leftmost 1344 pixels of its own text, magnified, and
    /// looked for all the world like a wrap that did not happen.
    con_w: u32,
    con_h: u32,
    con_pitch: u32,
    staging_va: u64,
    back_va: u64,
    ce: u32,
    mouse: bool,
    push_a: Vec<u32>,
    push_b: Vec<u32>,
    present: Vec<u32>,
    a_stage_payload_at: usize,
    a_acquire_payload_at: usize,
    a_payload_at: usize,
    b_payload_at: usize,
    present_payloads: [usize; 2],
    /// What the per-frame pane streams need that only build knew:
    /// the shaders' addresses and the texture page.
    cv_va: u64,
    cf_va: u64,
    qv_va: u64,
    qf_va: u64,
    tex_va: u64,
    tic_limit: u32,
    gr: u32,
    /// Whether an image rode in - the background stream draws it or
    /// the gradient accordingly.
    wallpapered: bool,
    /// Per extra session: the descriptor handle's offset in the
    /// texture page, and the (canvas, staging) pair the copy engine
    /// moves each composed frame the session is visible.
    session_desc: [Option<u64>; crate::terminal::EXTRA],
    session_blit: [Option<(u64, u64)>; crate::terminal::EXTRA],
    /// And the same pair for win32 window surfaces.
    win_desc: [Option<u64>; crate::window::SURFACES],
    win_blit: [Option<(u64, u64)>; crate::window::SURFACES],
    /// The title strips' descriptor handles.
    label_desc: [Option<u64>; LABELS],
    /// The rounded corners' atlas handle.
    corner_desc: Option<u64>,
    head: Option<u64>,
    cx: i32,
    cy: i32,
    /// Which of the two screens is on the glass and what the other lacks;
    /// `back_va` is where that other is seen.
    turns: crate::redraw::Turns,
    /// The blank that `wait_vblank_*` would see may be long over.
    blank_is_old: bool,
    /// The part of the back buffer the streams being built may touch
    /// (x, y, width, height); None, all of it.
    clip: Option<[u32; 4]>,
}

// The raw pointers are into DMA buffers that `ChannelMemory` owns and
// that live for as long as the channel does; a rig crosses to the
// compositor's thread only together with the memory it points into,
// and exactly one thread drives a rig at a time.
unsafe impl Send for Rig {}

impl Rig {
    fn build(card: &crate::nvidia::Card, memory: &ChannelMemory,
             usermode: u32, token: u32, gr_class_engine: u32,
             ce_class_engine: Option<u32>, mouse: bool) -> RigBuild {
        use crate::gsp::gpfifo::{self, draw, tex};
        use crate::gsp::regs::vblank;

        let (Some(back_va), Some(ce), Some((cv_va, cf_va)),
             Some((qv_va, qf_va)), Some((tex_phys, tex_va)),
             Some((sc_va, sc_pitch, sc_w, sc_h)),
             Some((con_va, con_w, con_h, con_pitch)), Some(staging_va)) =
            (memory.back, ce_class_engine, memory.col_shaders,
             memory.quad_shaders, memory.texture, memory.scanout,
             memory.console, memory.staging)
        else {
            return RigBuild::Missing;
        };

        // Where each texture's header and its one-word handle go is
        // `deskplan::texture`'s to say: a pool of the desktop's own, with
        // room for every window's surface and every title strip.
        use crate::deskplan::texture::{self, tic, tic_at};

        // The window's TIC and its one-word handle. It
        // names the staging surface the copy engine fills from the
        // shadow each frame - video memory, where the sampler is at
        // home. The bytes run B,G,R,A like the scanout's, so the
        // swapped sources.
        let con_tic = tex::tic_2d_linear_bgra(staging_va, con_w, con_h,
                                              con_pitch);
        let mut entry = [0u8; 32];
        for (n, w) in con_tic.iter().enumerate() {
            entry[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        if !crate::gsp::regs::pramin::write(card, tex_phys + tic_at(tic::CONSOLE),
                                            &entry)
            || !crate::gsp::regs::pramin::write(card, tex_phys + desc::CONSOLE,
                                                &tic::CONSOLE.to_le_bytes())
        {
            return RigBuild::Broken;
        }

        // The pointer rides only if a mouse is up. Its image, TIC and
        // handle are written here rather than assumed from an earlier
        // phase, so every rig stands alone.
        if mouse {
            let arrow = arrow_pixels();
            let atic = tex::tic_2d_linear(tex_va + texture::ARROW_AT, 16, 24, 64);
            let mut e2 = [0u8; 32];
            for (n, w) in atic.iter().enumerate() {
                e2[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            if !crate::gsp::regs::pramin::write(card, tex_phys + texture::ARROW_AT,
                                                &arrow)
                || !crate::gsp::regs::pramin::write(card,
                                                    tex_phys + tic_at(tic::CURSOR), &e2)
                || !crate::gsp::regs::pramin::write(card,
                                                    tex_phys + desc::CURSOR,
                                                    &tic::CURSOR.to_le_bytes())
            {
                return RigBuild::Broken;
            }
        }

        // The sampler's TSC, slot 0, which every textured draw in
        // the desktop names. The textured-quad phase used to write
        // it; a lean boot skips that phase, so the rig carries its
        // own - idempotent when both run.
        // At 0x40200 rather than the museum's 0x40100: the TIC pool
        // grew to sixteen entries (0x40000..0x40200) when win32
        // window surfaces arrived, and the sampler state moved past
        // its end. It is there still; the desktop's TIC pool has since
        // gone to a page of its own, where it has room for a header
        // for every window and every title. The full-ladder phases
        // keep their own geometry at the old offsets and run before
        // this build rewrites things.
        {
            let tsc = tex::tsc_nearest_clamp();
            let mut e = [0u8; 32];
            for (n, w) in tsc.iter().enumerate() {
                e[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            if !crate::gsp::regs::pramin::write(card,
                                                tex_phys + texture::TSC_AT, &e)
            {
                return RigBuild::Broken;
            }
        }

        // The sessions' TICs and their handle
        // words: each names a session's staging surface, same shape
        // as the console's.
        let mut session_desc: [Option<u64>; crate::terminal::EXTRA] =
            [None; crate::terminal::EXTRA];
        let mut session_blit: [Option<(u64, u64)>;
                               crate::terminal::EXTRA] =
            [None; crate::terminal::EXTRA];
        for (i, slot) in memory.sessions.iter().enumerate() {
            let Some((canvas_va, stage_va)) = *slot else { continue };
            let stic = tex::tic_2d_linear_bgra(stage_va, sc_w, sc_h,
                                               con_pitch);
            let mut e = [0u8; 32];
            for (n, w) in stic.iter().enumerate() {
                e[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            let entry_at = tex_phys + tic_at(tic::session(i));
            let handle_at = tex_phys + desc::session(i);
            if !crate::gsp::regs::pramin::write(card, entry_at, &e)
                || !crate::gsp::regs::pramin::write(
                    card, handle_at, &tic::session(i).to_le_bytes())
            {
                return RigBuild::Broken;
            }
            session_desc[i] = Some(desc::session(i));
            session_blit[i] = Some((canvas_va, stage_va));
        }

        // The win32 windows' TICs, one for each surface that was
        // carved, and their handles.
        let mut win_desc: [Option<u64>; crate::window::SURFACES] =
            [None; crate::window::SURFACES];
        let mut win_blit: [Option<(u64, u64)>; crate::window::SURFACES] =
            [None; crate::window::SURFACES];
        for (i, slot) in memory.win_surfaces.iter().enumerate() {
            let Some((pages_va, stage_va)) = *slot else { continue };
            let wtic = tex::tic_2d_linear_bgra(stage_va, sc_w, sc_h,
                                               con_pitch);
            let mut e = [0u8; 32];
            for (n, w) in wtic.iter().enumerate() {
                e[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            let entry_at = tex_phys + tic_at(tic::window(i));
            let handle_at = tex_phys + desc::window(i);
            if !crate::gsp::regs::pramin::write(card, entry_at, &e)
                || !crate::gsp::regs::pramin::write(
                    card, handle_at, &tic::window(i).to_le_bytes())
            {
                return RigBuild::Broken;
            }
            win_desc[i] = Some(desc::window(i));
            win_blit[i] = Some((pages_va, stage_va));
        }

        // The corner atlas, behind the last title strip: two antialiased
        // quarter discs, focused and not, with the chrome's own
        // translucency already in their alpha. BGRA like everything
        // else this compositor samples.
        let mut corner_desc: Option<u64> = None;
        if let Some((label_phys, label_va)) = memory.labels {
            let at = label_phys + LABELS as u64 * LABEL_BYTES;
            let va = label_va + LABELS as u64 * LABEL_BYTES;
            let px = crate::screen::corner_pixels(
                [[0.78, 0.34, 0.04], [0.21, 0.18, 0.15]],
                CHROME_ALPHA);
            let ctic = tex::tic_2d_linear_bgra(va, 24, 12, 96);
            let mut e = [0u8; 32];
            for (n, w) in ctic.iter().enumerate() {
                e[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            if !crate::gsp::regs::pramin::write(card, at, &px)
                || !crate::gsp::regs::pramin::write(
                    card, tex_phys + tic_at(tic::CORNER), &e)
                || !crate::gsp::regs::pramin::write(
                    card, tex_phys + desc::CORNER,
                    &tic::CORNER.to_le_bytes())
            {
                return RigBuild::Broken;
            }
            corner_desc = Some(desc::CORNER);
        }

        // The title labels: a strip for each thing a pane can show -
        // the console, each session, each window surface, in the order
        // `deskplan::label_of` gives them - rendered by the console's
        // own font and uploaded once. The text never changes, so
        // neither do these.
        let mut label_desc: [Option<u64>; LABELS] = [None; LABELS];
        if let Some((label_phys, label_va)) = memory.labels {
            for i in 0..LABELS {
                let name = match i {
                    0 => alloc::string::String::from("muninn"),
                    n if n <= crate::terminal::EXTRA => alloc::format!("session {}", n),
                    n => alloc::format!("window {}", n - 1 - crate::terminal::EXTRA),
                };
                let px = crate::screen::label_pixels(&name);
                let at = label_phys + i as u64 * LABEL_BYTES;
                if !crate::gsp::regs::pramin::write(card, at, &px) {
                    return RigBuild::Broken;
                }
                let ltic = tex::tic_2d_linear(
                    label_va + i as u64 * LABEL_BYTES, 512, 20, 2048);
                let mut e = [0u8; 32];
                for (n, w) in ltic.iter().enumerate() {
                    e[n * 4..n * 4 + 4]
                        .copy_from_slice(&w.to_le_bytes());
                }
                let entry_at = tex_phys + tic_at(tic::label(i));
                let handle_at = tex_phys + desc::label(i);
                if !crate::gsp::regs::pramin::write(card, entry_at, &e)
                    || !crate::gsp::regs::pramin::write(
                        card, handle_at,
                        &tic::label(i).to_le_bytes())
                {
                    return RigBuild::Broken;
                }
                label_desc[i] = Some(desc::label(i));
            }
        }

        // The wallpaper's TIC, naming the video-memory
        // copy the build makes below. Panel-sized, so the sampler
        // reads it texel for pixel; BGRA like everything scanned out.
        if let Some((_, vram_va, _)) = memory.wallpaper {
            let wtic = tex::tic_2d_linear_bgra(vram_va, sc_w, sc_h,
                                               sc_w * 4);
            let mut e3 = [0u8; 32];
            for (n, w) in wtic.iter().enumerate() {
                e3[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            if !crate::gsp::regs::pramin::write(card,
                                                tex_phys + tic_at(tic::WALLPAPER), &e3)
                || !crate::gsp::regs::pramin::write(card,
                                                    tex_phys + desc::WALLPAPER,
                                                    &tic::WALLPAPER.to_le_bytes())
            {
                return RigBuild::Broken;
            }
        }

        // The standing geometry: wallpaper, border, window. Only the
        // cursor's vertices move after this.
        let base = memory.shared.at.as_mut_ptr::<u8>();
        let write_floats = |at: u64, floats: &[f32]| unsafe {
            let p = base.add(at as usize) as *mut u32;
            for (n, v) in floats.iter().enumerate() {
                core::ptr::write_volatile(p.add(n), v.to_bits());
            }
        };
        const TOP: [f32; 3] = [0.04, 0.06, 0.12];
        const BOT: [f32; 3] = [0.08, 0.06, 0.04];
        write_floats(shared_page::VERTEX4_AT, &[
            -1.0, -1.0, TOP[0], TOP[1], TOP[2],
             1.0, -1.0, TOP[0], TOP[1], TOP[2],
            -1.0,  1.0, BOT[0], BOT[1], BOT[2],
             1.0, -1.0, TOP[0], TOP[1], TOP[2],
             1.0,  1.0, BOT[0], BOT[1], BOT[2],
            -1.0,  1.0, BOT[0], BOT[1], BOT[2],
        ]);
        const SLATE: [f32; 3] = [0.33, 0.36, 0.42];
        write_floats(shared_page::VERTEX5_AT, &[
            -0.86, -0.85, SLATE[0], SLATE[1], SLATE[2],
             0.86, -0.85, SLATE[0], SLATE[1], SLATE[2],
            -0.86,  0.85, SLATE[0], SLATE[1], SLATE[2],
             0.86, -0.85, SLATE[0], SLATE[1], SLATE[2],
             0.86,  0.85, SLATE[0], SLATE[1], SLATE[2],
            -0.86,  0.85, SLATE[0], SLATE[1], SLATE[2],
        ]);
        write_floats(shared_page::VERTEX3_AT, &[
            -0.84, -0.83, 0.0, 0.0,   0.84, -0.83, 1.0, 0.0,
            -0.84,  0.83, 0.0, 1.0,   0.84, -0.83, 1.0, 0.0,
             0.84,  0.83, 1.0, 1.0,  -0.84,  0.83, 0.0, 1.0,
        ]);
        write_floats(shared_page::VERTEX6_AT, &[
            -1.0, -1.0, 0.0, 0.0,   1.0, -1.0, 1.0, 0.0,
            -1.0,  1.0, 0.0, 1.0,   1.0, -1.0, 1.0, 0.0,
             1.0,  1.0, 1.0, 1.0,  -1.0,  1.0, 0.0, 1.0,
        ]);

        // The draws, built once. The wallpaper and border fill push A,
        // the window and pointer push B; the last stream of each
        // reports, the earlier one writes a harmless zero to the same
        // word first.
        let col = |vb_at: u64| draw::ColouredQuad {
            scissor: None,
            class_engine: gr_class_engine,
            target: gpfifo::ClearTarget {
                va: back_va,
                pitch: sc_pitch,
                height: sc_h,
            },
            width: sc_w,
            height: sc_h,
            zero_va: memory.shared_va + shared_page::ZERO_AT,
            vertex_buffer_va: memory.shared_va + vb_at,
            vs_va: cv_va,
            vs_registers: crate::shaders::COL_VERTEX_REGISTERS,
            vs_prefetch: crate::shaders::prefetch(
                crate::shaders::COL_VERTEX.len()),
            fs_va: cf_va,
            fs_registers: crate::shaders::COL_FRAGMENT_REGISTERS,
            fs_prefetch: crate::shaders::prefetch(
                crate::shaders::COL_FRAGMENT.len()),
            blend: draw::Blend::Off,
        vertices: 6,
            semaphore_va: memory.shared_va
                + shared_page::DRAW_SEMAPHORE_AT,
            payload: 0,
        };
        // The highest header the pool holds, whichever of them were
        // written: a draw names only what was.
        let tic_limit = tic::MOST;
        let texq = |vb_at: u64, desc_off: u64,
                    blend: draw::Blend, sem_at: u64| {
            draw::TexturedQuad {
                scissor: None,
                class_engine: gr_class_engine,
                target: gpfifo::ClearTarget {
                    va: back_va,
                    pitch: sc_pitch,
                    height: sc_h,
                },
                width: sc_w,
                height: sc_h,
                zero_va: memory.shared_va + shared_page::ZERO_AT,
                vertex_buffer_va: memory.shared_va + vb_at,
                vs_va: qv_va,
                vs_registers: crate::shaders::QUAD_VERTEX_REGISTERS,
                vs_prefetch: crate::shaders::prefetch(
                    crate::shaders::QUAD_VERTEX.len()),
                fs_va: qf_va,
                fs_registers: crate::shaders::QUAD_FRAGMENT_REGISTERS,
                fs_prefetch: crate::shaders::prefetch(
                    crate::shaders::QUAD_FRAGMENT.len()),
                tic_pool_va: tex_va + texture::TIC_POOL_AT,
                tsc_pool_va: tex_va + texture::TSC_AT,
                descriptor_va: tex_va + desc_off,
                descriptor_slot: crate::shaders::QUAD_TEXTURE_SLOT,
                tic_limit,
                blend,
                vertices: 6,
                semaphore_va: memory.shared_va + sem_at,
                payload: 0,
            }
        };
        // Push A opens with the staging copy - shadow to video memory -
        // and a host acquire that holds the channel until the copy's
        // release lands, so the draws behind it sample a finished frame
        // of console. Then the wallpaper and the border.
        let mut push_a = gpfifo::ce_blit(
            ce, con_va, staging_va, con_pitch, con_h,
            memory.shared_va + shared_page::CLEAR_SEMAPHORE_AT, 0)
            .to_vec();
        let a_stage_payload_at = 14;
        push_a.extend_from_slice(&gpfifo::acquire(
            memory.shared_va + shared_page::CLEAR_SEMAPHORE_AT, 0));
        let a_acquire_payload_at = 17 + 3;
        if memory.wallpaper.is_some() {
            push_a.extend_from_slice(&draw::textured(
                &texq(shared_page::VERTEX6_AT, desc::WALLPAPER,
                      draw::Blend::Off,
                      shared_page::DRAW_SEMAPHORE_AT)));
        } else {
            push_a.extend_from_slice(&draw::coloured(
                &col(shared_page::VERTEX4_AT)));
        }
        push_a.extend_from_slice(&draw::coloured(
            &col(shared_page::VERTEX5_AT)));
        let a_payload_at = push_a.len() - 2;
        let mut push_b = draw::textured(&texq(
            shared_page::VERTEX3_AT, desc::CONSOLE, draw::Blend::Off,
            shared_page::SCANOUT_DRAW_SEMAPHORE_AT)).to_vec();
        if mouse {
            push_b.extend_from_slice(&draw::textured(
                &texq(shared_page::VERTEX2_AT, desc::CURSOR,
                      draw::Blend::Alpha,
                      shared_page::SCANOUT_DRAW_SEMAPHORE_AT)));
        }
        let b_payload_at = push_b.len() - 2;
        let mut present = gpfifo::acquire(
            memory.shared_va + shared_page::SCANOUT_DRAW_SEMAPHORE_AT, 0)
            .to_vec();
        present.extend_from_slice(&gpfifo::ce_blit(
            ce, back_va, sc_va, sc_pitch, sc_h,
            memory.shared_va + shared_page::DANCE_SEMAPHORE_AT, 0));
        let present_payloads = [3usize, 6 + 14];
        if push_a.len() * 4 > 2048 || push_b.len() * 4 > 2048
            || present.len() * 4 > 256
        {
            crate::println!("      a push outgrew its slice; the desktop \
                stays a sketch.");
            return RigBuild::Broken;
        }

        // The panel's own pace, found the way the dance finds it.
        let mut head = None;
        'heads: for h in 0..4u64 {
            vblank::arm(card, h);
            let waited = crate::time::cycles();
            while crate::time::ms_since(waited) < 40 {
                if vblank::pulse(card, h) {
                    head = Some(h);
                    break 'heads;
                }
                core::hint::spin_loop();
            }
        }
        // And how fast it is: twelve blanks timed from the edge just
        // seen, which is the refresh rate a program asking about the
        // display is told (EnumDisplaySettings, DXGI's modes). Measured
        // because nothing else here knows it - the firmware's mode has
        // no timing - and a guessed 60 is wrong for this laptop's
        // panel. Left at zero, "not known", if a blank goes missing.
        if let Some(h) = head {
            const BLANKS: u64 = 12;
            let began = crate::time::cycles();
            let mut seen = 0;
            while seen < BLANKS && crate::time::ms_since(began) < 500 {
                if vblank::pulse(card, h) {
                    seen += 1;
                }
                core::hint::spin_loop();
            }
            let us = crate::time::us_since(began).max(1);
            if seen == BLANKS {
                let mhz = (BLANKS * 1_000_000_000 / us) as u32;
                crate::screen::REFRESH_MHZ.store(mhz, core::sync::atomic::Ordering::Release);
                crate::println!("      head {}'s blank: {} in {} us, so the panel \
                    refreshes at {}.{:03} Hz", h, BLANKS, us, mhz / 1000, mhz % 1000);
            }
        }

        let rig = Rig {
            card: crate::nvidia::Card { regs: card.regs,
                                        boot0: card.boot0 },
            shared_va: memory.shared_va,
            base,
            push2: memory.push2.at.as_mut_ptr::<u8>(),
            push3: memory.push3.at.as_mut_ptr::<u8>(),
            push4: memory.push4.at.as_mut_ptr::<u8>(),
            userd: memory.userd.at.as_mut_ptr::<u8>(),
            usermode,
            token,
            sc_va, sc_pitch, sc_w, sc_h,
            con_va, con_w, con_h, con_pitch,
            staging_va,
            back_va,
            ce,
            mouse,
            push_a, push_b, present,
            a_stage_payload_at, a_acquire_payload_at, a_payload_at,
            b_payload_at, present_payloads,
            cv_va, cf_va, qv_va, qf_va, tex_va, tic_limit,
            gr: gr_class_engine,
            wallpapered: memory.wallpaper.is_some(),
            session_desc,
            session_blit,
            win_desc,
            win_blit,
            label_desc,
            corner_desc,
            head,
            cx: sc_w as i32 / 2,
            cy: sc_h as i32 / 2,
            turns: crate::redraw::Turns::new(),
            blank_is_old: false,
            clip: None,
        };

        // The wallpaper's one staging copy: fifteen megabytes of
        // picture across the bus, once, and the sampler never reaches
        // into host memory for it again. The witnesses learn which
        // corner colour to expect from the same breath.
        use core::sync::atomic::Ordering;
        if let Some((file_va, vram_va, corner)) = memory.wallpaper {
            let up = gpfifo::ce_blit(
                ce, file_va, vram_va, sc_w * 4, sc_h,
                memory.shared_va + shared_page::CLEAR_SEMAPHORE_AT,
                0xd1a6_0003);
            if !rig.fire(&up, shared_page::PUSH_AT,
                         shared_page::CLEAR_SEMAPHORE_AT, 0xd1a6_0003) {
                crate::println!("      the wallpaper would not copy \
                    into the card. Asking the MMU:");
                what_the_mmu_faulted_on(card);
                return RigBuild::Broken;
            }
            DESKTOP_CORNER.store(corner, Ordering::Release);
        } else {
            DESKTOP_CORNER.store(0xff0a_0f1f, Ordering::Release);
        }

        RigBuild::Ready(rig)
    }

    /// Which page an offset in the channel's shared span lives in.
    /// One map in the card's view, four allocations in ours.
    fn page_at(&self, at: u64) -> (*mut u8, usize) {
        if at < 4096 {
            (self.base, at as usize)
        } else if at < shared_page::PANE_PUSH_AT {
            (self.push2, at as usize - 4096)
        } else if at < shared_page::PANE_VERTS_AT {
            (self.push3, (at - shared_page::PANE_PUSH_AT) as usize)
        } else {
            (self.push4, (at - shared_page::PANE_VERTS_AT) as usize)
        }
    }

    /// Floats into the shared span, for geometry that moves.
    fn write_floats(&self, at: u64, floats: &[f32]) {
        let (page, off) = self.page_at(at);
        unsafe {
            let p = page.add(off) as *mut u32;
            for (n, v) in floats.iter().enumerate() {
                core::ptr::write_volatile(p.add(n), v.to_bits());
            }
        }
    }

    /// A pane's geometry into its vertex slot.
    ///
    /// Six chrome quads - the title's rounded top strip and body, the
    /// accent seam, and three border bands that leave the content's
    /// rectangle empty - then two corner quads, the content, and the
    /// label. The borders are bands rather than one quad behind
    /// everything because the content is translucent now: a frame
    /// under it would be a second veil, and the wallpaper would stop
    /// showing through.
    fn pane_verts(&self, at: u64, p: &Pane, focused: bool,
                  bottom_px: i32) {
        const R: i32 = 12;
        let nx = |px: i32| px as f32 / self.sc_w as f32 * 2.0 - 1.0;
        let ny = |py: i32| py as f32 / self.sc_h as f32 * 2.0 - 1.0;
        let (frame, title, accent) = if focused {
            ([0.14f32, 0.11, 0.08],
             [0.78f32, 0.34, 0.04],
             [0.98f32, 0.52, 0.10])
        } else {
            ([0.09f32, 0.08, 0.07],
             [0.21f32, 0.18, 0.15],
             [0.30f32, 0.17, 0.10])
        };
        // The six chrome quads, back to back, so one draw carries
        // the whole frame.
        let mut bands: [(i32, i32, i32, i32, [f32; 3]); 6] = [
            // the title's top strip, short by a radius at each end
            (p.x - 6 + R, p.y - PANE_TITLE, p.x + p.w + 6 - R,
             p.y - PANE_TITLE + R, title),
            // the title's body
            (p.x - 6, p.y - PANE_TITLE + R, p.x + p.w + 6, p.y - 4,
             title),
            // the accent seam
            (p.x - 6, p.y - 4, p.x + p.w + 6, p.y, accent),
            // and three border bands around the content
            (p.x - 6, p.y, p.x, p.y + p.h + 6, frame),
            (p.x + p.w, p.y, p.x + p.w + 6, p.y + p.h + 6, frame),
            (p.x, p.y + p.h, p.x + p.w, p.y + p.h + 6, frame),
        ];
        // A window with no frame: the same quads with nothing in them,
        // so the draw that carries a frame carries none.
        if p.bare {
            for b in bands.iter_mut() {
                *b = (p.x, p.y, p.x, p.y, b.4);
            }
        }
        for (n, (x0, y0, x1, y1, c)) in bands.iter().enumerate() {
            let (x0, y0) = (nx(*x0), ny(*y0));
            let (x1, y1) = (nx(*x1), ny(*y1));
            self.write_floats(
                at + shared_page::PANE_CHROME + n as u64 * 120, &[
                x0, y0, c[0], c[1], c[2],
                x1, y0, c[0], c[1], c[2],
                x0, y1, c[0], c[1], c[2],
                x1, y0, c[0], c[1], c[2],
                x1, y1, c[0], c[1], c[2],
                x0, y1, c[0], c[1], c[2],
            ]);
        }
        // The two top corners, from the atlas: cell 0 focused, cell 1
        // not, and the right-hand corner mirrors u to turn the arc
        // around. Only the top two - the bottom border is six pixels
        // thick and a twelve-pixel radius has nowhere to live there.
        let cell = if focused { 0.0f32 } else { 0.5 };
        let corners: [(i32, i32, f32, f32); 2] = [
            (p.x - 6, p.y - PANE_TITLE, cell, cell + 0.5),
            (p.x + p.w + 6 - R, p.y - PANE_TITLE, cell + 0.5, cell),
        ];
        for (n, (x, y, u0, u1)) in corners.iter().enumerate() {
            let r = if p.bare { 0 } else { R };
            let (x0, y0) = (nx(*x), ny(*y));
            let (x1, y1) = (nx(*x + r), ny(*y + r));
            self.write_floats(
                at + shared_page::PANE_CORNERS + n as u64 * 96, &[
                x0, y0, *u0, 0.0,  x1, y0, *u1, 0.0,
                x0, y1, *u0, 1.0,
                x1, y0, *u1, 0.0,  x1, y1, *u1, 1.0,
                x0, y1, *u0, 1.0,
            ]);
        }
        // The label, left-aligned in the strip and clipped to it.
        let lw = if p.bare { 0 } else { (p.w - 44).clamp(0, 512) };
        let (lx0, ly0) = (nx(p.x + 10), ny(p.y - PANE_TITLE + 2));
        let (lx1, ly1) = (nx(p.x + 10 + lw), ny(p.y - 2));
        let lu = lw as f32 / 512.0;
        self.write_floats(at + shared_page::PANE_LABEL, &[
            lx0, ly0, 0.0, 0.0,  lx1, ly0, lu, 0.0,  lx0, ly1, 0.0, 1.0,
            lx1, ly0, lu, 0.0,  lx1, ly1, lu, 1.0,  lx0, ly1, 0.0, 1.0,
        ]);
        // The close box: a red square at the right end of the strip,
        // brighter on the focused pane.
        {
            let (bx0, by0, bx1, by1) = if p.bare { (p.x, p.y, p.x, p.y) } else { close_box(p) };
            let c = if focused { [0.80f32, 0.20, 0.22] } else { [0.40f32, 0.16, 0.16] };
            let (x0, y0, x1, y1) = (nx(bx0), ny(by0), nx(bx1), ny(by1));
            self.write_floats(at + shared_page::PANE_CLOSE, &[
                x0, y0, c[0], c[1], c[2],
                x1, y0, c[0], c[1], c[2],
                x0, y1, c[0], c[1], c[2],
                x1, y0, c[0], c[1], c[2],
                x1, y1, c[0], c[1], c[2],
                x0, y1, c[0], c[1], c[2],
            ]);
        }
        // Texel for pixel, not stretched: the pane is a crop of its
        // surface, anchored to the cursor - a fresh canvas shows its
        // top, where the prompt is; a scrolled one tracks the text.
        let (x0, y0) = (nx(p.x), ny(p.y));
        let (x1, y1) = (nx(p.x + p.w), ny(p.y + p.h));
        let con_w = self.con_w as f32;
        let con_h = self.con_h as f32;
        // A pane taller than the surface starts at its top.
        let bottom = bottom_px.clamp(p.h, (self.con_h as i32).max(p.h)) as f32;
        let u1 = (p.w as f32 / con_w).min(1.0);
        let v1 = bottom / con_h;
        let v0 = (bottom - p.h as f32) / con_h;
        self.write_floats(at + shared_page::PANE_CONTENT, &[
            x0, y0, 0.0, v0,  x1, y0, u1, v0,  x0, y1, 0.0, v1,
            x1, y0, u1, v0,  x1, y1, u1, v1,  x0, y1, 0.0, v1,
        ]);
    }

    /// One staging copy's stream: a session's canvas - or the
    /// console's shadow - into its video-memory surface.
    /// A rectangle of a surface into its staging: `line_bytes` of each
    /// of `lines` rows, at the console's pitch, which every surface
    /// shares.
    fn blit_rect(&self, src: u64, dst: u64, line_bytes: u32, lines: u32,
                 payload: u32) -> Vec<u32> {
        crate::gsp::gpfifo::ce_blit_rect(
            self.ce, src, dst, self.con_pitch, line_bytes, lines,
            self.shared_va + shared_page::CLEAR_SEMAPHORE_AT, payload)
            .to_vec()
    }

    /// The background: the wallpaper image, or the gradient.
    fn background_stream(&self) -> Vec<u32> {
        if self.wallpapered {
            self.textured_stream(shared_page::VERTEX6_AT, desc::WALLPAPER,
                                 crate::gsp::gpfifo::draw::Blend::Off,
                                 6, shared_page::DRAW_SEMAPHORE_AT)
        } else {
            self.coloured_stream(
                shared_page::VERTEX4_AT, 6,
                crate::gsp::gpfifo::draw::Blend::Off,
                shared_page::DRAW_SEMAPHORE_AT)
        }
    }

    /// One coloured quad's stream, for a pane's frame. The same
    /// recipe build() cooks, reconstructed per frame because panes
    /// move and come and go.
    fn coloured_stream(&self, vb_at: u64, verts: u32,
                       blend: crate::gsp::gpfifo::draw::Blend,
                       sem_at: u64) -> Vec<u32> {
        use crate::gsp::gpfifo::{self, draw};
        draw::coloured(&draw::ColouredQuad {
            scissor: self.clip,
            class_engine: self.gr,
            target: gpfifo::ClearTarget {
                va: self.back_va,
                pitch: self.sc_pitch,
                height: self.sc_h,
            },
            width: self.sc_w,
            height: self.sc_h,
            zero_va: self.shared_va + shared_page::ZERO_AT,
            vertex_buffer_va: self.shared_va + vb_at,
            vs_va: self.cv_va,
            vs_registers: crate::shaders::COL_VERTEX_REGISTERS,
            vs_prefetch: crate::shaders::prefetch(
                crate::shaders::COL_VERTEX.len()),
            fs_va: self.cf_va,
            fs_registers: crate::shaders::COL_FRAGMENT_REGISTERS,
            fs_prefetch: crate::shaders::prefetch(
                crate::shaders::COL_FRAGMENT.len()),
            blend,
            vertices: verts,
            semaphore_va: self.shared_va + sem_at,
            payload: 0,
        }).to_vec()
    }

    /// One textured quad's stream, for a pane's content or the
    /// pointer.
    fn textured_stream(&self, vb_at: u64, desc_off: u64,
                       blend: crate::gsp::gpfifo::draw::Blend,
                       verts: u32, sem_at: u64) -> Vec<u32> {
        use crate::gsp::gpfifo::{self, draw};
        draw::textured(&draw::TexturedQuad {
            scissor: self.clip,
            class_engine: self.gr,
            target: gpfifo::ClearTarget {
                va: self.back_va,
                pitch: self.sc_pitch,
                height: self.sc_h,
            },
            width: self.sc_w,
            height: self.sc_h,
            zero_va: self.shared_va + shared_page::ZERO_AT,
            vertex_buffer_va: self.shared_va + vb_at,
            vs_va: self.qv_va,
            vs_registers: crate::shaders::QUAD_VERTEX_REGISTERS,
            vs_prefetch: crate::shaders::prefetch(
                crate::shaders::QUAD_VERTEX.len()),
            fs_va: self.qf_va,
            fs_registers: crate::shaders::QUAD_FRAGMENT_REGISTERS,
            fs_prefetch: crate::shaders::prefetch(
                crate::shaders::QUAD_FRAGMENT.len()),
            tic_pool_va: self.tex_va + crate::deskplan::texture::TIC_POOL_AT,
            tsc_pool_va: self.tex_va + crate::deskplan::texture::TSC_AT,
            descriptor_va: self.tex_va + desc_off,
            descriptor_slot: crate::shaders::QUAD_TEXTURE_SLOT,
            tic_limit: self.tic_limit,
            blend,
            vertices: verts,
            semaphore_va: self.shared_va + sem_at,
            payload: 0,
        }).to_vec()
    }

    /// Writes a push stream into its slice, points a fresh ring entry
    /// at it, rings the doorbell, and waits for the payload. The ring
    /// wraps by hand - thousands of submissions through thirty-two
    /// slots, safe because each retires before the next.
    fn fire(&self, words: &[u32], push_at: u64, sem_at: u64,
            payload: u32) -> bool {
        self.fire_all(&[(words, push_at)], sem_at, payload)
    }

    /// The same for several streams in order, on one doorbell. The
    /// channel shares the engine with the programs': between one
    /// submission and the next it has nothing to run, the card goes back
    /// to a game, and the next waits its turn again.
    fn fire_all(&self, parts: &[(&[u32], u64)], sem_at: u64,
                payload: u32) -> bool {
        use crate::gsp::gpfifo;
        use core::sync::atomic::{fence, Ordering};

        unsafe {
            core::ptr::write_volatile(
                self.base.add(sem_at as usize) as *mut u32, 0);
            let mut put = core::ptr::read_volatile(
                self.userd.add(gpfifo::GP_PUT) as *const u32);
            for &(words, push_at) in parts {
                let (page, offset) = self.page_at(push_at);
                let push = page.add(offset) as *mut u32;
                for (n, word) in words.iter().enumerate() {
                    core::ptr::write_volatile(push.add(n), *word);
                }
                let slot = put % shared_page::RING_ENTRIES;
                let (lo, hi) = gpfifo::entry(self.shared_va + push_at,
                                             words.len() as u32);
                let ring = (self.base.add(shared_page::RING_AT as usize)
                    as *mut u32).add(slot as usize * 2);
                core::ptr::write_volatile(ring, lo);
                core::ptr::write_volatile(ring.add(1), hi);
                put = (put + 1) % shared_page::RING_ENTRIES;
            }
            fence(Ordering::SeqCst);
            core::ptr::write_volatile(
                self.userd.add(gpfifo::GP_PUT) as *mut u32, put);
            fence(Ordering::SeqCst);
        }
        self.card.write(self.usermode as u64 + DOORBELL_IN_USERMODE as u64,
                        self.token);
        let submitted = crate::time::cycles();
        loop {
            let got = unsafe {
                core::ptr::read_volatile(
                    self.base.add(sem_at as usize) as *const u32)
            };
            if got == payload {
                return true;
            }
            if crate::time::ms_since(submitted) > 500 {
                return false;
            }
            core::hint::spin_loop();
        }
    }

    /// Folds the mouse into the cursor and writes its six vertices.
    /// Returns what the mouse reported, so a caller pacing itself can
    /// tell a moved pointer from a still one.
    fn cursor(&mut self) -> Option<(i32, i32, i32, u8, u32)> {
        if !self.mouse {
            return None;
        }
        let mut steps = [crate::usb::Step::default(); crate::usb::STEPS_MOST];
        let n = crate::usb::poll_steps(&mut steps)?;
        // Each step of the mouse moves the pointer, and the desk is told
        // where it went - step by step, so that a click made and let go
        // between two frames is a press and a release to the program
        // under it, in that order and at that place. A program may have
        // asked for the pointer to be put somewhere, or kept in a
        // rectangle (`SetCursorPos`, `ClipCursor`): the pointer is the
        // desktop's, so here is where that is done.
        let held = |x: i32, y: i32| match crate::desk::clip() {
            Some(r) => (x.clamp(r[0], (r[2] - 1).max(r[0])), y.clamp(r[1], (r[3] - 1).max(r[1]))),
            None => (x, y),
        };
        // The desk is told where the pointer begins, once: a program that
        // asks before the mouse has moved is told the truth.
        static BEGUN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        let warped = crate::desk::warped().or_else(|| {
            (!BEGUN.swap(true, core::sync::atomic::Ordering::Relaxed)).then_some((self.cx, self.cy))
        });
        if let Some((x, y)) = warped {
            self.cx = x.clamp(0, self.sc_w as i32 - 1);
            self.cy = y.clamp(0, self.sc_h as i32 - 1);
        }
        if n == 0 {
            (self.cx, self.cy) = held(self.cx, self.cy);
            if warped.is_some() {
                crate::desk::pointer(
                    crate::usb::Step { buttons: crate::usb::fold(&[]).3, ..Default::default() },
                    Some((self.cx, self.cy)));
            }
        }
        for s in &steps[..n] {
            self.cx = (self.cx + s.dx).clamp(0, self.sc_w as i32 - 1);
            self.cy = (self.cy + s.dy).clamp(0, self.sc_h as i32 - 1);
            (self.cx, self.cy) = held(self.cx, self.cy);
            crate::desk::pointer(*s, Some((self.cx, self.cy)));
        }
        let report = crate::usb::fold(&steps[..n]);
        // Not drawn while the program in front asked for it hidden: its
        // two triangles are given no size.
        let (cw, ch) = if crate::desk::pointer_shown() { (32, 48) } else { (0, 0) };
        let x0 = self.cx as f32 / self.sc_w as f32 * 2.0 - 1.0;
        let y0 = self.cy as f32 / self.sc_h as f32 * 2.0 - 1.0;
        let x1 = (self.cx + cw).min(self.sc_w as i32) as f32
            / self.sc_w as f32 * 2.0 - 1.0;
        let y1 = (self.cy + ch).min(self.sc_h as i32) as f32
            / self.sc_h as f32 * 2.0 - 1.0;
        let verts = [
            x0, y0, 0.0, 0.0,  x1, y0, 1.0, 0.0,  x0, y1, 0.0, 1.0,
            x1, y0, 1.0, 0.0,  x1, y1, 1.0, 1.0,  x0, y1, 0.0, 1.0,
        ];
        unsafe {
            let p = self.base.add(shared_page::VERTEX2_AT as usize)
                as *mut u32;
            for (n, v) in verts.iter().enumerate() {
                core::ptr::write_volatile(p.add(n), v.to_bits());
            }
        }
        Some(report)
    }

    /// Stage the console, draw wallpaper and border, then window and
    /// pointer, into the back buffer.
    fn compose(&mut self, payload: u32) -> bool {
        let (a_stage, a_acquire, a_report, b_report) =
            (self.a_stage_payload_at, self.a_acquire_payload_at,
             self.a_payload_at, self.b_payload_at);
        self.push_a[a_stage] = payload;
        self.push_a[a_acquire] = payload;
        self.push_a[a_report] = payload;
        self.push_b[b_report] = payload;
        // Two submissions rather than one borrow fight: A ends in the
        // draw semaphore, B in the scanout-draw one.
        let a = core::mem::take(&mut self.push_a);
        let ok_a = self.fire(&a, shared_page::DRAW_PUSH_AT,
                             shared_page::DRAW_SEMAPHORE_AT, payload);
        self.push_a = a;
        if !ok_a {
            return false;
        }
        let b = core::mem::take(&mut self.push_b);
        let ok_b = self.fire(&b, shared_page::SCANOUT_DRAW_PUSH_AT,
                             shared_page::SCANOUT_DRAW_SEMAPHORE_AT,
                             payload);
        self.push_b = b;
        ok_b
    }

    /// Waits for the panel's blank, spinning. The phase's version:
    /// latency over everything.
    fn wait_vblank_spin(&self) {
        use crate::gsp::regs::vblank;
        if let Some(h) = self.head {
            let waited = crate::time::cycles();
            while !vblank::pulse(&self.card, h) {
                if crate::time::ms_since(waited) > 50 {
                    break;
                }
                core::hint::spin_loop();
            }
        }
    }

    /// Waits for the panel's blank in one-millisecond naps, so a
    /// resident thread spends the wait asleep rather than spinning.
    /// Up to a millisecond late to the blank, which is a tenth of the
    /// frame at this panel's pace, spent inside the blank's own slack.
    fn wait_vblank_sleeping(&self) {
        use crate::gsp::regs::vblank;
        if let Some(h) = self.head {
            let waited = crate::time::cycles();
            while !vblank::pulse(&self.card, h) {
                if crate::time::ms_since(waited) > 20 {
                    break;
                }
                crate::thread::arm(crate::thread::Wait::Until(
                    crate::time::cycles() + crate::time::ms(1)));
                crate::thread::sleep();
            }
        }
    }

    /// Copies the finished back buffer to the glass.
    fn present_frame(&mut self, payload: u32) -> bool {
        for &at in &self.present_payloads {
            self.present[at] = payload;
        }
        let p = core::mem::take(&mut self.present);
        let ok = self.fire(&p, shared_page::PUSH_AT,
                           shared_page::DANCE_SEMAPHORE_AT, payload);
        self.present = p;
        ok
    }

    /// The finished back buffer on the glass, `r` of it being new: by a flip
    /// when the display is ours, and then how long that took is `Some`, or by
    /// a copy at the blank. `little`: a copy in any case, because so little
    /// is new that drawing it twice costs more.
    fn show(&mut self, r: &crate::redraw::Rect, payload: u32, little: bool) -> Result<Option<u64>, ()> {
        use core::sync::atomic::Ordering;
        if PRESENTS_OURS.load(Ordering::SeqCst) && !little {
            let at = SCREENS[self.turns.back()].load(Ordering::Acquire);
            if let crate::scanout::Flip::Shown(us) = crate::scanout::flip(&self.card, at) {
                self.turns.flipped(r);
                FRONT.store(self.turns.front(), Ordering::Release);
                self.blank_is_old = true;
                return Ok(Some(us));
            }
        }
        // Stopped since this frame was begun: the glass is the console's,
        // or a panic's.
        if !desktop_runs() {
            return Ok(None);
        }
        // Flips leave the blank's mark up: the next is waited for.
        if let Some(h) = self.head.filter(|_| core::mem::take(&mut self.blank_is_old)) {
            crate::gsp::regs::vblank::pulse(&self.card, h);
        }
        self.wait_vblank_sleeping();
        if !self.present_rect(r, payload) {
            return Err(());
        }
        self.turns.copied();
        Ok(None)
    }

    /// Copies `r` of the finished back buffer to the glass, timed: the
    /// card's clock when the copy's submission is reached and when the
    /// copy is done.
    fn present_rect(&self, r: &crate::redraw::Rect, payload: u32) -> bool {
        use crate::gsp::gpfifo;
        let at = r.y0 as u64 * self.sc_pitch as u64 + r.x0 as u64 * 4;
        let done = self.shared_va + shared_page::DANCE_SEMAPHORE_AT;
        let mut w: Vec<u32> = Vec::with_capacity(48);
        w.extend_from_slice(&gpfifo::release_timed(self.time_va(3), 1));
        w.extend_from_slice(&gpfifo::acquire(
            self.shared_va + shared_page::SCANOUT_DRAW_SEMAPHORE_AT, payload));
        w.extend_from_slice(&gpfifo::ce_blit_rect(
            self.ce, self.back_va + at,
            if PRESENTS_OURS.load(core::sync::atomic::Ordering::SeqCst) { SCREEN_VAS[self.turns.front()] }
                else { self.sc_va } + at, self.sc_pitch,
            (r.x1 - r.x0) as u32 * 4, (r.y1 - r.y0) as u32, done, payload));
        w.extend_from_slice(&gpfifo::acquire(done, payload));
        w.extend_from_slice(&gpfifo::release_timed(self.time_va(4), 1));
        self.fire(&w, shared_page::PUSH_AT,
                  shared_page::DANCE_SEMAPHORE_AT, payload)
    }

    /// Where the card writes the frame's `n`th time.
    fn time_va(&self, n: usize) -> u64 {
        self.shared_va + shared_page::TIMES_AT + n as u64 * 16
    }

    /// The last frame's times on the card, in nanoseconds: copying the
    /// surfaces in, drawing, and copying to the glass if it was `copied`.
    /// None if one has not landed: the last is written just after the frame
    /// is said to be done, so this is asked at the start of the next.
    fn card_times(&self, copied: bool) -> Option<(u64, u64, u64)> {
        let t: [u64; shared_page::TIMES] = core::array::from_fn(|n| unsafe {
            core::ptr::read_volatile(self.base.add(
                shared_page::TIMES_AT as usize + n * 16 + 8) as *const u64)
        });
        let t = if copied { &t[..] } else { &t[..3] };
        if t[0] == 0 || t.windows(2).any(|w| w[1] < w[0]) {
            return None;
        }
        Some((t[1] - t[0], t[2] - t[1], if copied { t[4] - t[3] } else { 0 }))
    }
}

/// What the resident desktop keeps alive between bringup and poweroff.
///
/// The memory would have been leaked anyway - the card holds physical
/// pointers into it - so parking it here loses nothing and keeps it
/// reachable for the teardown that now happens at poweroff instead of
/// at the end of the bringup.
struct Desktop {
    card: crate::nvidia::Card,
    memory: ChannelMemory,
    vaspace: u32,
    handed: bool,
}

// The DMA buffers inside hold raw pointers; one logical owner behind
// the lock, same as the rig.
unsafe impl Send for Desktop {}

/// The RPC machinery the teardown needs: the firmware conversation's
/// cursor and addresses, parked by `wait_for_the_firmware` in place of
/// the goodbye it no longer says.
struct DesktopRpc {
    block_at: u64,
    link: Link,
    regions_at: u64,
    app_version: u32,
}

static DESKTOP: crate::lock::Mutex<Option<Desktop>> = crate::lock::Mutex::new(None);
static DESKTOP_RIG: crate::lock::Mutex<Option<Rig>> = crate::lock::Mutex::new(None);
static DESKTOP_RPC: crate::lock::Mutex<Option<DesktopRpc>> =
    crate::lock::Mutex::new(None);
/// The compositor runs while this holds. Cleared by poweroff and by
/// the panic handler; the thread parks once it notices.
static DESKTOP_RUN: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
/// The thread's acknowledgement, so a teardown never pulls the channel
/// out from under a frame in flight.
static DESKTOP_STOPPED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
/// Frames composed since residency began, for the `desktop` command's
/// liveness witness.
static DESKTOP_FRAMES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
/// What the wallpaper corner should read off the glass: the gradient's
/// top colour, or pixel (16,16) of the loaded image. Set at rig build,
/// read by the phase's verdict and the `desktop` command.
static DESKTOP_CORNER: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0xff0a_0f1f);

/// One window on the desktop, in pixels. Every pane shows the same
/// console - they are views, not sessions; the shell underneath is
/// still one shell. The last pane in the list is on top. The one in
/// front - focused, wearing the brighter frame - is the one brought to
/// the front last (`fronted`), which is the one on top unless a window
/// it owns is over it.
#[derive(Clone, Copy)]
struct Pane {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    /// Which terminal the pane shows: 0 the console, 1.. a session
    /// with its own canvas and its own shell.
    session: u8,
    /// Shown without being made the window in front: a tooltip, a menu,
    /// a list that drops from a box. It is on top of what it was opened
    /// over and the pointer reaches it, and the keys stay with the
    /// window that had them - until its program brings it to the front.
    quiet: bool,
    /// Drawn with nothing round it: no title, no edges, no close box,
    /// no grip. A program's window that asked for no frame.
    bare: bool,
    /// When it was last brought to the front, by a count that only goes
    /// up: the pane with the highest is the one in front. The order of
    /// the list used to say so - the last pane was in front - until a
    /// window had to stay above the window that owns it: a browser's
    /// window is in front with its bubble over it.
    fronted: u64,
    /// How a program's window is put over what is under it: whole, by
    /// its own pixels' alpha, or by one weight.
    blend: crate::window::Blend,
    /// A press where its window drew nothing goes to what is under it.
    through: bool,
}

/// The count `Pane::fronted` is taken from.
static FRONTED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

fn fronted_now() -> u64 {
    FRONTED.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

impl Pane {
    /// A pane that has just been brought to the front, drawn whole.
    fn new(x: i32, y: i32, w: i32, h: i32, session: u8) -> Pane {
        Pane { x, y, w, h, session, quiet: false, bare: false, fronted: fronted_now(),
               blend: crate::window::Blend::Solid, through: false }
    }

    /// How far the frame reaches above the picture.
    fn title(&self) -> i32 {
        if self.bare { 0 } else { PANE_TITLE }
    }

    /// How far the frame reaches past the picture's other three sides.
    fn edge(&self) -> i32 {
        if self.bare { 0 } else { 6 }
    }

    /// The square at the bottom-right that resizes, if there is one.
    fn grip(&self) -> i32 {
        if self.bare { 0 } else { PANE_GRIP }
    }

    /// Whether a place on the screen is on the pane, frame and all.
    fn holds(&self, x: i32, y: i32) -> bool {
        let e = self.edge();
        x >= self.x - e && x <= self.x + self.w + e && y >= self.y - self.title() && y <= self.y + self.h + e
    }
}

/// The pane whose window is in front: of those not shown quietly, the
/// one brought to the front last.
fn front_pane(held: &[Pane]) -> Option<&Pane> {
    front_index(held).map(|i| &held[i])
}

fn front_index(held: &[Pane]) -> Option<usize> {
    (0..held.len()).filter(|&i| !held[i].quiet).max_by_key(|&i| held[i].fronted)
}

/// The pane a window's surface is in, by what `owners` says of the
/// window that owns it: the index of its owner's pane.
fn pane_owner(held: &[Pane], owners: &[Option<usize>; crate::window::SURFACES], i: usize) -> Option<usize> {
    let k = (held.get(i)?.session as usize).checked_sub(10)?;
    let by = (*owners.get(k)?)?;
    held.iter().position(|p| p.session as usize == 10 + by)
}

/// Brings pane `i` to the front: it is the one in front from now, and it
/// goes above every other pane with the window that owns it and all that
/// one owns, each owner under what it owns (stack.rs). Where it is
/// afterwards.
fn raise_pane(held: &mut Vec<Pane>, i: usize, owners: &[Option<usize>; crate::window::SURFACES]) -> usize {
    held[i].quiet = false;
    held[i].fronted = fronted_now();
    let mut order: Vec<usize> = (0..held.len()).collect();
    crate::stack::raise(&mut order, i, |n| pane_owner(held, owners, n));
    let at = order.iter().position(|&n| n == i).unwrap_or(i);
    *held = order.iter().map(|&n| held[n]).collect();
    at
}

/// Puts what pane `i`'s window owns above it and moves nothing else: for
/// a pane opened without being brought to the front, and for a window
/// that has just been told which window owns it.
fn settle_pane(held: &mut Vec<Pane>, i: usize, owners: &[Option<usize>; crate::window::SURFACES]) {
    let mut order: Vec<usize> = (0..held.len()).collect();
    crate::stack::settle(&mut order, i, |n| pane_owner(held, owners, n));
    *held = order.iter().map(|&n| held[n]).collect();
}

/// How many panes fit: the console, each session, and a window on
/// every surface - so a window that has a surface always has a pane. The
/// vertex pages and the push budget are sized from the same number
/// (`deskplan`), and the build machine's tests hold them to it.
const PANES_MOST: usize = crate::deskplan::PANES_MOST;
/// The frame's reach above the content - the strip that drags.
const PANE_TITLE: i32 = 24;
/// The square at the bottom-right that resizes.
const PANE_GRIP: i32 = 28;

/// The close box at the right end of a pane's title bar, in screen
/// pixels: (x0, y0, x1, y1). Drawn and clicked from this one place, so
/// what is seen is what answers.
fn close_box(p: &Pane) -> (i32, i32, i32, i32) {
    let x1 = p.x + p.w - 2;
    let y0 = p.y - PANE_TITLE + 4;
    (x1 - 16, y0, x1, y0 + 14)
}
/// Where each texture's one-word descriptor buffer sits in the
/// texture page: all of them in one place, which is `deskplan`'s, where
/// the kernel does not build if two textures share one.
use crate::deskplan::texture::desc;

/// How solid the chrome is, and a terminal's text behind it: a
/// constant the blend unit carries, rather than anything the pixels
/// know. Slight, because a terminal that is hard to read is a worse
/// terminal. A program's window is drawn solid: its pixels are the
/// program's picture, and a game with the desktop showing through it
/// is a wrong picture, not a style - unless the program asked for its
/// window to be seen through, as a menu with rounded corners does, and
/// then by the window's own pixels or the one weight it gave
/// (`window::Blend`).
const CHROME_ALPHA: f32 = 0.92;
const CONTENT_ALPHA: f32 = 0.88;
const PANE_MIN_W: i32 = 320;
const PANE_MIN_H: i32 = 200;
/// The smallest a pane may be dragged to, for programs asking the
/// smallest size a user can give a window (user32's SM_CXMINTRACK).
pub const PANE_MIN: (i32, i32) = (PANE_MIN_W, PANE_MIN_H);

static PANES: crate::lock::Mutex<Vec<Pane>> = crate::lock::Mutex::new(Vec::new());
/// Bumped on any pane change the shell makes, so the compositor
/// knows it owes a frame without comparing rectangles.
static PANES_GEN: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

fn panes_bump() {
    PANES_GEN.fetch_add(1, core::sync::atomic::Ordering::Release);
}

/// Gives every pane's surface the pane's own shape.
///
/// Called where geometry settles - when the desktop opens, when a
/// pane is split or closed, and when a drag ends - and never
/// per-frame, because reshaping mid-drag would rewrap the text under
/// the hand holding the corner. A program's window keeps the size
/// the program chose; the kernel does not reshape someone else's
/// window out from under it.
/// Which step of a frame the desktop thread is in, for the watchdog.
static DESKTOP_STEP: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

fn step(n: u32) {
    DESKTOP_STEP.store(n, core::sync::atomic::Ordering::Relaxed);
}

fn step_name(n: u32) -> &'static str {
    match n {
        1 => "taking keys",
        2 => "reading the mouse",
        3 => "handling the pointer and drags",
        4 => "idle, waiting for something to change",
        5 => "laying out the panes",
        6 => "waiting for the GPU to copy the surfaces in and draw the frame",
        8 => "waiting for the vertical blank",
        9 => "presenting the frame",
        _ => "not yet started",
    }
}

/// Once a second, by whoever watches the cores (`watch.rs`). The heartbeat
/// forces a frame about once a second, so five seconds without one is a
/// desktop that has stopped. Three freezes on the laptop left nothing: the
/// dot stopped, the mouse stopped, and the log ended before. This writes down
/// which step the desktop stopped in; which locks are being waited for is
/// said already, and the black box has it a moment later.
pub fn look_at_the_desktop() {
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    static STILL: AtomicU32 = AtomicU32::new(0);
    if !DESKTOP_RUN.load(Ordering::Acquire) {
        STILL.store(0, Ordering::Relaxed);
        return;
    }
    let now = DESKTOP_FRAMES.load(Ordering::Acquire);
    if LAST.swap(now, Ordering::Relaxed) != now {
        if STILL.swap(0, Ordering::Relaxed) >= 5 {
            crate::log_println!("  watch: the desktop moved again, frame {}", now);
        }
    } else if STILL.fetch_add(1, Ordering::Relaxed) + 1 == 5 {
        crate::log_println!("  watch: no frame for 5 s, the desktop stopped {} (frame {})",
                            step_name(DESKTOP_STEP.load(Ordering::Relaxed)), now);
    }
}

fn fit_panes() {
    let panes: Vec<Pane> = PANES.lock().clone();
    for p in panes {
        let (w, h) = (p.w.max(0) as usize, p.h.max(0) as usize);
        match p.session as usize {
            0 => {
                crate::screen::resize_console(w, h);
            }
            n if n >= 10 => {}
            n => {
                crate::terminal::resize(n - 1, w, h);
            }
        }
    }
}

static MAY_DRAW: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The desktop's first frame may be drawn. The scrub of the card's free
/// memory blacks out the UEFI's picture, where the compression tags of what
/// it zeroes are kept (design/COMPRESSION.md): the frame is drawn once the
/// panel is about to show memory of ours, which the scrub does not reach,
/// or else once the scrub is over.
pub(crate) fn let_the_desktop_draw() {
    MAY_DRAW.store(true, core::sync::atomic::Ordering::Release);
}

/// The compositor thread: picks up the rig built for it, puts the
/// console in its window, and composes until told to stop.
extern "C" fn desktop_thread() -> ! {
    use core::sync::atomic::Ordering;
    let rig = DESKTOP_RIG.lock().take();
    if let Some(mut rig) = rig {
        crate::screen::windowed(true);
        // The first frame waits until it is known where it goes, and that
        // nothing will wipe it there (`let_the_desktop_draw`).
        let began = crate::time::cycles();
        while !MAY_DRAW.load(Ordering::Acquire) && crate::time::ms_since(began) < 10_000 {
            crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(2)));
            crate::thread::sleep();
            crate::thread::disarm();
        }
        crate::log_println!("  desktop: its first frame waited {} ms{}", crate::time::ms_since(began),
            if MAY_DRAW.load(Ordering::Acquire) { "" } else { " and was NEVER TOLD TO GO" });
        the_resident_desktop(&mut rig);
    }
    DESKTOP_STOPPED.store(true, Ordering::Release);
    loop {
        crate::thread::arm(crate::thread::Wait::Until(
            crate::time::cycles() + crate::time::ms(1000)));
        crate::thread::sleep();
    }
}

/// The loop that never stops - the thing the ten-second phase was a
/// rehearsal for.
///
/// Paced by damage, not by the panel: the console's generation counter
/// says when text changed and the mouse says when the pointer moved,
/// and a frame is composed only then, timed to the blank as always.
/// A quiet desktop costs a four-millisecond nap and two atomic reads,
/// over and over, and nothing else; the back buffer holds the last
/// frame and the glass keeps showing it.
fn the_resident_desktop(rig: &mut Rig) {
    use core::sync::atomic::Ordering;

    // The first pane stands where the ten-second phase put its
    // window, so a lean boot and a full boot look the same at rest.
    {
        let mut held = PANES.lock();
        if held.is_empty() {
            held.push(Pane::new(rig.sc_w as i32 * 8 / 100, rig.sc_h as i32 * 85 / 1000,
                                rig.sc_w as i32 * 84 / 100, rig.sc_h as i32 * 83 / 100, 0));
        }
    }
    panes_bump();
    fit_panes();

    // And a second terminal beside the first, from the start.
    //
    // The console is where the boot's autorun runs, and an autorun
    // holds its terminal for as long as each program it starts. When
    // Direct3D's test hung on the laptop it held the only prompt there
    // was: the mouse moved and nothing could be typed anywhere - not
    // `ps`, not `hang`, not `poweroff`. A second session is an ordinary
    // idle prompt that nothing the autorun does can hold. It takes the
    // focus, because it is the prompt that can answer: keys typed while
    // the autorun runs would otherwise queue for the console and be
    // read as commands when it finishes. A click on the console's pane
    // gives the keyboard back to it.
    match open_session_pane() {
        Ok((sid, _)) => crate::log_println!("  session {} is up beside the console, \
            with the keyboard - a prompt the autorun cannot hold. A click \
            on a pane gives it the keys.", sid),
        Err(why) => crate::log_println!("  no second terminal: {}", why),
    }

    // The announcement lands in the shadow, which makes it damage,
    // which makes it the first frame - the desktop's first words are
    // sampled out of its own window.
    crate::println!("  the desktop is resident: this console is a \
        window now, composed by its own thread, {} the pointer.",
        if rig.mouse { "with" } else { "without" });
    crate::println!("  each pane shows its surface texel for pixel: \
        {} by {} pixels of a {} by {} surface, which is {} columns \
        wide.", rig.sc_w * 84 / 100, rig.sc_h * 83 / 100, rig.con_w,
        rig.con_h, (rig.sc_w * 84 / 100) / 14);
    crate::println!("  \x1b[96mpane new\x1b[0m splits this window, \
        \x1b[96mpane close\x1b[0m folds it, \x1b[96mcolours\x1b[0m \
        shows the palette, \x1b[96mhelp\x1b[0m lists everything. \
        Drag a title bar to move a pane, its bottom-right corner to \
        resize, and the wheel scrolls back through what it has said.");

    let mut frame: u32 = 0;
    let mut last_gen = u64::MAX;
    let mut last_pgen = u64::MAX;
    // The liveness instrument. cursor() comes back None for a rig
    // with a mouse only when the USB stack's lock was busy, and the
    // compositor does not need that lock to compose - so when the
    // lock stays busy for ten straight seconds, the desktop can say
    // so on the glass while whatever holds it grinds on. A freeze
    // that prints this is a lock held too long; a freeze that cannot
    // even print this is both cores gone, and the difference is the
    // diagnosis.
    let mut starved_since: Option<u64> = None;
    // The drag machine. A press in a pane raises it; a press in its
    // title strip starts moving it, in its bottom-right grip starts
    // resizing it, and the deltas that move the pointer then move
    // the pane until the button lifts.
    enum Drag {
        Move,
        Resize,
    }
    let mut drag: Option<Drag> = None;
    // Which pane is being dragged, by what it shows: it is not always
    // the last in the list, which a window it owns may be.
    let mut dragging = 0u8;
    let mut was_left = false;

    let mut last_sgen = u64::MAX;
    // The heartbeat: one forced frame a second, dot flipping in the
    // corner, damage or none. Its whole job is the next freeze - a
    // dot still blinking says the compositor lives and something
    // else holds a lock; a dot frozen says this thread is gone too.
    let mut beat = crate::time::cycles();
    // What each staging copy last carried, so an unchanged console or
    // session is not copied again: its staging still holds it.
    // For a terminal, with the part of it that was copied: the rows and
    // the width its pane shows.
    type Staged = Option<(u64, (i32, i32, i32))>;
    let mut con_staged: Staged = None;
    let mut sess_staged: [Staged; crate::terminal::EXTRA] = [None; crate::terminal::EXTRA];
    // What the back buffer holds: the last frame drawn into it. The
    // next draws only where it differs.
    let mut drawn: Option<crate::redraw::Look> = None;
    let screen = crate::redraw::Rect::new(0, 0, rig.sc_w as i32, rig.sc_h as i32);
    // Where the frames' time goes, said in the log every five seconds
    // while frames are being made - never on the glass, where saying it
    // would be damage of its own.
    let mut stat_at = crate::time::cycles();
    let mut burst = crate::cardpower::Burst::default();
    let (mut st_frames, mut st_compose, mut st_compose_max, mut st_vblank,
         mut st_naps, mut st_bytes) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let mut st_copies = 0u64;
    // And on the card, from its own clock: copying the surfaces in,
    // drawing, copying to the glass, over how many frames, and how much
    // of the screen those frames redrew.
    let (mut st_card, mut st_timed, mut st_pixels) = ((0u64, 0u64, 0u64), 0u64, 0u64);
    // Polls of the pointer, and how many of them reached nobody - the
    // USB stack busy and no disk block serving it either. Said with the
    // frame stats: a pointer that froze while a program wrote files
    // shows here as a large share, which the log could not say before.
    let (mut st_polls, mut st_unreached) = (0u64, 0u64);
    // Flips, their microseconds, the most, and those that took over a frame;
    // and whether the last frame was one.
    let mut st_flips = (0u64, 0u64, 0u64, 0u64);
    let mut flipped = false;
    let mut beat_phase = false;
    let mut beats = 0i32;
    while DESKTOP_RUN.load(Ordering::Acquire) {
        step(1);
        // Keys go to the focused pane's session - the compositor
        // owns stacking, so it owns focus, so it routes input. The
        // console shell stopped reading the hardware the moment
        // DESKTOP_RUN went up, and reads its queue like everyone
        // else.
        {
            // The pane on top is the window in front - the highest that
            // was not shown quietly, which a tooltip or a dropped list
            // is: Chrome's took the front from the window they were
            // opened over, which Chrome answered by closing them, forty
            // times a minute. The desk is told
            // every time round and says nothing when nothing changed;
            // when it has, the program that lost the front and the one
            // that gained it both hear.
            let sid = front_pane(&PANES.lock()).map_or(0, |p| p.session as usize);
            crate::desk::set_front(if sid >= 10 {
                crate::window::on_surface(sid - 10)
            } else {
                None
            });
            while let Some(ch) = crate::input::key() {
                // With a program's window in front the keyboard's keys
                // are that program's and never come here as characters;
                // what does come is the serial line's, which is the
                // console's own.
                crate::terminal::push(if sid >= 10 { 0 } else { sid }, ch);
            }
        }
        // Frames the card has finished since the last pass, shown:
        // their presents returned before the card drew them.
        crate::gpu::settle_presents();
        let stamp = crate::screen::GENERATION.load(Ordering::Acquire);
        let pgen = PANES_GEN.load(Ordering::Acquire);
        let sgen = crate::terminal::GEN.iter()
            .chain(crate::window::WIN_GEN.iter())
            .fold(0u64, |a, g| a.wrapping_add(g.load(Ordering::Acquire)));
        step(2);
        let report = rig.cursor();
        step(3);
        if rig.mouse {
            st_polls += 1;
            if report.is_none() {
                st_unreached += 1;
            }
        }
        if rig.mouse {
            match (report.is_some(), starved_since) {
                (true, _) => starved_since = None,
                (false, None) =>
                    starved_since = Some(crate::time::cycles()),
                (false, Some(since))
                    if crate::time::ms_since(since) > 10_000 =>
                {
                    crate::println!("  the compositor has not reached \
                        the USB stack for ten seconds - something is \
                        holding its lock and grinding. The desktop \
                        itself is fine; this text is the proof.");
                    starved_since = Some(crate::time::cycles());
                }
                _ => {}
            }
        }
        let (moved, dx, dy, left, wheel) = match report {
            Some((dx, dy, wheel, buttons, presses)) => (
                dx != 0 || dy != 0 || wheel != 0 || presses != 0,
                dx, dy, buttons & 1 != 0, wheel),
            None => (false, 0, 0, was_left, 0),
        };
        // The wheel goes back through the focused pane's scrollback:
        // away from the hand is into history, three rows a notch,
        // which is what every other terminal does.
        if wheel != 0 {
            let focus = front_pane(&PANES.lock())
                .map_or(0, |p| p.session as usize);
            let step = wheel * 3;
            match focus {
                0 => {
                    crate::screen::scroll_console(step);
                }
                n if n >= 10 => {}
                n => {
                    crate::terminal::scroll(n - 1, step);
                }
            }
        }

        let mut dragged = false;
        if left && !was_left {
            let (cx, cy) = (rig.cx, rig.cy);
            // Which windows own which, and which pane the press is on,
            // both found before the panes are held: they ask the windows.
            let owners = crate::window::owners_by_surface();
            let pressed = pane_at(cx, cy);
            let mut held = PANES.lock();
            // A press inside a window's own picture, when its pane is not
            // the one in front, is the program's to answer: it is told of
            // the press and brings its window to the front if it takes
            // it, as a Windows program is asked (WM_MOUSEACTIVATE). The
            // frame round it - the title, the edges, the grip - is the
            // desktop's, and a press there raises the pane as before.
            let front = front_pane(&held).map(|p| p.session);
            if let Some(i) = pressed.and_then(|s| held.iter().rposition(|p| p.session == s && p.holds(cx, cy)))
                .filter(|&i| front == Some(held[i].session) || !in_picture(&held[i], cx, cy))
            {
                // A press on the frame brings the pane to the front,
                // with the window that owns it and what it owns. One in
                // the picture of the pane already in front moves nothing.
                let i = if in_picture(&held[i], cx, cy) { i } else { raise_pane(&mut held, i, &owners) };
                let top = held[i];
                dragging = top.session;
                let (bx0, by0, bx1, by1) = close_box(&top);
                if !top.bare && cx >= bx0 && cx <= bx1 && cy >= by0 && cy <= by1 {
                    // The close box. A program's window is asked, as
                    // `close` asks it - the program decides; a terminal
                    // pane folds, as `pane close` folds it, unless it is
                    // the last one, which would leave the console
                    // nowhere to be seen.
                    let session = top.session as usize;
                    if session >= 10 {
                        drop(held);
                        // Asked; asked again after two seconds untaken,
                        // the program is ended - it says so in the log.
                        let _ = crate::window::ask_close(session - 10);
                    } else if held.len() > 1 {
                        held.remove(i);
                        drop(held);
                        panes_bump();
                        fit_panes();
                    }
                    drag = None;
                    was_left = left;
                    continue;
                }
                drag = if !top.bare && cx >= top.x + top.w - PANE_GRIP
                    && cy >= top.y + top.h - PANE_GRIP
                {
                    Some(Drag::Resize)
                } else if cy < top.y {
                    Some(Drag::Move)
                } else {
                    None
                };
                dragged = true;
            }
        } else if left {
            if (dx != 0 || dy != 0) && drag.is_some() {
                let mut held = PANES.lock();
                if let Some(p) = held.iter_mut().rfind(|p| p.session == dragging) {
                    match drag {
                        Some(Drag::Move) => {
                            // Clamped so a pane can always be caught
                            // again: a strip stays reachable.
                            p.x = (p.x + dx).clamp(
                                120 - p.w, rig.sc_w as i32 - 120);
                            p.y = (p.y + dy).clamp(
                                PANE_TITLE, rig.sc_h as i32 - 24);
                        }
                        Some(Drag::Resize) => {
                            // No larger than the console being
                            // cropped, no smaller than usable.
                            p.w = (p.w + dx).clamp(
                                PANE_MIN_W, rig.sc_w as i32);
                            p.h = (p.h + dy).clamp(
                                PANE_MIN_H, rig.sc_h as i32);
                        }
                        None => {}
                    }
                    dragged = true;
                }
            }
        } else {
            // The button came up: if that was a resize, the surface
            // underneath takes its new shape now rather than on
            // every delta of the drag.
            if matches!(drag, Some(Drag::Resize)) {
                fit_panes();
                // A program's window is asked to take the pane's new
                // size; it follows by resizing itself.
                if let Some(top) = PANES.lock().iter().rfind(|p| p.session == dragging).copied() {
                    if top.session >= 10 {
                        crate::window::ask_resize(top.session as usize - 10,
                                                  top.w.max(1) as usize,
                                                  top.h.max(1) as usize);
                    }
                }
            }
            drag = None;
        }
        was_left = left;

        let pulse = crate::time::ms_since(beat) > 900;
        let slow = crate::cardpower::slow();
        if stamp == last_gen && pgen == last_pgen && sgen == last_sgen
            && !moved && !dragged && !pulse && !WHOLE_WANTED.load(Ordering::Acquire)
        {
            step(4);
            // Four milliseconds idle; one while a program the card
            // draws for is presenting, so its frame is not left behind
            // the vblank it could have made.
            let nap = if crate::time::cycles() < HURRY_UNTIL.load(Ordering::Relaxed) {
                crate::time::ms(1)
            } else {
                crate::time::ms(4)
            };
            st_naps += 1;
            crate::thread::arm(crate::thread::Wait::Until(
                crate::time::cycles() + nap));
            crate::thread::sleep();
            continue;
        }
        if pulse {
            beat = crate::time::cycles();
            beats = beats.wrapping_add(1) & 0xFFFF;
            beat_phase ^= !slow || beats % 2 == 0;
        }
        last_gen = stamp;
        last_pgen = pgen;
        last_sgen = sgen;
        frame = frame.wrapping_add(1);
        let payload = match 0xde51_0000u32.wrapping_add(frame) {
            0 => 1,
            p => p,
        };

        // The pane pass, rebuilt whole: geometry into the first
        // page's slots, streams into the third page's slice. The
        // last stream reports the payload; the ones before write a
        // harmless zero to the same word first, as push B always
        // did.
        use crate::gsp::gpfifo::draw::Blend;
        step(5);
        let t_compose = crate::time::cycles();
        let panes: Vec<Pane> = PANES.lock().clone();
        let shown = panes.len().min(PANES_MOST);
        if shown == 0 {
            crate::thread::arm(crate::thread::Wait::Until(
                crate::time::cycles() + crate::time::ms(4)));
            crate::thread::sleep();
            continue;
        }
        // What each pane shows and where, compared with the last frame's.
        // The damage counts are read before the views' ends, so text that
        // lands between the two is a newer count, and another frame.
        let gens: [u64; crate::terminal::EXTRA] = core::array::from_fn(
            |i| crate::terminal::GEN[i].load(Ordering::Acquire));
        let con_gen = crate::screen::GENERATION.load(Ordering::Acquire);
        // Whether some terminal could not say where its view ends.
        let mut unsure = false;
        let in_front = front_index(&panes[..shown]);
        let look = crate::redraw::Look {
            panes: panes.iter().take(shown).enumerate().map(|(i, p)| {
                use crate::redraw::Rect;
                let bottom = match p.session as usize {
                    0 => crate::screen::view_bottom(),
                    // A window's pixels start at its surface's top-left;
                    // the crop pins there.
                    n if n >= 10 => Some(p.h as usize),
                    n => crate::terminal::view_bottom(n - 1),
                }.map(|b| b as i32);
                unsure |= bottom.is_none();
                let bottom = bottom
                    // Being written this moment: where it was.
                    .or_else(|| drawn.as_ref()?.panes.iter()
                        .find(|q| q.session == p.session).map(|q| q.bottom))
                    .unwrap_or(rig.con_h as i32);
                crate::redraw::Shown {
                    content: Rect::new(p.x, p.y, p.w, p.h),
                    outer: Rect { x0: p.x - p.edge(), y0: p.y - p.title(),
                                  x1: p.x + p.w + p.edge(), y1: p.y + p.h + p.edge() },
                    session: p.session,
                    bottom,
                    // A program's window hides what is under it unless
                    // it asked to be blended; a terminal never does.
                    opaque: p.session >= 10 && p.blend == crate::window::Blend::Solid,
                    front: in_front == Some(i),
                }
            }).collect(),
            pointer: if rig.mouse {
                crate::redraw::Rect::new(rig.cx, rig.cy, 32, 48)
            } else {
                crate::redraw::Rect::NONE
            },
        };
        // The count read above may already be the one that writing made,
        // and then nothing else would bring the compositor back: looked
        // at again on the next pass.
        if unsure {
            last_gen = u64::MAX;
        }
        // Background: one staging copy per session on the glass -
        // the copy engine runs them in order, so only the last
        // carries the payload the acquire waits on - then the
        // wallpaper.
        //
        // A window's surface is copied only when it changed since the
        // last copy - its damage count past what was staged. The
        // staging copy in the card's memory keeps the last frame, so an
        // unchanged window costs nothing, and a window the card draws
        // into is never copied while it is being drawn: its program
        // waits for this copy before drawing again.
        //
        // The console and the sessions likewise: copied when their own
        // damage count moved, the rows and width their pane shows - or
        // whole, if two panes show one; a window, only its own rectangle.
        let mut sources: Vec<(u64, u64, u32, u32)> = Vec::new();
        let mut copied = [false; PANES_MOST];
        let mut win_copied: [Option<u64>; crate::window::SURFACES] =
            [None; crate::window::SURFACES];
        let mut win_reading = [false; crate::window::SURFACES];
        let mut con_copied: Staged = None;
        let mut sess_copied: [Staged; crate::terminal::EXTRA] =
            [None; crate::terminal::EXTRA];
        let whole = (rig.con_pitch, rig.con_h);
        // The part of a terminal's surface pane `i` samples - the same
        // rows its geometry names - as an offset, a width in bytes and a
        // count of rows; and the key that says it is the same part.
        let crop = |i: usize| {
            let q = &look.panes[i];
            let alone = look.panes.iter().filter(|o| o.session == q.session).count() == 1;
            let (w, h) = (q.content.x1 - q.content.x0, q.content.y1 - q.content.y0);
            let (w, h) = (w.min(rig.con_w as i32), h.min(rig.con_h as i32));
            if !alone || w <= 0 || h <= 0 {
                return ((-1, -1, -1), 0u64, whole.0, whole.1);
            }
            let bottom = q.bottom.clamp(h, rig.con_h as i32);
            ((bottom, w, h), (bottom - h) as u64 * rig.con_pitch as u64,
             w as u32 * 4, h as u32)
        };
        for (i, p) in panes.iter().take(shown).enumerate() {
            let pair = match p.session as usize {
                0 => {
                    let (key, at, line, lines) = crop(i);
                    if con_staged == Some((con_gen, key)) {
                        None
                    } else {
                        con_copied = Some((con_gen, key));
                        copied[i] = true;
                        Some((rig.con_va + at, rig.staging_va + at, line, lines))
                    }
                }
                n if n >= 10 && n - 10 < crate::window::SURFACES => {
                    let k = n - 10;
                    let g = crate::window::WIN_GEN[k].load(Ordering::Acquire);
                    if crate::window::WIN_STAGED[k].load(Ordering::Acquire) == g {
                        None
                    } else {
                        win_copied[k] = Some(g);
                        copied[i] = true;
                        let e = crate::window::WIN_EXTENT[k].load(Ordering::Acquire);
                        let (w, h) = ((e >> 32) as u32, e as u32);
                        let (line, lines) = if w == 0 || h == 0 {
                            whole
                        } else {
                            ((w * 4).min(rig.con_pitch), h.min(rig.con_h))
                        };
                        match rig.win_blit.get(k).copied().flatten() {
                            Some((s, d)) => {
                                // The front image, marked as being
                                // read in the same step.
                                let f = crate::window::begin_read(k);
                                win_reading[k] = true;
                                Some((s + f as u64 * crate::window::IMAGE_STRIDE,
                                      d, line, lines))
                            }
                            None => None,
                        }
                    }
                }
                n if n >= 10 => None,
                n if n - 1 < crate::terminal::EXTRA => {
                    let (key, at, line, lines) = crop(i);
                    if sess_staged[n - 1] == Some((gens[n - 1], key)) {
                        None
                    } else {
                        sess_copied[n - 1] = Some((gens[n - 1], key));
                        copied[i] = true;
                        rig.session_blit.get(n - 1).copied().flatten()
                            .map(|(s, d)| (s + at, d + at, line, lines))
                    }
                }
                _ => None,
            };
            if let Some(pair) = pair {
                if !sources.iter().any(|s| (s.0, s.1) == (pair.0, pair.1)) {
                    sources.push(pair);
                }
            }
        }
        // The images being read let go: when their copies are done, or
        // when the desktop stops before making them, so that no program
        // is left waiting for one.
        let let_go = || for (k, reading) in win_reading.iter().enumerate() {
            if *reading {
                crate::window::end_read(k);
            }
        };
        // Where this frame differs from the one in the back buffer. The
        // heartbeat's frame, once a second, is the whole screen: whatever
        // this misjudged, or something else wrote over the glass, lasts a
        // second at most. Of a card resting it asks less: the blinking
        // square one second, a sixteenth of the screen the next, all of it
        // in half a minute.
        let mut damage = crate::redraw::damage(
            drawn.as_ref(), &look, &copied[..shown], &screen);
        if pulse && slow {
            let h = rig.sc_h as i32;
            damage = damage.with(&if beats % 2 == 0 {
                crate::redraw::Rect::new(14, h - 42, 28, 28)
            } else {
                let top = |band: i32| h * band / 16;
                let band = beats / 2 % 16;
                crate::redraw::Rect::new(0, top(band), rig.sc_w as i32, top(band + 1) - top(band))
            });
        } else if pulse {
            damage = screen;
        }
        let whole = WHOLE_WANTED.swap(false, Ordering::SeqCst);
        if whole {
            damage = screen;
        }
        // A flip given up may have been taken since.
        if let Some(at) = crate::scanout::after_a_lost_flip(&rig.card) {
            let shown = SCREENS.iter().position(|s| s.load(Ordering::Acquire) == at);
            if let Some(n) = shown.filter(|n| *n != rig.turns.front()) {
                rig.turns.found(n);
                FRONT.store(n, Ordering::Release);
                damage = screen;
            }
        }
        if damage.is_empty() {
            if copied.contains(&true) {
                // A surface with new pixels and no part of it on the
                // screen: copied all the same, because its program may be
                // waiting for that.
                damage = screen;
            } else {
                // Something moved that nobody can see.
                st_naps += 1;
                crate::thread::arm(crate::thread::Wait::Until(
                    crate::time::cycles() + crate::time::ms(1)));
                crate::thread::sleep();
                continue;
            }
        }
        // Drawing starts from a window that hides everything under it,
        // when the damage is all inside one: a game's frame is then its
        // own pixels and the pointer, not the wallpaper and every pane.
        // What is drawn is more than what is new: the screen drawn in missed
        // the last frame, if that was shown by a flip.
        let new = damage;
        let damage = rig.turns.to_draw(&new);
        if two_screens() {
            rig.back_va = SCREEN_VAS[rig.turns.back()];
        }
        let base = crate::redraw::base(&look.panes, &damage);
        rig.clip = Some([damage.x0 as u32, damage.y0 as u32,
                         (damage.x1 - damage.x0) as u32,
                         (damage.y1 - damage.y0) as u32]);
        if let Some((copy, draw, glass)) = rig.card_times(!flipped) {
            st_card.0 += copy;
            st_card.1 += draw;
            st_card.2 += glass;
            st_timed += 1;
        }
        st_pixels += (damage.x1 - damage.x0) as u64 * (damage.y1 - damage.y0) as u64;

        // Room for six panes with their frames, the pointer and the
        // heartbeat without growing - what five panes grew it to before.
        let mut push: Vec<u32> = Vec::with_capacity(8192);
        // The pane that wears the brighter frame is the one in front,
        // which a quiet one on top of it is not.
        let front = in_front;
        for (i, p) in panes.iter().take(shown).enumerate() {
            let at = shared_page::pane_verts(i);
            if base.is_some_and(|b| i < b) || !look.panes[i].outer.meets(&damage) {
                continue;
            }
            let bottom = look.panes[i].bottom;
            rig.pane_verts(at, p, front == Some(i), bottom);
            // The console's descriptor, or the pane's session's.
            let content_desc = match p.session as usize {
                0 => desc::CONSOLE,
                n if n >= 10 => rig.win_desc.get(n - 10).copied()
                    .flatten().unwrap_or(desc::CONSOLE),
                n => rig.session_desc.get(n - 1).copied().flatten()
                    .unwrap_or(desc::CONSOLE),
            };
            // The whole frame in one draw - six quads, thirty-six
            // vertices - then the corners, the content, the label and
            // the close box. Five draws a pane, in the pane's own order,
            // so one window laid over another still covers it. A window
            // with no frame - a menu, a tooltip - is its content and
            // nothing else: one draw, not four more of quads with
            // nothing in them.
            let framed = base != Some(i) && !p.bare;
            if framed {
                push.extend_from_slice(&rig.coloured_stream(
                    at + shared_page::PANE_CHROME, 36,
                    Blend::Constant(CHROME_ALPHA),
                    shared_page::SCANOUT_DRAW_SEMAPHORE_AT));
            }
            if let Some(cdesc) = rig.corner_desc.filter(|_| framed) {
                push.extend_from_slice(&rig.textured_stream(
                    at + shared_page::PANE_CORNERS, cdesc,
                    Blend::Alpha, 12,
                    shared_page::SCANOUT_DRAW_SEMAPHORE_AT));
            }
            // A terminal's text by a constant; a program's window
            // whole, unless it asked otherwise - then by its own pixels'
            // alpha, their colours multiplied by it already, or by the
            // one weight it gave.
            let content = match (p.session >= 10, p.blend) {
                (false, _) => Blend::Constant(CONTENT_ALPHA),
                (true, crate::window::Blend::Solid) => Blend::Off,
                (true, crate::window::Blend::Pixels) => Blend::Premultiplied,
                (true, crate::window::Blend::Constant(a)) => Blend::Constant(a as f32 / 255.0),
            };
            push.extend_from_slice(&rig.textured_stream(
                at + shared_page::PANE_CONTENT, content_desc,
                content, 6,
                shared_page::SCANOUT_DRAW_SEMAPHORE_AT));
            if !framed {
                continue;
            }
            // The title text, blended over the strip: the console's,
            // the session's, or the window surface's own.
            let label = crate::deskplan::label_of(p.session as usize);
            if let Some(ldesc) = rig.label_desc[label] {
                push.extend_from_slice(&rig.textured_stream(
                    at + shared_page::PANE_LABEL, ldesc,
                    Blend::Alpha, 6,
                    shared_page::SCANOUT_DRAW_SEMAPHORE_AT));
            }
            push.extend_from_slice(&rig.coloured_stream(
                at + shared_page::PANE_CLOSE, 6,
                Blend::Off,
                shared_page::SCANOUT_DRAW_SEMAPHORE_AT));
        }
        if look.pointer.meets(&damage) {
            push.extend_from_slice(&rig.textured_stream(
                shared_page::VERTEX2_AT, desc::CURSOR, Blend::Alpha, 6,
                shared_page::SCANOUT_DRAW_SEMAPHORE_AT));
        }
        // The heartbeat, bottom-left, over everything: a second of
        // ember, a second of teal, forever.
        //
        // It was eight dark pixels at first, which is no use to
        // anybody: a diagnostic that has to be hunted for cannot be
        // read at a glance across a room, and reading it at a glance
        // is its entire job. Twenty-eight pixels of a bright colour
        // instead - still nothing on a screen this size, and
        // impossible to miss.
        {
            let hb_at = shared_page::HEARTBEAT_AT;
            let c = if beat_phase {
                // Neon pink, then neon green - the wallpaper's own
                // two colours, and nothing else on this desktop is
                // either of them.
                [1.0f32, 0.11, 0.66]
            } else {
                [0.22f32, 1.0, 0.27]
            };
            let (x0, y0, x1, y1) = (14, rig.sc_h as i32 - 42, 42,
                                    rig.sc_h as i32 - 14);
            let nx = |px: i32| px as f32 / rig.sc_w as f32 * 2.0 - 1.0;
            let ny = |py: i32| py as f32 / rig.sc_h as f32 * 2.0 - 1.0;
            let (x0, y0, x1, y1) = (nx(x0), ny(y0), nx(x1), ny(y1));
            rig.write_floats(hb_at, &[
                x0, y0, c[0], c[1], c[2],
                x1, y0, c[0], c[1], c[2],
                x0, y1, c[0], c[1], c[2],
                x1, y0, c[0], c[1], c[2],
                x1, y1, c[0], c[1], c[2],
                x0, y1, c[0], c[1], c[2],
            ]);
            push.extend_from_slice(&rig.coloured_stream(
                hb_at, 6, Blend::Off,
                shared_page::SCANOUT_DRAW_SEMAPHORE_AT));
        }
        let report_at = push.len() - 2;
        push[report_at] = payload;
        // When the drawing was done, behind the report that says so.
        push.extend_from_slice(&nvpush::report::timestamp(
            rig.gr, rig.time_va(2), nvpush::report::location::ALL));
        if push.len() as u64 * 4 > shared_page::PANE_PUSH_BYTES {
            let_go();
            crate::screen::windowed(false);
            crate::println!("  the pane streams outgrew their pages - \
                {} words for {} pane(s). The desktop stops rather \
                than submit a truncated frame.", push.len(), shown);
            DESKTOP_RUN.store(false, Ordering::Release);
            return;
        }

        let mut pa: Vec<u32> = Vec::with_capacity(512);
        pa.extend_from_slice(&crate::gsp::gpfifo::release_timed(rig.time_va(0), 1));
        let n_src = sources.len();
        let mut copied_bytes = 0u64;
        for (k, (src, dst, line, lines)) in sources.into_iter().enumerate() {
            let pay = if k + 1 == n_src { payload } else { 0 };
            copied_bytes += line as u64 * lines as u64;
            pa.extend_from_slice(&rig.blit_rect(src, dst, line, lines, pay));
        }
        // Nothing copied, nothing to wait for: an acquire on a payload
        // no copy releases would hold the frame forever.
        if n_src > 0 {
            pa.extend_from_slice(&crate::gsp::gpfifo::acquire(
                rig.shared_va + shared_page::CLEAR_SEMAPHORE_AT, payload));
        }
        pa.extend_from_slice(&crate::gsp::gpfifo::release_timed(rig.time_va(1), 1));
        // The copies wrote what the draws sample, behind the sampler's
        // back.
        pa.extend_from_slice(&crate::gsp::gpfifo::draw::invalidate_caches_no_wfi(rig.gr));
        if base.is_none() {
            pa.extend_from_slice(&rig.background_stream());
        }
        if pa.len() as u64 * 4 > shared_page::BACKGROUND_PUSH_BYTES {
            let_go();
            crate::screen::windowed(false);
            crate::println!("  the background pass outgrew its slice \
                - {} words. The desktop stops rather than submit a \
                truncated frame.", pa.len());
            DESKTOP_RUN.store(false, Ordering::Release);
            return;
        }
        step(6);
        if !rig.fire_all(&[(&pa, shared_page::DRAW_PUSH_AT),
                           (&push, shared_page::PANE_PUSH_AT)],
                         shared_page::SCANOUT_DRAW_SEMAPHORE_AT, payload) {
            let_go();
            desktop_frame_failed(rig, frame, "drawn");
            return;
        }
        // The copies are done: what they carried is staged, and the
        // images they read are free to be drawn into again.
        for (k, g) in win_copied.iter().enumerate() {
            if let Some(g) = g {
                crate::window::WIN_STAGED[k].store(*g, Ordering::Release);
            }
        }
        let_go();
        if con_copied.is_some() {
            con_staged = con_copied;
        }
        for (i, g) in sess_copied.iter().enumerate() {
            if g.is_some() {
                sess_staged[i] = *g;
            }
        }
        st_bytes += copied_bytes;
        st_copies += win_copied.iter().filter(|c| c.is_some()).count() as u64;
        drawn = Some(look);
        step(8);
        let t_vblank = crate::time::cycles();
        step(9);
        let Ok(flip) = rig.show(&new, payload, pulse && slow && !whole) else {
            desktop_frame_failed(rig, frame, "presented");
            return;
        };
        flipped = flip.is_some();
        if let Some(us) = flip {
            // Asked for before a blank and seen within a nap of it.
            let blank = 1_000_000_000 / crate::screen::panel().2.max(1) as u64;
            st_flips.0 += 1;
            st_flips.1 += us;
            st_flips.2 = st_flips.2.max(us);
            st_flips.3 += (us > blank + 2500) as u64;
        }
        if whole {
            WHOLE_DONE.fetch_add(1, Ordering::SeqCst);
        }
        DESKTOP_FRAMES.fetch_add(1, Ordering::Release);
        crate::cardpower::desktop_drew(&mut burst);
        let compose = crate::time::us_since(t_compose).saturating_sub(crate::time::us_since(t_vblank));
        st_frames += 1;
        st_compose += compose;
        st_compose_max = st_compose_max.max(compose);
        st_vblank += crate::time::us_since(t_vblank);
        if crate::time::ms_since(stat_at) >= 5000 {
            let secs = crate::time::ms_since(stat_at).max(1);
            crate::log_println!("  desktop: {} frames in {} ms on core {}; composing {} us \
                average, {} us at most; {} us waiting for vblank and presenting; {} MB \
                copied in {} copies; {} naps; the pointer unreached in {} of {} polls",
                st_frames, secs, crate::percpu::core_index(),
                st_compose / st_frames, st_compose_max, st_vblank / st_frames,
                st_bytes >> 20, st_copies, st_naps, st_unreached, st_polls);
            let n = st_timed.max(1);
            crate::log_println!("  desktop: on the card, {} us copying in, {} us drawing, {} us \
                copying to the glass, average of {} frames; {}% of the screen redrawn a frame",
                st_card.0 / n / 1000, st_card.1 / n / 1000, st_card.2 / n / 1000, st_timed,
                st_pixels * 100 / st_frames / (rig.sc_w as u64 * rig.sc_h as u64));
            if st_flips.0 != 0 {
                crate::log_println!("  desktop: {} of them flips, on the glass {} us after they were asked for, {} us at \
                    most; {} missed a blank", st_flips.0, st_flips.1 / st_flips.0, st_flips.2, st_flips.3);
            }
            st_flips = (0, 0, 0, 0);
            (st_card, st_timed, st_pixels) = ((0, 0, 0), 0, 0);
            stat_at = crate::time::cycles();
            (st_frames, st_compose, st_compose_max, st_vblank, st_naps, st_bytes) =
                (0, 0, 0, 0, 0, 0);
            st_copies = 0;
            (st_polls, st_unreached) = (0, 0);
        }
    }
}

/// Until when the compositor naps short: a program the card draws for
/// presented recently. A cycle-counter reading.
static HURRY_UNTIL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Whether a program the card draws for presented in the last tenth of a
/// second.
pub(crate) fn presenting() -> bool {
    crate::time::cycles() < HURRY_UNTIL.load(core::sync::atomic::Ordering::Relaxed)
}

/// A program presented a frame: the compositor checks for damage every
/// millisecond for the next tenth of a second, instead of every four.
pub(crate) fn hurry() {
    HURRY_UNTIL.store(crate::time::cycles() + crate::time::ms(100),
                      core::sync::atomic::Ordering::Relaxed);
}

/// A resident frame died. Give the console the glass back first, so
/// the report lands somewhere a person can read it.
fn desktop_frame_failed(rig: &Rig, frame: u32, what: &str) {
    use core::sync::atomic::Ordering;
    DESKTOP_RUN.store(false, Ordering::Release);
    crate::screen::windowed(false);
    crate::println!("  resident frame {} never {}; the desktop stops \
        and the console has the glass back. Asking the MMU:",
        frame, what);
    what_the_mmu_faulted_on(&rig.card);
}

/// Whether the desktop is pumping keys into session queues - the
/// terminal module asks before falling back to the raw hardware.
pub fn desktop_routes_input() -> bool {
    DESKTOP_RUN.load(core::sync::atomic::Ordering::Acquire)
}

/// Whether a place is in a window pane's own picture: inside the pane,
/// and not on the grip in its corner, which is the desktop's.
fn in_picture(p: &Pane, x: i32, y: i32) -> bool {
    p.session >= 10 && x >= p.x && x < p.x + p.w && y >= p.y && y < p.y + p.h
        && !(x >= p.x + p.w - p.grip() && y >= p.y + p.h - p.grip())
}

/// The window surface whose picture a place on the screen is in: the
/// pane on top there, if it is a window's and the place is in its picture
/// and not on the frame the desktop draws round it.
pub fn pane_window_at(x: i32, y: i32) -> Option<usize> {
    let s = pane_at(x, y)? as usize;
    let p = PANES.lock().iter().rfind(|p| p.session as usize == s && p.holds(x, y)).copied()?;
    in_picture(&p, x, y).then(|| s - 10)
}

/// The pane a place on the screen is on, by what it shows: the one on
/// top there, passing over a layered window where it drew nothing - a
/// press there is for what is under it, as on Windows. The panes are
/// copied out first: whether a window drew something at a place is the
/// windows' to say, and they are not asked with the panes held.
fn pane_at(x: i32, y: i32) -> Option<u8> {
    let (panes, n) = {
        let held = PANES.lock();
        let mut panes = [None; PANES_MOST];
        let n = held.len().min(PANES_MOST);
        for (to, p) in panes.iter_mut().zip(held.iter().rev()) {
            *to = Some(*p);
        }
        (panes, n)
    };
    panes[..n].iter().flatten().find(|p| {
        p.holds(x, y) && !(p.through && in_picture(p, x, y)
            && crate::window::clear_on_surface(p.session as usize - 10, x - p.x, y - p.y))
    }).map(|p| p.session)
}

/// Where a window surface's pane has its picture on the screen.
pub fn pane_place(k: usize) -> Option<(i32, i32)> {
    PANES.lock().iter().find(|p| p.session as usize == 10 + k).map(|p| (p.x, p.y))
}

/// A program brought its window to the front: its pane is the one in
/// front, and goes on top with the window that owns it and what it owns.
/// `owners` is `window::owners_by_surface`.
pub fn win_pane_raise(k: usize, owners: &[Option<usize>; crate::window::SURFACES]) {
    let mut held = PANES.lock();
    let Some(i) = held.iter().position(|p| p.session as usize == 10 + k) else { return };
    // Asked for by its program, so it is quiet no longer. Nothing to do
    // for the pane already in front with nothing out of its place.
    let was: Vec<u8> = held.iter().map(|p| p.session).collect();
    let in_front = front_index(&held) == Some(i);
    raise_pane(&mut held, i, owners);
    if in_front && held.iter().map(|p| p.session).eq(was.iter().copied()) {
        return;
    }
    drop(held);
    panes_bump();
}

/// A window's program asked for it to be blended another way, or the
/// card began to draw it: its pane is blended so from the next frame.
pub fn win_pane_blend(k: usize, blend: crate::window::Blend, through: bool) {
    let mut held = PANES.lock();
    let Some(p) = held.iter_mut().find(|p| p.session as usize == 10 + k) else { return };
    if p.blend == blend && p.through == through {
        return;
    }
    p.blend = blend;
    p.through = through;
    drop(held);
    say_blend(k, blend);
    panes_bump();
}

/// How a window's pane is blended, in the log: after a boot on the
/// laptop, whether each window that asked to be seen through was.
fn say_blend(k: usize, blend: crate::window::Blend) {
    match blend {
        crate::window::Blend::Solid => crate::log_println!("  desktop: the window on surface {} is drawn whole", k),
        crate::window::Blend::Pixels => crate::log_println!("  desktop: the window on surface {} is blended by             its own pixels' alpha", k),
        crate::window::Blend::Constant(a) => crate::log_println!("  desktop: the window on surface {} is blended             by {} of 255 over all of it", k, a),
    }
}

/// A window was told which window owns it: every pane goes above the
/// pane of the window that owns its own.
pub fn win_panes_settle(owners: &[Option<usize>; crate::window::SURFACES]) {
    let mut held = PANES.lock();
    let was: Vec<u8> = held.iter().map(|p| p.session).collect();
    for s in was.iter() {
        if let Some(i) = held.iter().position(|p| p.session == *s) {
            settle_pane(&mut held, i, owners);
        }
    }
    let moved = !held.iter().map(|p| p.session).eq(was.iter().copied());
    drop(held);
    if moved {
        panes_bump();
    }
}

/// A program moved its window: its pane goes there, kept where its title
/// can still be caught, as a drag keeps it.
pub fn win_pane_move(k: usize, x: i32, y: i32) {
    let (sw, sh, _) = crate::screen::panel();
    let (sw, sh) = (sw as i32, sh as i32);
    let mut held = PANES.lock();
    if let Some(p) = held.iter_mut().find(|p| p.session as usize == 10 + k) {
        // A window with no frame has no title to catch it by and is its
        // program's to place: only kept on the screen.
        if p.bare {
            p.x = x.clamp(1 - p.w, sw - 1);
            p.y = y.clamp(0, sh - 1);
        } else {
            p.x = x.clamp(120 - p.w, sw - 120);
            p.y = y.clamp(PANE_TITLE, sh - 24);
        }
    }
    drop(held);
    panes_bump();
}

/// A win32 window took surface `k`: give it a pane. Codes 10 and up
/// in Pane::session are window surfaces; the compositor samples
/// their TICs and anchors their crop to the top, where a window's
/// pixels start.
///
/// `quiet` is a window shown without being made the one in front, and
/// `bare` one with no frame round it; `blend` and `through` are how it
/// is put over what is under it, and `owners` which windows own which
/// (`window::owners_by_surface`): the pane goes on top, under what its
/// window owns, and brought to the front takes the window that owns it
/// up with it.
#[allow(clippy::too_many_arguments)]
pub fn win_pane_open(k: usize, x: usize, y: usize, w: usize,
                     h: usize, quiet: bool, bare: bool, blend: crate::window::Blend, through: bool,
                     owners: &[Option<usize>; crate::window::SURFACES]) {
    use core::sync::atomic::Ordering;
    if !DESKTOP_RUN.load(Ordering::Acquire) {
        return;
    }
    let mut held = PANES.lock();
    if held.iter().any(|p| p.session as usize == 10 + k) {
        return;
    }
    // There is a pane for the console, for each session and for each
    // surface, so this is never so; were it ever, the window would be
    // on a surface and nowhere on the screen, and nothing would say.
    if held.len() >= PANES_MOST {
        let panes = held.len();
        drop(held);
        crate::log_println!("  window surface {} has no pane, all {} are in use: its window \
            is not on the screen", k, panes);
        return;
    }
    held.push(Pane {
        x: x as i32,
        y: (y as i32).max(if bare { 0 } else { PANE_TITLE }),
        w: w as i32,
        h: h as i32,
        session: (10 + k) as u8,
        quiet,
        bare,
        fronted: 0,
        blend,
        through,
    });
    let i = held.len() - 1;
    if quiet {
        settle_pane(&mut held, i, owners);
    } else {
        raise_pane(&mut held, i, owners);
    }
    drop(held);
    if blend != crate::window::Blend::Solid {
        say_blend(k, blend);
    }
    panes_bump();
}

/// A program's window changed size by its own doing: its pane follows.
pub fn win_pane_fit(k: usize, w: usize, h: usize) {
    let mut held = PANES.lock();
    if let Some(p) = held.iter_mut().find(|p| p.session as usize == 10 + k) {
        p.w = w as i32;
        p.h = h as i32;
    }
    drop(held);
    panes_bump();
}

/// The window hid or died; its pane goes, its surface stays claimed
/// by whoever owns it.
pub fn win_pane_close(k: usize) {
    let mut held = PANES.lock();
    held.retain(|p| p.session as usize != 10 + k);
    drop(held);
    panes_bump();
}

/// The panic handler's hook: stop the compositor without waiting on
/// it. The screen's own `abandon_window` runs beside this.
pub fn desktop_halt() {
    DESKTOP_RUN.store(false, core::sync::atomic::Ordering::SeqCst);
}

pub(crate) fn desktop_runs() -> bool {
    DESKTOP_RUN.load(core::sync::atomic::Ordering::SeqCst)
}

/// Takes the resident desktop down properly, for poweroff: stop the
/// thread, give the console the glass back, then settle the account
/// with the firmware - off the runlist, objects freed youngest first,
/// the page directory taken back, the address space and client freed,
/// and the goodbye the bringup skipped.
pub fn desktop_shutdown() {
    use crate::gsp::{alloc, send};
    use crate::gsp::alloc::channel;
    use crate::gsp::control;
    use core::sync::atomic::Ordering;

    if DESKTOP.lock().is_none() {
        return;
    }
    // The kernel's own channel first, while the firmware conversation
    // is still there to free it through.
    crate::cardpower::leave();
    crate::gpu::shut_down();
    // Whoever typed poweroff - a session shell included - reports to
    // the console from here on: the canvases are about to stop being
    // presented, and the teardown's account belongs on the glass.
    crate::thread::set_terminal(0);
    DESKTOP_RUN.store(false, Ordering::Release);
    let began = crate::time::cycles();
    while !DESKTOP_STOPPED.load(Ordering::Acquire)
        && crate::time::ms_since(began) < 300
    {
        crate::thread::arm(crate::thread::Wait::Until(
            crate::time::cycles() + crate::time::ms(2)));
        crate::thread::sleep();
    }
    crate::scanout::stopping();
    crate::screen::windowed(false);
    crate::println!("  the desktop is down after {} frame(s); the \
        console has the glass back.",
        DESKTOP_FRAMES.load(Ordering::Acquire));
    crate::scanout::leave();

    let desk = DESKTOP.lock().take();
    // Two seconds for whoever is mid-conversation to finish; a
    // conversation held longer than that is stuck, and the goodbye is
    // skipped rather than waited for for ever - the machine still goes
    // off, and the log below still gets written.
    let rpc = match crate::thread::hold_for(&DESKTOP_RPC, 2000) {
        Some(_) if firmware_gone() => {
            crate::println!("  the firmware stopped answering; the goodbye is skipped");
            None
        }
        Some(mut held) => held.take(),
        None => {
            crate::println!("  the firmware conversation is held and has not been let go in \
                2 s - something is stuck inside a call; the goodbye is skipped");
            None
        }
    };
    let (Some(desk), Some(rpc)) = (desk, rpc) else {
        crate::println!("  but the teardown's machinery is not all \
            here, so the channel outlives this boot.");
        return;
    };
    let DesktopRpc { block_at, mut link, regions_at, app_version } = rpc;
    let card = desk.card;
    let plan = crate::gsp::shared::plan();
    crate::println!("  settling the account with the firmware:");

    // The handles, as build_a_channel named them.
    const CHANNEL: u32 = alloc::OUR_PREFIX | 0x0030;
    const ENGINE_OBJECT: u32 = alloc::OUR_PREFIX | 0x0031;
    const GR_OBJECT: u32 = alloc::OUR_PREFIX | 0x0032;
    const COMPUTE_OBJECT: u32 = alloc::OUR_PREFIX | 0x0033;

    // Off the runlist first: freeing a channel the hardware may be
    // looking at is not a courtesy anyone extends twice.
    let mut sp = [0u8; channel::SCHEDULE_BYTES];
    if let Some(sn) = channel::schedule_params(&mut sp, false) {
        let mut call = [0u8; control::BYTES + 8];
        if let Some(len) = control::build(&mut call, alloc::OUR_CLIENT,
                                          CHANNEL, channel::SCHEDULE,
                                          &sp[..sn]) {
            let answered = ask_the_firmware(&card, block_at, &plan,
                                            &mut link, regions_at,
                                            app_version,
                                            send::GSP_RM_CONTROL,
                                            &call[..len], 8000);
            match answered.as_ref()
                .and_then(|(_, r)| control::answer(r))
            {
                Some((0, _)) => crate::println!("    off the runlist: \
                    NV_OK"),
                Some((e, _)) => crate::println!("    the unschedule was \
                    refused: {:#010x} ({})", e, send::result_name(e)),
                None => crate::println!("    no answer to the \
                    unschedule."),
            }
        }
    }
    let mut undo = |what: &str, handle: u32, link: &mut Link| {
        let mut fb = [0u8; alloc::free::BYTES];
        if let Some(fl) = alloc::free::build(&mut fb, alloc::OUR_CLIENT,
                                             0, handle) {
            if let Some((_, r)) = ask_the_firmware(&card, block_at,
                                                   &plan, link,
                                                   regions_at,
                                                   app_version,
                                                   send::FREE,
                                                   &fb[..fl], 8000) {
                match alloc::free::answer(&r) {
                    Some(0) => crate::println!("    the {} is freed.",
                                               what),
                    Some(e) => crate::println!("    the {} would not \
                        free: {:#010x} ({})", what, e,
                        send::result_name(e)),
                    None => {}
                }
            }
        }
    };
    undo("compute object", COMPUTE_OBJECT, &mut link);
    undo("3D object", GR_OBJECT, &mut link);
    undo("copy engine", ENGINE_OBJECT, &mut link);
    undo("channel", CHANNEL, &mut link);
    if desk.handed {
        take_back_the_page_directory(&card, block_at, &plan, &mut link,
                                     regions_at, app_version,
                                     desk.vaspace);
    }
    undo("address space", desk.vaspace, &mut link);
    undo("client", alloc::OUR_CLIENT, &mut link);
    say_goodbye(&card, block_at, &plan, &mut link, regions_at,
                app_version);

    // Leaked for the same reason the bringup leaked it: the card may
    // hold physical pointers into all of it, and this kernel has no
    // way to know the firmware has finished with them.
    core::mem::forget(desk.memory);
}

/// Ten seconds of a desktop that is really there.
///
/// The first desktop frame sampled the scanout - a photograph of the
/// console. This samples the console's shadow in host memory: the
/// same pages the console is writing while the loop runs, so every
/// line printed lands inside the window live, including the lines
/// narrating the loop itself. Wallpaper, border, window and pointer,
/// composed at the panel's own pace, presented behind the beam. This
/// is what the machine will look like when the loop never stops.
fn the_living_desktop(card: &crate::nvidia::Card, memory: &ChannelMemory,
                      usermode: u32, token: u32, gr_class_engine: u32,
                      ce_class_engine: Option<u32>) -> bool {
    use crate::gsp::gpfifo;

    // A mouse that answers the poll is attached, moved or not; the
    // rig writes the pointer's image, TIC and handle itself, so this
    // phase stands alone.
    let mouse = crate::usb::poll_mouse().is_some();
    let mut rig = match Rig::build(card, memory, usermode, token,
                                   gr_class_engine, ce_class_engine,
                                   mouse) {
        RigBuild::Missing => return true,
        RigBuild::Broken => return false,
        RigBuild::Ready(r) => r,
    };

    crate::println!("    the living desktop: ten seconds of wallpaper, \
        border and pointer - and the console in a window, staged out \
        of the very pages these words are being written into");

    // The probe and the witnesses below read through the rig's own
    // numbers, so the two tell one story.
    let (ce, con_va, con_h, con_pitch) =
        (rig.ce, rig.con_va, rig.con_h, rig.con_pitch);
    let (sc_pitch, sc_w, sc_h) = (rig.sc_pitch, rig.sc_w, rig.sc_h);
    let base = rig.base;

    // Before the loop, the mapping itself is interrogated: the copy
    // engine reads 64 bytes with ink in them out of CONSOLE_VA into a
    // scratch corner of the shared page - a destination this channel
    // writes semaphores to every frame, so a fault here can only be
    // the read. The first attempt wrote its answer into the texture
    // page, which is mapped read-only, and the fault it earned wedged
    // the channel and took frame zero with it; the probe now bails
    // out of the whole phase on failure instead of composing on a
    // dead channel, with the MMU's own account printed.
    {
        let surface = crate::screen::console_surface();
        let mut ink = 0u64;
        let mut found = false;
        let mut cpu = [0u32; 16];
        if let Some((addr, _, _, _)) = surface {
            let s = unsafe {
                core::slice::from_raw_parts(
                    addr as *const u8, (con_pitch * con_h) as usize)
            };
            let mut i = 0usize;
            while i + 64 <= s.len() {
                if s[i..i + 64].iter().any(|&b| b != 0) {
                    ink = i as u64;
                    found = true;
                    // Captured here, before anything prints. Printing
                    // scrolls the console and compose rewrites the
                    // shadow, so the bytes under comparison move the
                    // moment the probe narrates itself - the last
                    // boot's probe printed between the scan and the
                    // copy, and both engines dutifully read the same
                    // zeros out of a line that had already scrolled
                    // away.
                    for (n, slot) in cpu.iter_mut().enumerate() {
                        *slot = unsafe {
                            core::ptr::read_volatile(
                                (addr + i + n * 4) as *const u32)
                        };
                    }
                    break;
                }
                i += 64;
            }
        }
        // The copy also goes out before any print, for the same
        // reason; the talking happens once the evidence is in hand.
        let probe = gpfifo::ce_blit(
            ce, con_va + ink,
            memory.shared_va + shared_page::PROBE_AT, 64, 1,
            memory.shared_va + shared_page::CLEAR_SEMAPHORE_AT,
            0xd1a6_0001);
        let fired = rig.fire(&probe, shared_page::PUSH_AT,
                             shared_page::CLEAR_SEMAPHORE_AT, 0xd1a6_0001);
        // Who is lying is decided by where the ink is. No surface now
        // when the mapping found one at channel setup, or a shadow
        // with no ink at all while the screen visibly shows text,
        // each name their own suspect before the copy engine speaks.
        crate::println!("      at probe time the surface is {}, and \
            the CPU {} ink {}",
            match surface {
                Some((a, _, _, _)) =>
                    ::alloc::format!("at {:#x}", a),
                None => ::alloc::format!("GONE"),
            },
            if found { "found" } else { "found NO" },
            if found {
                ::alloc::format!("at offset {:#x}", ink)
            } else {
                ::alloc::format!("in the whole shadow")
            });
        if fired {
            let mut gpu = [0u32; 16];
            for (n, slot) in gpu.iter_mut().enumerate() {
                *slot = unsafe {
                    core::ptr::read_volatile(
                        base.add(shared_page::PROBE_AT as usize + n * 4)
                            as *const u32)
                };
            }
            // Print from the first word that holds ink, so a
            // disagreement shows itself in the numbers printed.
            let w = cpu.iter().position(|&v| v != 0)
                .unwrap_or(0).min(12);
            crate::println!("      the copy engine read {:#010x} \
                {:#010x} {:#010x} {:#010x} out of the shadow's pages; \
                the CPU captured {:#010x} {:#010x} {:#010x} {:#010x} \
                at scan time, before printing could move them - the \
                mapping {}", gpu[w], gpu[w + 1], gpu[w + 2], gpu[w + 3],
                cpu[w], cpu[w + 1], cpu[w + 2], cpu[w + 3],
                if gpu == cpu && found {
                    "tells both the same story"
                } else if gpu == cpu {
                    "agrees, though only on empty bytes"
                } else {
                    "shows the engines something else"
                });
        } else {
            crate::println!("      the mapping probe never completed - \
                reading CONSOLE_VA is itself the fault, and the \
                channel is wedged. Asking the MMU:");
            what_the_mmu_faulted_on(card);
            return false;
        }
    }

    const FRAMES: u32 = 1650;
    let mut witness: Option<u32> = None;
    let began = crate::time::cycles();
    for frame in 0..FRAMES {
        let _ = rig.cursor();
        let payload = 0xde50_0000 | frame;
        if !rig.compose(payload) {
            crate::println!("      frame {} never composed; the desktop \
                stops here. Asking the MMU:", frame);
            what_the_mmu_faulted_on(card);
            return false;
        }
        rig.wait_vblank_spin();
        if !rig.present_frame(payload) {
            crate::println!("      frame {} never presented; the \
                desktop stops here. Asking the MMU:", frame);
            what_the_mmu_faulted_on(card);
            return false;
        }

        // The narration is the demonstration: each of these lines is
        // written into the console's shadow by the CPU and sampled
        // back out of it by the card, onto the glass, inside the
        // window it describes.
        match frame {
            330 => crate::println!("      frame 330: these words went \
                into host memory and the card is reading them back \
                through the window you are watching."),
            660 => {
                // The narration prints first. Printing scrolls the
                // console and compose rewrites the shadow from the
                // console layer, so a square blitted before the print
                // is erased within the same frame - which is exactly
                // what the last boot's witness then read off the
                // glass: live console background, black. Nothing else
                // prints until the glass is read at frame 990, so the
                // square holds.
                crate::println!("      frame 660: a red square goes \
                    into the shadow right after this line - it should \
                    hold in the window's upper left through frame \
                    990.");
                let mut px = ::alloc::vec![0u8; 64 * 64 * 4];
                for c in px.chunks_exact_mut(4) {
                    c.copy_from_slice(&[0, 0, 255, 255]);
                }
                if let Some(s) = crate::screen::SCREEN.lock().as_mut() {
                    s.blit_bgra(100, 100, 64, 64, &px);
                }
            }
            990 => {
                // The square's center (132,132) through the window's
                // mapping, read off the presented glass.
                let wx = (8 * sc_w as u64 + 84 * 132) / 100;
                let wy = (85 * sc_h as u64 + 830 * 132) / 1000;
                witness = crate::gsp::regs::pramin::read(
                    card, wy * sc_pitch as u64 + wx * 4);
            }
            _ => {}
        }
    }
    let elapsed_ms = crate::time::ms_since(began).max(1);
    let fps = (FRAMES as u64 * 1000) / elapsed_ms;

    let corner = crate::gsp::regs::pramin::read(
        card, 16 * sc_pitch as u64 + 16 * 4);
    let close = |got: Option<u32>, want: u32| -> bool {
        let Some(got) = got else { return false };
        let d = |sh: u32| {
            ((got >> sh) & 0xff) as i32 - ((want >> sh) & 0xff) as i32
        };
        d(0).abs() <= 3 && d(8).abs() <= 3 && d(16).abs() <= 3
    };
    let witness_ok = close(witness, 0xffff_0000);
    let corner_ok = close(corner, DESKTOP_CORNER.load(
        core::sync::atomic::Ordering::Acquire));
    crate::println!("      {} frames in {} ms - {} a second. The red \
        square read back {:#010x} through the window; the wallpaper \
        corner {:#010x}.", FRAMES, elapsed_ms, fps,
        witness.unwrap_or(0), corner.unwrap_or(0));
    if witness_ok && corner_ok {
        crate::println!("      **the desktop is alive.** The console in \
            the window is not a capture - it is the console, read out \
            of the pages it writes, while it writes them. What remains \
            is to never stop.");
        true
    } else {
        crate::println!("      the loop ran but the probes disagree - \
            the window is not showing the live shadow, or the \
            wallpaper arithmetic moved.");
        false
    }
}

/// Ten seconds of the compositor's heartbeat.
///
/// Each frame: compose - a full-screen clear and the triangle, drawn
/// into the back buffer the panel never scans - then wait for the
/// panel's own vertical blank, then let the copy engine move the
/// finished frame to the glass while the beam is away. The vblank
/// line is three BAR0 registers the GSP-era reference driver uses
/// the same way; no firmware object is allocated and the console's
/// scanout is never reconfigured.
///
/// The ring wraps for the first time here - twelve hundred entries
/// through thirty-two slots, safe because every submission retires
/// before the next. The measurement rides along: the hardware's
/// compose time, the copy's time, and the panel's real refresh rate,
/// which nothing in this kernel has ever known before.
fn dance(card: &crate::nvidia::Card, memory: &ChannelMemory,
         usermode: u32, token: u32, gr_class_engine: u32,
         ce_class_engine: Option<u32>) -> bool {
    use crate::gsp::gpfifo::{self, draw};
    use crate::gsp::regs::vblank;
    use core::sync::atomic::{fence, Ordering};

    let Some((sc_va, sc_pitch, sc_w, sc_h)) = memory.scanout else {
        return true;
    };
    let Some((vs_va, fs_va)) = memory.shaders else {
        return true;
    };

    const FRAMES: u32 = 600;
    /// Degrees per frame, times two.
    const HALF_DEGREES: u32 = 3;

    let blit = match (memory.back, ce_class_engine) {
        (Some(back_va), Some(ce)) => Some((back_va, ce)),
        _ => None,
    };

    // Find the head whose vblank pulses. The panel is almost always
    // head 0, but asking costs forty milliseconds once and removes
    // the guess: arm each head in turn and watch for the latch.
    let mut head = None;
    if blit.is_some() {
        'heads: for h in 0..4u64 {
            vblank::arm(card, h);
            let began = crate::time::cycles();
            while crate::time::ms_since(began) < 40 {
                if vblank::pulse(card, h) {
                    head = Some(h);
                    break 'heads;
                }
                core::hint::spin_loop();
            }
        }
        match head {
            Some(h) => crate::println!("    head {}'s vertical blank \
                answers; frames will move to the glass while the beam \
                is away", h),
            None => crate::println!("    no head's vertical blank \
                answered in 160 ms; the dance runs unsynced"),
        }
    }

    crate::println!("    and now it dances: {} frames, a fresh clear and \
        a fresh triangle each{}", FRAMES,
        if blit.is_some() {
            ", composed on the back buffer"
        } else {
            ", straight onto the scanout - no back buffer this boot"
        });

    // The compose stream, once: clear to black, then the draw. With a
    // back buffer both aim there; without one, at the glass, tearing
    // and all, because a dance that cannot happen is worse than one
    // with seams.
    let draw_at = match blit {
        Some((back_va, _)) => back_va,
        None => sc_va,
    };
    let target = gpfifo::ClearTarget {
        va: draw_at,
        pitch: sc_pitch,
        height: sc_h,
    };
    let black = [0u32, 0, 0, 0x3f80_0000];
    let clear = gpfifo::gr_clear(
        gr_class_engine, &target, (0, 0, sc_w, sc_h), black,
        memory.shared_va + shared_page::SCANOUT_SEMAPHORE_AT, 0xdac0_0000);
    let triangle = draw::Triangle {
        class_engine: gr_class_engine,
        target: gpfifo::ClearTarget {
            va: draw_at,
            pitch: sc_pitch,
            height: sc_h,
        },
        width: sc_w,
        height: sc_h,
        zero_va: memory.shared_va + shared_page::ZERO_AT,
        vertex_buffer_va: memory.shared_va + shared_page::VERTEX_AT,
        vertex_bytes: 36,
        vs_va,
        vs_registers: crate::shaders::VERTEX_REGISTERS,
        vs_prefetch: crate::shaders::prefetch(crate::shaders::VERTEX.len()),
        fs_va,
        fs_registers: crate::shaders::FRAGMENT_REGISTERS,
        fs_prefetch: crate::shaders::prefetch(
            crate::shaders::FRAGMENT.len()),
        semaphore_va: memory.shared_va
            + shared_page::SCANOUT_DRAW_SEMAPHORE_AT,
        payload: 0,
    };
    let mut compose = clear.to_vec();
    compose.extend_from_slice(&draw::stream(&triangle));

    // The pointer, if a mouse came up: an arrow, alpha-blended over
    // the frame, its vertices rewritten each frame from the mouse's
    // accumulated motion. The poll here also discards whatever the
    // mouse gathered while nobody was asking. The arrow image lives in
    // the spare half of the texture carve's descriptor page as TIC 3,
    // with its one-word handle past the console's. Both draws report
    // to the same semaphore; the pointer draws last, so the payload
    // the fence waits on is patched into its report and the triangle's
    // writes a harmless zero first.
    let mut pointer = match (memory.quad_shaders, memory.texture,
                             crate::usb::poll_mouse()) {
        (Some(q), Some(t), Some(_)) => Some((q, t)),
        _ => None,
    };
    if let Some(((qv_va, qf_va), (tex_phys, tex_va))) = pointer {
        let arrow = arrow_pixels();
        let tic = gpfifo::tex::tic_2d_linear(tex_va + 0x40400, 16, 24,
                                             64);
        let mut entry = [0u8; 32];
        for (n, w) in tic.iter().enumerate() {
            entry[n * 4..n * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        if !crate::gsp::regs::pramin::write(card, tex_phys + 0x40400,
                                            &arrow)
            || !crate::gsp::regs::pramin::write(card,
                                                tex_phys + 0x40060,
                                                &entry)
            || !crate::gsp::regs::pramin::write(card,
                                                tex_phys + 0x40a00,
                                                &3u32.to_le_bytes())
        {
            crate::println!("      the arrow would not write; the dance \
                runs without a pointer.");
            pointer = None;
        } else {
            let cursor = draw::TexturedQuad {
                scissor: None,
                class_engine: gr_class_engine,
                target: gpfifo::ClearTarget {
                    va: draw_at,
                    pitch: sc_pitch,
                    height: sc_h,
                },
                width: sc_w,
                height: sc_h,
                zero_va: memory.shared_va + shared_page::ZERO_AT,
                vertex_buffer_va: memory.shared_va
                    + shared_page::VERTEX2_AT,
                vs_va: qv_va,
                vs_registers: crate::shaders::QUAD_VERTEX_REGISTERS,
                vs_prefetch: crate::shaders::prefetch(
                    crate::shaders::QUAD_VERTEX.len()),
                fs_va: qf_va,
                fs_registers: crate::shaders::QUAD_FRAGMENT_REGISTERS,
                fs_prefetch: crate::shaders::prefetch(
                    crate::shaders::QUAD_FRAGMENT.len()),
                tic_pool_va: tex_va + 0x40000,
                tsc_pool_va: tex_va + 0x40100,
                descriptor_va: tex_va + 0x40a00,
                descriptor_slot: crate::shaders::QUAD_TEXTURE_SLOT,
                tic_limit: 3,
                blend: draw::Blend::Alpha,
        vertices: 6,
                semaphore_va: memory.shared_va
                    + shared_page::SCANOUT_DRAW_SEMAPHORE_AT,
                payload: 0,
            };
            compose.extend_from_slice(&draw::textured(&cursor));
            crate::println!("    and an arrow rides the frames - the \
                mouse is live, move it");
        }
    }
    let compose_payload_at = compose.len() - 2;
    let compose_offset = (shared_page::SCANOUT_DRAW_PUSH_AT - 4096) as usize;
    if compose_offset + compose.len() * 4 > 4096 {
        crate::println!("      the compose stream does not fit its page.");
        return false;
    }

    // The present, once: a fence on the draw's semaphore - belt and
    // braces, the processor also waits - then the copy and its own
    // signature. It reuses the one-shot draw's slice of the page,
    // which has done its work by now.
    let mut present = ::alloc::vec::Vec::new();
    if let Some((back_va, ce)) = blit {
        present.extend_from_slice(&gpfifo::acquire(
            memory.shared_va + shared_page::SCANOUT_DRAW_SEMAPHORE_AT, 0));
        present.extend_from_slice(&gpfifo::ce_blit(
            ce, back_va, sc_va, sc_pitch, sc_h,
            memory.shared_va + shared_page::DANCE_SEMAPHORE_AT, 0));
    }
    // acquire's payload is its fourth word; the copy's is the
    // fifteenth of its own seventeen.
    let present_payloads = [3usize, 6 + 14];

    let base = memory.shared.at.as_mut_ptr::<u8>();
    let push2 = memory.push2.at.as_mut_ptr::<u8>();
    let userd = memory.userd.at.as_mut_ptr::<u8>();

    // One more submission on the already-running channel, wrapping
    // the ring as it goes.
    let fire = |words: &[u32], page_offset: usize, sem_at: u64,
                payload: u32| -> bool {
        let push_va = memory.shared_va + 4096 + page_offset as u64;
        unsafe {
            let push = push2.add(page_offset) as *mut u32;
            for (n, word) in words.iter().enumerate() {
                core::ptr::write_volatile(push.add(n), *word);
            }
            core::ptr::write_volatile(
                base.add(sem_at as usize) as *mut u32, 0);
            let put = core::ptr::read_volatile(
                userd.add(gpfifo::GP_PUT) as *const u32);
            let slot = put % shared_page::RING_ENTRIES;
            let (lo, hi) = gpfifo::entry(push_va, words.len() as u32);
            let ring = (base.add(shared_page::RING_AT as usize)
                as *mut u32).add(slot as usize * 2);
            core::ptr::write_volatile(ring, lo);
            core::ptr::write_volatile(ring.add(1), hi);
            fence(Ordering::SeqCst);
            core::ptr::write_volatile(
                userd.add(gpfifo::GP_PUT) as *mut u32,
                (put + 1) % shared_page::RING_ENTRIES);
            fence(Ordering::SeqCst);
        }
        card.write(usermode as u64 + DOORBELL_IN_USERMODE as u64, token);
        let submitted = crate::time::cycles();
        loop {
            let got = unsafe {
                core::ptr::read_volatile(
                    base.add(sem_at as usize) as *const u32)
            };
            if got == payload {
                return true;
            }
            if crate::time::ms_since(submitted) > 500 {
                return false;
            }
            core::hint::spin_loop();
        }
    };

    let aspect = sc_h as f32 / sc_w as f32;
    let began = crate::time::cycles();
    let mut compose_us = 0u64;
    let mut present_us = 0u64;
    // The pointer starts centered; motion and clicks are tallied for
    // the verdict, since a boot check cannot require a hand on the
    // mouse - it can only report what the hand did.
    let mut cx = sc_w as i32 / 2;
    let mut cy = sc_h as i32 / 2;
    let mut moved = 0u64;
    let mut clicks = 0u32;
    for frame in 0..FRAMES {
        let frame_began = crate::time::cycles();

        // Three vertices, 120 degrees apart, turning.
        let deg = (frame * HALF_DEGREES / 2) % 360;
        unsafe {
            let vb = base.add(shared_page::VERTEX_AT as usize) as *mut u32;
            for corner in 0..3u32 {
                let a = (deg + corner * 120) % 360;
                let sin = crate::audio::sine(a, 360, 32000) as f32 / 32000.0;
                let cos = crate::audio::sine((a + 90) % 360, 360, 32000)
                    as f32 / 32000.0;
                core::ptr::write_volatile(
                    vb.add(corner as usize * 3),
                    (cos * 0.7 * aspect).to_bits());
                core::ptr::write_volatile(
                    vb.add(corner as usize * 3 + 1),
                    (sin * 0.7).to_bits());
                core::ptr::write_volatile(
                    vb.add(corner as usize * 3 + 2), 0);
            }
        }

        if pointer.is_some() {
            if let Some((dx, dy, _, _, presses)) =
                crate::usb::poll_mouse()
            {
                cx = (cx + dx).clamp(0, sc_w as i32 - 1);
                cy = (cy + dy).clamp(0, sc_h as i32 - 1);
                moved += dx.unsigned_abs() as u64
                    + dy.unsigned_abs() as u64;
                clicks += presses;
            }
            // The arrow's tip at the pointer, the 16 by 24 image
            // doubled to 32 by 48 on the glass - the nearest-neighbour
            // sampler is the scaler.
            let x0 = cx as f32 / sc_w as f32 * 2.0 - 1.0;
            let y0 = cy as f32 / sc_h as f32 * 2.0 - 1.0;
            let x1 = (cx + 32).min(sc_w as i32) as f32
                / sc_w as f32 * 2.0 - 1.0;
            let y1 = (cy + 48).min(sc_h as i32) as f32
                / sc_h as f32 * 2.0 - 1.0;
            let v: [f32; 24] = [
                x0, y0, 0.0, 0.0,  x1, y0, 1.0, 0.0,  x0, y1, 0.0, 1.0,
                x1, y0, 1.0, 0.0,  x1, y1, 1.0, 1.0,  x0, y1, 0.0, 1.0,
            ];
            unsafe {
                let vb = base.add(shared_page::VERTEX2_AT as usize)
                    as *mut u32;
                for (n, f) in v.iter().enumerate() {
                    core::ptr::write_volatile(vb.add(n), f.to_bits());
                }
            }
        }

        let payload = 0xdac0_0000 | frame;
        compose[compose_payload_at] = payload;
        let t0 = crate::time::cycles();
        if !fire(&compose, compose_offset,
                 shared_page::SCANOUT_DRAW_SEMAPHORE_AT, payload) {
            crate::println!("      frame {} never composed; the dance \
                stops here.", frame);
            return false;
        }
        compose_us += crate::time::us_since(t0);

        if !present.is_empty() {
            // The finished frame waits for the beam to leave.
            if let Some(h) = head {
                let waited = crate::time::cycles();
                while !vblank::pulse(card, h) {
                    if crate::time::ms_since(waited) > 50 {
                        break;
                    }
                    core::hint::spin_loop();
                }
            }
            for &at in &present_payloads {
                present[at] = payload;
            }
            let t1 = crate::time::cycles();
            if !fire(&present, 0, shared_page::DANCE_SEMAPHORE_AT,
                     payload) {
                crate::println!("      frame {} never presented; the \
                    dance stops here.", frame);
                return false;
            }
            present_us += crate::time::us_since(t1);
        } else {
            // Unsynced and unbuffered: hold sixty a second by the
            // clock instead.
            while crate::time::ms_since(frame_began) < 16 {
                core::hint::spin_loop();
            }
        }
    }
    let elapsed_ms = crate::time::ms_since(began).max(1);
    let fps = (FRAMES as u64 * 1000) / elapsed_ms;
    crate::println!("      {} frames in {} ms - {} a second{}. Composing \
        took {} us a frame, presenting {} us.", FRAMES, elapsed_ms, fps,
        if head.is_some() {
            " paced by the panel's own blank, which makes that number \
             the panel's refresh rate, measured"
        } else {
            ""
        },
        compose_us / FRAMES as u64,
        if FRAMES > 0 && !present.is_empty() {
            present_us / FRAMES as u64
        } else {
            0
        });
    if pointer.is_some() {
        crate::println!("      and the pointer: {} counts of motion, {} \
            click(s){}.", moved, clicks,
            if moved == 0 {
                " - nobody moved it, which the driver cannot help"
            } else {
                " - a mouse this kernel read, on a frame it composed"
            });
    }
    true
}

/// Build a channel, bind an engine to it, and put it on a runlist.
///
/// Everything here is route-agnostic on purpose: it is handed an
/// address space and the GPU address the ring will be seen at, and does
/// not care whether the firmware mapped that page or this driver did.
/// That split is deliberate - the mapping question is still open, and
/// writing this against a decision not yet made would mean rewriting it
/// when the decision lands.
///
/// ## The order, and why it is this order
///
/// 1. **The channel**, under the **device**. Not the subdevice:
///    `resource_list.h` lists `Device` and `KernelChannelGroupApi` as
///    the only legal parents of `AMPERE_CHANNEL_GPFIFO_A`. That also
///    settles a question this driver carried for a while - a channel
///    group is *not* required for one channel, however reliably
///    NVIDIA's own driver makes one.
/// 2. **The engine object**, under the channel. `KernelChannel` is its
///    only legal parent.
/// 3. **Bind**, naming the engine. The header says this removes the
///    need to schedule separately, but scheduling is cheap and says
///    something distinct, so both are sent.
/// 4. **Schedule**, which is what puts it on the runlist and is the
///    first point at which the hardware could act on any of it.
///
/// Nothing is submitted here. A channel on a runlist with an empty ring
/// is the correct end state for this step: it proves the firmware built
/// a real channel without asking the GPU to execute anything out of
/// memory whose mapping is still in question.
fn build_a_channel(card: &crate::nvidia::Card, block_at: u64,
                   plan: &crate::gsp::shared::Plan, link: &mut Link,
                   regions_at: u64, app_version: u32,
                   memory: &ChannelMemory, vaspace: u32, ring_va: u64,
                   engine: u32, runlist: u32, usermode: u32,
                   ring_is_mapped: bool, full: bool)
    -> (bool, Option<(u32, u32, u32)>)
{
    use crate::gsp::alloc::{self, channel, copy_engine};
    use crate::gsp::{control, send};

    crate::println!("  building a channel:");

    // Filled in when every phase holds and the living desktop proved
    // itself: (token, graphics, copy engine) - what the resident
    // compositor needs that only this function knows. Some means the
    // teardown below is skipped and the channel stays up.
    let mut resident: Option<(u32, u32, u32)> = None;
    let mut desktop_ok = false;

    const CHANNEL: u32 = alloc::OUR_PREFIX | 0x0030;
    const ENGINE_OBJECT: u32 = alloc::OUR_PREFIX | 0x0031;
    // The host picks it, because the allocation does not hand one back.
    const CHANNEL_ID: u32 = 0;

    // ---- the channel ------------------------------------------------
    // A channel that will carry graphics is a graphics channel: the
    // engine type feeds the internal channel group the firmware wraps
    // around it. The copy engine coexists on the same runlist and is
    // still driven through subchannel 4, which is exactly the shape
    // of the vendor's own display push channel.
    let channel_engine = if memory.context.is_some() { 1 } else { engine };
    let setup = channel::Setup {
        vaspace,
        ring_va,
        ring_entries: shared_page::RING_ENTRIES,
        instance_at: memory.instance_at,
        userd_at: memory.userd.phys,
        method_at: memory.method_buffer.phys,
        method_bytes: memory.method_buffer.len as u64,
        engine: channel_engine,
        id: CHANNEL_ID,
        // The desktop's channel is the kernel's own.
        privileged: true,
    };
    let mut params = [0u8; channel::BYTES];
    let Some(n) = channel::build(&mut params, &setup) else {
        crate::println!("    the channel's parameters would not build.");
        return (false, None);
    };
    crate::println!("    handle {:#010x}, class {:#06x}, under the device \
        {:#010x} - not the subdevice, which is what the class table allows",
        CHANNEL, alloc::AMPERE_CHANNEL_GPFIFO_A, alloc::OUR_DEVICE);
    crate::println!("      ring at {:#x} in the card's address space, {} \
        entries, flags {:#010x} for channel {}", ring_va,
        shared_page::RING_ENTRIES, channel::flags_for(CHANNEL_ID, true), CHANNEL_ID);
    crate::println!("      instance block {:#x} in the card's memory, userd \
        {:#x} and a {} byte method buffer at {:#x} in the host's",
        memory.instance_at, memory.userd.phys, memory.method_buffer.len,
        memory.method_buffer.phys);

    let mut body = [0u8; alloc::BYTES + channel::BYTES];
    let Some(len) = alloc::build(&mut body, alloc::OUR_CLIENT, alloc::OUR_DEVICE,
                                 CHANNEL, alloc::AMPERE_CHANNEL_GPFIFO_A,
                                 &params[..n]) else {
        crate::println!("    the channel allocation would not build.");
        return (false, None);
    };
    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link,
                                            regions_at, app_version,
                                            send::GSP_RM_ALLOC, &body[..len],
                                            8000) else {
        return (false, None);
    };
    match alloc::answer(&reply) {
        Some((0, _)) => {
            crate::println!("      **made.** {:#010x} is a \
                channel, and ours.", CHANNEL);
            // What the firmware wrote back into the structure. The id
            // this driver asked for travels in the USERD index fields
            // of `flags`, and research says it is a hard demand the
            // firmware either honors or fails loudly - so the echo
            // should agree with what was sent, and a disagreement
            // would mean the doorbell token and the GPPut slot are
            // aimed at somebody else's channel.
            let w = |o: usize| reply.get(alloc::PARAMS + o..alloc::PARAMS + o + 4)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_le_bytes);
            if let (Some(flags), Some(cid)) =
                (w(channel::FLAGS), w(channel::CID))
            {
                let index = (flags >> 8) & 0x7;
                let page = (flags >> 12) & 0x1ff;
                crate::println!("      it echoed flags {:#010x} - userd \
                    index {} page {}, so channel id {} - and cid {}",
                    flags, index, page, page * 8 + index, cid);
            } else {
                crate::println!("      the echo is too short to carry the \
                    flags and cid, which is itself worth knowing: {} bytes.",
                    reply.len());
            }
        }
        Some((status, _)) => {
            crate::println!("      refused: {:#010x} ({}){}", status,
                send::result_name(status), why_a_memory_request_fails(status));
            return (false, None);
        }
        None => {
            crate::println!("      the reply is {} bytes, too short to be an \
                allocation answer.", reply.len());
            return (false, None);
        }
    }

    // From here on there is something to clean up, so every failure
    // path has to go through the free rather than returning.
    let mut good = true;

    // ---- the engine object ------------------------------------------
    let mut ce = [0u8; copy_engine::BYTES];
    if let Some(cn) = copy_engine::build(&mut ce, engine) {
        crate::println!("    a copy engine on it: handle {:#010x}, class \
            {:#06x}, version 1 so the engine type is read as the {} the \
            device table reported", ENGINE_OBJECT, alloc::AMPERE_DMA_COPY_B,
            engine);
        let mut eb = [0u8; alloc::BYTES + copy_engine::BYTES];
        if let Some(el) = alloc::build(&mut eb, alloc::OUR_CLIENT, CHANNEL,
                                       ENGINE_OBJECT, alloc::AMPERE_DMA_COPY_B,
                                       &ce[..cn]) {
            match ask_the_firmware(card, block_at, plan, link, regions_at,
                                   app_version, send::GSP_RM_ALLOC,
                                   &eb[..el], 8000) {
                Some((_, r)) => match alloc::answer(&r) {
                    Some((0, _)) => crate::println!("      **made.** There is \
                        a copy engine bound into our channel."),
                    Some((status, _)) => {
                        crate::println!("      refused: {:#010x} ({})", status,
                            send::result_name(status));
                        good = false;
                    }
                    None => good = false,
                },
                None => good = false,
            }
        }
    }

    // ---- the graphics context, promoted, and the 3D object ------------
    //
    // Order is the contract: the buffers go over first, then the
    // object whose construction makes the firmware build the golden
    // context image - its own FECS dance, no methods from this side.
    // The alloc's status is the primary debug signal for everything
    // graphics.
    const GR_OBJECT: u32 = alloc::OUR_PREFIX | 0x0032;
    let mut gr_alive = false;
    if good {
        if let Some(entries) = memory.context.as_ref() {
            use crate::gsp::control::gr;
            crate::println!("    promoting the context: nine buffers to the \
                firmware, for this channel, engine GR0");
            let mut p = ::alloc::vec![0u8; gr::PROMOTE_BYTES];
            if gr::begin(&mut p, alloc::OUR_CLIENT, CHANNEL, 9).is_some() {
                for (n, (id, phys, virt, size, init)) in
                    entries.iter().enumerate()
                {
                    gr::entry(&mut p, n, *id, *phys, *virt, *size, *init);
                }
                // At most a control call's body.
                let mut call = ::alloc::vec![0u8; control::BYTES
                    + gr::PROMOTE_BYTES];
                if let Some(len) = control::build(&mut call,
                                                  alloc::OUR_CLIENT,
                                                  alloc::OUR_SUBDEVICE,
                                                  gr::PROMOTE_CTX, &p) {
                    match ask_the_firmware(card, block_at, plan, link,
                                           regions_at, app_version,
                                           send::GSP_RM_CONTROL,
                                           &call[..len], 8000)
                        .and_then(|(_, r)| control::answer(&r)
                            .map(|(st, _)| st))
                    {
                        Some(0) => {
                            crate::println!("      **taken.** The firmware \
                                knows where this channel's graphics context \
                                lives.");
                            gr_alive = true;
                        }
                        Some(status) => crate::println!("      refused: \
                            {:#010x} ({})", status,
                            send::result_name(status)),
                        None => {}
                    }
                }
            }
        }
    }
    if gr_alive {
        // The allocation that makes the firmware build the golden
        // image. Zero parameters, like the reference drivers pass.
        crate::println!("    asking for the 3D engine itself: handle \
            {:#010x}, class {:#06x}, under the channel", GR_OBJECT,
            alloc::AMPERE_B);
        let mut body = [0u8; alloc::BYTES];
        match alloc::build(&mut body, alloc::OUR_CLIENT, CHANNEL, GR_OBJECT,
                           alloc::AMPERE_B, &[]) {
            Some(len) => {
                match ask_the_firmware(card, block_at, plan, link,
                                       regions_at, app_version,
                                       send::GSP_RM_ALLOC, &body[..len],
                                       12000)
                    .and_then(|(_, r)| alloc::answer(&r).map(|(st, _)| st))
                {
                    Some(0) => crate::println!("      **made.** The \
                        firmware built the golden context image for this \
                        part - the first graphics object this driver has \
                        ever held."),
                    Some(status) => {
                        crate::println!("      refused: {:#010x} ({})",
                            status, send::result_name(status));
                        gr_alive = false;
                    }
                    None => gr_alive = false,
                }
            }
            None => gr_alive = false,
        }
    }

    // The compute class, on the same context. Zero parameters, like
    // its sibling; its own handle, so the teardown can name it.
    const COMPUTE_OBJECT: u32 = alloc::OUR_PREFIX | 0x0033;
    let mut compute_alive = false;
    if gr_alive {
        crate::println!("    asking for the compute class: handle {:#010x}, \
            class {:#06x}, under the channel", COMPUTE_OBJECT,
            alloc::AMPERE_COMPUTE_B);
        let mut body = [0u8; alloc::BYTES];
        match alloc::build(&mut body, alloc::OUR_CLIENT, CHANNEL,
                           COMPUTE_OBJECT, alloc::AMPERE_COMPUTE_B, &[]) {
            Some(len) => {
                match ask_the_firmware(card, block_at, plan, link,
                                       regions_at, app_version,
                                       send::GSP_RM_ALLOC, &body[..len],
                                       12000)
                    .and_then(|(_, r)| alloc::answer(&r).map(|(st, _)| st))
                {
                    Some(0) => {
                        crate::println!("      **made.** The streaming \
                            multiprocessors have a name on this channel.");
                        compute_alive = true;
                    }
                    Some(status) => crate::println!("      refused: \
                        {:#010x} ({})", status, send::result_name(status)),
                    None => {}
                }
            }
            None => {}
        }
    }

    // ---- bind and schedule -------------------------------------------
    //
    // Both are controls on the channel itself, and both are small
    // enough that the interesting part is the `paramsSize`: two bytes
    // for the schedule, because `NvBool` is a byte and the structure
    // holds two of them with no padding. A four-byte size there would
    // describe a structure the firmware does not have.
    let mut say = |what: &str, cmd: u32, p: &[u8], link: &mut Link| -> bool {
        let mut call = [0u8; control::BYTES + 8];
        let Some(len) = control::build(&mut call, alloc::OUR_CLIENT, CHANNEL,
                                       cmd, p) else {
            crate::println!("    the {} would not build.", what);
            return false;
        };
        let Some((_, r)) = ask_the_firmware(card, block_at, plan, link,
                                            regions_at, app_version,
                                            send::GSP_RM_CONTROL, &call[..len],
                                            8000) else {
            return false;
        };
        match control::answer(&r) {
            Some((0, _)) => {
                crate::println!("      {}: NV_OK", what);
                true
            }
            Some((status, _)) => {
                crate::println!("      {}: refused, {:#010x} ({})", what,
                    status, send::result_name(status));
                false
            }
            None => false,
        }
    };

    if good {
        let mut bp = [0u8; channel::BIND_BYTES];
        if let Some(bn) = channel::bind_params(&mut bp, channel_engine) {
            good &= say("bind to the copy engine", channel::BIND, &bp[..bn],
                        link);
        }
    }
    if good {
        let mut sp = [0u8; channel::SCHEDULE_BYTES];
        if let Some(sn) = channel::schedule_params(&mut sp, true) {
            good &= say("schedule it on the runlist", channel::SCHEDULE,
                        &sp[..sn], link);
        }
    }

    if good {
        crate::println!("    so there is a channel on runlist {}, with a copy \
            engine on it, scheduled.", runlist);

        // The doorbell token, computed. It was asked for once -
        // GET_WORK_SUBMIT_TOKEN on the channel - and the firmware
        // refused with INVALID_STATE and tripped one of its own
        // assertions doing so (gspAssertCount moved), so the public
        // control is evidently not meant to be sent to the firmware
        // directly. The formula stands on better evidence anyway: the
        // boot that used token zero produced an MMU fault in *our*
        // channel's address space moments after the doorbell, which is
        // a wrong page table reached through the right channel - the
        // token worked.
        let token = (runlist << 16) | CHANNEL_ID;

        if ring_is_mapped {
            // What SET_OBJECT's data must be: the firmware's own
            // encoding of class-and-engine for our object, asked for
            // the way the vendor's push library asks before it speaks
            // to any engine. A refusal is spoken and the engine half
            // of the submission is skipped rather than guessed at.
            const GET_CLASS_ENGINEID: u32 = 0x906f_0101;
            let mut class_engine = None;
            let mut p = [0u8; 16];
            p[..4].copy_from_slice(&ENGINE_OBJECT.to_le_bytes());
            let mut call = [0u8; control::BYTES + 16];
            if let Some(len) = control::build(&mut call, alloc::OUR_CLIENT,
                                              CHANNEL, GET_CLASS_ENGINEID,
                                              &p) {
                if let Some((_, r)) = ask_the_firmware(card, block_at, plan,
                                                       link, regions_at,
                                                       app_version,
                                                       send::GSP_RM_CONTROL,
                                                       &call[..len], 8000) {
                    match control::answer(&r) {
                        Some((0, a)) => {
                            let w = |at: usize| a.get(at..at + 4)
                                .and_then(|b| b.try_into().ok())
                                .map(u32::from_le_bytes)
                                .unwrap_or(0);
                            crate::println!("      the firmware says object \
                                {:#010x} is class {:#06x} on engine {}, \
                                classEngineID {:#010x}", ENGINE_OBJECT,
                                w(8), w(12), w(4));
                            class_engine = Some(w(4));
                        }
                        Some((status, _)) => crate::println!("      the \
                            classEngineID was refused: {:#010x} ({}) - the \
                            engine half of the submission will be skipped.",
                            status, send::result_name(status)),
                        None => {}
                    }
                }
            }

            // And the 3D object's name, the same way, when it exists.
            let mut gr_class_engine = None;
            if gr_alive {
                let mut p = [0u8; 16];
                p[..4].copy_from_slice(&GR_OBJECT.to_le_bytes());
                let mut call = [0u8; control::BYTES + 16];
                if let Some(len) = control::build(&mut call,
                                                  alloc::OUR_CLIENT, CHANNEL,
                                                  GET_CLASS_ENGINEID, &p) {
                    if let Some((_, r)) = ask_the_firmware(
                        card, block_at, plan, link, regions_at, app_version,
                        send::GSP_RM_CONTROL, &call[..len], 8000)
                    {
                        if let Some((0, a)) = control::answer(&r) {
                            let id = a.get(4..8)
                                .and_then(|b| b.try_into().ok())
                                .map(u32::from_le_bytes);
                            if let Some(id) = id {
                                crate::println!("      the 3D object's \
                                    classEngineID is {:#010x}", id);
                                gr_class_engine = Some(id);
                            }
                        }
                    }
                }
            }

            // And the compute object's.
            let mut compute_class_engine = None;
            if compute_alive {
                let mut p = [0u8; 16];
                p[..4].copy_from_slice(&COMPUTE_OBJECT.to_le_bytes());
                let mut call = [0u8; control::BYTES + 16];
                if let Some(len) = control::build(&mut call,
                                                  alloc::OUR_CLIENT, CHANNEL,
                                                  GET_CLASS_ENGINEID, &p) {
                    if let Some((_, r)) = ask_the_firmware(
                        card, block_at, plan, link, regions_at, app_version,
                        send::GSP_RM_CONTROL, &call[..len], 8000)
                    {
                        if let Some((0, a)) = control::answer(&r) {
                            let id = a.get(4..8)
                                .and_then(|b| b.try_into().ok())
                                .map(u32::from_le_bytes);
                            if let Some(id) = id {
                                crate::println!("      the compute object's \
                                    classEngineID is {:#010x}", id);
                                compute_class_engine = Some(id);
                            }
                        }
                    }
                }
            }

            let released = release_a_semaphore(card, memory, usermode, token,
                                               class_engine,
                                               gr_class_engine);
            good &= released;
            if !released {
                // Listen before touching anything. The fault events the
                // firmware raises arrive on the same queue as replies,
                // and the previous boot read them one exchange late -
                // folded into the unschedule, where they could belong
                // to either. Listening here, with the channel still
                // scheduled and nothing else in flight, means whatever
                // arrives in the next 400 ms belongs to the submission
                // and nothing else.
                crate::println!("    listening for what the firmware \
                    has to say about it:");
                // A second longer than before: OS_ERROR_LOG - the
                // event that carries the faulting address as text -
                // did not make the 400 ms window last boot.
                let _ = drain_until(card, link, plan, regions_at, app_version,
                                    u32::MAX, 1500);

                // And ask the channel itself. GET_MMU_FAULT_INFO is
                // the per-channel fault record the firmware fills at
                // RC time - the faulting address split high/low, a
                // type, and a 32-character name - and the research
                // says the firmware serves it and clears it on read.
                // One shot, one exchange, and it names the address the
                // events do not carry.
                const GET_MMU_FAULT_INFO: u32 = 0x906f_0106;
                const INFO_BYTES: usize = 104;
                let mut call = [0u8; control::BYTES + INFO_BYTES];
                if let Some(len) = control::build(&mut call,
                                                  alloc::OUR_CLIENT, CHANNEL,
                                                  GET_MMU_FAULT_INFO,
                                                  &[0u8; INFO_BYTES]) {
                    if let Some((_, r)) = ask_the_firmware(
                        card, block_at, plan, link, regions_at, app_version,
                        send::GSP_RM_CONTROL, &call[..len], 8000)
                    {
                        match control::answer(&r) {
                            Some((0, a)) => {
                                let w = |at: usize| a.get(at..at + 4)
                                    .and_then(|b| b.try_into().ok())
                                    .map(u32::from_le_bytes)
                                    .unwrap_or(0);
                                let va = ((w(0) as u64) << 32) | w(4) as u64;
                                // `::alloc`, the crate - `gsp::alloc` shadows it here.
                                let mut text = ::alloc::string::String::new();
                                for &b in a.get(12..44).unwrap_or(&[]) {
                                    if b == 0 {
                                        break;
                                    }
                                    text.push(
                                        if (0x20..0x7f).contains(&b) {
                                            b as char
                                        } else {
                                            '.'
                                        });
                                }
                                crate::println!("    the channel's own fault \
                                    record: {:#x}, type {} (\"{}\")", va,
                                    w(8), text);
                            }
                            Some((status, _)) => crate::println!("    the \
                                channel's fault record was refused: \
                                {:#010x} ({})", status,
                                send::result_name(status)),
                            None => crate::println!("    the fault record's \
                                reply was too short to parse."),
                        }
                    }
                }
            }

            // ---- the clear ------------------------------------------
            //
            // Only on a channel whose three semaphores all landed, and
            // only when the graphics object answered to its name: the
            // next rung stands on the one below it.
            if released && gr_alive {
                if let Some(id) = gr_class_engine {
                    if memory.rt.is_some() {
                        // The whole proving ladder paints the
                        // glass - the red clear, the triangle, the
                        // checkerboard, the first frame, then the
                        // demonstrations - and it earned its keep.
                        // It runs under `gpu booter 0 full` for
                        // regression; a plain boot draws nothing
                        // until the desktop itself, whose rig and
                        // witnesses still gate residency.
                        if !full {
                            crate::println!("    the proving draws \
                                and demonstrations are skipped - \
                                `gpu booter 0 full` runs the whole \
                                ladder. Straight to resident.");
                            desktop_ok = true;
                        } else {
                        let cleared = clear_a_surface(card, memory,
                                                      usermode, token, id);
                        good &= cleared;
                        if !cleared {
                            crate::println!("    listening for what the \
                                firmware has to say about the clear:");
                            let _ = drain_until(card, link, plan,
                                                regions_at, app_version,
                                                u32::MAX, 1500);
                        } else if let Some(drawn) = draw_a_triangle(
                            card, memory, usermode, token, id)
                        {
                            good &= drawn;
                            if drawn {
                                good &= draw_a_textured_quad(
                                    card, memory, usermode, token, id);
                                good &= first_desktop_frame(
                                    card, memory, usermode, token, id,
                                    class_engine);
                                good &= a_wake_instead_of_a_wait(
                                    card, memory, usermode, token,
                                    id, class_engine);
                                good &= dance(card, memory,
                                              usermode, token, id,
                                              class_engine);
                                desktop_ok = the_living_desktop(
                                    card, memory, usermode, token,
                                    id, class_engine);
                                good &= desktop_ok;
                            }
                            if !drawn {
                                crate::println!("    listening for what \
                                    the firmware has to say about the \
                                    draw:");
                                let _ = drain_until(card, link, plan,
                                                    regions_at, app_version,
                                                    u32::MAX, 1500);
                            }
                        }
                        }
                    }
                }

                // The compute dispatch: independent of the draw and
                // its shaders, on the same channel and context.
                if let Some(cid) = compute_class_engine {
                    if memory.compute.is_some() {
                        let computed = dispatch_a_kernel(card, memory,
                                                         usermode, token,
                                                         cid);
                        good &= computed;
                        if !computed {
                            crate::println!("    listening for what the \
                                firmware has to say about the dispatch:");
                            let _ = drain_until(card, link, plan,
                                                regions_at, app_version,
                                                u32::MAX, 1500);
                        }
                    }
                }
            
                // The desktop's claim on the channel. Only when every
                // phase held - a resident compositor on a channel with
                // a known fault would narrate its own wedging forever.
                if good && desktop_ok {
                    if let (Some(gr), Some(ce)) =
                        (gr_class_engine, class_engine)
                    {
                        resident = Some((token, gr, ce));
                    }
                }
            }
        } else {
            crate::println!("    nothing will be submitted to it: its ring \
                address is not mapped, because the page directory handover \
                was refused. The channel structure itself is still the \
                test.");
        }
    }

    // ---- or keep it up -----------------------------------------------
    if resident.is_some() {
        crate::println!("    the channel stays up: the desktop is taking \
            it resident, and poweroff settles the account.");
        return (good, resident);
    }

    // ---- and take it down --------------------------------------------
    //
    // In reverse, and unconditionally. A scheduled channel left behind
    // is worse than a failed one: the next operating system to boot
    // inherits a runlist with an entry pointing at memory that no
    // longer means anything.
    let mut undo = |what: &str, handle: u32, link: &mut Link| {
        let mut fb = [0u8; alloc::free::BYTES];
        if let Some(fl) = alloc::free::build(&mut fb, alloc::OUR_CLIENT, 0,
                                            handle) {
            if let Some((_, r)) = ask_the_firmware(card, block_at, plan, link,
                                                    regions_at, app_version,
                                                    send::FREE, &fb[..fl],
                                                    8000) {
                match alloc::free::answer(&r) {
                    Some(0) => crate::println!("    the {} is freed.", what),
                    Some(e) => crate::println!("    the {} would not free: \
                        {:#010x} ({})", what, e, send::result_name(e)),
                    None => {}
                }
            }
        }
    };
    // Unschedule first. Freeing a channel that is still on a runlist is
    // asking the firmware to tear down something the hardware may be
    // looking at.
    let mut sp = [0u8; channel::SCHEDULE_BYTES];
    if let Some(sn) = channel::schedule_params(&mut sp, false) {
        say("take it off the runlist", channel::SCHEDULE, &sp[..sn], link);
    }
    if compute_alive {
        undo("compute object", COMPUTE_OBJECT, link);
    }
    if gr_alive {
        undo("3D object", GR_OBJECT, link);
    }
    undo("copy engine", ENGINE_OBJECT, link);
    undo("channel", CHANNEL, link);

    (good, None)
}

/// Tell the firmware the host is leaving.
///
/// Every boot so far has gone from a working GSP-RM straight to
/// `poweroff`: firmware running, vector armed, host simply gone. The
/// machine then boots Windows, whose driver inherits a card in the
/// middle of somebody else's session - and the display has come back
/// wrong twice.
///
/// That is not proof this is the cause. The boot also resets two
/// falcons and re-carves the write-protected region, either of which
/// could leave the display engine somewhere Windows has to recover
/// from. But `UNLOADING_GUEST_DRIVER` is one of only five functions
/// nouveau ever sends, it is the one difference from the working driver
/// that costs nothing to remove, and a driver that exits without
/// telling the firmware is leaving the next one to guess.
///
/// Also the last useful measurement of the interrupt question: this is
/// the only message where the firmware has a reason to say something
/// back unprompted - it is tearing down - so the leaf is read after it.
fn say_goodbye(card: &crate::nvidia::Card, block_at: u64,
               plan: &crate::gsp::shared::Plan, link: &mut Link,
               regions_at: u64, app_version: u32) {
    use crate::gsp::{send, send::unloading};

    let mut call = [0u8; unloading::BYTES];
    let Some(len) = unloading::build(&mut call) else {
        crate::println!("  the goodbye would not build.");
        return;
    };
    crate::println!("  telling the firmware the host is leaving - not a power \
        transition, not GC6, no level to go to:");

    let before = gsp_vector().map_or(0, crate::nvintr::events);
    let answered = ask_the_firmware(card, block_at, plan, link, regions_at,
                                    app_version, send::UNLOADING_GUEST_DRIVER,
                                    &call[..len], 8000);
    match answered {
        Some(_) => crate::println!("  it acknowledged the unload, so the \
            firmware knows the host is gone rather than finding out."),
        None => crate::println!("  no answer to the unload. The firmware may \
            not reply to this one; the message was still delivered."),
    }
    if let Some(v) = gsp_vector() {
        let leaf_index = crate::nvintr::leaf_of(v);
        crate::println!("  after the unload: falcon IRQSTAT {:#010x}, leaf {} \
            {:#010x}, {} event(s) on vector {} during it",
            card.read(crate::gsp::GSP.at(crate::gsp::regs::falcon::IRQSTAT)),
            leaf_index, card.read(crate::nvintr::leaf(leaf_index)),
            crate::nvintr::events(v) - before, v);
    }
}

/// Read the firmware's queue until it says it is ready.
///
/// Every message is checked the way the far end checks ours - the
/// whole element exclusive-ored to zero, and a sequence number that
/// counts up by one - then consumed by moving our read pointer on and
/// publishing it. `GSP_INIT_DONE` is consumed too; it is simply the
/// one that ends the loop.
/// Where we have got to in the firmware's queue.
///
/// This exists because there were two readers. The drain loop read a
/// message properly - checksum, sequence, consume, advance - and
/// `say_hello` had a second, hand-written decoder for the reply to its
/// own call, which read entry zero of the ring instead of the slot the
/// read pointer names. It therefore decoded the firmware's *first*
/// message, from five seconds earlier, and read a version out of a
/// payload that has no version in it, and said so confidently.
///
/// One reader now, and the cursor it needs lives here so it can be
/// handed on rather than started again from zero.
struct Link {
    /// Where the shared block is, and the status queue inside it.
    block_at: u64,
    /// The first entry, as an address this host can read.
    entries: u64,
    /// The header, likewise.
    queue: u64,
    slots: u32,
    read_ptr: u32,
    expect_seq: u32,
}

impl Link {
    fn open(block_at: u64, status_at: u64) -> Option<Link> {
        use crate::gsp::tx;
        let queue = crate::memory::phys_offset().as_u64() + block_at + status_at;
        let header = |off: usize| -> u32 {
            unsafe { core::ptr::read_volatile((queue + off as u64) as *const u32) }
        };
        let slots = header(tx::MSG_COUNT);
        if slots == 0 {
            crate::println!("  its queue has no slots.");
            return None;
        }
        Some(Link {
            block_at,
            entries: queue + header(tx::ENTRY_OFF) as u64,
            queue,
            slots,
            read_ptr: 0,
            expect_seq: 0,
        })
    }

    fn write_ptr(&self) -> u32 {
        unsafe {
            core::ptr::read_volatile(
                (self.queue + crate::gsp::tx::WRITE_PTR as u64) as *const u32)
        }
    }
}

/// `drain_until`'s `want` for reading only what the firmware has raised
/// by itself - its events - and returning once the queue is empty. No
/// function has this number.
const LISTEN: u32 = u32::MAX;

/// Read whatever the firmware has said by itself since the conversation
/// was last used - the events nobody asked for, RC_TRIGGERED among them
/// - without asking it anything.
///
/// The queue used to be read only while waiting for the answer to a
/// call, so an event sat in it until the next call happened to come,
/// and a channel the firmware had taken down looked, to everything
/// waiting on it, like a channel that was merely slow. `gpu::wait` and
/// the rest call this. An empty queue costs one read of shared memory;
/// a conversation someone else is holding is left to them - their call
/// reads the same queue.
pub(crate) fn listen() {
    let Some(card) = desktop_card() else { return };
    let Some(mut held) = DESKTOP_RPC.try_lock() else { return };
    let Some(rpc) = held.as_mut() else { return };
    if crate::gsp::recv::available(rpc.link.write_ptr(), rpc.link.read_ptr, rpc.link.slots) == 0 {
        return;
    }
    let plan = crate::gsp::shared::plan();
    let _ = drain_until(&card, &mut rpc.link, &plan, rpc.regions_at, rpc.app_version,
                        LISTEN, 100);
}

/// Read the firmware's queue until it says the thing we are waiting
/// for, handling whatever else turns up on the way.
///
/// Returns the body of the message that matched, so a caller can
/// decode it without a second reader.
fn drain_until(card: &crate::nvidia::Card, link: &mut Link,
               plan: &crate::gsp::shared::Plan, regions_at: u64,
               app_version: u32, want: u32, limit_ms: u64)
               -> Option<(u32, alloc::vec::Vec<u8>)> {
    use crate::gsp::{element, recv, rpc, send, PAGE};

    let block_at = link.block_at;
    let slots = link.slots;
    let entries = link.entries;
    let began = crate::time::cycles();
    let mut seen = 0;

    // Reports for messages already dispatched, waiting for a moment
    // when saying them costs nothing. Flushed in the empty-queue branch
    // and before every return.
    let mut pending: alloc::vec::Vec<alloc::string::String> =
        alloc::vec::Vec::new();

    // Close the rate window before settling in to read.
    //
    // The storm guard counts passes within a window and masks the tree
    // when one window holds too many. The window is closed by whoever
    // is watching the card, because the handler has no clock and an
    // interrupt is the wrong place to read one. Nothing was closing it
    // outside a diagnostic, so the count accumulated for the life of
    // the boot and the ten-thousandth pass would have masked the tree
    // in the middle of ordinary work.
    //
    // Which is the bug this guard replaced, reintroduced by a different
    // route: the version before it compared a *lifetime* count against
    // a hundred thousand. Making it a window and then never closing the
    // window is the same mistake wearing a different hat, and it was
    // written in the same morning as the fix.
    crate::nvintr::close_the_window();

    while crate::time::ms_since(began) < limit_ms {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        // Acknowledge the firmware's interrupt before reading what it
        // raised the interrupt about.
        //
        // `kgspService_TU102` is explicit, and the comment is a
        // warning rather than a note: "Clear edge triggered interupt
        // BEFORE (and never after) servicing it to avoid race
        // conditions." We had drained the queue five boots running
        // without ever acknowledging anything - IRQSTAT read 0x40,
        // SWGEN0, pending, for as long as the machine was up.
        note_what_was_acknowledged(acknowledge_the_firmware(card));

        let write_ptr = link.write_ptr();
        if recv::available(write_ptr, link.read_ptr, slots) == 0 {
            // Nothing to read, so this is the only safe moment to let
            // an interrupt in - and the whole invariant the early
            // arming rests on:
            //
            //   interrupts are enabled only while the queue is empty,
            //   and off from the moment a message is available until it
            //   has been dispatched.
            //
            // That makes the sequencer race structurally impossible
            // rather than merely unlikely. An interrupt cannot land
            // between the slot being read and operation one, because
            // the path from here to the dispatch never runs with them
            // on. And a pass taken while waiting costs two microseconds
            // against a window of ten thousand.
            //
            // Left exactly as it was found afterwards, so a caller that
            // wants them off keeps them off.
            // Anything owed from a message already dispatched. This is
            // the only place in the loop where a console line is free:
            // the queue is empty, so there is nothing whose deadline it
            // could be spending.
            for line in pending.drain(..) {
                crate::println!("{}", line);
            }
            // Only listening: what had arrived is read, and that is all.
            if want == LISTEN {
                if seen > 0 {
                    crate::println!("  {} message(s) the firmware raised by itself, read \
                        in {} ms", seen, crate::time::ms_since(began));
                    say_what_was_acknowledged();
                    let_it_signal_again(card);
                }
                return None;
            }
            let was_on = x86_64::instructions::interrupts::are_enabled();
            if !was_on {
                x86_64::instructions::interrupts::enable();
            }
            core::hint::spin_loop();
            if !was_on {
                x86_64::instructions::interrupts::disable();
            }
            continue;
        }

        // From here to the end of the dispatch, interrupts stay off -
        // established rather than assumed. The branch above only
        // enables them when it found them off, so a caller that arrived
        // with them on would otherwise carry them straight through the
        // slot read and into the sequencer's critical path, in code
        // whose comment says the opposite. No caller does that today.
        // This is one instruction and it means no caller can.
        let caller_was_listening = x86_64::instructions::interrupts::are_enabled();
        x86_64::instructions::interrupts::disable();

        let slot = entries + link.read_ptr as u64 * PAGE as u64;
        let word = |off: usize| -> u32 {
            unsafe { core::ptr::read_volatile((slot + off as u64) as *const u32) }
        };
        let count = word(element::ELEM_COUNT);
        if count == 0 || count > 16 {
            crate::println!("  a message claims {} slots. Stopping.", count);
            read_the_firmware_s_log(card, regions_at);
            return None;
        }
        // Checked before it is believed, over however many slots it
        // says it occupies. An element that runs past the end of the
        // ring is read as one run here, which the far end does not
        // do - it would need joining from both ends first.
        if link.read_ptr + count > slots {
            crate::println!("  a message wraps the end of the ring, which is \
                not read yet. Stopping.");
            return None;
        }
        let bytes = unsafe {
            core::slice::from_raw_parts(slot as *const u8, count as usize * PAGE as usize)
        };
        if !send::verify(bytes) {
            crate::println!("  a message did not verify. Stopping.");
            read_the_firmware_s_log(card, regions_at);
            return None;
        }
        let sequence = word(element::SEQ_NUM);
        if sequence != link.expect_seq {
            crate::println!("  a message is sequence {}, expected {}.",
                sequence, link.expect_seq);
        }

        let function = word(element::RPC + rpc::FUNCTION);
        let length = word(element::RPC + rpc::LENGTH);
        let result = word(element::RPC + rpc::RESULT);
        // A bare number reads as an error whether or not it is one.
        //
        // GSP_INIT_DONE came back with result 0x59, which is
        // NV_ERR_OPERATING_SYSTEM and looked like a problem for a
        // while. `_kgspRpcRecvPoll` never reads this field - it
        // matches on the function and nothing else - so on an event it
        // holds whatever the firmware left there and the real driver
        // does not act on it. Said here so the next reader does not
        // spend the same half hour.
        //
        // Still true, and it is about what the *host* does, which is a
        // narrower claim than it reads as. It says 0x59 is not a signal
        // we are meant to act on. It does not say the firmware is
        // healthy. The thing that says otherwise is MAILBOX0, printed
        // below: ours holds 0x00000502 where nouveau's holds zero and
        // then 0x80000000, and that value appears nowhere in 111
        // mailbox accesses in a trace of nouveau booting this card.
        //
        // The mailboxes are printed with every message so that the one
        // 0x502 first appears with can be named. After the booter they
        // read zero; by the sequencer's first poll they do not.
        let mbox0 = card.read(crate::gsp::GSP.at(crate::gsp::regs::falcon::MAILBOX0));
        let mbox1 = card.read(crate::gsp::GSP.at(crate::gsp::regs::falcon::MAILBOX1));

        // Nothing is printed for any message until the queue is empty.
        //
        // The first version of this deferred only the sequencer's own
        // report, on the reasoning that it is the one message with a
        // deadline. That closed the wrong half. `mark_as_read` above
        // gives the slot back, which is what frees the firmware to post
        // the *next* message - and then the report for the message just
        // consumed is printed before the loop goes back to look. The
        // message immediately before the sequencer, on every boot
        // logged, is GSP_SEND_USER_SHARED_DATA, whose report is two
        // lines.
        //
        // Two lines is not cheap here. This machine's framebuffer is
        // 2560x1440 and the boot log measures it: `redraw 2106 us`,
        // scrolling one line at a time, and by the time the firmware
        // boots every printed line scrolls. So four to ten
        // milliseconds sit between giving the slot back and looking for
        // what came next, inside a window of ten, with the firmware
        // free to post at the start of it.
        //
        // That it has never happened is luck and the firmware needing
        // longer than that to prepare a six-kilobyte program. The
        // measurement that says "operation one began three
        // microseconds after the message was read" cannot see any of
        // it: the clock it reports starts after the slot is read, and
        // the printing happens before that. Measuring from the wrong
        // end of the same span, twice in one day.
        //
        // So the reports are collected and flushed where printing is
        // genuinely free - the branch where the queue is empty and the
        // host is waiting anyway.
        // Takes the buffer rather than capturing it: two nested
        // closures both wanting it mutably is a fight with the borrow
        // checker that this does not need to have.
        type Lines = alloc::vec::Vec<alloc::string::String>;
        let say_what_arrived = |out: &mut Lines| {
        // A plain answer with NV_OK is routine once the bring-up is past;
        // events and anything not NV_OK are always said.
        let routine = routine_quiet() && !recv::is_event(function) && result == 0;
        if !routine {
            out.push(alloc::format!("    {} ({:#x}), {} bytes, result \
                {:#x} ({}), mailboxes {:#010x} {:#010x}",
                recv::name(function), function, length, result,
                send::result_name(result), mbox0, mbox1));
        }
        // The two fault events, decoded rather than named. RC_TRIGGERED
        // carries five words - engine, channel, exception type, scope,
        // partition - and the exception type is the fault's class.
        // OS_ERROR_LOG carries the same Xid string the vendor's driver
        // prints to dmesg, which on an MMU fault names the faulting
        // address in text.
        if function == 0x1004 && length as usize >= rpc::BYTES + 16 {
            let body = element::RPC + rpc::BYTES;
            let (engine, channel, except) = (word(body), word(body + 4), word(body + 8));
            out.push(alloc::format!("      engine {}, channel {}, exception \
                {} ({}), scope {}", engine, channel, except,
                crate::gpu::exception_name(except), word(body + 12)));
            // Noted against the program slot whose channel it names, so
            // the next look at that channel finds it lost. An atomic
            // store: this runs with the conversation held.
            out.push(match crate::gpu::heard_rc(engine, channel, except) {
                Some(slot) => alloc::format!("      that is program slot {}'s channel: \
                    marked lost", slot),
                None => alloc::string::String::from("      that is not a program's channel"),
            });
        }
        if function == 0x1006 && length as usize > rpc::BYTES + 12 {
            let body = element::RPC + rpc::BYTES;
            out.push(alloc::format!("      exception {}, runlist {}, \
                channel {}", word(body), word(body + 4), word(body + 8)));
            let from = body + 12;
            let to = (element::RPC + length as usize).min(from + 256);
            let mut text = alloc::string::String::new();
            for &b in &bytes[from..to] {
                if b == 0 {
                    break;
                }
                text.push(if (0x20..0x7f).contains(&b) {
                    b as char
                } else {
                    '.'
                });
            }
            out.push(alloc::format!("      \"{}\"", text));
            // An SM's warp exception: its PC read from the SM's
            // registers now, at the addresses the message names, before
            // anything else can latch over them (`smfault`).
            if let Some(line) = crate::smfault::heard_error_log(card, &text) {
                out.push(line);
            }
        }
        if recv::is_event(function) && length as usize > rpc::BYTES
            && length as usize <= rpc::BYTES + 16 {
            // Short events carry a word or two. GSP_SEND_USER_SHARED_DATA
            // is 36 bytes - four of payload - and whatever that word
            // is, it has never been looked at.
            let body = element::RPC + rpc::BYTES;
            let mut text = alloc::string::String::new();
            let mut at = body;
            while at + 4 <= element::RPC + length as usize {
                text.push_str(&alloc::format!("{:#010x} ", word(at)));
                at += 4;
            }
            out.push(alloc::format!("      carrying {}", text.trim_end()));
            // And what that word actually is, for the one event that
            // carries something readable.
            //
            // `GSP_SEND_USER_SHARED_DATA`'s payload is
            // `GspUserSharedData`, whose sole member is
            // `gspAssertCount` - the firmware's running count of its
            // own tripped assertions. So this is not an opaque number:
            // it says whether what the host just sent made something
            // inside the firmware assert, or was declined by a
            // validation branch that returned cleanly.
            //
            // Calibrated on this card in one boot: two refused memory
            // allocations bumped it 0x2 -> 0x3, one for each, because
            // `stdmemValidateParams` opens with an NV_ASSERT_OR_RETURN.
            // The successful allocation in between produced no event at
            // all. A known-quiet case and a known-asserting case from
            // the same run, which is what makes the signal worth
            // reading rather than guessing at.
            if function == crate::gsp::send::GSP_SEND_USER_SHARED_DATA {
                if let Some(count) = crate::gsp::send::assert_count(
                    &bytes[element::RPC + rpc::BYTES..]) {
                    let before = ASSERTS.swap(count, Ordering::Relaxed);
                    if before != 0 && count > before {
                        out.push(alloc::format!("      the firmware's assert \
                            count went {} -> {}: something the host just sent \
                            tripped {} assertion(s) inside it", before, count,
                            count - before));
                    } else {
                        out.push(alloc::format!("      the firmware's assert \
                            count stands at {}", count));
                    }
                }
            }
        }
        if recv::is_event(function) && result != 0 {
            out.push(alloc::string::String::from("      that result is not a \
                field the host reads for an event."));
        }
        if !routine && !recv::is_event(function) && !matches!(function,
            send::SET_GUEST_SYSTEM_INFO | send::GET_GSP_STATIC_INFO) {
            out.push(alloc::string::String::from("      which is not something \
                the firmware raises by itself."));
        }
        };

        // Taken out of the queue before the slot is given back.
        //
        // `GspMsgQueueReceiveStatus` copies the element into a staging
        // buffer, marks the slot consumed, and only then dispatches on
        // it. Acting on the slot in place would be acting on memory
        // the firmware is free to write the next message into.
        let body_at = element::RPC + rpc::BYTES;
        let params: alloc::vec::Vec<u8> = if length as usize > rpc::BYTES
            && length as usize <= bytes.len() - element::RPC {
            bytes[body_at..element::RPC + length as usize].to_vec()
        } else {
            alloc::vec::Vec::new()
        };

        // Consumed, whatever it was. Both pointers are kept modulo
        // the slot count rather than running on for ever.
        link.read_ptr = recv::advance(link.read_ptr, count, slots);
        link.expect_seq = link.expect_seq.wrapping_add(1);
        seen += 1;
        mark_as_read(block_at, plan, link.read_ptr);

        // The one message that is not a notification but a job, and the
        // only one with a deadline. The firmware sets the bit its first
        // operation polls for about 0.4 ms after sending this and drops
        // it about 10 ms later, so everything between the queue and
        // that poll has to be arithmetic. The report comes after.
        if function == send::GSP_RUN_CPU_SEQUENCER {
            let arrived = crate::time::cycles();
            let ok = run_the_sequence(card, &params, regions_at, app_version,
                                      arrived);
            say_what_arrived(&mut pending);
            if !ok {
                for line in pending.drain(..) {
                    crate::println!("{}", line);
                }
                if caller_was_listening {
                    x86_64::instructions::interrupts::enable();
                }
                say_what_was_acknowledged();
                read_the_firmware_s_log(card, regions_at);
                return None;
            }
            if caller_was_listening {
                x86_64::instructions::interrupts::enable();
            }
            continue;
        }
        say_what_arrived(&mut pending);

        // The one we were waiting for, handed back whole.
        if function == want {
            for line in pending.drain(..) {
                crate::println!("{}", line);
            }
            if !routine_quiet() || seen > 1 {
                crate::println!("  {} after {} message(s) in {} ms",
                    recv::name(function), seen, crate::time::ms_since(began));
            }
            say_what_was_acknowledged();
            let_it_signal_again(card);
            if caller_was_listening {
                x86_64::instructions::interrupts::enable();
            }
            return Some((result, params));
        }

        if caller_was_listening {
            x86_64::instructions::interrupts::enable();
        }
    }

    for line in pending.drain(..) {
        crate::println!("{}", line);
    }
    if want == LISTEN {
        crate::println!("  {} message(s) the firmware raised by itself, and its queue \
            still not empty after {} ms", seen, limit_ms);
        say_what_was_acknowledged();
        return None;
    }
    crate::println!("  {} message(s) read in {} ms and no {}.",
        seen, limit_ms, recv::name(want));
    say_what_was_acknowledged();
    read_the_firmware_s_log(card, regions_at);
    None
}

/// Perform the list of operations the firmware sent, and restart it.
///
/// The processor halts itself and waits for this. Every operation is
/// printed before it is performed, and the whole buffer is walked for
/// sense before the first write - a sequence abandoned halfway at an
/// opcode we cannot read would leave the card in a state neither side
/// planned, and before it starts is the only moment that is avoidable.
///
/// `params` is a copy of the message, not the slot it arrived in. The
/// slot is consumed before this runs, and a later message would be
/// written over it.
fn run_the_sequence(card: &crate::nvidia::Card, params: &[u8],
                    regions_at: u64, app_version: u32, arrived: u64) -> bool {
    use crate::gsp::sequencer as seq;

    let word = |at: usize| -> u32 {
        u32::from_le_bytes(params[at..at + 4].try_into().unwrap())
    };
    if params.len() < seq::COMMAND_BUFFER {
        crate::println!("    the sequence is {} bytes, too short to hold its own \
            header.", params.len());
        return false;
    }
    let size = word(seq::BUFFER_SIZE_DWORD) as usize;
    let used = word(seq::CMD_INDEX) as usize;
    let room = (params.len() - seq::COMMAND_BUFFER) / 4;
    // Every bound NVIDIA asserts, plus the one it gets for free from
    // having allocated the buffer itself and which we do not: that
    // what was used actually turned up.
    if size == 0 || used >= size || used > room {
        crate::println!("    those do not make sense together. Nothing performed.");
        return false;
    }

    let words: alloc::vec::Vec<u32> = (0..used)
        .map(|n| word(seq::COMMAND_BUFFER + n * 4))
        .collect();
    // NOTHING GOES BETWEEN THE MESSAGE AND OPERATION ONE.
    //
    // This used to write the whole 6,224-byte buffer to the USB stick
    // here, and print three lines, before performing anything. The
    // reasoning was that a sequence which hangs rather than failing
    // should still leave its program behind, which is sound in
    // isolation and was fatal here.
    //
    // Operation one of this program polls MAILBOX0 for bit 31,
    // LIBOS_INTERRUPT_PROCESSOR_SUSPENDED. The firmware sets that bit
    // about 0.4 ms after it sends the sequencer message and replaces
    // it with 0x502 about 10 ms later, after which it never changes
    // again - measured by StelluxOS, another from-scratch host, on a
    // GA102, whose program is 417 operations in 1546 words, the same
    // shape as this one, and which hit the same 0x502 until they ran
    // the sequence straight off the message with no log line in
    // between.
    //
    // A USB mass-storage write with its FAT metadata cannot fit in
    // that window and neither can three lines of serial at 115200.
    // So the save and the summary happen after the sequence, and the
    // only thing between the message and the first register access is
    // arithmetic.
    let window = card.regs.len;
    let operations = match seq::check(&words, used, window) {
        Ok(n) => n,
        Err((at, value, why)) => {
            crate::println!("    at word {}, {:#x} is {}. Nothing performed.",
                at, value, why);
            return false;
        }
    };

    let mut saved = [0u32; seq::REG_SAVE_SLOTS];
    let mut timed_out = 0usize;
    let mut slow_polls = 0usize;
    // Stamped just before operation one runs, so the reported latency
    // is the latency the firmware's deadline cares about. Taking it
    // after the sequence instead measured the whole sequence and
    // called it the first access - 565 ms on the boot that worked,
    // which read as a lost race in a log that had just won one.
    let mut first_access = arrived;
    let mut starts: alloc::vec::Vec<usize> = alloc::vec::Vec::new();
    let mut at = 0usize;
    let mut done = 0usize;
    while at < used {
        let opcode = words[at];
        let arguments = seq::arguments(opcode).unwrap_or(0);
        let a = &words[at + 1..at + 1 + arguments];
        starts.push(at);
        at += 1 + arguments;
        done += 1;
        if done == 1 {
            first_access = crate::time::cycles();
        }

        match opcode {
            seq::REG_WRITE => {
                card.write(a[0] as u64, a[1]);
            }
            seq::REG_MODIFY => {
                let before = card.read(a[0] as u64);
                if !crate::nvidia::answered(before) {
                    crate::println!("      {:#010x} does not answer - {}. Stopping.",
                        a[0], crate::nvidia::show(before));
                    return false;
                }
                card.write(a[0] as u64, (before & !a[1]) | a[2]);
            }
            seq::REG_POLL => {
                // The published comment says the timeout is in
                // milliseconds; NVIDIA passes it to a function whose
                // other callers use microseconds. Rather than pick,
                // this waits the longer reading and reports what it
                // actually took, which settles the question from the
                // log the first time a poll takes any time at all.
                let began = crate::time::cycles();
                let limit = seq::poll_limit_us(a[3]);
                let mut value = card.read(a[0] as u64);
                // What the register did while we waited, which is a
                // different fact from what it ended at. A value that
                // never moves at all says the far end is not touching
                // it; one that moves and never arrives says it is.
                let first = value;
                let mut moved = 0u32;
                let mut last_change = value;
                while value & a[1] != a[2] {
                    if crate::time::us_since(began) >= limit {
                        // A poll that runs out of time is not a
                        // failure, and treating it as one is what has
                        // stopped this sequence on its first
                        // operation for several boots.
                        //
                        // nouveau boots this firmware on this silicon
                        // and its REG_POLL is a bare
                        //
                        //     nvkm_usec(device, usec, if (...) break;);
                        //
                        // whose return value is never looked at. The
                        // same for CORE_WAIT_FOR_HALT. The only waits
                        // the working driver treats as errors are the
                        // stage-three handoff inside CORE_RESUME and
                        // SEC2's mailbox afterwards.
                        //
                        // What used to be written here was that the
                        // first operation is meant to time out on a
                        // cold boot, because the processor has not
                        // suspended and never will, there being
                        // nothing to suspend from. That is wrong. The
                        // firmware sets bit 31 about 0.4 ms after
                        // sending this program and holds it for about
                        // ten, on a cold boot - measured elsewhere on
                        // a GA102 running a program of the same 417
                        // operations in the same 1546 words. A poll
                        // that reads 0x502 did not fail; it arrived
                        // after the window closed.
                        //
                        // So a timeout here is now a latency report
                        // about this driver, not a fact about the
                        // firmware, and the elapsed time from the
                        // message is printed with it.
                        timed_out += 1;
                        crate::println!("      {:#010x} stayed {:#010x}, wanted \
                            {:#010x} under {:#010x}, for {} us of {} - error code \
                            {}.", a[0], value, a[2], a[1],
                            crate::time::us_since(began), limit, a[4]);
                        if done == 1 {
                            crate::println!("        this poll began {} us after \
                                the message was read. The firmware holds the bit \
                                it wants for about 10000 us.",
                                crate::time::us_since(arrived));
                        }
                        if moved == 0 {
                            crate::println!("        it never changed from {:#010x}. \
                                Carrying on, which is what the working driver does.",
                                first);
                        } else {
                            crate::println!("        it changed {} time(s), last to \
                                {:#010x}. Carrying on.", moved, last_change);
                        }
                        // What led up to it, once. Carrying on from a
                        // timed-out wait is right, but the operations
                        // before it are still the context for reading
                        // whatever happens next, and printing them
                        // for every timeout in a long sequence would
                        // bury the sequence.
                        if timed_out == 1 {
                            what_led_up_to_it(&words, &starts, done);
                        }
                        break;
                    }
                    core::hint::spin_loop();
                    let now = card.read(a[0] as u64);
                    if now != value {
                        moved = moved.saturating_add(1);
                        last_change = now;
                    }
                    value = now;
                }
                // Only if it actually matched. Breaking out of the
                // wait above falls through to here, so the first
                // version printed "settled after 4044380 us" about
                // the same poll it had just reported as timed out -
                // two contradictory lines about one event, which is
                // the kind of thing that gets read as two events.
                // Counted, not printed. There are 101 polls in this
                // program and a serial line between operations is the
                // same latency mistake as the one above, one
                // hundredth the size.
                let took = crate::time::us_since(began);
                if value & a[1] == a[2] && took > 1000 {
                    slow_polls += 1;
                }
            }
            seq::DELAY_US => {
                crate::time::spin_us(a[0] as u64);
            }
            seq::REG_STORE => {
                let index = a[1] as usize;
                if index >= seq::REG_SAVE_SLOTS {
                    crate::println!("      a store wants slot {} of {}. Stopping.",
                        index, seq::REG_SAVE_SLOTS);
                    return false;
                }
                saved[index] = card.read(a[0] as u64);
                crate::println!("      {:#010x} saved to slot {}: {}",
                    a[0], index, crate::nvidia::show(saved[index]));
            }
            seq::CORE_RESET => {
                crate::println!("      resetting the firmware processor");
                if !reset_the_falcon(card, crate::gsp::GSP) {
                    return false;
                }
                // And put the core back into falcon mode before
                // touching a falcon register.
                //
                // This file already knew this and the sequencer did
                // not use it. A reset leaves the RISC-V core selected
                // with its configuration not yet valid, and in that
                // state the falcon's own control, DMA and aperture
                // registers are not decoded at all - they answer
                // 0xbadf...., exactly like a block that is not there.
                // That is what "the aperture control register does
                // not answer - 0xbadf5620" was.
                //
                // It is also what the sequence wants: everything
                // after this loads falcon microcode into instruction
                // memory and runs it, so the falcon is the core that
                // has to be selected.
                if !switch_to_falcon(card, crate::gsp::GSP) {
                    return false;
                }
                if !let_the_falcon_address_memory(card, crate::gsp::GSP) {
                    return false;
                }
            }
            seq::CORE_START => {
                crate::println!("      starting the firmware processor");
                if !start_the_falcon(card, crate::gsp::GSP) {
                    return false;
                }
            }
            seq::CORE_WAIT_FOR_HALT => {
                // Not an error either, for the same reason: nouveau's
                // nvkm_msec here has its result ignored too.
                if !wait_for_the_falcon_to_halt(card, crate::gsp::GSP, 2000) {
                    timed_out += 1;
                    crate::println!("        carrying on without the halt.");
                }
            }
            seq::CORE_RESUME => {
                if !resume_the_firmware(card, regions_at, app_version) {
                    return false;
                }
            }
            _ => unreachable!("the buffer was checked"),
        }

        // Register work is summarised rather than printed line by
        // line: fifteen hundred words of it would bury everything
        // else in the log. Anything that touches the processor is
        // printed above, because those are the ones that cannot be
        // undone by writing a different value.
        // The periodic progress line is gone from here for the same
        // reason as the rest: it is a serial write between register
        // operations. The count is reported once at the end.
        let _ = done;
    }

    // Everything the critical path is not allowed to do, now that it
    // is over: the summary, and the program itself onto the stick.
    crate::println!("    the sequence declared {} word(s) of room and {} used, \
        and {} arrived; {} operation(s), all of them ones we know. Operation one \
        began {} us after the message was read, and all of them took {} us.",
        size, used, room, operations,
        crate::time::us_between(arrived, first_access),
        crate::time::us_since(arrived));
    if slow_polls > 0 {
        crate::println!("    {} poll(s) took more than a millisecond but settled.",
            slow_polls);
    }
    if timed_out == 0 {
        crate::println!("    all {} operation(s) performed, nothing timed out.",
            operations);
    } else {
        crate::println!("    all {} operation(s) performed; {} wait(s) ran out of \
            time and were carried on from.", operations, timed_out);
    }
    match crate::vfs::write("SEQUENCE.BIN", params) {
        Some(on) => crate::println!("    the sequence is saved to SEQUENCE.BIN \
            on {} ({} bytes)", on, params.len()),
        None => crate::println!("    the sequence could not be saved."),
    }
    true
}

/// Read the card's nanosecond clock twice and say whether it is one.
///
/// Read-only, and deliberately so. `tmrSetCurrentTime` writes the wall
/// clock into `PTIMER_TIME_1` then `TIME_0` before the firmware is
/// loaded - the write to the low half is what loads the pair - and
/// this host has never done it. But those two addresses are not in any
/// header NVIDIA publishes; the open ones carry `ALARM_INTR` at 0x9140
/// for this whole block and nothing else.
///
/// So the address is checked before it is trusted. A nanosecond clock
/// read twice across a known wait will have advanced by about that
/// many nanoseconds, which no unrelated register will do. Once the
/// log says it has, writing to it is a decision about a known address
/// rather than a poke at a guessed one.
fn look_at_the_card_s_clock(card: &crate::nvidia::Card) {
    use crate::gsp::ptimer;

    let read = || -> u64 {
        // The low half first, then the high. A clock read the other
        // way round can roll over between the two halves and give a
        // value four seconds out.
        let lo = card.read(ptimer::TIME_0);
        let hi = card.read(ptimer::TIME_1);
        ptimer::nanoseconds(lo, hi)
    };
    let first = read();
    if !crate::nvidia::answered((first & 0xFFFF_FFFF) as u32) {
        crate::println!("  the clock's address does not answer - nothing is \
            written to it.");
        return;
    }
    const OVER_US: u64 = 2000;
    crate::time::spin_us(OVER_US);
    let second = read();
    let ticks = second.wrapping_sub(first);

    crate::println!("  the card's clock reads {} then {} - {} tick(s) over {} us",
        first, second, ticks, OVER_US);
    if ptimer::looks_like_nanoseconds(ticks, OVER_US) {
        crate::println!("    which is a nanosecond clock, running. It is {} ms \
            since the card was started.", second / 1_000_000);
        // And now set it, which is the last step of kgspInitRm we had
        // not done. The address was confirmed by the two reads above,
        // in this boot, before this write - not once, in a previous
        // boot, and trusted thereafter.
        //
        // The high half first and the low half second: writing the
        // low half is what loads the pair, so the other order would
        // load a time built from the old high half.
        match crate::clock::now() {
            Some(seconds) => {
                let ns = seconds.saturating_mul(1_000_000_000);
                card.write(ptimer::TIME_1, (ns >> 32) as u32);
                card.write(ptimer::TIME_0, ns as u32);
                let back = ptimer::nanoseconds(
                    card.read(ptimer::TIME_0), card.read(ptimer::TIME_1));
                crate::println!("    set to the wall clock: {} s, and it reads \
                    back {} s", seconds, back / 1_000_000_000);
                if back / 1_000_000_000 != seconds {
                    crate::println!("    which is not what was written.");
                }
            }
            None => crate::println!("    no wall clock to give it; left alone."),
        }
    } else {
        crate::println!("    which is not a nanosecond clock. Either the address \
            is wrong or the counter is stopped, and nothing is written to it.");
    }
}

/// Clear whatever the firmware is signalling, before acting on it.
///
/// Two bits matter. `SWGEN0` is the firmware saying it has put
/// something in the queue, and it is edge triggered - leaving it set
/// means the next one may never be seen. `HALT` is part of the crash
/// protocol: the processor stops and raises it to say the host has
/// something to handle, and NVIDIA clears it before handling so that a
/// second halt is not missed.
///
/// Both are cleared through `IRQSCLR`, which is write-only: writing a
/// one to a bit clears it and there is nothing to read back. The
/// evidence that it worked is `IRQSTAT` afterwards.
fn acknowledge_the_firmware(card: &crate::nvidia::Card) -> u32 {
    use crate::gsp::regs;
    let gsp = crate::gsp::GSP;
    let status = card.read(gsp.at(regs::falcon::IRQSTAT));
    if !crate::nvidia::answered(status) {
        return 0;
    }
    let interesting = status & (regs::falcon::SWGEN0 | regs::falcon::HALTED);
    if interesting == 0 {
        return 0;
    }
    card.write(gsp.at(regs::falcon::IRQSCLR), interesting);
    interesting
}

/// What the acknowledgement saw, counted rather than printed.
///
/// This used to print two lines, and it is called at the top of every
/// iteration of the drain loop - before the write pointer is even read.
///
/// `IRQSTAT` reflects `SWGEN0` whether or not the mask lets it be
/// delivered, so the firmware posting `GSP_RUN_CPU_SEQUENCER` set it,
/// and the next iteration of the loop spent about five milliseconds on
/// a sixty-one character serial line before going to look for the
/// message. The firmware holds the bit that message's first operation
/// polls for about ten. Every boot that ever reached the sequencer won
/// that race with half the budget already spent, and won it by margin
/// rather than by design.
///
/// The register work is two MMIO accesses and stays where
/// `kgspService_TU102` says it belongs - "Clear edge triggered interupt
/// BEFORE (and never after) servicing it". Only the talking moves.
/// The firmware's own count of assertions it has tripped, as of the
/// last `GSP_SEND_USER_SHARED_DATA` it sent.
static ASSERTS: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ACKNOWLEDGED: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static ACKNOWLEDGED_HALT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

fn note_what_was_acknowledged(bits: u32) {
    use crate::gsp::regs;
    use core::sync::atomic::Ordering;
    if bits & regs::falcon::SWGEN0 != 0 {
        ACKNOWLEDGED.fetch_add(1, Ordering::Relaxed);
    }
    if bits & regs::falcon::HALTED != 0 {
        ACKNOWLEDGED_HALT.fetch_add(1, Ordering::Relaxed);
    }
}

/// Said once, where there is time to say it.
fn say_what_was_acknowledged() {
    use core::sync::atomic::Ordering;
    let signals = ACKNOWLEDGED.swap(0, Ordering::Relaxed);
    let halts = ACKNOWLEDGED_HALT.swap(0, Ordering::Relaxed);
    if signals > 0 {
        crate::println!("    acknowledged {} signal(s) from the firmware \
            (SWGEN0) while reading its queue", signals);
    }
    if halts > 0 {
        crate::println!("    and {} halt(s) - the processor stopping to ask \
            for something to be handled.", halts);
    }
}

/// Re-arm the engine's interrupt once its queue has been emptied.
fn let_it_signal_again(card: &crate::nvidia::Card) {
    use crate::gsp::regs;
    let gsp = crate::gsp::GSP;
    for n in 0..regs::falcon::INTR_RETRIGGERS {
        card.write(gsp.at(regs::falcon::INTR_RETRIGGER + n * 4), 1);
    }
}

/// Print the operations that led up to a failure.
///
/// A summary is enough to see the interpreter working and not enough
/// to see what the program is doing. The whole buffer goes to the
/// stick to be decoded off the machine; this is the part that has to
/// be in the log, because the log is what gets read first.
fn what_led_up_to_it(words: &[u32], starts: &[usize], done: usize) {
    use crate::gsp::sequencer as seq;

    const SHOW: usize = 12;
    let from = done.saturating_sub(SHOW);
    crate::println!("      what led up to it, operations {} to {} of the {} \
        performed:", from + 1, done, done);
    for (n, &at) in starts.iter().enumerate().skip(from) {
        let opcode = words[at];
        let arguments = seq::arguments(opcode).unwrap_or(0);
        let a = &words[at + 1..at + 1 + arguments];
        let detail = match opcode {
            seq::REG_WRITE => alloc::format!("{:#010x} <- {:#010x}", a[0], a[1]),
            seq::REG_MODIFY =>
                alloc::format!("{:#010x} &= !{:#010x} |= {:#010x}", a[0], a[1], a[2]),
            seq::REG_POLL => alloc::format!(
                "{:#010x} until {:#010x} under {:#010x}, {} ms, error {}",
                a[0], a[2], a[1], a[3], a[4]),
            seq::DELAY_US => alloc::format!("{} us", a[0]),
            seq::REG_STORE => alloc::format!("{:#010x} -> slot {}", a[0], a[1]),
            _ => alloc::string::String::new(),
        };
        crate::println!("        {:>4}  word {:>5}  {:<26} {}",
            n + 1, at, seq::name(opcode), detail);
    }
}

/// Give a falcon permission to address memory with no context bound.
///
/// `kflcnDisableCtxReq`: the aperture block's control register first,
/// then `DMACTL` to zero. Doing only the second is a transfer that
/// starts, fills its queue with requests none of which are permitted,
/// and reports itself full for ever.
fn let_the_falcon_address_memory(card: &crate::nvidia::Card,
                                 e: crate::gsp::Engine) -> bool {
    use crate::gsp::regs;
    let ctl = e.at_fbif(regs::fbif::CTL);
    let before = card.read(ctl);
    if !crate::nvidia::answered(before) {
        crate::println!("      the aperture control register does not answer - {}",
            crate::nvidia::show(before));
        return false;
    }
    card.write(ctl, before | regs::fbif::ALLOW_PHYS_NO_CTX);
    card.write(e.at(regs::falcon::DMACTL), 0);
    let after = card.read(ctl);
    if after & regs::fbif::ALLOW_PHYS_NO_CTX == 0 {
        crate::println!("      it would not take physical access without a \
            context - {:#010x}", after);
        return false;
    }
    true
}

/// Start a falcon, at whichever of the two registers it listens on.
///
/// `kflcnStartCpu`: if `ALIAS_EN` is set the start bit goes to
/// `CPUCTL_ALIAS` and writing `CPUCTL` starts nothing. The start
/// field is write-only, so there is not even a value to read back and
/// notice.
fn start_the_falcon(card: &crate::nvidia::Card, e: crate::gsp::Engine) -> bool {
    use crate::gsp::regs;
    let cpuctl = e.at(regs::falcon::CPUCTL);
    let state = card.read(cpuctl);
    if !crate::nvidia::answered(state) {
        crate::println!("      the control register does not answer - {}",
            crate::nvidia::show(state));
        return false;
    }
    let aliased = state & regs::falcon::ALIAS_EN != 0;
    card.write(
        if aliased { e.at(regs::falcon::CPUCTL_ALIAS) } else { cpuctl },
        regs::falcon::STARTCPU);
    true
}

/// Wait for a falcon to report itself halted.
fn wait_for_the_falcon_to_halt(card: &crate::nvidia::Card, e: crate::gsp::Engine,
                               limit_ms: u64) -> bool {
    use crate::gsp::regs;
    let cpuctl = e.at(regs::falcon::CPUCTL);
    let began = crate::time::cycles();
    loop {
        let state = card.read(cpuctl);
        if crate::nvidia::answered(state) && state & regs::falcon::HALTED != 0 {
            crate::println!("      it halted after {} ms", crate::time::ms_since(began));
            return true;
        }
        if crate::time::ms_since(began) as u64 >= limit_ms {
            crate::println!("      it did not halt in {} ms - CPUCTL {}",
                limit_ms, crate::nvidia::show(state));
            return false;
        }
        core::hint::spin_loop();
    }
}

/// Put the firmware back to work after it has halted itself.
///
/// `kgspExecuteSequencerCommand_GA102`, which is four steps and only
/// the first one is obvious. The firmware processor is reset into
/// RISC-V and told again where its arguments are - the reset clears
/// the mailboxes along with everything else - and then **the security
/// processor is started**. SEC2 still holds the booter from earlier,
/// and running it again is what loads the firmware back into the
/// protected region and lets it continue.
///
/// The test is not SEC2 halting. It is `BOOT_STAGE_3_HANDOFF` in the
/// card's own scratch register reading done - the same bit `gpu gsp`
/// has printed as "stage three handoff" since before there was any
/// reason to care - and then SEC2's mailbox zero reading zero.
fn resume_the_firmware(card: &crate::nvidia::Card, regions_at: u64,
                       app_version: u32) -> bool {
    use crate::gsp::{gfw, regs};
    use core::sync::atomic::Ordering;
    let gsp = crate::gsp::GSP;
    let sec2 = crate::gsp::SEC2;

    crate::println!("      resuming: the firmware processor into risc-v");
    if !reset_the_falcon(card, gsp) {
        return false;
    }
    card.write(gsp.at_second(regs::riscv::BCR_CTRL),
               crate::gsp::booter::boot_control(true));
    card.write(gsp.at(regs::falcon::MAILBOX0), regions_at as u32);
    card.write(gsp.at(regs::falcon::MAILBOX1), (regions_at >> 32) as u32);
    let back = (card.read(gsp.at(regs::falcon::MAILBOX1)) as u64) << 32
        | card.read(gsp.at(regs::falcon::MAILBOX0)) as u64;
    if back != regions_at {
        crate::println!("      it did not take its arguments back: {:#x}", back);
        return false;
    }

    crate::println!("      and starting the security processor, which still holds \
        the booter");
    if !start_the_falcon(card, sec2) {
        return false;
    }

    let began = crate::time::cycles();
    loop {
        let stage = card.read(gfw::BOOT_STAGE_3);
        if crate::nvidia::answered(stage) && stage & gfw::STAGE_3_DONE != 0 {
            break;
        }
        if crate::time::ms_since(began) > 4000 {
            crate::println!("      the third stage never handed off - {} after \
                {} ms", crate::nvidia::show(stage), crate::time::ms_since(began));
            return false;
        }
        core::hint::spin_loop();
    }
    let took = crate::time::ms_since(began);
    let mailbox = card.read(sec2.at(regs::falcon::MAILBOX0));
    crate::println!("      the third stage handed off after {} ms, and the security \
        processor reports {}", took, crate::nvidia::show(mailbox));
    if mailbox != 0 {
        crate::println!("      which is not success.");
        return false;
    }
    // The version, written here as well as after the booter. nouveau
    // writes it inside the resume - `wr32(&gsp->falcon, 0x080,
    // gsp->boot.app_version)` after the handoff and before checking
    // the core is active - and NVIDIA's GA102 bootstrap writes it
    // after Booter Load. Both, then: it is the same value and the
    // write is idempotent.
    card.write(gsp.at(regs::falcon::OS), app_version);
    // The counter is NOT reset here any more.
    //
    // It used to be, on the belief that GSP-RM's receive counter
    // restarts when CORE_RESUME restarts it - and the comment said
    // "believed", which is what it was. Open RM describes `seqNum` as
    // a transport counter that advances on every send, with nothing
    // about a restart, and the two messages sent before the booter ran
    // leave it at two. Resetting to zero made every command after the
    // resume carry a number the firmware had already seen.
    crate::println!("      the firmware is running again, told it is version \
        {:#x}. The sequence counter stands at {} and is not reset.",
        app_version, SEQUENCE.load(Ordering::Relaxed));
    true
}

/// Record how much of the firmware's queue we have read.
///
/// With the swap flag set, our read pointer lives in our own block,
/// immediately after the header of the queue we transmit on. The
/// firmware will not reuse a slot until this moves, so leaving it at
/// zero would stall the conversation after sixty-two messages - and,
/// more immediately, is what the far end checks to know it was heard.
fn mark_as_read(block_at: u64, plan: &crate::gsp::shared::Plan, upto: u32) {
    use crate::gsp::{rx, tx};
    let at = crate::memory::phys_offset().as_u64() + block_at + plan.command_at
        + tx::BYTES as u64 + rx::READ_PTR as u64;
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    unsafe { core::ptr::write_volatile(at as *mut u32, upto) };
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}

/// Show what the firmware has written into its own log buffer.
///
/// Three buffers were handed to it - `LOGINIT`, `LOGINTR`, `LOGRM` -
/// and it writes into them from the moment it starts. Decoding them
/// properly needs the format strings out of the firmware's debug
/// sections, which are not in the image we load; what can be had
/// without that is whether there is anything there at all, and the
/// shape of it. A buffer that is still zero says the firmware never
/// reached its own logging; one with records in it says it ran and
/// had something to say, and gives us something to decode later.
/// Read exactly what nouveau reads, and print ours beside its values.
///
/// Read-only. The set is the thirteen registers in the GSP block that
/// nouveau *reads* in `trace-2026-12-18/`, plus the three status
/// registers of the interrupt tree. Registers nouveau only writes are
/// left alone: some of this block is read-to-clear and a diagnostic
/// that changes what it measures is worse than none.
fn look_at_what_nouveau_looks_at(card: &crate::nvidia::Card) {
    crate::println!("  the same registers nouveau reads, ours against its:");
    for (off, name, theirs) in crate::gsp::WHAT_NOUVEAU_READS {
        let at = crate::gsp::GSP.at(*off);
        let ours = card.read(at);
        crate::println!("    {:#09x} {:<18} ours {}   nouveau {}",
            at, name, crate::nvidia::show(ours), theirs);
    }
    crate::println!("  the interrupt tree we do not service, in case it is \
        trying to signal:");
    for (at, name, theirs) in crate::gsp::intr_tree::SEEN {
        let ours = card.read(*at);
        crate::println!("    {:#09x} {:<18} ours {}   nouveau {}",
            at, name, crate::nvidia::show(ours), theirs);
    }
}

fn read_the_firmware_s_log(card: &crate::nvidia::Card, regions_at: u64) {
    use crate::gsp::{crashcat, libos, regs};

    look_at_what_nouveau_looks_at(card);

    // Whether it crashed, which is the first thing to know about a
    // processor that has stopped. One register, published format.
    let wfl0 = card.read(crate::gsp::GSP.at(crashcat::WAYFINDER));
    if crate::nvidia::answered(wfl0) && crashcat::published(wfl0) {
        crate::println!("  it has published a crash report: wayfinder {:#010x}, \
            version {}, the next level is in scratch group {}", wfl0,
            crashcat::version(wfl0),
            crashcat::group_name(crashcat::next_level_in(wfl0)));
    } else {
        crate::println!("  no crash report: the wayfinder at {:#x} reads {} and \
            its signature is not {:#06x}, so it stopped on purpose rather than \
            falling over.",
            crate::gsp::GSP.at(crashcat::WAYFINDER), crate::nvidia::show(wfl0),
            crashcat::SIGNATURE);
    }
    let _ = regs::SECOND;

    let at = |phys: u64| -> *const u8 {
        (crate::memory::phys_offset().as_u64() + phys) as *const u8
    };
    let regions = unsafe { core::slice::from_raw_parts(at(regions_at), 4096) };
    for (n, (tag, bytes)) in libos::LOGS.iter().enumerate() {
        let base = n * libos::ENTRY_BYTES;
        let log_at = u64::from_le_bytes(
            regions[base + libos::PA..base + libos::PA + 8].try_into().unwrap());
        let log = unsafe {
            core::slice::from_raw_parts(at(log_at), *bytes as usize)
        };
        let used = log.iter().rposition(|b| *b != 0).map_or(0, |n| n + 1);
        if used == 0 {
            crate::println!("  {} is empty - nothing was written to it.", tag);
            continue;
        }

        // What the first word might be, tested rather than asserted.
        //
        // Reading it as a count of eight-byte records predicts the
        // span exactly on some boots - 195 records gave 1568 bytes,
        // 205 gave 1648, both 8 + 8n to the byte - and over-predicts
        // on others, which is what would happen when the last record
        // ends in zeroes and the span is measured by looking for the
        // last non-zero byte. Consistent with every observation so
        // far and proved by none of them, so the log prints the
        // arithmetic and says whether it held rather than announcing
        // a conclusion. If it ever comes out under, the reading is
        // wrong and this says so.
        let first = u64::from_le_bytes(log[0..8].try_into().unwrap());
        let predicted = 8u64.saturating_add(first.saturating_mul(8));
        let verdict = if first == 0 || first > (*bytes as u64) / 8 {
            "which is not a plausible count of records"
        } else if predicted == used as u64 {
            "which accounts for the span exactly"
        } else if predicted > used as u64 {
            "which is over by a few bytes, as a record ending in zeroes would be"
        } else {
            "which is UNDER the span, so it is not a record count"
        };
        crate::println!("  {} has {} bytes in it. Its first word is {}: as a count \
            of eight-byte records that is {} bytes, {}.",
            tag, used, first, predicted, verdict);
        crate::println!("    the first words are:");
        for row in 0..core::cmp::min(4, used.div_ceil(16)) {
            let from = row * 16;
            let to = core::cmp::min(from + 16, used);
            let mut line = alloc::string::String::new();
            for b in &log[from..to] {
                line.push_str(&alloc::format!("{:02x} ", b));
            }
            crate::println!("    {:#06x}  {}", from, line);
        }

        // The whole buffer, onto the volume.
        //
        // Four rows of sixteen bytes is sixty-four of nine thousand -
        // and this is the firmware's own account of what it did and
        // why it stopped. On the boot that found GSP_INIT_DONE
        // answering NV_ERR_OPERATING_SYSTEM, LOGRM held 369 records
        // and we read four lines of it. The decoder for these needs
        // the firmware's log metadata, which is a separate job; what
        // is not a separate job is keeping the bytes, so that when
        // there is a decoder there is something to decode, and so one
        // boot can be held against another.
        //
        // Written whole rather than trimmed to the last non-zero byte:
        // a record that ends in zeroes is still a record, and the
        // trimming is what makes the span arithmetic above uncertain.
        let name = alloc::format!("{}.BIN", tag);
        match crate::vfs::write(&name, log) {
            Some(vol) => crate::println!("    all {} bytes saved to {} on {}",
                log.len(), name, vol),
            None => crate::println!("    {} could not be written - no writable \
                volume", name),
        }
    }
}

/// Put the firmware where the booter can find it, and describe it.
///
/// Three allocations in our own memory and a page to describe them.
/// The firmware image goes into a buffer with its page table built
/// over it; the processor's own bootloader and the signature go into
/// buffers of their own; and the two hundred and fifty-six byte
/// structure says where all three are and how the card's memory is to
/// be divided.
///
/// Returns the physical address of that structure, which is what the
/// booter reads out of its mailboxes.
fn build_the_firmware_layout(card: &crate::nvidia::Card,
                             region: u64, region_end: u64) -> Option<(u64, u32)> {
    use crate::gsp::{bootloader, radix3_build, radix3_plan, wpr, Layout};

    let fetch = |name: &str| -> Option<alloc::vec::Vec<u8>> {
        crate::vfs::read(&alloc::format!("FIRMWARE\\{}", name))
            .or_else(|| crate::vfs::read(name))
    };

    // How much memory the card has. Without this there is nowhere to
    // put anything, and a guess would put it somewhere arbitrary.
    let range = card.read(0x0010_0CE0);
    let Some(fb_bytes) = crate::gsp::usable_memory(range) else {
        crate::println!("  the memory size register at 0x100ce0 reads {} and \
            that does not decode to a plausible size. Stopping.",
            crate::nvidia::show(range));
        return None;
    };
    crate::println!("  the card has {} MiB of memory", fb_bytes / (1024 * 1024));

    let (Some(firmware), Some(boot_file), Some(signature)) =
        (fetch("GSPIMAGE.BIN"), fetch("GSPBOOT.BIN"), fetch("GSPSIG.BIN")) else {
        crate::println!("  GSPIMAGE.BIN, GSPBOOT.BIN and GSPSIG.BIN are not all \
            here. Stopping.");
        return None;
    };
    let Some(boot) = bootloader::parse(&boot_file) else {
        crate::println!("  GSPBOOT.BIN does not account for itself - {} bytes, \
            first word {:#x}. Stopping.", boot_file.len(),
            u32::from_le_bytes([boot_file[0], boot_file[1], boot_file[2],
                                boot_file[3]]));
        return None;
    };
    crate::println!("  firmware {} bytes, bootloader {} bytes at {} in its file",
        firmware.len(), boot.bytes, boot.at);
    crate::println!("  its code is {:#x} into the image, data {:#x}, manifest \
        {:#x} for {:#x}; it calls itself version {:#x}",
        boot.code_at, boot.data_at, boot.manifest_at, boot.manifest_bytes,
        boot.app_version);

    // The firmware and its page table, in one buffer.
    let Some(plan) = radix3_plan(firmware.len()) else {
        crate::println!("  a {} byte image cannot be described by three levels.",
            firmware.len());
        return None;
    };
    let Some(frame) = crate::memory::allocate_run(plan.total as u64, 4096) else {
        crate::println!("  could not find {} contiguous pages for the firmware \
            and its table.", plan.total);
        return None;
    };
    let radix3_at = frame.start_address().as_u64();
    let buffer = unsafe {
        core::slice::from_raw_parts_mut(
            (crate::memory::phys_offset().as_u64() + radix3_at) as *mut u8,
            plan.total * 4096)
    };
    if radix3_build(radix3_at, buffer, &firmware).is_none() {
        crate::println!("  the page table would not build.");
        return None;
    };
    crate::println!("  the firmware is at {:#x}: {} pages of table over {} pages \
        of image, {} in all", radix3_at, plan.at[3], plan.leaves, plan.total);

    // The bootloader and the signature, each in its own.
    let mut place = |what: &str, bytes: &[u8]| -> Option<u64> {
        let pages = (bytes.len() as u64 + 4095) / 4096;
        let frame = crate::memory::allocate_run(pages, 4096)?;
        let at = frame.start_address().as_u64();
        let into = unsafe {
            core::slice::from_raw_parts_mut(
                (crate::memory::phys_offset().as_u64() + at) as *mut u8,
                (pages * 4096) as usize)
        };
        into[..bytes.len()].copy_from_slice(bytes);
        for b in into[bytes.len()..].iter_mut() {
            *b = 0;
        }
        crate::println!("  {} at {:#x}, {} bytes", what, at, bytes.len());
        Some(at)
    };
    let boot_at = place("the bootloader",
        &boot_file[boot.at..boot.at + boot.bytes])?;
    let signature_at = place("the signature", &signature)?;

    // And the plan for the card's own memory.
    //
    // The region's bounds come from the same arithmetic FWSEC was
    // given, not from reading WPR2 back. That sounds backwards and
    // is not: the register's upper bound is the last page of the
    // region, so reading it back and subtracting gives 896 KiB for a
    // megabyte that was asked for, and 0xffe0000 for a region that
    // ends at 0x10000000. Feeding those derived numbers in produced a
    // structure whose `frtsSize` disagreed with what the card had
    // actually been told, and NVIDIA's own code puts the requested
    // size here, not a measured one.
    //
    // What the readback is good for is checking, which is done
    // above: the region exists and begins where it was asked to.
    let Some((_, reserved_at)) = where_the_region_belongs(card) else {
        return None;
    };
    let frts_at = crate::gsp::fwsec::region_below(reserved_at);
    let frts_bytes = crate::gsp::fwsec::SIZE_1MB_IN_4K as u64 * 4096;
    if frts_at != region {
        crate::println!("  the region is at {:#x} and this arithmetic says \
            {:#x} - they have to agree. Stopping.", region, frts_at);
        return None;
    }
    let Some(layout) = Layout::plan(fb_bytes, reserved_at, frts_at, frts_bytes,
                                    firmware.len() as u64, boot.bytes as u64)
        .filter(|l| l.holds_together()) else {
        crate::println!("  the card's memory cannot be divided to hold this \
            firmware below a region at {:#x}. Stopping.", region);
        return None;
    };
    crate::println!("  the card's memory, bottom up: reserved {:#x}, heap \
        outside {:#x} for {} MiB, region starts {:#x}",
        layout.rsvd_start, layout.non_wpr_heap_at,
        layout.non_wpr_heap_bytes / (1024 * 1024), layout.wpr_start);
    crate::println!("    heap {:#x} for {} MiB, firmware {:#x}, boot binary \
        {:#x}, protected {:#x} for {} KiB, end {:#x}",
        layout.heap_at, layout.heap_bytes / (1024 * 1024), layout.firmware_at,
        layout.boot_bin_at, layout.frts_at, layout.frts_bytes / 1024,
        layout.wpr_end);

    let Some(frame) = crate::memory::allocate_run(1, 4096) else {
        crate::println!("  could not find a page for the structure.");
        return None;
    };
    let meta_at = frame.start_address().as_u64();
    let meta = unsafe {
        core::slice::from_raw_parts_mut(
            (crate::memory::phys_offset().as_u64() + meta_at) as *mut u8, 4096)
    };
    for b in meta.iter_mut() {
        *b = 0;
    }
    if !layout.write_into(meta, radix3_at, firmware.len() as u64,
                          boot_at, boot.bytes as u64,
                          signature_at, signature.len() as u64) {
        crate::println!("  the structure would not write.");
        return None;
    }
    // The three offsets that come from the bootloader's own
    // descriptor rather than from the layout.
    let mut put = |at: usize, v: u64| {
        meta[at..at + 8].copy_from_slice(&v.to_le_bytes());
    };
    put(wpr::BOOTLOADER_CODE_OFF, boot.code_at as u64);
    put(wpr::BOOTLOADER_DATA_OFF, boot.data_at as u64);
    put(wpr::BOOTLOADER_MANIFEST_OFF, boot.manifest_at as u64);

    crate::println!("  the structure is at {:#x}, magic {:#x}", meta_at,
        u64::from_le_bytes(meta[0..8].try_into().unwrap()));
    Some((meta_at, boot.app_version))
}

/// Say the first thing.
///
/// `SET_GUEST_SYSTEM_INFO`: who we are and which version of the
/// interface we speak. It is the call NVIDIA's driver makes first and
/// the firmware answers with the version it wants to speak, which may
/// not be the one it was offered - so a disagreement here is a
/// negotiation and not a failure.
///
/// Writes one element into the command queue, advances the write
/// pointer, and rings the doorbell. The doorbell is a write of zero
/// to `QUEUE_HEAD(0)`; there is nothing in the value, the write is the
/// signal.
/// What the firmware is expecting next, counted from the resume.
///
/// Reset to zero when `CORE_RESUME` restarts GSP-RM, because that is
/// when its own receive counter is believed to restart.
static SEQUENCE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Whether the routine lines of a firmware call - the doorbells all
/// answering, the sequence number, the slot, its taking on the first
/// try, the queue positions, a plain NV_OK reply - are left out of the
/// log. Said in full for the first hundred calls, the bring-up, where
/// the queue has been wrong before; after that they were most of the
/// boot log - six lines a call - and pushed it past its limit before
/// the programs that matter had finished (2026-12-23). Anything unusual
/// is still said every time: a doorbell refused, a retry, an error, a
/// reply that does not come, every event the firmware raises itself.
pub fn routine_quiet() -> bool {
    SEQUENCE.load(Ordering::Relaxed) >= 100
}

/// Whether the host can still write this block of registers.
///
/// Twice on this card a host write has been refused in silence - after
/// the card's own firmware booted, and again after secure microcode ran
/// on an engine. Pulled out of the send path so that a sweep which
/// rings the doorbell several times still probes only once.
///
/// An mmiotrace of nouveau has since shown it ringing the same register
/// with the same value 627 times, so this is no longer the open question
/// it was. It is cheap and it is evidence, so it stays.
fn probe_the_doorbells(card: &crate::nvidia::Card) {
    use crate::gsp::regs;
    // Is the host still allowed to write this register at all?
    //
    // Twice on this card a host write has been refused in silence -
    // after the card's own firmware booted, and again after secure
    // microcode ran on an engine. The booter is secure microcode and
    // the processor resumed through it, so the doorbell being accepted
    // is an assumption, and it is the assumption that stands between
    // a call sitting unread in slot 2 and the firmware being poked
    // about it.
    //
    // The header says this register is read-write and its field is
    // readable, so a written value should come back. Tested on queue
    // one, which nothing uses, rather than on queue zero, which is the
    // one being rung - writing a value with a meaning into a register
    // whose field is called ADDRESS is not a test, it is a second
    // message.
    // Every doorbell but the one being rung, each with a different
    // pattern.
    //
    // One canary answers "is the block locked". Several answer a
    // better question: whether queue zero is special. A block that
    // refuses every write and a block where only the live queue
    // behaves differently are different problems, and one register
    // cannot tell them apart. There are eight of these -
    // NV_PGSP_QUEUE_HEAD__SIZE_1 - and seven of them are unused.
    //
    // The pattern differs per queue so that a register echoing its
    // neighbour's value, or every read returning the last thing
    // written anywhere, shows up as itself rather than as success.
    let mut taken = 0;
    let mut refused = 0;
    for n in 1..8u64 {
        let at = crate::gsp::GSP.at(regs::engine::QUEUE_HEAD + n * 8);
        let before = card.read(at);
        let pattern = 0x5A5A_0000 | (n as u32) << 8 | n as u32;
        card.write(at, pattern);
        let echoed = card.read(at);
        card.write(at, before);
        if echoed == pattern {
            taken += 1;
        } else {
            refused += 1;
            crate::println!("    queue {} was written {:#010x} and reads {}",
                n, pattern, crate::nvidia::show(echoed));
        }
    }
    if refused == 0 {
        if !routine_quiet() {
            crate::println!("    all {} unused doorbells took a host write and gave \
                it back, so the block is not locked.", taken);
        }
    } else if taken == 0 {
        crate::println!("    NONE of the {} unused doorbells took a host write. \
            The ring below will do nothing, and that would be why a call sits \
            unread.", refused);
    } else {
        crate::println!("    {} of the unused doorbells took a host write and {} \
            did not, which is not a locked block and not a working one.",
            taken, refused);
    }

}

/// Send one call and read the reply to it.
///
/// Everything after the greeting is this shape: frame a call into the
/// command queue, move the write pointer, ring the doorbell, and read
/// forward until the answer to that call comes back. Written once so
/// that adding a call is adding a call, which is the mistake the last
/// commit undid - a second copy of the reading, by hand, that read the
/// wrong slot and said so confidently.
fn ask_the_firmware(card: &crate::nvidia::Card, block_at: u64,
                    plan: &crate::gsp::shared::Plan, link: &mut Link,
                    regions_at: u64, app_version: u32,
                    function: u32, call: &[u8], limit_ms: u64)
                    -> Option<(u32, alloc::vec::Vec<u8>)> {
    use crate::gsp::{element, recv, regs, send, tx, PAGE};

    let command_at = crate::memory::phys_offset().as_u64() + block_at
        + plan.command_at;
    let read = |off: usize| -> u32 {
        unsafe { core::ptr::read_volatile((command_at + off as u64) as *const u32) }
    };
    let write_ptr = read(tx::WRITE_PTR);
    let slots = read(tx::MSG_COUNT);
    if slots == 0 {
        crate::println!("  the command queue says it has no slots.");
        return None;
    }
    // Their progress through our queue, so a full ring is noticed
    // before it is written into rather than afterwards.
    let theirs = unsafe {
        core::ptr::read_volatile(
            (link.queue + tx::BYTES as u64 + crate::gsp::rx::READ_PTR as u64)
                as *const u32)
    };
    let want = send::slots(call.len()) as u32;
    if recv::room(write_ptr, theirs, slots) < want {
        crate::println!("  the command queue has room for {} slot(s) and this \
            call needs {}.", recv::room(write_ptr, theirs, slots), want);
        return None;
    }

    // The sequence the firmware is expecting, which is not the write
    // pointer.
    //
    // Those two coincided for the first three messages and have been
    // the same variable here since the start. They are not the same
    // thing: nouveau keeps `gsp->cmdq.seq`, a counter of its own, and
    // the read pointer is a position in a ring.
    //
    // The distinction matters because of what happened at the resume.
    // GSP-RM restarted, and its receive counter restarted with it,
    // while the read pointer lives in shared memory and did not - so
    // it is sitting at slot 2 expecting sequence 0 and finding 2,
    // rejecting it, and never consuming the slot. That is the one
    // mechanism left that fits every observation: the doorbell takes
    // writes, the element verifies, the length is right, the function
    // is one a GSP client sends, and the firmware can plainly reach
    // the memory because it posted nine messages into it.
    //
    // A guess, but a falsifiable one with a named mechanism, which is
    // the only kind worth a boot.
    // Find the firmware's counter by trying, rather than by guessing.
    //
    // The number it expects is not readable. What *is* readable is
    // whether it consumed the slot, so the counter can be found: frame
    // the element with a sequence, ring, and if its read pointer has
    // not moved, rewrite the slot with the next number and ring again.
    // The first number it takes names the counter exactly, and that
    // answer survives in the log whether or not the call then works.
    //
    // Why this is worth a boot rather than one more guess: the record
    // says the sequence number was already eliminated - "sent as 0,
    // still refused". That experiment tested whether the sequence had
    // to equal the write pointer. It did not test whether it has to
    // continue from where the firmware's counter actually stands, and
    // if that is two then zero fails in precisely the way that makes
    // the whole field look irrelevant.
    //
    // This is not a clean design and is not meant to stay. Once the
    // write pointer has moved the slot is formally the firmware's, and
    // rewriting it risks it reading a half-written element. The
    // firmware ignoring the slot completely is the state we are
    // already in, so the trade is worth a diagnostic boot - but it is a
    // real risk, not a tidy design.
    const ATTEMPTS: u32 = 8;
    /// How long to let it pick a slot up before trying the next number.
    const SETTLE_US: u64 = 250_000;

    let quiet = routine_quiet();
    let first = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    if !quiet {
        crate::println!("  sending it as sequence {} rather than as write pointer \
            {} - these are different things, and the counter is no longer reset \
            at the resume.", first, write_ptr);
    }

    // The address, not the struct: a closure that borrowed `link` to
    // read this would still be holding that borrow when the drain below
    // asks for it mutably, and the two cannot overlap.
    let theirs_at = link.queue + tx::BYTES as u64
        + crate::gsp::rx::READ_PTR as u64;
    let theirs_now = move || -> u32 {
        unsafe { core::ptr::read_volatile(theirs_at as *const u32) }
    };

    let mut used = 0usize;
    let mut accepted: Option<u32> = None;
    let mut sequence;
    for attempt in 0..ATTEMPTS {
        sequence = first.wrapping_add(attempt);
        let Some(n) = put_in_the_queue(command_at, write_ptr, sequence,
                                       send::Waiting::ForAnAnswer, function,
                                       call)
        else {
            crate::println!("  the call would not frame, or did not verify.");
            return None;
        };
        used = n;
        let slot = command_at + PAGE as u64
            + (write_ptr % slots) as u64 * PAGE as u64;
        if !quiet || attempt > 0 { crate::println!("  {} ({}) into slot {} as sequence {}, {} slot(s), {} \
            bytes, checksum {:#010x}", recv::name(function), function,
            write_ptr % slots, sequence, used, call.len(),
            unsafe {
                core::ptr::read_volatile(
                    (slot + element::CHECKSUM as u64) as *const u32)
            }); }

        if attempt == 0 {
            // The pointer moves only once the element is wholly
            // written, and the doorbell only once the pointer has.
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            unsafe {
                core::ptr::write_volatile(
                    (command_at + tx::WRITE_PTR as u64) as *mut u32,
                    recv::advance(write_ptr, used as u32, slots));
            }
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            probe_the_doorbells(card);
        } else {
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        }

        card.write(crate::gsp::GSP.at(regs::engine::QUEUE_HEAD), 0);

        let began = crate::time::cycles();
        loop {
            if theirs_now() != theirs {
                accepted = Some(sequence);
                break;
            }
            if crate::time::us_since(began) >= SETTLE_US {
                break;
            }
            crate::time::spin_us(500);
        }
        if let Some(took) = accepted {
            if !quiet || attempt > 0 {
                crate::println!("    it consumed the slot at sequence {}, on \
                    attempt {}. Its counter was {}.", took, attempt + 1, took);
            }
            break;
        }
        if attempt + 1 < ATTEMPTS {
            crate::println!("    nothing consumed at sequence {} after {} ms; \
                rewriting the slot as {}.", sequence, SETTLE_US / 1000,
                sequence.wrapping_add(1));
        }
    }

    match accepted {
        // Carry on from the number it took, so the next call follows it.
        Some(took) => SEQUENCE.store(took.wrapping_add(1), Ordering::Relaxed),
        None => crate::println!("    it took none of the {} sequence numbers \
            from {} to {}. Either the counter is not what is wrong, or it is \
            not the only thing wrong.", ATTEMPTS, first,
            first.wrapping_add(ATTEMPTS - 1)),
    }

    let ours_now = recv::advance(write_ptr, used as u32, slots);
    if !quiet {
        crate::println!("    our queue is at {}, theirs was at {} when it went out",
            ours_now, theirs);
    }

    let answer = drain_until(card, link, plan, regions_at, app_version,
                             function, limit_ms);
    if answer.is_none() {
        let after = theirs_now();
        crate::println!("    our queue is at {} and it has read up to {}.",
            ours_now, after);
        if after == ours_now {
            crate::println!("    so it consumed the call and said nothing back - \
                which makes this about the message, not the queue.");
        } else if after == theirs {
            // Said carefully. A read pointer that has not moved means
            // the slot was not *consumed*, which is not the same as
            // not *read*: a message read and then rejected - a bad
            // sequence number, a checksum the far end computes
            // differently - also leaves the pointer where it was. The
            // first version of this line said "never read the call at
            // all", which asserts the stronger of the two.
            crate::println!("    so it has not consumed the call. Either it was \
                never poked about it, or it read it and would not take it - and \
                the doorbell test above says which of those to look at first.");
        } else {
            crate::println!("    so it read some of what was waiting but not all \
                of it.");
        }
        crate::println!("    its own queue is at {}, and we have read up to {}.",
            link.write_ptr(), link.read_ptr);
    }
    answer
}

/// Show whatever readable text a reply contains.
///
/// `GspStaticConfigInfo` is a large structure of nested parameter
/// blocks and its exact layout needs half a dozen more headers than
/// are fetched here. One field in it is the card's own name as ASCII,
/// which does not need the layout at all: a run of printable bytes is
/// findable wherever it sits, and a card that answers with its own
/// model number is not a card that might be answering by accident.
fn whatever_it_says(reply: &[u8]) {
    let mut shown = 0;
    let mut at = 0;
    while at < reply.len() {
        let b = reply[at];
        if !(0x20..0x7F).contains(&b) {
            at += 1;
            continue;
        }
        let start = at;
        while at < reply.len() && (0x20..0x7F).contains(&reply[at]) {
            at += 1;
        }
        if at - start < 8 {
            continue;
        }
        if shown == 0 {
            crate::println!("  what it says about itself:");
        }
        shown += 1;
        if shown > 12 {
            crate::println!("    ... and more");
            return;
        }
        let text = core::str::from_utf8(&reply[start..at]).unwrap_or("");
        crate::println!("    at {:>6}: {}", start, text);
    }
    if shown == 0 {
        crate::println!("  no readable text in {} bytes of reply.", reply.len());
    }
}

/// Call one control command, and check the answer against the card's
/// own part number.
///
/// `NV2080_CTRL_CMD_GPU_GET_FERMI_GPC_INFO` takes one word of
/// parameters and returns a mask of the graphics processing clusters
/// that are enabled. A GA106 has three, so three bits set is the card
/// agreeing with the part number printed in `PMC_BOOT_0` through a
/// completely different path - the control interface rather than a
/// register read.
///
/// That is the point of asking this one first. Reading three numbers
/// out of the tail of a structure proves the arithmetic; using them to
/// ask a question whose answer is already known proves the structure.
#[allow(clippy::too_many_arguments)]
// ---- the interrupt tree ---------------------------------------------

/// The vector this driver's handler was given, or zero.
static TREE_VECTOR: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
/// The card vector the firmware processor was found to own, plus one,
/// so that zero means "not known yet" and vector zero is still sayable.
static GSP_VECTOR: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
/// Where the card is in configuration space, packed, plus one in the
/// top byte so that 00:00.0 is not mistaken for "not set".
///
/// Kept here rather than threaded through the firmware boot: the
/// delivery test runs after GSP-RM has answered, and the four functions
/// between it and the command that has the device all exist for other
/// reasons.
static TREE_DEVICE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

/// The non-stalling vectors the firmware's table listed, deduplicated,
/// plus one each so zero means an empty slot. Stashed when the table is
/// read during boot, armed when something first wants to sleep on the
/// card instead of spinning at it.
static NON_STALL_VECTORS: [core::sync::atomic::AtomicU32; 16] =
    [const { core::sync::atomic::AtomicU32::new(0) }; 16];

/// What the interrupt tree's handler is registered as: the generic
/// service pass, then the one thing the tree module cannot do itself -
/// it also runs hosted against a register model, where there is no
/// scheduler - turning a wake-marked delivery into a scheduler wake.
fn gpu_interrupt() {
    crate::nvintr::serviced();
    if crate::nvintr::take_wake() {
        crate::thread::wake(crate::thread::Wait::Gpu);
    }
}
/// Whether the firmware's vector was armed before the firmware ran.
static ARMED_EARLY: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

/// What this card's own interrupt table said the firmware processor
/// owns, kept so the tree can be armed before there is anything to ask.
///
/// `MC_ENGINE_IDX_GSP` is engine 49 and on this GA106 its stalling
/// vector is 155 - leaf 4 bit 27, subtree 2. Checked against the card
/// every boot rather than trusted.
const EXPECTED_GSP_VECTOR: usize = 155;

fn tree_device() -> Option<crate::pci::Address> {
    match TREE_DEVICE.load(core::sync::atomic::Ordering::Relaxed) {
        0 => None,
        packed => Some(crate::pci::Address {
            bus: (packed >> 16) as u8,
            device: (packed >> 8) as u8,
            function: packed as u8,
        }),
    }
}

pub fn gsp_vector() -> Option<usize> {
    match GSP_VECTOR.load(core::sync::atomic::Ordering::Relaxed) {
        0 => None,
        n => Some(n as usize - 1),
    }
}

/// Print every leaf and the top, with the bits this driver has armed.
fn show_the_tree(card: &crate::nvidia::Card) {
    use crate::nvintr;
    let top = card.read(nvintr::TOP);
    crate::println!("    top {:#010x}{}", top,
        if top == 0 { " - no subtree has anything in it" } else { ":" });
    for subtree in 0..nvintr::SUBTREES {
        if top & (1 << subtree) != 0 {
            crate::println!("      subtree {} - leaves {} and {}",
                subtree, subtree * 2, subtree * 2 + 1);
        }
    }
    for index in 0..nvintr::LEAVES {
        let status = card.read(nvintr::leaf(index));
        let enabled = card.read(nvintr::leaf_en_set(index));
        let ours = nvintr::owned(index);
        if status == 0 && enabled == 0 && ours == 0 {
            continue;
        }
        crate::println!("      leaf {} status {:#010x}  enable reads {:#010x}  \
            ours {:#010x}", index, status, enabled, ours);
    }
}

/// Bring the tree up and give the card an interrupt to raise.
///
/// Returns the host vector, or nothing if there was none to be had.
/// Doing this twice is harmless and returns the same vector: the
/// claim happens once and the quietening is idempotent.
fn bring_up_the_tree(card: &crate::nvidia::Card, d: &crate::pci::Device)
    -> Option<u8>
{
    use core::sync::atomic::Ordering;
    // Claimed already. Device vectors start at 0x50, so zero is a
    // usable "not yet" and this cannot be mistaken for a real one.
    match TREE_VECTOR.load(Ordering::Relaxed) {
        0 => {}
        already => return Some(already as u8),
    }

    crate::println!("  bringing up the interrupt tree:");
    crate::println!("    what it holds before anything is written:");
    show_the_tree(card);

    // Quietening first, and only then handing the handler its window.
    // The other order would arm a handler against a tree still holding
    // whatever the video BIOS and the booter left in it, and the first
    // thing it did would be to clear bits it never armed.
    // The window first, then the quietening - the module reaches the
    // card through the window now, so there is nothing to write before
    // it knows where to write.
    if !crate::nvintr::start(card.regs.virt, card.regs.len) {
        crate::println!("    BAR0 is only {} KiB, which does not reach the \
            interrupt block at {:#x}.", card.regs.len / 1024,
            crate::nvintr::BASE);
        return None;
    }
    crate::nvintr::quieten();

    let Some(vector) = crate::interrupts::claim_vector(gpu_interrupt)
    else {
        crate::println!("    no host interrupt vector free - the tree is \
            readable but nothing can be delivered.");
        return None;
    };

    // The card has plain MSI and not MSI-X, which is the whole reason
    // msi.rs exists.
    let Some(mut msi) = crate::msi::Msi::open(d.at) else {
        crate::println!("    the card has no MSI capability, so there is no way \
            to deliver this. Releasing the vector.");
        crate::interrupts::release_vector(vector);
        return None;
    };
    let core = crate::apic::id();
    let granted = msi.aim(core, vector, 1);
    if granted == 0 {
        crate::println!("    the capability would not take an aim at apic {}. \
            Releasing the vector.", core);
        crate::interrupts::release_vector(vector);
        crate::nvintr::stop();
        return None;
    }
    msi.enable();
    crate::println!("    vector {:#04x} on apic {}, {} of {} message(s) granted, \
        {} masking", vector, core, granted, msi.wanted,
        if msi.maskable { "with" } else { "without" });
    let (address, data, control) = msi.describe();
    crate::println!("    the card holds address {:#x} data {:#06x} control \
        {:#06x} - {}", address, data, control,
        if msi.is_enabled() { "enabled" } else { "NOT enabled, so nothing will \
            arrive" });
    if !msi.is_enabled() {
        crate::interrupts::release_vector(vector);
        crate::nvintr::stop();
        return None;
    }

    // Bus mastering, or the message is never put on the bus. The card
    // had it turned on for the firmware's own DMA, but a boot that
    // reaches here another way would not.
    let command = d.at.read(0x04) & 0xFFFF;
    if command & (1 << 2) == 0 {
        crate::println!("    bus mastering was off - turning it on, or the \
            message is never put on the bus.");
        d.at.write(0x04, command | (1 << 2));
    }

    TREE_VECTOR.store(vector as u32, Ordering::SeqCst);
    TREE_DEVICE.store((1 << 24) | ((d.at.bus as u32) << 16)
        | ((d.at.device as u32) << 8) | d.at.function as u32, Ordering::SeqCst);

    Some(vector)
}

/// Prove the delivery path with the card's own trigger register.
///
/// `NV_VIRTUAL_FUNCTION_PRIV_CPU_INTR_LEAF_TRIGGER` raises a vector in
/// hardware exactly as an engine would, so every step from the leaf
/// register to this driver's handler can be tested with no firmware
/// running and no engine asked to do anything. Without it, "no
/// interrupt arrived" and "no interrupt was raised" look identical, and
/// that is the question an interrupt driver spends its life asking.
///
/// Four things, in an order where each one's failure means something
/// different:
///
/// 1. A disabled vector still latches. If this fails the register is
///    not what the header says it is and nothing below is meaningful.
/// 2. Writing the bit clears it, and writing a zero does not.
/// 3. `TOP` is silent for a latched but disabled vector, and names the
///    subtree once it is enabled. This is read out of our own first
///    boot - leaf 4 held bit 27 pending while `TOP` read zero - and is
///    worth confirming deliberately rather than inferring.
/// 4. The message arrives and the handler runs.
fn test_the_tree(card: &crate::nvidia::Card, vector: u8, candidates: &[usize]) {
    use crate::nvintr;

    // Which vector to raise.
    //
    // The first attempt at this picked a leaf that read zero - vector
    // 95, leaf 2 bit 31 - on the reasoning that a quiet leaf cannot be
    // confused with an engine's traffic. The trigger did not latch, and
    // the most likely reason is the reasoning itself: that leaf was
    // quiet because nothing on this part is wired to that bit, and a
    // vector no source implements is one the trigger has nothing to
    // raise. The card's own table lists twenty-five engines and the
    // vectors they own, and those are the bits known to exist.
    //
    // So the caller passes the vectors to try, most-known-to-exist
    // first, and each one that does not latch is reported rather than
    // ending the test. Which of them works is itself the answer to
    // "does this register do anything at all".
    let mut found = None;
    for &want in candidates {
        if want >= nvintr::VECTORS {
            continue;
        }
        let index = nvintr::leaf_of(want);
        let bit = nvintr::bit_of(want);
        nvintr::disarm(want);
        // From a known state - but *without* clearing it to get there.
        //
        // This used to write the bit first, to make sure a latch
        // afterwards was the trigger's doing. On the one candidate that
        // works that is harmless, because the vector is ours. On the
        // rest it is not: these come from the card's table, so they
        // belong to the display and the fault engines, and writing
        // their bits discards pending interrupts on a card that is
        // driving a panel. The whole discipline in this file is that
        // bits outside OWNED are read and left alone.
        //
        // So a candidate already latched is skipped instead. One fewer
        // thing to test against is a smaller loss than somebody else's
        // notification.
        if card.read(nvintr::leaf(index)) & bit != 0 {
            crate::println!("    vector {} (leaf {} bit {}) is already pending \
                and is not ours to clear, so a latch could not be attributed. \
                Trying the next.", want, index, want % 32);
            continue;
        }
        nvintr::trigger(want);
        let after = card.read(nvintr::leaf(index));
        if after & bit != 0 {
            crate::println!("    vector {} latched while disabled - leaf {} \
                reads {:#010x}. Testing on this one.", want, index, after);
            found = Some(want);
            break;
        }
        crate::println!("    vector {} (leaf {} bit {}) did not latch - leaf {} \
            reads {:#010x}.", want, index, want % 32, index, after);
    }
    let Some(test) = found else {
        crate::println!("    none of the {} candidate vector(s) latched when \
            written to the trigger at {:#x}. Either that register is not what \
            the header says it is, or it needs something this driver has not \
            done. The tree is still readable and armable; what is untested is \
            delivery.", candidates.len(), nvintr::LEAF_TRIGGER);
        return;
    };
    let index = nvintr::leaf_of(test);
    let bit = nvintr::bit_of(test);

    // And TOP says nothing about it, because the enables gate the tree
    // above the leaf even though they do not gate the latch.
    let quiet = card.read(nvintr::TOP);
    if quiet & (1 << nvintr::subtree_of(index)) == 0 {
        crate::println!("      and top still reads {:#010x} - a latched vector \
            that is not enabled does not reach it. This is why our first boot \
            could hold a pending firmware interrupt with top reading zero.",
            quiet);
    } else {
        crate::println!("      but top reads {:#010x}, which has this subtree in \
            it - so the enables do not gate the top after all, and the earlier \
            reading of our own boot was wrong.", quiet);
    }

    // Writing a zero does nothing; writing the bit clears it.
    card.write(nvintr::leaf(index), 0);
    if card.read(nvintr::leaf(index)) & bit == 0 {
        crate::println!("      writing zero cleared it, so this register is not \
            write-one-to-clear and every clear in this driver is wrong.");
        return;
    }
    card.write(nvintr::leaf(index), bit);
    let cleared = card.read(nvintr::leaf(index));
    if cleared & bit != 0 {
        crate::println!("      writing the bit did not clear it - leaf {} still \
            reads {:#010x}.", index, cleared);
        return;
    }
    crate::println!("      write-one-to-clear confirmed: a zero left it alone \
        and the bit cleared it.");

    // Before asking the card to deliver anything: can anything be
    // delivered to this vector at all?
    //
    // A self-addressed interrupt from the local APIC enters the same
    // IDT entry the card's message would, runs the same handler, and
    // increments the same counter - without the card, the PCI fabric or
    // the IOMMU being involved. So it splits the delivery chain in half
    // at the one point where the halves have different owners.
    //
    // If this does not arrive, nothing the card does can, and the card
    // is innocent. If it does and the card's message does not, then
    // everything from the IDT inwards works and the message is being
    // lost between the card and the local APIC - which on this machine
    // means the capability, bus mastering, or AMD-Vi.
    if !prove_the_vector_is_live(vector) {
        crate::println!("      so nothing is asked of the card: a message it \
            sent correctly would be lost in the same place.");
        nvintr::disarm(test);
        card.write(nvintr::leaf(index), bit);
        return;
    }

    // Arm it, trigger it, and see whether it arrives.
    nvintr::arm(test);
    let passes = nvintr::passes();
    let empty = nvintr::empty_passes();
    let before = nvintr::events(test);
    let was_listening = x86_64::instructions::interrupts::are_enabled();

    nvintr::trigger(test);
    // Read the top before letting the interrupt in, so that the pending
    // state is observed rather than inferred from a handler that has
    // already cleared it.
    let raised = card.read(nvintr::TOP);
    if raised & (1 << nvintr::subtree_of(index)) != 0 {
        crate::println!("      armed and triggered: top reads {:#010x} and names \
            subtree {}", raised, nvintr::subtree_of(index));
    } else {
        crate::println!("      armed and triggered, but top reads {:#010x} and \
            does not name subtree {} - so the message cannot be on its way.",
            raised, nvintr::subtree_of(index));
    }

    x86_64::instructions::interrupts::enable();
    let began = crate::time::cycles();
    while nvintr::events(test) == before
        && crate::time::us_since(began) < 100_000
    {
        core::hint::spin_loop();
    }
    let took = crate::time::us_since(began);
    if !was_listening {
        x86_64::instructions::interrupts::disable();
    }

    let arrived = nvintr::events(test) - before;
    if arrived == 0 {
        crate::println!("      nothing arrived in {} us. The vector latched and \
            the top named it, so the tree is right and the delivery is not: \
            {} host interrupt(s) have been taken on {:#04x} in total.",
            took, crate::interrupts::firings(vector), vector);
        crate::println!("      the card still holds leaf {} at {:#010x} and top \
            at {:#010x}", index, card.read(nvintr::leaf(index)),
            card.read(nvintr::TOP));
        where_was_it_lost(vector);
    } else {
        crate::println!("      it arrived after {} us - {} event(s) on vector \
            {}, {} service pass(es), {} of them with nothing of ours in them.",
            took, arrived, test, nvintr::passes() - passes,
            nvintr::empty_passes() - empty);
        let left = card.read(nvintr::leaf(index));
        if left & bit == 0 {
            crate::println!("      and the handler cleared it: leaf {} reads \
                {:#010x}, top reads {:#010x}. The whole path works - leaf, \
                enable, subtree, top, msi, apic, idt, handler.",
                index, left, card.read(nvintr::TOP));
        } else {
            crate::println!("      but leaf {} still reads {:#010x}, so the \
                handler ran without clearing what woke it.", index, left);
        }
    }
    nvintr::disarm(test);
    card.write(nvintr::leaf(index), bit);
}

/// Ask the firmware which interrupt vector belongs to which engine.
///
/// The one question whose answer cannot be derived, guessed from a
/// trace, or read out of a register. On GA100 and later the host does
/// not assign vectors - the firmware does - and the proof that it is
/// not a constant is in our own two traces: nouveau armed leaf 4 bit 27
/// and then leaf 4 bit 26 on this card and only bit 26 ever fired,
/// while our first boot latched bit 27.
fn ask_for_the_interrupt_table(card: &crate::nvidia::Card, block_at: u64,
                               plan: &crate::gsp::shared::Plan, link: &mut Link,
                               regions_at: u64, app_version: u32,
                               client: u32, subdevice: u32) {
    use crate::gsp::control::{self, intr_table as it};
    use crate::gsp::send;
    use crate::nvintr;

    // At most a control call's body.
    let mut call = alloc::vec![0u8; control::BYTES + it::BYTES];
    let params = alloc::vec![0u8; it::BYTES];
    let Some(len) = control::build(&mut call, client, subdevice,
                                   control::INTERNAL_INTR_GET_KERNEL_TABLE,
                                   &params) else {
        crate::println!("  the interrupt table call would not build.");
        return;
    };
    crate::println!("  asking which interrupt vector belongs to which engine: \
        {} bytes of parameters", it::BYTES);

    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link, regions_at,
                                       app_version, send::GSP_RM_CONTROL,
                                       &call[..len], 8000) else {
        return;
    };
    let Some((status, answer)) = control::answer(&reply) else {
        crate::println!("  the reply is {} bytes, too short to be a control \
            answer.", reply.len());
        return;
    };
    if status != 0 {
        crate::println!("  it refused with {:#010x} ({}), so the vector \
            assignment stays unknown. Whatever was armed before the firmware \
            spoke stays armed and unverified.",
            status, send::result_name(status));
        return;
    }
    let Some(count) = it::length(answer) else {
        crate::println!("  it answered with {} byte(s) and the structure is {} - \
            or the length it reports is not one the table can hold.",
            answer.len(), it::BYTES);
        return;
    };
    crate::println!("  it listed {} engine(s):", count);

    // Every row, named or not. The first version printed only the ones
    // this driver has a name for, which hid that the small numbers in
    // the non-stalling column - 2, 7, 8, 10 - are vectors in leaf 0,
    // and that those are exactly the bits nouveau arms there.
    //
    // A vector of 0xffffffff is the table's "none"; printing it as a
    // number gives "leaf 134217727 bit 31", which is arithmetic on a
    // sentinel and reads as a parsing failure.
    let show = |v: u32| -> alloc::string::String {
        if (v as usize) < nvintr::VECTORS {
            alloc::format!("{} (leaf {} bit {})", v,
                nvintr::leaf_of(v as usize), v % 32)
        } else if v == u32::MAX {
            alloc::string::String::from("none")
        } else {
            alloc::format!("{} - outside the {} this part has", v,
                nvintr::VECTORS)
        }
    };
    let mut gsp = None;
    let mut known: alloc::vec::Vec<usize> = alloc::vec::Vec::new();
    for index in 0..count {
        let Some(e) = it::entry(answer, index) else { break };
        crate::println!("    engine {:>3} {:<26} stall {:<18} non-stall {}",
            e.engine, nvintr::engine_name(e.engine), show(e.stall),
            show(e.non_stall));
        for v in [e.stall, e.non_stall] {
            if (v as usize) < nvintr::VECTORS && !known.contains(&(v as usize)) {
                known.push(v as usize);
            }
        }
        // The non-stalling ones, kept for whoever first wants to sleep
        // on the card: the firmware never says which of these a
        // channel's releases raise, so the sleeper arms them all and
        // the counters say afterwards which one fired.
        if (e.non_stall as usize) < nvintr::VECTORS {
            use core::sync::atomic::Ordering;
            let keep = e.non_stall + 1;
            for slot in NON_STALL_VECTORS.iter() {
                match slot.compare_exchange(0, keep, Ordering::SeqCst,
                                            Ordering::SeqCst) {
                    Ok(_) => break,
                    Err(held) if held == keep => break,
                    Err(_) => continue,
                }
            }
        }
        if e.engine == nvintr::ENGINE_GSP {
            gsp = Some((e.stall, e.non_stall));
        }
    }
    for category in 0..it::CATEGORIES {
        if let Some((from, to)) = it::category(answer, category) {
            if from == 0xFF {
                continue;
            }
            crate::println!("    category {} ({}) owns subtree(s) {}..{}",
                category, it::category_name(category), from, to);
        }
    }

    // And the point of the call.
    let Some((stall, non_stall)) = gsp else {
        crate::println!("  the firmware processor is not in its own table, \
            which is not something this driver can work around. Whatever was \
            armed before it spoke stays armed and unverified.");
        return;
    };
    crate::println!("  the firmware processor is engine {} and owns vector {} - \
        leaf {} bit {}. Its non-stalling vector is {}.",
        nvintr::ENGINE_GSP, stall, nvintr::leaf_of(stall as usize), stall % 32,
        non_stall);

    if stall as usize >= nvintr::VECTORS {
        crate::println!("    which is outside the {} vectors this part has. \
            Whatever was armed before the firmware spoke stays armed and \
            unverified.", nvintr::VECTORS);
        return;
    }
    if !nvintr::is_up() {
        crate::println!("    the tree was never brought up, so there is nothing \
            to arm it in.");
        return;
    }

    // Was the guess right?
    //
    // The tree armed vector EXPECTED_GSP_VECTOR before the firmware
    // existed, because there was nothing to ask yet. This is the card
    // answering, and the only thing that makes arming on a remembered
    // number honest rather than lucky.
    if ARMED_EARLY.load(core::sync::atomic::Ordering::Relaxed) != 0 {
        if stall as usize == EXPECTED_GSP_VECTOR {
            crate::println!("    which is the {} armed before the firmware \
                ran, so the boot's own signals were delivered rather than \
                latched.", EXPECTED_GSP_VECTOR);
        } else {
            crate::println!("    which is NOT the {} armed before the firmware \
                spoke. Disarming that and arming this. Nothing was misdelivered \
                - the firmware raised the right vector and nobody was listening \
                on it, which is where this driver was yesterday.",
                EXPECTED_GSP_VECTOR);
            nvintr::disarm(EXPECTED_GSP_VECTOR);
        }
    }

    // What this settles about the trace, which had been read the other
    // way round.
    //
    // nouveau armed leaf 4 bit 27 and then leaf 4 bit 26, and bit 26
    // fired 5,126 times while bit 27 never fired at all. That was read
    // here as "the firmware's vector is whichever one fires". It is
    // not: 155 is bit 27 and 154 is bit 26, and the card says 155 is
    // the firmware processor and 154 is the display. So the five
    // thousand interrupts in that trace are a laptop panel refreshing,
    // and in three seconds of driver load with a working GSP-RM, the
    // firmware processor raised its own vector **no times at all**.
    //
    // Which also means the bit latched in our boots - bit 27, with no
    // enable behind it - was the firmware processor, and the one thing
    // this file previously called an unexplained difference from
    // nouveau was the firmware doing exactly what it should.
    if stall == 155 {
        crate::println!("    155 is leaf 4 bit 27 - the bit our own boots have \
            been latching all along. nouveau's 5,126 interrupts were on bit 26, \
            which this table says is the display, not the firmware.");
    }

    GSP_VECTOR.store(stall + 1, core::sync::atomic::Ordering::SeqCst);

    // What the handler needs, registered before the vector is enabled.
    //
    // These used to be registered three hundred lines further down,
    // after the delivery test - which enables interrupts - and after a
    // whole control round trip. In between, the firmware's vector was
    // armed with no source-clear registered: the handler would have
    // cleared leaf 4 bit 27 with SWGEN0 still latched underneath, the
    // leaf would have re-asserted, and every pass would have counted as
    // handled - so the consecutive-empty guard could never see it and
    // only the rate guard would, after ten thousand interrupts.
    //
    // It survived the boot that found it only because the polling drain
    // had already cleared SWGEN0 three times, so nothing was latched
    // under the leaf. A dependency on polling having run first, in the
    // code path whose whole purpose is to stop polling.
    if !register_what_the_handler_needs(card, stall as usize) {
        return;
    }

    // Then clear the latch, so the next thing the firmware posts is an
    // edge rather than a level nobody can see, and re-arm the PCI side
    // so it is willing to carry it. nouveau's order, from the trace.
    card.write(crate::gsp::GSP.at(crate::gsp::regs::falcon::IRQSCLR),
               crate::gsp::regs::falcon::SWGEN0);
    nvintr::arm(stall as usize);
    card.write(crate::gsp::regs::config_mirror::REARM_MSI, 0);
    crate::println!("    armed, latch cleared, pci side re-armed. Leaf {} now \
        reads {:#010x} and top reads {:#010x}.", nvintr::leaf_of(stall as usize),
        card.read(nvintr::leaf(nvintr::leaf_of(stall as usize))),
        card.read(nvintr::TOP));

    // And then read the queue once, whether or not anything says to.
    //
    // Clearing the latch is what makes the *next* raise an edge. It
    // does nothing for a message the firmware posted before it, which
    // is now sitting in the ring with its announcement thrown away and
    // no edge left to make another. Nobody will ever be told about it.
    //
    // Both of the agents asked to look at this arrived at the same
    // missing step independently, which is the only reason it is here
    // and not found on some later boot as a message that went missing.
    use crate::gsp::recv;
    let waiting = link.write_ptr();
    if recv::available(waiting, link.read_ptr, link.slots) != 0 {
        crate::println!("    and the queue already holds {} slot(s) posted \
            before the latch was cleared - reading them now, because their \
            announcement is gone and no edge will replace it.",
            recv::available(waiting, link.read_ptr, link.slots));
        drain_until(card, link, plan, regions_at, app_version,
                    send::GSP_RUN_CPU_SEQUENCER, 50);
    } else {
        crate::println!("    the queue is empty, so nothing was stranded by \
            clearing the latch.");
    }

    // And now the delivery test, which could not run before this call
    // because until now no vector was known to exist.
    //
    // The firmware processor's own vector first, because it is the one
    // this driver needs and because it is certainly implemented - it
    // has been latching on every boot. Then the rest of the table,
    // which gives the test somewhere else to go if the trigger turns
    // out to need something a stalling vector does not have.
    let vector = TREE_VECTOR.load(core::sync::atomic::Ordering::Relaxed);
    if vector == 0 {
        return;
    }
    let mut order = alloc::vec![stall as usize];
    for v in known {
        if v != stall as usize {
            order.push(v);
        }
    }
    crate::println!("  testing delivery, {} vector(s) to try:", order.len());
    test_the_tree(card, vector as u8, &order);

    // However that went, the firmware's vector is left armed: the test
    // disarms whatever it used, and this is the one thing here that is
    // not a test.
    nvintr::arm(stall as usize);

    // And the experiment the proven delivery path makes attributable,
    // which listens for two seconds - a demonstration, so on `full`.
    if GPU_FULL.load(core::sync::atomic::Ordering::Relaxed) {
        route_the_firmware_s_interrupt(card, block_at, plan, link, regions_at,
                                       app_version, client, subdevice);
    }
}

/// What the tree did, printed once at the end of a run.
fn what_the_tree_did(card: &crate::nvidia::Card) {
    use crate::nvintr;
    if !nvintr::is_up() {
        return;
    }
    crate::println!("  the interrupt tree:");
    let vector = TREE_VECTOR.load(core::sync::atomic::Ordering::Relaxed) as u8;

    // A moment of listening before reporting.
    //
    // The firmware boot above runs with interrupts off and polls, on
    // purpose: an interrupt taken between a sequencer message being
    // read and its first operation is the ten-millisecond race this
    // driver lost on nine boots, and re-introducing it to collect a
    // statistic would be a poor trade. So the card's messages are
    // latched in the local APIC rather than delivered, and this is
    // where they are let in.
    //
    // Fifty milliseconds because this is a report and not a wait: the
    // firmware has already answered everything it was asked.
    let was_listening = x86_64::instructions::interrupts::are_enabled();
    let before = nvintr::passes();
    x86_64::instructions::interrupts::enable();
    let began = crate::time::cycles();
    while crate::time::us_since(began) < 50_000 {
        core::hint::spin_loop();
    }
    if !was_listening {
        x86_64::instructions::interrupts::disable();
    }
    if nvintr::passes() > before {
        crate::println!("    {} pass(es) arrived in the fifty milliseconds this \
            spent listening - the boot itself polls with interrupts off, so \
            anything the firmware raised was waiting in the local apic.",
            nvintr::passes() - before);
    } else {
        crate::println!("    nothing was waiting when interrupts were let in for \
            fifty milliseconds.");
    }
    crate::println!("    {} service pass(es), {} of them with nothing of ours \
        in them; {} host interrupt(s) taken on vector {:#04x}",
        nvintr::passes(), nvintr::empty_passes(),
        crate::interrupts::firings(vector), vector);
    if nvintr::stormed() {
        crate::println!("    and the subtrees were turned off: either nothing \
            of ours was pending for a thousand passes in a row, or there were \
            more passes in this boot than any working driver produces.");
    }
    if let Some((v, at, bits)) = nvintr::clears_too() {
        crate::println!("    servicing vector {} also clears {:#010x} at \
            {:#x}", v, bits, at);
    }
    match (nvintr::rearms_at(), nvintr::retriggers_at()) {
        (Some(r), Some(t)) => crate::println!("    every pass re-arms the pci \
            side at {:#x}; a pass that cleared cleanly retriggers at {:#x}",
            r, t),
        (None, _) => crate::println!("    nothing re-arms the pci side, so at \
            most one interrupt can ever arrive."),
        (Some(r), None) => crate::println!("    every pass re-arms at {:#x}, \
            nothing retriggers.", r),
    }
    if let Some(v) = gsp_vector() {
        crate::println!("    the firmware processor's vector {} fired {} time(s)",
            v, nvintr::events(v));
    }
    crate::println!("    top has held {:#010x} in total", nvintr::top_seen());
    for index in 0..nvintr::LEAVES {
        let (seen, last, ours) =
            (nvintr::seen(index), nvintr::last(index), nvintr::owned(index));
        if seen == 0 && ours == 0 {
            continue;
        }
        crate::println!("      leaf {} has held {:#010x}, last read {:#010x}, \
            ours {:#010x}", index, seen, last, ours);
    }
    show_the_tree(card);
}

/// Whether an interrupt on this vector reaches the handler at all.
///
/// Sent by the local APIC to itself. The card, the PCI fabric and the
/// IOMMU take no part, so a failure here is this kernel's and a success
/// means everything from the IDT entry inwards is working.
fn prove_the_vector_is_live(vector: u8) -> bool {
    let before = crate::interrupts::firings(vector);
    let was_listening = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::enable();
    crate::apic::ipi_fixed(crate::apic::id(), vector);
    let began = crate::time::cycles();
    while crate::interrupts::firings(vector) == before
        && crate::time::us_since(began) < 10_000
    {
        core::hint::spin_loop();
    }
    if !was_listening {
        x86_64::instructions::interrupts::disable();
    }
    let arrived = crate::interrupts::firings(vector) - before;
    if arrived == 0 {
        crate::println!("      a self-addressed interrupt on {:#04x} did not \
            arrive in 10000 us, so the idt entry, the vector or this core's \
            apic is wrong.", vector);
        return false;
    }
    // The handler will have run a tree pass and found nothing of ours,
    // which counts as an empty pass. Said here so that the count is not
    // read later as the card misbehaving.
    crate::println!("      a self-addressed interrupt on {:#04x} arrived, so \
        the vector, the idt entry and the handler are live. One of the empty \
        passes below is this.", vector);
    true
}

/// Where a message that did not arrive was lost.
///
/// Three readings, each of which rules out a different half of the
/// chain. None of them is conclusive alone; between them they say which
/// end to look at next.
fn where_was_it_lost(vector: u8) {
    // Did the message land on a different vector? The data field is
    // written as one dword with the top half preserved, and getting
    // that wrong puts the vector somewhere this driver is not looking.
    let mut elsewhere = false;
    for index in 0..crate::interrupts::DEVICE_COUNT {
        let v = crate::interrupts::DEVICE_FIRST + index as u8;
        if v == vector {
            continue;
        }
        let n = crate::interrupts::firings(v);
        if n > 0 {
            crate::println!("      vector {:#04x} has taken {} interrupt(s) - \
                not ours, but worth knowing while one of ours is missing.",
                v, n);
            elsewhere = true;
        }
    }
    if !elsewhere {
        crate::println!("      no other device vector has taken anything, so \
            the message did not simply land somewhere else.");
    }

    let Some(at) = tree_device() else { return };

    // Did the card try and get refused? The status half of the command
    // register latches a master abort, which is what a write the
    // fabric would not carry looks like from the card's side.
    let status = (at.read(0x04) >> 16) & 0xFFFF;
    crate::println!("      the card's status register reads {:#06x}", status);
    for (bit, what) in [(13u32, "master abort"), (12, "target abort received"),
                        (11, "target abort signalled"),
                        (14, "system error signalled"),
                        (15, "parity error detected")] {
        if status & (1 << bit) != 0 {
            crate::println!("        and bit {} is set - {}. The card tried and \
                the write did not land.", bit, what);
        }
    }
    if status & 0xF800 == 0 {
        crate::println!("        no abort or error bits, so either the write \
            landed and was dropped after the card, or the card never made it.");
    }

    // And what the capability holds now, read back rather than
    // remembered, in case something has rewritten it.
    if let Some(msi) = crate::msi::Msi::open(at) {
        let (address, data, control) = msi.describe();
        crate::println!("      its MSI capability now reads address {:#x} data \
            {:#06x} control {:#06x}, {}", address, data, control,
            if msi.is_enabled() { "still enabled" } else { "NO LONGER enabled" });
        let want = 0xFEE0_0000u64 | ((crate::apic::id() as u64) << 12);
        if address != want {
            crate::println!("        which is not the {:#x} it was given.", want);
        }
        if data as u8 != vector {
            crate::println!("        and its vector is {:#04x}, not the {:#04x} \
                it was given.", data as u8, vector);
        }
    }
    let command = at.read(0x04) & 0xFFFF;
    if command & (1 << 2) == 0 {
        crate::println!("      and bus mastering is off again, so the card \
            cannot write anywhere.");
    }
}

/// Unmask `SWGEN0` and see whether a message announces itself.
///
/// `SWGEN0` is the falcon's "software generated interrupt zero" - on a
/// GSP it is the firmware saying it has put something in the host's
/// queue. This driver already reads it: every message so far has been
/// found by polling the queue and then acknowledged with
/// `IRQSCLR = 0x40`. What has never happened is the other direction, a
/// message arriving without being looked for.
///
/// The reason appears in the mmiotrace. nouveau touches this falcon's
/// interrupt registers three times in 30,913 accesses:
///
/// ```text
/// W 0x0110004 = 0x00000040   IRQSCLR, clearing SWGEN0, once
/// W 0x0110014 = 0xffffffff   IRQMCLR, masking everything off, twice
/// ```
///
/// and never reads `IRQSTAT`, never writes `IRQDEST`, and never touches
/// the RISC-V core's own interrupt block. So the working driver turns
/// this off deliberately and polls, and nothing in it depends on the
/// firmware raising anything.
///
/// Going beyond what the reference driver does is a reason for care and
/// not a reason against: a host meant to run this card alongside
/// everything else cannot spend a core on a queue pointer forever. The
/// care taken here is that every register is printed before and after,
/// and read back rather than assumed.
///
/// Two registers do the routing, and the manual's letters say which is
/// which. `IRQMASK` is `R--4R` - read-only - so unmasking is a write to
/// `IRQMSET`, not to the mask. `IRQDEST` is `RW-4R`, and its low
/// sixteen bits say host or falcon per source while its high sixteen
/// pick which host path. Bit 6 and bit 22 are `SWGEN0`'s.
fn route_the_firmware_s_interrupt(card: &crate::nvidia::Card, block_at: u64,
                                  plan: &crate::gsp::shared::Plan,
                                  link: &mut Link, regions_at: u64,
                                  app_version: u32, client: u32,
                                  subdevice: u32) {
    use crate::gsp::{regs, GSP};
    use crate::nvintr;

    let Some(vector) = gsp_vector() else {
        crate::println!("  the firmware's vector is not known, so there is \
            nothing to route it to.");
        return;
    };
    let leaf_index = nvintr::leaf_of(vector);
    let bit = nvintr::bit_of(vector);

    let falcon = |off: u64| card.read(GSP.at(off));
    // The RISC-V block is a plain offset in BAR0, not one of the
    // falcon engines, so it is addressed directly.
    let riscv = |off: u64| card.read(regs::SECOND + off);

    crate::println!("  routing the firmware's own signal to this host:");
    crate::println!("    before: falcon IRQSTAT {:#010x}, IRQMASK {:#010x}, \
        IRQDEST {:#010x}", falcon(regs::falcon::IRQSTAT),
        falcon(regs::falcon::IRQMASK), falcon(regs::falcon::IRQDEST));
    crate::println!("            risc-v IRQMASK {:#010x}, IRQDEST {:#010x} \
        - the risc-v mask is read-only from here, so it is the firmware's",
        riscv(regs::riscv::IRQMASK), riscv(regs::riscv::IRQDEST));

    // What the firmware has set up, read and not written.
    //
    // The host does not program this routing - the firmware does, and
    // NVIDIA's own driver contains no write to IRQDEST, IRQMSET or
    // IRQMCLR anywhere. On a RISC-V falcon the host-visible cause set
    // is `IRQSTAT & RISCV_IRQMASK & RISCV_IRQDEST`, and RISCV_IRQMASK
    // is read-only from here. An earlier version of this function
    // wrote the falcon's IRQDEST and IRQMSET, which was harmless and
    // beside the point.
    let riscv_mask = riscv(regs::riscv::IRQMASK);
    let riscv_dest = riscv(regs::riscv::IRQDEST);
    let routed = riscv_mask & riscv_dest;
    crate::println!("    the firmware routes {:#010x} to this host \
        (IRQMASK {:#010x} and IRQDEST {:#010x} together)",
        routed, riscv_mask, riscv_dest);
    if routed & regs::falcon::SWGEN0 != 0 {
        crate::println!("      and SWGEN0 is in it, so the firmware does mean \
            to signal us.");
    } else {
        crate::println!("      and SWGEN0 is NOT in it, so the firmware is not \
            routing its signal to this host and nothing below can arrive.");
    }

    // The handoff from polling to interrupts, in the order nouveau does
    // it on this card at 133.1286 in the trace - four writes, seventeen
    // microseconds apart:
    //
    //     W 0xb81010 = 0x08000000   clear leaf 4 bit 27, stale
    //     W 0xb81210 = 0x08000000   arm vector 155
    //     W 0x110004 = 0x00000040   clear the SWGEN0 latch
    //     W 0x088704 = 0x00000000   re-arm the PCI side
    //
    // This driver was doing the first two.
    //
    // Which model this follows, since this file briefly carried both in
    // adjacent comments: **edge**. SWGEN0 is a latch, and a falcon
    // signals the tree only when its set of host-routed causes goes
    // from empty to non-empty. That is the only model that explains
    // five boots of silence after draining without clearing, and the
    // only one that explains why INTR_RETRIGGER exists at all. The
    // level reading - clear the leaf under a held SWGEN0 and it sets
    // again at once - predicts a storm, and the failure actually
    // observed is the opposite of a storm. Clearing the source before
    // the leaf is correct under either, so the code never diverged; the
    // comments did.
    //
    // The
    // firmware raised SWGEN0 during boot, this driver drained those
    // messages by polling the queue and never cleared it, so the set
    // never returned to empty and no message after that could produce
    // an edge. nouveau's single IRQSCLR write is that clear, done
    // deliberately; it was read here as a leftover.
    // The handoff already happened, where the vector was armed. What is
    // left here is the experiment.
    match (nvintr::clears_too(), nvintr::rearms_at(), nvintr::retriggers_at()) {
        (Some(_), Some(_), Some(_)) => {}
        _ => {
            crate::println!("    the handler is not fully registered, so the \
                vector should not be armed and this experiment would be \
                measuring the wrong thing.");
            return;
        }
    }
    crate::println!("    starting from: falcon IRQSTAT {:#010x}, leaf {} \
        {:#010x}", falcon(regs::falcon::IRQSTAT), leaf_index,
        card.read(nvintr::leaf(leaf_index)));

    // And now a question with a known answer, as the stimulus.
    //
    // GET_FERMI_GPC_INFO was answered earlier in this same boot, so a
    // reply is not in doubt and the only thing being measured is
    // whether the reply announces itself.
    let before_events = nvintr::events(vector);
    let before_firings = crate::interrupts::firings(
        TREE_VECTOR.load(core::sync::atomic::Ordering::Relaxed) as u8);

    use crate::gsp::{control, send};
    let mut call = [0u8; control::BYTES + control::GPC_INFO_BYTES];
    let params = [0u8; control::GPC_INFO_BYTES];
    let Some(len) = control::build(&mut call, client, subdevice,
                                   control::GET_FERMI_GPC_INFO, &params) else {
        crate::println!("    the stimulus would not build.");
        return;
    };
    crate::println!("    asking it the cluster question again, as something \
        with a known answer to announce:");
    let answered = ask_the_firmware(card, block_at, plan, link, regions_at,
                                    app_version, send::GSP_RM_CONTROL,
                                    &call[..len], 8000).is_some();

    // Read the hardware before letting any interrupt in. The latch is
    // the measurement; delivery is a separate question and already
    // answered.
    let stat = falcon(regs::falcon::IRQSTAT);
    let leaf_now = card.read(nvintr::leaf(leaf_index));
    let top_now = card.read(nvintr::TOP);
    crate::println!("    it {} the question. falcon IRQSTAT {:#010x}, leaf {} \
        {:#010x}, top {:#010x}", if answered { "answered" } else { "did not answer" },
        stat, leaf_index, leaf_now, top_now);

    if leaf_now & bit != 0 {
        crate::println!("    **the firmware raised its own vector.** Bit {} of \
            leaf {} is set and this driver did not set it. A message now \
            announces itself.", vector % 32, leaf_index);
    } else if stat & regs::falcon::SWGEN0 != 0 {
        crate::println!("    SWGEN0 is set in the falcon but bit {} of leaf {} \
            is not, so the firmware did signal and the signal does not reach \
            the tree. The routing between them is somewhere else - most \
            likely the risc-v core's own IRQDEST, which is writable and which \
            this did not touch.", vector % 32, leaf_index);
    } else {
        crate::println!("    neither SWGEN0 nor bit {} of leaf {} is set, so \
            the firmware answered without signalling at all. On this release \
            it may simply not use SWGEN0 for a reply to a synchronous call - \
            the host asked, so the host is already looking.",
            vector % 32, leaf_index);

        // Which leaves the question this cannot answer: does SWGEN0
        // route to the tree at all? "The firmware does not signal" and
        // "the signal goes nowhere" look identical from here, and they
        // are the same confusion the leaf trigger exists to resolve,
        // one layer further up.
        //
        // IRQSSET is the answer. Writing a one to it raises the
        // interrupt as the source would, so the falcon believes SWGEN0
        // fired without the firmware having fired it.
        crate::println!("    raising SWGEN0 by hand, to tell \"the firmware \
            does not signal\" from \"the signal goes nowhere\":");
        card.write(GSP.at(regs::falcon::IRQSSET), regs::falcon::SWGEN0);
        let raised = falcon(regs::falcon::IRQSTAT);
        let leaf_raised = card.read(nvintr::leaf(leaf_index));
        crate::println!("      falcon IRQSTAT {:#010x}, leaf {} {:#010x}, top \
            {:#010x}", raised, leaf_index, leaf_raised,
            card.read(nvintr::TOP));

        if raised & regs::falcon::SWGEN0 == 0 {
            crate::println!("      IRQSSET did not even set it, so the write \
                did not land or that register is not at {:#x}.",
                regs::falcon::IRQSSET);
        } else if leaf_raised & bit != 0 {
            crate::println!("      **SWGEN0 routes to the tree.** The host set \
                it and leaf {} bit {} followed, so the wiring is right and the \
                firmware simply does not use it for this. Something else \
                announces an unsolicited message, or nothing does and polling \
                is the interface.", leaf_index, vector % 32);
        } else {
            // One more thing between the falcon and the tree, and it
            // is already in this driver: NVIDIA writes INTR_RETRIGGER
            // after servicing so that a message arriving mid-service is
            // not lost. nouveau never writes it, because nouveau never
            // routes any of this.
            crate::println!("      SWGEN0 is set and leaf {} bit {} is not. \
                Retriggering, which is the one step left between them:",
                leaf_index, vector % 32);
            let_it_signal_again(card);
            let after_retrigger = card.read(nvintr::leaf(leaf_index));
            if after_retrigger & bit != 0 {
                crate::println!("      and now it is set. The firmware's signal \
                    reaches the tree only through INTR_RETRIGGER, so that write \
                    belongs on every path that wants an interrupt and not only \
                    after a drain.");
            } else {
                crate::println!("      still not set - leaf {} reads {:#010x}. \
                    So SWGEN0 does not reach this leaf, and the route from the \
                    firmware processor to the host interrupt tree is somewhere \
                    this driver has not found. The risc-v core's own IRQDEST at \
                    {:#x} is writable and untouched, and is the next place to \
                    look.", leaf_index, after_retrigger,
                    regs::SECOND + regs::riscv::IRQDEST);
            }
        }
        // Deliberately not cleared here.
        //
        // The listening window below is next, and clearing the leaf
        // first would mean a hand-raised signal that *did* route got
        // wiped before anything could be delivered - and the window
        // would then report nothing, which reads as the experiment
        // failing when it had just succeeded. SWGEN0 stays set too, so
        // the handler has something to clear and `also_clear` is
        // exercised on the path it was written for.
    }

    // And then the test the rest of this is scaffolding for: sit with
    // interrupts on and see whether the firmware says anything by
    // itself.
    //
    // A reply to a synchronous call is the weakest possible case for
    // this - the host asked, so the host is already looking, and a
    // firmware that never signalled a reply would be making a
    // reasonable choice. An *unsolicited* message is what an interrupt
    // is for, and it is the only thing that makes polling optional.
    //
    // The measurement that matters is not "did an interrupt arrive".
    // It is the queue's write pointer against the interrupt count,
    // because those two together separate three cases that look the
    // same from one of them alone:
    //
    //   pointer moved, interrupt arrived  - it works
    //   pointer moved, no interrupt       - the firmware posts without
    //                                       announcing, and polling is
    //                                       the interface
    //   pointer still, no interrupt       - nothing happened, and this
    //                                       proves nothing either way
    //
    // Two seconds, because the firmware's own schedule is what is being
    // waited on and fifty milliseconds of it is not a sample.
    let queue_before = link.write_ptr();
    // Closed here so the count below is this window's and not every
    // pass since the tree came up - the first version of this reported
    // "3 pass(es) in the window" for a window that held one, because it
    // was also counting the trigger test's pass and the self-addressed
    // interrupt's.
    nvintr::close_the_window();
    crate::println!("    listening for two seconds with nothing asked of it. \
        The queue's write pointer is at {} and {} event(s) have arrived.",
        queue_before, before_events);
    // The whole two seconds, not until the first event.
    //
    // The first version of this exited as soon as `events` moved - and
    // the hand-raised SWGEN0 above was deliberately left pending, so it
    // was delivered the instant interrupts came on and the loop left.
    // The window lasted microseconds and the log reported "something
    // raised the vector that was not a queue message", which was true
    // and was us. Nothing unsolicited was ever tested.
    //
    // So: clear our own raise first, then sit for the whole window.
    card.write(GSP.at(regs::falcon::IRQSCLR), regs::falcon::SWGEN0);
    card.write(nvintr::leaf(leaf_index), bit);
    let before_events = nvintr::events(vector);
    let before_firings = crate::interrupts::firings(
        TREE_VECTOR.load(core::sync::atomic::Ordering::Relaxed) as u8);
    let was_listening = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::enable();
    let began = crate::time::cycles();
    while crate::time::us_since(began) < 2_000_000 {
        core::hint::spin_loop();
    }
    if !was_listening {
        x86_64::instructions::interrupts::disable();
    }
    let queue_after = link.write_ptr();
    let events = nvintr::events(vector) - before_events;
    match (queue_after != queue_before, events > 0) {
        (true, true) => crate::println!("    **the firmware posted a message \
            and announced it.** The write pointer moved from {} to {} and {} \
            interrupt(s) arrived. Polling is now a choice.",
            queue_before, queue_after, events),
        (true, false) => crate::println!("    the write pointer moved from {} \
            to {} and no interrupt arrived - so the firmware posts without \
            announcing, and polling is the interface rather than a stopgap.",
            queue_before, queue_after),
        (false, true) => crate::println!("    {} interrupt(s) arrived with the \
            write pointer still at {} - something raised the vector that was \
            not a queue message.", events, queue_before),
        (false, false) => crate::println!("    the write pointer did not move \
            and nothing arrived. The firmware had nothing to say in those two \
            seconds, so this says nothing either way - it is not evidence \
            against the routing."),
    }
    let vector_host = TREE_VECTOR.load(core::sync::atomic::Ordering::Relaxed) as u8;
    crate::println!("    {} event(s) on vector {}, {} host interrupt(s) on \
        {:#04x}, {} pass(es) in the window",
        events, vector,
        crate::interrupts::firings(vector_host) - before_firings, vector_host,
        nvintr::close_the_window());
    if nvintr::stormed() {
        crate::println!("    and the tree was masked: more passes in one window \
            than a working card produces.");
    }
    // Now tidy, with nothing left to observe.
    card.write(GSP.at(regs::falcon::IRQSCLR), regs::falcon::SWGEN0);
    card.write(nvintr::leaf(leaf_index), bit);
    crate::println!("    left: falcon IRQSTAT {:#010x}, leaf {} {:#010x}",
        falcon(regs::falcon::IRQSTAT), leaf_index,
        card.read(nvintr::leaf(leaf_index)));
}

/// Tell the handler how to service the firmware's vector, before any
/// vector is enabled.
///
/// Three registrations and all three must take, because each one covers
/// a different way for the interrupt path to go wrong:
///
/// - the source under the leaf, or the handler clears a bit whose cause
///   is still asserting and the leaf sets again immediately;
/// - the PCI re-arm, or exactly one interrupt arrives per boot;
/// - the retrigger, or an edge destroyed by clearing the leaf is gone
///   for good.
///
/// Each is bounds-checked against the mapped window inside `nvintr`,
/// because the handler cannot check anything.
fn register_what_the_handler_needs(card: &crate::nvidia::Card, vector: usize)
    -> bool
{
    use crate::gsp::{regs, GSP};
    let _ = card;
    let ack = crate::nvintr::also_clear(vector, GSP.at(regs::falcon::IRQSCLR),
                                        regs::falcon::SWGEN0);
    let rearm = crate::nvintr::rearm_at(regs::config_mirror::REARM_MSI);
    let retrigger =
        crate::nvintr::retrigger_at(GSP.at(regs::falcon::INTR_RETRIGGER));
    if ack && rearm && retrigger {
        crate::println!("    the handler will clear SWGEN0 at {:#x}, re-arm \
            the pci side at {:#x}, and retrigger at {:#x}.",
            GSP.at(regs::falcon::IRQSCLR), regs::config_mirror::REARM_MSI,
            GSP.at(regs::falcon::INTR_RETRIGGER));
        return true;
    }
    crate::println!("    one of the handler's three registrations would not \
        take (clear {}, re-arm {}, retrigger {}), so nothing is armed - a \
        vector enabled without them is worse than one that never fires.",
        yes_no(ack), yes_no(rearm), yes_no(retrigger));
    false
}

fn ask_it_a_question(card: &crate::nvidia::Card, block_at: u64,
                     plan: &crate::gsp::shared::Plan, link: &mut Link,
                     regions_at: u64, app_version: u32,
                     client: u32, subdevice: u32) {
    use crate::gsp::{control, send};

    let mut call = [0u8; control::BYTES + control::GPC_INFO_BYTES];
    let params = [0u8; control::GPC_INFO_BYTES];
    let Some(len) = control::build(&mut call, client, subdevice,
                                   control::GET_FERMI_GPC_INFO, &params) else {
        crate::println!("  the control call would not build.");
        return;
    };
    crate::println!("  asking it how many graphics clusters it has, through \
        subdevice {:#010x}", subdevice);

    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link, regions_at,
                                       app_version, send::GSP_RM_CONTROL,
                                       &call[..len], 8000) else {
        return;
    };
    let Some((status, answer)) = control::answer(&reply) else {
        crate::println!("  the reply is {} bytes, too short to be a control \
            answer.", reply.len());
        return;
    };
    crate::println!("  it answered with status {:#010x} ({}) and {} byte(s) of \
        parameters", status, send::result_name(status), answer.len());
    if status != 0 {
        crate::println!("    so it refused the question, which still means the \
            handles reached something that could refuse.");
        return;
    }
    if answer.len() < 4 {
        crate::println!("    but no mask came back with it.");
        return;
    }
    let mask = u32::from_le_bytes(answer[0..4].try_into().unwrap());
    let clusters = mask.count_ones();
    crate::println!("    the enabled graphics clusters are {:#010x} - {} of them.",
        mask, clusters);
    // The check that makes this worth asking.
    match clusters {
        3 => crate::println!("    three, which is what a GA106 has. The card has \
            now agreed with its own part number through the control interface as \
            well as through PMC_BOOT_0, and those two paths share nothing."),
        0 => crate::println!("    none, which is not a number of clusters a \
            working card has."),
        n => crate::println!("    {} - a GA106 is documented with three, so either \
            this part is cut differently or the reading is wrong.", n),
    }
}

/// Ask the card what it is.
fn ask_what_it_is(card: &crate::nvidia::Card, block_at: u64,
                  plan: &crate::gsp::shared::Plan, link: &mut Link,
                  regions_at: u64, app_version: u32) {
    use crate::gsp::send;

    // Sent at its full length, zeroed, for the firmware to fill in.
    //
    // The length is not a formality. It is how the firmware knows
    // there is room to write the answer into, which is why
    // `rpcGetGspStaticInfo` declares the whole structure and why
    // nouveau does the same. Sending no body and expecting two
    // kilobytes back is what left this call unread for four boots -
    // an hour of header arithmetic traded for a reboot, and both lost.
    use crate::gsp::static_config as sc;
    let mut body = alloc::vec![0u8; sc::BYTES];
    crate::println!("  asking what card this is: {} bytes, computed from the \
        published headers.", sc::BYTES);
    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link, regions_at,
                                       app_version, send::GET_GSP_STATIC_INFO,
                                       &body, 8000) else {
        return;
    };
    body.clear();

    // The card checking our arithmetic, rather than us trusting it.
    if reply.len() == sc::BYTES {
        crate::println!("  it answered with {} bytes, which is exactly what the \
            headers said the structure is.", reply.len());
    } else {
        crate::println!("  it answered with {} bytes and the headers said {} - so \
            the layout below is wrong by {} and nothing read out of it should be \
            believed.", reply.len(), sc::BYTES,
            (reply.len() as i64 - sc::BYTES as i64).abs());
    }

    // What it says it is, from offsets the whole layout had to be
    // computed to know.
    if let Some(name) = sc::name(&reply, sc::GPU_NAME) {
        crate::println!("  it calls itself \"{}\"", name);
    }
    if let Some(short) = sc::name(&reply, sc::GPU_SHORT_NAME) {
        if !short.is_empty() {
            crate::println!("    and for short, \"{}\"", short);
        }
    }
    if let (Some(fb), Some(width), Some(ram), Some(l2)) = (
        sc::long(&reply, sc::FB_LENGTH), sc::word(&reply, sc::FB_BUS_WIDTH),
        sc::word(&reply, sc::FB_RAM_TYPE), sc::word(&reply, sc::L2_CACHE_SIZE)) {
        crate::println!("    {} MiB of memory on a {}-bit bus, ram type {}, {} KiB \
            of level two cache", fb / (1024 * 1024), width, ram, l2 / 1024);
    }
    if let Some((gpcs, tpcs)) = sc::clusters(&reply) {
        crate::println!("    {} graphics cluster(s) holding {} texture cluster(s)",
            gpcs, tpcs);
        // A 3060 is documented with 3 GPCs and 28 SMs enabled. The
        // texture clusters are half that count on Ampere.
        if gpcs == 3 {
            crate::println!("      three, which is what a GA106 has.");
        }
    }
    if let (Some(bar1), Some(bar2)) = (sc::long(&reply, sc::BAR1_PDE_BASE),
                                       sc::long(&reply, sc::BAR2_PDE_BASE)) {
        crate::println!("    its page directories: bar1 at {:#x}, bar2 at {:#x}",
            bar1, bar2);
        BAR1_ROOT.store(bar1, core::sync::atomic::Ordering::Release);
    }
    if let (Some(v), Some(d)) = (sc::word(&reply, sc::VBIOS_SUB_VENDOR),
                                 sc::word(&reply, sc::VBIOS_SUB_DEVICE)) {
        crate::println!("    the board its video BIOS claims: {:#06x}:{:#06x}",
            v & 0xFFFF, d & 0xFFFF);
    }

    // The three handles, read from the end of the structure.
    //
    // This is the point of the call. GSP-RM has already made a client,
    // a device and a subdevice, and every control call afterwards is
    // addressed through them - so these three numbers are the door to
    // the rest of the interface, and nothing else in the structure is
    // needed to open it.
    use crate::gsp::static_config;
    match static_config::handles(&reply) {
        None => crate::println!("  the reply is {} bytes, which cannot hold the \
            handles at its end.", reply.len()),
        Some(h) => {
            crate::println!("  the handles it has already made: client {:#010x}, \
                device {:#010x}, subdevice {:#010x}", h.0, h.1, h.2);
            if static_config::plausible(h) {
                crate::println!("    three different non-zero numbers, which is \
                    what three separate objects look like. Counted back from the \
                    end, and the forward layout puts hInternalClient at {} of {} \
                    - the two agree.", sc::BYTES - 16, sc::BYTES);
            } else {
                crate::println!("    those do not look like three separate \
                    objects, so the offsets are probably wrong.");
            }
            // And then use them, which is the only way to find out
            // whether they are handles or three numbers that look
            // like handles.
            if static_config::plausible(h) {
                ask_it_a_question(card, block_at, plan, link, regions_at,
                                  app_version, h.0, h.2);
                              // The map of the card's own memory, which has been
                // arriving in this very reply every boot.
                where_the_memory_is(&reply);

  // And then the one question whose answer this driver
                // cannot work out for itself.
                ask_for_the_interrupt_table(card, block_at, plan, link,
                                            regions_at, app_version, h.0, h.2);
            }
            if let Some((self_hosted, ats, uefi)) = static_config::flags(&reply) {
                crate::println!("    and after them: self hosted {}, ats {}, \
                    booted by uefi {}", yes_no(self_hosted), yes_no(ats),
                    yes_no(uefi));
                // One of these is checkable against something this
                // host already knows, which is the only independent
                // test of the tail reading available.
                crate::println!("    this machine booted this kernel through \
                    uefi, so that last one agreeing is a small check on \
                    where these were read from.");
            }
        }
    }
    whatever_it_says(&reply);
}

fn say_hello(card: &crate::nvidia::Card, block_at: u64,
             plan: &crate::gsp::shared::Plan, link: &mut Link,
             regions_at: u64, app_version: u32) {
    use crate::gsp::{send, system_info};

    let mut call = [0u8; system_info::BYTES];
    let Some(len) = system_info::build(&mut call) else {
        crate::println!("  the call would not build.");
        return;
    };
    crate::println!("  saying who we are: version {:#x}.{:#x}, driver \"{}\"",
        system_info::MAJOR, system_info::MINOR, system_info::DRIVER_VERSION);

    let Some((_, reply)) = ask_the_firmware(card, block_at, plan, link, regions_at,
                                      app_version, send::SET_GUEST_SYSTEM_INFO,
                                      &call[..len], 8000) else {
        return;
    };

    // The reply carries the version the firmware would rather speak.
    //
    // `RmRpcSetGuestSystemInfo` treats a disagreement as a counter
    // offer rather than a failure: the firmware writes its preference
    // into the reply and the host sends the call again with that. So
    // this is not a thing to report and move on from - it is a thing
    // to do.
    match system_info::reply_version(&reply) {
        None => {
            crate::println!("  the reply is {} bytes, too short to hold a version.",
                reply.len());
            return;
        }
        Some((major, minor)) if (major, minor)
            == (system_info::MAJOR, system_info::MINOR) => {
            crate::println!("  it speaks version {:#x}.{:#x} - the same one it was \
                offered.", major, minor);
        }
        Some((major, minor)) => {
            crate::println!("  it would rather speak version {:#x}.{:#x} than the \
                {:#x}.{:#x} it was offered. Asking again with that.",
                major, minor, system_info::MAJOR, system_info::MINOR);
            if !system_info::build_with(&mut call, major, minor) {
                crate::println!("  the second call would not build.");
                return;
            }
            let Some((_, again)) = ask_the_firmware(card, block_at, plan, link,
                                               regions_at, app_version,
                                               send::SET_GUEST_SYSTEM_INFO,
                                               &call[..len], 8000) else {
                return;
            };
            match system_info::reply_version(&again) {
                Some((m, n)) if (m, n) == (major, minor) => {
                    crate::println!("  it agrees on {:#x}.{:#x}.", m, n);
                }
                Some((m, n)) => {
                    crate::println!("  it now asks for {:#x}.{:#x}, which is a \
                        third answer. Not asking again.", m, n);
                    return;
                }
                None => {
                    crate::println!("  the second reply holds no version.");
                    return;
                }
            }
        }
    }

}

