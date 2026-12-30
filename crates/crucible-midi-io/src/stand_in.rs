//! Keyboards that are not there, for the engine's tests (2026-12-28). They are plugged in and pulled
//! out, vanish and come back under the same id without a word (a loose cable, a hub, the computer
//! asleep), are held by another program, and send whatever bytes a test makes up. What they send goes
//! through the same `whole_message` as a real keyboard's. Built only with the `stand-in` feature, so
//! that no test opens the machine's own keyboards.

// PLATFORM: portable: plain memory.

use crate::{Connection, MidiPortReport, MidiReport, whole_message};
use crucible_diagnostics::{Code, DawError};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Heard = Box<dyn FnMut([u8; 3]) + Send>;

#[derive(Default)]
struct Port {
    id: String,
    name: String,
    /// Another program has it.
    held: bool,
    /// Whoever opened it. The keyboard's own end: replaced when it comes back, so an old connection
    /// hears nothing from then on, as with a real one.
    line: Arc<Mutex<Option<Heard>>>,
}

thread_local! {
    static PORTS: RefCell<Vec<Port>> = const { RefCell::new(Vec::new()) };
    /// How often each id came or went, also while it is not there.
    static WENT: RefCell<HashMap<String, u64>> = RefCell::default();
}

fn went(id: &str) {
    WENT.with_borrow_mut(|all| *all.entry(id.into()).or_default() += 1);
}

fn with<R>(id: &str, f: impl FnOnce(&mut Port) -> R) -> Option<R> {
    PORTS.with_borrow_mut(|all| all.iter_mut().find(|p| p.id == id).map(f))
}

/// A keyboard is plugged in, or this one again.
pub fn plug(id: &str, name: &str) {
    went(id);
    PORTS.with_borrow_mut(|all| {
        all.retain(|p| p.id != id);
        all.push(Port { id: id.into(), name: name.into(), ..Port::default() });
    });
}

pub fn unplug(id: &str) {
    went(id);
    PORTS.with_borrow_mut(|all| all.retain(|p| p.id != id));
}

/// It was away for less time than anybody looks, and has the same id.
pub fn drop_out(id: &str) {
    if with(id, |p| p.line = Arc::default()).is_some() {
        went(id);
        went(id);
    }
}

/// Another program opens the port, or lets go of it.
pub fn hold(id: &str, held: bool) {
    with(id, |p| p.held = held);
}

/// The keyboard sends these bytes.
pub fn send(id: &str, bytes: &[u8]) {
    if let (Some(line), Some(m)) = (with(id, |p| p.line.clone()), whole_message(bytes))
        && let Some(on) = &mut *line.lock().unwrap_or_else(|p| p.into_inner())
    {
        on(m);
    }
}

pub fn enumerate_inputs() -> MidiReport {
    MidiReport { inputs: PORTS.with_borrow(|all| all.iter().map(|p| MidiPortReport { name: p.name.clone(), id: p.id.clone() }).collect()), error: None }
}

pub fn arrivals(id: &str) -> u64 {
    WENT.with_borrow(|all| all.get(id).copied().unwrap_or(0))
}

/// The same line, let go when the connection is.
struct Open(Arc<Mutex<Option<Heard>>>);

impl Drop for Open {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

pub fn connect(id: &str, on: impl FnMut([u8; 3]) + Send + 'static) -> Result<Connection, DawError> {
    with(id, |p| {
        let mut line = p.line.lock().unwrap_or_else(|p| p.into_inner());
        if p.held || line.is_some() {
            return Err(DawError::new(Code::MidiPortBusy, format!("{}: another program has it", p.name)));
        }
        *line = Some(Box::new(on));
        Ok(Connection { name: p.name.clone(), id: id.into(), hold: Some(Box::new(Open(p.line.clone()))) })
    })
    .unwrap_or_else(|| Err(DawError::new(Code::MidiPortBusy, format!("the MIDI input with id {id} is no longer there"))))
}
