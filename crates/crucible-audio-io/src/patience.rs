//! Waiting for a driver, but not for ever (2026-12-28).
//!
//! Opening a device, letting it go and listing them are calls into somebody else's driver, and a
//! driver whose hardware has gone, or whose service hangs, may never come back from one. Whoever
//! holds the engine waits for the answer, and with it the window, Stop and Save. So each such call
//! runs on a thread of its own and is waited for a few seconds at most. One that has not answered
//! by then is left to itself: nothing is asked of that driver again until its thread has come back.

// PLATFORM: portable: threads and a clock.

use crucible_diagnostics::{self as diag, Code, DawError};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long a driver gets. An ASIO driver loads its own program first, which takes longer.
pub(crate) const PATIENCE: Duration = Duration::from_secs(3);
pub(crate) const ASIO_PATIENCE: Duration = Duration::from_secs(5);

/// The threads nobody waits for any more, by what they were asked.
static LATE: Mutex<Vec<(String, JoinHandle<()>)>> = Mutex::new(Vec::new());

fn late() -> MutexGuard<'static, Vec<(String, JoinHandle<()>)>> {
    LATE.lock().unwrap_or_else(|p| p.into_inner())
}

/// For a driver's own thread, before each step that touches what others may have by now: an error once
/// nobody waits for it any more.
pub(crate) fn wanted(stop: &AtomicBool) -> Result<(), DawError> {
    match stop.load(Relaxed) {
        true => Err(DawError::new(Code::DriverHangs, "it answered when nobody waited for it any more")),
        false => Ok(()),
    }
}

/// An error at once while `who` still has not answered the last call.
pub(crate) fn may_ask(who: &str) -> Result<(), DawError> {
    match late().iter().any(|(w, t)| w == who && !t.is_finished()) {
        true => Err(DawError::new(Code::DriverHangs, format!("{who} has still not answered an earlier call, so it is left alone. Restart the computer if that does not end"))),
        false => Ok(()),
    }
}

/// `usual`, or twice that for one that was late before and did answer in the end.
fn limit(who: &str, usual: Duration) -> Duration {
    if late().iter().any(|(w, _)| w == who) { usual * 2 } else { usual }
}

fn give_up(who: &str, doing: &str, after: Duration, thread: JoinHandle<()>) -> DawError {
    let e = DawError::new(Code::DriverHangs, format!("{who} did not answer within {:.1} s when it was {doing}. Crucible goes on without it", after.as_secs_f64()));
    diag::warn(e.code, &e.message);
    late().push((who.to_string(), thread));
    e
}

/// The answer that `thread` sends. `None`: it ended without one.
pub(crate) fn answer<T>(who: &str, doing: &str, usual: Duration, from: &Receiver<T>, thread: JoinHandle<()>) -> Result<(Option<T>, JoinHandle<()>), DawError> {
    let limit = limit(who, usual);
    match from.recv_timeout(limit) {
        Ok(x) => Ok((Some(x), thread)),
        Err(RecvTimeoutError::Disconnected) => Ok((None, thread)),
        Err(RecvTimeoutError::Timeout) => Err(give_up(who, doing, limit, thread)),
    }
}

/// Wait for `thread` to end.
pub(crate) fn end_of(who: &str, usual: Duration, thread: JoinHandle<()>) -> Result<(), DawError> {
    let (t0, limit) = (Instant::now(), limit(who, usual));
    while !thread.is_finished() {
        if t0.elapsed() > limit {
            return Err(give_up(who, "let go", limit, thread));
        }
        thread.thread().unpark();
        std::thread::sleep(Duration::from_millis(1));
    }
    let _ = thread.join(); // it has ended: nothing to wait for
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// One that does not answer costs its time once, is not asked again while it is stuck, and is
    /// given longer from then on.
    #[test]
    fn a_driver_that_hangs_is_left_alone_until_it_comes_back() {
        let (who, short) = ("test driver", Duration::from_millis(40));
        let ((tx, rx), (free, held)) = (mpsc::channel::<u8>(), mpsc::channel::<()>());
        let t = std::thread::spawn(move || {
            let _ = held.recv();
            let _ = tx.send(1);
        });
        assert!(may_ask(who).is_ok());
        let t0 = Instant::now();
        let e = answer(who, "opened", short, &rx, t).unwrap_err();
        assert!(e.code == Code::DriverHangs && e.message.contains(who) && t0.elapsed() < Duration::from_secs(1), "{e}");
        assert_eq!(may_ask(who).unwrap_err().code, Code::DriverHangs);
        assert!(may_ask("another driver").is_ok());
        free.send(()).unwrap();
        while may_ask(who).is_err() {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!((limit(who, short), limit("another driver", short)), (2 * short, short), "a slow one gets longer");
        // One that just ends is no news.
        assert!(end_of(who, PATIENCE, std::thread::spawn(|| {})).is_ok());
    }
}
