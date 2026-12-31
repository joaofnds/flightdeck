//! XNU bsd/net/ntstat.h, the numeric counters behind `NetworkStatistics`. This private
//! protocol can change. Accept only the observed TCP and UDP update layouts.
use std::io;
use std::mem::offset_of;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use super::{Interface, Interval, Owner, Reading, SOURCES_MAX};

pub(super) struct Control(OwnedFd);

pub(super) const PACKET_BYTES: usize = 65_536;
const QUEUE_BYTES: i32 = 1_048_576;
const MESSAGE_BYTES_MIN: i32 = 16;
const _: () = assert!(QUEUE_BYTES % MESSAGE_BYTES_MIN == 0);
const ADD_ALL_SRCS: u64 = 1002;
const GET_UPDATE: u64 = 1007;
const SUPPRESS_SRC_ADDED: u64 = 0x10_0000;
const DID_CHANGE_OWNER: u64 = 0x80;
const SUPPORTS_AGGREGATE: u16 = 1;
const CONTINUATION: u16 = 2;
const CLOSING: u16 = 4;
const CLOSED_AFTER_DROP: u16 = 8;
const SRC_REMOVED: u32 = 10002;
const SRC_UPDATE: u32 = 10006;
const TCP_KERNEL: u32 = 2;
const TCP_USERLAND: u32 = 3;
const UDP_KERNEL: u32 = 4;
const UDP_USERLAND: u32 = 5;
const IFNET_IS_UNKNOWN_TYPE: u32 = 1;
const IFNET_IS_LOOPBACK: u32 = 2;
// Cellular, Wi-Fi, wired, AWDL, VPN, companion link, LLW, Wi-Fi infrastructure
// and companion Bluetooth. A socket role or a route failure alone proves none.
const OTHER_INTERFACES: u32 = 0x0005_82bc;
const QUERY: u64 = 6;
const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;

impl Control {
    pub(super) fn open(packet: &mut [u8]) -> io::Result<Self> {
        let control = Self::connect()?;
        for provider in [TCP_KERNEL, TCP_USERLAND, UDP_KERNEL, UDP_USERLAND] {
            let context = u64::from(provider);
            let request = [
                context,
                ADD_ALL_SRCS | (56 << 32),
                SUPPRESS_SRC_ADDED,
                DID_CHANGE_OWNER,
                context,
                0,
                0,
            ];
            control.send(&request)?;
            // A source can close while later providers subscribe. Its counters have
            // no predecessor in this subscription, so consume them without saving.
            if control.receive(context, packet, None)? {
                return Err(INVALID.into());
            }
        }
        Ok(control)
    }

    fn connect() -> io::Result<Self> {
        // sys/socket.h, sys/sys_domain.h, sys/kern_control.h and sys/fcntl.h.
        const AF_SYSTEM: i32 = 32;
        const SOCK_DGRAM: i32 = 2;
        const SYSPROTO_CONTROL: i32 = 2;
        const AF_SYS_CONTROL: u16 = 2;
        const CTLIOCGINFO: u64 = 0xc064_4e03;
        const F_SETFD: i32 = 2;
        const FD_CLOEXEC: i32 = 1;
        let descriptor = unsafe { socket(AF_SYSTEM, SOCK_DGRAM, SYSPROTO_CONTROL) };
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: socket returned a new descriptor, transferred once to the guard.
        let control = Self(unsafe { OwnedFd::from_raw_fd(descriptor) });
        let mut info = CtlInfo {
            id: 0,
            name: [0; 96],
        };
        let name = b"com.apple.network.statistics";
        info.name[..name.len()].copy_from_slice(name);
        if unsafe { fcntl(descriptor, F_SETFD, FD_CLOEXEC) } != 0
            || unsafe { ioctl(descriptor, CTLIOCGINFO, &raw mut info) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let address = SockaddrCtl {
            len: 32,
            family: 32,
            sysaddr: AF_SYS_CONTROL,
            id: info.id,
            unit: 0,
            reserved: [0; 5],
        };
        if unsafe { connect(descriptor, &raw const address, 32) } != 0 {
            return Err(io::Error::last_os_error());
        }
        control.make_room()?;
        Ok(control)
    }

    fn make_room(&self) -> io::Result<()> {
        const SOL_SOCKET: i32 = 0xffff;
        const SO_RCVBUF: i32 = 0x1002;
        let room = QUEUE_BYTES;
        let descriptor = self.0.as_raw_fd();
        if unsafe { setsockopt(descriptor, SOL_SOCKET, SO_RCVBUF, &raw const room, 4) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn read(&self, packet: &mut [u8], readings: &mut Vec<Reading>) -> io::Result<()> {
        // XNU splits a query across success messages. Continue with the same context
        // until the final acknowledgement, never publishing an incomplete snapshot.
        let flags = u64::from(SUPPORTS_AGGREGATE | CONTINUATION);
        let request = [QUERY, GET_UPDATE | (24 << 32) | (flags << 48), u64::MAX];
        for _page in 0..512 {
            self.send(&request)?;
            if !self.receive(QUERY, packet, Some(readings))? {
                return Ok(());
            }
        }
        Err(INVALID.into())
    }

    fn send(&self, request: &[u64]) -> io::Result<()> {
        let length = size_of_val(request);
        let sent = unsafe { send(self.0.as_raw_fd(), request.as_ptr(), length, MSG_DONTWAIT) };
        if sent < 0 {
            return Err(io::Error::last_os_error());
        }
        if usize::try_from(sent) != Ok(length) {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    fn receive(
        &self,
        context: u64,
        packet: &mut [u8],
        mut readings: Option<&mut Vec<Reading>>,
    ) -> io::Result<bool> {
        // The control enqueues the reply inside send. Never block a recording tick on it.
        // Two messages of every socket closed since the last query stand before the reply.
        for _packet in 0..QUEUE_BYTES / MESSAGE_BYTES_MIN {
            let length = unsafe {
                recv(
                    self.0.as_raw_fd(),
                    packet.as_mut_ptr(),
                    packet.len(),
                    MSG_DONTWAIT,
                )
            };
            let Ok(length) = usize::try_from(length) else {
                return Err(io::Error::last_os_error());
            };
            let data = &mut packet[..length];
            let reply = messages(context, data, readings.as_deref_mut());
            // The kernel puts addresses and names in the same datagram. Keep only
            // numeric counters, source references, interface classes and owner IDs.
            data.fill(0);
            if let Some(more) = reply? {
                return Ok(more);
            }
        }
        Err(INVALID.into())
    }
}

fn messages(
    context: u64,
    mut data: &[u8],
    mut readings: Option<&mut Vec<Reading>>,
) -> io::Result<Option<bool>> {
    for _message in 0..PACKET_BYTES / 16 {
        let length = usize::from(u16::from_ne_bytes(field(data, 12)?));
        if length < 16 || length > data.len() {
            return Err(INVALID.into());
        }
        let (message, rest) = data.split_at(length);
        let flags = u16::from_ne_bytes(field(message, 14)?);
        match u32::from_ne_bytes(field(message, 8)?) {
            0 if length == 16
                && rest.is_empty()
                && u64::from_ne_bytes(field(message, 0)?) == context =>
            {
                return Ok(Some(flags & CONTINUATION != 0));
            }
            1 => {
                return Err(io::Error::from_raw_os_error(i32::from_ne_bytes(field(
                    message, 16,
                )?)));
            }
            // With a lost final update the removal alone cannot name the owner.
            SRC_REMOVED if length == 24 && flags & CLOSED_AFTER_DROP == 0 => {}
            SRC_UPDATE => {
                if let Some(output) = readings.as_deref_mut() {
                    let reading = update(message, flags)?;
                    if reading.unusable || (reading.owner.pid > 0 && reading.owner.unique_id != 0) {
                        if output.len() >= SOURCES_MAX {
                            return Err(INVALID.into());
                        }
                        output.push(reading);
                    }
                }
            }
            _ => return Err(INVALID.into()),
        }
        if rest.is_empty() {
            return Ok(None);
        }
        data = rest;
    }
    Err(INVALID.into())
}

fn update(message: &[u8], flags: u16) -> io::Result<Reading> {
    // nstat_msg_src_update has a 152-byte common prefix. Read the actual socket
    // owner (pid, upid), never the effective owner or an executable name.
    let provider = u32::from_ne_bytes(field(message, 144)?);
    let (pid, properties) = match (provider, message.len()) {
        (TCP_KERNEL | TCP_USERLAND, 512) => (268, 504),
        (UDP_KERNEL | UDP_USERLAND, 432) => (280, 424),
        _ => return Err(INVALID.into()),
    };
    let properties = u32::from_ne_bytes(field(message, properties)?);
    let interface =
        match properties & (IFNET_IS_UNKNOWN_TYPE | IFNET_IS_LOOPBACK | OTHER_INTERFACES) {
            // UDP reports a last outgoing interface for counts that can span several
            // routes, including inbound datagrams unrelated to that interface.
            _ if matches!(provider, UDP_KERNEL | UDP_USERLAND) => Interface::Unknown,
            IFNET_IS_LOOPBACK => Interface::Loopback,
            bits if bits != 0 && bits & !OTHER_INTERFACES == 0 => Interface::Other,
            _ => Interface::Unknown,
        };
    let reference = u64::from_ne_bytes(field(message, 16)?);
    if reference == 0 || reference == u64::MAX {
        return Err(INVALID.into());
    }
    Ok(Reading {
        owner: Owner {
            pid: i32::from_ne_bytes(field(message, pid)?),
            unique_id: u64::from_ne_bytes(field(message, 152)?),
        },
        reference,
        started: u64::from_ne_bytes(field(message, 168)?),
        reported: u64::from_ne_bytes(field(message, 176)?),
        provider,
        received: u64::from_ne_bytes(field(message, 40)?),
        sent: u64::from_ne_bytes(field(message, 56)?),
        interface,
        closing: flags & CLOSING != 0,
        unusable: u64::from_ne_bytes(field(message, 24)?) & DID_CHANGE_OWNER != 0,
    })
}

/// XNU stamps a kernel socket when creating its protocol control block. A
/// userland provider's registration time cannot establish when its counters began.
pub(super) fn started_in(reading: &Reading, interval: Interval) -> bool {
    matches!(reading.provider, TCP_KERNEL | UDP_KERNEL)
        && interval.after > 0
        && interval.after < reading.started
}

fn field<const N: usize>(data: &[u8], offset: usize) -> io::Result<[u8; N]> {
    let bytes = data.get(offset..offset + N).ok_or(INVALID)?;
    bytes.try_into().map_err(|_| INVALID.into())
}

#[repr(C)]
struct CtlInfo {
    id: u32,
    name: [u8; 96],
}

#[repr(C)]
struct SockaddrCtl {
    len: u8,
    family: u8,
    sysaddr: u16,
    id: u32,
    unit: u32,
    reserved: [u32; 5],
}

const _: () = {
    assert!(size_of::<CtlInfo>() == 100);
    assert!(size_of::<SockaddrCtl>() == 32);
    assert!(offset_of!(SockaddrCtl, id) == 4);
};

const MSG_DONTWAIT: i32 = 0x80;

unsafe extern "C" {
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn fcntl(descriptor: i32, command: i32, ...) -> i32;
    fn ioctl(descriptor: i32, request: u64, ...) -> i32;
    fn connect(descriptor: i32, address: *const SockaddrCtl, length: u32) -> i32;
    fn setsockopt(descriptor: i32, level: i32, name: i32, value: *const i32, length: u32) -> i32;
    fn send(descriptor: i32, data: *const u64, length: usize, flags: i32) -> isize;
    fn recv(descriptor: i32, data: *mut u8, length: usize, flags: i32) -> isize;
}

#[cfg(test)]
mod tests {
    use super::super::Network;
    use super::{Control, Interface, messages};

    /// A subscription every query fails on, since it is not a socket.
    fn broken() -> Control {
        Control(std::fs::File::open("/dev/null").unwrap().into())
    }

    #[test]
    fn a_failed_query_erases_the_previous_completion_time() {
        // Goal: a new subscription cannot claim bytes from the gap.
        // Method: break the subscription the query goes to.
        let mut network = Network::new();
        network.query_finished(100);
        network.control = Some(broken());
        network.read(2);
        assert!(network.control.is_none());
        network.query_finished(300);
        assert_eq!(network.interval.after, 0);
    }

    #[test]
    fn a_reply_behind_many_closed_sockets_still_counts() {
        // Goal: a busy second of short connections loses no reading.
        // Method: queue the removal of 1,500 sockets before the acknowledgement.
        let (source, peer) = std::os::unix::net::UnixDatagram::pair().unwrap();
        let network = Control(source.into());
        network.make_room().unwrap();
        let mut removed = [0; 24];
        removed[8..12].copy_from_slice(&super::SRC_REMOVED.to_ne_bytes());
        removed[12] = 24;
        for _socket in 0..1500 {
            assert_eq!(peer.send(&removed).unwrap(), removed.len());
        }
        let mut reply = [0; 16];
        reply[..8].copy_from_slice(&super::QUERY.to_ne_bytes());
        reply[12] = 16;
        assert_eq!(peer.send(&reply).unwrap(), reply.len());

        let more = network.receive(super::QUERY, &mut vec![0; super::PACKET_BYTES], None);

        assert!(!more.unwrap());
    }

    #[test]
    fn only_a_complete_reply_counts_toward_the_recording_workload() {
        // Acknowledge one query with no updates, then withhold the second reply and break the
        // third. Neither a failure nor the wait after two may reuse tick one.
        let (source, peer) = std::os::unix::net::UnixDatagram::pair().unwrap();
        let mut network = Network::new();
        network.control = Some(Control(source.into()));
        let mut reply = [0; 16];
        reply[..8].copy_from_slice(&super::QUERY.to_ne_bytes());
        reply[12] = 16;
        assert_eq!(peer.send(&reply).unwrap(), reply.len());
        network.read(1);
        assert!(network.current.is_empty());
        assert!(Network::completed_at(Some(&network), 1));
        assert!(!Network::completed_at(None, 1));
        network.read(2);
        assert!(!Network::completed_at(Some(&network), 2));
        network.control = Some(broken());
        network.read(3);
        network.read(4);
        assert!(!Network::completed_at(Some(&network), 3));
        assert!(!Network::completed_at(Some(&network), 4));
    }

    #[test]
    fn a_lost_query_costs_one_tick_and_a_second_one_soon_after_a_minute() {
        // Goal: one burst of closed sockets does not cost a minute of readings, and a source that
        // keeps failing is not subscribed to at every tick.
        // Method: lose a query at two ticks in a row, and find the tick of the next one.
        let mut network = Network::new();
        lose_query(&mut network, 5);
        lose_query(&mut network, 6);

        network.control = Some(broken());
        let again = (7..=130).find(|&tick| {
            network.read(tick);
            network.control.is_none()
        });

        assert_eq!(again, Some(66));
    }

    #[test]
    fn a_query_lost_long_after_another_costs_one_tick() {
        // Goal: a loss counts against the source only for a while.
        // Method: lose a query at two ticks a minute apart, and send one at the next.
        let mut network = Network::new();
        lose_query(&mut network, 5);
        lose_query(&mut network, 65);

        network.control = Some(broken());
        network.read(66);

        assert!(network.control.is_none());
    }

    /// Send a query on a broken subscription, which the failure closes. A tick still waiting to
    /// try again sends none and leaves it open.
    fn lose_query(network: &mut Network, tick: u64) {
        network.control = Some(broken());
        network.read(tick);
        assert!(network.control.is_none());
    }

    fn packet(provider: u32) -> Vec<u8> {
        let (size, pid): (u16, usize) = if provider == 2 {
            (512, 268)
        } else {
            (432, 280)
        };
        let mut data = vec![0; usize::from(size)];
        data[8..12].copy_from_slice(&10006_u32.to_ne_bytes());
        data[12..14].copy_from_slice(&size.to_ne_bytes());
        data[16..24].copy_from_slice(&99_u64.to_ne_bytes());
        data[40..48].copy_from_slice(&123_u64.to_ne_bytes());
        data[56..64].copy_from_slice(&456_u64.to_ne_bytes());
        data[144..148].copy_from_slice(&provider.to_ne_bytes());
        data[152..160].copy_from_slice(&700_u64.to_ne_bytes());
        data[160..168].copy_from_slice(&800_u64.to_ne_bytes());
        data[168..176].copy_from_slice(&42_u64.to_ne_bytes());
        data[176..184].copy_from_slice(&90_u64.to_ne_bytes());
        data[pid..pid + 4].copy_from_slice(&71_i32.to_ne_bytes());
        data[usize::from(size) - 8] = 2;
        data
    }

    #[test]
    fn one_datagram_can_hold_tcp_and_udp_and_ask_for_another_page() {
        // Goal: take only the actual owner and its byte counts on both layouts.
        // Method: concatenate two updates with differing effective IDs and a continuation.
        let mut data = packet(2);
        data.extend(packet(4));
        data.extend(6_u64.to_ne_bytes());
        data.extend([0, 0, 0, 0, 16, 0, 2, 0]);
        let mut readings = Vec::new();
        assert_eq!(messages(6, &data, Some(&mut readings)).unwrap(), Some(true));
        assert_eq!(readings.len(), 2);
        for reading in readings {
            assert_eq!(reading.owner.pid, 71);
            assert_eq!(reading.owner.unique_id, 700);
            assert_eq!(reading.started, 42);
            assert_eq!(reading.reported, 90);
            assert_eq!(reading.received, 123);
            assert_eq!(reading.sent, 456);
            if reading.provider == 2 {
                assert!(reading.interface == Interface::Loopback);
            } else {
                assert!(reading.interface == Interface::Unknown);
            }
        }
    }

    #[test]
    fn a_dropped_final_update_invalidates_the_query() {
        // Goal: a dropped close must never leave a measured zero for the wrong owner.
        // Method: send a removal with the kernel's lost-update flag.
        let mut data = [0; 24];
        data[8..12].copy_from_slice(&10002_u32.to_ne_bytes());
        data[12] = 24;
        data[14] = 8;
        assert!(messages(6, &data, None).is_err());
    }

    #[test]
    fn an_interface_needs_positive_consistent_evidence() {
        // Goal: distinguish a known interface from an ambiguous route.
        // Method: compare Wi-Fi with conflicting and unrelated properties.
        let mut data = packet(2);
        for properties in [8_u32, 0x2000, 0x0400_0000, 10, 3] {
            data[504..508].copy_from_slice(&properties.to_ne_bytes());
            let reading = super::update(&data, 0).unwrap();
            if properties == 8 {
                assert!(reading.interface == Interface::Other);
            } else {
                assert!(reading.interface == Interface::Unknown);
            }
        }
    }

    #[test]
    fn a_changed_layout_or_wrong_acknowledgement_is_never_complete() {
        // Goal: a short or unknown message must break the baseline.
        // Method: cut every byte, change the provider and acknowledge another query.
        let mut readings = Vec::new();
        let data = packet(2);
        for size in 0..data.len() {
            assert!(messages(6, &data[..size], Some(&mut readings)).is_err());
        }
        assert!(messages(6, &packet(11), Some(&mut readings)).is_err());
        let mut reply = [0; 16];
        reply[0] = 5;
        reply[12] = 16;
        assert!(messages(6, &reply, Some(&mut readings)).is_err());
        assert!(readings.is_empty());
    }
}
