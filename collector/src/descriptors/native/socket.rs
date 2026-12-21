//! Numeric fields of `socket_fdinfo`. Network addresses and ports stay in wire order.

use super::{Choices, Detail, Failure, Reading, SocketFdinfo, field, word};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};

const AF_UNIX: u32 = 1;
const AF_INET: u32 = 2;
const AF_INET6: u32 = 30;
const SOCKINFO_IN: u32 = 1;
const SOCKINFO_TCP: u32 = 2;
const SOCKINFO_UN: u32 = 3;
const SOCK_STREAM: u32 = 1;
const SOCK_DGRAM: u32 = 2;
const IPPROTO_TCP: u32 = 6;
const IPPROTO_UDP: u32 = 17;
const TSI_S_RESERVED: u32 = 11;

pub(super) fn detail(info: &SocketFdinfo, choices: Choices) -> Result<Reading<'_>, Failure> {
    let family = word(info, 184); // soi_family
    match family {
        AF_UNIX if !choices.files => Ok(Reading::Omitted),
        AF_INET | AF_INET6 if !choices.network => Ok(Reading::Omitted),
        AF_UNIX if word(info, 256) == SOCKINFO_UN => {
            // un_sockinfo holds the bound and connected names in 255-byte unions.
            let bound = name(&info[280..386])?;
            let peer = name(&info[535..641])?;
            Ok(if bound.is_empty() && peer.is_empty() {
                Reading::Unsupported
            } else {
                Reading::Selected(Detail::Local { bound, peer })
            })
        }
        AF_INET | AF_INET6 => {
            let kind = word(info, 256); // soi_kind
            let protocol = word(info, 180); // soi_protocol
            let state = match (word(info, 176), protocol, kind) {
                (SOCK_STREAM, IPPROTO_TCP, SOCKINFO_TCP) => {
                    let state = word(info, 344); // tcpsi_state
                    if state > TSI_S_RESERVED {
                        return Err(Failure::Unreadable);
                    }
                    Some(state)
                }
                (SOCK_DGRAM, IPPROTO_UDP, SOCKINFO_IN) => None,
                _ => return Ok(Reading::Unsupported),
            };
            // A dual-stack socket can be carrying an IPv4 connection.
            let ipv6 = match (family, info[288]) {
                (AF_INET | AF_INET6, 1) => false,
                (AF_INET6, 2 | 3) => true,
                _ => return Err(Failure::Unreadable),
            };
            let local = endpoint(info, ipv6, 268, 312)?;
            let remote = endpoint(info, ipv6, 264, 296)?;
            let peer = (!remote.ip().is_unspecified() || remote.port() != 0).then_some(remote);
            Ok(Reading::Selected(Detail::Internet {
                local,
                peer,
                transport: u8::try_from(protocol).map_err(|_| Failure::Unreadable)?,
                state,
            }))
        }
        _ => Ok(Reading::Unsupported),
    }
}

fn endpoint(
    info: &SocketFdinfo,
    ipv6: bool,
    port_offset: usize,
    address_offset: usize,
) -> Result<SocketAddr, Failure> {
    let port = u16::try_from(word(info, port_offset)).map_err(|_| Failure::Unreadable)?;
    let port = u16::from_be(port);
    Ok(if ipv6 {
        let address = Ipv6Addr::from(field::<16>(info, address_offset));
        let interface = u16::from_ne_bytes(field(info, 340)); // in6_ifindex
        SocketAddr::V6(SocketAddrV6::new(address, port, 0, u32::from(interface)))
    } else {
        let address = Ipv4Addr::from(field::<4>(info, address_offset + 12));
        SocketAddr::from((address, port))
    })
}

// A sockaddr_un may omit its trailing NUL. Never read past sun_len.
fn name(bytes: &[u8]) -> Result<&[u8], Failure> {
    let length = usize::from(bytes[0]);
    if length == 0 {
        return Ok(&[]);
    }
    let path = bytes.get(2..length).ok_or(Failure::Unreadable)?;
    if u32::from(bytes[1]) != AF_UNIX {
        return Err(Failure::Unreadable);
    }
    let end = path
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(path.len());
    Ok(&path[..end])
}
