//! A plugin's own window, as the program's main window sees it.

// PLATFORM: SEAM 2, Windows today. The window itself is made by the host library (vst3-host's
// `PluginWindow`), as a top-level window that belongs to nobody. Here it is taken in hand:
//   - It is given an owner, the program's main window, which on Windows is what makes a window
//     float above another one, stay out of the taskbar and minimise with it: how every other audio
//     program shows a plugin. Its own minimise button is taken away: minimised alone, an owned
//     window shrinks to a stub at the bottom of the screen that clicking the instrument did not
//     bring back (Dzyan, 2026-11-29). It goes and comes back with Crucible's window instead.
//   - Its messages pass through `watch` first: the keys the plugin did not use, and the person
//     pulling at its edge. Nothing of the plugin is called from there: it may be in the middle of
//     something. What was seen is kept until the regular look-in asks (`Instance::service`). The one
//     exception is a window that goes away with the main one: then it is told at once.
//   - Dialogs a plugin has open are found, because a plugin must not be taken down under one.
//   macOS: `NSWindow.addChildWindow(_:ordered:)` on the main window, or a floating panel level;
//     keys come through `NSWindow.keyDown`, sizes through its delegate.
//   Linux/X11: set `WM_TRANSIENT_FOR` to the main window; KeyPress and ConfigureNotify events.
// Until those are written a plugin's window on those systems is an ordinary separate window.

/// What happened to a window since it was last asked.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Pulled {
    /// It has another size.
    pub size: bool,
    /// The person gave it that size, by its edge or its buttons.
    pub by_hand: bool,
    /// The person is still at it.
    pub now: bool,
}

/// A dialog of the plugin's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dialog(isize);

#[cfg(windows)]
mod windows {
    use super::{Dialog, Pulled};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, IsWindowEnabled, VK_CONTROL, VK_MENU, VK_SHIFT};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    use windows_sys::core::BOOL;

    /// The class vst3-host registers for the windows it makes (its `window.rs`).
    const CLASS: &str = "VST3PluginWindow";
    /// The class of the system's dialogs, message boxes and file pickers.
    const DIALOG: &str = "#32770";

    struct Watched {
        /// The window procedure vst3-host gave it.
        before: isize,
        resizable: bool,
        pulled: Pulled,
    }

    thread_local! {
        static WATCHED: RefCell<HashMap<isize, Watched>> = RefCell::default();
        static KEYS: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    }

    fn class_of(window: HWND) -> String {
        let mut name = [0u16; 64];
        // SAFETY: the buffer and its length are correct; a window that is gone gives 0.
        let n = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) }.max(0) as usize;
        String::from_utf16_lossy(&name[..n])
    }

    /// This thread's visible top-level windows of a class.
    fn all_of(class: &str) -> Vec<HWND> {
        unsafe extern "system" fn each(window: HWND, all: LPARAM) -> BOOL {
            // SAFETY: `all` is the list below, alive for the whole call.
            unsafe { &mut *(all as *mut Vec<HWND>) }.push(window);
            1
        }
        let mut all: Vec<HWND> = Vec::new();
        // SAFETY: `each` matches the callback's signature and `all` outlives the call.
        unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(each), &mut all as *mut _ as LPARAM) };
        // SAFETY: a plain question.
        all.retain(|w| unsafe { IsWindowVisible(*w) } != 0 && class_of(*w) == class);
        all
    }

    /// Everything a plugin's window is told comes here first.
    unsafe extern "system" fn watch(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let (before, resizable) = WATCHED.with_borrow(|all| all.get(&(window as isize)).map_or((0, true), |x| (x.before, x.resizable)));
        let note = |f: fn(&mut Pulled)| WATCHED.with_borrow_mut(|all| all.get_mut(&(window as isize)).into_iter().for_each(|x| f(&mut x.pulled)));
        // SAFETY: calls on this window with the message as it came.
        unsafe {
            match message {
                // A key arrives here when no part of the plugin has the focus, or when the plugin
                // passed on what it did not use. The song obeys it (docs/12, P14). Not a key held down, nor
                // one with Shift or Alt: Ctrl+Shift+Z is Redo, and AltGr is Ctrl and Alt.
                WM_KEYDOWN if l & (1 << 30) == 0 && ![VK_SHIFT, VK_MENU].iter().any(|k| GetKeyState(i32::from(*k)) < 0) => {
                    let key = match (w as u8, GetKeyState(i32::from(VK_CONTROL)) < 0) {
                        (b' ', false) => Some("Space"),
                        (b'S', true) => Some("Ctrl+S"),
                        (b'Z', true) => Some("Ctrl+Z"),
                        _ => None,
                    };
                    if let Some(k) = key {
                        KEYS.with_borrow_mut(|all| all.push(k));
                        return 0;
                    }
                }
                WM_ENTERSIZEMOVE => note(|p| (p.now, p.by_hand) = (true, true)),
                WM_EXITSIZEMOVE => note(|p| (p.now, p.size) = (false, true)),
                WM_SIZE => note(|p| p.size = true),
                // A plugin of one size keeps it: no edge to pull, no maximising.
                WM_SYSCOMMAND if !resizable && matches!((w & 0xFFF0) as u32, SC_SIZE | SC_MAXIMIZE) => return 0,
                WM_SYSCOMMAND if matches!((w & 0xFFF0) as u32, SC_MAXIMIZE | SC_RESTORE) => note(|p| p.by_hand = true),
                WM_NCHITTEST if !resizable => {
                    let hit = CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(before), window, message, w, l);
                    return if (HTLEFT as isize..=HTBOTTOMRIGHT as isize).contains(&hit) { HTBORDER as isize } else { hit };
                }
                WM_DESTROY => crate::instance::window_dies(window as isize),
                WM_NCDESTROY => WATCHED.with_borrow_mut(|all| all.retain(|w, _| *w != window as isize)),
                _ => {}
            }
            if before == 0 { DefWindowProcW(window, message, w, l) } else { CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(before), window, message, w, l) }
        }
    }

    pub fn adopt(owner: Option<isize>, title: &str, resizable: bool, place: Option<(i32, i32)>) -> Option<isize> {
        let window = all_of(CLASS).into_iter().find(|w| WATCHED.with_borrow(|all| !all.contains_key(&(*w as isize))))?;
        // SAFETY: calls on a live window of this thread; `watch` has a window procedure's signature
        // and passes everything on to the one that was there.
        unsafe {
            // An owner given to a window that is already showing takes effect in the taskbar only
            // when the window is shown again.
            ShowWindow(window, SW_HIDE);
            if let Some(o) = owner {
                SetWindowLongPtrW(window, GWLP_HWNDPARENT, o);
            }
            let off = WS_MINIMIZEBOX | if resizable { 0 } else { WS_MAXIMIZEBOX };
            SetWindowLongPtrW(window, GWL_STYLE, GetWindowLongPtrW(window, GWL_STYLE) & !(off as isize));
            // What a plugin does not paint is dark, not what lay there before: a system colour, which
            // Windows takes as its number plus one.
            SetClassLongPtrW(window, GCLP_HBRBACKGROUND, 21 + 1); // COLOR_3DDKSHADOW
            let before = GetWindowLongPtrW(window, GWLP_WNDPROC);
            WATCHED.with_borrow_mut(|all| all.insert(window as isize, Watched { before, resizable, pulled: Pulled { size: true, ..Pulled::default() } }));
            SetWindowLongPtrW(window, GWLP_WNDPROC, watch as *const () as isize);
            rename(window as isize, title);
            // Back where it was, if that is still on a screen: its title bar must be in reach.
            if let Some((x, y)) = place
                && on_screen(x, y)
            {
                SetWindowPos(window, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            ShowWindow(window, SW_SHOW);
        }
        Some(window as isize)
    }

    fn on_screen(x: i32, y: i32) -> bool {
        // SAFETY: a plain question. The point lies in the title bar, a little way in.
        !unsafe { windows_sys::Win32::Graphics::Gdi::MonitorFromPoint(POINT { x: x + 60, y: y + 15 }, 0) }.is_null()
    }

    pub fn rename(window: isize, title: &str) {
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        // SAFETY: a terminated text; a window that is gone only makes it fail.
        unsafe { SetWindowTextW(window as HWND, title.as_ptr()) };
    }

    pub fn place(window: isize) -> Option<(i32, i32)> {
        let mut p: WINDOWPLACEMENT = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let mut r = RECT::default();
        // SAFETY: structures of the right size. A maximised window has no place worth keeping.
        unsafe { (GetWindowPlacement(window as HWND, &mut p) != 0 && p.showCmd == SW_SHOWNORMAL as u32 && GetWindowRect(window as HWND, &mut r) != 0).then_some((r.left, r.top)) }
    }

    pub fn pulled(window: isize) -> Pulled {
        WATCHED.with_borrow_mut(|all| {
            all.get_mut(&window).map_or(Pulled::default(), |x| {
                let now = x.pulled;
                x.pulled.size = false;
                x.pulled.by_hand = now.now;
                now
            })
        })
    }

    pub fn inner_size(window: isize) -> (i32, i32) {
        let mut r = RECT::default();
        // SAFETY: as above.
        unsafe { GetClientRect(window as HWND, &mut r) };
        (r.right, r.bottom)
    }

    pub fn fit(window: isize, (w, h): (i32, i32)) {
        let (w0, h0) = inner_size(window);
        let mut r = RECT::default();
        // SAFETY: as above. The frame's thickness is what lies between the two sizes: at another
        // display scale it is not what vst3-host reckons it to be.
        unsafe {
            if (w, h) != (w0, h0) && IsIconic(window as HWND) == 0 && IsZoomed(window as HWND) == 0 && GetWindowRect(window as HWND, &mut r) != 0 {
                SetWindowPos(window as HWND, std::ptr::null_mut(), 0, 0, r.right - r.left + w - w0, r.bottom - r.top + h - h0, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        pulled(window); // that was nobody's hand
    }

    pub fn bring_forward(window: isize) {
        let w = window as HWND;
        // SAFETY: plain calls on a window handle; one that is gone only makes them fail.
        unsafe {
            if IsWindow(w) == 0 {
                return;
            }
            ShowWindow(w, if IsIconic(w) != 0 { SW_RESTORE } else { SW_SHOW });
            BringWindowToTop(w);
            SetForegroundWindow(w);
        }
    }

    pub fn out_of_sight(window: isize) {
        // SAFETY: plain calls on a window of this thread; one that is gone only makes them fail.
        unsafe {
            ShowWindow(window as HWND, SW_HIDE);
            SendMessageW(window as HWND, WM_CLOSE, 0, 0); // as its X: vst3-host notes it, no more
        }
    }

    pub fn dialog(window: isize) -> Option<Dialog> {
        let window = window as HWND;
        // Whose dialog it is: the window it stands over, or the one that stands over.
        let belongs = |d: &HWND| {
            let mut w = *d;
            loop {
                // SAFETY: a plain question about a window of this thread.
                w = unsafe { GetWindow(w, GW_OWNER) };
                if w.is_null() || w == window {
                    return true; // this plugin's, or nobody's: then it may be this one's
                }
                if class_of(w) == CLASS {
                    return false; // another plugin's
                }
            }
        };
        if let Some(d) = all_of(DIALOG).into_iter().find(belongs) {
            return Some(Dialog(d as isize));
        }
        // One that is not on this thread, or not the system's own kind, still switches off the window
        // it stands over.
        // SAFETY: plain questions.
        let last = unsafe { if IsWindow(window) == 0 || IsWindowEnabled(window) != 0 { return None } else { GetLastActivePopup(window) } };
        Some(Dialog(if last == window { 0 } else { last as isize }))
    }

    pub fn close_dialog(d: Dialog) {
        if d.0 == 0 {
            return; // there is one, but it cannot be told which
        }
        // SAFETY: a message to a window; one that is gone only makes it fail.
        unsafe { PostMessageW(d.0 as HWND, WM_CLOSE, 0, 0) };
    }

    pub fn keys() -> Vec<&'static str> {
        KEYS.take()
    }
}

/// Take in hand the window that was just opened on this thread: `owner` is the main window's
/// native handle, `place` where its corner was the last time. Returns its native handle.
#[cfg(windows)]
pub use windows::adopt;
/// Bring a plugin's window back and in front: restored if it was minimised, then raised.
#[cfg(windows)]
pub use windows::bring_forward;
/// Ask a dialog to close, as its X does.
#[cfg(windows)]
pub use windows::close_dialog;
/// The dialog, message box or file picker this plugin has open. While there is one, the plugin's
/// own code is waiting for it further down on this very thread: a window or a plugin taken away
/// now is gone when that code goes on (until 2026-12-28 that was a crash).
#[cfg(windows)]
pub use windows::dialog;
/// Give the window the size at which its inside is this large.
#[cfg(windows)]
pub use windows::fit;
/// The size of the window's inside.
#[cfg(windows)]
pub use windows::inner_size;
/// The window cannot be closed yet, as its plugin is busy: hidden, and noted as closed by its X.
#[cfg(windows)]
pub use windows::out_of_sight;
/// The keys pressed in plugins' windows that no plugin used, as the page names them: "Space",
/// "Ctrl+S", "Ctrl+Z".
#[cfg(windows)]
pub use windows::keys;
/// Where the window's corner is.
#[cfg(windows)]
pub use windows::place;
/// What was done to the window's size since the last time this was asked.
#[cfg(windows)]
pub use windows::pulled;
#[cfg(windows)]
pub use windows::rename;

#[cfg(not(windows))]
mod other {
    use super::{Dialog, Pulled};
    pub fn adopt(_: Option<isize>, _: &str, _: bool, _: Option<(i32, i32)>) -> Option<isize> {
        None
    }
    pub fn bring_forward(_: isize) {}
    pub fn close_dialog(_: Dialog) {}
    pub fn dialog(_: isize) -> Option<Dialog> {
        None
    }
    pub fn fit(_: isize, _: (i32, i32)) {}
    pub fn inner_size(_: isize) -> (i32, i32) {
        (0, 0)
    }
    pub fn keys() -> Vec<&'static str> {
        Vec::new()
    }
    pub fn out_of_sight(_: isize) {}
    pub fn place(_: isize) -> Option<(i32, i32)> {
        None
    }
    pub fn pulled(_: isize) -> Pulled {
        Pulled::default()
    }
    pub fn rename(_: isize, _: &str) {}
}
#[cfg(not(windows))]
pub use other::*;

/// On a desktop nobody sees (`crucible_test_synth::off_screen`).
#[cfg(all(test, windows))]
mod tests {
    use super::keys;
    use crate::faults::{BUNDLE, bad, lives, play};
    use crate::{Instance, instance};
    use std::path::PathBuf;
    use std::time::Duration;

    /// The class of the windows vst3-host makes, and of the system's message boxes.
    const WINDOW: &str = "VST3PluginWindow";
    const DIALOG: &str = "#32770";

    /// The plugin's window has a message box open, and the instrument is removed (Ctrl+Z in the main
    /// window): the box is closed first, and the plugin goes when its code is out of it. Until 2026-12-28
    /// it was taken away at once, and the code that waited for the box went on without it.
    #[test]
    fn a_plugin_is_not_taken_down_under_its_own_message_box() {
        assert!(lives("editor_window::tests::child_box", &bad("box", "box")));
    }

    #[test]
    #[ignore = "a child"]
    fn child_box() {
        use crucible_test_synth::{off_screen, on_each_tick, pump, windows_of};
        let Some(bundle) = std::env::var_os(BUNDLE).map(PathBuf::from) else { return };
        crucible_diagnostics::start_child();
        let _off = off_screen();
        for way in ["unload", "hide"] {
            let i = Instance::load(&bundle, None, 48_000, 512).expect("load");
            i.show(None, "Keys").expect("its window");
            let mut asked = 0;
            let (seen, tell) = std::sync::mpsc::channel();
            on_each_tick(move || {
                let boxed = !windows_of(DIALOG).is_empty();
                if boxed && asked == 0 {
                    asked += 1;
                    let gone = if way == "hide" { i.hide() } else { i.unload(); false };
                    seen.send(gone || windows_of(WINDOW).is_empty()).unwrap();
                } else if asked > 0 && !boxed && way == "hide" {
                    assert!(i.hide(), "the box is closed, the window is not");
                    i.unload();
                }
                i.service();
                instance::bury();
            });
            pump(Duration::from_millis(600));
            assert_eq!(tell.try_recv(), Ok(false), "{way}: no box came, or the window went under it");
            assert!(windows_of(DIALOG).is_empty() && windows_of(WINDOW).is_empty(), "{way}: something stayed open");
        }
    }

    /// The keys the song obeys, pressed in a plugin's window that has no use for them. Others are the
    /// plugin's, and so is one of these with another key held: Ctrl+Shift+Z is Redo and not Undo,
    /// Ctrl+Shift+S saves as another file, and AltGr, which is Ctrl and Alt, writes letters.
    #[test]
    fn keys_a_plugin_does_not_use_are_passed_on() {
        use crucible_test_synth::{off_screen, press, windows_of};
        let _off = off_screen();
        let i = Instance::load(&bad("keys", "clean"), None, 48_000, 512).expect("load");
        i.show(None, "Keys").expect("its window");
        let w = windows_of(WINDOW)[0];
        for (held, key) in [("", b' '), ("", b'S'), ("Ctrl", b'S'), ("Ctrl", b'Z'), ("Ctrl", b' '), ("Ctrl", b'A'), ("Ctrl+Shift", b'Z'), ("Ctrl+Shift", b'S'), ("Ctrl+Alt", b'S'), ("Shift", b' ')] {
            press(w, held, key);
        }
        press(w, "", b'X'); // the keys are up again
        let seen = keys();
        i.unload();
        assert_eq!(seen, ["Space", "Ctrl+S", "Ctrl+Z"]);
    }

    /// Two windows of one plugin are told apart by their tracks, open where they were left, and the
    /// plugin fills its window whoever changes the size.
    #[test]
    fn a_plugins_window_has_its_tracks_name_its_place_and_its_size() {
        use crucible_test_synth::{corner, inside, off_screen, pull, title, windows_of};
        let _off = off_screen();
        let i = Instance::load(&bad("sizes", "sizes"), None, 48_000, 512).expect("load");
        i.show(None, "Keys 2").expect("its window");
        let w = windows_of(WINDOW)[0];
        assert_eq!(title(w), format!("Keys 2: {}", crucible_test_synth::NAME));
        pull(w, (240, 170), (700, 400));
        i.service();
        let (own, plugins) = inside(w);
        assert!(own.0 > 600 && plugins == own, "the window is {own:?} inside, the plugin {plugins:?}");
        // Narrower than it can be: the window comes back to what the plugin takes.
        pull(w, (240, 170), (200, 400));
        i.service();
        let (own, plugins) = inside(w);
        assert!(own.0 == 360 && plugins == own, "the window is {own:?} inside, the plugin {plugins:?}");
        assert!(i.hide());
        i.show(None, "Keys 2").expect("its window again");
        assert_eq!(corner(windows_of(WINDOW)[0]), (240, 170));
        i.unload();

        // One that has one size only keeps it.
        let i = Instance::load(&bad("one-size", "clean"), None, 48_000, 512).expect("load");
        i.show(None, "Bass").expect("its window");
        let w = windows_of(WINDOW)[0];
        pull(w, (0, 0), (700, 400));
        i.service();
        assert_eq!(inside(w), ((360, 120), (360, 120)));
        i.unload();
    }

    /// The main window goes and takes the plugin's along: the plugin is told while its window is there.
    #[test]
    fn a_plugin_is_told_before_its_window_goes_with_the_main_one() {
        use crucible_test_synth::{destroy, off_screen, plain_window, violations, windows_of};
        let _off = off_screen();
        let (bundle, main) = (bad("main-gone", "clean"), plain_window());
        let i = Instance::load(&bundle, None, 48_000, 512).expect("load");
        i.show(Some(main), "Keys").expect("its window");
        assert_eq!(windows_of(WINDOW).len(), 1);
        destroy(main);
        assert!(windows_of(WINDOW).is_empty() && !i.shown());
        i.unload();
        assert_eq!(violations(&bundle), Vec::<String>::new());
    }

    /// Its window closes by its X also when the plugin is too slow for its sound, and is told before its
    /// window goes with the main one. (Until 2026-12-28 the X did nothing then: the sound always came first.)
    #[test]
    fn the_window_of_a_plugin_too_slow_for_its_sound_closes() {
        use crucible_test_synth::{click_x, corner, destroy, off_screen, plain_window, pull, violations, windows_of};
        use std::time::Instant;
        let _off = off_screen();
        let (bundle, main) = (bad("slow-x", "process:slow=40"), plain_window());
        let i = Instance::load(&bundle, None, 48_000, 512).expect("load");
        let played = play(&i);
        i.show(Some(main), "Keys").expect("its window");
        pull(windows_of(WINDOW)[0], (240, 170), (360, 160));
        click_x(windows_of(WINDOW)[0]);
        let t0 = Instant::now();
        while !i.service().closed {
            assert!(t0.elapsed() < Duration::from_secs(3), "its X does nothing");
            std::thread::sleep(Duration::from_millis(33));
        }
        assert!(windows_of(WINDOW).is_empty() && !i.shown());
        i.show(Some(main), "Keys").expect("its window again");
        assert_eq!(corner(windows_of(WINDOW)[0]), (240, 170));
        destroy(main);
        drop(played);
        i.unload();
        assert_eq!(violations(&bundle), Vec::<String>::new());
    }

    /// A window that asks for another size all the time.
    #[test]
    fn a_window_may_change_its_own_size() {
        use crucible_test_synth::{off_screen, on_each_tick, pump, windows_of};
        let _off = off_screen();
        let i = Instance::load(&bad("resize", "resize"), None, 48_000, 512).expect("load");
        i.show(None, "Keys").expect("its window");
        let (j, widths) = (i.clone(), std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
        let seen = widths.clone();
        on_each_tick(move || {
            j.service();
            if let Some(w) = windows_of(WINDOW).first() {
                seen.lock().unwrap().push(crucible_test_synth::inside(*w).0.0);
            }
        });
        pump(Duration::from_millis(400));
        let mut widths = widths.lock().unwrap().clone();
        widths.dedup();
        assert!(widths.len() > 5, "the window did not follow: {widths:?}");
        i.unload();
        assert!(windows_of(WINDOW).is_empty());
    }
}
