//! What the agent and a launch that hands over to it show the user when they fail: a system
//! alert, which needs no window of the app's, so a hidden agent and a launch about to exit can
//! show one.

use std::io;

use core_foundation::base::TCFType;
use core_foundation::string::{CFString, CFStringRef};

/// Which button of an alert the user chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Default,
    Alternate,
}

/// The alerts the user sees.
pub trait Alerting {
    /// Shows `message` under `header` with a button `default` and a button `alternate`, and
    /// gives the one the user chose, waiting for them.
    fn alert(
        &mut self,
        header: &str,
        message: &str,
        default: &str,
        alternate: &str,
    ) -> io::Result<Choice>;
    /// Shows `message` under `header` with an OK button, and returns without waiting.
    fn notice(&mut self, header: &str, message: &str) -> io::Result<()>;
}

type CFOptionFlags = usize;
/// `kCFUserNotificationCautionAlertLevel`.
const ALERT_LEVEL_CAUTION: CFOptionFlags = 2;
/// `kCFUserNotificationDefaultResponse`, `kCFUserNotificationAlternateResponse`, and the bits a
/// response keeps them in.
const RESPONSE_DEFAULT: CFOptionFlags = 0;
const RESPONSE_ALTERNATE: CFOptionFlags = 1;
const RESPONSE_BITS: CFOptionFlags = 3;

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
    fn CFUserNotificationDisplayAlert(
        timeout: f64,
        flags: CFOptionFlags,
        icon_url: *const std::ffi::c_void,
        sound_url: *const std::ffi::c_void,
        localization_url: *const std::ffi::c_void,
        alert_header: CFStringRef,
        alert_message: CFStringRef,
        default_button_title: CFStringRef,
        alternate_button_title: CFStringRef,
        other_button_title: CFStringRef,
        response_flags: *mut CFOptionFlags,
    ) -> i32;
}

/// Alerts through CoreFoundation's user notifications, which the system shows in the user's
/// session.
pub struct UserNotifications;

impl Alerting for UserNotifications {
    fn alert(
        &mut self,
        header: &str,
        message: &str,
        default: &str,
        alternate: &str,
    ) -> io::Result<Choice> {
        let texts = [header, message, default, alternate].map(CFString::new);
        let mut response: CFOptionFlags = 0;
        // SAFETY: every string lives across the call, the URLs and the third button are null,
        // which the call takes as none, and it writes `response` whole.
        let status = unsafe {
            CFUserNotificationDisplayAlert(
                0.0,
                ALERT_LEVEL_CAUTION,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                texts[0].as_concrete_TypeRef(),
                texts[1].as_concrete_TypeRef(),
                texts[2].as_concrete_TypeRef(),
                texts[3].as_concrete_TypeRef(),
                std::ptr::null(),
                &raw mut response,
            )
        };
        if status != 0 {
            return Err(io::Error::other(format!(
                "the system showed no alert ({status})"
            )));
        }
        match response & RESPONSE_BITS {
            RESPONSE_DEFAULT => Ok(Choice::Default),
            RESPONSE_ALTERNATE => Ok(Choice::Alternate),
            other => Err(io::Error::other(format!(
                "the alert ended with response {other}"
            ))),
        }
    }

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
