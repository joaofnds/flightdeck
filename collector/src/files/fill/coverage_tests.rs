use super::*;
use recording_files::bounds::MACHINE_VALUES_PER_SECOND_MAX;

fn value(second: &Second, name: &str) -> Option<i64> {
    second
        .machine
        .iter()
        .find(|value| value.series.reading == code(name))
        .map(|value| value.value)
}

#[test]
fn the_count_of_values_lost_survives_a_full_tick() {
    // Goal: a full tick reports every lost reading, including data displaced by the counts.
    // Method: offer 4,097 distinct core states and the row and machine loss counts with the
    // allocator watched. Compare the saved count with the number of submitted states missing.
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 1);
    let calls = crate::allocator_count::allocator_calls_in(|| {
        for index in 0..=4_096 {
            let instance = index / STATES_MAX * CORE_STATE_STRIDE + index % STATES_MAX; // floors
            machine.push(code("core_state_active_ns"), instance, 1);
        }
        machine.count(code("process_rows_left_out"), 2);
        machine.count(code("coalition_rows_left_out"), 3);
        machine.finish();
    });

    assert_eq!(calls, 0);
    assert_eq!(second.machine.len(), MACHINE_VALUES_PER_SECOND_MAX);
    assert_eq!(value(&second, "machine_values_left_out"), Some(4));
    assert_eq!(value(&second, "process_rows_left_out"), Some(2));
    assert_eq!(value(&second, "coalition_rows_left_out"), Some(3));
}

fn fill() -> SecondFill {
    SecondFill::with_room(
        Room {
            cpus: 1,
            coalitions: 1,
            processes: 1,
        },
        1,
    )
}

#[test]
fn the_257th_disk_is_counted_even_in_a_full_tick() {
    // Goal: a complete scan of a new disk must still say the run ran out of disk identities.
    // Method: introduce 256 disks over sixteen ticks. Follow with the last known disk and a
    // new disk on a tick whose core states already fill the machine buffer.
    use crate::disks::{DiskSnapshot, ScanState};

    let mut fill = fill();
    let mut second = Second::new();
    let mut disks = DiskSnapshot {
        state: ScanState::Complete,
        count: crate::disks::DISKS_MAX,
        ..DiskSnapshot::default()
    };
    for tick in 0..16 {
        for (index, disk) in disks.records.iter_mut().enumerate() {
            disk.driver_id = tick * 16 + u64::from(u32_of(index)) + 1;
        }
        second.clear();
        let mut machine = MachineValues::new(&mut second, tick);
        fill.fill_machine_disks(&mut machine, &disks);
    }

    second.clear();
    disks.count = 2;
    disks.records[0].driver_id = 256;
    disks.records[1].driver_id = 257;
    let mut machine = MachineValues::new(&mut second, 16);
    for index in 0..4_096 {
        let instance = index / STATES_MAX * CORE_STATE_STRIDE + index % STATES_MAX; // floors
        machine.push(code("core_state_active_ns"), instance, 1);
    }
    fill.fill_machine_disks(&mut machine, &disks);
    machine.finish();

    assert_eq!(value(&second, "disks_left_out"), Some(1));
    assert_eq!(value(&second, "disks_scan_state"), Some(0));
    assert_eq!(value(&second, "machine_values_left_out"), Some(4));
}

#[test]
fn a_reset_interface_still_counts_towards_the_expected_changes() {
    // Goal: a counter reset leaves a missing change. A separate counter that stayed still
    // remains a measured zero.
    // Method: read one interface twice. Reset only its received bytes, then compare the
    // number of current interfaces with the received and sent changes.
    use crate::interfaces::{IFNAMSIZ, Interface, Name};

    let mut name = [0; IFNAMSIZ];
    name[..3].copy_from_slice(b"en0");
    let mut interface = Interface {
        index: 1,
        name: Name::from_bytes(name, 3).unwrap(),
        received_bytes: 10,
        sent_bytes: 20,
        received_packets: 1,
        sent_packets: 2,
        receive_errors: 0,
        send_errors: 0,
        receive_drops: 0,
    };
    let mut fill = fill();
    let mut second = Second::new();
    let mut baseline = MachineValues::new(&mut second, 0);
    fill.fill_machine_interfaces(&mut baseline, &[interface]);

    second.clear();
    interface.received_bytes = 0;
    let mut machine = MachineValues::new(&mut second, 1);
    fill.fill_machine_interfaces(&mut machine, &[interface]);
    machine.finish();

    assert_eq!(value(&second, "interface_received_bytes"), None);
    assert_eq!(value(&second, "interface_sent_bytes"), Some(0));
    assert_eq!(value(&second, "interfaces_left_out"), Some(0));
    assert_eq!(value(&second, "interfaces_seen"), Some(1));
}

#[test]
fn an_unrepresentable_change_is_counted_as_lost_but_a_reset_is_not() {
    // Goal: a counter change too large for a file is a lost value. An absent baseline and a
    // reset have no change to lose.
    // Method: offer three interface changes with these conditions, then inspect the loss count.
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 1);
    let received = code("interface_received_bytes");

    machine.counter(received, 0, Some(0), u64::MAX);
    machine.counter(received, 1, None, 50);
    machine.counter(received, 2, Some(50), 0);
    machine.finish();

    assert_eq!(value(&second, "interface_received_bytes"), None);
    assert_eq!(value(&second, "machine_values_left_out"), Some(1));
}
