use super::*;
use crate::allocator_count::allocator_calls_in;
use crate::descriptors::tests::child::spawn_with_streams_only;
use crate::test_process::OwnedChild;
use std::net::TcpListener;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

unsafe extern "C" {
    fn fcntl(descriptor: i32, command: i32, ...) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
}

// The loader opens and closes files even after spawn returns. Hold the three
// streams still from the first instruction of the script through the last scan.
fn stopped_child(command: &mut Command) -> OwnedChild {
    const WNOHANG: i32 = 1;
    const WUNTRACED: i32 = 2;
    const SIGSTOP: i32 = 17;
    let child = spawn_with_streams_only(command.env_clear().args(["-c", "kill -STOP $$"]));
    let pid = i32::try_from(child.child.id()).unwrap();
    let mut status = 0;
    for _attempt in 0..5000 {
        // SAFETY: status is writable and only this test waits for its own child.
        let result = unsafe { waitpid(pid, &raw mut status, WNOHANG | WUNTRACED) };
        if result == pid {
            assert_eq!(ExitStatus::from_raw(status).stopped_signal(), Some(SIGSTOP));
            return child;
        }
        assert_eq!(result, 0);
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("child never stopped");
}

fn resume_and_wait(mut child: OwnedChild) {
    const SIGCONT: i32 = 19;
    let pid = i32::try_from(child.child.id()).unwrap();
    // SAFETY: the stopped child has not been reaped. Its PID cannot be reused.
    assert_eq!(unsafe { kill(pid, SIGCONT) }, 0);
    assert!(child.wait(Duration::from_secs(5)).success());
}

#[test]
fn a_scanned_child_holds_only_the_streams_its_test_gave_it() {
    // Goal: a descriptor that reaches a child by chance, as another test's pipe does, never shows
    // in a scan. Method: copy the child's standard error to a free number before it starts, then
    // list what it holds.
    let mut command = Command::new("/bin/sh");
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: the closure runs in the forked child, where it calls only fcntl, which is
    // async-signal-safe, and allocates nothing.
    unsafe {
        command.pre_exec(|| {
            const F_DUPFD: i32 = 0;
            if fcntl(2, F_DUPFD, 3) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = stopped_child(&mut command);
    let pid = i32::try_from(child.child.id()).unwrap();
    let choices = Choices {
        files: true,
        network: true,
    };
    let mut numbers = Vec::new();

    let coverage = Scanner::new()
        .scan(pid, &Control::new(choices), &[], |number, _| {
            numbers.push(number);
        })
        .unwrap();

    assert_eq!(coverage.missed, 0);
    assert_eq!(numbers, [1, 2]);
    resume_and_wait(child);
}

#[test]
fn a_child_lists_its_file_and_listener_under_separate_choices() {
    // Lend a child a TCP listener and /dev/null, then check each choice independently.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let null = std::fs::metadata("/dev/null").unwrap();
    let child = stopped_child(
        Command::new("/bin/sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::from(OwnedFd::from(listener)))
            .stderr(Stdio::null()),
    );
    let pid = i32::try_from(child.child.id()).unwrap();
    let mut scanner = Scanner::new();

    for (files, network) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut file_seen = false;
        let mut listener_seen = false;
        let control = Control::new(Choices { files, network });
        let calls = allocator_calls_in(|| {
            assert!(owned(pid, &Verifier::new()).unwrap());
            let coverage = scanner
                .scan(pid, &control, &[], |number, detail| {
                    match (number, detail) {
                        (
                            1,
                            Detail::Internet {
                                local,
                                peer: None,
                                transport: 6,
                                state: Some(1),
                            },
                        ) => {
                            assert!(local.eq(&address));
                            listener_seen = true;
                        }
                        (
                            2,
                            Detail::File {
                                path,
                                device,
                                inode,
                            },
                        ) => {
                            assert!(path.eq(b"/dev/null"));
                            // dev_t is signed, while libproc uses the same bits as u32.
                            assert_eq!(i64::from(device.cast_signed()), null.dev().cast_signed());
                            assert_eq!(inode, null.ino());
                            file_seen = true;
                        }
                        _ => panic!("unexpected descriptor"),
                    }
                })
                .unwrap();
            assert_eq!(coverage.missed, 0);
            assert_eq!(coverage.denied, 0);
            assert_eq!(coverage.listed > 0, files || network);
        });

        assert_eq!(calls, 0);
        assert_eq!(file_seen, files);
        assert_eq!(listener_seen, network);
    }
    resume_and_wait(child);
}

fn standing(names: &[(i32, &[u8])]) -> Vec<u8> {
    let mut held = Vec::with_capacity(1024);
    for &(number, path) in names {
        let file = Detail::File {
            path,
            device: 1,
            inode: 2,
        };
        assert!(rows::append(&mut held, 1024, number, file));
    }
    held
}

fn paths(pid: i32, control: &Control, standing: &[u8]) -> Vec<(i32, Vec<u8>)> {
    let mut seen = Vec::new();
    let coverage = Scanner::new()
        .scan(pid, control, standing, |number, detail| match detail {
            Detail::File { path, .. } => seen.push((number, path.to_owned())),
            Detail::Internet { .. } => seen.push((number, b"socket".to_vec())),
            Detail::Local { .. } => panic!("unexpected local socket"),
        })
        .unwrap();
    assert_eq!(coverage.missed, 0);
    seen
}

/// The numbers and names a scan gives of a child with `/dev/null` under 0 and 2 and a socket under
/// 1, beside these standing files.
fn paths_beside(held: &[(i32, &[u8])]) -> Vec<(i32, Vec<u8>)> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let child = stopped_child(
        Command::new("/bin/sh")
            .stdin(Stdio::null())
            .stdout(Stdio::from(OwnedFd::from(listener)))
            .stderr(Stdio::null()),
    );
    let pid = i32::try_from(child.child.id()).unwrap();
    let control = Control::new(Choices {
        files: true,
        network: true,
    });

    let seen = paths(pid, &control, &standing(held));
    resume_and_wait(child);
    seen
}

fn named(numbers: [(i32, &[u8]); 3]) -> Vec<(i32, Vec<u8>)> {
    numbers
        .map(|(number, path)| (number, path.to_owned()))
        .into()
}

#[test]
fn a_standing_file_is_taken_as_it_was_read() {
    // Goal: a number an earlier scan read as a file goes without a fresh read, and a number that
    // holds a socket now does not. Method: name a file under each number of the child, and one
    // under a number it does not hold.
    let seen = paths_beside(&[
        (0, b"/first"),
        (1, b"/was-a-file"),
        (2, b"/last"),
        (7, b"/closed"),
    ]);

    assert_eq!(seen, named([(0, b"/first"), (1, b"socket"), (2, b"/last")]));
}

#[test]
fn a_number_no_earlier_scan_read_is_read_and_the_standing_ones_after_it_are_not() {
    // Goal: a file the last scan missed gets its name, and costs no other file a fresh read.
    // Method: leave the first number out of the standing files.
    let seen = paths_beside(&[(2, b"/last")]);

    let expected = [(0, &b"/dev/null"[..]), (1, b"socket"), (2, b"/last")];
    assert_eq!(seen, named(expected));
}

#[test]
fn a_standing_file_is_never_given_without_the_choice_of_files() {
    // Goal: withdrawing files ends what an earlier scan read too. Method: scan with only the
    // network chosen beside a standing file.
    let child = stopped_child(
        Command::new("/bin/sh")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    );
    let pid = i32::try_from(child.child.id()).unwrap();
    let control = Control::new(Choices {
        files: false,
        network: true,
    });

    let seen = paths(pid, &control, &standing(&[(0, b"/standing")]));

    assert!(seen.is_empty());
    resume_and_wait(child);
}

#[test]
fn connected_sockets_keep_their_own_addresses_and_ports() {
    // Lend a child two connected loopback sockets and compare both ends with std.
    use std::net::{TcpStream, UdpSocket};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let peer = listener.local_addr().unwrap();
    let stream = TcpStream::connect_timeout(&peer, Duration::from_secs(5)).unwrap();
    let stream_address = stream.local_addr().unwrap();
    let datagram = UdpSocket::bind("[::1]:0").unwrap();
    let other = UdpSocket::bind("[::1]:0").unwrap();
    let destination = other.local_addr().unwrap();
    datagram.connect(destination).unwrap();
    let datagram_address = datagram.local_addr().unwrap();
    let child = stopped_child(
        Command::new("/bin/sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::from(OwnedFd::from(stream)))
            .stderr(Stdio::from(OwnedFd::from(datagram))),
    );
    let pid = i32::try_from(child.child.id()).unwrap();
    let mut scanner = Scanner::new();
    let mut seen = [false; 2];
    let choices = Choices {
        files: false,
        network: true,
    };
    let coverage = scanner
        .scan(pid, &Control::new(choices), &[], |number, detail| {
            let Detail::Internet {
                local,
                peer: Some(remote),
                transport,
                state,
            } = detail
            else {
                panic!("expected connected socket");
            };
            match number {
                1 => {
                    assert!(local.eq(&stream_address));
                    assert!(remote.eq(&peer));
                    assert_eq!(transport, 6);
                    assert_eq!(state, Some(4));
                    seen[0] = true;
                }
                2 => {
                    assert!(local.eq(&datagram_address));
                    assert!(remote.eq(&destination));
                    assert_eq!(transport, 17);
                    assert_eq!(state, None);
                    seen[1] = true;
                }
                _ => panic!("unexpected socket"),
            }
        })
        .unwrap();
    assert_eq!(coverage.missed, 0);
    assert_eq!(seen, [true; 2]);
    resume_and_wait(child);
}

#[test]
fn an_empty_table_differs_from_a_refusal_or_a_partial_descriptor() {
    // Exercise libproc byte counts at both bounds and failures with the same zero return.
    let bytes = i32::try_from((LIMIT + 1) * size_of::<ProcFdinfo>()).unwrap();
    let calls = allocator_calls_in(|| {
        assert_eq!(listed(0, 0), Ok(0));
        assert_eq!(listed(0, EPERM), Err(Failure::Denied));
        assert_eq!(listed(0, EACCES), Err(Failure::Denied));
        assert_eq!(listed(0, ESRCH), Err(Failure::Gone));
        assert_eq!(listed(-1, 0), Err(Failure::Unreadable));
        assert_eq!(listed(bytes - 8, 0), Ok(LIMIT));
        assert_eq!(listed(bytes - 1, 0), Err(Failure::Unreadable));
        assert_eq!(listed(bytes, 0), Ok(LIMIT + 1));
        assert_eq!(listed(bytes + 8, 0), Err(Failure::Unreadable));
        assert_eq!(complete(791, 792), Err(Failure::Unreadable));
        assert_eq!(complete(793, 792), Err(Failure::Unreadable));
    });
    assert_eq!(calls, 0);
}

#[test]
fn a_local_socket_name_is_read_only_for_files_and_only_inside_its_length() {
    // Give an unbound client a named peer, then corrupt its sockaddr length.
    let mut info = [0_u8; 792];
    info[184] = 1;
    info[256] = 3;
    info[535..541].copy_from_slice(&[5, 1, b'a', b'b', 255, b'z']);
    let files = Choices {
        files: true,
        network: false,
    };
    let network = Choices {
        files: false,
        network: true,
    };
    let Ok(Reading::Selected(Detail::Local { bound, peer })) = socket::detail(&info, files) else {
        panic!("missing local path");
    };
    assert!(bound.is_empty());
    assert!(peer.eq(&[b'a', b'b', 255]));
    info[280..283].copy_from_slice(&[3, 1, b'x']);
    let Ok(Reading::Selected(Detail::Local { bound, peer })) = socket::detail(&info, files) else {
        panic!("missing local pair");
    };
    assert!(bound.eq(b"x"));
    assert!(peer.eq(&[b'a', b'b', 255]));
    assert!(matches!(
        socket::detail(&info, network),
        Ok(Reading::Omitted)
    ));
    info[535] = 255;
    assert!(matches!(
        socket::detail(&info, files),
        Err(Failure::Unreadable)
    ));
    assert!(matches!(
        socket::detail(&info, network),
        Ok(Reading::Omitted)
    ));
}

#[test]
fn the_pid_and_both_user_ids_must_match() {
    // Change one field at a time in the ownership comparison, without another account.
    let mut info = [0_u8; 64];
    info[0..4].copy_from_slice(&1234_u32.to_ne_bytes());
    info[36..40].copy_from_slice(&502_u32.to_ne_bytes());
    info[44..48].copy_from_slice(&501_u32.to_ne_bytes());
    assert_eq!(owned_matches(&info, 1234, 501, 502), Ok(true));
    assert_eq!(owned_matches(&info, 1234, 501, 501), Ok(false));
    assert_eq!(owned_matches(&info, 1234, 502, 502), Ok(false));
    assert_eq!(owned_matches(&info, 1235, 501, 502), Err(Failure::Changed));
}

#[test]
fn a_malformed_socket_cannot_supply_a_partial_endpoint() {
    // Corrupt the address version, state and port of an IPv4 listener in turn.
    let mut listener = [0_u8; 792];
    listener[176] = 1;
    listener[180] = 6;
    listener[184] = 2;
    listener[256] = 2;
    listener[288] = 1;
    listener[344] = 1;
    let network = Choices {
        files: false,
        network: true,
    };
    assert!(matches!(
        socket::detail(&listener, network),
        Ok(Reading::Selected(_))
    ));
    for (offset, value) in [(288, 0), (344, 12), (270, 1)] {
        let mut malformed = listener;
        malformed[offset] = value;
        assert!(matches!(
            socket::detail(&malformed, network),
            Err(Failure::Unreadable)
        ));
    }
}

#[test]
fn a_socket_leaves_no_bytes_for_the_next_descriptor() {
    // Read a live listener with and without permission and inspect the buffer before drop.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let entry = ProcFdinfo {
        proc_fd: listener.as_raw_fd(),
        proc_fdtype: PROX_FDTYPE_SOCKET,
    };
    let pid = i32::try_from(std::process::id()).unwrap();
    let control = Control::new(Choices {
        files: true,
        network: true,
    });
    let mut scratch = Scratch {
        file: &mut [0; size_of::<VnodeFdinfowithpath>()],
        socket: &mut [0; size_of::<SocketFdinfo>()],
    };
    let mut coverage = Coverage::default();

    let mut delivered = 0;
    entry.read(pid, &control, &mut scratch, &mut coverage, |_, _| {
        delivered += 1;
    });
    assert_eq!(delivered, 1);
    assert!(scratch.socket.iter().all(|byte| *byte == 0));

    control.revoke(crate::descriptors::Source::Network);
    scratch.socket.fill(1);
    entry.read(pid, &control, &mut scratch, &mut coverage, |_, _| {
        panic!("unselected listener")
    });

    assert_eq!(coverage, Coverage::default());
    assert!(scratch.socket.iter().all(|byte| *byte == 0));
}

#[test]
fn withdrawing_file_permission_leaves_no_path_in_the_scan_buffer() {
    // Withdraw permission during delivery while the network scan can continue.
    let file = std::fs::File::open("/dev/null").unwrap();
    let entry = ProcFdinfo {
        proc_fd: file.as_raw_fd(),
        proc_fdtype: PROX_FDTYPE_VNODE,
    };
    let pid = i32::try_from(std::process::id()).unwrap();
    let control = Control::new(Choices {
        files: true,
        network: true,
    });
    let mut scratch = Scratch {
        file: &mut [0; size_of::<VnodeFdinfowithpath>()],
        socket: &mut [0; size_of::<SocketFdinfo>()],
    };
    let mut coverage = Coverage::default();

    entry.read(pid, &control, &mut scratch, &mut coverage, |_, _| {
        control.revoke(crate::descriptors::Source::Files);
    });

    assert!(!control.acquiring().files);
    assert!(scratch.file.iter().all(|byte| *byte == 0));
}

#[test]
fn stopping_after_listing_skips_the_socket_lookup() {
    // Any lookup for an impossible PID would report a missed or denied descriptor.
    let entry = ProcFdinfo {
        proc_fd: 0,
        proc_fdtype: PROX_FDTYPE_SOCKET,
    };
    let control = Control::new(Choices {
        files: false,
        network: true,
    });
    let mut scratch = Scratch {
        file: &mut [0; size_of::<VnodeFdinfowithpath>()],
        socket: &mut [0; size_of::<SocketFdinfo>()],
    };
    let mut coverage = Coverage::default();

    control.stop();
    entry.read(-1, &control, &mut scratch, &mut coverage, |_, _| {
        panic!("stopped")
    });

    assert_eq!(coverage, Coverage::default());
}

#[test]
fn a_failed_socket_read_clears_the_buffer_before_the_scan_ends() {
    // Stand in for a partial record with nonzero bytes and fail before decoding it.
    let entry = ProcFdinfo {
        proc_fd: -1,
        proc_fdtype: PROX_FDTYPE_SOCKET,
    };
    let control = Control::new(Choices {
        files: false,
        network: true,
    });
    let mut scratch = Scratch {
        file: &mut [0; size_of::<VnodeFdinfowithpath>()],
        socket: &mut [1; size_of::<SocketFdinfo>()],
    };
    let mut coverage = Coverage::default();

    entry.read(0, &control, &mut scratch, &mut coverage, |_, _| {
        panic!("invalid descriptor")
    });

    assert_eq!(coverage.missed, 1);
    assert!(scratch.socket.iter().all(|byte| *byte == 0));
}

#[test]
fn scratch_clears_the_kernel_records_when_a_scan_ends() {
    // Cover even a partially written record by filling both buffers before leaving scope.
    let mut file = [0; size_of::<VnodeFdinfowithpath>()];
    let mut socket = [0; size_of::<SocketFdinfo>()];

    {
        let scratch = Scratch {
            file: &mut file,
            socket: &mut socket,
        };
        scratch.file.fill(1);
        scratch.socket[..36].fill(2);
    }

    assert!(file.iter().all(|byte| *byte == 0));
    assert!(socket.iter().all(|byte| *byte == 0));
}

#[test]
fn the_scan_rejects_another_lifetime_or_program_at_the_same_pid() {
    // Match a live child against its independent enrollment, then change one field at a time.
    let mut child = stopped_child(&mut Command::new("/bin/sh"));
    let timebase = crate::clock::Timebase::read().unwrap();
    let mut identity = super::super::target(timebase, &mut child.child).unwrap();
    let verifier = Verifier::new();

    let calls = allocator_calls_in(|| {
        assert_eq!(verifier.verify(&identity), Ok(()));
        identity.pid_version ^= 1;
        assert_eq!(verifier.verify(&identity), Err(Failure::Changed));
        identity.pid_version ^= 1;
        identity.unique_id ^= 1;
        assert_eq!(verifier.verify(&identity), Err(Failure::Changed));
    });

    assert_eq!(calls, 0);
    verifier.finish().unwrap();
    resume_and_wait(child);
}

#[test]
fn neither_target_owner_can_differ_from_the_recording_user() {
    // Change the real and effective IDs separately without changing this process's credentials.
    let mut child = stopped_child(&mut Command::new("/bin/sh"));
    let timebase = crate::clock::Timebase::read().unwrap();
    let identity = super::super::target(timebase, &mut child.child).unwrap();
    let mut verifier = Verifier::new();

    verifier.real ^= 1;
    assert_eq!(verifier.verify(&identity), Err(Failure::Denied));
    assert_eq!(verifier.verify_separately(&identity), Err(Failure::Denied));
    assert!(verifier.finish().is_err());

    let mut verifier = Verifier::new();
    verifier.effective ^= 1;
    assert_eq!(verifier.verify(&identity), Err(Failure::Denied));
    assert_eq!(verifier.verify_separately(&identity), Err(Failure::Denied));
    assert!(verifier.finish().is_err());
    resume_and_wait(child);
}

#[test]
fn the_combined_record_keeps_the_two_owner_fields_distinct() {
    // A real child normally has the same real and effective UID.
    let mut info = [0; size_of::<ProcBsdinfowithuniqid>()];
    info[12..16].copy_from_slice(&1234_u32.to_ne_bytes());
    info[20..24].copy_from_slice(&502_u32.to_ne_bytes());
    info[28..32].copy_from_slice(&501_u32.to_ne_bytes());
    info[152..160].copy_from_slice(&789_u64.to_ne_bytes());
    let mut identity = ProcessIdentity {
        pid: 1234,
        unique_id: 789,
        pid_version: 0,
        start_awake_ns: 0,
    };
    let verifier = Verifier {
        real: 501,
        effective: 502,
    };

    assert_eq!(verifier.check(&identity, &info, 192, 0), Ok(()));
    identity.pid += 1;
    assert_eq!(
        verifier.check(&identity, &info, 192, 0),
        Err(Failure::Changed)
    );
}

#[test]
fn only_an_unsupported_lookup_retries_the_two_separate_checks() {
    // The child would pass separate checks. A short reply or a refusal must still fail.
    let mut child = stopped_child(&mut Command::new("/bin/sh"));
    let timebase = crate::clock::Timebase::read().unwrap();
    let mut identity = super::super::target(timebase, &mut child.child).unwrap();
    let verifier = Verifier::new();
    let info = [0; size_of::<ProcBsdinfowithuniqid>()];

    assert_eq!(verifier.check(&identity, &info, 0, EINVAL), Ok(()));
    assert_eq!(
        verifier.check(&identity, &info, 191, EINVAL),
        Err(Failure::Unreadable)
    );
    assert_eq!(
        verifier.check(&identity, &info, 0, EPERM),
        Err(Failure::Denied)
    );
    assert_eq!(
        verifier.check(&identity, &info, 0, ESRCH),
        Err(Failure::Gone)
    );
    identity.unique_id ^= 1;
    assert_eq!(
        verifier.check(&identity, &info, 0, EINVAL),
        Err(Failure::Changed)
    );
    resume_and_wait(child);
}
