//! How an opened app hands the window over to the agent: it posts the distributed notification
//! `<label>.show` until the agent replies, `<label>.shown` once its window is up or
//! `<label>.failed` where it could not open it. The names carry the agent's label, so the agent
//! of another identity never hears them. Distributed notifications need no permission, and any
//! process of the user can post them, which can only bring the window forward or end an open
//! early.

use std::cell::Cell;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use core_foundation::base::TCFType;
use core_foundation::runloop::{CFRunLoop, CFRunLoopRunResult, kCFRunLoopDefaultMode};
use core_foundation::string::{CFString, CFStringRef};
use gpui::{App, AsyncApp, Global};

use super::Label;
use super::alert::Alerting;

#[cfg(test)]
#[path = "agent_handover_tests.rs"]
mod tests;

/// How long the opened app waits for a reply before it asks again, which covers a request
/// posted before the agent listened.
pub const ASK_INTERVAL: Duration = Duration::from_millis(100);
/// How long the opened app waits in all, which covers an agent that reads its recording's newest
/// hour before its window can open.
pub const HANDOVER_LIMIT: Duration = Duration::from_secs(30);
/// The most times the opened app asks. A wait can end before its interval, so this bounds the
/// loop at twice the asks the limit holds, and the limit ends it first.
const ASKS_MAX: u32 = 600;

/// What the agent replied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Its window is up.
    Shown,
    /// It could not open its window, and showed the user why.
    Failed,
}

/// The opened app's side of the handover.
pub trait Asking {
    /// Asks the agent to show its window.
    fn ask(&mut self);
    /// The agent's reply, if one came within `limit`.
    fn reply_within(&mut self, limit: Duration) -> Option<Reply>;
    /// How long the app has been asking.
    fn waited(&self) -> Duration;
}

/// Asks the agent to show its window until it replies, for at most `HANDOVER_LIMIT`, and gives
/// its reply, or `None` where none came.
pub fn hand_over(asking: &mut impl Asking) -> Option<Reply> {
    for _ask in 0..ASKS_MAX {
        asking.ask();
        if let Some(reply) = asking.reply_within(ASK_INTERVAL) {
            return Some(reply);
        }
        if asking.waited() >= HANDOVER_LIMIT {
            return None;
        }
    }
    None
}

type CFNotificationCenterRef = *mut c_void;
type CFNotificationCallback = extern "C" fn(
    center: CFNotificationCenterRef,
    observer: *mut c_void,
    name: CFStringRef,
    object: *const c_void,
    user_info: *const c_void,
);
/// `CFNotificationSuspensionBehaviorDeliverImmediately`, so an agent with no window, which macOS
/// treats as inactive, still hears the request.
const SUSPENSION_BEHAVIOR_DELIVER_IMMEDIATELY: isize = 4;
/// `kCFNotificationDeliverImmediately`.
const NOTIFICATION_DELIVER_IMMEDIATELY: usize = 1;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFNotificationCenterGetDistributedCenter() -> CFNotificationCenterRef;
    fn CFNotificationCenterAddObserver(
        center: CFNotificationCenterRef,
        observer: *const c_void,
        call_back: CFNotificationCallback,
        name: CFStringRef,
        object: *const c_void,
        suspension_behavior: isize,
    );
    fn CFNotificationCenterRemoveObserver(
        center: CFNotificationCenterRef,
        observer: *const c_void,
        name: CFStringRef,
        object: *const c_void,
    );
    fn CFNotificationCenterPostNotificationWithOptions(
        center: CFNotificationCenterRef,
        name: CFStringRef,
        object: *const c_void,
        user_info: *const c_void,
        options: usize,
    );
}

/// The names of the request and of the two replies.
struct Names {
    show: CFString,
    shown: CFString,
    failed: CFString,
}

impl Names {
    fn of(label: &Label) -> Self {
        let name = |suffix: &str| CFString::new(&format!("{}.{suffix}", label.as_str()));
        Self {
            show: name("show"),
            shown: name("shown"),
            failed: name("failed"),
        }
    }
}

fn post(name: &CFString) {
    // SAFETY: the center is the process's own, and `name` lives across the call.
    unsafe {
        CFNotificationCenterPostNotificationWithOptions(
            CFNotificationCenterGetDistributedCenter(),
            name.as_concrete_TypeRef(),
            std::ptr::null(),
            std::ptr::null(),
            NOTIFICATION_DELIVER_IMMEDIATELY,
        );
    }
}

/// Calls `callback` with `observer` each time `name` is posted, until `observe_end`.
///
/// # Safety
///
/// `observer` must point at what `callback` reads for as long as the observation lasts, and the
/// observation must end with `observe_end` before it no longer does.
unsafe fn observe(name: &CFString, observer: *const c_void, callback: CFNotificationCallback) {
    // SAFETY: the caller keeps `observer` valid for the observation, and the center is the
    // process's own.
    unsafe {
        CFNotificationCenterAddObserver(
            CFNotificationCenterGetDistributedCenter(),
            observer,
            callback,
            name.as_concrete_TypeRef(),
            std::ptr::null(),
            SUSPENSION_BEHAVIOR_DELIVER_IMMEDIATELY,
        );
    }
}

/// Ends the observation of `name` that `observe` made for `observer`.
fn observe_end(name: &CFString, observer: *const c_void) {
    // SAFETY: removing an observation reads none of `observer`, and removing one that is gone
    // does nothing.
    unsafe {
        CFNotificationCenterRemoveObserver(
            CFNotificationCenterGetDistributedCenter(),
            observer,
            name.as_concrete_TypeRef(),
            std::ptr::null(),
        );
    }
}

/// The opened app's side over distributed notifications, which runs the main thread's run loop
/// while it waits, since a notification arrives only through it.
pub struct Notifications {
    names: Names,
    started: Instant,
    /// The reply, set by `notifications_shown` or `notifications_failed`, which the observers'
    /// pointer reaches. Boxed, so the pointer stays valid while `self` moves.
    reply: Box<Cell<Option<Reply>>>,
}

impl Notifications {
    pub fn new(label: &Label) -> Self {
        let notifications = Self {
            names: Names::of(label),
            started: Instant::now(),
            reply: Box::new(Cell::new(None)),
        };
        let observer = notifications.observer();
        // SAFETY: the observer is the boxed reply, which outlives both observations, since
        // `drop` ends them before the box goes.
        unsafe {
            observe(&notifications.names.shown, observer, notifications_shown);
            observe(&notifications.names.failed, observer, notifications_failed);
        }
        notifications
    }

    fn observer(&self) -> *const c_void {
        std::ptr::from_ref::<Cell<Option<Reply>>>(&self.reply).cast()
    }
}

extern "C" fn notifications_shown(
    _center: CFNotificationCenterRef,
    observer: *mut c_void,
    _name: CFStringRef,
    _object: *const c_void,
    _user_info: *const c_void,
) {
    notifications_replied(observer, Reply::Shown);
}

extern "C" fn notifications_failed(
    _center: CFNotificationCenterRef,
    observer: *mut c_void,
    _name: CFStringRef,
    _object: *const c_void,
    _user_info: *const c_void,
) {
    notifications_replied(observer, Reply::Failed);
}

fn notifications_replied(observer: *mut c_void, reply: Reply) {
    // SAFETY: the observer is the boxed reply of a live `Notifications`, on the thread that made
    // it, whose run loop delivers the notification.
    let replied = unsafe { &*observer.cast::<Cell<Option<Reply>>>() };
    replied.set(Some(reply));
}

impl Asking for Notifications {
    fn ask(&mut self) {
        post(&self.names.show);
    }

    fn reply_within(&mut self, limit: Duration) -> Option<Reply> {
        // SAFETY: the default mode is a constant of CoreFoundation's.
        let mode = unsafe { kCFRunLoopDefaultMode };
        let result = CFRunLoop::run_in_mode(mode, limit, true);
        if result == CFRunLoopRunResult::Finished {
            // A run loop with nothing to wait on returns at once, so the wait takes its time
            // here instead.
            std::thread::sleep(limit);
        }
        self.reply.get()
    }

    fn waited(&self) -> Duration {
        self.started.elapsed()
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        let observer = self.observer();
        observe_end(&self.names.shown, observer);
        observe_end(&self.names.failed, observer);
    }
}

/// The agent's side: shows the window with `show` whenever an opened app asks, and replies
/// shown once it is up, or shows the user why it is not and replies failed. It lasts as long as
/// the app.
pub fn listen(
    label: &Label,
    show: fn(&mut App) -> Result<(), String>,
    alerting: Box<dyn Alerting>,
    cx: &mut App,
) {
    let listening = Box::new(Listening {
        application: cx.to_async(),
        show,
        alerting: std::cell::RefCell::new(alerting),
        names: Names::of(label),
    });
    // SAFETY: the observer is the boxed state, which the app keeps as a global until it ends,
    // when its drop ends the observation, and the main thread, which observes, delivers each
    // notification.
    unsafe {
        observe(
            &listening.names.show,
            std::ptr::from_ref::<Listening>(&listening).cast(),
            listen_requested,
        );
    }
    cx.set_global(Listened { listening });
}

struct Listening {
    application: AsyncApp,
    show: fn(&mut App) -> Result<(), String>,
    alerting: std::cell::RefCell<Box<dyn Alerting>>,
    names: Names,
}

/// Keeps the agent's state for as long as it observes requests, which is until the app ends.
struct Listened {
    listening: Box<Listening>,
}

impl Global for Listened {}

impl Drop for Listened {
    fn drop(&mut self) {
        observe_end(
            &self.listening.names.show,
            std::ptr::from_ref::<Listening>(&self.listening).cast(),
        );
    }
}

extern "C" fn listen_requested(
    _center: CFNotificationCenterRef,
    observer: *mut c_void,
    _name: CFStringRef,
    _object: *const c_void,
    _user_info: *const c_void,
) {
    // SAFETY: the observer is the boxed state the app keeps as a global, and the main thread
    // delivers the notification outside any update of the app.
    let listening = unsafe { &*observer.cast::<Listening>() };
    match listening.application.update(listening.show) {
        Ok(()) => post(&listening.names.shown),
        Err(reason) => {
            eprintln!("Flightdeck's agent could not show its window: {reason}");
            let noticed = listening
                .alerting
                .borrow_mut()
                .notice("Flightdeck could not open its window", &reason);
            if let Err(error) = noticed {
                eprintln!("Flightdeck could not show its alert: {error}");
            }
            post(&listening.names.failed);
        }
    }
}
