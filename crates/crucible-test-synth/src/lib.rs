//! "Crucible Test Tone": a minimal VST3 instrument, used only by tests.
//!
//! The dev machine has no plugins and none may be downloaded without a yes (CLAUDE.md, install
//! rule), so plugin hosting had nothing to load. This is that something: a real VST3 module that
//! goes through the same loader, the same COM calls and the same editor window as any other.
//!
//! What it does, so tests can predict its output exactly:
//! - One sine per held key, at the key's pitch, `velocity / 127 * 0.25 * level` loud, no envelope.
//! - Parameter 0 "Level" (0 to 1, default 1) is the first 8 bytes of its saved state.
//! - Parameter 2 "Program" chooses one of three names (`PROGRAMS`), as the sound library of a real
//!   instrument would; it changes nothing in the sound. It is the ninth byte of the state. The
//!   host is told when it changes, except for the last one: some plugins never say.
//! - Parameter 1 "Sustain" is what MIDI controller 64 maps to (VST3 has no controller events;
//!   a host that sends only notes leaves the sustain pedal dead: `12-known-daw-problems.md` P10).
//!   While it is on, released keys keep sounding.
//! - The bottom octave rings on after its keys are released, like a piano with the pedal down:
//!   keys 1 to 11 fall 60 dB in five seconds (`RING_SECONDS`), key 0 never stops. For the tests
//!   of what an export does with an instrument that is still sounding at the song's end.
//! - Keys 125 and 126 say what the host has told it about the song, as steady levels: 126 the
//!   tempo / 1000 on the left and the quarter note at the block's start / 1000 on the right; 125 the
//!   beats in a bar / 32 on the left, and 0.5 on the right while the host says the song runs.
//! - Key 124 breaks it: every block fails while it is down.
//! - "Crucible Test Tone Mono" (`NAME_MONO`) is the same with one output channel.
//! - An editor: one label in a child window (Windows only).
//! - It goes wrong on request, in about every way a plugin can: `faults.rs`.
//!
//! It shares its author's reading of the VST3 rules with the host it tests, so it proves the
//! plumbing, not compatibility with other people's plugins. That takes real plugins.
//!
//! Portability: the audio and COM parts are portable. The editor window is in
//! `platform_windows.rs`; elsewhere the plugin has no editor.

#![allow(non_snake_case, non_upper_case_globals, unsafe_op_in_unsafe_fn, clippy::missing_safety_doc)]

mod faults;
#[cfg(not(windows))]
mod platform_other;
#[cfg(windows)]
mod platform_windows;

pub use faults::{bundle_with, violations};
#[cfg(not(windows))]
pub use platform_other::*;
#[cfg(windows)]
pub use platform_windows::{OffScreen, click_x, corner, destroy, inside, off_screen, on_each_tick, plain_window, press, pull, pump, title, windows_of};

use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use vst3::{Class, ComPtr, ComRef, ComWrapper, Steinberg::Vst::*, Steinberg::*, uid};

pub const NAME: &str = "Crucible Test Tone";
pub const NAME_MONO: &str = "Crucible Test Tone Mono";
pub const VENDOR: &str = "Crucible";
/// The bundle's folder name.
pub const BUNDLE: &str = "Crucible Test Tone.vst3";
pub const PARAM_LEVEL: u32 = 0;
pub const PARAM_SUSTAIN: u32 = 1;
pub const PARAM_PROGRAM: u32 = 2;
pub const PROGRAMS: [&str; 3] = ["Soft Piano", "Glass Bells", "Quiet Strings"];
/// How long a released key of the bottom octave (1 to 11) takes to fall 60 dB.
pub const RING_SECONDS: f64 = 5.0;

const PROCESSOR_CID: TUID = uid(0x43727563, 0x69626C65, 0x54657374, 0x546F6E65);
const MONO_CID: TUID = uid(0x43727563, 0x69626C65, 0x54657374, 0x4D6F6E6F);
const CONTROLLER_CID: TUID = uid(0x43727563, 0x69626C65, 0x54657374, 0x4374726C);
/// The effect that comes first in a file with the `second` fault.
const EFFECT_CID: TUID = uid(0x43727563, 0x69626C65, 0x54657374, 0x45666663);
pub const EFFECT_NAME: &str = "Crucible Test Effect";

/// Lay the built plugin out as a VST3 bundle under `dir` and return the bundle's path.
/// The plugin's file is looked for beside the running program, where cargo puts it.
pub fn bundle_into(dir: &Path) -> std::io::Result<PathBuf> {
    let file = format!("{}crucible_test_synth{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    let here = std::env::current_exe()?.parent().map(Path::to_path_buf).unwrap_or_default();
    // Cargo keeps each package's output in a folder of its own: beside the program (a plain
    // build), in `deps` (older cargo), or in `build/crucible-test-synth/<hash>/out` next to the
    // running test's `build/<package>/<hash>/out`. Several builds can be lying about; the
    // newest is the one this run was built with.
    let mut places = vec![here.join(&file), here.join("deps").join(&file), here.join("..").join(&file)];
    for builds in [here.join("../../../crucible-test-synth"), here.join("build/crucible-test-synth")] {
        places.extend(std::fs::read_dir(builds).into_iter().flatten().flatten().map(|d| d.path().join("out").join(&file)));
    }
    let modified = |p: &PathBuf| p.metadata().and_then(|m| m.modified()).ok();
    let built = places.iter().filter(|p| p.is_file()).max_by_key(|p| modified(p)).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, format!("the test plugin is not built: looked for {}", places.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")))
    })?;
    let to = binary_in(&dir.join(BUNDLE));
    std::fs::create_dir_all(to.parent().unwrap_or(dir))?;
    std::fs::copy(built, to)?;
    Ok(dir.join(BUNDLE))
}

/// The plugin's own file inside its bundle.
pub fn binary_in(bundle: &Path) -> PathBuf {
    // PLATFORM: the folder inside a bundle that holds the binary, per the VST3 bundle format.
    let (arch, ext) = if cfg!(windows) {
        ("x86_64-win", "vst3")
    } else if cfg!(target_os = "macos") {
        ("MacOS", "")
    } else {
        ("x86_64-linux", "so")
    };
    let name = if ext.is_empty() { NAME.to_string() } else { format!("{NAME}.{ext}") };
    bundle.join("Contents").join(arch).join(name)
}

/// The file this code was loaded from: the plugin's own, when it runs as a plugin.
fn own_file() -> Option<PathBuf> {
    #[cfg(windows)]
    return platform_windows::own_file();
    #[cfg(not(windows))]
    None
}

fn copy_cstring(src: &str, dst: &mut [c_char]) {
    dst.fill(0);
    for (s, d) in src.bytes().zip(dst.iter_mut().rev().skip(1).rev()) {
        *d = s as c_char;
    }
}

fn copy_wstring(src: &str, dst: &mut [TChar]) {
    dst.fill(0);
    for (s, d) in src.encode_utf16().zip(dst.iter_mut().rev().skip(1).rev()) {
        *d = s as TChar;
    }
}

/// Which program a parameter value stands for.
fn program_at(value: f64) -> usize {
    ((value * 2.0).round() as usize).min(PROGRAMS.len() - 1)
}

/// Read or write the state: the level, then the program. One that makes no sense is refused and leaves
/// both alone, as an instrument does that is older than its settings or lacks its sounds; a state
/// from before there were programs has the first one.
unsafe fn read_state(stream: *mut IBStream) -> Option<(f64, f64)> {
    let s = ComRef::from_raw(stream)?;
    let (mut bytes, mut got) = ([0u8; 9], 0i32);
    let _ = s.read(bytes.as_mut_ptr().cast(), 9, &mut got);
    let level = f64::from_le_bytes(bytes[..8].try_into().ok()?);
    // Settings that were asked to be large must come back whole. (Those from before it was asked are small.)
    if let Some(n) = faults::number("state") {
        let (mut chunk, mut more, mut all) = (vec![0u8; 65_536], 0i32, 0usize);
        while s.read(chunk.as_mut_ptr().cast(), 65_536, &mut more) == kResultOk && more > 0 {
            all += more as usize;
        }
        if all != 0 && all != n {
            return None;
        }
    }
    (got >= 8 && (0.0..=1.0).contains(&level)).then(|| (level, if got == 9 { f64::from(bytes[8]) / 2.0 } else { 0.0 }))
}

unsafe fn write_state(stream: *mut IBStream, level: f64, program: f64) -> tresult {
    let Some(s) = ComRef::from_raw(stream) else { return kInvalidArgument };
    let (mut bytes, mut put) = ([0u8; 9], 0i32);
    bytes[..8].copy_from_slice(&level.to_le_bytes());
    bytes[8] = program_at(program) as u8;
    let result = s.write(bytes.as_mut_ptr().cast(), 9, &mut put);
    let mut left = faults::number("state").unwrap_or(0);
    let mut chunk = vec![7u8; left.min(65_536)];
    while left > 0 {
        let n = left.min(chunk.len());
        let more = s.write(chunk.as_mut_ptr().cast(), n as i32, &mut put);
        if more != kResultOk && !faults::has("deaf") {
            return more;
        }
        left -= n;
    }
    result
}

// ---------------------------------------------------------------- the sound

struct Voices {
    rate: f64,
    level: f64,
    program: f64,
    sustain: bool,
    /// Per key: loudness while the key is down (0 = silent), whether the pedal alone holds it,
    /// and where its sine is.
    gain: [f32; 128],
    pedal_held: [bool; 128],
    /// Released and ringing on (the bottom octave only).
    ringing: [bool; 128],
    phase: [f64; 128],
    /// What keys 125 and 126 say, left and right.
    told: [(f32, f32); 2],
}

impl Voices {
    fn note(&mut self, pitch: i16, velocity: f32) {
        let Some(k) = usize::try_from(pitch).ok().filter(|k| *k < 128) else { return };
        if velocity > 0.0 {
            (self.gain[k], self.pedal_held[k], self.ringing[k], self.phase[k]) = (velocity * 0.25, false, false, 0.0);
        } else if k < 12 {
            self.ringing[k] = self.gain[k] > 0.0;
        } else if self.sustain {
            self.pedal_held[k] = self.gain[k] > 0.0;
        } else {
            self.gain[k] = 0.0;
        }
    }

    fn pedal(&mut self, down: bool) {
        self.sustain = down;
        if !down {
            for k in 0..128 {
                if std::mem::take(&mut self.pedal_held[k]) {
                    self.gain[k] = 0.0;
                }
            }
        }
    }

    fn render(&mut self, l: &mut [f32], r: &mut [f32]) {
        for k in 0..128 {
            if self.gain[k] == 0.0 {
                continue;
            }
            if let 125 | 126 = k {
                l.iter_mut().for_each(|a| *a += self.told[k - 125].0);
                r.iter_mut().for_each(|b| *b += self.told[k - 125].1);
                continue;
            }
            let step = 440.0 * 2f64.powf((k as f64 - 69.0) / 12.0) / self.rate;
            // A ringing key falls by the same factor every sample; key 0 holds for ever.
            let fall = if self.ringing[k] && k > 0 { 10f64.powf(-3.0 / (RING_SECONDS * self.rate)) } else { 1.0 };
            let mut g = f64::from(self.gain[k]);
            for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                let s = (g * self.level * (self.phase[k] * std::f64::consts::TAU).sin()) as f32;
                *a += s;
                *b += s;
                self.phase[k] = (self.phase[k] + step).fract();
                g *= fall;
            }
            if fall < 1.0 {
                self.gain[k] = if g < 1.0e-7 { 0.0 } else { g as f32 };
                self.ringing[k] = self.gain[k] > 0.0;
            }
        }
    }
}

struct Processor {
    v: RefCell<Voices>,
    mono: bool,
}

impl Processor {
    fn new(mono: bool) -> Processor {
        Processor { mono, v: RefCell::new(Voices { rate: 48_000.0, level: 1.0, program: 0.0, sustain: false, gain: [0.0; 128], pedal_held: [false; 128], ringing: [false; 128], phase: [0.0; 128], told: [(0.0, 0.0); 2] }) }
    }
    fn arrangement(&self) -> SpeakerArrangement {
        if self.mono { SpeakerArr::kMono } else { SpeakerArr::kStereo }
    }
}

impl Class for Processor {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl IPluginBaseTrait for Processor {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        faults::started();
        faults::by(self, "initialize").unwrap_or(kResultOk)
    }
    unsafe fn terminate(&self) -> tresult {
        faults::by(self, "terminate").unwrap_or(kResultOk)
    }
}

impl IComponentTrait for Processor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        *class_id = CONTROLLER_CID;
        kResultOk
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        let audio_out = media == MediaTypes_::kAudio as MediaType && dir == BusDirections_::kOutput as BusDirection;
        let event_in = media == MediaTypes_::kEvent as MediaType && dir == BusDirections_::kInput as BusDirection;
        if audio_out { faults::number("out").map_or(1, |n| n as i32 / 2) } else { i32::from(event_in) }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if index < 0 || index >= self.getBusCount(media, dir) {
            return kInvalidArgument;
        }
        let bus = &mut *bus;
        let audio = media == MediaTypes_::kAudio as MediaType;
        bus.mediaType = media;
        bus.direction = dir;
        bus.channelCount = if !audio { 16 } else if self.mono { 1 } else { 2 };
        copy_wstring(if audio { "Output" } else { "MIDI In" }, &mut bus.name);
        bus.busType = BusTypes_::kMain as BusType;
        bus.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
        if index > 0 {
            (bus.busType, bus.flags) = (BusTypes_::kAux as BusType, 0);
        } else if faults::has("dormant") {
            bus.flags = 0;
        }
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _in: *mut RoutingInfo, _out: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _media: MediaType, _dir: BusDirection, _index: i32, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, state: TBool) -> tresult {
        if state != 0 && faults::has("latency") {
            faults::call_host(RestartFlags_::kLatencyChanged);
        }
        faults::by(self, if state != 0 { "active" } else { "inactive" }).unwrap_or(kResultOk)
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        if let Some(r) = faults::by(self, "setState") {
            return r;
        }
        if let Some((level, program)) = read_state(state) {
            let v = &mut *self.v.borrow_mut();
            (v.level, v.program) = (level, program);
            return kResultOk;
        }
        kResultFalse
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        if let Some(r) = faults::by(self, "getState") {
            return r;
        }
        let v = self.v.borrow();
        write_state(state, v.level, v.program)
    }
}

impl IAudioProcessorTrait for Processor {
    unsafe fn setBusArrangements(&self, _inputs: *mut SpeakerArrangement, num_ins: i32, outputs: *mut SpeakerArrangement, num_outs: i32) -> tresult {
        if num_ins == 0 && num_outs == 1 && *outputs == self.arrangement() { kResultTrue } else { kResultFalse }
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if dir == BusDirections_::kOutput as BusDirection && index == 0 {
            *arr = self.arrangement();
            kResultOk
        } else {
            kInvalidArgument
        }
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 { kResultOk } else { kResultFalse }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        self.v.borrow_mut().rate = (*setup).sampleRate;
        faults::by(self, "setup").unwrap_or(kResultOk)
    }
    unsafe fn setProcessing(&self, state: TBool) -> tresult {
        if state != 0 { faults::by(self, "processing").unwrap_or(kResultOk) } else { kResultOk }
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        if faults::has("storm") {
            faults::call_host(RestartFlags_::kParamValuesChanged);
        }
        if let Some(r) = faults::by(self, "process") {
            return r;
        }
        let data = &*data;
        let mut v = self.v.borrow_mut();
        // Parameters first: the last point of each queue is the value from now on.
        if let Some(changes) = ComRef::from_raw(data.inputParameterChanges) {
            for i in 0..changes.getParameterCount() {
                let Some(q) = ComRef::from_raw(changes.getParameterData(i)) else { continue };
                let (mut offset, mut value) = (0, 0.0);
                if q.getPointCount() < 1 || q.getPoint(q.getPointCount() - 1, &mut offset, &mut value) != kResultOk {
                    continue;
                }
                match q.getParameterId() {
                    PARAM_LEVEL => v.level = value.clamp(0.0, 1.0),
                    PARAM_SUSTAIN => v.pedal(value >= 0.5),
                    PARAM_PROGRAM => v.program = value,
                    _ => {}
                }
            }
        }
        if let Some(c) = data.processContext.as_ref() {
            let runs = c.state & ProcessContext_::StatesAndFlags_::kPlaying as u32 != 0;
            v.told = [(c.timeSigNumerator as f32 / 32.0, if runs { 0.5 } else { 0.0 }), (c.tempo as f32 / 1000.0, c.projectTimeMusic as f32 / 1000.0)];
        }
        let n = data.numSamples.max(0) as usize;
        let channels = if self.mono { 1 } else { 2 };
        let mut spare;
        let out = if data.numOutputs >= 1 && !data.outputs.is_null() && (*data.outputs).numChannels >= channels && n > 0 {
            let ch = std::slice::from_raw_parts((*data.outputs).__field0.channelBuffers32, channels as usize);
            // One output: the right side is made as well, and goes nowhere.
            spare = if self.mono { vec![0.0; n] } else { Vec::new() };
            ch.iter().all(|c| !c.is_null()).then(|| (std::slice::from_raw_parts_mut(ch[0], n), if self.mono { &mut spare[..] } else { std::slice::from_raw_parts_mut(ch[1], n) }))
        } else {
            None
        };
        let Some((l, r)) = out else {
            // A call with no audio (a parameter flush): notes still count.
            if let Some(events) = ComRef::from_raw(data.inputEvents) {
                for i in 0..events.getEventCount() {
                    let mut e: Event = std::mem::zeroed();
                    if events.getEvent(i, &mut e) == kResultOk {
                        apply(&mut v, &e);
                    }
                }
            }
            return kResultOk;
        };
        l.fill(0.0);
        r.fill(0.0);
        // Render up to each event's sample, then apply it: notes start on the sample they ask for.
        let mut at = 0usize;
        if let Some(events) = ComRef::from_raw(data.inputEvents) {
            for i in 0..events.getEventCount() {
                let mut e: Event = std::mem::zeroed();
                if events.getEvent(i, &mut e) != kResultOk {
                    continue;
                }
                let to = (e.sampleOffset.max(0) as usize).clamp(at, n);
                v.render(&mut l[at..to], &mut r[at..to]);
                at = to;
                apply(&mut v, &e);
            }
        }
        v.render(&mut l[at..], &mut r[at..]);
        if let Some(bad) = faults::bad_sample() {
            l.fill(bad);
            r.fill(bad);
        }
        if v.gain[124] > 0.0 { kResultFalse } else { kResultOk }
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

unsafe fn apply(v: &mut Voices, e: &Event) {
    if e.r#type == Event_::EventTypes_::kNoteOnEvent as u16 {
        v.note(e.__field0.noteOn.pitch, e.__field0.noteOn.velocity);
    } else if e.r#type == Event_::EventTypes_::kNoteOffEvent as u16 {
        v.note(e.__field0.noteOff.pitch, 0.0);
    }
}

// ---------------------------------------------------------------- the controller

struct Controller {
    level: Cell<f64>,
    sustain: Cell<f64>,
    program: Cell<f64>,
    host: RefCell<Option<ComPtr<IComponentHandler>>>,
}

impl Class for Controller {
    type Interfaces = (IEditController, IMidiMapping);
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        if let Some(r) = faults::at("setComponentState") {
            return r;
        }
        if let Some((level, program)) = read_state(state) {
            self.level.set(level);
            self.program.set(program);
        }
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> i32 {
        3
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let (id, title, steps, default) = match index {
            0 => (PARAM_LEVEL, "Level", 0, 1.0),
            1 => (PARAM_SUSTAIN, "Sustain", 1, 0.0),
            2 => (PARAM_PROGRAM, "Program", PROGRAMS.len() as i32 - 1, 0.0),
            _ => return kInvalidArgument,
        };
        let info = &mut *info;
        info.id = id;
        copy_wstring(title, &mut info.title);
        copy_wstring(title, &mut info.shortTitle);
        copy_wstring("", &mut info.units);
        info.stepCount = steps;
        info.defaultNormalizedValue = default;
        info.unitId = 0;
        info.flags = ParameterInfo_::ParameterFlags_::kCanAutomate;
        if id == PARAM_PROGRAM {
            info.flags |= ParameterInfo_::ParameterFlags_::kIsProgramChange | ParameterInfo_::ParameterFlags_::kIsList;
        }
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, id: u32, value: f64, string: *mut String128) -> tresult {
        let text = if id == PARAM_PROGRAM { PROGRAMS[program_at(value)].to_string() } else { format!("{value:.2}") };
        copy_wstring(&text, &mut *string);
        kResultOk
    }
    unsafe fn getParamValueByString(&self, _id: u32, _string: *mut TChar, _value: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, _id: u32, value: f64) -> f64 {
        value
    }
    unsafe fn plainParamToNormalized(&self, _id: u32, plain: f64) -> f64 {
        plain
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        match id {
            PARAM_LEVEL => self.level.get(),
            PARAM_SUSTAIN => self.sustain.get(),
            PARAM_PROGRAM => self.program.get(),
            _ => 0.0,
        }
    }
    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        match id {
            PARAM_LEVEL => self.level.set(value),
            PARAM_SUSTAIN => self.sustain.set(value),
            PARAM_PROGRAM => {
                self.program.set(value);
                if program_at(value) + 1 < PROGRAMS.len()
                    && let Some(host) = &*self.host.borrow()
                {
                    host.restartComponent(RestartFlags_::kParamValuesChanged);
                }
            }
            _ => return kInvalidArgument,
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        faults::host_is(handler);
        *self.host.borrow_mut() = ComRef::from_raw(handler).map(|h| h.to_com_ptr());
        kResultOk
    }
    unsafe fn createView(&self, _name: *const c_char) -> *mut IPlugView {
        if faults::at("createView").is_some() {
            return std::ptr::null_mut();
        }
        #[cfg(windows)]
        {
            platform_windows::view()
        }
        #[cfg(not(windows))]
        {
            std::ptr::null_mut()
        }
    }
}

impl IMidiMappingTrait for Controller {
    unsafe fn getMidiControllerAssignment(&self, bus: i32, _channel: i16, controller: CtrlNumber, id: *mut ParamID) -> tresult {
        if bus == 0 && controller == ControllerNumbers_::kCtrlSustainOnOff as CtrlNumber {
            *id = PARAM_SUSTAIN;
            kResultTrue
        } else {
            kResultFalse
        }
    }
}

// ---------------------------------------------------------------- the factory

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

const CLASSES: [(TUID, &str, &str); 3] = [(PROCESSOR_CID, "Audio Module Class", NAME), (CONTROLLER_CID, "Component Controller Class", NAME), (MONO_CID, "Audio Module Class", NAME_MONO)];

/// Where a class is in `CLASSES`, when one more comes before them all (`second`, `twice`).
fn place(index: i32) -> i32 {
    if index > 0 && (faults::has("second") || faults::has("twice")) { index - 1 } else { index }
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let info = &mut *info;
        copy_cstring(VENDOR, &mut info.vendor);
        copy_cstring("", &mut info.url);
        copy_cstring("", &mut info.email);
        info.flags = PFactoryInfo_::FactoryFlags_::kUnicode as int32;
        kResultOk
    }
    unsafe fn countClasses(&self) -> i32 {
        CLASSES.len() as i32 + i32::from(faults::has("second") || faults::has("twice"))
    }
    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        if index == 0 && faults::has("second") {
            self.getClassInfo(1, info);
            (*info).cid = EFFECT_CID;
            copy_cstring(EFFECT_NAME, &mut (*info).name);
            return kResultOk;
        }
        let index = place(index);
        let Some((cid, category, name)) = usize::try_from(index).ok().and_then(|i| CLASSES.get(i)) else { return kInvalidArgument };
        let info = &mut *info;
        info.cid = *cid;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        copy_cstring(category, &mut info.category);
        copy_cstring(name, &mut info.name);
        kResultOk
    }
    unsafe fn createInstance(&self, cid: FIDString, iid: FIDString, obj: *mut *mut c_void) -> tresult {
        let cid = *(cid as *const TUID);
        if faults::at("create").is_some() {
            return kResultFalse;
        }
        let cid = if cid == EFFECT_CID { PROCESSOR_CID } else { cid };
        let instance = if cid == PROCESSOR_CID || cid == MONO_CID {
            ComWrapper::new(Processor::new(cid == MONO_CID)).to_com_ptr::<FUnknown>()
        } else if cid == CONTROLLER_CID {
            ComWrapper::new(Controller { level: Cell::new(1.0), sustain: Cell::new(0.0), program: Cell::new(0.0), host: RefCell::new(None) }).to_com_ptr::<FUnknown>()
        } else {
            None
        };
        match instance {
            Some(i) => {
                let ptr = i.as_ptr();
                ((*(*ptr).vtbl).queryInterface)(ptr, iid as *mut TUID, obj)
            }
            None => kInvalidArgument,
        }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        if index == 0 && faults::has("second") {
            self.getClassInfo2(1, info);
            (*info).cid = EFFECT_CID;
            copy_cstring(EFFECT_NAME, &mut (*info).name);
            copy_cstring("Fx", &mut (*info).subCategories);
            return kResultOk;
        }
        let index = place(index);
        let Some((cid, category, name)) = usize::try_from(index).ok().and_then(|i| CLASSES.get(i)) else { return kInvalidArgument };
        let info = &mut *info;
        info.cid = *cid;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        copy_cstring(category, &mut info.category);
        copy_cstring(name, &mut info.name);
        info.classFlags = 0;
        copy_cstring(if index != 1 { "Instrument|Synth" } else { "" }, &mut info.subCategories);
        copy_cstring(VENDOR, &mut info.vendor);
        copy_cstring(env!("CARGO_PKG_VERSION"), &mut info.version);
        copy_cstring("VST 3.7.0", &mut info.sdkVersion);
        kResultOk
    }
}

// PLATFORM: each system's VST3 module has its own entry and exit names.
#[cfg(windows)]
#[unsafe(no_mangle)]
extern "system" fn InitDll() -> bool {
    faults::at("initdll").is_none()
}

#[cfg(windows)]
#[unsafe(no_mangle)]
extern "system" fn ExitDll() -> bool {
    faults::at("exitdll").is_none()
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "system" fn bundleEntry(_bundle: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "system" fn bundleExit() -> bool {
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "system" fn ModuleEntry(_library: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "system" fn ModuleExit() -> bool {
    true
}

#[unsafe(no_mangle)]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    if faults::at("factory").is_some() {
        return std::ptr::null_mut();
    }
    ComWrapper::new(Factory).to_com_ptr::<IPluginFactory>().map_or(std::ptr::null_mut(), |p| p.into_raw())
}
