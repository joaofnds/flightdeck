//! SIGTERM as a Quit. launchd stops a job with SIGTERM, at a bootout and at a logout, so the
//! agent ends then as a Quit ends it, recording stopped, with status 0, which `KeepAlive` leaves
//! stopped. The signal's handler only writes a byte to a pipe, which is all a handler may safely
//! do, and the run loop of the thread that installed it reads the pipe and calls back there.

use std::ffi::{c_int, c_void};
use std::io;
use std::sync::atomic::{AtomicI32, Ordering};

use core_foundation::base::TCFType;
use core_foundation::filedescriptor::{
    CFFileDescriptor, CFFileDescriptorContext, CFFileDescriptorRef, kCFFileDescriptorReadCallBack,
};
use core_foundation::runloop::{CFRunLoop, CFRunLoopSource, kCFRunLoopCommonModes};
use gpui::{App, Global};

#[cfg(test)]
#[path = "agent_termination_tests.rs"]
mod tests;

/// Quits the app, from its main thread, each time the process receives SIGTERM, for as long as
/// the app runs.
pub fn quit_on_terminate(cx: &mut App) -> io::Result<()> {
    let application = cx.to_async();
    let termination = Termination::install(Box::new(move || application.update(|cx| cx.quit())))?;
    cx.set_global(Installed {
        _termination: termination,
    });
    Ok(())
}

struct Installed {
    _termination: Termination,
}

impl Global for Installed {}

/// The pipe's write end, which the handler writes to, or -1 while no `Termination` lives.
static TERMINATION_WRITE: AtomicI32 = AtomicI32::new(-1);

/// Calls `on_terminate` on the installing thread's run loop each time the process receives
/// SIGTERM, until it is dropped, on that thread, when SIGTERM ends the process again.
pub struct Termination {
    descriptor: CFFileDescriptor,
    source: CFRunLoopSource,
    write: c_int,
    /// SIGTERM's handling before, which the drop puts back.
    previous: Sigaction,
    /// What the read callback calls, which the descriptor's context points at. Boxed, so the
    /// pointer stays valid while `self` moves.
    _on_terminate: Box<Box<dyn Fn()>>,
}

impl Termination {
    pub fn install(on_terminate: Box<dyn Fn()>) -> io::Result<Self> {
        let mut ends = [0; 2];
        // SAFETY: `ends` holds the two descriptors pipe writes.
        if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let [read, write] = ends;
        for end in ends {
            install_descriptor_flags(end)?;
        }
        let on_terminate = Box::new(on_terminate);
        let context = CFFileDescriptorContext {
            version: 0,
            info: std::ptr::from_ref::<Box<dyn Fn()>>(&on_terminate)
                .cast_mut()
                .cast(),
            retain: None,
            release: None,
            copyDescription: None,
        };
        let descriptor = CFFileDescriptor::new(read, true, install_read, Some(&context))
            .ok_or_else(|| io::Error::other("CoreFoundation made no descriptor of the pipe"))?;
        let source = descriptor
            .to_run_loop_source(0)
            .ok_or_else(|| io::Error::other("CoreFoundation made no run loop source"))?;
        // SAFETY: the common modes are a constant of CoreFoundation's.
        CFRunLoop::get_current().add_source(&source, unsafe { kCFRunLoopCommonModes });
        descriptor.enable_callbacks(kCFFileDescriptorReadCallBack);
        TERMINATION_WRITE.store(write, Ordering::SeqCst);
        let previous = install_handler(&Sigaction {
            handler: Some(install_signalled),
            sa_mask: 0,
            sa_flags: libc::SA_RESTART,
        })?;
        Ok(Self {
            descriptor,
            source,
            write,
            previous,
            _on_terminate: on_terminate,
        })
    }
}

/// Makes `descriptor` non-blocking, so neither the handler nor the callback waits on the pipe,
/// and closed in the programs the app starts.
fn install_descriptor_flags(descriptor: c_int) -> io::Result<()> {
    // SAFETY: fcntl reads and sets the flags of a descriptor this process holds.
    unsafe {
        let status = libc::fcntl(descriptor, libc::F_GETFL);
        if status < 0 || libc::fcntl(descriptor, libc::F_SETFL, status | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// `struct sigaction` of <sys/signal.h>, with the handler as the function it is, so no cast
/// makes a number of it.
#[repr(C)]
struct Sigaction {
    handler: Option<extern "C" fn(c_int)>,
    sa_mask: u32,
    sa_flags: c_int,
}

const _: () = assert!(std::mem::size_of::<Sigaction>() == 16);
const _: () = assert!(std::mem::offset_of!(Sigaction, sa_mask) == 8);
const _: () = assert!(std::mem::offset_of!(Sigaction, sa_flags) == 12);

unsafe extern "C" {
    fn sigaction(signal: c_int, action: *const Sigaction, previous: *mut Sigaction) -> c_int;
}

/// Sets SIGTERM's handling to `action` and gives the handling it replaced. A handler, unlike an
/// ignored signal, is reset at an exec, so the programs the app starts still end on SIGTERM.
fn install_handler(action: &Sigaction) -> io::Result<Sigaction> {
    let mut previous = std::mem::MaybeUninit::<Sigaction>::uninit();
    // SAFETY: sigaction reads the whole `action` and writes the whole `previous`, and the
    // handler it installs is async-signal-safe.
    if unsafe { sigaction(libc::SIGTERM, action, previous.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful sigaction wrote `previous`.
    Ok(unsafe { previous.assume_init() })
}

/// Writes one byte to the pipe, keeping `errno` as the interrupted code left it.
extern "C" fn install_signalled(_signal: c_int) {
    let write = TERMINATION_WRITE.load(Ordering::SeqCst);
    if write < 0 {
        return;
    }
    // SAFETY: `__error`, `write` and the reads and writes of `errno` are async-signal-safe, and
    // a full pipe only drops a byte that would say again what one byte says.
    unsafe {
        let errno = *libc::__error();
        let byte = 1_u8;
        libc::write(write, std::ptr::from_ref(&byte).cast(), 1);
        *libc::__error() = errno;
    }
}

/// Empties the pipe, calls back and listens again.
extern "C" fn install_read(descriptor: CFFileDescriptorRef, _types: usize, info: *mut c_void) {
    // SAFETY: the descriptor is the live pipe's read end, and `info` the boxed callback its
    // `Termination` holds.
    let (descriptor, on_terminate) = unsafe {
        (
            CFFileDescriptor::wrap_under_get_rule(descriptor),
            &*info.cast_const().cast::<Box<dyn Fn()>>(),
        )
    };
    let mut bytes = [0_u8; 64];
    for _read in 0..64 {
        // SAFETY: reads at most the buffer's length into it.
        let read = unsafe {
            libc::read(
                std::os::fd::AsRawFd::as_raw_fd(&descriptor),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
            )
        };
        if read <= 0 {
            break;
        }
    }
    descriptor.enable_callbacks(kCFFileDescriptorReadCallBack);
    on_terminate();
}

impl Drop for Termination {
    fn drop(&mut self) {
        if let Err(error) = install_handler(&self.previous) {
            eprintln!("Flightdeck could not restore SIGTERM's handling: {error}");
        }
        TERMINATION_WRITE.store(-1, Ordering::SeqCst);
        // SAFETY: the run loop and the source are live, and removing an absent source is a no-op.
        unsafe {
            core_foundation::runloop::CFRunLoopRemoveSource(
                CFRunLoop::get_current().as_concrete_TypeRef(),
                self.source.as_concrete_TypeRef(),
                kCFRunLoopCommonModes,
            );
        }
        // Invalidating closes the read end, which the descriptor owns.
        self.descriptor.invalidate();
        // SAFETY: the write end is this `Termination`'s own, and no handler writes to it now.
        if unsafe { libc::close(self.write) } != 0 {
            eprintln!(
                "Flightdeck could not close its SIGTERM pipe: {}",
                io::Error::last_os_error()
            );
        }
    }
}
