//! What of the screen a desktop frame has to draw again.
//!
//! The compositor used to draw the whole panel for every change: the
//! wallpaper, every pane, and a copy of all of it to the glass, for a
//! game in a window a quarter of the size. The back buffer keeps the
//! last frame, so only what changed since then has to be drawn into it
//! and copied out of it. This file decides what that is, and nothing
//! else - no card, no locks - so `tools/drawcheck` can test it by
//! painting both ways and comparing every pixel.

use alloc::vec::Vec;

/// A rectangle of the screen in pixels, its right and bottom edges
/// outside it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Rect {
    pub const NONE: Rect = Rect { x0: 0, y0: 0, x1: 0, y1: 0 };

    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x0: x, y0: y, x1: x + w, y1: y + h }
    }

    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    /// The smallest rectangle holding both.
    pub fn with(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Rect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0),
               x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    pub fn within(&self, o: &Rect) -> Rect {
        let r = Rect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0),
                       x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) };
        if r.is_empty() { Rect::NONE } else { r }
    }

    pub fn meets(&self, o: &Rect) -> bool {
        !self.within(o).is_empty()
    }

    pub fn covers(&self, o: &Rect) -> bool {
        self.x0 <= o.x0 && self.y0 <= o.y0 && self.x1 >= o.x1 && self.y1 >= o.y1
    }
}

/// One pane as a frame shows it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shown {
    /// Its surface's part of the screen.
    pub content: Rect,
    /// That and its frame, title and borders.
    pub outer: Rect,
    /// Which surface it shows.
    pub session: u8,
    /// The surface's row the pane's bottom edge shows.
    pub bottom: i32,
    /// Whether the content hides what is under it: a program's window
    /// does, unless it asked to be seen through - a menu with a shadow
    /// round it, a layered window; a terminal's is blended.
    pub opaque: bool,
    /// Whether it is the one in front, which wears the brighter frame.
    /// It is not always the last: a window shown without being brought
    /// to the front is above the one that is, and becomes it without
    /// moving when its program asks.
    pub front: bool,
}

/// Everything about a frame that decides what it looks like, besides
/// the pixels of the surfaces themselves.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Look {
    /// The panes, the lowest first. The one in front is marked: it is
    /// the last unless a window it owns is over it.
    pub panes: Vec<Shown>,
    pub pointer: Rect,
}

/// The part of `screen` that differs between the frame in the back
/// buffer and this one. `copied` says, pane by pane, whose surface has
/// new pixels. Nothing in the back buffer yet, or a pane moved, sized,
/// raised, opened or closed: all of it.
pub fn damage(last: Option<&Look>, now: &Look, copied: &[bool], screen: &Rect) -> Rect {
    let Some(last) = last else { return *screen };
    if last.panes.len() != now.panes.len() {
        return *screen;
    }
    let mut d = Rect::NONE;
    for (i, (a, b)) in last.panes.iter().zip(&now.panes).enumerate() {
        if (Shown { bottom: b.bottom, ..*a }) != *b {
            return *screen;
        }
        if a.bottom != b.bottom || copied.get(i).copied().unwrap_or(true) {
            d = d.with(&b.content.within(screen));
        }
    }
    if last.pointer != now.pointer {
        d = d.with(&last.pointer.within(screen)).with(&now.pointer.within(screen));
    }
    d
}

/// The pane drawing starts from: the topmost whose own content hides
/// everything below it across all of `damage`. None: the wallpaper.
pub fn base(panes: &[Shown], damage: &Rect) -> Option<usize> {
    panes.iter().rposition(|p| p.opaque && p.content.covers(damage))
}

/// Two screens' worth of memory that take turns: one on the glass, the
/// other drawn in. The one drawn in has missed what the last frame changed
/// when that frame was shown by flipping, and nothing when it was copied.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Turns {
    front: usize,
    behind: Rect,
}

impl Turns {
    pub const fn new() -> Turns {
        Turns { front: 0, behind: Rect::NONE }
    }

    /// Which is on the glass, 0 or 1.
    pub fn front(&self) -> usize {
        self.front
    }

    /// And which is drawn in.
    pub fn back(&self) -> usize {
        1 - self.front
    }

    /// What a frame that changes `damage` has to draw.
    pub fn to_draw(&self, damage: &Rect) -> Rect {
        damage.with(&self.behind)
    }

    /// The frame that changed `damage` is on the glass, where it was drawn.
    pub fn flipped(&mut self, damage: &Rect) {
        *self = Turns { front: self.back(), behind: *damage };
    }

    /// It was copied to the glass: both hold it.
    pub fn copied(&mut self) {
        self.behind = Rect::NONE;
    }

    /// The panel shows that one, whatever was thought. Neither is known to
    /// hold the last frame then, so the next is drawn and shown whole.
    pub fn found(&mut self, front: usize) {
        *self = Turns { front: front & 1, behind: Rect::NONE };
    }
}
