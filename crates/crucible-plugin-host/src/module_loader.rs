//! A plugin's file, loaded once and kept for as long as the program runs.
//!
//! The host library (vst3-host) loads the file for each copy of a plugin and lets it go with the
//! copy. Three things go wrong with that, and all three are mended from here, by loading the file
//! first:
//!
//! - **A thread of the plugin's own outlives it** (a sample loader, a licence check) and runs on in
//!   code that is no longer there. So the file is never let go, as in REAPER. What a plugin holds
//!   in memory it still gives back when it is taken down. The price: an installer cannot replace
//!   the file of a plugin that was used until Crucible is closed.
//! - **A DLL that lies beside the plugin is not found**: Windows looks beside Crucible, unless it
//!   is told to look beside the plugin.
//! - **"LoadLibraryExW failed" is all the host library says.** Here Windows' own reason is kept, and
//!   put into words where the reason is a common one.
//!
//! Still open, because it is inside the host library: with two copies of one plugin it calls the
//! file's `ExitDll` when the first one goes. Plugins built on Steinberg's own code since 3.6 count
//! those calls, and the one call to `InitDll` made here keeps their count above nothing. One that
//! does not count is shut down under the copy still in use.

// PLATFORM: SEAM 2, Windows today: `LoadLibraryExW` with the plugin's own folder searched first.
//   macOS: `CFBundleLoadExecutable`, whose bundles are never unloaded in practice.
//   Linux: `dlopen` with RTLD_NODELETE.
// Until those are written the host library alone loads the file there, and describes it to a scan.

use crate::ClassSummary;
use std::path::Path;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::c_char;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use vst3::ComPtr;
    use vst3::Steinberg::*;
    use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};

    type YesNo = unsafe extern "system" fn() -> bool;
    type GetFactory = unsafe extern "system" fn() -> *mut IPluginFactory;

    /// The files loaded so far, by path. The numbers are module handles.
    static KEPT: Mutex<Option<HashMap<PathBuf, isize>>> = Mutex::new(None);

    /// The module of a plugin's file, loaded if it was not.
    fn module(bundle: &Path) -> Result<HMODULE, String> {
        let file = vst3_host::discovery::get_vst3_binary_path(bundle).map_err(|e| e.to_string())?;
        let file = std::path::absolute(&file).unwrap_or(file);
        let mut kept = KEPT.lock().unwrap_or_else(|p| p.into_inner());
        let kept = kept.get_or_insert_default();
        if let Some(m) = kept.get(&file) {
            return Ok(*m as HMODULE);
        }
        let name: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: a terminated path. The plugin's own start-up code runs in here, which is what
        // loading a plugin means.
        let m = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
        if m.is_null() {
            return Err(why_not(&std::io::Error::last_os_error(), &file));
        }
        // SAFETY: `InitDll` has this signature in every VST3 plugin that has one.
        unsafe {
            if let Some(init) = GetProcAddress(m, c"InitDll".as_ptr().cast())
                && !std::mem::transmute::<unsafe extern "system" fn() -> isize, YesNo>(init)()
            {
                FreeLibrary(m);
                return Err("it says itself that it cannot start on this computer".into());
            }
        }
        kept.insert(file, m as isize);
        Ok(m)
    }

    pub fn keep(bundle: &Path) -> Result<(), String> {
        module(bundle).map(|_| ())
    }

    pub fn any() -> bool {
        KEPT.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|k| !k.is_empty())
    }

    pub fn end() {
        let kept = KEPT.lock().unwrap_or_else(|p| p.into_inner());
        for m in kept.iter().flat_map(|k| k.values()) {
            // SAFETY: a module that was never let go; the signature as above.
            unsafe {
                if let Some(exit) = GetProcAddress(*m as HMODULE, c"ExitDll".as_ptr().cast()) {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, YesNo>(exit)();
                }
            }
        }
    }

    /// Windows' reason for not loading a plugin's file, in words where it is a common one.
    pub(super) fn why_not(e: &std::io::Error, file: &Path) -> String {
        let text = match e.raw_os_error() {
            Some(126) => "a file it needs is missing on this computer, most often Microsoft's Visual C++ runtime: installing the plugin again usually brings it",
            Some(127) => "a file it needs is there in another version than it was made for: install the plugin again",
            Some(14001) => "it needs a Microsoft Visual C++ runtime that is not on this computer",
            Some(193) => match machine(file) {
                Some(0x014C) => "it is a 32-bit plugin; Crucible needs the 64-bit one",
                Some(0xAA64) => "it is made for computers with an ARM processor",
                _ => "it is not a plugin for Windows, or the file is damaged",
            },
            Some(1114) => "it stopped with an error of its own while it was starting",
            // Smart App Control and the rules of a company's computers: 4551 and its relatives.
            Some(4551 | 577 | 1260) => "Windows does not let it run, because it is not signed by its maker or not known to Microsoft: ask the maker for a signed version",
            Some(225 | 226) => "the virus scanner stopped it",
            Some(5) => "Windows does not let Crucible read it",
            _ => "Windows could not load it",
        };
        format!("{text}. Windows says: {}", e.to_string().trim_end_matches('.'))
    }

    /// Which processor a program file is for, from its header.
    fn machine(file: &Path) -> Option<u16> {
        let bytes = std::fs::read(file).ok()?;
        let at = u32::from_le_bytes(bytes.get(0x3C..0x40)?.try_into().ok()?) as usize;
        (bytes.get(at..at + 4)? == b"PE\0\0").then(|| u16::from_le_bytes([bytes[at + 4], bytes[at + 5]]))
    }

    fn text(s: &[c_char]) -> String {
        let bytes: Vec<u8> = s.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn wide(s: &[u16]) -> String {
        String::from_utf16_lossy(s.split(|c| *c == 0).next().unwrap_or_default())
    }

    /// The class id as projects write it: the first three fields the other way round, as Windows
    /// keeps them.
    fn id_text(cid: &TUID) -> String {
        [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15].map(|i| format!("{:02X}", cid[i] as u8)).concat()
    }

    pub fn classes(bundle: &Path) -> Result<(String, Vec<ClassSummary>), String> {
        let m = module(bundle)?;
        // SAFETY: the signature every VST3 module has; the factory comes with a reference that
        // `ComPtr` takes over; all structures are plain data the plugin fills in.
        unsafe {
            let get = GetProcAddress(m, c"GetPluginFactory".as_ptr().cast()).ok_or("it is not a VST3 plugin (it has no GetPluginFactory)")?;
            let factory = ComPtr::from_raw(std::mem::transmute::<unsafe extern "system" fn() -> isize, GetFactory>(get)()).ok_or("it gave no list of what is in it")?;
            let (two, three) = (factory.cast::<IPluginFactory2>(), factory.cast::<IPluginFactory3>());
            let mut maker: PFactoryInfo = std::mem::zeroed();
            factory.getFactoryInfo(&mut maker);
            let mut all = Vec::new();
            for i in 0..factory.countClasses() {
                let mut one: PClassInfo = std::mem::zeroed();
                if factory.getClassInfo(i, &mut one) != kResultOk || !text(&one.category).contains("Audio Module Class") {
                    continue;
                }
                let mut c = ClassSummary { name: text(&one.name), category: String::new(), class_id: id_text(&one.cid), version: String::new() };
                let mut more: PClassInfo2 = std::mem::zeroed();
                if two.is_some_and_ok(|f| f.getClassInfo2(i, &mut more)) {
                    (c.category, c.version) = (text(&more.subCategories), text(&more.version));
                }
                let mut names: PClassInfoW = std::mem::zeroed();
                if three.is_some_and_ok(|f| f.getClassInfoUnicode(i, &mut names)) {
                    for (now, better) in [(&mut c.name, wide(&names.name)), (&mut c.version, wide(&names.version)), (&mut c.category, text(&names.subCategories))] {
                        if !better.is_empty() {
                            *now = better;
                        }
                    }
                }
                all.push(c);
            }
            Ok((text(&maker.vendor), all))
        }
    }

    /// A call to an interface the plugin may not have.
    trait Maybe<I> {
        fn is_some_and_ok(&self, call: impl FnOnce(&I) -> tresult) -> bool;
    }
    impl<I> Maybe<I> for Option<I> {
        fn is_some_and_ok(&self, call: impl FnOnce(&I) -> tresult) -> bool {
            self.as_ref().is_some_and(|f| call(f) == kResultOk)
        }
    }
}

/// Load a plugin's file, if that has not been done, and keep it until the program ends. Call it
/// before the host library loads the plugin. The error is for the person.
pub fn keep(bundle: &Path) -> Result<(), String> {
    #[cfg(windows)]
    return windows::keep(bundle);
    #[cfg(not(windows))]
    {
        let _ = bundle;
        Ok(())
    }
}

/// The maker's name and every plugin in the file, each with its own sub-categories
/// (`Instrument|Synth`), read from its list without starting any of them.
pub fn classes(bundle: &Path) -> Result<(String, Vec<ClassSummary>), String> {
    #[cfg(windows)]
    return windows::classes(bundle);
    #[cfg(not(windows))]
    {
        let d = vst3_host::get_detailed_plugin_info(bundle).map_err(|e| e.to_string())?;
        let all = d.classes.into_iter().filter(|c| c.category.contains("Audio Module Class"));
        // The host library knows the sub-categories of the first one only.
        Ok((d.info.vendor, all.map(|c| ClassSummary { category: if c.class_id == d.info.uid { d.info.category.clone() } else { String::new() }, name: c.name, class_id: c.class_id, version: c.version }).collect()))
    }
}

/// Whether any plugin's file was loaded in this run: they all still are.
pub fn any() -> bool {
    #[cfg(windows)]
    return windows::any();
    #[cfg(not(windows))]
    false
}

/// The program ends and no plugin is loaded any more: tell their files. They stay where they are,
/// for the threads that still run in them.
pub fn end() {
    #[cfg(windows)]
    windows::end();
}

#[cfg(all(test, windows))]
mod tests {
    use super::windows::why_not;
    use std::io::Error;
    use std::path::Path;

    /// Each reason names the number, and the common ones say what to do.
    #[test]
    fn windows_reasons_are_put_into_words() {
        let said = |n| why_not(&Error::from_raw_os_error(n), Path::new("none"));
        assert!(said(126).contains("Visual C++") && said(126).contains("126"), "{}", said(126));
        assert!(said(4551).contains("signed") && said(4551).contains("4551"), "{}", said(4551));
        assert!(said(193).contains("damaged") && said(998).contains("998"));
    }
}
