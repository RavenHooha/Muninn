//! How much the desktop holds - how many panes, how many programs'
//! windows - and where everything those two counts decide is kept.
//!
//! A program's window is on the desktop when it has a surface: memory
//! the card can read it from, a texture header that names it, a
//! descriptor that names the header, a title strip, a slot of vertices
//! and room in the frame's push stream. There were two surfaces and five
//! panes, and each of those numbers was written down in a different
//! place: Chrome's third window - the list under its address bar - had
//! nowhere to go, and nothing said so.
//!
//! The counts are here now, with every address and size that follows
//! from them, and the kernel does not build if two of them collide or
//! one outgrows its page. Numbers only - no card, no locks - so
//! `tools/drawcheck` and nvpush's tests can hold them to account on the
//! build machine, which is the only place they can be checked before
//! the laptop runs them.

/// Terminal sessions beside the console (`terminal::EXTRA`).
pub const SESSIONS: usize = 2;

/// Surfaces for programs' windows: how many can be on the screen at
/// once. Each is carved when the card's channel is laid out and costs a
/// screen of the card's memory and three of the machine's (see `va`),
/// whether or not a window ever takes it - the desktop's channel is
/// mapped once and never changed while it runs.
pub const SURFACES: usize = 8;

/// Panes at most: the console, each session, and each surface's window.
/// Every one of them has a pane to be in, so a window that has a
/// surface is never without one.
pub const PANES_MOST: usize = 1 + SESSIONS + SURFACES;

/// Title strips: one for each thing a pane can show.
pub const LABELS: usize = PANES_MOST;

/// Which title strip a pane wears: `session` is `Pane::session` - 0 the
/// console, 1.. a session, 10.. a window's surface.
pub const fn label_of(session: usize) -> usize {
    let n = if session >= 10 { 1 + SESSIONS + (session - 10) } else { session };
    if n < LABELS { n } else { LABELS - 1 }
}

/// The span of memory the desktop's channel fetches its work from: one
/// run of the card's address space, several allocations of ours. The
/// first two pages are `shared_page`'s in commands.rs and are not
/// described here; these are the parts that grow with the panes.
pub mod span {
    use super::PANES_MOST;

    pub const PAGE: u64 = 4096;

    /// A frame's first stream, in the first half of the second page: the
    /// copies that bring each changed surface into the card's memory -
    /// one a pane at most - and the wallpaper.
    pub const BACKGROUND_PUSH_BYTES: u64 = 2048;

    /// The panes' push streams, rebuilt whole every composed frame:
    /// sixty-four kibibytes from the third page on. A pane with a frame
    /// is five draws of about a kibibyte each; nvpush's tests build the
    /// largest frame there can be and hold it to this.
    pub const PANE_PUSH_AT: u64 = 2 * PAGE;
    pub const PANE_PUSH_BYTES: u64 = 16 * PAGE;

    /// The panes' vertices, in their own pages behind the streams. Per
    /// pane: six chrome quads of six (x,y,r,g,b) vertices, then two
    /// corner quads and the content and label quads of six (x,y,u,v)
    /// each, then the close box - 1224 bytes in a 1280-byte slot.
    pub const PANE_VERTS_AT: u64 = PANE_PUSH_AT + PANE_PUSH_BYTES;
    pub const PANE_VERT_STRIDE: u64 = 1280;
    /// Offsets inside a slot, and how much each takes.
    pub const PANE_CHROME: u64 = 0;
    pub const PANE_CHROME_BYTES: u64 = 6 * COLOURED_QUAD;
    pub const PANE_CORNERS: u64 = 720;
    pub const PANE_CORNERS_BYTES: u64 = 2 * TEXTURED_QUAD;
    pub const PANE_CONTENT: u64 = 912;
    pub const PANE_LABEL: u64 = 1008;
    /// The close box: one coloured quad.
    pub const PANE_CLOSE: u64 = 1104;
    /// Six vertices of (x,y,r,g,b), and six of (x,y,u,v).
    pub const COLOURED_QUAD: u64 = 6 * 20;
    pub const TEXTURED_QUAD: u64 = 6 * 16;

    /// The heartbeat's one coloured quad, behind the last pane's slot.
    pub const HEARTBEAT_AT: u64 = PANE_VERTS_AT + PANES_MOST as u64 * PANE_VERT_STRIDE;

    /// The vertices' pages, and where the span ends.
    pub const PANE_VERTS_BYTES: u64 =
        (PANES_MOST as u64 * PANE_VERT_STRIDE + COLOURED_QUAD).next_multiple_of(PAGE);
    pub const END: u64 = PANE_VERTS_AT + PANE_VERTS_BYTES;

    /// Where pane `i`'s slot is.
    pub const fn pane_verts(i: usize) -> u64 {
        PANE_VERTS_AT + i as u64 * PANE_VERT_STRIDE
    }

    // A slot's five parts follow one another and end inside it, and the
    // heartbeat ends inside the pages.
    const _: () = assert!(PANE_CHROME + PANE_CHROME_BYTES <= PANE_CORNERS
        && PANE_CORNERS + PANE_CORNERS_BYTES <= PANE_CONTENT
        && PANE_CONTENT + TEXTURED_QUAD <= PANE_LABEL
        && PANE_LABEL + TEXTURED_QUAD <= PANE_CLOSE
        && PANE_CLOSE + COLOURED_QUAD <= PANE_VERT_STRIDE,
        "a pane's vertices do not fit its slot");
    const _: () = assert!(HEARTBEAT_AT + COLOURED_QUAD <= END,
        "the heartbeat's vertices are past the end of the vertex pages");
    const _: () = assert!(PANE_PUSH_BYTES % PAGE == 0 && PANE_VERTS_AT % PAGE == 0);
}

/// The texture page: a quarter of a megabyte of image that the first
/// textured draws of the bring-up used, and behind it the pools and the
/// one-word descriptor buffers every textured draw of the desktop names.
/// All offsets are from the page's start.
pub mod texture {
    use super::{LABELS, SESSIONS, SURFACES};

    /// How much is carved and mapped.
    pub const BYTES: u64 = 0x45000;

    /// The sampler pool: one entry, which every draw uses.
    pub const TSC_AT: u64 = 0x40200;
    /// The pointer's picture: sixteen by twenty-four, at a pitch of 64.
    pub const ARROW_AT: u64 = 0x40400;
    pub const ARROW_BYTES: u64 = 24 * 64;

    /// The texture header pool, thirty-two bytes an entry, in a page of
    /// its own. It was sixteen entries at 0x40000, with the sampler pool
    /// right behind it: room for two windows and five title strips, and
    /// none to grow. The bring-up's own draws keep their pool there.
    pub const TIC_POOL_AT: u64 = 0x42000;
    pub const TIC_ENTRIES: u64 = 64;
    pub const TIC_BYTES: u64 = 32;

    /// Where header `index` is.
    pub const fn tic_at(index: u32) -> u64 {
        TIC_POOL_AT + index as u64 * TIC_BYTES
    }

    /// Which header is whose. The first three are left to the bring-up,
    /// as they were.
    pub mod tic {
        use super::{LABELS, SESSIONS, SURFACES};

        pub const CURSOR: u32 = 3;
        pub const CONSOLE: u32 = 4;
        pub const WALLPAPER: u32 = 5;
        pub const fn session(i: usize) -> u32 { 6 + i as u32 }
        pub const fn window(i: usize) -> u32 { session(SESSIONS) + i as u32 }
        /// The rounded corners' atlas.
        pub const CORNER: u32 = window(SURFACES);
        pub const fn label(i: usize) -> u32 { CORNER + 1 + i as u32 }
        /// The highest in use: what the card is told the pool holds.
        pub const MOST: u32 = label(LABELS - 1);
    }

    /// Where each texture's one-word descriptor buffer is.
    ///
    /// They were scattered literals until the corner atlas took 0x40f00,
    /// which was also the third label's - the labels are written after
    /// the corners, so every pane's rounded corner sampled a title strip
    /// instead of an arc and the corners came out as missing squares.
    /// The hardware could not have minded less; nothing faulted, nothing
    /// was slow, and the only witness was a person looking at a corner.
    /// Hence the assertions below, which are the kind of check that
    /// mistake deserved from the start.
    pub mod desc {
        use super::{LABELS, SESSIONS, SURFACES};

        /// Spaced 128 bytes, which is half the 256-byte constant buffer
        /// each is bound as - harmless, because only the first word is
        /// ever read, and proven on hardware at this spacing.
        pub const SPACING: u64 = 0x80;
        /// How much the card may read from one: what it is bound as.
        pub const BOUND: u64 = 256;

        pub const CURSOR: u64 = 0x40a00;
        pub const CONSOLE: u64 = 0x40b00;
        pub const WALLPAPER: u64 = 0x40b80;
        pub const fn session(i: usize) -> u64 { 0x40c00 + i as u64 * SPACING }
        pub const fn window(i: usize) -> u64 { 0x40d00 + i as u64 * SPACING }
        pub const CORNER: u64 = 0x41100;
        pub const fn label(i: usize) -> u64 { 0x41180 + i as u64 * SPACING }

        /// The first byte past the last of them.
        pub const END: u64 = label(LABELS - 1) + BOUND;

        // Each run ends where the next begins, or before: no two
        // textures share a descriptor.
        const _: () = assert!(CURSOR + SPACING <= CONSOLE && CONSOLE + SPACING <= WALLPAPER
            && WALLPAPER + SPACING <= session(0) && session(SESSIONS) <= window(0)
            && window(SURFACES) <= CORNER && CORNER + SPACING <= label(0),
            "two texture descriptors share an address");
    }

    // The pool holds every header, and nothing lies on anything else:
    // the sampler, the arrow, the descriptors, the header pool, in that
    // order, inside what is mapped.
    const _: () = assert!((tic::MOST as u64) < TIC_ENTRIES, "the texture header pool is too small");
    const _: () = assert!(TSC_AT + TIC_BYTES <= ARROW_AT
        && ARROW_AT + ARROW_BYTES <= desc::CURSOR
        && desc::END <= TIC_POOL_AT
        && TIC_POOL_AT + TIC_ENTRIES * TIC_BYTES <= BYTES,
        "two things in the texture page overlap");
}

/// Where the windows' surfaces and the title strips are seen in the
/// desktop channel's address space. Everything the card fetches, copies
/// or samples by a method is named in forty bits, so all of it is under
/// a terabyte.
pub mod va {
    use super::{LABELS, SURFACES};

    /// The images of one surface: the swapchain a program the card draws
    /// for presents from (`window::IMAGES`), this far apart.
    pub const IMAGES: u64 = 3;
    pub const IMAGE_STRIDE: u64 = 0x4000_0000;

    /// Surface `i`'s images, the machine's own pages: what a program's
    /// window is copied or drawn into.
    pub const WINDOWS: u64 = 0xf0_0000_0000;
    pub const WINDOW_STRIDE: u64 = 0x1_0000_0000;
    pub const fn window(i: usize) -> u64 {
        WINDOWS + i as u64 * WINDOW_STRIDE
    }

    /// And its staging surface in the card's own memory, which the
    /// sampler reads. A gigabyte apart: they were four, which left room
    /// for four of them under the title strips.
    pub const STAGING: u64 = 0xf8_0000_0000;
    pub const STAGING_STRIDE: u64 = 0x4000_0000;
    pub const fn window_staging(i: usize) -> u64 {
        STAGING + i as u64 * STAGING_STRIDE
    }

    /// The title strips - 512 by 20, four bytes a pixel - and behind the
    /// last of them the rounded corners' atlas, in the card's memory.
    pub const LABELS_AT: u64 = 0xfc_0000_0000;
    pub const LABEL_BYTES: u64 = 512 * 20 * 4;
    pub const LABELS_BYTES: u64 = (LABELS as u64 + 1) * LABEL_BYTES;

    /// The first address a method cannot name.
    pub const TOP: u64 = 0x100_0000_0000;

    /// The most one image or one staging surface may be: what keeps a
    /// surface inside its own stride. The carve checks the screen's own
    /// size against it.
    pub const SURFACE_MOST: u64 = if IMAGE_STRIDE < STAGING_STRIDE { IMAGE_STRIDE } else { STAGING_STRIDE };

    const _: () = assert!(IMAGES * IMAGE_STRIDE <= WINDOW_STRIDE,
        "a surface's images run into the next surface's");
    const _: () = assert!(window(SURFACES) <= STAGING && window_staging(SURFACES) <= LABELS_AT
        && LABELS_AT + LABELS_BYTES <= TOP,
        "the windows' surfaces, their staging and the title strips overlap, or pass a terabyte");
}
