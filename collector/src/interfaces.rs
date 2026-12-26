use std::ffi::{c_char, c_int, c_uint};
use std::io;
use std::mem::offset_of;

use crate::kernel::sysctl;
use crate::push_without_growing;

pub struct Interfaces {
    buffer: Vec<u8>,
    readings: Vec<Interface>,
    failed: bool,
}

/// A routing dump can outgrow its buffer even when recording has plenty of disk space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    DumpTooLarge(usize),
    Native(i32),
    InvalidMessage,
    InvalidLink(u16),
    InvalidName,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interface {
    pub index: u16,
    pub name: Name,
    pub received_bytes: u64,
    pub sent_bytes: u64,
    pub received_packets: u64,
    pub sent_packets: u64,
    pub receive_errors: u64,
    pub send_errors: u64,
    pub receive_drops: u64,
}

/// An interface's name, UTF-8 of up to `IFNAMSIZ` bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Name {
    bytes: [u8; IFNAMSIZ],
    length: usize,
}

impl Name {
    /// Takes `name`, or an error where it is past `IFNAMSIZ` bytes or not UTF-8.
    fn new(name: &[u8]) -> Result<Self, ReadError> {
        if name.len() > IFNAMSIZ || std::str::from_utf8(name).is_err() {
            return Err(ReadError::InvalidName);
        }

        let mut bytes = [0; IFNAMSIZ];
        bytes[..name.len()].copy_from_slice(name);
        Ok(Self {
            bytes,
            length: name.len(),
        })
    }

    /// The name the first `length` of `bytes` hold, or `None` where `length` passes them or
    /// they are not UTF-8. It allocates no error, so a refusal costs a tick nothing.
    #[must_use]
    pub fn from_bytes(bytes: [u8; IFNAMSIZ], length: usize) -> Option<Self> {
        let name = bytes.get(..length)?;
        if std::str::from_utf8(name).is_err() {
            return None;
        }

        if bytes[length..].iter().any(|&byte| byte != 0) {
            return None;
        }

        Some(Self { bytes, length })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        assert!(self.length <= IFNAMSIZ);

        match std::str::from_utf8(&self.bytes[..self.length]) {
            Ok(name) => name,
            Err(error) => unreachable!("{error}"),
        }
    }
}

impl std::fmt::Debug for Name {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Default for Interfaces {
    fn default() -> Self {
        Self::with_dump_size(DUMP_SIZE)
    }
}

/// The most bytes of the routing dump of every interface the collector reads, sixteen times
/// the 15,920 bytes the dump of 30 interfaces took on the Mac this was measured on.
const DUMP_SIZE: usize = 256 * 1024;

/// The most interfaces a dump of `dump_size` bytes holds. Each interface read takes a whole
/// header of the dump, so the division floors, since a header cut off by the end of the dump
/// is no interface.
fn interface_count_max(dump_size: usize) -> usize {
    dump_size / size_of::<IfMsghdr2>()
}

impl Interfaces {
    fn with_dump_size(dump_size: usize) -> Self {
        assert!(dump_size > 0);

        Self {
            buffer: vec![0; dump_size],
            readings: Vec::with_capacity(interface_count_max(dump_size)),
            failed: false,
        }
    }

    /// The most interfaces a read finds.
    #[must_use]
    pub fn readings_max(&self) -> usize {
        interface_count_max(self.buffer.len())
    }

    /// The interfaces the last read found. The list is private, since a read fills it within
    /// the room `with_dump_size` gave it and never grows it.
    #[must_use]
    pub fn readings(&self) -> &[Interface] {
        assert!(!self.buffer.is_empty());
        assert!(self.readings.len() <= interface_count_max(self.buffer.len()));

        &self.readings
    }

    /// Distinguishes a failed scan from a complete scan with no external interfaces.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn read(&mut self) -> Result<(), ReadError> {
        assert!(self.readings.capacity() >= interface_count_max(self.buffer.len()));

        let filled = self.read_fill_buffer();
        self.read_dump(filled)
    }

    /// Discard both the previous scan and any partial result from a malformed dump.
    fn read_dump(&mut self, filled: Result<usize, ReadError>) -> Result<(), ReadError> {
        self.readings.clear();
        let result = filled.and_then(|size| {
            let dump = self.buffer.get(..size).ok_or(ReadError::InvalidMessage)?;
            read_messages(dump, &mut self.readings)
        });
        self.failed = result.is_err();
        if self.failed {
            self.readings.clear();
        }
        assert!(self.readings.len() <= interface_count_max(self.buffer.len()));
        result
    }

    /// Fills the buffer with the routing dump of every interface and returns the bytes the
    /// kernel wrote. A dump past the buffer is an error, since the buffer does not grow.
    fn read_fill_buffer(&mut self) -> Result<usize, ReadError> {
        // A buffer of no bytes would have the kernel report the dump's size and write none.
        assert!(!self.buffer.is_empty());

        let mut path = [
            CTL_NET,
            PF_ROUTE,
            ROUTE_PROTOCOL,
            AF_UNSPEC,
            NET_RT_IFLIST2,
            EVERY_INTERFACE,
        ];
        let path_count = match c_uint::try_from(path.len()) {
            Ok(count) => count,
            Err(error) => unreachable!("{error}"),
        };
        let mut size = self.buffer.len();
        let result = unsafe {
            sysctl(
                path.as_mut_ptr(),
                path_count,
                self.buffer.as_mut_ptr().cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if result == 0 {
            return Ok(size);
        }

        match io::Error::last_os_error().raw_os_error() {
            Some(ENOMEM) => Err(ReadError::DumpTooLarge(self.buffer.len())),
            Some(error) => Err(ReadError::Native(error)),
            None => unreachable!("last_os_error always captures an errno"),
        }
    }
}

/// Reads into `readings` the interface each message of `dump` names, skipping loopback and the
/// messages of other kinds. A message the dump cannot hold, that names no interface, or that
/// names one again is an error.
fn read_messages(dump: &[u8], readings: &mut Vec<Interface>) -> Result<(), ReadError> {
    assert!(readings.is_empty());

    let mut offset = 0;
    while offset < dump.len() {
        let Some(header) = dump.get(offset..offset + MESSAGE_PREFIX_SIZE) else {
            return Err(ReadError::InvalidMessage);
        };
        let length = usize::from(u16::from_ne_bytes([
            header[MESSAGE_LENGTH_OFFSET],
            header[MESSAGE_LENGTH_OFFSET + 1],
        ]));
        if length < MESSAGE_PREFIX_SIZE {
            return Err(ReadError::InvalidMessage);
        }
        let Some(message) = dump.get(offset..offset + length) else {
            return Err(ReadError::InvalidMessage);
        };

        if c_int::from(header[MESSAGE_TYPE_OFFSET]) == RTM_IFINFO2 {
            if let Some(interface) = read_interface(message)? {
                // A second holds one count of each interface, so a dump that lists one twice
                // says nothing of it.
                let same =
                    |read: &Interface| read.index == interface.index && read.name == interface.name;
                if readings.iter().any(same) {
                    return Err(ReadError::InvalidMessage);
                }
                push_without_growing(readings, interface);
            }
        }
        offset += length;
    }

    assert!(readings.len() <= interface_count_max(dump.len()));
    Ok(())
}

/// Reads the interface `message` names, or `None` for loopback, whose traffic is not
/// external.
fn read_interface(message: &[u8]) -> Result<Option<Interface>, ReadError> {
    assert!(message.len() >= MESSAGE_PREFIX_SIZE);
    assert_eq!(RTM_IFINFO2, c_int::from(message[MESSAGE_TYPE_OFFSET]));

    let Some(link) = message.get(size_of::<IfMsghdr2>()..) else {
        return Err(ReadError::InvalidMessage);
    };
    let info = unsafe { message.as_ptr().cast::<IfMsghdr2>().read_unaligned() };
    if info.flags & IFF_LOOPBACK != 0 {
        return Ok(None);
    }

    let Some(&name_length) = link.get(offset_of!(SockaddrDl, nlen)) else {
        return Err(ReadError::InvalidLink(info.index));
    };
    let name_offset = offset_of!(SockaddrDl, data);
    let Some(name) = link.get(name_offset..name_offset + usize::from(name_length)) else {
        return Err(ReadError::InvalidLink(info.index));
    };

    let data = info.data;
    Ok(Some(Interface {
        index: info.index,
        name: Name::new(name)?,
        received_bytes: data.ibytes,
        sent_bytes: data.obytes,
        received_packets: data.ipackets,
        sent_packets: data.opackets,
        receive_errors: data.ierrors,
        send_errors: data.oerrors,
        receive_drops: data.iqdrops,
    }))
}

/// The header of an interface's message in a routing dump, as `struct if_msghdr2` declares
/// it without the `ifm_` prefix.
#[repr(C)]
struct IfMsghdr2 {
    msglen: u16,
    version: u8,
    r#type: u8,
    addrs: c_int,
    flags: c_int,
    index: u16,
    snd_len: c_int,
    snd_maxlen: c_int,
    snd_drops: c_int,
    timer: c_int,
    data: IfData64,
}

const _: () = assert!(size_of::<IfMsghdr2>() == 160);
const _: () = assert!(align_of::<IfMsghdr2>() == 4);
const _: () = assert!(offset_of!(IfMsghdr2, msglen) == 0);
const _: () = assert!(offset_of!(IfMsghdr2, r#type) == 3);
const _: () = assert!(offset_of!(IfMsghdr2, addrs) == 4);
const _: () = assert!(offset_of!(IfMsghdr2, flags) == 8);
const _: () = assert!(offset_of!(IfMsghdr2, index) == 12);
const _: () = assert!(offset_of!(IfMsghdr2, data) == 32);

/// Where every routing message keeps its length, two bytes, and its type, one byte, in the
/// fields it starts with, which end where `addrs` starts.
const MESSAGE_LENGTH_OFFSET: usize = offset_of!(IfMsghdr2, msglen);
const MESSAGE_TYPE_OFFSET: usize = offset_of!(IfMsghdr2, r#type);
const MESSAGE_PREFIX_SIZE: usize = offset_of!(IfMsghdr2, addrs);

const _: () = assert!(MESSAGE_LENGTH_OFFSET + size_of::<u16>() <= MESSAGE_PREFIX_SIZE);
const _: () = assert!(MESSAGE_TYPE_OFFSET < MESSAGE_PREFIX_SIZE);

/// An interface's counters, as `struct if_data64` declares it without the `ifi_` prefix,
/// packed to four bytes as the header packs it.
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct IfData64 {
    r#type: u8,
    typelen: u8,
    physical: u8,
    addrlen: u8,
    hdrlen: u8,
    recvquota: u8,
    xmitquota: u8,
    unused1: u8,
    mtu: u32,
    metric: u32,
    baudrate: u64,
    ipackets: u64,
    ierrors: u64,
    opackets: u64,
    oerrors: u64,
    collisions: u64,
    ibytes: u64,
    obytes: u64,
    imcasts: u64,
    omcasts: u64,
    iqdrops: u64,
    noproto: u64,
    recvtiming: u32,
    xmittiming: u32,
    lastchange: [i32; 2], // struct timeval32
}

const _: () = assert!(size_of::<IfData64>() == 128);
const _: () = assert!(align_of::<IfData64>() == 4);
const _: () = assert!(offset_of!(IfData64, ipackets) == 24);
const _: () = assert!(offset_of!(IfData64, ierrors) == 32);
const _: () = assert!(offset_of!(IfData64, opackets) == 40);
const _: () = assert!(offset_of!(IfData64, oerrors) == 48);
const _: () = assert!(offset_of!(IfData64, ibytes) == 64);
const _: () = assert!(offset_of!(IfData64, obytes) == 72);
const _: () = assert!(offset_of!(IfData64, iqdrops) == 96);

/// The link address that follows the header, as `struct sockaddr_dl` declares it without
/// the `sdl_` prefix. The name starts `data` and runs on past the struct.
#[repr(C)]
struct SockaddrDl {
    len: u8,
    family: u8,
    index: u16,
    r#type: u8,
    nlen: u8,
    alen: u8,
    slen: u8,
    data: [c_char; 12],
}

const _: () = assert!(size_of::<SockaddrDl>() == 20);
const _: () = assert!(offset_of!(SockaddrDl, nlen) == 5);
const _: () = assert!(offset_of!(SockaddrDl, data) == 8);

const CTL_NET: c_int = 4;
const PF_ROUTE: c_int = 17;
/// The protocol a `PF_ROUTE` path names third, which sysctl(3) gives as always 0.
const ROUTE_PROTOCOL: c_int = 0;
/// The address family a `PF_ROUTE` path names fourth, where 0 selects every family.
const AF_UNSPEC: c_int = 0;
const NET_RT_IFLIST2: c_int = 6;
/// The interface index a `NET_RT_IFLIST2` path names sixth, where 0 selects every interface.
const EVERY_INTERFACE: c_int = 0;
const RTM_IFINFO2: c_int = 18;
const IFF_LOOPBACK: c_int = 0x8;
pub const IFNAMSIZ: usize = 16;
const ENOMEM: c_int = 12;

#[cfg(test)]
mod tests {
    use std::ffi::c_uint;

    use super::*;

    #[test]
    fn adopts_a_caller_supplied_interface_name() {
        // Goal: deterministic sources supply the same validated name the kernel does.
        // Method: adopt a zero-padded name with an explicit length.
        let mut bytes = [0; IFNAMSIZ];
        bytes[..3].copy_from_slice(b"en0");

        let name = Name::from_bytes(bytes, 3).unwrap();

        assert_eq!("en0", name.as_str());
    }

    #[test]
    fn refuses_a_caller_name_with_nonzero_padding() {
        // Goal: persisted names cannot hide bytes outside their declared text.
        // Method: supply an otherwise valid name with a nonzero trailing byte.
        let mut bytes = [0; IFNAMSIZ];
        bytes[..4].copy_from_slice(b"en0x");

        assert!(Name::from_bytes(bytes, 3).is_none());
    }

    #[test]
    fn refuses_a_caller_name_longer_than_its_buffer() {
        // Goal: a caller cannot name text outside its fixed storage.
        // Method: request one byte past the array.
        assert!(Name::from_bytes([0; IFNAMSIZ], IFNAMSIZ + 1).is_none());
    }

    /// An interface's index and name, as `struct if_nameindex` declares it.
    #[repr(C)]
    struct IfNameindex {
        if_index: c_uint,
        if_name: *mut c_char,
    }

    const _: () = assert!(size_of::<IfNameindex>() == 16);
    const _: () = assert!(offset_of!(IfNameindex, if_index) == 0);
    const _: () = assert!(offset_of!(IfNameindex, if_name) == 8);

    unsafe extern "C" {
        fn if_nameindex() -> *mut IfNameindex;
        fn if_freenameindex(first: *mut IfNameindex);
    }

    fn listed_by_the_system() -> Vec<String> {
        let mut names = Vec::new();
        let first = unsafe { if_nameindex() };
        assert!(!first.is_null());

        let mut entry = first;
        while unsafe { (*entry).if_index } != 0 {
            let name = unsafe { std::ffi::CStr::from_ptr((*entry).if_name) };
            names.push(name.to_string_lossy().into_owned());
            entry = unsafe { entry.add(1) };
        }
        unsafe { if_freenameindex(first) };
        names
    }

    /// A message of `kind` in a routing dump, with `flags`, whose link address names `name`.
    fn message(kind: c_int, flags: c_int, name: &[u8]) -> Vec<u8> {
        let link = size_of::<IfMsghdr2>();
        let link_size = size_of::<SockaddrDl>().max(offset_of!(SockaddrDl, data) + name.len());
        let mut message = vec![0; link + link_size];
        let length = u16::try_from(message.len()).unwrap().to_ne_bytes();
        message[MESSAGE_LENGTH_OFFSET..][..length.len()].copy_from_slice(&length);
        message[MESSAGE_TYPE_OFFSET] = u8::try_from(kind).unwrap();
        let flags = flags.to_ne_bytes();
        message[offset_of!(IfMsghdr2, flags)..][..flags.len()].copy_from_slice(&flags);
        message[link + offset_of!(SockaddrDl, nlen)] = u8::try_from(name.len()).unwrap();
        message[link + offset_of!(SockaddrDl, data)..][..name.len()].copy_from_slice(name);
        message
    }

    /// Sets the length `message` gives itself to `length`.
    fn set_length(message: &mut [u8], length: u16) {
        let length = length.to_ne_bytes();
        message[MESSAGE_LENGTH_OFFSET..][..length.len()].copy_from_slice(&length);
    }

    /// Reads `dump` into room for every interface it could hold.
    fn read_dump(dump: &[u8]) -> Result<Vec<Interface>, ReadError> {
        let mut readings = Vec::with_capacity(interface_count_max(dump.len()));
        read_messages(dump, &mut readings)?;
        Ok(readings)
    }

    /// The names of `readings`, in order.
    fn names(readings: &[Interface]) -> Vec<&str> {
        readings
            .iter()
            .map(|interface| interface.name.as_str())
            .collect()
    }

    /// The type of a message that adds an address to an interface, as net/route.h defines
    /// it.
    const RTM_NEWADDR: c_int = 0xc;

    #[test]
    fn reads_the_interface_a_message_names() {
        // Goal: an interface's message reads as the interface its link address names.
        // Method: read a dump of one message naming en0.
        let dump = message(RTM_IFINFO2, 0, b"en0");

        let read = read_dump(&dump).unwrap();

        assert_eq!(vec!["en0"], names(&read));
    }

    #[test]
    fn reads_every_interface_message_of_a_dump() {
        // Goal: a dump reads as every interface its messages name, in order.
        // Method: read a dump of en0's message, an address message, then en1's.
        let mut dump = message(RTM_IFINFO2, 0, b"en0");
        dump.extend(message(RTM_NEWADDR, 0, b""));
        dump.extend(message(RTM_IFINFO2, 0, b"en1"));

        let read = read_dump(&dump).unwrap();

        assert_eq!(vec!["en0", "en1"], names(&read));
    }

    #[test]
    fn skips_loopback() {
        // Goal: a loopback interface is not read, since its traffic is not external.
        // Method: read a dump of one message flagged as loopback.
        let dump = message(RTM_IFINFO2, IFF_LOOPBACK, b"lo0");

        let read = read_dump(&dump).unwrap();

        assert!(read.is_empty());
    }

    #[test]
    fn skips_a_message_of_another_kind() {
        // Goal: a message that does not describe an interface is not read as one.
        // Method: read a dump of one address message.
        let dump = message(RTM_NEWADDR, 0, b"en0");

        let read = read_dump(&dump).unwrap();

        assert!(read.is_empty());
    }

    #[test]
    fn refuses_a_dump_that_names_an_interface_twice() {
        // Goal: an interface listed twice is an error, never two counts of one interface in a
        // second, which has room for one.
        // Method: read a dump of two messages naming en0.
        let mut dump = message(RTM_IFINFO2, 0, b"en0");
        dump.extend(message(RTM_IFINFO2, 0, b"en0"));

        let read = read_dump(&dump);

        assert_eq!(ReadError::InvalidMessage, read.unwrap_err());
    }

    #[test]
    fn refuses_a_message_shorter_than_its_length_and_type() {
        // Goal: a message whose length does not cover its own length and type is an error,
        // since the dump cannot be read past it.
        // Method: read a dump whose one message gives its length as one byte short of its
        // length and type.
        let mut dump = message(RTM_IFINFO2, 0, b"en0");
        set_length(&mut dump, u16::try_from(MESSAGE_PREFIX_SIZE - 1).unwrap());

        let read = read_dump(&dump);

        assert_eq!(ReadError::InvalidMessage, read.unwrap_err());
    }

    #[test]
    fn refuses_a_message_that_runs_past_the_dump() {
        // Goal: a message longer than what is left of the dump is an error, never a dump read
        // as ending there.
        // Method: read a dump whose one message gives its length as four bytes more than it
        // has.
        let mut dump = message(RTM_IFINFO2, 0, b"en0");
        let length = u16::try_from(dump.len() + 4).unwrap();
        set_length(&mut dump, length);

        let read = read_dump(&dump);

        assert_eq!(ReadError::InvalidMessage, read.unwrap_err());
    }

    #[test]
    fn refuses_a_dump_that_ends_inside_a_message_length_and_type() {
        // Goal: bytes after the last message too few to give a length and a type are an
        // error, never ignored.
        // Method: read a dump of one message and two more bytes.
        let mut dump = message(RTM_IFINFO2, 0, b"en0");
        dump.extend([0, 0]);

        let read = read_dump(&dump);

        assert_eq!(ReadError::InvalidMessage, read.unwrap_err());
    }

    #[test]
    fn refuses_an_interface_message_shorter_than_its_header() {
        // Goal: an interface's message too short for its header is an error, never a read past
        // the message.
        // Method: read a dump whose interface message ends one byte short of its header.
        let mut dump = message(RTM_IFINFO2, 0, b"en0");
        let length = size_of::<IfMsghdr2>() - 1;
        dump.truncate(length);
        set_length(&mut dump, u16::try_from(length).unwrap());

        let read = read_dump(&dump);

        assert_eq!(ReadError::InvalidMessage, read.unwrap_err());
    }

    #[test]
    fn refuses_an_interface_message_with_no_link_address() {
        // Goal: an interface's message that ends with its header is an error, since it names
        // no interface.
        // Method: read a dump whose interface message is its header alone.
        let mut dump = message(RTM_IFINFO2, 0, b"en0");
        dump.truncate(size_of::<IfMsghdr2>());
        set_length(&mut dump, u16::try_from(size_of::<IfMsghdr2>()).unwrap());

        let read = read_dump(&dump);

        assert_eq!(ReadError::InvalidLink(0), read.unwrap_err());
    }

    #[test]
    fn refuses_a_name_that_runs_past_its_message() {
        // Goal: a name longer than what is left of its message is an error, never a name read
        // from the next message.
        // Method: read a message naming en0 whose link address gives the name one byte more
        // than the message holds after the link address's fixed fields.
        let mut dump = message(RTM_IFINFO2, 0, b"en0");
        let name_length = size_of::<SockaddrDl>() - offset_of!(SockaddrDl, data) + 1;
        dump[size_of::<IfMsghdr2>() + offset_of!(SockaddrDl, nlen)] =
            u8::try_from(name_length).unwrap();

        let read = read_dump(&dump);

        assert_eq!(ReadError::InvalidLink(0), read.unwrap_err());
    }

    #[test]
    fn refuses_a_name_longer_than_an_interface_name_holds() {
        // Goal: a name past the 16 bytes IFNAMSIZ gives an interface name is an error.
        // Method: read a message whose name is 17 bytes.
        let dump = message(RTM_IFINFO2, 0, b"abcdefghijklmnopq");

        let read = read_dump(&dump);

        assert_eq!(ReadError::InvalidName, read.unwrap_err());
    }

    #[test]
    fn refuses_a_name_that_is_not_utf8() {
        // Goal: a name that is not UTF-8 is an error, never a name printed as something else.
        // Method: read a message whose name is the byte 0xff, which no UTF-8 text holds.
        let dump = message(RTM_IFINFO2, 0, &[0xff]);

        let read = read_dump(&dump);

        assert_eq!(ReadError::InvalidName, read.unwrap_err());
    }

    #[test]
    fn a_malformed_dump_loses_all_its_interfaces() {
        // Goal: a bad final message cannot expose a partial scan or allocate an error.
        // Method: follow a valid interface with a malformed name and count allocator calls.
        let mut dump = message(RTM_IFINFO2, 0, b"en0");
        dump.extend(message(RTM_IFINFO2, 0, &[0xff]));
        let mut interfaces = Interfaces::with_dump_size(dump.len());
        interfaces.buffer.copy_from_slice(&dump);
        let calls = crate::allocator_count::allocator_calls_in(|| {
            assert_eq!(
                interfaces.read_dump(Ok(dump.len())),
                Err(ReadError::InvalidName)
            );
        });

        assert_eq!(calls, 0);
        assert!(interfaces.failed());
        assert!(interfaces.readings().is_empty());
    }

    #[test]
    fn a_full_interface_buffer_does_not_interrupt_other_sources() {
        // Goal: an oversized dump leaves a gap for network counters alone.
        // Method: shrink the buffer for two ticks. Keep the same interface on complete scans
        // so the test is independent of which links the Mac brings up or takes down.
        use recording_files::machine::code;
        use recording_files::second::Second;

        let timebase = crate::clock::Timebase::read().unwrap();
        let mut collector =
            crate::collector::Collector::new(timebase, std::time::Duration::ZERO).unwrap();
        let mut meter = crate::cost::Meter::default();
        let mut fill =
            crate::files::SecondFill::new(&collector, crate::processes::own_pid().unwrap());
        let mut second = Second::new();

        let links = read_dump(&message(RTM_IFINFO2, 0, b"en0")).unwrap();
        for tick in 0..5 {
            let failed = matches!(tick, 1 | 2);
            let size = if failed {
                MESSAGE_PREFIX_SIZE
            } else {
                DUMP_SIZE
            };
            collector.interfaces.buffer.resize(size, 0);
            collector.processes.clear();
            let times = crate::recording::observation_times(timebase).unwrap();
            collector.read(&mut meter).unwrap();
            assert_eq!(collector.interfaces.failed(), failed);
            if failed {
                assert!(collector.interfaces.readings().is_empty());
            } else {
                collector.interfaces.readings.clone_from(&links);
            }
            fill.fill(&mut second, &collector, tick, &times, |reference| {
                reference.number()
            });

            let recorded = |name| {
                second
                    .machine
                    .iter()
                    .any(|value| value.series.reading == code(name))
            };
            assert!(!second.processes.is_empty());
            assert_eq!(recorded("cpu_user_ticks"), tick > 0);
            assert_eq!(recorded("interfaces_seen"), !failed);
            assert_eq!(recorded("interfaces_left_out"), !failed);
            assert_eq!(recorded("interface_received_bytes"), tick == 4);
        }
    }

    #[test]
    fn refuses_a_dump_larger_than_its_buffer_without_growing_it() {
        // Goal: an interface dump larger than the buffer is an error, and the buffer keeps the
        // size it was given.
        // Method: read into a buffer that holds one message's prefix, smaller than any dump.
        let mut interfaces = Interfaces::with_dump_size(MESSAGE_PREFIX_SIZE);
        let capacity = interfaces.buffer.capacity();

        let calls = crate::allocator_count::allocator_calls_in(|| {
            assert_eq!(
                interfaces.read(),
                Err(ReadError::DumpTooLarge(MESSAGE_PREFIX_SIZE))
            );
        });

        assert_eq!(calls, 0);
        assert_eq!(capacity, interfaces.buffer.capacity());
    }

    #[test]
    fn names_every_interface_the_system_lists_but_loopback() {
        // Goal: a read names every interface this Mac has, and no other, but loopback.
        // Method: compare the names read with the names if_nameindex lists, less lo0.
        let mut interfaces = Interfaces::default();

        interfaces.read().unwrap();

        let mut read: Vec<String> = interfaces
            .readings
            .iter()
            .map(|interface| interface.name.as_str().to_owned())
            .collect();
        let mut expected: Vec<String> = listed_by_the_system()
            .into_iter()
            .filter(|name| name != "lo0")
            .collect();
        read.sort();
        expected.sort();
        assert_eq!(expected, read);
    }
}
