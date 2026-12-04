//! The mixing crew (review D12): a few threads that share out one block's work, so a song with
//! many tracks is mixed on several processor cores instead of one.
//!
//! Whoever mixes (playback's feeder, an export) owns a crew and calls [`Crew::run`] once per
//! block with a number of jobs and a function that does job `k`. The caller and the hands each
//! take the next job not yet taken until none is left; the caller then waits for the hands to
//! finish theirs. Jobs must not touch each other's data; which thread does which job never
//! changes a result, so the mix is the same samples with or without a crew.
//!
//! Nothing here allocates once the crew exists: a round is a handful of atomic operations and
//! one wake-up per hand. A hand that finds nothing to do spins for a few tens of microseconds
//! (the feeder mixes blocks back to back), then sleeps until woken.
//!
//! The device's own callback never has a crew: it must not wait for another thread (the
//! real-time rule), so instruments played live are still mixed on its one thread.
//!
//! Portability: no OS code. Thread priority comes through `crucible-audio-io`'s seam.

use crucible_audio_io as io;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize};

/// One round's work, on the caller's stack for as long as the round lasts.
struct Job<'a> {
    work: &'a (dyn Fn(usize) + Sync),
}

struct Shared {
    /// The round under way: `round << 32 | next job << 16 | jobs`. One word, so "is there a job
    /// left, and in which round" is decided in a single step: a hand that fell behind can never
    /// take a job number from one round and do it in the next.
    gate: AtomicU64,
    /// The work of the round in `gate`. Stored before the gate opens; read only by a thread
    /// that has just taken a job, and a taken job keeps the caller, and so the `Job`, in place.
    job: AtomicPtr<Job<'static>>,
    done: AtomicUsize,
    /// A job panicked on a hand.
    failed: AtomicBool,
    quit: AtomicBool,
}

impl Shared {
    /// Take the next job of the round under way, if one is left.
    fn claim(&self) -> Option<usize> {
        let mut v = self.gate.load(Acquire);
        loop {
            let (next, jobs) = ((v >> 16) & 0xFFFF, v & 0xFFFF);
            if next >= jobs {
                return None;
            }
            match self.gate.compare_exchange_weak(v, v + (1 << 16), AcqRel, Acquire) {
                Ok(_) => return Some(next as usize),
                Err(now) => v = now,
            }
        }
    }
}

pub(crate) struct Crew {
    sh: Arc<Shared>,
    hands: Vec<std::thread::JoinHandle<()>>,
}

/// A set number of hands instead of what the machine suggests; `usize::MAX`: not set. Tests and
/// the budget run use it to compare one thread with several.
static FORCED: AtomicUsize = AtomicUsize::new(usize::MAX);

/// How many hands a crew gets on this machine: the processors, less one for the device's
/// callback and one for the window, and never more than seven (eight threads with the caller).
pub(crate) fn hands() -> usize {
    match FORCED.load(Relaxed) {
        usize::MAX => std::thread::available_parallelism().map_or(1, |n| n.get()).saturating_sub(2).min(7),
        forced => forced,
    }
}

#[cfg(test)]
pub(crate) fn force(hands: usize) {
    FORCED.store(hands, Relaxed);
}

impl Crew {
    /// A crew of `hands` threads besides the caller, or none if that is zero or a thread cannot
    /// be started. `pro_audio`: the hands run at audio priority, for playback.
    pub(crate) fn new(hands: usize, pro_audio: bool) -> Option<Crew> {
        if hands == 0 {
            return None;
        }
        let sh = Arc::new(Shared { gate: AtomicU64::new(0), job: AtomicPtr::new(std::ptr::null_mut()), done: AtomicUsize::new(0), failed: AtomicBool::new(false), quit: AtomicBool::new(false) });
        let mut crew = Crew { sh, hands: Vec::with_capacity(hands) };
        for k in 0..hands {
            let sh = crew.sh.clone();
            match std::thread::Builder::new().name(format!("crucible mixing {}", k + 1)).spawn(move || hand(&sh, pro_audio)) {
                Ok(h) => crew.hands.push(h),
                Err(_) => break, // fewer hands, or none: the caller does the rest itself
            }
        }
        (!crew.hands.is_empty()).then_some(crew)
    }

    /// How many threads besides the caller.
    pub(crate) fn size(&self) -> usize {
        self.hands.len()
    }

    /// Do jobs `0..jobs` with `work`, shared out between the crew and this thread, and run
    /// `meanwhile` on this thread while the hands have started. Returns when everything is done.
    /// `false`: a job panicked on a hand (the panic is in the log); what it was working on is
    /// not to be trusted.
    pub(crate) fn run(&self, jobs: usize, work: &(dyn Fn(usize) + Sync), meanwhile: impl FnOnce()) -> bool {
        debug_assert!(jobs < 0xFFFF);
        let sh = &*self.sh;
        let job = Job { work };
        sh.done.store(0, Relaxed);
        // The lifetime is erased for the pointer's sake. It is only followed by a thread that
        // has taken a job of this round, and this function does not return before every job
        // taken is done: see the wait below, which also runs if this thread's own work panics.
        sh.job.store((&raw const job).cast_mut().cast(), Release);
        let round = (sh.gate.load(Relaxed) >> 32).wrapping_add(1) & 0xFFFF_FFFF;
        sh.gate.store(round << 32 | jobs as u64, Release);
        // Only as many hands as there are jobs beyond the caller's own: the rest sleep on.
        for h in self.hands.iter().take(jobs.saturating_sub(1)) {
            h.thread().unpark();
        }
        let mine = catch_unwind(AssertUnwindSafe(|| {
            meanwhile();
            while let Some(k) = sh.claim() {
                let result = catch_unwind(AssertUnwindSafe(|| work(k)));
                sh.done.fetch_add(1, Release);
                if let Err(payload) = result {
                    resume_unwind(payload);
                }
            }
        }));
        // A panic here leaves jobs untaken: close the round, then wait for those under way.
        let taken = if mine.is_err() {
            let v = sh.gate.swap(round << 32, AcqRel);
            (((v >> 16) & 0xFFFF).min(v & 0xFFFF)) as usize
        } else {
            jobs
        };
        let mut spins = 0u32;
        while sh.done.load(Acquire) < taken {
            if spins < 20_000 {
                spins += 1;
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        }
        if let Err(payload) = mine {
            resume_unwind(payload);
        }
        !sh.failed.swap(false, AcqRel)
    }
}

impl Drop for Crew {
    fn drop(&mut self) {
        self.sh.quit.store(true, Release);
        for h in self.hands.drain(..) {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

/// One hand: take jobs while there are any, then wait for the next round.
fn hand(sh: &Shared, pro_audio: bool) {
    let _priority = pro_audio.then(io::AudioPriority::join);
    // The same arithmetic as the thread it works for (review D4), or a track's samples would
    // depend on which thread happened to mix it.
    let _no_denormals = crucible_dsp::denormal::NoDenormals::new();
    let mut seen = 0u64;
    loop {
        while let Some(k) = sh.claim() {
            // SAFETY: a job of the round under way was just taken, so `Crew::run` is still
            // inside that round, waiting for this job among others: the `Job` it points at is
            // alive, and was stored before the round's gate opened.
            let job = unsafe { &*sh.job.load(Acquire) };
            if catch_unwind(AssertUnwindSafe(|| (job.work)(k))).is_err() {
                sh.failed.store(true, Release);
            }
            sh.done.fetch_add(1, Release);
        }
        let mut spins = 0u32;
        loop {
            if sh.quit.load(Acquire) {
                return;
            }
            let round = sh.gate.load(Acquire) >> 32;
            if round != seen {
                seen = round;
                break;
            }
            if spins < 2_000 {
                spins += 1;
                std::hint::spin_loop();
            } else {
                std::thread::park_timeout(std::time::Duration::from_millis(200));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    /// Every job is done exactly once, whoever does it, round after round; the caller's own
    /// part runs too; and a round costs no allocation.
    #[test]
    fn every_job_is_done_exactly_once() {
        let crew = Crew::new(3, false).expect("three threads");
        let counts: Vec<AtomicU32> = (0..97).map(|_| AtomicU32::new(0)).collect();
        let aside = AtomicU32::new(0);
        for round in 0..2_000usize {
            let jobs = round % counts.len();
            let ok = crew.run(
                jobs,
                &|k| {
                    counts[k].fetch_add(1, Relaxed);
                },
                || {
                    aside.fetch_add(1, Relaxed);
                },
            );
            assert!(ok);
        }
        for (k, c) in counts.iter().enumerate() {
            // Job k exists in every round with more than k jobs.
            let rounds = (0..2_000usize).filter(|r| r % counts.len() > k).count() as u32;
            assert_eq!(c.load(Relaxed), rounds, "job {k}");
        }
        assert_eq!(aside.load(Relaxed), 2_000);
        let n = crate::alloc_count::during(|| {
            for _ in 0..50 {
                crew.run(
                    16,
                    &|k| {
                        counts[k].fetch_add(1, Relaxed);
                    },
                    || (),
                );
            }
        });
        assert_eq!(n, 0, "a round allocated on the calling thread");
    }

    /// A job that panics on a hand does not hang the caller: the round ends and says so.
    #[test]
    fn a_panic_on_a_hand_is_reported_not_waited_for_forever() {
        let crew = Crew::new(2, false).expect("two threads");
        let me = std::thread::current().id();
        let mut failed = false;
        for _ in 0..20 {
            // Only a hand panics: the caller's own panics pass through, as they always did. The
            // caller is kept busy for a moment first, so the hands get to the jobs before it.
            let ok = crew.run(8, &|k| assert!(k != 5 || std::thread::current().id() == me, "meant to fail (a test of the crew)"), || std::thread::sleep(std::time::Duration::from_millis(5)));
            failed |= !ok;
        }
        assert!(failed, "in 20 rounds a hand never took job 5");
        assert!(crew.run(8, &|_| (), || ()), "and the crew works on afterwards");
    }
}
