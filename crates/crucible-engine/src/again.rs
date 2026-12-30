//! When a sound device is opened again without being asked: the one place that decides (2026-12-28).
//!
//! A driver may take a second or a minute to come back, another program may hold the device and let
//! go of it without Windows saying so, and one that opens and dies at once must not go round for ever.
//! So each try that nobody asked for comes a little later than the one before, and an edit is no
//! reason to try at all. Until then there was one try, or none, or one at every edit.
//!
//! Plain values and a clock from outside: tests go through every order of events (below).
//!
//! Portability: no OS code.

use std::time::{Duration, Instant};

/// Seconds from one try to the next, or so many times what a try takes, if that is more than a second.
/// Whoever tries holds the engine, and an interface without its clock takes 2 s for each kind of driver
/// to say no: every 15 s that would be a third of the time.
const WAITS: [u32; 5] = [1, 2, 4, 8, 15];
/// One that has worked for this long was all right: the waits start again from the first.
const LASTED: Duration = Duration::from_secs(5);
/// The same for one that made way for another and works, counted like the waits: longer than any of them.
const SETTLED: u32 = 60;
/// So many changes of the devices are followed at once.
const AT_ONCE: usize = 3;

#[derive(Debug, Clone, Default)]
pub(crate) struct Retry {
    /// When the next try is due. `None`: nothing is waited for.
    at: Option<Instant>,
    /// Tries since one last worked for a while.
    tries: usize,
    /// What the last one took, whichever way it ended.
    pub(crate) took: Duration,
}

impl Retry {
    /// What the waits are counted in.
    fn unit(&self) -> Duration {
        self.took.max(Duration::from_secs(1))
    }

    /// It did not open: another try, later each time.
    pub(crate) fn failed(&mut self, now: Instant) {
        self.at = Some(now + self.unit() * WAITS[self.tries.min(WAITS.len() - 1)]);
        self.tries += 1;
    }

    /// It was open since `opened` and stopped by itself.
    pub(crate) fn died(&mut self, opened: Instant, now: Instant) {
        if now.saturating_duration_since(opened) >= LASTED {
            self.tries = 0;
        }
        self.failed(now);
    }

    /// It is open. Whether it was worth it shows when it stops.
    pub(crate) fn opened(&mut self) {
        self.at = None;
    }

    /// The person has done something about it: at the next look.
    pub(crate) fn soon(&mut self, now: Instant) {
        (self.at, self.tries) = (Some(now), 0);
    }

    pub(crate) fn waits(&self) -> bool {
        self.at.is_some()
    }

    pub(crate) fn due(&self, now: Instant) -> bool {
        self.at.is_some_and(|at| now >= at)
    }

    /// The devices are others now, and one was last opened at `opened`: is that a reason to open one
    /// again? At once, as when a cable is pulled and put back, but not over and over: opening a device
    /// can change the list or the default itself, and closing it change it back (a headset that goes
    /// into its call mode).
    pub(crate) fn may_move(&mut self, opened: Instant, now: Instant) -> bool {
        if now.saturating_duration_since(opened) >= self.unit() * SETTLED {
            self.tries = 0;
        }
        if self.due(now) {
            return true;
        }
        if self.tries < AT_ONCE {
            self.tries += 1;
            return true;
        }
        if !self.waits() {
            self.failed(now);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything that can happen to a device, in every order of five, with a driver that answers at once
    /// and with one that takes six seconds. Whatever came before: while nothing works the tries come no
    /// sooner than the waits say, once something does it is open within the longest of them, and a default
    /// that changes all the time is followed three times at once and then as rarely.
    #[test]
    fn every_short_history_ends_well() {
        #[derive(Clone)]
        struct World {
            now: Instant,
            r: Retry,
            /// The same, for making way (`play.rs` keeps one for each as well).
            moves: Retry,
            /// Since when it is open.
            open: Option<Instant>,
        }
        impl World {
            /// A look, as `heal` makes one: a try if one is due.
            fn look(&mut self, works: bool) {
                if self.open.is_none() && self.r.due(self.now) {
                    self.now += self.r.took;
                    if works {
                        self.r.opened();
                        self.open = Some(self.now);
                    } else {
                        self.r.failed(self.now);
                    }
                }
            }
            /// The system has another default. Whether that is followed.
            fn moved(&mut self) -> bool {
                let follows = self.open.is_some_and(|o| self.moves.may_move(o, self.now));
                if follows {
                    self.now += self.moves.took;
                    self.moves.opened();
                    self.open = Some(self.now);
                }
                follows
            }
        }
        const EVENTS: usize = 8;
        // Not taken from above: this is what was meant.
        let at_least = |k: usize| [1, 2, 4, 8, 15][k.min(4)];
        let t0 = Instant::now();
        for took in [Duration::from_millis(100), Duration::from_secs(6)] {
            let unit = took.max(Duration::from_secs(1));
            for history in 0..EVENTS.pow(5) {
                let new = Retry { took, ..Retry::default() };
                let mut w = World { now: t0, r: new.clone(), moves: new, open: Some(t0) };
                for step in 0..5 {
                    match history / EVENTS.pow(step) % EVENTS {
                        0 => w.now += Duration::from_millis(50),
                        1 => w.now += Duration::from_secs(1),
                        2 => w.now += Duration::from_secs(20),
                        3 => {
                            if let Some(o) = w.open.take() {
                                w.r.died(o, w.now);
                            }
                        }
                        4 => drop(w.moved()),
                        5 => w.r.soon(w.now),
                        6 => w.look(true),
                        _ => w.look(false),
                    }
                }
                let what = format!("history {history}, {took:?} a try");
                // Another default every second, for some minutes.
                let mut m = w.clone();
                m.open.get_or_insert(m.now);
                let (from, mut last, mut n) = (m.now, None, 0);
                while m.now - from < Duration::from_secs(200) {
                    m.now += Duration::from_secs(1);
                    let asked = m.now;
                    if m.moved() {
                        assert!(n < 3 || last.is_some_and(|l| asked - l >= unit * 8), "{what}: move {n}");
                        (last, n) = (Some(m.now), n + 1);
                    }
                }
                // It goes, and does not come back for a while.
                if let Some(o) = w.open.take() {
                    w.r.died(o, w.now);
                }
                for k in 0..8 {
                    let ended = w.now;
                    let due = w.r.at.expect("it is waited for");
                    assert!(due <= ended + unit * 15, "{what}: the next try is {:?} away", due - ended);
                    assert!(k == 0 || due >= ended + unit * at_least(k - 1), "{what}: try {k} comes after {:?}", due - ended);
                    w.now = w.now.max(due);
                    if history % 8 == k {
                        w.look(true);
                        assert!(w.open.is_some(), "{what}");
                        break;
                    }
                    w.look(false);
                }
            }
        }
    }

    /// Two devices that make each other the default: a few moves a minute, not one at every look.
    #[test]
    fn two_defaults_do_not_play_ball() {
        let (t0, mut r) = (Instant::now(), Retry::default());
        let (mut now, mut opened, mut moves) = (t0, t0, 0);
        while now - t0 < Duration::from_secs(120) {
            now += Duration::from_millis(50);
            if r.may_move(opened, now) {
                r.opened();
                (opened, moves) = (now, moves + 1);
            }
        }
        assert!((3..=14).contains(&moves), "{moves} in two minutes");
    }

    #[test]
    fn the_waits_grow_and_start_again() {
        let (t0, mut r) = (Instant::now(), Retry::default());
        let mut waits = Vec::new();
        for _ in 0..7 {
            r.failed(t0);
            waits.push(r.at.unwrap().duration_since(t0).as_secs());
        }
        assert_eq!(waits, [1, 2, 4, 8, 15, 15, 15]);
        r.opened();
        r.died(t0, t0 + Duration::from_secs(1)); // it lived for a second: still in trouble
        assert_eq!(r.at.unwrap().duration_since(t0).as_secs(), 16);
        r.died(t0, t0 + Duration::from_secs(9));
        assert_eq!(r.at.unwrap().duration_since(t0).as_secs(), 10, "it had worked: one second again");
        // One that takes six seconds to say no has the engine for a small part of the time.
        r.took = Duration::from_secs(6);
        waits.clear();
        for _ in 0..5 {
            r.failed(t0);
            waits.push(r.at.unwrap().duration_since(t0).as_secs());
        }
        assert_eq!(waits, [12, 24, 48, 90, 90]);
    }
}
