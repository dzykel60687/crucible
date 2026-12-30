//! SEAM 1: MIDI devices.
//!
//! Everything that talks to the operating system's MIDI APIs lives in this crate: it lists the input
//! ports, opens them, and notices when one has come or gone.
//!
//! Design rule from docs/07-hardware-and-testing.md: the DAW records from every connected
//! input by default and never binds to a keyboard by name, because each of the three
//! machines has a different generic keyboard.

// PLATFORM: portable. midir wraps
//   Windows: WinMM (the classic Windows MIDI API). A "winrt" feature exists for Windows MIDI
//            Services; not enabled, revisit if a keyboard fails to appear.
//   macOS:   CoreMIDI
//   Linux:   ALSA sequencer, or JACK behind a feature.
// Windows-specific module: arrivals_windows.rs (a keyboard that was away for a moment).

use crucible_diagnostics::{Code, DawError};
use serde::Serialize;
use std::sync::{Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

#[cfg(windows)]
mod arrivals_windows;
#[cfg(feature = "stand-in")]
pub mod stand_in;

#[derive(Debug, Clone, Serialize)]
pub struct MidiReport {
    pub inputs: Vec<MidiPortReport>,
    /// Set when the MIDI system itself could not be opened. Starts with its code (E3001).
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MidiPortReport {
    pub name: String,
    /// Backend-specific port id. Not stable across machines; never stored in a project.
    pub id: String,
}

/// List every MIDI input port visible to this build.
pub fn enumerate_inputs() -> MidiReport {
    let input = match midir::MidiInput::new("Crucible device scan") {
        Ok(i) => i,
        Err(e) => {
            let err = DawError::new(Code::MidiUnavailable, e.to_string());
            return MidiReport { inputs: vec![], error: Some(err.to_string()) };
        }
    };
    let inputs = input
        .ports()
        .iter()
        .map(|p| MidiPortReport {
            name: input.port_name(p).unwrap_or_else(|e| format!("<unreadable name: {e}>")),
            id: p.id(),
        })
        .collect();
    MidiReport { inputs, error: None }
}

/// How often the port with this id has come or gone since the program first asked. When it has moved,
/// a connection made before is dead, though the port is there and nothing says so: nobody else tells
/// (midir's issue 35).
pub fn arrivals(id: &str) -> u64 {
    #[cfg(windows)]
    return arrivals_windows::of(id);
    #[cfg(not(windows))]
    {
        let _ = id; // PLATFORM: to do, see arrivals_windows.rs
        0
    }
}

/// A channel message (note, controller, pitch bend, pressure) as three bytes, the unused ones zero.
/// `None` for anything else: clock, active sensing, system-exclusive, and what a bad cable makes of a
/// message. Data bytes are 7 bits: whatever else is in them never reaches an instrument.
fn whole_message(bytes: &[u8]) -> Option<[u8; 3]> {
    let status = *bytes.first().filter(|s| (0x80..0xF0).contains(*s))?;
    let data = if matches!(status & 0xF0, 0xC0 | 0xD0) { 1 } else { 2 };
    let at = |i: usize| bytes.get(i).map(|b| b & 0x7F);
    match data {
        1 => Some([status, at(1)?, 0]),
        _ => Some([status, at(1)?, at(2)?]),
    }
}

/// One open MIDI input. Dropping it closes the port.
pub struct Connection {
    pub name: String,
    pub id: String,
    /// What closes the port when it goes.
    hold: Option<Box<dyn Send>>,
}

/// How long opening a port may take, and closing one. Closing a keyboard that was pulled out has been
/// seen to take 6.7 seconds (docs/12, M2), and whoever holds the engine waits.
const OPENING: Duration = Duration::from_secs(2);
const CLOSING: Duration = Duration::from_millis(300);

/// Ports whose driver has not come back from a call yet.
static BUSY: Mutex<Vec<(String, JoinHandle<()>)>> = Mutex::new(Vec::new());

fn left_alone(id: &str, thread: JoinHandle<()>) {
    BUSY.lock().unwrap_or_else(|p| p.into_inner()).push((id.to_string(), thread));
}

impl Drop for Connection {
    fn drop(&mut self) {
        let (Some(hold), (tx, rx)) = (self.hold.take(), mpsc::channel::<()>()) else { return };
        let thread = std::thread::spawn(move || {
            drop(hold);
            drop(tx);
        });
        if rx.recv_timeout(CLOSING) == Err(mpsc::RecvTimeoutError::Timeout) {
            left_alone(&self.id, thread);
        }
    }
}

/// Open the input with this port id. `on` gets each channel message (`whole_message`) on the MIDI
/// system's own thread, so it must be quick and must not block.
///
/// On Windows (WinMM) a port can be open in one program at a time: while another program holds
/// the keyboard this fails with E3002, and while Crucible holds it the other program's would.
pub fn connect(id: &str, on: impl FnMut([u8; 3]) + Send + 'static) -> Result<Connection, DawError> {
    let still = |what: &str| DawError::new(Code::MidiPortBusy, format!("the driver of the MIDI input with id {id} {what}. Unplug the keyboard and plug it in again"));
    {
        let mut busy = BUSY.lock().unwrap_or_else(|p| p.into_inner());
        busy.retain(|(_, t)| !t.is_finished());
        if busy.iter().any(|(b, _)| b == id) {
            return Err(still("has not answered yet"));
        }
    }
    let (tx, rx) = mpsc::channel();
    let port = id.to_string();
    // If nobody waits any more, the connection comes back out of `send` and is closed right here.
    let thread = std::thread::spawn(move || drop(tx.send(open(&port, on))));
    rx.recv_timeout(OPENING).unwrap_or_else(|_| {
        left_alone(id, thread);
        Err(still("did not answer"))
    })
}

fn open(id: &str, mut on: impl FnMut([u8; 3]) + Send + 'static) -> Result<Connection, DawError> {
    let mut input = midir::MidiInput::new("Crucible").map_err(|e| DawError::new(Code::MidiUnavailable, e.to_string()))?;
    input.ignore(midir::Ignore::All);
    let port = input.find_port_by_id(id).ok_or_else(|| DawError::new(Code::MidiPortBusy, format!("the MIDI input with id {id} is no longer there")))?;
    let name = input.port_name(&port).unwrap_or_else(|_| id.to_string());
    let conn = input
        .connect(
            &port,
            "crucible-in",
            move |_stamp, bytes, _| {
                if let Some(m) = whole_message(bytes) {
                    on(m);
                }
            },
            (),
        )
        .map_err(|e| DawError::new(Code::MidiPortBusy, format!("{name}: {e}")))?;
    Ok(Connection { name, id: id.to_string(), hold: Some(Box::new(conn)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_channel_messages_get_through() {
        assert_eq!(whole_message(&[0x90, 60, 100]), Some([0x90, 60, 100]));
        assert_eq!(whole_message(&[0x9F, 200, 255]), Some([0x9F, 72, 127]), "seven bits each");
        assert_eq!((whole_message(&[0xC3, 5]), whole_message(&[0xD3, 200])), (Some([0xC3, 5, 0]), Some([0xD3, 72, 0])));
        for bad in [&[][..], &[0x90], &[0x90, 60], &[60, 100], &[0xF8], &[0xF0, 1, 2], &[0xFE], &[0xC0]] {
            assert_eq!(whole_message(bad), None, "{bad:?}");
        }
    }

    /// Windows takes the registration, and counts nothing for a device that is not there.
    #[test]
    fn a_device_that_never_came_has_no_arrivals() {
        assert_eq!(arrivals(r"\\?\nothing#like#this"), 0);
    }

    /// A port whose driver hangs on closing costs a moment, and is left alone until it is back.
    #[test]
    fn a_port_that_will_not_close_holds_nobody_up() {
        struct Slow;
        impl Drop for Slow {
            fn drop(&mut self) {
                std::thread::sleep(Duration::from_millis(900));
            }
        }
        let t0 = std::time::Instant::now();
        drop(Connection { name: "Slow".into(), id: "slow".into(), hold: Some(Box::new(Slow)) });
        assert!(t0.elapsed() < Duration::from_millis(800), "{:?}", t0.elapsed());
        assert!(connect("slow", |_| {}).err().unwrap().message.contains("not answered"));
        drop(Connection { name: "Quick".into(), id: "quick".into(), hold: Some(Box::new(0u8)) });
        assert!(!connect("quick", |_| {}).err().unwrap().message.contains("not answered"));
    }
}
