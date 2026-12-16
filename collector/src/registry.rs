//! Reading I/O Registry entries and their CoreFoundation properties.

use std::ffi::{CStr, CString, c_char, c_ulong, c_void};
use std::io;

/// An I/O Registry entry this module owns a reference to.
pub(crate) struct Entry(u32);

impl Entry {
    /// The entry's identity across tasks for this boot.
    pub(crate) fn registry_id(&self) -> io::Result<u64> {
        registry_id(self.0)
    }

    /// A retained entry can still have properties after its service has detached.
    pub(crate) fn attached(&self) -> bool {
        unsafe { IORegistryEntryInPlane(self.0, c"IOService".as_ptr()) != 0 }
    }

    /// The first entry named `name`, or an error naming `what` where the registry has none.
    pub(crate) fn named(name: &CStr, what: &str) -> io::Result<Self> {
        Self::matching(unsafe { IOServiceNameMatching(name.as_ptr()) })
            .map_err(|error| matching_error(error, what))
    }

    /// The first entry of class `class`, or an error naming `what` where the registry has none.
    pub(crate) fn of_class(class: &CStr, what: &str) -> io::Result<Self> {
        Self::find_class(class).map_err(|error| matching_error(error, what))
    }

    /// Like `of_class`, without allocating a message when a tick retries a missing source.
    pub(crate) fn find_class(class: &CStr) -> io::Result<Self> {
        Self::matching(unsafe { IOServiceMatching(class.as_ptr()) })
    }

    fn matching(matching: *mut c_void) -> io::Result<Self> {
        if matching.is_null() {
            return Err(io::ErrorKind::OutOfMemory.into());
        }

        // IOServiceGetMatchingService consumes the matching dictionary.
        let entry = Self(unsafe { IOServiceGetMatchingService(0, matching) });

        if entry.0 == 0 {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(entry)
    }

    /// The property `key`, or none where the entry has no such property.
    fn property(&self, key: &Key) -> Option<Owned> {
        let value = Owned(unsafe {
            IORegistryEntryCreateCFProperty(self.0, (key.0).0, std::ptr::null(), 0)
        });

        if value.0.is_null() {
            return None;
        }
        Some(value)
    }

    /// The bytes of the data property `key`, or none where the entry has no such property or
    /// it holds something other than data.
    pub(crate) fn data(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        let Some(value) = self.property(&Key::new(key)?) else {
            return Ok(None);
        };
        if unsafe { CFGetTypeID(value.0) } != unsafe { CFDataGetTypeID() } {
            return Ok(None);
        }
        let length = usize::try_from(unsafe { CFDataGetLength(value.0) })
            .map_err(|error| io::Error::other(error.to_string()))?;
        if length == 0 {
            return Ok(Some(Vec::new()));
        }
        let pointer = unsafe { CFDataGetBytePtr(value.0) };
        if pointer.is_null() {
            return Ok(None);
        }
        // CFData holds `length` bytes at `pointer` for as long as `value` keeps it alive.
        Ok(Some(
            unsafe { std::slice::from_raw_parts(pointer, length) }.to_vec(),
        ))
    }

    /// The whole number the property `key` holds, or none where the entry has no such
    /// property, it holds no number, or it holds a negative one.
    pub(crate) fn count(&self, key: &str) -> io::Result<Option<u64>> {
        let Some(value) = self.property(&Key::new(key)?) else {
            return Ok(None);
        };
        Ok(number_count(value.0))
    }

    /// The whole-number values the dictionary property `key` holds under each of `names`,
    /// each none where the dictionary lacks it, holds no number there, or holds a negative
    /// one. The whole array is none where the entry has no such dictionary.
    pub(crate) fn dictionary_counts<const N: usize>(
        &self,
        key: &Key,
        names: &[Key; N],
    ) -> Option<[Option<u64>; N]> {
        let dictionary = self.property(key)?;
        if unsafe { CFGetTypeID(dictionary.0) } != unsafe { CFDictionaryGetTypeID() } {
            return None;
        }
        let mut counts = [None; N];
        for (name, count) in names.iter().zip(counts.iter_mut()) {
            *count = dictionary_count(dictionary.0, name);
        }
        Some(counts)
    }
}

/// The service's identity across tasks for this boot, reported if unavailable.
pub(crate) fn registry_id(entry: u32) -> io::Result<u64> {
    let mut identity = 0;
    let status = unsafe { IORegistryEntryGetRegistryEntryID(entry, &raw mut identity) };
    if status != 0 {
        crate::diagnostics::error(format_args!(
            "collector: registry ID lookup failed: {status:#x}"
        ));
        return Err(io::ErrorKind::Other.into());
    }
    if identity == 0 {
        crate::diagnostics::error(format_args!("collector: registry returned an empty ID"));
        return Err(io::ErrorKind::InvalidData.into());
    }

    Ok(identity)
}

fn matching_error(error: io::Error, what: &str) -> io::Error {
    match error.kind() {
        io::ErrorKind::NotFound => {
            io::Error::new(error.kind(), format!("the I/O Registry has no {what}"))
        }
        io::ErrorKind::OutOfMemory => {
            io::Error::new(error.kind(), "the registry returned no matching dictionary")
        }
        _ => error,
    }
}

/// The whole number `dictionary` holds under `name`, or none where it is not a dictionary,
/// lacks the name, holds no number there, or holds a negative one.
fn dictionary_count(dictionary: *const c_void, name: &Key) -> Option<u64> {
    if dictionary.is_null() {
        return None;
    }
    if unsafe { CFGetTypeID(dictionary) } != unsafe { CFDictionaryGetTypeID() } {
        return None;
    }
    // The dictionary keeps the value alive, and the value is not ours to release.
    let value = unsafe { CFDictionaryGetValue(dictionary, (name.0).0) };
    if value.is_null() {
        return None;
    }
    number_count(value)
}

/// The whole number `value` holds, or none where it is no number or a negative one.
fn number_count(value: *const c_void) -> Option<u64> {
    if unsafe { CFGetTypeID(value) } != unsafe { CFNumberGetTypeID() } {
        return None;
    }
    let mut number: i64 = 0;
    let exact =
        unsafe { CFNumberGetValue(value, NUMBER_SINT64, std::ptr::from_mut(&mut number).cast()) };
    if exact == 0 {
        return None;
    }
    u64::try_from(number).ok()
}

impl Drop for Entry {
    fn drop(&mut self) {
        if self.0 != 0 {
            let status = unsafe { IOObjectRelease(self.0) };
            if status != 0 {
                crate::diagnostics::error(format_args!(
                    "collector: registry entry release failed: {status:#x}"
                ));
            }
        }
    }
}

/// A property name, made once so a reader that runs each second does not remake it.
pub(crate) struct Key(Owned);

impl Key {
    pub(crate) fn new(name: &str) -> io::Result<Self> {
        Ok(Self(Owned::string(name)?))
    }
}

/// A CoreFoundation object this module owns a reference to.
struct Owned(*const c_void);

impl Owned {
    fn string(value: &str) -> io::Result<Self> {
        let value = CString::new(value).map_err(|error| io::Error::other(error.to_string()))?;
        let string = Self(unsafe {
            CFStringCreateWithCString(std::ptr::null(), value.as_ptr(), UTF8_ENCODING)
        });

        if string.0.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "CFStringCreateWithCString returned no string",
            ));
        }
        Ok(string)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

const UTF8_ENCODING: u32 = 0x0800_0100;
const NUMBER_SINT64: isize = 4;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceNameMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(port: u32, matching: *mut c_void) -> u32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IORegistryEntryGetRegistryEntryID(entry: u32, identity: *mut u64) -> i32;
    fn IORegistryEntryInPlane(entry: u32, plane: *const c_char) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: *const c_void,
        allocator: *const c_void,
        options: u32,
    ) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        value: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFRelease(value: *const c_void);
    fn CFGetTypeID(value: *const c_void) -> c_ulong;
    fn CFDataGetTypeID() -> c_ulong;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFDictionaryGetTypeID() -> c_ulong;
    fn CFDictionaryGetValue(dictionary: *const c_void, key: *const c_void) -> *const c_void;
    fn CFNumberGetTypeID() -> c_ulong;
    fn CFNumberGetValue(number: *const c_void, kind: isize, value: *mut c_void) -> u8;
}
