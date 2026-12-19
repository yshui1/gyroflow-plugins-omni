// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS' own progress window, with a Cancel button (`host_progress` opens it). The system shows it from a process of its
//! own, so it's drawn and clicked while the host's UI thread is busy, and the host's event loop doesn't have to run inside
//! of the action, where it could call the effect again

use std::cell::Cell;
use std::time::{ Duration, Instant };
use objc2_core_foundation::*;

/// How often the window is told the progress and asked for a click: each is a message to another process
const INTERVAL: Duration = Duration::from_millis(100);

pub struct Window {
    notification: CFRetained<CFUserNotification>,
    label: CFRetained<CFString>,
    cancel: CFRetained<CFString>,
    icon: Option<CFRetained<CFURL>>,
    updated: Cell<Instant>,
    asked: Cell<Instant>,
    /// It's gone once it was clicked
    closed: Cell<bool>,
}
impl Window {
    pub fn open(label: &str, cancel: &str) -> Option<Self> {
        let (label, cancel) = (CFString::from_str(label), CFString::from_str(cancel));
        let icon = icon().and_then(|x| CFURL::from_file_path(x));
        let mut error = 0;
        // No timeout: it's there until it's clicked or dropped
        let notification = unsafe { CFUserNotification::new(None, 0.0, kCFUserNotificationPlainAlertLevel, &mut error, Some(contents(&label, &cancel, icon.as_deref(), 0.0).as_opaque())) };
        if notification.is_none() || error != 0 { log::warn!("The progress can't be shown: {error}"); }
        let now = Instant::now();
        Some(Self { notification: notification.filter(|_| error == 0)?, label, cancel, icon, updated: Cell::new(now), asked: Cell::new(now), closed: Cell::new(false) })
    }
    /// `progress` is 0 to 1
    pub fn set(&self, progress: f64) {
        if self.closed.get() || self.updated.get().elapsed() < INTERVAL { return; }
        self.updated.set(Instant::now());
        unsafe { self.notification.update(0.0, kCFUserNotificationPlainAlertLevel, Some(contents(&self.label, &self.cancel, self.icon.as_deref(), progress).as_opaque())); }
    }
    pub fn cancelled(&self) -> bool {
        if !self.closed.get() && self.asked.get().elapsed() >= INTERVAL {
            self.asked.set(Instant::now());
            let mut response = 0;
            // 0 when there is a response, and the only button is Cancel. A timeout of 0 would wait for one
            if unsafe { self.notification.receive_response(0.001, &mut response) } == 0 { self.closed.set(true); }
        }
        self.closed.get()
    }
}
impl Drop for Window {
    fn drop(&mut self) { if !self.closed.get() { self.notification.cancel(); } }
}

/// Gyroflow's icon in the plugin's bundle: Contents/Resources, next to the Contents/MacOS this library is in. Without it the
/// window has none
fn icon() -> Option<std::path::PathBuf> {
    let mut info = std::mem::MaybeUninit::<libc::Dl_info>::uninit();
    let library = unsafe {
        if libc::dladdr(icon as fn() -> Option<std::path::PathBuf> as *const libc::c_void, info.as_mut_ptr()) == 0 { return None; }
        let name = info.assume_init().dli_fname;
        if name.is_null() { return None; }
        std::path::PathBuf::from(std::ffi::CStr::from_ptr(name).to_str().ok()?)
    };
    // The window is another process's, which has no use for a path relative to this one
    let path = library.canonicalize().ok()?.parent()?.parent()?.join("Resources/GyroflowOmni.icns");
    path.is_file().then_some(path)
}

fn contents(label: &CFString, cancel: &CFString, icon: Option<&CFURL>, progress: f64) -> CFRetained<CFDictionary<CFString, CFType>> {
    let (title, progress) = (CFString::from_static_str("Gyroflow (Omni)"), CFNumber::new_f64(progress.clamp(0.0, 1.0)));
    // The keys are there on every macOS
    let key = |k: Option<&'static CFString>| k.unwrap();
    unsafe {
        let mut keys = vec![key(kCFUserNotificationAlertHeaderKey), key(kCFUserNotificationAlertMessageKey), key(kCFUserNotificationDefaultButtonTitleKey), key(kCFUserNotificationProgressIndicatorValueKey)];
        let mut values: Vec<&CFType> = vec![title.as_ref(), label.as_ref(), cancel.as_ref(), progress.as_ref()];
        if let Some(icon) = icon {
            keys.push(key(kCFUserNotificationIconURLKey));
            values.push(icon.as_ref());
        }
        CFDictionary::from_slices(&keys, &values)
    }
}
