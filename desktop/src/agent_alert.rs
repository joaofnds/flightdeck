//! What the app shows the user when it cannot start: a system alert, which needs no window of
//! the app's, so an app with its window closed and one about to exit can show one.

use std::io;

use core_foundation::base::TCFType;
use core_foundation::string::{CFString, CFStringRef};

/// The alerts the user sees.
pub trait Alerting {
    /// Shows `message` under `header` with an OK button, and returns without waiting.
    fn notice(&mut self, header: &str, message: &str) -> io::Result<()>;
}

type CFOptionFlags = usize;
/// `kCFUserNotificationCautionAlertLevel`.
const ALERT_LEVEL_CAUTION: CFOptionFlags = 2;
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFUserNotificationDisplayNotice(
        timeout: f64,
        flags: CFOptionFlags,
        icon_url: *const std::ffi::c_void,
        sound_url: *const std::ffi::c_void,
        localization_url: *const std::ffi::c_void,
        alert_header: CFStringRef,
        alert_message: CFStringRef,
        default_button_title: CFStringRef,
    ) -> i32;
}

/// Alerts through CoreFoundation's user notifications, which the system shows in the user's
/// session.
pub struct UserNotifications;

impl Alerting for UserNotifications {
    fn notice(&mut self, header: &str, message: &str) -> io::Result<()> {
        let texts = [header, message, "OK"].map(CFString::new);
        // SAFETY: every string lives across the call, and the URLs are null, which the call takes
        // as none.
        let status = unsafe {
            CFUserNotificationDisplayNotice(
                0.0,
                ALERT_LEVEL_CAUTION,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                texts[0].as_concrete_TypeRef(),
                texts[1].as_concrete_TypeRef(),
                texts[2].as_concrete_TypeRef(),
            )
        };
        if status != 0 {
            return Err(io::Error::other(format!(
                "the system showed no notice ({status})"
            )));
        }
        Ok(())
    }
}
