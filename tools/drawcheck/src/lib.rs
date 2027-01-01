//! The desktop's redraw rules in `kernel/src/redraw.rs`, tested on this
//! computer: a small screen painted only where the rules say, frame
//! after random frame, must hold exactly what painting all of it holds.
//!
//! And its plan in `kernel/src/deskplan.rs` - how many panes and
//! windows it holds and where each one's vertices, texture header,
//! descriptor and surface are: every one of them laid out here as the
//! laptop will have it, and none on top of another. The surfaces are
//! then mapped page by page with the kernel's own builder of the card's
//! page tables (`kernel/src/nvmmu.rs`) and walked back.
//!
//! And the order of windows that own windows (`kernel/src/stack.rs`),
//! held to the orders Windows 11 answered when it was asked.
//!
//!     cargo test -p drawcheck

extern crate alloc;

#[path = "../../../kernel/src/redraw.rs"]
#[allow(dead_code)]
pub mod redraw;

#[path = "../../../kernel/src/deskplan.rs"]
#[allow(dead_code)]
pub mod deskplan;

#[path = "../../../kernel/src/nvmmu.rs"]
#[allow(dead_code)]
pub mod nvmmu;

#[path = "../../../kernel/src/stack.rs"]
#[allow(dead_code)]
pub mod stack;

#[cfg(test)]
mod tests {
    use super::redraw::*;

    const W: i32 = 96;
    const H: i32 = 64;
    const SCREEN: Rect = Rect { x0: 0, y0: 0, x1: W, y1: H };

    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: i32) -> i32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as i32
        }
    }

    /// Paints `r`, clipped; `alpha` mixes with what is there, so the
    /// order and the number of times a pixel is painted both show.
    fn paint(px: &mut [u32], clip: &Rect, r: &Rect, colour: u32, alpha: bool) {
        let r = r.within(clip).within(&SCREEN);
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let p = &mut px[(y * W + x) as usize];
                let c = colour.wrapping_add((x * 31 + y * 17) as u32);
                *p = if alpha { p.wrapping_mul(3).wrapping_add(c) } else { c };
            }
        }
    }

    /// The compositor's own order: wallpaper, panes, pointer.
    fn compose(px: &mut [u32], look: &Look, stamps: &[u32], damage: &Rect, whole: bool) {
        let from = if whole { None } else { base(&look.panes, damage) };
        if from.is_none() {
            paint(px, damage, &SCREEN, 7, false);
        }
        let last = look.panes.len();
        for (i, p) in look.panes.iter().enumerate() {
            if from.is_some_and(|b| i < b) || (!whole && !p.outer.meets(damage)) {
                continue;
            }
            if from != Some(i) {
                let o = p.outer;
                let c = p.content;
                let frame = if i + 1 == last { 1000 } else { 2000 };
                for band in [Rect { y1: c.y0, ..o }, Rect { y0: c.y1, ..o },
                             Rect { x1: c.x0, y0: c.y0, y1: c.y1, ..o },
                             Rect { x0: c.x1, y0: c.y0, y1: c.y1, ..o }] {
                    paint(px, damage, &band, frame, true);
                }
            }
            let ink = stamps[p.session as usize].wrapping_mul(77) + p.bottom as u32 * 5;
            paint(px, damage, &p.content, ink, !p.opaque);
        }
        paint(px, damage, &look.pointer, 9999, true);
    }

    fn pane(r: &mut Rng, session: u8) -> Shown {
        let (x, y) = (r.below(W) - 8, r.below(H - 8) + 6);
        let content = Rect::new(x, y, 6 + r.below(60), 6 + r.below(40));
        dress(content, session)
    }

    fn dress(c: Rect, session: u8) -> Shown {
        Shown { content: c, session, bottom: 0, opaque: session >= 3, front: false,
                outer: Rect { x0: c.x0 - 2, y0: c.y0 - 5, x1: c.x1 + 2, y1: c.y1 + 2 } }
    }

    /// Two screens taking turns, by flips and by copies as it comes, and now
    /// and then found the other way round: the one on the glass is always
    /// the whole frame.
    #[test]
    fn whichever_is_on_the_glass_is_the_whole_frame() {
        let mut small = 0;
        for seed in 1..200u64 {
            let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut held = [vec![1u32; (W * H) as usize], vec![2u32; (W * H) as usize]];
            let mut turns = Turns::new();
            let mut last: Option<Look> = None;
            let mut stamps = [0u32; 6];
            let mut look = Look { panes: vec![pane(&mut r, 0), pane(&mut r, 3)], pointer: Rect::new(5, 5, 4, 6) };
            let mut flips = true;
            for _ in 0..200 {
                let mut touched = [false; 6];
                match r.below(12) {
                    0 => look.panes.swap(0, 1),
                    1 => { let s = look.panes[1].session; look.panes[1] = pane(&mut r, s); }
                    2..=5 => look.pointer = Rect::new(r.below(W), r.below(H), 4, 6),
                    _ => {
                        let s = look.panes[r.below(2) as usize].session as usize;
                        stamps[s] += 1;
                        touched[s] = true;
                    }
                }
                flips ^= r.below(20) == 0;
                let lost = r.below(50) == 0;
                if lost {
                    turns.found(r.below(2) as usize);
                }
                let copied: Vec<bool> = look.panes.iter().map(|p| touched[p.session as usize]).collect();
                let d = if lost { SCREEN } else { damage(last.as_ref(), &look, &copied, &SCREEN) };
                let draw = turns.to_draw(&d);
                compose(&mut held[turns.back()], &look, &stamps, &draw, false);
                if flips {
                    turns.flipped(&d);
                } else {
                    let from = held[turns.back()].clone();
                    for y in d.y0..d.y1 {
                        for x in d.x0..d.x1 {
                            held[turns.front()][(y * W + x) as usize] = from[(y * W + x) as usize];
                        }
                    }
                    turns.copied();
                }
                let mut want = vec![0u32; (W * H) as usize];
                compose(&mut want, &look, &stamps, &SCREEN, true);
                assert!(held[turns.front()] == want, "seed {seed}: {d:?} drawn as {draw:?}, flips {flips}, of {look:?}");
                small += (draw != SCREEN) as u32;
                last = Some(look.clone());
            }
        }
        assert!(small > 10_000, "{small} partial");
    }

    #[test]
    fn painting_the_damage_is_painting_the_screen() {
        let mut small = 0;
        let mut based = 0;
        for seed in 1..200u64 {
            let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut held = vec![0u32; (W * H) as usize];
            let mut last: Option<Look> = None;
            let mut stamps = [0u32; 6];
            let mut look = Look { panes: vec![pane(&mut r, 0)], pointer: Rect::new(5, 5, 4, 6) };
            for _ in 0..200 {
                let mut touched = [false; 6];
                for _ in 0..1 + r.below(2) {
                    let n = look.panes.len();
                    match r.below(16) {
                        0 if n < 5 => {
                            let free = (0..6u8).find(|s| look.panes.iter().all(|p| p.session != *s));
                            if let Some(s) = free {
                                // Terminals and windows both, not
                                // terminals until they run out.
                                let window = (3..6).find(|s| look.panes.iter().all(|p| p.session != *s));
                                let s = if r.below(2) == 0 { s } else { window.unwrap_or(s) };
                                look.panes.push(pane(&mut r, s));
                            }
                        }
                        1 if n > 1 => { look.panes.remove(r.below(n as i32) as usize); }
                        2 => { let p = look.panes.remove(r.below(n as i32) as usize); look.panes.push(p); }
                        3 => {
                            let i = r.below(n as i32) as usize;
                            let s = look.panes[i].session;
                            look.panes[i] = pane(&mut r, s);
                        }
                        4 | 5 => {
                            let i = r.below(n as i32) as usize;
                            look.panes[i].bottom += 1;
                        }
                        6..=8 => look.pointer = Rect::new(r.below(W), r.below(H), 4, 6),
                        _ => {
                            let i = r.below(n as i32) as usize;
                            let s = look.panes[i].session as usize;
                            stamps[s] += 1;
                            touched[s] = true;
                        }
                    }
                }
                let copied: Vec<bool> = look.panes.iter().map(|p| touched[p.session as usize]).collect();
                let d = damage(last.as_ref(), &look, &copied, &SCREEN);
                compose(&mut held, &look, &stamps, &d, false);
                let mut want = vec![0u32; (W * H) as usize];
                compose(&mut want, &look, &stamps, &SCREEN, true);
                assert!(held == want, "seed {seed}: {d:?} of {look:?}");
                small += (d != SCREEN) as u32;
                based += base(&look.panes, &d).is_some() as u32;
                last = Some(look.clone());
            }
        }
        // The test is of the partial frames; there must be plenty.
        assert!(small > 10_000 && based > 1_000, "{small} partial, {based} from a window");
    }

    #[test]
    fn nothing_changed_is_nothing_drawn() {
        let look = Look { panes: vec![dress(Rect::new(10, 10, 20, 20), 3)], pointer: Rect::new(1, 1, 4, 6) };
        assert!(damage(Some(&look), &look, &[false], &SCREEN).is_empty());
        assert_eq!(damage(Some(&look), &look, &[true], &SCREEN), Rect::new(10, 10, 20, 20));
        assert_eq!(damage(None, &look, &[false], &SCREEN), SCREEN);
    }

    #[test]
    fn a_game_under_the_pointer_starts_from_the_game() {
        let game = dress(Rect::new(10, 10, 60, 40), 3);
        let term = dress(Rect::new(0, 8, 90, 50), 0);
        let mut look = Look { panes: vec![term, game], pointer: Rect::new(30, 30, 4, 6) };
        let d = damage(Some(&look), &look, &[false, true], &SCREEN);
        assert_eq!(d, game.content);
        assert_eq!(base(&look.panes, &d), Some(1));
        // A terminal is seen through, so never the start.
        look.panes = vec![game, term];
        assert_eq!(base(&look.panes, &d), Some(0));
        assert_eq!(base(&[term], &d), None);
    }

    /// As many panes as the desktop holds: the console, the sessions and
    /// a window on every surface, some of the windows with no frame - a
    /// menu, a tooltip, the list under an address bar - coming and going
    /// over the others. Painted only where the rules say, it is still
    /// the whole picture.
    #[test]
    fn every_surface_in_use_is_still_the_whole_picture() {
        use super::deskplan::{PANES_MOST, SESSIONS, SURFACES};
        // `Pane::session` as the compositor has it: 0 the console, 1..
        // a session, 10.. a window's surface.
        let codes: Vec<u8> = (0..=SESSIONS as u8).chain((0..SURFACES as u8).map(|k| 10 + k)).collect();
        assert_eq!(codes.len(), PANES_MOST);
        // A window in three is seen through - a menu with a shadow, a
        // layered window - and is blended with what is under it, as a
        // terminal is.
        let window = |r: &mut Rng, s: u8, bare: bool| {
            let mut p = pane(r, s);
            p.opaque = s >= 10 && r.below(3) != 0;
            if bare {
                p.outer = p.content;
            }
            p
        };
        let (mut small, mut full, mut based, mut through) = (0, 0, 0, 0);
        for seed in 1..120u64 {
            let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut held = vec![0u32; (W * H) as usize];
            let mut last: Option<Look> = None;
            let mut stamps = [0u32; 32];
            let mut look = Look { panes: vec![window(&mut r, 0, false)], pointer: Rect::new(5, 5, 4, 6) };
            for _ in 0..300 {
                let mut touched = [false; 32];
                for _ in 0..1 + r.below(2) {
                    let n = look.panes.len();
                    match r.below(16) {
                        // Shown: far more often than hidden, so that the
                        // screen is mostly full.
                        0..=2 if n < PANES_MOST => {
                            let free: Vec<u8> = codes.iter().copied()
                                .filter(|s| look.panes.iter().all(|p| p.session != *s)).collect();
                            let s = free[r.below(free.len() as i32) as usize];
                            let bare = s >= 10 && r.below(2) == 0;
                            look.panes.push(window(&mut r, s, bare));
                        }
                        3 if n > 1 => { look.panes.remove(r.below(n as i32) as usize); }
                        4 => { let p = look.panes.remove(r.below(n as i32) as usize); look.panes.push(p); }
                        5 => {
                            let i = r.below(n as i32) as usize;
                            let (s, bare) = (look.panes[i].session, look.panes[i].outer == look.panes[i].content);
                            look.panes[i] = window(&mut r, s, bare);
                        }
                        6 => {
                            let i = r.below(n as i32) as usize;
                            look.panes[i].bottom += 1;
                        }
                        // A window that was solid asks to be seen
                        // through, or one that was not to be solid.
                        7 => {
                            let i = r.below(n as i32) as usize;
                            if look.panes[i].session >= 10 {
                                look.panes[i].opaque ^= true;
                            }
                        }
                        8 | 9 => look.pointer = Rect::new(r.below(W), r.below(H), 4, 6),
                        _ => {
                            let i = r.below(n as i32) as usize;
                            let s = look.panes[i].session as usize;
                            stamps[s] += 1;
                            touched[s] = true;
                        }
                    }
                }
                let copied: Vec<bool> = look.panes.iter().map(|p| touched[p.session as usize]).collect();
                let d = damage(last.as_ref(), &look, &copied, &SCREEN);
                compose(&mut held, &look, &stamps, &d, false);
                let mut want = vec![0u32; (W * H) as usize];
                compose(&mut want, &look, &stamps, &SCREEN, true);
                assert!(held == want, "seed {seed}: {d:?} of {look:?}");
                small += (d != SCREEN) as u32;
                full += (look.panes.len() == PANES_MOST) as u32;
                based += base(&look.panes, &d).is_some() as u32;
                // A partial frame that drew a see-through window over
                // what is under it: the case this is for.
                through += (d != SCREEN && look.panes.iter()
                    .any(|p| p.session >= 10 && !p.opaque && p.content.meets(&d))) as u32;
                // Drawing never starts from a pane that is seen through.
                if let Some(b) = base(&look.panes, &d) {
                    assert!(look.panes[b].opaque, "seed {seed}: drawing starts from a see-through pane");
                }
                last = Some(look.clone());
            }
        }
        assert!(small > 10_000 && full > 1_000 && based > 1_000 && through > 5_000,
                "{small} partial, {full} with every pane, {based} from a window, {through} over a see-through window");
    }

    /// A menu that is seen through, over a game: the game's new frame is
    /// drawn from the game, and the menu blended over it again - not left
    /// as it was, which would show the game's last frame through it, and
    /// not drawn from the menu, which would blend it twice.
    #[test]
    fn a_see_through_window_over_a_game_is_drawn_over_the_games_new_frame() {
        let game = dress(Rect::new(10, 10, 60, 40), 3);
        let mut menu = dress(Rect::new(20, 20, 30, 20), 4);
        menu.outer = menu.content;
        menu.opaque = false;
        let look = Look { panes: vec![game, menu], pointer: Rect::new(80, 50, 4, 6) };
        // The game drew: all of it is damage, and drawing starts from it.
        let d = damage(Some(&look), &look, &[true, false], &SCREEN);
        assert_eq!(d, game.content);
        assert_eq!(base(&look.panes, &d), Some(0));
        // The menu drew: its own rectangle, which the game covers, so
        // drawing starts from the game there and the menu is laid over.
        let d = damage(Some(&look), &look, &[false, true], &SCREEN);
        assert_eq!(d, menu.content);
        assert_eq!(base(&look.panes, &d), Some(0));
        // Solid, the menu is where drawing starts.
        let mut solid = look.clone();
        solid.panes[1].opaque = true;
        assert_eq!(base(&solid.panes, &d), Some(1));
        // And asking to be seen through is a frame drawn whole.
        assert_eq!(damage(Some(&solid), &look, &[false, false], &SCREEN), SCREEN);
        let mut stamps = [0u32; 6];
        let mut held = vec![0u32; (W * H) as usize];
        compose(&mut held, &look, &stamps, &SCREEN, true);
        for turn in 0..6 {
            let who = turn % 2;
            stamps[look.panes[who].session as usize] += 1;
            let d = damage(Some(&look), &look, &[who == 0, who == 1], &SCREEN);
            compose(&mut held, &look, &stamps, &d, false);
            let mut want = vec![0u32; (W * H) as usize];
            compose(&mut want, &look, &stamps, &SCREEN, true);
            assert!(held == want, "turn {turn}");
        }
    }
}

/// The order of windows that own windows, against what Windows 11 did
/// with the same windows - made on a desktop of their own that nobody
/// sees, and put in order with `SetWindowPos`, `SetActiveWindow`,
/// `BringWindowToTop` and `ShowWindow` (2026-12-31). Orders here have the
/// lowest window first; Windows reports the one on top first.
#[cfg(test)]
mod order {
    use super::stack::{owners_below, raise, settle};

    /// A owns O and P, O owns Q; X is nobody's.
    fn owner(w: char) -> Option<char> {
        match w {
            'O' | 'P' => Some('A'),
            'Q' => Some('O'),
            _ => None,
        }
    }

    fn top_down(order: &[char]) -> String {
        order.iter().rev().collect()
    }

    fn raised(low_first: &str, id: char) -> String {
        let mut order: Vec<char> = low_first.chars().collect();
        raise(&mut order, id, owner);
        top_down(&order)
    }

    #[test]
    fn an_owner_raised_has_what_it_owns_over_it() {
        // X on top, then SetWindowPos(A, HWND_TOP): O > A > X.
        assert_eq!(raised("AOX", 'A'), "OAX");
        // The same by SetActiveWindow(A) and by BringWindowToTop(A).
        assert_eq!(raised("OAX", 'A'), "OAX");
        // Q owned by O, P by A, X on top, then A raised: P > Q > O > A > X.
        assert_eq!(raised("AOQPX", 'A'), "PQOAX");
    }

    #[test]
    fn an_owned_window_raised_brings_its_owner_up_under_it() {
        // X on top, then SetWindowPos(O, HWND_TOP), and SetActiveWindow(O):
        // O > A > X both times.
        assert_eq!(raised("AOX", 'O'), "OAX");
        assert_eq!(raised("AXO", 'O'), "OAX");
        // And it goes above what else its owner owns, under what it owns.
        assert_eq!(raised("AOQPX", 'O'), "QOPAX");
    }

    #[test]
    fn a_window_shown_after_what_it_owns_is_under_it() {
        // ShowWindow(O) and then ShowWindow(A): O > A > X. Chromium shows
        // a bubble before the browser window that owns it.
        let mut order = vec!['X', 'O'];
        order.push('A');
        raise(&mut order, 'A', owner);
        assert_eq!(top_down(&order), "OAX");
        // Shown without being made the window in front, it goes on top
        // and only what it owns is moved: over it.
        let mut order = vec!['O', 'X'];
        order.push('A');
        settle(&mut order, 'A', owner);
        assert_eq!(top_down(&order), "OAX");
        // And one that owns nothing moves nothing.
        let mut order = vec!['A', 'O', 'X'];
        settle(&mut order, 'X', owner);
        assert_eq!(top_down(&order), "XOA");
    }

    #[test]
    fn an_owner_that_is_not_shown_still_stands_between() {
        // Q's owner O is hidden: Q is A's to keep above all the same.
        assert_eq!(raised("QXA", 'A'), "QAX");
        assert_eq!(raised("AXQ", 'Q'), "QAX");
    }

    #[test]
    fn a_ring_of_owners_ends() {
        let ring = |w: char| match w {
            'A' => Some('B'),
            'B' => Some('A'),
            _ => None,
        };
        let mut order = vec!['A', 'B', 'X'];
        raise(&mut order, 'A', ring);
        assert_eq!(order.len(), 3);
        settle(&mut order, 'B', ring);
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(sorted, vec!['A', 'B', 'X']);
    }

    /// Windows shown, raised and hidden at random, each with an owner or
    /// none: every window is always above the owner it has on the screen,
    /// a raised window is above everything but what it owns, and windows
    /// that are none of its family keep their order.
    #[test]
    fn every_window_is_above_its_owner_whatever_is_done() {
        struct Rng(u64);
        impl Rng {
            fn below(&mut self, n: usize) -> usize {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                (self.0 % n as u64) as usize
            }
        }
        let (mut raises, mut shows) = (0, 0);
        for seed in 1..400u64 {
            let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            // Twelve windows; each may be owned by one made before it.
            let owners: Vec<Option<usize>> = (0..12usize)
                .map(|w| (w > 0 && r.below(2) == 0).then(|| r.below(w))).collect();
            let owner = |w: usize| owners[w];
            let family_of = |order: &[usize], w: usize| -> usize {
                let mut at = w;
                let mut root = w;
                while let Some(up) = owners[at] {
                    at = up;
                    if order.contains(&at) {
                        root = at;
                    }
                }
                root
            };
            let owns = |a: usize, w: usize| -> bool {
                let mut at = w;
                while let Some(up) = owners[at] {
                    if up == a {
                        return true;
                    }
                    at = up;
                }
                false
            };
            let mut order: Vec<usize> = Vec::new();
            for _ in 0..200 {
                let w = r.below(12);
                let there = order.contains(&w);
                match r.below(4) {
                    0 if there => order.retain(|o| *o != w),
                    1 if !there => {
                        order.push(w);
                        settle(&mut order, w, owner);
                        shows += 1;
                    }
                    _ => {
                        if !there {
                            order.push(w);
                        }
                        let before = order.clone();
                        raise(&mut order, w, owner);
                        raises += 1;
                        let root = family_of(&order, w);
                        let mine = |o: &usize| family_of(&order, *o) == root;
                        let others: Vec<usize> = order.iter().copied().filter(|o| !mine(o)).collect();
                        assert_eq!(others, before.iter().copied().filter(|o| !mine(o)).collect::<Vec<_>>(),
                                   "seed {seed}: windows of other families moved");
                        assert!(order[..others.len()] == others[..], "seed {seed}: the family is not on top: {order:?}");
                        let at = order.iter().position(|o| *o == w).unwrap();
                        assert!(order[at + 1..].iter().all(|o| owns(w, *o)),
                                "seed {seed}: {w} raised is under a window it does not own: {order:?}");
                    }
                }
                let mut seen = order.clone();
                seen.sort();
                seen.dedup();
                assert_eq!(seen.len(), order.len(), "seed {seed}: a window is there twice");
                assert!(owners_below(&order, owner), "seed {seed}: a window is under its owner: {order:?} with {owners:?}");
            }
        }
        assert!(raises > 10_000 && shows > 2_000, "{raises} raised, {shows} shown quietly");
    }
}

/// The plan's addresses and sizes, each run of them written out and
/// checked against every other: what the kernel's own assertions say in
/// general, said here thing by thing.
#[cfg(test)]
mod plan {
    use super::deskplan::*;

    /// Named runs of bytes, none of which may meet another.
    struct Runs(Vec<(String, u64, u64)>);

    impl Runs {
        fn add(&mut self, name: String, at: u64, bytes: u64) {
            assert!(bytes > 0, "{name} is empty");
            for (other, a, b) in &self.0 {
                assert!(at + bytes <= *a || *a + *b <= at,
                        "{name} at {at:#x}+{bytes:#x} lies on {other} at {a:#x}+{b:#x}");
            }
            self.0.push((name, at, bytes));
        }

        fn end(&self) -> u64 {
            self.0.iter().map(|r| r.1 + r.2).max().unwrap_or(0)
        }
    }

    /// The laptop's surfaces: a row of 4096 pixels - its panel's stride -
    /// and 1440 rows.
    const SURFACE: u64 = 16384 * 1440;

    #[test]
    fn there_is_room_for_six_windows_and_more() {
        assert!(SURFACES >= 6);
        assert_eq!(PANES_MOST, 1 + SESSIONS + SURFACES);
        assert_eq!(LABELS, PANES_MOST);
    }

    #[test]
    fn every_pane_has_its_own_vertices() {
        let mut runs = Runs(Vec::new());
        // The first page is the ring's and the semaphores', the second
        // the standing draws' and the background pass's.
        runs.add("the first page".into(), 0, span::PAGE);
        runs.add("the background pass".into(), span::PAGE, span::BACKGROUND_PUSH_BYTES);
        runs.add("the other half of the second page".into(), span::PAGE + span::BACKGROUND_PUSH_BYTES,
                 span::PAGE - span::BACKGROUND_PUSH_BYTES);
        runs.add("the panes' streams".into(), span::PANE_PUSH_AT, span::PANE_PUSH_BYTES);
        for i in 0..PANES_MOST {
            let at = span::pane_verts(i);
            assert!(at >= span::PANE_VERTS_AT);
            runs.add(format!("pane {i}'s chrome"), at + span::PANE_CHROME, 6 * span::COLOURED_QUAD);
            runs.add(format!("pane {i}'s corners"), at + span::PANE_CORNERS, 2 * span::TEXTURED_QUAD);
            runs.add(format!("pane {i}'s content"), at + span::PANE_CONTENT, span::TEXTURED_QUAD);
            runs.add(format!("pane {i}'s label"), at + span::PANE_LABEL, span::TEXTURED_QUAD);
            runs.add(format!("pane {i}'s close box"), at + span::PANE_CLOSE, span::COLOURED_QUAD);
        }
        runs.add("the heartbeat".into(), span::HEARTBEAT_AT, span::COLOURED_QUAD);
        // All of it inside the pages that are mapped, which are whole
        // pages and follow one another with nothing between.
        assert!(runs.end() <= span::END, "{:#x} is past the span's end {:#x}", runs.end(), span::END);
        assert_eq!(span::PANE_PUSH_AT, 2 * span::PAGE);
        assert_eq!(span::PANE_VERTS_AT, span::PANE_PUSH_AT + span::PANE_PUSH_BYTES);
        assert_eq!(span::END, span::PANE_VERTS_AT + span::PANE_VERTS_BYTES);
        for at in [span::PANE_PUSH_BYTES, span::PANE_VERTS_BYTES, span::END] {
            assert_eq!(at % span::PAGE, 0);
        }
        // A channel's ring names a stream in forty bits and its length
        // in twenty-one, in words.
        assert!(span::PANE_PUSH_BYTES / 4 < 1 << 21);
    }

    #[test]
    fn every_texture_has_its_own_header_and_descriptor() {
        use texture::{desc, tic};
        // What the desktop samples, by name: its header and its
        // descriptor.
        let mut all: Vec<(String, u32, u64)> = vec![
            ("the pointer".into(), tic::CURSOR, desc::CURSOR),
            ("the console".into(), tic::CONSOLE, desc::CONSOLE),
            ("the wallpaper".into(), tic::WALLPAPER, desc::WALLPAPER),
            ("the corners".into(), tic::CORNER, desc::CORNER),
        ];
        for i in 0..SESSIONS {
            all.push((format!("session {}", i + 1), tic::session(i), desc::session(i)));
        }
        for i in 0..SURFACES {
            all.push((format!("window {i}"), tic::window(i), desc::window(i)));
        }
        for i in 0..LABELS {
            all.push((format!("label {i}"), tic::label(i), desc::label(i)));
        }
        assert_eq!(all.len(), 4 + SESSIONS + SURFACES + LABELS);

        let mut runs = Runs(Vec::new());
        runs.add("the bring-up's image".into(), 0, 0x40000);
        // The bring-up's own pool, sixteen headers, which its draws
        // still name and the desktop's no longer do.
        runs.add("the bring-up's header pool".into(), 0x40000, 16 * texture::TIC_BYTES);
        runs.add("the sampler".into(), texture::TSC_AT, texture::TIC_BYTES);
        runs.add("the arrow".into(), texture::ARROW_AT, texture::ARROW_BYTES);
        let mut seen = Vec::new();
        for (name, index, descriptor) in &all {
            // The bring-up has the first three headers.
            assert!(*index >= 3 && *index <= tic::MOST, "{name}'s header {index}");
            assert!(!seen.contains(index), "{name} shares header {index}");
            seen.push(*index);
            runs.add(format!("{name}'s header"), texture::tic_at(*index), texture::TIC_BYTES);
            // Its first word is all that is read, and the next one's is
            // half a bound buffer on.
            runs.add(format!("{name}'s descriptor"), *descriptor, desc::SPACING);
            assert!(descriptor + desc::BOUND <= texture::BYTES, "{name}'s descriptor is bound past the page");
            assert_eq!(descriptor % 4, 0);
        }
        assert_eq!(seen.iter().max(), Some(&tic::MOST));
        assert!((tic::MOST as u64) < texture::TIC_ENTRIES);
        assert!(runs.end() <= texture::BYTES);
        assert!(texture::TIC_POOL_AT + texture::TIC_ENTRIES * texture::TIC_BYTES <= texture::BYTES);
        // The two windows there were before, and the three that came
        // first, are where the laptop has had them all along.
        assert_eq!((desc::CURSOR, desc::CONSOLE, desc::WALLPAPER), (0x40a00, 0x40b00, 0x40b80));
        assert_eq!((desc::session(0), desc::session(1)), (0x40c00, 0x40c80));
        assert_eq!((desc::window(0), desc::window(1), desc::CORNER), (0x40d00, 0x40d80, 0x41100));
        assert_eq!((tic::session(0), tic::window(0), tic::window(1)), (6, 8, 9));
    }

    #[test]
    fn every_surface_has_its_own_addresses() {
        assert!(SURFACE <= va::SURFACE_MOST);
        let mut runs = Runs(Vec::new());
        for i in 0..SURFACES {
            for j in 0..va::IMAGES {
                runs.add(format!("window {i}'s image {j}"), va::window(i) + j * va::IMAGE_STRIDE, SURFACE);
            }
            runs.add(format!("window {i}'s staging"), va::window_staging(i), SURFACE);
        }
        runs.add("the title strips and the corners".into(), va::LABELS_AT, va::LABELS_BYTES);
        // Nothing below the windows reaches them: the sessions' staging
        // is the last thing before, at 0xe8_0000_0000 and four gigabytes
        // a session.
        let sessions_end = 0xe8_0000_0000 + (SESSIONS as u64 - 1) * 0x1_0000_0000 + SURFACE;
        assert!(sessions_end <= va::window(0));
        assert!(runs.end() <= va::TOP, "{:#x} is past what a method can name", runs.end());
        // Where the first two have always been.
        assert_eq!((va::window(0), va::window(1), va::window_staging(0)),
                   (0xf0_0000_0000, 0xf1_0000_0000, 0xf8_0000_0000));
        // In a program's own channel the surfaces are at
        // 0x40_0000_0000, the same distance apart (gpu.rs).
        assert!(0x40_0000_0000 + SURFACES as u64 * va::WINDOW_STRIDE <= va::TOP);
    }

    /// The desktop channel's tables for the span and every surface, built
    /// as `lay_out_the_channels_memory` builds them - one small page at a
    /// time, the machine's pages read-only and the card's own writable -
    /// and walked back the way the card walks them: every page of every
    /// image, staging surface and title strip comes out where it went in.
    #[test]
    fn every_surface_maps_and_walks_back() {
        use super::nvmmu::{Aperture, Builder};
        const PAGE: u64 = 4096;
        const SPAN_VA: u64 = 0x20_0000_0000;
        let mut tables = Builder::new(false);
        // Tables from one run of made-up memory, each aligned to its size
        // as the kernel's are; pages from another, counted up.
        let mut table_at = 0x7_0000_0000u64;
        let mut made = 0u64;
        let mut place = |size: usize, align: u64| -> Option<u64> {
            table_at = table_at.next_multiple_of(align.max(1));
            let at = table_at;
            table_at += size as u64;
            made += size as u64;
            Some(at)
        };
        let mut page_at = 0x1_0000_0000u64;
        let mut mapped: Vec<(String, u64, u64, u64)> = Vec::new();
        let mut map = |tables: &mut Builder, name: String, va: u64, bytes: u64, aperture: Aperture, writable: bool| {
            let pages = bytes.div_ceil(PAGE);
            let first = page_at;
            for p in 0..pages {
                assert!(tables.map(va + p * PAGE, first + p * PAGE, aperture, writable, false, &mut place),
                        "{name}: page {p} at {:#x} would not map", va + p * PAGE);
            }
            page_at += pages * PAGE;
            mapped.push((name, va, first, pages));
        };
        map(&mut tables, "the span".into(), SPAN_VA, span::END, Aperture::SystemCoherent, true);
        for i in 0..SURFACES {
            for j in 0..va::IMAGES {
                map(&mut tables, format!("window {i}'s image {j}"), va::window(i) + j * va::IMAGE_STRIDE, SURFACE,
                    Aperture::SystemCoherent, false);
            }
            map(&mut tables, format!("window {i}'s staging"), va::window_staging(i), SURFACE, Aperture::Video, true);
        }
        map(&mut tables, "the title strips".into(), va::LABELS_AT, va::LABELS_BYTES, Aperture::Video, false);
        assert_eq!(tables.refused, 0);
        let mut walked = 0u64;
        for (name, va, first, pages) in &mapped {
            for p in 0..*pages {
                // Every page of the span and the strips, and of a
                // surface its ends and every seventh between.
                if *pages > 512 && p % 7 != 0 && p + 1 != *pages {
                    continue;
                }
                assert_eq!(tables.resolve(va + p * PAGE), Some(first + p * PAGE), "{name}: page {p}");
                walked += 1;
            }
            // And nothing just outside it.
            assert_eq!(tables.resolve(va + pages * PAGE), None, "{name}: a page past its end is mapped");
            assert_eq!(tables.resolve(va - PAGE), None, "{name}: a page before it is mapped");
        }
        println!("{} runs, {} pages walked back, {} tables in {} KiB", mapped.len(), walked,
                 tables.tables.len(), made >> 10);
    }

    #[test]
    fn every_pane_wears_its_own_title() {
        let mut seen = Vec::new();
        for session in (0..=SESSIONS).chain((0..SURFACES).map(|k| 10 + k)) {
            let label = label_of(session);
            assert!(label < LABELS);
            assert!(!seen.contains(&label), "session {session} shares title {label}");
            seen.push(label);
        }
        assert_eq!(seen.len(), LABELS);
        assert_eq!((label_of(0), label_of(1), label_of(SESSIONS), label_of(10)), (0, 1, SESSIONS, 1 + SESSIONS));
        // A session that is not one wears the last strip, not one past it.
        assert_eq!(label_of(10 + SURFACES + 5), LABELS - 1);
    }
}
