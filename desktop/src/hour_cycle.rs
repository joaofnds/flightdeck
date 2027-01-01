//! Whether times of day are written from 0 to 23 or from 1 to 12, as the Mac writes its own.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, AsyncApp, Global};
use objc2_core_foundation::{
    CFDateFormatter, CFDictionary, CFLocale, CFNotificationCenter, CFNotificationName,
    CFNotificationSuspensionBehavior, CFString, kCFLocaleCurrentLocaleDidChangeNotification,
};

/// How the hours of a day are counted, in the words Unicode uses for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HourCycle {
    Twelve,
    TwentyFour,
}

/// Whether the app writes twelve hours. A process nobody told otherwise writes twenty-four, so a
/// test and a recording read by command say the same on every Mac.
static TWELVE: AtomicBool = AtomicBool::new(false);

impl HourCycle {
    /// The one the app writes its times in.
    pub(crate) fn current() -> Self {
        if TWELVE.load(Ordering::Relaxed) {
            Self::Twelve
        } else {
            Self::TwentyFour
        }
    }

    /// Has the app write its times in this one, in what it draws from now on.
    pub(crate) fn write(self) {
        TWELVE.store(self == Self::Twelve, Ordering::Relaxed);
    }

    /// The one of the user's region, or what they set over it.
    pub(crate) fn of_mac() -> Self {
        let locale = CFLocale::current();
        // `j` stands for the hour as the locale writes it.
        let hour = CFString::from_static_str("j");
        // SAFETY: the template is a string and no option is asked for.
        let format = unsafe {
            CFDateFormatter::new_date_format_from_template(None, Some(&hour), 0, locale.as_deref())
        };
        format.map_or(Self::TwentyFour, |format| {
            Self::of_format(&format.to_string())
        })
    }

    /// That of an hour's `format`, such as `h a` or `HH 'Uhr'`.
    fn of_format(format: &str) -> Self {
        // `H` counts from 0 to 23 and `k` from 1 to 24.
        if format.contains(['H', 'k']) {
            Self::TwentyFour
        } else {
            Self::Twelve
        }
    }
}

/// Has the app write its times as the Mac does, and go on doing so where the user changes that.
pub(crate) fn follow_mac(cx: &mut App) {
    HourCycle::of_mac().write();
    let followed = Box::new(cx.to_async());
    let Some(center) = CFNotificationCenter::local_center() else {
        return;
    };
    // SAFETY: the observer is the boxed app, which the app keeps as a global until it ends, when
    // its drop ends the observation.
    unsafe {
        center.add_observer(
            std::ptr::from_ref::<AsyncApp>(&followed).cast(),
            Some(follow_mac_changed),
            kCFLocaleCurrentLocaleDidChangeNotification,
            std::ptr::null(),
            CFNotificationSuspensionBehavior::DeliverImmediately,
        );
    }
    cx.set_global(Followed(followed));
}

/// Keeps what the observation reaches for as long as it lasts.
struct Followed(Box<AsyncApp>);

impl Global for Followed {}

impl Drop for Followed {
    fn drop(&mut self) {
        let observer = std::ptr::from_ref::<AsyncApp>(&self.0).cast();
        if let Some(center) = CFNotificationCenter::local_center() {
            // SAFETY: the observer is the one `follow_mac` added.
            unsafe { center.remove_every_observer(observer) };
        }
    }
}

extern "C-unwind" fn follow_mac_changed(
    _center: *mut CFNotificationCenter,
    observer: *mut c_void,
    _name: *const CFNotificationName,
    _object: *const c_void,
    _user_info: *const CFDictionary,
) {
    HourCycle::of_mac().write();
    // macOS says it on the thread that posts it, and only the main one may reach the app. What
    // another leaves drawn is written anew with the next second.
    if objc2::MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: the observer is the boxed app a live `Followed` keeps, and the main thread delivers
    // the notification outside any update of the app.
    let application = unsafe { &*observer.cast::<AsyncApp>() };
    application.update(App::refresh_windows);
}

#[cfg(test)]
mod tests {
    use super::HourCycle;

    #[test]
    fn an_hours_format_tells_its_cycle() {
        // Goal: a region's own way of writing an hour is told right. Method: read the formats
        // macOS 27.3 gave for the United States, Germany, France, Japan, Korea and India.
        let twelve = ["h a", "a h시", "B h"];
        let twenty_four = ["HH 'Uhr'", "HH 'h'", "H時", "HH"];

        for format in twelve {
            assert_eq!(HourCycle::of_format(format), HourCycle::Twelve, "{format}");
        }
        for format in twenty_four {
            assert_eq!(
                HourCycle::of_format(format),
                HourCycle::TwentyFour,
                "{format}"
            );
        }
    }

    #[test]
    fn a_process_nobody_told_writes_twenty_four_hours() {
        // Goal: a test says the same on every Mac. Method: ask a process that was told nothing.
        assert_eq!(HourCycle::current(), HourCycle::TwentyFour);
    }
}
