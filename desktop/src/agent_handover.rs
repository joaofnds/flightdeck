//! How an opened app hands the window over to the agent: it posts the distributed notification
//! `<label>.show` until the agent, once its window is up, answers `<label>.shown`. The names
//! carry the agent's label, so no other build's agent hears them. Distributed notifications reach
//! only the user's own session and need no permission.

use std::cell::Cell;
use std::ffi::c_void;
use std::time::Duration;

use core_foundation::base::TCFType;
use core_foundation::runloop::{CFRunLoop, CFRunLoopRunResult, kCFRunLoopDefaultMode};
use core_foundation::string::{CFString, CFStringRef};
use gpui::{App, AsyncApp, Global};

#[cfg(test)]
#[path = "agent_handover_tests.rs"]
mod tests;

/// How long the opened app waits for an answer before it asks again, which covers a notification
/// posted before the agent listened.
pub const ASK_INTERVAL: Duration = Duration::from_millis(100);
/// How many times the opened app asks, 30 s in all, which covers an agent that reads its
/// recording's newest hour before its window can open.
pub const ASKS_MAX: u32 = 300;

/// The opened app's side of the handover.
pub trait Asking {
    /// Asks the agent to show its window.
    fn ask(&mut self);
    /// Whether the agent answered within `limit`.
    fn answered_within(&mut self, limit: Duration) -> bool;
}

/// Asks the agent to show its window until it answers, at most `ASKS_MAX` times.
pub fn hand_over(asking: &mut impl Asking) -> Result<(), String> {
    for _ask in 0..ASKS_MAX {
        asking.ask();
        if asking.answered_within(ASK_INTERVAL) {
            return Ok(());
        }
    }
    let waited = ASK_INTERVAL.saturating_mul(ASKS_MAX).as_secs();
    Err(format!(
        "Flightdeck's agent did not show its window within {waited} s"
    ))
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

fn request_name(label: &str) -> CFString {
    CFString::new(&format!("{label}.show"))
}

fn answer_name(label: &str) -> CFString {
    CFString::new(&format!("{label}.shown"))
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

/// The opened app's side over distributed notifications, which runs the main thread's run loop
/// while it waits, since a notification arrives only through it.
pub struct Notifications {
    request: CFString,
    answer: CFString,
    /// Whether the answer came, set by `notifications_answered`, which the observer's pointer
    /// reaches. Boxed, so the pointer stays valid while `self` moves.
    answered: Box<Cell<bool>>,
}

impl Notifications {
    pub fn new(label: &str) -> Self {
        let notifications = Self {
            request: request_name(label),
            answer: answer_name(label),
            answered: Box::new(Cell::new(false)),
        };
        // SAFETY: the observer is the boxed flag, which outlives the observation, since `drop`
        // removes it before the box goes.
        unsafe {
            CFNotificationCenterAddObserver(
                CFNotificationCenterGetDistributedCenter(),
                notifications.observer(),
                notifications_answered,
                notifications.answer.as_concrete_TypeRef(),
                std::ptr::null(),
                SUSPENSION_BEHAVIOR_DELIVER_IMMEDIATELY,
            );
        }
        notifications
    }

    fn observer(&self) -> *const c_void {
        std::ptr::from_ref::<Cell<bool>>(&self.answered).cast()
    }
}

extern "C" fn notifications_answered(
    _center: CFNotificationCenterRef,
    observer: *mut c_void,
    _name: CFStringRef,
    _object: *const c_void,
    _user_info: *const c_void,
) {
    // SAFETY: the observer is the boxed flag of a live `Notifications`, on the thread that made
    // it, whose run loop delivers the notification.
    let answered = unsafe { &*observer.cast::<Cell<bool>>() };
    answered.set(true);
}

impl Asking for Notifications {
    fn ask(&mut self) {
        post(&self.request);
    }

    fn answered_within(&mut self, limit: Duration) -> bool {
        // SAFETY: the default mode is a constant of CoreFoundation's.
        let mode = unsafe { kCFRunLoopDefaultMode };
        let result = CFRunLoop::run_in_mode(mode, limit, true);
        if result == CFRunLoopRunResult::Finished {
            // A run loop with nothing to wait on returns at once, so the wait takes its time
            // here instead.
            std::thread::sleep(limit);
        }
        self.answered.get()
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        // SAFETY: removes the observation `new` added, while its flag still lives.
        unsafe {
            CFNotificationCenterRemoveObserver(
                CFNotificationCenterGetDistributedCenter(),
                self.observer(),
                self.answer.as_concrete_TypeRef(),
                std::ptr::null(),
            );
        }
    }
}

/// The agent's side: shows the window with `show` whenever an opened app asks, and answers
/// once it is up. It lasts as long as the app.
pub fn answer(label: &str, show: fn(&mut App), cx: &mut App) {
    let answering = Box::new(Answering {
        application: cx.to_async(),
        show,
        request: request_name(label),
        answer: answer_name(label),
    });
    // SAFETY: the observer is the boxed state, which the app keeps as a global until it ends,
    // and the main thread, which adds the observation, delivers each notification.
    unsafe {
        CFNotificationCenterAddObserver(
            CFNotificationCenterGetDistributedCenter(),
            std::ptr::from_ref::<Answering>(&answering).cast(),
            answer_requested,
            answering.request.as_concrete_TypeRef(),
            std::ptr::null(),
            SUSPENSION_BEHAVIOR_DELIVER_IMMEDIATELY,
        );
    }
    cx.set_global(Answer { answering });
}

struct Answering {
    application: AsyncApp,
    show: fn(&mut App),
    request: CFString,
    answer: CFString,
}

/// Keeps the agent's state for as long as it observes requests, which is until the app ends.
struct Answer {
    answering: Box<Answering>,
}

impl Global for Answer {}

impl Drop for Answer {
    fn drop(&mut self) {
        // SAFETY: removes the observation `answer` added, while its state still lives.
        unsafe {
            CFNotificationCenterRemoveObserver(
                CFNotificationCenterGetDistributedCenter(),
                std::ptr::from_ref::<Answering>(&self.answering).cast(),
                self.answering.request.as_concrete_TypeRef(),
                std::ptr::null(),
            );
        }
    }
}

extern "C" fn answer_requested(
    _center: CFNotificationCenterRef,
    observer: *mut c_void,
    _name: CFStringRef,
    _object: *const c_void,
    _user_info: *const c_void,
) {
    // SAFETY: the observer is the boxed state the app keeps as a global, and the main thread
    // delivers the notification outside any update of the app.
    let answering = unsafe { &*observer.cast::<Answering>() };
    answering.application.update(answering.show);
    post(&answering.answer);
}
