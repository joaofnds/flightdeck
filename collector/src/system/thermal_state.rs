//! Foundation's four thermal states are independent of the five notification levels.

use std::ffi::{c_char, c_void};
use std::io;

pub(super) fn read() -> io::Result<u8> {
    // The collector has no Cocoa event loop to drain autoreleased objects.
    let _pool = AutoreleasePool(unsafe { objc_autoreleasePoolPush() });
    let class = unsafe { objc_getClass(c"NSProcessInfo".as_ptr()) };
    if class.is_null() {
        return Err(io::ErrorKind::NotFound.into());
    }

    // objc/message.h requires the exact method signature for each send. NSProcessInfo.h
    // declares +processInfo as an object and -thermalState as an NSInteger.
    let process_info = unsafe { std::mem::transmute::<Message, ProcessInfo>(objc_msgSend) };
    let thermal_state = unsafe { std::mem::transmute::<Message, ThermalState>(objc_msgSend) };
    let info = unsafe { process_info(class, sel_registerName(c"processInfo".as_ptr())) };
    if info.is_null() {
        return Err(io::ErrorKind::NotFound.into());
    }

    let state = unsafe { thermal_state(info, sel_registerName(c"thermalState".as_ptr())) };
    read_state(state)
}

fn read_state(state: isize) -> io::Result<u8> {
    if state > 3 {
        return Err(io::ErrorKind::InvalidData.into());
    }

    u8::try_from(state).map_err(|_| io::ErrorKind::InvalidData.into())
}

struct AutoreleasePool(*mut c_void);

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

type Message = unsafe extern "C" fn();
type ProcessInfo = unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void;
type ThermalState = unsafe extern "C" fn(*mut c_void, *const c_void) -> isize;

#[link(name = "Foundation", kind = "framework")]
#[link(name = "objc")]
unsafe extern "C" {
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_foundation_thermal_states_reach_the_recording() {
        // Check the four NSProcessInfo values and both neighboring invalid codes.
        // Pressure level 4 is valid for notifications alone.
        assert_eq!(
            read_state(-1).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(read_state(0).unwrap(), 0);
        assert_eq!(read_state(1).unwrap(), 1);
        assert_eq!(read_state(2).unwrap(), 2);
        assert_eq!(read_state(3).unwrap(), 3);
        assert_eq!(
            read_state(4).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
