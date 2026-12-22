use super::{Interface, Interval, Network, Owner, Reading, difference};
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
        started: 10,
        reported: 90,
        received,
        sent,
        provider: 2,
        interface: Interface::Loopback,
        closing: false,
        unusable: false,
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
fn a_socket_opened_and_closed_between_queries_contributes_its_final_counts() {
    // Goal: a short transfer needs no earlier sample of the same socket.
    // Method: start with an empty query and receive only a closing report.
    let mut network = Network::new();
    let mut second = second();
    network.query_finished(100);
    network.record(&mut second);
    let mut socket = reading(1, 1024, 4096);
    socket.started = 110;
    socket.reported = 150;
    socket.closing = true;
    network.current.push(socket);
    network.query_finished(200);
    let calls = allocator_calls_in(|| network.record(&mut second));

    assert_eq!(calls, 0);
    assert_eq!(second.network.len(), 1);
    assert_eq!(
        second.network[0].bytes,
        NetworkBytes {
            loopback_rx: 1024,
            loopback_tx: 4096,
            ..NetworkBytes::default()
        }
    );
}

#[test]
fn a_new_socket_adds_only_its_delta_after_its_first_interval() {
    // Goal: a socket's first transfer belongs to just one second.
    // Method: beside a persistent TCP socket, open UDP and close it one tick later.
    let mut network = Network::new();
    let mut second = second();
    network.current.push(reading(1, 200, 80));
    network.query_finished(100);
    network.record(&mut second);
    let socket = |received, reported| Reading {
        started: 120,
        reported,
        provider: 4,
        interface: Interface::Unknown,
        ..reading(2, received, 3)
    };
    network.current.extend([
        Reading {
            reported: 190,
            ..reading(1, 201, 80)
        },
        socket(9, 190),
    ]);
    network.query_finished(200);
    network.record(&mut second);
    assert_eq!(
        second.network[0].bytes,
        NetworkBytes {
            loopback_rx: 1,
            unknown_rx: 9,
            unknown_tx: 3,
            ..NetworkBytes::default()
        }
    );
    second.network.clear();
    let mut last = socket(14, 240);
    last.closing = true;
    network.current.extend([
        Reading {
            reported: 290,
            ..reading(1, 201, 80)
        },
        last,
    ]);
    network.query_finished(300);
    network.record(&mut second);
    assert_eq!(
        second.network[0].bytes,
        NetworkBytes {
            unknown_rx: 5,
            ..NetworkBytes::default()
        }
    );
}

#[test]
fn a_new_socket_does_not_make_up_for_a_missing_final_report() {
    // Goal: equal source counts alone cannot prove complete coverage.
    // Method: replace one source without receiving its final byte counts.
    let mut network = Network::new();
    let mut second = second();
    network.current.push(reading(1, 200, 80));
    network.query_finished(100);
    network.record(&mut second);
    network.current.push(Reading {
        started: 150,
        reported: 200,
        ..reading(2, 1, 2)
    });
    network.query_finished(200);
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
}

fn transfer(reported: u64, received: u64) -> Reading {
    Reading {
        started: 110,
        reported,
        ..reading(1, received, 2)
    }
}

fn first_interval(report: Reading, after: u64) -> Option<NetworkBytes> {
    let mut network = Network::new();
    let mut second = second();
    network.query_finished(after);
    network.current.push(report);
    network.query_finished(200);
    network.record(&mut second);
    second.network.first().map(|row| row.bytes)
}

#[test]
fn an_empty_udp_close_alone_cannot_prove_the_process_was_idle() {
    // Goal: a transfer can leave only an empty UDP report in the query.
    // Method: replay the lone close seen during an HTTP/3 download.
    let close = Reading {
        started: 120,
        reported: 150,
        provider: 4,
        interface: Interface::Unknown,
        closing: true,
        ..reading(1, 0, 0)
    };
    assert_eq!(first_interval(close, 100), None);
}

#[test]
fn an_empty_first_report_leaves_other_transfers_partial_until_the_next_query() {
    // Goal: keep both one-way transfers and distinguish an idle socket from a new one.
    // Method: add an empty socket alongside them and read its counters again at close.
    let mut network = Network::new();
    let mut second = second();
    network.query_finished(100);
    for (reference, received, sent) in [(1, 0, 0), (2, 0, 51), (3, 72, 0)] {
        network.current.push(Reading {
            started: 120,
            reported: 150,
            closing: reference != 1,
            ..reading(reference, received, sent)
        });
    }
    network.query_finished(200);
    network.record(&mut second);
    assert_eq!(
        second.network[0].bytes,
        NetworkBytes {
            loopback_rx: 72,
            loopback_tx: 51,
            partial: true,
            ..NetworkBytes::default()
        }
    );

    second.network.clear();
    network.current.push(Reading {
        started: 120,
        reported: 250,
        closing: true,
        ..reading(1, 0, 0)
    });
    network.query_finished(300);
    network.record(&mut second);
    assert_eq!(second.network[0].bytes, NetworkBytes::default());
}

#[test]
fn the_first_query_only_sets_a_baseline() {
    // Goal: a first report cannot establish the interval on its own.
    // Method: read a socket with no earlier completion time.
    assert_eq!(first_interval(transfer(150, 1), 0), None);
}

#[test]
fn a_socket_already_open_at_the_boundary_needs_a_prior_reading() {
    // Goal: do not place earlier traffic in the selected second.
    // Method: open at exactly the previous query's completion.
    assert_eq!(first_interval(transfer(150, 1), 110), None);
}

#[test]
fn an_unknown_socket_start_does_not_establish_a_first_interval() {
    // Goal: a missing creation time cannot prove when bytes accrued.
    // Method: zero the start timestamp.
    let mut report = transfer(150, 1);
    report.started = 0;
    assert_eq!(first_interval(report, 100), None);
}

#[test]
fn a_socket_cannot_report_before_it_opens() {
    // Goal: reject reversed timestamps.
    // Method: report one tick before creation.
    assert_eq!(first_interval(transfer(109, 1), 100), None);
}

#[test]
fn registration_is_not_a_socket_start() {
    // Goal: userland counters may predate registration.
    // Method: supply otherwise admissible TCP and UDP updates.
    let mut tcp = transfer(150, 1);
    tcp.provider = 3;
    assert_eq!(first_interval(tcp, 100), None);
    let mut udp = transfer(150, 1);
    udp.provider = 5;
    assert_eq!(first_interval(udp, 100), None);
}

#[test]
fn a_changed_owner_cannot_claim_a_new_sockets_first_counts() {
    // Goal: keep transferred sockets out of the first interval.
    // Method: report a new socket with an ownership change.
    let mut report = transfer(150, 1);
    report.unusable = true;
    assert_eq!(first_interval(report, 100), None);
}

#[test]
fn a_reference_seen_under_two_owners_cannot_credit_either() {
    // Goal: a missing owner-change notice cannot duplicate a transfer.
    // Method: return a live update and a close naming different processes.
    let mut network = Network::new();
    let mut second = second();
    let mut other = second.processes[0];
    other.identity.pid += 1;
    other.identity.unique_id += 1;
    second.processes.push(other);
    let mut last = transfer(160, 60);
    last.owner.pid += 1;
    last.owner.unique_id += 1;
    last.closing = true;
    network.query_finished(100);
    network.current.extend([transfer(140, 50), last]);
    network.query_finished(200);
    network.record(&mut second);
    assert!(second.network.is_empty());
    assert!(network.previous.is_empty());
}

#[test]
fn the_close_between_query_pages_supplies_one_final_count() {
    // Goal: count a short socket once even if the poll also saw it open.
    // Method: report a live update followed by a larger final count.
    let mut network = Network::new();
    let mut second = second();
    let mut last = transfer(160, 60);
    last.closing = true;
    network.query_finished(100);
    network.current.extend([transfer(140, 50), last]);
    network.query_finished(200);
    network.record(&mut second);
    assert_eq!(second.network.len(), 1);
    assert_eq!(
        second.network[0].bytes,
        NetworkBytes {
            loopback_rx: 60,
            loopback_tx: 2,
            ..NetworkBytes::default()
        }
    );
    assert!(network.previous.is_empty());
}

#[test]
fn a_future_report_is_never_used_as_a_baseline() {
    // Goal: a rejected timestamp cannot affect a later poll.
    // Method: report a socket before it could have opened, then query it again.
    let mut network = Network::new();
    let mut second = second();
    network.query_finished(100);
    network.current.push(Reading {
        started: 210,
        ..transfer(220, 10)
    });
    network.query_finished(200);
    network.record(&mut second);
    assert!(second.network.is_empty());
    network.current.push(Reading {
        started: 210,
        ..transfer(280, 15)
    });
    network.query_finished(300);
    network.record(&mut second);
    assert_eq!(second.network.len(), 1);
    assert_eq!(second.network[0].bytes.loopback_rx, 15);
}

#[test]
fn a_replayed_report_cannot_prove_idle_traffic() {
    // Goal: distinguish stale data from an observed zero.
    // Method: receive the same report on successive queries.
    let mut network = Network::new();
    let mut second = second();
    network.current.push(transfer(140, 50));
    network.query_finished(200);
    network.record(&mut second);
    network.current.push(transfer(140, 50));
    network.query_finished(300);
    network.record(&mut second);
    assert!(second.network.is_empty());
    assert!(network.previous.is_empty());
}

#[test]
fn a_reused_source_reference_cannot_bridge_two_socket_lifetimes() {
    // Goal: even increasing counters cannot connect different socket lifetimes.
    // Method: deliver a different creation time under the same owner and reference.
    let previous = Reading {
        started: 10,
        reported: 90,
        ..reading(1, 1, 2)
    };
    let current = Reading {
        started: 110,
        reported: 160,
        ..reading(1, 10, 20)
    };
    let interval = Interval {
        after: 100,
        through: 200,
    };
    assert_eq!(difference(&[previous], &[current], interval), None);
}

#[test]
fn an_idle_source_has_a_zero_only_after_two_adjacent_readings() {
    // Goal: a gap or a missing process never becomes an idle interval.
    // Method: compare two idle observations, miss a tick and remove the source.
    let mut network = Network::new();
    let mut second = second();
    let calls = allocator_calls_in(|| {
        network.current.push(reading(1, 200, 80));
        network.query_finished(100);
        network.record(&mut second);
        assert!(second.network.is_empty());
        network.current.push(Reading {
            reported: 190,
            ..reading(1, 200, 80)
        });
        network.query_finished(200);
        network.record(&mut second);
        assert_eq!(second.network[0].bytes, NetworkBytes::default());
        second.network.clear();
        second.tick.elapsed_ns = None;
        network.current.push(Reading {
            reported: 290,
            ..reading(1, 500, 300)
        });
        network.query_finished(300);
        network.record(&mut second);
        assert!(second.network.is_empty());
        second.tick.elapsed_ns = Some(1_000_000_000);
        network.query_finished(400);
        network.record(&mut second);
        assert!(second.network.is_empty());
        network.current.push(Reading {
            reported: 490,
            ..reading(1, 700, 500)
        });
        network.query_finished(500);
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
    network.query_finished(100);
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
    temporary.unusable = true;
    network.current.extend([temporary, reading(1, 350, 200)]);
    network.query_finished(100);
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
    network.query_finished(100);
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
        difference(&before, &after, Interval::default()),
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
    network.query_finished(100);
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
    assert!(difference(&before, &after, Interval::default()).is_none());
    for end in [reading(1, 0, 3), reading(1, 3, 0)] {
        assert!(difference(&[reading(1, 1, 1)], &[end], Interval::default()).is_none());
    }
}
