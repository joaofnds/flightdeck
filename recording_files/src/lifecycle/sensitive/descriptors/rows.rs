//! One descriptor per row. Integers are little-endian and IP addresses retain wire order.
//! A path is a byte count and raw bytes, since a file name need not be UTF-8.

use super::Detail;
use std::net::{SocketAddr, SocketAddrV6};

const FILE: u8 = 1;
const LOCAL: u8 = 2;
const INTERNET: u8 = 3;
const PEER: u8 = 1;
const STATE: u8 = 2;

// Every row has a descriptor, a tag and either a path length or transport and flags.
const COMMON_BYTES: usize = 4 + 1 + 2;
const FILE_BYTES: usize = COMMON_BYTES + size_of::<u32>() + size_of::<u64>();

/// Check the whole row before writing, so even the last row cannot grow the buffer
/// or leave a fragment after the last complete descriptor.
pub fn append(bytes: &mut Vec<u8>, limit: usize, descriptor: i32, detail: Detail<'_>) -> bool {
    if descriptor < 0 {
        return false;
    }
    let room = limit.min(bytes.capacity()).saturating_sub(bytes.len());
    let start = bytes.len();
    let length = match detail {
        Detail::File {
            path,
            device,
            inode,
        } => {
            let Ok(count) = u16::try_from(path.len()) else {
                return false;
            };
            let length = path.len().strict_add(FILE_BYTES);
            if !valid_path(path) || length > room {
                return false;
            }
            bytes.extend_from_slice(&descriptor.to_le_bytes());
            bytes.push(FILE);
            bytes.extend_from_slice(&device.to_le_bytes());
            bytes.extend_from_slice(&inode.to_le_bytes());
            bytes.extend_from_slice(&count.to_le_bytes());
            bytes.extend_from_slice(path);
            length
        }
        Detail::Local { bound, peer } => append_local(bytes, room, descriptor, bound, peer),
        Detail::Internet {
            local,
            peer,
            transport,
            state,
        } => {
            let length = COMMON_BYTES
                .strict_add(append_address_size(&local))
                .strict_add(peer.as_ref().map_or(0, append_address_size))
                .strict_add(if state.is_some() { size_of::<u32>() } else { 0 });
            if length > room {
                return false;
            }
            bytes.extend_from_slice(&descriptor.to_le_bytes());
            let flags = u8::from(peer.is_some()).strict_mul(PEER)
                | u8::from(state.is_some()).strict_mul(STATE);
            bytes.extend_from_slice(&[INTERNET, transport, flags]);
            append_address(bytes, &local);
            if let Some(address) = peer {
                append_address(bytes, &address);
            }
            if let Some(value) = state {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            length
        }
    };
    assert_eq!(bytes.len().strict_sub(start), length);
    length != 0
}

fn append_local(
    bytes: &mut Vec<u8>,
    room: usize,
    descriptor: i32,
    bound: &[u8],
    peer: &[u8],
) -> usize {
    let (Ok(local), Ok(remote)) = (u8::try_from(bound.len()), u8::try_from(peer.len())) else {
        return 0;
    };
    let length = COMMON_BYTES.strict_add(bound.len()).strict_add(peer.len());
    if !valid_local(bound, peer) || length > room {
        return 0;
    }
    bytes.extend_from_slice(&descriptor.to_le_bytes());
    bytes.extend_from_slice(&[LOCAL, local, remote]);
    bytes.extend_from_slice(bound);
    bytes.extend_from_slice(peer);
    length
}

fn valid_local(bound: &[u8], peer: &[u8]) -> bool {
    (!bound.is_empty() || !peer.is_empty())
        && bound.len() <= 104
        && peer.len() <= 104
        && !bound.contains(&0)
        && !peer.contains(&0)
}

fn valid_path(path: &[u8]) -> bool {
    (1..=1024).contains(&path.len()) && !path.contains(&0)
}

fn append_address_size(address: &SocketAddr) -> usize {
    // Family, port, octets and, for IPv6, flow information and scope identifier.
    match address {
        SocketAddr::V4(_) => 1 + 2 + 4,
        SocketAddr::V6(_) => 1 + 2 + 16 + 4 + 4,
    }
}

fn append_address(bytes: &mut Vec<u8>, address: &SocketAddr) {
    bytes.push(if address.is_ipv4() { 4 } else { 6 });
    bytes.extend_from_slice(&address.port().to_le_bytes());
    match address {
        SocketAddr::V4(address) => bytes.extend_from_slice(&address.ip().octets()),
        SocketAddr::V6(address) => {
            bytes.extend_from_slice(&address.ip().octets());
            bytes.extend_from_slice(&address.flowinfo().to_le_bytes());
            bytes.extend_from_slice(&address.scope_id().to_le_bytes());
        }
    }
}

/// Advance only on a complete row. A nonempty remainder on failure means damage.
pub fn next<'a>(input: &mut &'a [u8]) -> Option<(i32, Detail<'a>)> {
    let mut rest = *input;
    let descriptor = i32::from_le_bytes(take(&mut rest)?);
    if descriptor < 0 {
        return None;
    }
    let detail = match *rest.split_off_first()? {
        FILE => {
            let device = u32::from_le_bytes(take(&mut rest)?);
            let inode = u64::from_le_bytes(take(&mut rest)?);
            Detail::File {
                path: next_path(&mut rest)?,
                device,
                inode,
            }
        }
        LOCAL => {
            let [local, remote] = take(&mut rest)?;
            let bound = rest.split_off(..usize::from(local))?;
            let peer = rest.split_off(..usize::from(remote))?;
            if !valid_local(bound, peer) {
                return None;
            }
            Detail::Local { bound, peer }
        }
        INTERNET => {
            let [transport, flags] = take(&mut rest)?;
            if flags & !(PEER | STATE) != 0 {
                return None;
            }
            let local = next_address(&mut rest)?;
            let peer = if flags & PEER != 0 {
                Some(next_address(&mut rest)?)
            } else {
                None
            };
            let state = if flags & STATE != 0 {
                Some(u32::from_le_bytes(take(&mut rest)?))
            } else {
                None
            };
            Detail::Internet {
                local,
                peer,
                transport,
                state,
            }
        }
        _ => return None,
    };
    *input = rest;
    Some((descriptor, detail))
}

fn next_path<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = usize::from(u16::from_le_bytes(take(input)?));
    let path = input.split_off(..length)?;
    valid_path(path).then_some(path)
}

fn next_address(input: &mut &[u8]) -> Option<SocketAddr> {
    let family = *input.split_off_first()?;
    let port = u16::from_le_bytes(take(input)?);
    match family {
        4 => Some(SocketAddr::from((take::<4>(input)?, port))),
        6 => Some(SocketAddr::V6(SocketAddrV6::new(
            take::<16>(input)?.into(),
            port,
            u32::from_le_bytes(take(input)?),
            u32::from_le_bytes(take(input)?),
        ))),
        _ => None,
    }
}

fn take<const COUNT: usize>(input: &mut &[u8]) -> Option<[u8; COUNT]> {
    let (value, rest) = input.split_first_chunk()?;
    *input = rest;
    Some(*value)
}
