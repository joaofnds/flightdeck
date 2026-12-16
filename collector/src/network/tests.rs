use super::{Interface, Network, Owner, Reading, difference};
use crate::allocator_count::allocator_calls_in;
use recording_files::second::{
    Attribution, NetworkBytes, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Usage,
};

fn reading(reference: u64, received: u64, sent: u64) -> Reading {
    Reading {
        owner: Owner {
            pid: 18,
            unique_id: 53,
        },
        reference,
        received,
        sent,
        provider: 2,
        interface: Interface::Loopback,
        closing: false,
        changed: false,
    }
}

fn second() -> Second {
    let mut second = Second::new();
    second.tick.elapsed_ns = Some(1_000_000_000);
    second.processes.push(SecondProcess {
        identity: ProcessIdentity {
            pid: 18,
            unique_id: 53,
            pid_version: 1,
            start_awake_ns: 100,
        },
        usage: Usage::read([0; PROCESS_READINGS]),
        attribution: Attribution::App,
        program: 0,
    });
    second
}

#[test]
fn an_idle_source_has_a_zero_only_after_two_adjacent_readings() {
    // Goal: a gap or a missing process never becomes an idle interval.
    // Method: compare two idle observations, miss a tick and remove the source.
    let mut network = Network::new();
    let mut second = second();
    let calls = allocator_calls_in(|| {
        network.current.push(reading(1, 200, 80));
        network.record(&mut second);
        assert!(second.network.is_empty());
        network.current.push(reading(1, 200, 80));
        network.record(&mut second);
        assert_eq!(second.network[0].bytes, NetworkBytes::default());
        second.network.clear();
        second.tick.elapsed_ns = None;
        network.current.push(reading(1, 500, 300));
        network.record(&mut second);
        assert!(second.network.is_empty());
        second.tick.elapsed_ns = Some(1_000_000_000);
        network.record(&mut second);
        assert!(second.network.is_empty());
        network.current.push(reading(1, 700, 500));
        network.record(&mut second);
        assert!(second.network.is_empty());
    });
    assert_eq!(calls, 0);
}

#[test]
fn a_reused_pid_never_inherits_a_socket() {
    // Goal: the socket and the sampled process must name the same lifetime.
    // Method: replace the process row at a PID while its old socket keeps moving.
    let mut network = Network::new();
    let mut second = second();
    network.previous.push(reading(1, 200, 80));
    network.current.push(reading(1, 300, 180));
    second.processes[0].identity.unique_id += 1;
    network.record(&mut second);
    assert!(second.network.is_empty());
}

#[test]
fn a_socket_returned_to_its_owner_has_no_comparable_interval() {
    // Goal: a temporary owner's bytes must never be charged to the original owner.
    // Method: inject an owner change between two polls naming the same process.
    let mut network = Network::new();
    let mut second = second();
    network.previous.push(reading(1, 200, 80));
    let mut temporary = reading(1, 300, 180);
    temporary.owner.pid += 1;
    temporary.changed = true;
    network.current.extend([temporary, reading(1, 350, 200)]);
    network.record(&mut second);
    assert!(second.network.is_empty());
    assert!(network.previous.is_empty());
}

#[test]
fn two_images_of_one_lifetime_never_share_a_delta() {
    // Goal: a closing socket cannot supply the same traffic to two images.
    // Method: model a sweep and an exit on opposite sides of an exec.
    let mut network = Network::new();
    let mut second = second();
    let mut after = second.processes[0];
    after.identity.pid_version += 1;
    second.processes.push(after);
    network.previous.push(reading(1, 200, 80));
    network.current.push(reading(1, 300, 180));
    network.current[0].closing = true;
    network.record(&mut second);
    assert!(second.network.is_empty());
}

#[test]
fn an_interface_change_places_the_bytes_in_unknown() {
    // Goal: keep each direction and class separate, including changes between polls.
    // Method: move one socket between interfaces beside two stable ones.
    let mut before = [reading(1, 2, 1), reading(2, 1, 0), reading(3, 5, 6)];
    before[1].interface = Interface::Other;
    let mut after = [reading(1, 3, 3), reading(2, 4, 4), reading(3, 10, 12)];
    after[1].interface = Interface::Other;
    after[2].interface = Interface::Other;
    assert_eq!(
        difference(&before, &after),
        Some(NetworkBytes {
            loopback_rx: 1,
            loopback_tx: 2,
            other_rx: 3,
            other_tx: 4,
            unknown_rx: 5,
            unknown_tx: 6,
            partial: false,
        })
    );
}

#[test]
fn only_comparable_sockets_contribute() {
    // Goal: preserve independent evidence when another source cannot be measured.
    // Method: close one source and reset, duplicate, lose or replace another.
    let mut network = Network::new();
    let mut second = second();
    network.previous.extend([
        reading(1, 5, 7),
        reading(2, 2, 1),
        reading(3, 1, 1),
        reading(4, 1, 1),
    ]);
    network.current.extend([
        reading(1, 6, 9),
        reading(2, 0, 5),
        reading(3, 3, 3),
        reading(3, 5, 5),
        reading(5, 8, 8),
    ]);
    network.current[0].closing = true;
    network.record(&mut second);
    assert_eq!(
        second.network[0].bytes,
        NetworkBytes {
            loopback_rx: 1,
            loopback_tx: 2,
            partial: true,
            ..NetworkBytes::default()
        }
    );
    assert!(
        network
            .previous
            .iter()
            .all(|reading| reading.reference != 1)
    );
}

#[test]
fn overflowing_totals_and_backwards_counters_are_gaps() {
    // Goal: never wrap a sum or publish a half-counter.
    // Method: exceed u64 on two comparable sockets, then regress each direction.
    let before = [reading(1, 0, 0), reading(2, 0, 0)];
    let after = [reading(1, u64::MAX, 1), reading(2, 1, 1)];
    assert!(difference(&before, &after).is_none());
    for end in [reading(1, 0, 3), reading(1, 3, 0)] {
        assert!(difference(&[reading(1, 1, 1)], &[end]).is_none());
    }
}
