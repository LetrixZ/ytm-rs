//! macOS: a click on the Dock icon brings back a window that × hid.
//!
//! "Close to tray" on macOS keeps the app in the Dock instead of adding a menu bar icon:
//! × hides the window and the music keeps playing. AppKit reports a click on the Dock
//! icon to the application delegate's `applicationShouldHandleReopen:hasVisibleWindows:`,
//! which the windowing library's own delegate doesn't have, so it's added to that class
//! here. The click then takes the same way in as a later launch asking for the window
//! (see `deeplink`).
//!
//! Elsewhere × answers to the tray icon instead, and nothing here does anything.

/// Whether × hides the window where the Dock icon brings it back instead of behind a
/// tray icon: macOS, whose Dock already does that.
pub const DOCK_ONLY: bool = cfg!(target_os = "macos");

/// Have a click on the Dock icon ask the UI for its window. `wake` runs after it: an app
/// with nothing on screen has no frame of its own to notice the request in.
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
pub fn install(wake: impl Fn() + Send + Sync + 'static) {
    #[cfg(target_os = "macos")]
    mac::install(wake);
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_char;
    use std::sync::OnceLock;

    use objc2::MainThreadMarker;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::sel;
    use objc2_app_kit::NSApplication;

    use crate::deeplink;

    /// The UI's wake, from `main`.
    static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

    /// AppKit's call for a click on the Dock icon. Whatever the window was doing, it's
    /// asked for: on a visible window that changes nothing.
    unsafe extern "C-unwind" fn reopened(_: *mut AnyObject, _: Sel, _: *mut AnyObject, _: Bool) -> Bool {
        deeplink::request_show();
        if let Some(wake) = WAKE.get() {
            wake();
        }
        // Yes: AppKit goes on unhiding the app and opening a window if there's none. The
        // window hidden here still exists, so the app only has to ask for it.
        Bool::YES
    }

    pub fn install(wake: impl Fn() + Send + Sync + 'static) {
        let _ = WAKE.set(Box::new(wake));
        let Some(mtm) = MainThreadMarker::new() else { return };
        let app = NSApplication::sharedApplication(mtm);
        let Some(delegate) = app.delegate() else { return };
        let class = AsRef::<AnyObject>::as_ref(&*delegate).class();
        let reopen = sel!(applicationShouldHandleReopen:hasVisibleWindows:);
        let Some(encoding) = (unsafe { encoding(reopen) }) else {
            log::warn!("dock: AppKit doesn't say what {reopen} answers; the Dock icon can't bring the window back");
            return;
        };
        // SAFETY: the method's arguments and answer are the ones `encoding` describes,
        // and the class is the delegate's, which lives as long as the app. A method that's
        // already there (this called twice) is left as it is.
        let add: unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, Bool) -> Bool = reopened;
        let imp: Imp = unsafe { std::mem::transmute(add) };
        let added = unsafe { objc2::ffi::class_addMethod(class as *const AnyClass as *mut AnyClass, reopen, imp, encoding) };
        if !added.as_bool() {
            log::debug!("dock: the app delegate already says what a Dock click does");
        }
    }

    /// AppKit's own encoding for `sel`: the runtime keeps the string it's handed, so it
    /// has to outlive the call (this one is AppKit's metadata, which outlives the app).
    pub(super) unsafe fn encoding(sel: Sel) -> Option<*const c_char> {
        use objc2::ffi::{objc_getProtocol, protocol_getMethodDescription};

        // SAFETY: a C string for the protocol's name, then AppKit's own metadata, both
        // only read.
        let protocol = unsafe { objc_getProtocol(c"NSApplicationDelegate".as_ptr()) };
        if protocol.is_null() {
            return None;
        }
        // A method the delegate may have, not one it must.
        let found = unsafe { protocol_getMethodDescription(protocol, sel, Bool::NO, Bool::YES) };
        (!found.types.is_null()).then_some(found.types)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use objc2::encode::Encode;
    use objc2::runtime::Bool;
    use objc2::sel;

    /// The method is added with AppKit's own encoding, so the runtime and AppKit agree
    /// on how the call is made.
    #[test]
    fn a_dock_click_is_appkits_method() {
        let encoding = unsafe { super::mac::encoding(sel!(applicationShouldHandleReopen:hasVisibleWindows:)) };
        let encoding = unsafe { std::ffi::CStr::from_ptr(encoding.expect("AppKit declares applicationShouldHandleReopen:hasVisibleWindows:")) };
        let encoding = encoding.to_str().unwrap();
        // BOOL, then the object, the selector, the application and the flag.
        assert!(encoding.starts_with(&Bool::ENCODING.to_string()), "{encoding}");
        assert!(encoding.ends_with("B24"), "{encoding}");
    }
}
