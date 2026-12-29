//! The kernel's TCP (kernel/src/tcp.rs), two ends of it joined by a line
//! that is as bad as asked: segments lost, repeated and late.
//!
//! The file is built as it is. The emulator's network loses nothing and
//! reorders nothing, so what this looks at cannot be seen there; the
//! laptop's does both, and then it is seen once and not again.
//!
//!     cargo test -p tcpcheck

extern crate alloc;

#[path = "../../../kernel/src/tcp.rs"]
#[allow(dead_code)]
pub mod tcp;

#[cfg(test)]
mod tests {
    use super::tcp::*;

    const A: End = ([10, 0, 0, 1], 5000);
    const B: End = ([10, 0, 0, 2], 80);

    struct Dice(u64);

    impl Dice {
        fn roll(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 16) as u32
        }

        fn percent(&mut self, p: u32) -> bool {
            self.roll() % 100 < p
        }
    }

    /// The line: what is on it, and when each is due.
    struct Line {
        dice: Dice,
        lost: u32,
        repeated: u32,
        late: u32,
        on_it: Vec<(u64, u64, Segment)>,
        count: u64,
        carried: usize,
        /// An old machine's: nobody hears that the other end can tell of
        /// what came past a hole.
        old: bool,
    }

    impl Line {
        fn new(seed: u64, lost: u32, repeated: u32, late: u32) -> Line {
            Line { dice: Dice(seed | 1), lost, repeated, late, on_it: Vec::new(), count: 0, carried: 0, old: false }
        }

        fn take(&mut self, now: u64, segments: &mut Vec<Segment>) {
            for s in segments.drain(..) {
                self.carried += s.data.len();
                // Every one goes through its bytes, as on a wire.
                let bytes = s.bytes();
                let mut s = Segment::read(s.from.0, s.to.0, &bytes).expect("its own bytes");
                s.sack_ok &= !self.old;
                if self.dice.percent(self.lost) {
                    continue;
                }
                for _ in 0..1 + self.dice.percent(self.repeated) as u32 {
                    let late = if self.dice.percent(self.late) { self.dice.roll() as u64 % 60 } else { 0 };
                    self.count += 1;
                    self.on_it.push((now + 10 + late, self.count, s.clone()));
                }
            }
        }

        fn due(&mut self, now: u64) -> Vec<Segment> {
            self.on_it.sort_by_key(|x| (x.0, x.1));
            let n = self.on_it.iter().take_while(|x| x.0 <= now).count();
            self.on_it.drain(..n).map(|x| x.2).collect()
        }
    }

    /// Both ends, and the time.
    struct World {
        now: u64,
        line: Line,
        a: Conn,
        b: Option<Conn>,
        b_shape: Shape,
        out: Vec<Segment>,
    }

    fn shape(first: u32) -> Shape {
        Shape { first, mss: 1460, in_limit: 65_536, out_limit: 65_536, in_most: None, out_most: None }
    }

    impl World {
        fn new(line: Line, sa: Shape, sb: Shape) -> World {
            let mut out = Vec::new();
            let a = Conn::connect(A, B, sa, 0, &mut out);
            let mut w = World { now: 0, line, a, b: None, b_shape: sb, out };
            w.line.take(0, &mut w.out);
            w
        }

        fn step(&mut self) {
            self.now += 1;
            for s in self.line.due(self.now) {
                if s.to == A {
                    self.a.arrive(s, self.now, &mut self.out);
                } else if let Some(b) = &mut self.b {
                    b.arrive(s, self.now, &mut self.out);
                } else if s.flags & (SYN | ACK) == SYN {
                    self.b = Some(Conn::answer(&s, self.b_shape, self.now, &mut self.out));
                }
            }
            self.a.settle(self.now, &mut self.out);
            self.a.tick(self.now, &mut self.out);
            if let Some(b) = &mut self.b {
                b.settle(self.now, &mut self.out);
                b.tick(self.now, &mut self.out);
            }
            self.line.take(self.now, &mut self.out);
        }

        fn until(&mut self, ms: u64, mut done: impl FnMut(&mut World) -> bool) -> bool {
            let end = self.now + ms;
            while self.now < end {
                if done(self) {
                    return true;
                }
                self.step();
            }
            done(self)
        }

        fn both_made(&self) -> bool {
            self.a.state == State::Established && self.b.as_ref().is_some_and(|b| b.state == State::Established)
        }
    }

    fn byte(i: usize) -> u8 {
        (i as u32).wrapping_mul(2_654_435_761).rotate_left(11) as u8
    }

    /// Sends `total` bytes each way over `line` and closes both, checking
    /// every byte. Returns how long it took.
    fn exchange(line: Line, total: usize, sa: Shape, sb: Shape) -> (u64, World) {
        let mut w = World::new(line, sa, sb);
        let (mut wrote, mut read) = ([0usize; 2], [0usize; 2]);
        let mut buffer = vec![0u8; 5000];
        let ok = w.until(3_000_000, |w| {
            let now = w.now;
            let Some(b) = &mut w.b else { return false };
            for (i, c) in [&mut w.a, b].into_iter().enumerate() {
                assert_eq!(c.ended, None, "end {i} at {now} ms, state {:?}", c.state);
                if !c.made() && c.state != State::Closed {
                    continue;
                }
                if wrote[i] < total {
                    let n = 3000.min(total - wrote[i]);
                    let text: Vec<u8> = (wrote[i]..wrote[i] + n).map(byte).collect();
                    wrote[i] += c.write(&text, now, &mut w.out);
                    if wrote[i] == total {
                        c.finish(now, &mut w.out);
                    }
                }
                // In fits and starts, so that windows close.
                if now / 100 % 3 != i as u64 {
                    let n = c.read(&mut buffer, false, now, &mut w.out);
                    for (k, &x) in buffer[..n].iter().enumerate() {
                        assert_eq!(x, byte(read[i] + k), "end {i}, byte {}", read[i] + k);
                    }
                    read[i] += n;
                }
            }
            let mut out = core::mem::take(&mut w.out);
            w.line.take(now, &mut out);
            read == [total, total] && w.a.their_fin && w.b.as_ref().unwrap().their_fin
        });
        assert!(ok, "wrote {wrote:?}, read {read:?}, a {:?}, b {:?}", w.a.state, w.b.as_ref().map(|b| b.state));
        (w.now, w)
    }

    #[test]
    fn a_perfect_line() {
        let (took, w) = exchange(Line::new(1, 0, 0, 0), 1_000_000, shape(100), shape(9000));
        assert!(took < 5000, "{took} ms");
        // Not a byte of it twice.
        assert_eq!(w.line.carried, 2_000_000);
    }

    #[test]
    fn a_bad_line() {
        for seed in 1..60 {
            let numbers = (seed as u32).wrapping_mul(0x9E37_79B9);
            exchange(Line::new(seed * 7919, 5, 5, 20), 200_000, shape(numbers), shape(!numbers));
        }
    }

    #[test]
    fn a_bad_line_to_an_old_machine() {
        for seed in 1..30 {
            let mut line = Line::new(seed * 7919, 5, 5, 20);
            line.old = true;
            exchange(line, 200_000, shape(seed as u32), shape(!seed as u32));
        }
    }

    /// Forty segments, of which `lost` do not come the first time: how
    /// many milliseconds until all of it is there, 20 of them the line's.
    fn without(lost: &[usize]) -> u64 {
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), shape(2));
        assert!(w.until(100, |w| w.both_made()));
        // Enough first that the line is known and forty may go at once.
        w.a.write(&vec![0; 60_000], w.now, &mut w.out);
        let mut into = vec![0; 70_000];
        assert!(w.until(1000, |w| w.b.as_ref().unwrap().waiting() == 60_000));
        w.b.as_mut().unwrap().read(&mut into, false, w.now, &mut w.out);
        assert!(w.until(1000, |w| !w.a.unsent() && w.line.on_it.is_empty()));
        let text: Vec<u8> = (0..40 * 1460).map(byte).collect();
        assert_eq!(w.a.write(&text, w.now, &mut w.out), text.len());
        assert_eq!(w.out.len(), 40);
        let mut at = 0;
        w.out.retain(|_| { at += 1; !lost.contains(&(at - 1)) });
        let from = w.now;
        w.line.take(w.now, &mut w.out);
        assert!(w.until(10_000, |w| w.b.as_ref().unwrap().waiting() == text.len()), "{lost:?}");
        assert_eq!(w.b.as_mut().unwrap().read(&mut into, false, w.now, &mut w.out), text.len());
        assert!(into[..text.len()] == text[..]);
        w.now - from
    }

    #[test]
    fn holes_are_filled_together() {
        assert!(without(&[]) <= 12);
        // One round trip more, however many there are.
        for lost in [&[0][..], &[20], &[3, 4, 5], &[1, 5, 9, 13, 17, 21, 25], &[2, 3, 7, 8, 9, 20, 21, 30]] {
            let took = without(lost);
            assert!(took <= 45, "{lost:?}: {took} ms");
        }
    }

    #[test]
    fn the_end_is_asked_after() {
        // Nothing comes after the last to show that it is missing. The
        // wait for the clock is 200. One alone is given 50 more, as many
        // machines answer for one alone only after 40; and many are filled
        // at half the pace that lost them, in more round trips than one.
        for (lost, most) in [(&[39][..], 125), (&[38, 39], 100), (&[30, 31, 32, 33, 34, 35, 36, 37, 38, 39], 140)] {
            let took = without(lost);
            assert!(took <= most, "{lost:?}: {took} ms");
        }
    }

    #[test]
    fn many_share_an_answer() {
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), shape(2));
        assert!(w.until(100, |w| w.both_made()));
        w.a.write(&[0; 7 * 1460], w.now, &mut w.out);
        let b = w.b.as_mut().unwrap();
        let mut answers = Vec::new();
        for s in w.out.drain(..) {
            b.arrive(s, w.now, &mut answers);
        }
        assert!(answers.is_empty() && b.unsettled());
        b.settle(w.now, &mut answers);
        assert_eq!((answers.len(), answers[0].ack), (1, 3 - 1 + 7 * 1460));
        assert!(!b.unsettled());
    }

    #[test]
    fn a_window_grows_for_one_who_reads() {
        // Not where the program said how large it is to be.
        for (most, want) in [(None, 65_536), (Some(1 << 20), 1 << 20)] {
            let s = Shape { in_most: most, out_most: Some(1 << 20), ..shape(1) };
            let mut w = World::new(Line::new(3, 0, 0, 0), s, s);
            assert!(w.until(100, |w| w.both_made()));
            let mut into = vec![0u8; 1 << 20];
            let mut largest = 0;
            w.until(2000, |w| {
                while w.a.write(&[1; 10_000], w.now, &mut w.out) > 0 {}
                let b = w.b.as_mut().unwrap();
                largest = largest.max(b.window());
                b.read(&mut into, false, w.now, &mut w.out);
                let mut out = core::mem::take(&mut w.out);
                w.line.take(w.now, &mut out);
                false
            });
            assert!(largest <= want && largest >= want / 2, "{most:?}: {largest}");
        }
    }

    #[test]
    fn a_terrible_line() {
        for seed in 1..12 {
            exchange(Line::new(seed * 104_729, 25, 10, 50), 30_000, shape(5), shape(6));
        }
    }

    #[test]
    fn numbers_that_go_round() {
        for back in [1u32, 2, 1460, 40_000, 90_000] {
            exchange(Line::new(77, 3, 2, 10), 150_000, shape(0u32.wrapping_sub(back)), shape(0x7FFF_FFFFu32.wrapping_sub(back)));
        }
    }

    #[test]
    fn small_windows_and_large() {
        for limit in [1000usize, 4096, 300_000, 1_500_000] {
            let s = Shape { in_limit: limit, ..shape(1) };
            exchange(Line::new(limit as u64, 2, 1, 5), 100_000, s, s);
        }
    }

    #[test]
    fn a_long_line_is_filled() {
        // Five megabytes over a line of 10 ms each way with a megabyte of
        // window: what one window a round trip would take is 100 ms.
        let s = Shape { in_limit: 1 << 20, out_limit: 1 << 20, ..shape(1) };
        let mut w = World::new(Line::new(3, 0, 0, 0), s, s);
        assert!(w.until(100, |w| w.both_made()));
        let (mut wrote, mut read) = (0usize, 0usize);
        let block = vec![1u8; 100_000];
        let mut into = vec![0u8; 1 << 20];
        let began = w.now;
        assert!(w.until(20_000, |w| {
            while wrote < 5_000_000 {
                let n = w.a.write(&block, w.now, &mut w.out);
                wrote += n;
                if n == 0 { break; }
            }
            read += w.b.as_mut().unwrap().read(&mut into, false, w.now, &mut w.out);
            let mut out = core::mem::take(&mut w.out);
            w.line.take(w.now, &mut out);
            read >= 5_000_000
        }));
        assert!(w.now - began < 700, "{} ms", w.now - began);
    }

    #[test]
    fn closing_from_both_sides() {
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), shape(2));
        assert!(w.until(100, |w| w.both_made()));
        // One first.
        w.a.finish(w.now, &mut w.out);
        assert!(w.until(100, |w| w.b.as_ref().unwrap().state == State::CloseWait && w.a.state == State::FinWait2));
        // The half that is open still carries.
        assert_eq!(w.b.as_mut().unwrap().write(b"still", w.now, &mut w.out), 5);
        assert!(w.until(100, |w| w.a.waiting() == 5));
        let mut five = [0; 5];
        assert_eq!(w.a.read(&mut five, false, w.now, &mut w.out), 5);
        assert_eq!(&five, b"still");
        w.b.as_mut().unwrap().finish(w.now, &mut w.out);
        assert!(w.until(100, |w| w.b.as_ref().unwrap().state == State::Closed && w.a.state == State::TimeWait));
        assert_eq!(w.b.as_ref().unwrap().ended, None);
        assert!(w.until(31_000, |w| w.a.state == State::Closed));
        assert_eq!(w.a.ended, None);

        // Both at once.
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), shape(2));
        assert!(w.until(100, |w| w.both_made()));
        w.a.finish(w.now, &mut w.out);
        w.b.as_mut().unwrap().finish(w.now, &mut w.out);
        assert!(w.until(200, |w| w.a.state == State::TimeWait && w.b.as_ref().unwrap().state == State::TimeWait));
    }

    #[test]
    fn letting_go_loses_nothing() {
        for seed in 1..20 {
            let mut w = World::new(Line::new(seed, 10, 0, 10), shape(1), shape(2));
            assert!(w.until(20_000, |w| w.both_made()));
            let text: Vec<u8> = (0..50_000).map(byte).collect();
            assert_eq!(w.a.write(&text, w.now, &mut w.out), 50_000);
            w.a.let_go(w.now, &mut w.out);
            let mut got = Vec::new();
            let mut into = vec![0u8; 4000];
            assert!(w.until(60_000, |w| {
                let b = w.b.as_mut().unwrap();
                let n = b.read(&mut into, false, w.now, &mut w.out);
                got.extend_from_slice(&into[..n]);
                let mut out = core::mem::take(&mut w.out);
                w.line.take(w.now, &mut out);
                w.b.as_ref().unwrap().their_fin && w.b.as_ref().unwrap().waiting() == 0
            }));
            assert!(got == text);
        }
    }

    #[test]
    fn letting_go_with_something_unread_is_a_reset() {
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), shape(2));
        assert!(w.until(100, |w| w.both_made()));
        w.b.as_mut().unwrap().write(b"unread", w.now, &mut w.out);
        assert!(w.until(100, |w| w.a.waiting() == 6));
        w.a.let_go(w.now, &mut w.out);
        assert!(w.until(100, |w| w.b.as_ref().unwrap().ended == Some(Ended::Reset)));
        // And what comes for one let go of is, too.
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), shape(2));
        assert!(w.until(100, |w| w.both_made()));
        w.a.let_go(w.now, &mut w.out);
        assert!(w.until(100, |w| w.b.as_ref().unwrap().their_fin));
        w.b.as_mut().unwrap().write(b"too late", w.now, &mut w.out);
        assert!(w.until(100, |w| w.b.as_ref().unwrap().ended == Some(Ended::Reset)));
    }

    #[test]
    fn nobody_answers() {
        let mut w = World::new(Line::new(1, 100, 0, 0), shape(1), shape(2));
        assert!(w.until(60_000, |w| w.a.state == State::Closed));
        assert_eq!(w.a.ended, Some(Ended::TimedOut));
        assert!((20_900..21_200).contains(&w.now), "{}", w.now);
        // And one that stops answering.
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), shape(2));
        assert!(w.until(100, |w| w.both_made()));
        w.line.lost = 100;
        w.a.write(b"hello?", w.now, &mut w.out);
        assert!(w.until(400_000, |w| w.a.state == State::Closed));
        assert_eq!(w.a.ended, Some(Ended::TimedOut));
    }

    #[test]
    fn refused() {
        let mut out = Vec::new();
        let mut a = Conn::connect(A, B, shape(7), 0, &mut out);
        let no = out.remove(0).refusal().unwrap();
        a.arrive(no, 5, &mut out);
        assert_eq!((a.state, a.ended), (State::Closed, Some(Ended::Refused)));
        assert!(out.is_empty());
        // A reset that acknowledges nothing of ours is somebody else's.
        let mut a = Conn::connect(A, B, shape(7), 0, &mut out);
        let mut no = out.remove(0).refusal().unwrap();
        no.ack = no.ack.wrapping_add(5);
        a.arrive(no, 5, &mut out);
        assert_eq!(a.state, State::SynSent);
    }

    #[test]
    fn both_call_at_once() {
        let mut out = Vec::new();
        let mut a = Conn::connect(A, B, shape(7), 0, &mut out);
        let mut b = Conn::connect(B, A, shape(1 << 31), 0, &mut out);
        for now in 1..20 {
            for s in core::mem::take(&mut out) {
                if s.to == A { a.arrive(s, now, &mut out) } else { b.arrive(s, now, &mut out) }
            }
        }
        assert_eq!((a.state, b.state), (State::Established, State::Established));
    }

    #[test]
    fn a_shut_window_is_asked_about() {
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), Shape { in_limit: 4000, ..shape(2) });
        assert!(w.until(100, |w| w.both_made()));
        let text: Vec<u8> = (0..20_000).map(byte).collect();
        assert_eq!(w.a.write(&text, w.now, &mut w.out), 20_000);
        // Ten minutes of nobody reading does not end it.
        assert!(!w.until(600_000, |w| w.a.state != State::Established));
        // Nor does losing the segment that says it opened.
        let mut into = vec![0u8; 20_000];
        let mut have = w.b.as_mut().unwrap().read(&mut into, false, w.now, &mut w.out);
        w.out.clear();
        assert!(w.until(200_000, |w| {
            let n = w.b.as_mut().unwrap().read(&mut into[have..], false, w.now, &mut w.out);
            have += n;
            let mut out = core::mem::take(&mut w.out);
            w.line.take(w.now, &mut out);
            have == 20_000
        }));
        assert_eq!(into, text);
    }

    #[test]
    fn keeping_alive() {
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), shape(2));
        assert!(w.until(100, |w| w.both_made()));
        w.a.keep = Some(KeepAlive { after: 10_000, every: 1000, times: 10 });
        assert!(!w.until(300_000, |w| w.a.state != State::Established));
        w.line.lost = 100;
        let from = w.now;
        assert!(w.until(60_000, |w| w.a.state == State::Closed));
        assert_eq!(w.a.ended, Some(Ended::TimedOut));
        assert!(w.now - from < 21_000);
    }

    #[test]
    fn a_guessed_reset_is_not_believed() {
        let mut w = World::new(Line::new(1, 0, 0, 0), shape(1), shape(2));
        assert!(w.until(100, |w| w.both_made()));
        let mut s = Segment { from: B, to: A, seq: 3 + 500, ack: 0, flags: RST, window: 0, mss: None, scale: None, sack_ok: false, sacks: vec![], data: vec![] };
        w.a.arrive(s.clone(), w.now, &mut w.out);
        assert_eq!(w.a.state, State::Established);
        s.seq = 3;
        w.a.arrive(s, w.now, &mut w.out);
        assert_eq!(w.a.ended, Some(Ended::Reset));
    }

    #[test]
    fn rubbish_is_survived() {
        let mut dice = Dice(99);
        for round in 0..300 {
            let mut w = World::new(Line::new(round + 1, 0, 0, 0), shape(1), shape(2));
            if round % 3 > 0 {
                w.until(100, |w| w.both_made());
            }
            for _ in 0..200 {
                let mut s = Segment {
                    from: B, to: A, seq: 3u32.wrapping_add(dice.roll() % 70_000).wrapping_sub(dice.roll() % 3000),
                    ack: 2u32.wrapping_add(dice.roll() % 9000).wrapping_sub(dice.roll() % 3000),
                    flags: dice.roll() as u8 & 0x1F, window: dice.roll() as u16, mss: None, scale: None, sack_ok: false,
                    sacks: (0..dice.roll() % 5).map(|_| (2 + dice.roll() % 9000, 2 + dice.roll() % 9000)).collect(),
                    data: vec![0; (dice.roll() % 1461) as usize],
                };
                if dice.percent(90) {
                    s.flags &= !RST;
                }
                w.now += dice.roll() as u64 % 300;
                w.a.write(&[1; 500], w.now, &mut w.out);
                w.a.arrive(s, w.now, &mut w.out);
                w.a.tick(w.now, &mut w.out);
                w.a.read(&mut [0; 700], false, w.now, &mut w.out);
                assert!(w.a.waiting() <= 65_536 + 64);
                assert!(w.out.len() < 100_000);
                w.out.clear();
            }
        }
        // And bytes that are no segment.
        for _ in 0..200_000 {
            let n = dice.roll() as usize % 70;
            let b: Vec<u8> = (0..n).map(|_| dice.roll() as u8).collect();
            let _ = Segment::read([0; 4], [0; 4], &b);
        }
    }

    const ROADS: [(&str, usize, u64, u32, u64); 6] = [
        ("100 Mbit, 10 ms away, nothing lost", 12_500, 10, 0, 85),
        ("100 Mbit, 40 ms away, 1 in 1000 lost", 12_500, 40, 10, 4),
        ("500 Mbit, 25 ms away, nothing lost", 62_500, 25, 0, 230),
        ("500 Mbit, 25 ms away, 1 in 10000 lost", 62_500, 25, 1, 50),
        ("1 Gbit, 5 ms away, nothing lost", 125_000, 5, 0, 600),
        ("50 Mbit, 25 ms away, 1 in 100 lost", 6_250, 25, 100, 2),
    ];


    /// A road of `rate` bytes a millisecond and `away` milliseconds each
    /// way, with a queue in front of it that drops what does not fit, and
    /// `lost` of ten thousand segments lost on the way.
    struct Road {
        dice: Dice,
        rate: usize,
        away: u64,
        queue: usize,
        lost: u32,
        waiting: std::collections::VecDeque<Segment>,
        held: usize,
        on_it: std::collections::VecDeque<(u64, Segment)>,
        dropped: usize,
        carried: usize,
    }

    impl Road {
        fn step(&mut self, now: u64, new: Vec<Segment>) -> Vec<Segment> {
            for s in new {
                let size = s.data.len() + 54;
                if self.held + size > self.queue {
                    self.dropped += 1;
                } else {
                    self.held += size;
                    self.waiting.push_back(s);
                }
            }
            let mut left = self.rate;
            while let Some(s) = self.waiting.front() {
                let size = s.data.len() + 54;
                if size > left {
                    break;
                }
                left -= size;
                self.held -= size;
                self.carried += 1;
                let s = self.waiting.pop_front().unwrap();
                if self.dice.roll() % 10_000 < self.lost {
                    self.dropped += 1;
                } else {
                    self.on_it.push_back((now + self.away, Segment::read(s.from.0, s.to.0, &s.bytes()).unwrap()));
                }
            }
            let n = self.on_it.iter().take_while(|x| x.0 <= now).count();
            self.on_it.drain(..n).map(|x| x.1).collect()
        }
    }

    /// `total` bytes down such a road and nothing else up it: how long it
    /// took, and how many segments went each way.
    fn download(total: usize, rate: usize, away: u64, queue: usize, lost: u32, seed: u64, sa: Shape, sb: Shape) -> (u64, usize, usize) {
        let road = |seed| Road {
            dice: Dice(seed * 7919 | 1), rate, away, queue, lost, waiting: Default::default(), held: 0,
            on_it: Default::default(), dropped: 0, carried: 0,
        };
        let (mut down, mut up) = (road(seed), road(seed + 1000));
        let mut out = Vec::new();
        let mut a = Conn::connect(A, B, sa, 0, &mut out);
        let mut b: Option<Conn> = None;
        let (mut wrote, mut read, mut now) = (0, 0, 0);
        let mut into = vec![0u8; 1 << 20];
        while read < total {
            now += 1;
            assert!(now < 3_000_000, "read {read} of {total}, {:?} {:?}", a.state, a.ended);
            let (mut here, mut there) = (Vec::new(), Vec::new());
            for s in out.drain(..) {
                if s.to == B { here.push(s) } else { there.push(s) }
            }
            for s in down.step(now, here) {
                match &mut b {
                    Some(b) => b.arrive(s, now, &mut out),
                    None => b = Some(Conn::answer(&s, sb, now, &mut out)),
                }
            }
            for s in up.step(now, there) {
                a.arrive(s, now, &mut out);
            }
            a.settle(now, &mut out);
            a.tick(now, &mut out);
            while a.made() && wrote < total {
                let text: Vec<u8> = (wrote..total.min(wrote + 20_000)).map(byte).collect();
                let n = a.write(&text, now, &mut out);
                wrote += n;
                if n == 0 { break; }
            }
            if let Some(b) = &mut b {
                b.settle(now, &mut out);
                b.tick(now, &mut out);
                let n = b.read(&mut into, false, now, &mut out);
                for (k, &x) in into[..n].iter().enumerate() {
                    assert_eq!(x, byte(read + k));
                }
                read += n;
            }
        }
        (now, down.carried, up.carried)
    }

    fn as_shipped(first: u32) -> Shape {
        Shape { in_limit: 256 << 10, out_limit: 256 << 10, in_most: Some(4 << 20), out_most: Some(4 << 20), ..shape(first) }
    }

    /// Roads people have, and how long each takes. The numbers of a run
    /// are printed with `--nocapture`.
    #[test]
    fn roads() {
        for (name, rate, away, lost, most) in ROADS {
            let mut sum = 0;
            for seed in 1..=4 {
                let (took, down, up) = download(40_000_000, rate, away, (rate * 30).max(100_000), lost, seed, as_shipped(1), as_shipped(2));
                sum += took;
                if seed == 1 {
                    println!("{name}: {down} down, {up} up");
                }
            }
            let speed = 160_000 * 8 / sum;
            println!("{name}: {speed} Mbit/s of {}", rate * 8 / 1000);
            assert!(speed >= most, "{name}: {speed} Mbit/s");
        }
    }
}
