// PLATFORM: Windows. The test plugin's editor: one label in a child window of the host's window,
// and what tests need to handle plugin windows without anything showing on the screen.
// macOS would add an NSTextField to the host's NSView; Linux would map an X11 child window
// (VST3's X11EmbedWindowID). Until then the plugin has no editor on those systems.

use crate::faults;
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_void};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vst3::{Class, ComRef, ComWrapper, Steinberg::*};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, CreateDesktopW, GetThreadDesktop, HDESK, SetThreadDesktop};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardState, SetKeyboardState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, EnumThreadWindows, GA_ROOT, GW_CHILD, GetAncestor, GetClassNameW, GetClientRect, GetWindow, GetWindowRect, GetWindowTextW, IsWindow, IsWindowVisible, KillTimer, MB_OK, MSG,
    MessageBoxW, MoveWindow, PM_REMOVE, PeekMessageW, SendMessageW, SetTimer, TranslateMessage, WM_CLOSE, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_KEYDOWN, WS_CHILD, WS_VISIBLE,
};
use windows_sys::core::BOOL;

pub const SIZE: (i32, i32) = (360, 120);

struct View {
    window: Cell<HWND>,
    frame: RefCell<Option<faults::Frame>>,
    size: Cell<(i32, i32)>,
    /// This view as the host knows it.
    me: Cell<*mut IPlugView>,
}

impl Class for View {
    type Interfaces = (IPlugView,);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub(crate) fn own_file() -> Option<PathBuf> {
    let mut module = std::ptr::null_mut();
    let mut name = [0u16; 1024];
    // SAFETY: an address inside this module, taken as such because of the flag; the buffer and its
    // length are correct.
    let n = unsafe {
        GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, own_file as *const u16, &mut module);
        GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32)
    } as usize;
    (n > 0).then(|| PathBuf::from(String::from_utf16_lossy(&name[..n.min(name.len())])))
}

thread_local! {
    /// The window whose message box is open. A host that takes the window away meanwhile pulls the
    /// ground from under the code that waits for the box.
    static BOXED: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    /// The view a timer is for.
    static VIEW: Cell<*const View> = const { Cell::new(std::ptr::null()) };
}

/// The `box` fault: a message box over the plugin's window, a moment after it opened.
unsafe extern "system" fn open_box(window: HWND, _: u32, id: usize, _: u32) {
    KillTimer(window, id);
    BOXED.set(window);
    MessageBoxW(GetAncestor(window, GA_ROOT), wide("Load which sound?").as_ptr(), wide("Crucible Test Tone").as_ptr(), MB_OK);
    BOXED.set(std::ptr::null_mut());
}

/// The `resize` fault: another size at every tick.
unsafe extern "system" fn ask_size(_: HWND, _: u32, _: usize, _: u32) {
    let Some(v) = VIEW.get().as_ref() else { return };
    let (w, h) = v.size.get();
    v.size.set((if w > 600 { 200 } else { w + 40 }, h));
    let frame = v.frame.borrow().clone();
    if let Some(f) = frame {
        let mut to = ViewRect { left: 0, top: 0, right: v.size.get().0, bottom: h };
        f.resizeView(v.me.get(), &mut to);
    }
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, kind: FIDString) -> tresult {
        if !kind.is_null() && CStr::from_ptr(kind) == c"HWND" { kResultTrue } else { kResultFalse }
    }
    unsafe fn attached(&self, parent: *mut c_void, kind: FIDString) -> tresult {
        if let Some(r) = faults::at("attached") {
            return r;
        }
        if self.isPlatformTypeSupported(kind) != kResultTrue || parent.is_null() {
            return kResultFalse;
        }
        let w = CreateWindowExW(0, wide("STATIC").as_ptr(), wide("Crucible Test Tone: the editor is open").as_ptr(), WS_CHILD | WS_VISIBLE, 0, 0, SIZE.0, SIZE.1, parent, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
        self.window.set(w);
        VIEW.set(self);
        if faults::has("box") {
            SetTimer(w, 1, 20, Some(open_box));
        }
        if faults::has("resize") {
            SetTimer(w, 2, 10, Some(ask_size));
        }
        if w.is_null() { kResultFalse } else { kResultOk }
    }
    unsafe fn removed(&self) -> tresult {
        if let Some(r) = faults::at("removed") {
            return r;
        }
        let w = self.window.replace(std::ptr::null_mut());
        if IsWindow(w) == 0 {
            faults::broken("its window was gone before it was told");
        }
        if !w.is_null() && BOXED.get() == w {
            // The code that waits for the box now returns into a plugin that is gone.
            std::ptr::write_volatile(16 as *mut u32, 1);
        }
        VIEW.set(std::ptr::null());
        if !w.is_null() {
            DestroyWindow(w);
        }
        kResultOk
    }
    unsafe fn onWheel(&self, _distance: f32) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyDown(&self, _key: char16, _code: int16, _modifiers: int16) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyUp(&self, _key: char16, _code: int16, _modifiers: int16) -> tresult {
        kResultFalse
    }
    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        let (w, h) = self.size.get();
        *size = ViewRect { left: 0, top: 0, right: w, bottom: h };
        kResultOk
    }
    unsafe fn onSize(&self, size: *mut ViewRect) -> tresult {
        if let Some(s) = size.as_ref().filter(|_| faults::has("sizes")) {
            self.size.set((s.right - s.left, s.bottom - s.top));
            MoveWindow(self.window.get(), 0, 0, s.right - s.left, s.bottom - s.top, 1);
        }
        kResultOk
    }
    unsafe fn onFocus(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        *self.frame.borrow_mut() = ComRef::from_raw(frame).map(|f| f.to_com_ptr());
        kResultOk
    }
    unsafe fn canResize(&self) -> tresult {
        if faults::has("sizes") { kResultTrue } else { kResultFalse }
    }
    unsafe fn checkSizeConstraint(&self, rect: *mut ViewRect) -> tresult {
        if !faults::has("sizes") {
            return self.getSize(rect);
        }
        // Never narrower than it was made.
        let r = &mut *rect;
        r.right = r.right.max(r.left + SIZE.0);
        kResultOk
    }
}

pub fn view() -> *mut IPlugView {
    let v = ComWrapper::new(View { window: Cell::new(std::ptr::null_mut()), frame: RefCell::new(None), size: Cell::new(SIZE), me: Cell::new(std::ptr::null_mut()) });
    let p = v.to_com_ptr::<IPlugView>().map_or(std::ptr::null_mut(), |p| p.into_raw());
    v.me.set(p);
    p
}

// ---------------------------------------------------------------- for the tests themselves

/// While this lives, the calling thread's windows open on a desktop nobody sees.
pub struct OffScreen {
    before: HDESK,
    hidden: HDESK,
}

/// Send this thread's windows to a desktop of their own, so that a test can open a plugin's window
/// without showing one. Before the thread has any window.
pub fn off_screen() -> OffScreen {
    const ALL: u32 = 0x1000_0000; // GENERIC_ALL
    // SAFETY: plain calls; the name is terminated and lives through the call.
    unsafe {
        let before = GetThreadDesktop(GetCurrentThreadId());
        let hidden = CreateDesktopW(wide(&format!("crucible-test-{}-{}", std::process::id(), GetCurrentThreadId())).as_ptr(), std::ptr::null(), std::ptr::null(), 0, ALL, std::ptr::null());
        assert!(!hidden.is_null() && SetThreadDesktop(hidden) != 0, "no hidden desktop for the test's windows: {}", std::io::Error::last_os_error());
        OffScreen { before, hidden }
    }
}

impl Drop for OffScreen {
    fn drop(&mut self) {
        // SAFETY: handles from `off_screen`.
        unsafe {
            SetThreadDesktop(self.before);
            CloseDesktop(self.hidden);
        }
    }
}

/// Let this thread's windows and timers work for a while, as the program's own message loop would.
pub fn pump(how_long: Duration) {
    let until = Instant::now() + how_long;
    while Instant::now() < until {
        // SAFETY: a plain message loop on this thread.
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// This thread's visible top-level windows of a class: `VST3PluginWindow` is a plugin's own
/// window, `#32770` a dialog or message box.
pub fn windows_of(class: &str) -> Vec<isize> {
    unsafe extern "system" fn each(window: HWND, job: LPARAM) -> BOOL {
        let job = &mut *(job as *mut (String, Vec<isize>));
        let mut name = [0u16; 64];
        let n = GetClassNameW(window, name.as_mut_ptr(), name.len() as i32).max(0) as usize;
        if String::from_utf16_lossy(&name[..n]) == job.0 && IsWindowVisible(window) != 0 {
            job.1.push(window as isize);
        }
        1
    }
    let mut job = (class.to_string(), Vec::new());
    // SAFETY: `each` matches the callback's signature and `job` outlives the call.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(each), &mut job as *mut _ as LPARAM) };
    job.1
}

thread_local! {
    static TICK: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

/// Have this thread do something every 10 ms while its messages are run, by whoever runs them: a
/// plugin's message box does too. It stands for the window program's regular look-in.
pub fn on_each_tick(what: impl FnMut() + 'static) {
    unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
        // Not again while it is at work.
        if let Some(mut f) = TICK.take() {
            f();
            TICK.set(Some(f));
        }
    }
    TICK.set(Some(Box::new(what)));
    // SAFETY: a timer of this thread.
    unsafe { SetTimer(std::ptr::null_mut(), 0, 10, Some(tick)) };
}

/// A window that stands for the program's main one.
pub fn plain_window() -> isize {
    // SAFETY: a class of the system's own, no parent.
    unsafe { CreateWindowExW(0, wide("STATIC").as_ptr(), wide("main").as_ptr(), WS_VISIBLE, 0, 0, 800, 600, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null()) as isize }
}

pub fn destroy(window: isize) {
    // SAFETY: a window of this thread.
    unsafe { DestroyWindow(window as HWND) };
}

/// A key pressed in one of this thread's windows, as the system would deliver it. Not the keyboard.
pub fn press(window: isize, held: &str, key: u8) {
    // SAFETY: this thread's own idea of the keys, and a message to a window of its own.
    unsafe {
        let mut keys = [0u8; 256];
        GetKeyboardState(keys.as_mut_ptr());
        for (name, code) in [("Ctrl", VK_CONTROL), ("Shift", VK_SHIFT), ("Alt", VK_MENU)] {
            keys[usize::from(code)] = if held.contains(name) { 0x80 } else { 0 };
        }
        SetKeyboardState(keys.as_ptr());
        SendMessageW(window as HWND, WM_KEYDOWN, usize::from(key), 1);
    }
}

/// The person clicks a window's X.
pub fn click_x(window: isize) {
    // SAFETY: a message to a window of this thread.
    unsafe { SendMessageW(window as HWND, WM_CLOSE, 0, 0) };
}

/// The person pulls a window to another place and size by its edge.
pub fn pull(window: isize, (x, y): (i32, i32), (w, h): (i32, i32)) {
    let window = window as HWND;
    // SAFETY: messages and calls as the system makes them, on a window of this thread.
    unsafe {
        SendMessageW(window, WM_ENTERSIZEMOVE, 0, 0);
        MoveWindow(window, x, y, w, h, 1);
        SendMessageW(window, WM_EXITSIZEMOVE, 0, 0);
    }
}

fn rect(of: impl FnOnce(*mut RECT) -> i32) -> RECT {
    let mut r = RECT::default();
    of(&mut r);
    r
}

/// The size of a window's inside, and of what the plugin has in it.
pub fn inside(window: isize) -> ((i32, i32), (i32, i32)) {
    // SAFETY: plain questions.
    let (a, b) = unsafe { (rect(|r| GetClientRect(window as HWND, r)), rect(|r| GetClientRect(GetWindow(window as HWND, GW_CHILD), r))) };
    ((a.right, a.bottom), (b.right, b.bottom))
}

/// Where a window's corner is.
pub fn corner(window: isize) -> (i32, i32) {
    // SAFETY: a plain question.
    let r = unsafe { rect(|r| GetWindowRect(window as HWND, r)) };
    (r.left, r.top)
}

pub fn title(window: isize) -> String {
    let mut text = [0u16; 256];
    // SAFETY: the buffer and its length are correct.
    let n = unsafe { GetWindowTextW(window as HWND, text.as_mut_ptr(), text.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&text[..n])
}
