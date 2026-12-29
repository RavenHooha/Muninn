//! The desktop's redraw rules in `kernel/src/redraw.rs`, tested on this
//! computer: a small screen painted only where the rules say, frame
//! after random frame, must hold exactly what painting all of it holds.
//!
//!     cargo test -p drawcheck

extern crate alloc;

#[path = "../../../kernel/src/redraw.rs"]
#[allow(dead_code)]
pub mod redraw;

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
    fn compose(px: &mut [u32], look: &Look, stamps: &[u32; 6], damage: &Rect, whole: bool) {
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
        Shown { content: c, session, bottom: 0, opaque: session >= 3,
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
}
