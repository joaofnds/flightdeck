use super::{Flow, Interface, Transport, reconcile};
use crate::read::Place;
use crate::read::incident::{Observation, Record};
use crate::second::{Attribution, NetworkBytes, PROCESS_READINGS, ProcessIdentity, Usage};

fn sample() -> Observation {
    Observation {
        place: Place {
            wall_ns: 100_000_000_000,
            boot: 1,
            run: [7; 16],
            part: 0,
            tick: 2,
        },
        identity: ProcessIdentity {
            pid: 101,
            unique_id: 1001,
            pid_version: 1,
            start_awake_ns: 1,
        },
        continuous_ns: 2_000_000_000,
        awake_ns: 2_000_000_000,
        elapsed_ns: Some(1_000_000_000),
        network: Some(NetworkBytes {
            loopback_rx: 20,
            loopback_tx: 70,
            other_rx: 100,
            other_tx: 9000,
            unknown_rx: 11,
            unknown_tx: 22,
            partial: true,
        }),
        record: Record::Sample {
            usage: Usage::read([0; PROCESS_READINGS]),
            invalid_cpu: [false, false],
            attribution: Attribution::App,
        },
    }
}

fn upload() -> Flow {
    let held = sample();
    Flow {
        place: held.place,
        identity: held.identity,
        token: 17,
        start_ns: 1_000_000_000,
        end_ns: 2_000_000_000,
        transport: Transport::Tcp,
        peer: ([192, 0, 2, 1], 443).into(),
        interface: Interface::Other,
        received: 99,
        sent: 8500,
    }
}

#[test]
fn a_short_connection_has_its_own_interval_and_leaves_other_bytes_unassigned() {
    // Compare a full tick and a short transfer to the same peer with a partial total.
    let first = upload();
    let second = Flow {
        token: 18,
        start_ns: 1_200_000_000,
        end_ns: 1_300_000_000,
        received: 1,
        sent: 25,
        ..first
    };

    let report = reconcile(&sample(), &[first, second]).unwrap();

    assert!(report.flows == [first, second]);
    assert_eq!(
        report.residual,
        Some(NetworkBytes {
            other_rx: 0,
            other_tx: 475,
            ..sample().network.unwrap()
        })
    );
}

#[test]
fn two_claims_on_one_connection_refuse_the_tick_even_across_owners() {
    // Change the second claim's identity while keeping both reports inside the byte budget.
    let first = Flow {
        received: 1,
        sent: 1,
        ..upload()
    };
    let mut other = first;
    other.identity.unique_id += 1;

    assert!(reconcile(&sample(), &[first, first]).is_err());
    assert!(reconcile(&sample(), &[first, other]).is_err());
}

#[test]
fn a_flow_cannot_be_apportioned_across_the_edges_of_a_sample() {
    // Cross each boundary by one nanosecond and supply empty and inverted intervals.
    let flow = upload();
    for (start_ns, end_ns) in [
        (flow.start_ns - 1, flow.end_ns),
        (flow.start_ns, flow.end_ns + 1),
        (flow.end_ns, flow.end_ns),
        (flow.end_ns, flow.start_ns),
    ] {
        let result = reconcile(
            &sample(),
            &[Flow {
                start_ns,
                end_ns,
                ..flow
            }],
        );

        assert!(result.is_err());
    }
}

#[test]
fn a_missing_clock_or_lifetime_cannot_authorize_an_endpoint() {
    // Missing facts in both inputs must never constitute a match.
    for missing in 0..8 {
        let mut held = sample();
        match missing {
            0 => held.elapsed_ns = None,
            1 => held.elapsed_ns = Some(0),
            2 => held.elapsed_ns = Some(u64::MAX),
            3 => held.place.boot = 0,
            4 => held.identity.pid = 0,
            5 => held.identity.unique_id = 0,
            6 => held.identity.start_awake_ns = 0,
            7 => held.identity.start_awake_ns = held.awake_ns + 1,
            _ => unreachable!(),
        }
        let flow = Flow {
            place: held.place,
            identity: held.identity,
            ..upload()
        };

        assert!(reconcile(&held, &[flow]).is_err());
    }
}

#[test]
fn a_listener_or_anonymous_token_never_identifies_a_peer() {
    // Compare the same transfer with an unspecified address, absent port or missing token.
    let absent_address = Flow {
        peer: ([0; 4], 443).into(),
        ..upload()
    };
    let absent_port = Flow {
        peer: ([192, 0, 2, 1], 0).into(),
        ..upload()
    };
    let absent_token = Flow {
        token: 0,
        ..upload()
    };

    for flow in [absent_address, absent_port, absent_token] {
        assert!(reconcile(&sample(), &[flow]).is_err());
    }
}

#[test]
fn sleep_cannot_make_a_connection_older_than_its_owner() {
    // At 2 s continuous and 1.5 s awake, the process is exactly 1 s old in
    // awake time. Moving its birth forward 1 ns loses proof of the first byte.
    let mut held = sample();
    held.awake_ns = 1_500_000_000;
    held.identity.start_awake_ns = 500_000_000;
    let flow = Flow {
        identity: held.identity,
        ..upload()
    };
    let report = reconcile(&held, &[flow]).unwrap();
    assert!(report.flows == [flow]);

    held.identity.start_awake_ns += 1;
    let later = Flow {
        identity: held.identity,
        ..flow
    };

    assert!(reconcile(&held, &[later]).is_err());
}

#[test]
fn an_unverified_image_never_gets_a_peer() {
    // A missing image version or a sample spanning exec cannot identify the image.
    let mut held = sample();
    held.identity.pid_version = 0;
    let flow = Flow {
        identity: held.identity,
        ..upload()
    };
    assert!(reconcile(&held, &[flow]).is_err());

    let mut held = sample();
    let Record::Sample { attribution, .. } = &mut held.record else {
        unreachable!()
    };
    *attribution = Attribution::WithheldAcrossExec;

    assert!(reconcile(&held, &[upload()]).is_err());
}

#[test]
fn reused_pids_and_repeated_wall_times_supply_no_evidence() {
    // Change each part of the selected place and lifetime without changing the bytes.
    let held = sample();
    for field in 0..9 {
        let mut flow = upload();
        match field {
            0 => flow.identity.pid += 1,
            1 => flow.identity.unique_id += 1,
            2 => flow.identity.pid_version += 1,
            3 => flow.identity.start_awake_ns += 1,
            4 => flow.place.boot += 1,
            5 => flow.place.run[0] += 1,
            6 => flow.place.part += 1,
            7 => flow.place.tick += 1,
            8 => flow.place.wall_ns += 1,
            _ => unreachable!(),
        }

        let report = reconcile(&held, &[flow]).unwrap();

        assert!(report.flows.is_empty());
        assert_eq!(report.residual, held.network);
    }
}

#[test]
fn a_contradiction_cannot_borrow_from_another_direction_or_interface() {
    // One byte in excess is still impossible even when all other counters have room.
    let received = Flow {
        received: 101,
        sent: 0,
        ..upload()
    };
    let sent = Flow {
        sent: 9001,
        received: 0,
        ..upload()
    };
    let wrong = Flow {
        interface: Interface::Unknown,
        ..upload()
    };

    for flow in [received, sent, wrong] {
        assert!(reconcile(&sample(), &[flow]).is_err());
    }
}

#[test]
fn direct_evidence_without_a_process_total_leaves_the_residual_unknown() {
    // The largest count fits alone but a second connection cannot wrap the total.
    let mut held = sample();
    held.network = None;
    let first = Flow {
        received: u64::MAX,
        ..upload()
    };
    let second = Flow {
        token: 18,
        ..upload()
    };

    let report = reconcile(&held, &[first]).unwrap();

    assert!(report.flows == [first]);
    assert_eq!(report.residual, None);
    assert!(reconcile(&held, &[first, second]).is_err());
}

#[test]
fn a_partial_total_stays_partial_even_when_every_reported_byte_has_a_peer() {
    // Match all three classes in both directions. Zero unmatched bytes do not fix coverage.
    let local = Flow {
        token: 1,
        peer: ([127, 0, 0, 1], 8080).into(),
        interface: Interface::Loopback,
        received: 20,
        sent: 70,
        ..upload()
    };
    let other = Flow {
        token: 2,
        received: 100,
        sent: 9000,
        ..upload()
    };
    let unknown = Flow {
        token: 3,
        interface: Interface::Unknown,
        received: 11,
        sent: 22,
        ..upload()
    };

    let report = reconcile(&sample(), &[local, other, unknown]).unwrap();

    assert_eq!(
        report.residual,
        Some(NetworkBytes {
            partial: true,
            ..NetworkBytes::default()
        })
    );
}

#[test]
fn the_connection_limit_refuses_the_whole_input_past_capacity() {
    // At the limit all tokens fit. One more token must never leave a credible prefix.
    let mut held = sample();
    held.network = None;
    let limit = u64::try_from(super::FLOWS_MAX).unwrap();
    let flows: Vec<_> = (1..=limit + 1)
        .map(|token| Flow { token, ..upload() })
        .collect();

    let full = reconcile(&held, &flows[..super::FLOWS_MAX]).unwrap();
    let excess = reconcile(&held, &flows);

    assert_eq!(full.flows.len(), super::FLOWS_MAX);
    assert!(excess.is_err());
}
