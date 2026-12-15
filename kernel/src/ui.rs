//! A screen you can watch the machine on.
//!
//! Not a desktop. There are no windows to drag, because there is nothing
//! to drag them with and no reason to want to. It is a fixed set of
//! panes that redraw a few times a second, showing the things this
//! kernel is actually about: which cores exist, who holds them, what the
//! memory looks like, and what is plugged in.
//!
//! The point is that a lease stops being a line of text in a log and
//! becomes something you can watch happen. Granting four cores and
//! seeing four rows change colour is a different kind of knowing than
//! reading "granted lease 2 over 3 cores" after the fact.
//!
//! Everything is drawn into the shadow buffer and pushed out once per
//! frame. Drawing straight to the framebuffer at this rate would spend
//! the whole frame on the bus.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::screen::{self, Screen};
use crate::shell::Ctx;

/// Brightness levels, since everything here is one amber channel.
const BRIGHT: u8 = 255;
const NORMAL: u8 = 170;
const DIM: u8 = 90;
const FAINT: u8 = 45;
const TRACK: u8 = 22;

const PAD: usize = 10;

/// What one core is doing, read once so the drawing code does no work.
struct Core {
    index: u32,
    apic: u32,
    class: u64,
    owner: u64,
    ran: u64,
}

struct Snapshot {
    uptime_ms: u64,
    cores: Vec<Core>,
    heap_live: usize,
    heap_peak: usize,
    heap_total: usize,
    frames_free: u64,
    frames_total: u64,
    huge: u64,
    disk: Option<String>,
    devices: Vec<String>,
    leased: usize,
}

fn gather(ctx: &mut Ctx) -> Snapshot {
    let hz = crate::time::hz().max(1);
    let uptime_ms = crate::time::cycles() / (hz / 1000).max(1);

    let mut cores = Vec::new();
    for c in crate::percpu::all() {
        cores.push(Core {
            index: c.index,
            apic: c.apic_id,
            class: c.want_class.load(Ordering::Relaxed),
            owner: crate::lease::owner(c.index),
            ran: c.ran.load(Ordering::Relaxed),
        });
    }
    let leased = cores
        .iter()
        .filter(|c| c.owner != crate::lease::FREE_POOL)
        .count();

    let (heap_live, heap_peak) = {
        let h = crate::heap::ALLOCATOR.0.lock();
        (h.live, h.peak)
    };

    // `try_lock`: the pane redraws eight times a second and is never
    // worth blocking a disk operation for.
    let disk = crate::nvme::DISK.try_lock().and_then(|held| {
        held.as_ref().map(|n| {
            let model = core::str::from_utf8(&n.model).unwrap_or("?").trim();
            format!("{}  {} MiB", model, n.max_lba * n.block_size as u64 / (1024 * 1024))
        })
    });

    let mut devices = Vec::new();
    if let Some(held) = crate::usb::STACK.try_lock() {
        for stack in held.iter() {
            let mut shown = 0;
            for (port, info) in stack.devices.iter() {
                devices.push(format!(
                    "{:02x}:{:02x}.{} p{} {:04x}:{:04x} {}",
                    stack.c.at.bus, stack.c.at.device, stack.c.at.function,
                    port, info.vendor, info.product, info.what()
                ));
                shown += 1;
            }
            if shown == 0 {
                devices.push(format!(
                    "{:02x}:{:02x}.{} {} ports, nothing on them",
                    stack.c.at.bus, stack.c.at.device, stack.c.at.function, stack.c.ports
                ));
            }
        }
    }
    if devices.is_empty() {
        devices.push(String::from("no usb controller came up"));
    }

    Snapshot {
        uptime_ms,
        cores,
        heap_live,
        heap_peak,
        heap_total: crate::heap::HEAP_SIZE,
        frames_free: crate::memory::frame_stats().0,
        frames_total: crate::memory::frame_stats().1,
        huge: crate::memory::frame_stats().2,
        disk,
        devices,
        leased,
    }
}

/// A rectangle with a title, which is every pane here.
struct Pane {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Pane {
    fn draw(&self, s: &mut Screen, title: &str) {
        s.fill(self.x, self.y, self.w, self.h, 0);
        s.frame(self.x, self.y, self.w, self.h, FAINT);
        let (_, line) = s.cell();
        s.text_at(self.x + PAD, self.y + 4, title, BRIGHT);
        s.fill(self.x + 1, self.y + line + 6, self.w - 2, 1, FAINT);
    }

    /// Where the nth line of body text starts.
    fn row(&self, s: &Screen, n: usize) -> usize {
        let (_, line) = s.cell();
        self.y + line + 14 + n * line
    }

    fn rows(&self, s: &Screen) -> usize {
        let (_, line) = s.cell();
        (self.h.saturating_sub(line + 20)) / line
    }
}

/// A horizontal bar, filled to a fraction.
fn bar(s: &mut Screen, x: usize, y: usize, w: usize, h: usize, num: u64, den: u64, v: u8) {
    s.fill(x, y, w, h, TRACK);
    if den == 0 {
        return;
    }
    let filled = ((num.min(den) as u128 * w as u128) / den as u128) as usize;
    if filled > 0 {
        s.fill(x, y, filled, h, v);
    }
}

fn draw_cores(s: &mut Screen, p: &Pane, snap: &Snapshot) {
    p.draw(s, "cores");
    let (ch, _) = s.cell();
    let rows = p.rows(s).min(snap.cores.len());
    // The busiest core sets the scale, so the bars mean something
    // relative to each other rather than to a number nobody chose.
    let busiest = snap.cores.iter().map(|c| c.ran).max().unwrap_or(0).max(1);
    for (n, c) in snap.cores.iter().take(rows).enumerate() {
        let y = p.row(s, n);
        let held = c.owner != crate::lease::FREE_POOL;
        let label = format!("{:>2} apic {:<3} cls {}", c.index, c.apic, c.class);
        s.text_at(p.x + PAD, y, &label, if held { BRIGHT } else { DIM });
        let bx = p.x + PAD + label.chars().count() * ch + ch;
        let bw = (p.x + p.w).saturating_sub(bx + PAD + 10 * ch);
        bar(s, bx, y + 6, bw, 12, c.ran, busiest, if held { BRIGHT } else { DIM });
        let state = if held { "leased" } else { "free" };
        s.text_at(p.x + p.w - PAD - 8 * ch, y, state, if held { BRIGHT } else { FAINT });
    }
    if snap.cores.len() > rows {
        let y = p.row(s, rows);
        s.text_at(p.x + PAD, y, &format!("+{} more", snap.cores.len() - rows), FAINT);
    }
}

fn draw_memory(s: &mut Screen, p: &Pane, snap: &Snapshot) {
    p.draw(s, "memory");
    let w = p.w - 2 * PAD;

    let y = p.row(s, 0);
    s.text_at(p.x + PAD, y, &format!("heap  {} KiB of {} MiB",
        snap.heap_live / 1024, snap.heap_total / (1024 * 1024)), NORMAL);
    bar(s, p.x + PAD, y + 30, w, 14, snap.heap_live as u64, snap.heap_total as u64, NORMAL);
    // Peak as a single bright mark on the track: where this has been,
    // beside where it is.
    if snap.heap_total > 0 {
        let at = (snap.heap_peak.min(snap.heap_total) as u128 * w as u128
            / snap.heap_total as u128) as usize;
        s.fill(p.x + PAD + at.min(w.saturating_sub(2)), y + 30, 2, 14, BRIGHT);
    }

    let y = p.row(s, 3);
    let used = snap.frames_total.saturating_sub(snap.frames_free);
    s.text_at(p.x + PAD, y, &format!("frames  {} MiB free of {} MiB",
        snap.frames_free / (1024 * 1024), snap.frames_total / (1024 * 1024)), NORMAL);
    bar(s, p.x + PAD, y + 30, w, 14, used, snap.frames_total.max(1), NORMAL);

    let y = p.row(s, 6);
    s.text_at(p.x + PAD, y, &format!("{} huge pages left", snap.huge), DIM);
}

fn draw_devices(s: &mut Screen, p: &Pane, snap: &Snapshot) {
    p.draw(s, "devices");
    let mut n = 0;
    let rows = p.rows(s);
    if let Some(d) = snap.disk.as_ref() {
        s.text_at(p.x + PAD, p.row(s, n), d, NORMAL);
        n += 1;
    }
    for d in snap.devices.iter() {
        if n >= rows {
            break;
        }
        s.text_at(p.x + PAD, p.row(s, n), d, DIM);
        n += 1;
    }
}

fn draw_lease(s: &mut Screen, p: &Pane, snap: &Snapshot) {
    p.draw(s, "lease");
    let total = snap.cores.len();
    let y = p.row(s, 0);
    s.text_at(p.x + PAD, y, &format!("{} of {} cores held", snap.leased, total), NORMAL);
    bar(s, p.x + PAD, y + 30, p.w - 2 * PAD, 14,
        snap.leased as u64, total.max(1) as u64, BRIGHT);

    let y = p.row(s, 3);
    s.text_at(p.x + PAD, y,
        "a lease is cores, cache ways and quiet.", DIM);
    s.text_at(p.x + PAD, p.row(s, 4),
        "the first two are the hardware's. the", DIM);
    s.text_at(p.x + PAD, p.row(s, 5),
        "third is refusing to run anything else.", DIM);

    let y = p.row(s, 7);
    s.text_at(p.x + PAD, y, "l  lease half the cores", NORMAL);
    s.text_at(p.x + PAD, p.row(s, 8), "f  release every lease", NORMAL);
}

/// Draw one frame.
fn frame(snap: &Snapshot, w: usize, h: usize) {
    screen::console(|s| {
        let (ch, line) = s.cell();
        let bar_h = line + 10;

        // Status strip across the top.
        s.fill(0, 0, w, bar_h, 0);
        s.text_at(PAD, 4, "muninn", BRIGHT);
        let right = format!(
            "up {}.{:03}s   {} cores   {} leased",
            snap.uptime_ms / 1000, snap.uptime_ms % 1000,
            snap.cores.len(), snap.leased
        );
        let rx = w.saturating_sub(PAD + right.chars().count() * ch);
        s.text_at(rx, 4, &right, NORMAL);
        s.fill(0, bar_h, w, 1, FAINT);

        // Hints across the bottom.
        let hint_y = h.saturating_sub(bar_h);
        s.fill(0, hint_y, w, bar_h, 0);
        s.fill(0, hint_y, w, 1, FAINT);
        s.text_at(PAD, hint_y + 6,
                  "l lease   f free   esc back to the prompt", DIM);

        // Four panes, two by two, in what is left.
        let top = bar_h + 1;
        let avail_h = hint_y.saturating_sub(top);
        let half_w = w / 2;
        let half_h = avail_h / 2;

        let cores = Pane { x: 0, y: top, w: half_w, h: half_h };
        let memory = Pane { x: half_w, y: top, w: w - half_w, h: half_h };
        let devices = Pane { x: 0, y: top + half_h, w: half_w, h: avail_h - half_h };
        let lease = Pane { x: half_w, y: top + half_h, w: w - half_w, h: avail_h - half_h };

        draw_cores(s, &cores, snap);
        draw_memory(s, &memory, snap);
        draw_devices(s, &devices, snap);
        draw_lease(s, &lease, snap);
    });
}

/// Run until escape.
pub fn run(ctx: &mut Ctx) {
    let (w, h) = screen::dimensions();
    if w == 0 || h == 0 {
        crate::serial_println!("  no framebuffer to draw on.");
        return;
    }

    let mut last = 0u64;
    loop {
        // Redraw on a fixed cadence rather than as fast as possible.
        // There is nothing to see at a thousand frames a second and the
        // flush costs real bus time.
        let now = crate::time::cycles();
        if now.wrapping_sub(last) > crate::time::ms(120) {
            last = now;
            let snap = gather(ctx);
            frame(&snap, w, h);
        }

        match crate::input::key() {
            Some('\x1b') | Some('q') => break,
            Some('l') => {
                // Half of them, so the pane shows a split rather than
                // everything changing colour at once.
                let half = (crate::percpu::installed() / 2).max(1) as u32;
                let mut set = crate::lease::CoreSet::empty();
                for i in 0..half {
                    set = set.with(i);
                }
                let _ = crate::lease::grant("ui", crate::lease::Request {
                    cores: set,
                    ..Default::default()
                });
                last = 0;
            }
            Some('f') => {
                let ids: Vec<u64> = crate::lease::held().map(|l| l.id).collect();
                for id in ids {
                    crate::lease::revoke(id);
                }
                last = 0;
            }
            _ => core::hint::spin_loop(),
        }
    }

    // Leave the screen as the shell expects to find it.
    screen::console(|s| {
        s.clear();
    });
    crate::serial_println!("");
}
