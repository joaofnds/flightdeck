use super::Detail;
use crate::allocator_count::allocator_calls_in;
use recording_files::lifecycle::sensitive::descriptors::rows::{append, next};
use std::net::{Ipv6Addr, SocketAddr, SocketAddrV6};

fn examples() -> [Detail<'static>; 6] {
    let ipv4 = SocketAddr::from(([192, 0, 2, 1], 0x1234));
    let ipv6 = SocketAddr::V6(SocketAddrV6::new(
        Ipv6Addr::LOCALHOST,
        u16::MAX,
        0x0001_2345,
        0x0102_0304,
    ));
    [
        Detail::File {
            path: &[0xff; 1024],
            device: u32::MAX,
            inode: u64::MAX,
        },
        Detail::Local {
            bound: b"x",
            peer: b"y",
        },
        Detail::Internet {
            local: ipv4,
            peer: None,
            transport: 17,
            state: None,
        },
        Detail::Internet {
            local: ipv4,
            peer: Some(SocketAddr::from(([192, 0, 2, 2], 53))),
            transport: 17,
            state: None,
        },
        Detail::Internet {
            local: ipv6,
            peer: None,
            transport: 6,
            state: Some(0),
        },
        Detail::Internet {
            local: ipv6,
            peer: Some(SocketAddr::from((Ipv6Addr::LOCALHOST, 443))),
            transport: 6,
            state: Some(u32::MAX),
        },
    ]
}

#[test]
fn successive_rows_keep_every_field_without_allocating() {
    // Every optional field can vary independently. Read all four combinations in one stream.
    let mut bytes = Vec::with_capacity(2048);
    let details = examples();

    let calls = allocator_calls_in(|| {
        for detail in details {
            assert!(append(&mut bytes, 2048, i32::MAX, detail));
        }
        let mut input = bytes.as_slice();
        for detail in details {
            assert!(next(&mut input) == Some((i32::MAX, detail)));
        }
        assert!(input.is_empty());
    });

    assert_eq!(calls, 0);
}

#[test]
fn stored_integers_use_little_endian_and_ip_octets_keep_their_order() {
    // Compare both directions with literal bytes so mirrored mistakes cannot pass.
    let detail = Detail::Internet {
        local: SocketAddr::from(([192, 0, 2, 1], 0x1234)),
        peer: None,
        transport: 17,
        state: None,
    };
    let stored = [2, 1, 0, 0, 3, 17, 0, 4, 0x34, 0x12, 192, 0, 2, 1];
    let mut bytes = Vec::with_capacity(stored.len());

    assert!(append(&mut bytes, stored.len(), 258, detail));
    let read = next(&mut stored.as_slice());

    assert_eq!(bytes, stored);
    assert!(read == Some((258, detail)));
}

#[test]
fn a_row_fits_exactly_or_leaves_the_snapshot_alone() {
    // Try both the physical and the logical limit with a header already in place.
    for (detail, length) in examples().into_iter().zip([1043, 9, 14, 21, 38, 65]) {
        let end = 2 + length;
        let mut short = Vec::with_capacity(end - 1);
        let mut exact = Vec::with_capacity(end);
        short.extend_from_slice(b"ok");
        exact.extend_from_slice(b"ok");

        assert!(!append(&mut short, end, 0, detail));
        assert!(!append(&mut exact, end - 1, 0, detail));
        assert_eq!(short, b"ok");
        assert_eq!(exact, b"ok");
        assert!(append(&mut exact, end, 0, detail));

        assert_eq!(exact.len(), end);
        assert_eq!(&exact[..2], b"ok");
        assert!(next(&mut &exact[2..]) == Some((0, detail)));
    }
}

#[test]
fn an_incomplete_row_never_advances_the_reader() {
    // Cut each row at every byte, including inside the address and the path.
    for detail in examples() {
        let mut bytes = Vec::with_capacity(2048);
        assert!(append(&mut bytes, 2048, 0, detail));

        for end in 0..bytes.len() {
            let mut input = &bytes[..end];
            assert!(next(&mut input).is_none());
            assert_eq!(input.len(), end);
        }
    }
}

#[test]
fn invalid_paths_and_negative_descriptors_leave_the_snapshot_alone() {
    // Exercise both path variants with an empty, terminated or oversized name.
    let mut bytes = Vec::with_capacity(2048);

    for path in [b"".as_slice(), b"a\0b", &[b'a'; 1025]] {
        let file = Detail::File {
            path,
            device: 1,
            inode: 2,
        };
        assert!(!append(&mut bytes, 2048, 1, file));
        assert!(!append(
            &mut bytes,
            2048,
            1,
            Detail::Local {
                bound: path,
                peer: b""
            }
        ));
    }
    assert!(!append(
        &mut bytes,
        2048,
        -1,
        Detail::Local {
            bound: b"x",
            peer: b"y"
        }
    ));

    assert!(bytes.is_empty());
}

#[test]
fn invalid_values_fail_even_when_their_payload_fits() {
    // Supply complete rows with bad tags, options, descriptors or path bytes.
    let mut long = vec![0, 0, 0, 0, 1];
    long.resize(17, 0);
    long.extend_from_slice(&1025_u16.to_le_bytes());
    long.resize(19 + 1025, b'x');

    for mut input in [
        long.as_slice(),
        &[0, 0, 0, 0, 2, 0, 0],
        &[0, 0, 0, 0, 2, 1, 0, 0],
        &[255, 255, 255, 255, 2, 1, 0, b'x'],
        &[0, 0, 0, 0, 255, 1, 0, b'x'],
        &[0, 0, 0, 0, 3, 17, 4, 4, 0, 0, 127, 0, 0, 1],
        &[0, 0, 0, 0, 3, 17, 0, 7, 0, 0, 127, 0, 0, 1],
    ] {
        let length = input.len();

        assert!(next(&mut input).is_none());
        assert_eq!(input.len(), length);
    }
}
