// SPDX-License-Identifier: GPL-3.0-or-later

//! The host's progress bar (OpenFX's progress suite, which `ofx` has no access to). It needs the host and the effect as
//! the host hands them, so the module stands in for `gyroflow` in the registration and passes everything on to it

use std::cell::Cell;
use std::ffi::{ CString, c_char, c_void };
use std::sync::atomic::{ AtomicPtr, Ordering::Relaxed };
use super::gyroflow;
#[cfg(target_os = "macos")]
use super::mac_progress as window;
pub use super::gyroflow::{ api_version, module_name, name, new_instance, plugin_version };

#[repr(C)]
struct ProgressSuiteV1 {
    start: Option<unsafe extern "C" fn(effect: *mut c_void, label: *const c_char) -> ofx::Int>,
    update: Option<unsafe extern "C" fn(effect: *mut c_void, progress: f64) -> ofx::Int>,
    end: Option<unsafe extern "C" fn(effect: *mut c_void) -> ofx::Int>,
}

static HOST: AtomicPtr<ofx::OfxHost> = AtomicPtr::new(std::ptr::null_mut());
std::thread_local! {
    /// The effect of the action the thread is in
    static EFFECT: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
}

pub extern "C" fn set_host(host: *mut ofx::OfxHost) {
    HOST.store(host, Relaxed);
    gyroflow::set_host(host)
}
pub extern "C" fn main_entry(action: ofx::CharPtr, handle: ofx::VoidPtr, in_args: ofx::OfxPropertySetHandle, out_args: ofx::OfxPropertySetHandle) -> ofx::Int {
    // An action may start another one, on the same thread
    let outer = EFFECT.replace(handle as *mut c_void);
    let result = gyroflow::main_entry(action, handle, in_args, out_args);
    EFFECT.set(outer);
    result
}

/// The progress of something the effect does in the action it's in, gone when dropped. The host's own, except on Windows
/// and macOS: Resolve says it shows one but doesn't, and with the action in its UI thread its window stands still
pub struct Progress {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    window: Option<window::Window>,
    suite: Option<(&'static ProgressSuiteV1, *mut c_void)>,
    cancelled: Cell<bool>,
}
impl Progress {
    /// `cancel` is what the button says where the system has no word of its own for it (macOS)
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    pub fn start(label: &str, cancel: &str) -> Self {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(window) = window::Window::open(label, cancel) {
            return Self { window: Some(window), suite: None, cancelled: Cell::new(false) };
        }
        let effect = EFFECT.get();
        let suite = unsafe { Self::suite() }.filter(|_| !effect.is_null());
        let label = CString::new(label).unwrap_or_default();
        let started = suite.and_then(|s| s.start).is_some_and(|f| unsafe { f(effect, label.as_ptr()) } == 0);
        if !started { log::info!("The host shows no progress"); }
        Self {
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            window: None,
            suite: suite.filter(|_| started).map(|s| (s, effect)),
            cancelled: Cell::new(false),
        }
    }
    /// `progress` is 0 to 1
    pub fn update(&self, progress: f64) {
        const REPLY_NO: ofx::Int = 13; // kOfxStatReplyNo, the user cancelled it
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(window) = &self.window { window.set(progress); }
        if let Some((s, effect)) = self.suite && let Some(f) = s.update && unsafe { f(effect, progress) } == REPLY_NO { self.cancelled.set(true); }
    }
    pub fn cancelled(&self) -> bool {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(window) = &self.window && window.cancelled() { self.cancelled.set(true); }
        self.cancelled.get()
    }
    unsafe fn suite() -> Option<&'static ProgressSuiteV1> {
        unsafe {
            let host = HOST.load(Relaxed).as_ref()?;
            let suite = host.fetchSuite?(host.host, c"OfxProgressSuite".as_ptr(), 1);
            (suite as *const ProgressSuiteV1).as_ref()
        }
    }
}
impl Drop for Progress {
    fn drop(&mut self) {
        if let Some((s, effect)) = self.suite && let Some(f) = s.end { unsafe { f(effect); } }
    }
}

/// Windows' own progress window, with a Cancel button. It runs in a thread of its own, so it's drawn and clicked while the
/// host's UI thread is busy
#[cfg(target_os = "windows")]
mod window {
    use windows::Win32::System::Com::{ CLSCTX_INPROC_SERVER, CoCreateInstance };
    use windows::Win32::UI::Shell::{ IProgressDialog, PROGDLG_AUTOTIME, PROGDLG_NOMINIMIZE };
    use windows::core::{ GUID, HSTRING };

    const PROGRESS_DIALOG: GUID = GUID::from_u128(0xf8383852_fcd3_11d1_a6b9_006097df5bd4); // CLSID_ProgressDialog

    pub struct Window(IProgressDialog);
    impl Window {
        pub fn open(label: &str, _cancel: &str) -> Option<Self> {
            unsafe {
                // No owner: the window would be bound to the host's, which doesn't answer until this is over
                let window = || -> windows::core::Result<IProgressDialog> {
                    let d: IProgressDialog = CoCreateInstance(&PROGRESS_DIALOG, None, CLSCTX_INPROC_SERVER)?;
                    d.SetTitle(&HSTRING::from("Gyroflow (Omni)"))?;
                    d.SetLine(1, &HSTRING::from(label), false, None)?;
                    d.StartProgressDialog(None, None, PROGDLG_AUTOTIME | PROGDLG_NOMINIMIZE, None)?;
                    d.SetProgress(0, 1000)?;
                    Ok(d)
                };
                window().inspect_err(|e| log::warn!("The progress can't be shown: {e}")).ok().map(Self)
            }
        }
        pub fn set(&self, progress: f64) { let _ = unsafe { self.0.SetProgress((progress * 1000.0) as u32, 1000) }; }
        pub fn cancelled(&self) -> bool { unsafe { self.0.HasUserCancelled().as_bool() } }
    }
    impl Drop for Window {
        fn drop(&mut self) { let _ = unsafe { self.0.StopProgressDialog() }; }
    }
}
