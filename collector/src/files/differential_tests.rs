//! The files mode against the ring: one collector read goes to both, and every reading the ring
//! holds must be in the second, with the same value, unit and absence.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use recording_files::facts::facts_decode;
use recording_files::second::{
    Absence, COALITION_READINGS, EventKind, ExitNoticed, PROCESS_GAUGE_FIRST, PROGRAM_UNREAD,
    SOURCE_BATTERY, SOURCE_DISKS, SOURCE_IOREPORT, SOURCE_SMC, SOURCE_SYSTEM, Second, SecondEvent,
    SecondProcess, Series, THREADS,
};

use super::{FilesDictionary, SecondFill, facts_encode_of};
use crate::clock::{self, Timebase};
use crate::collector::Collector;
use crate::cost::Meter;
use crate::programs::ProgramDictionary;
use crate::publication::Publication;
use crate::ring::{
    DictionaryCapacity, Found, FoundEvent, Identity, IdentityAvailability, IdentityObservation,
    ObservationTimes, Place, ProcessIdentity, ProgramBuffers, ProgramBytes, ProgramReference,
    RingReader, RunIdentity, Shape, Tick, TickBuffers, Writer,
};
use crate::tracker::{EVENTS_PER_TICK_MAX, Event, Noticed};

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Interns each program into the ring and into the files' dictionary, and keeps which files
/// entry each ring reference names, so one read serves both.
struct Both<'run> {
    ring: &'run mut Writer,
    files: &'run mut FilesDictionary,
    numbers: &'run mut HashMap<ProgramReference, u32>,
}

impl ProgramDictionary for Both<'_> {
    fn intern_program(
        &mut self,
        bytes: &ProgramBytes,
        program: &mut Option<ProgramReference>,
    ) -> Result<(), IdentityAvailability> {
        self.ring.intern_program(bytes, program)?;
        let mut entry = None;
        self.files.intern_program(bytes, &mut entry)?;
        let number = entry.and_then(|entry| entry.files_number()).unwrap();
        self.numbers.insert(program.unwrap(), number);
        Ok(())
    }
}

/// A ring the size of this Mac, removed when the run ends.
struct Ring {
    writer: Writer,
    lock_path: std::path::PathBuf,
}

impl Ring {
    fn new(collector: &Collector) -> Self {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let lock_path = scratch::directory().join(format!("fd-files-diff-{pid}-{number}.lock"));
        let place = Place {
            lock_path: lock_path.clone(),
            name_prefix: format!("/fdfd{pid}.{number}."),
        };
        let capacity = collector.capacities();
        let shape = Shape {
            slot_count: 4,
            cpu_capacity: crate::u64_from_usize(capacity.cpus),
            interface_capacity: crate::u64_from_usize(capacity.interfaces),
            core_capacity: crate::u64_from_usize(capacity.cores),
            state_capacity: crate::u64_from_usize(capacity.states),
            fan_capacity: crate::u64_from_usize(capacity.fans),
            process_capacity: crate::u64_from_usize(capacity.processes),
            coalition_capacity: crate::u64_from_usize(capacity.coalitions),
            event_capacity: 4 * crate::u64_from_usize(EVENTS_PER_TICK_MAX),
        };
        let identity = RunIdentity {
            recording: Identity([1, 2]),
            run: Identity([3, number]),
            boot: Identity([4, 5]),
        };
        let dictionary = DictionaryCapacity {
            entries: 16_384,
            arena_bytes: 4 * 1024 * 1024,
        };
        let writer = Writer::create_with_system(&place, shape, dictionary, &identity, 0).unwrap();
        Self { writer, lock_path }
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        crate::ring::unlink_generation(self.writer.name()).unwrap();
        std::fs::remove_file(&self.lock_path).unwrap();
    }
}

/// Two ticks of this Mac, each published to the ring and filled into a second from the same
/// collector state.
struct Run {
    ring: Ring,
    files: FilesDictionary,
    seconds: [Second; 2],
    times: [ObservationTimes; 2],
    facts: Vec<u8>,
}

fn run_two_ticks() -> Run {
    let timebase = Timebase::read().unwrap();
    let mut collector = Collector::new(timebase, Duration::ZERO).unwrap();
    let mut ring = Ring::new(&collector);
    let mut publication = Publication::new(&ring.writer).unwrap();
    let mut files = FilesDictionary::new();
    let mut numbers = HashMap::new();
    let mut fill = SecondFill::new(&collector, crate::processes::own_pid().unwrap());
    let mut seconds = [Second::new(), Second::new()];
    let mut times = [ObservationTimes {
        wall_ns: 0,
        continuous_ns: 0,
        awake_ns: 0,
    }; 2];
    let mut meter = Meter::default();
    for tick in 1..=2_u64 {
        let children = (tick == 2).then(|| {
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                for _child in 0..4 {
                    std::process::Command::new("/bin/sleep")
                        .arg("0.01")
                        .status()
                        .unwrap();
                }
            })
        });
        let deadline = clock::now() + timebase.ticks(300_000_000).unwrap();
        let room = ring.writer.event_room();
        let mut both = Both {
            ring: &mut ring.writer,
            files: &mut files,
            numbers: &mut numbers,
        };
        collector
            .wait_until_with_identity(deadline, room, &mut meter, &mut both)
            .unwrap();
        if let Some(children) = children {
            children.join().unwrap();
        }
        let read = crate::recording::observation_times(timebase).unwrap();
        collector
            .read_battery(read.continuous_ns, &mut meter)
            .unwrap();
        collector
            .read_disks(read.continuous_ns, &mut meter)
            .unwrap();
        collector.read_system(&mut meter).unwrap();
        collector.read_with_identity(&mut meter, &mut both).unwrap();
        collector.prepare_process_gpu();
        publication
            .publish(&mut ring.writer, &collector, tick, Some(&read))
            .unwrap();
        let index = usize::try_from(tick - 1).unwrap();
        fill.fill(&mut seconds[index], &collector, tick, &read, |reference| {
            numbers[&reference]
        });
        times[index] = read;
    }
    let mut buffer = vec![0; recording_files::bounds::FACTS_BYTES_MAX];
    let length = facts_encode_of(&collector, &mut buffer);
    buffer.truncate(length);
    Run {
        ring,
        files,
        seconds,
        times,
        facts: buffer,
    }
}

/// What the ring gave back for one tick.
struct RingTick {
    tick: Tick,
    identities: Vec<IdentityObservation>,
}

fn tick_buffers(shape: Shape) -> TickBuffers {
    let size = |value: u64| usize::try_from(value).unwrap();
    TickBuffers {
        cpus: Vec::with_capacity(size(shape.cpu_capacity)),
        interfaces: Vec::with_capacity(size(shape.interface_capacity)),
        gpu_active_ns: Vec::with_capacity(size(shape.state_capacity)),
        core_active_ns: vec![0; size(shape.core_capacity) * size(shape.state_capacity)],
        core_state_counts: Vec::with_capacity(size(shape.core_capacity)),
        state_capacity: size(shape.state_capacity),
        fan_rpm: Vec::with_capacity(size(shape.fan_capacity)),
        processes: Vec::with_capacity(size(shape.process_capacity)),
        coalitions: Vec::with_capacity(size(shape.coalition_capacity)),
    }
}

fn ring_ticks(reader: &mut RingReader) -> [RingTick; 2] {
    [1, 2].map(|number| {
        let mut tick = Tick::from_buffers(tick_buffers(reader.shape()));
        let mut identities = Vec::with_capacity(tick.processes.capacity());
        let found = reader
            .read_identity_into(&mut tick, &mut identities)
            .unwrap();
        assert!(matches!(found, Found::Publication { tick, .. } if tick == number));
        RingTick { tick, identities }
    })
}

/// A ring event and the program its identity names, as bytes.
struct RingEvent {
    number: u64,
    tick: u64,
    event: Event,
    identity: IdentityObservation,
    program: Option<(Vec<u8>, Option<Vec<u8>>)>,
}

fn ring_events(reader: &mut RingReader) -> Vec<RingEvent> {
    let mut events = Vec::new();
    let mut name = [0; crate::ring::PROGRAM_PATH_BYTES_MAX];
    let mut app = [0; crate::ring::PROGRAM_PATH_BYTES_MAX];
    for _event in 0..4 * EVENTS_PER_TICK_MAX {
        let mut identity = IdentityObservation::EMPTY;
        let mut buffers = ProgramBuffers {
            executable_name: &mut name,
            app_path: &mut app,
        };
        let (found, lengths) = reader
            .read_event_identity_bytes(&mut identity, &mut buffers)
            .unwrap();
        let FoundEvent::Event {
            number,
            tick,
            event,
        } = found
        else {
            break;
        };
        let names = matches!(identity.identity, ProcessIdentity::Measured { .. });
        let program = names.then(|| {
            let app = (lengths.app_path > 0).then(|| app[..lengths.app_path].to_vec());
            (name[..lengths.executable_name].to_vec(), app)
        });
        events.push(RingEvent {
            number,
            tick,
            event,
            identity,
            program,
        });
    }
    events
}

/// The value of `series` in `second`, none where absent.
fn value(second: &Second, series: Series) -> Option<i64> {
    let mut found = second.machine.iter().filter(|value| value.series == series);
    let first = found.next().map(|value| value.value);
    assert!(found.next().is_none(), "{series:?} is in the second twice");
    first
}

fn series(name: &str, instance: u32) -> Series {
    Series {
        reading: code_named(name),
        instance,
    }
}

/// The code of reading `name`, looked up at run time since the name is a test's argument.
fn code_named(name: &str) -> u16 {
    recording_files::machine::MACHINE_READINGS
        .iter()
        .find(|reading| reading.name == name)
        .unwrap_or_else(|| panic!("no reading {name}"))
        .code
}

/// The instance whose label on reading `name` has `number` and `text`.
fn labelled(second: &Second, name: &str, number: u64, text: &[u8]) -> Option<u32> {
    second
        .labels
        .iter()
        .find(|label| {
            label.series.reading == code_named(name)
                && label.number == number
                && second.label_text(label) == text
        })
        .map(|label| label.series.instance)
}

fn change(before: u64, after: u64) -> Option<i64> {
    after
        .checked_sub(before)
        .and_then(|change| i64::try_from(change).ok())
}

fn float(value: f64) -> i64 {
    value.to_bits().cast_signed()
}

fn gauge(value: u64) -> i64 {
    i64::try_from(value).unwrap()
}

#[test]
fn a_second_holds_every_reading_the_ring_holds_for_its_tick() {
    // Goal: the files mode records everything today's ring records, so the move loses nothing.
    // Method: read two ticks of this Mac, publish each to a ring and fill each into a second
    // from the same collector state, then compare every reading the ring gives back with the
    // second: gauges as read, counters as their change from the tick before, absences alike.
    let run = run_two_ticks();
    let mut reader = RingReader::open_generation(run.ring.writer.name()).unwrap();
    let ticks = ring_ticks(&mut reader);
    let events = ring_events(&mut reader);
    let [first, second] = &run.seconds;

    machine_check(&ticks, second, &run.times[1]);
    battery_check(&ticks[0].tick, first, &run.times[0]);
    let mut exits_named = 0;
    for (tick, filled) in ticks.iter().zip(&run.seconds) {
        processes_gauges_check(&reader, &run.files, tick, filled);
        exits_named += events_check(&run.files, &events, filled);
    }
    // The children forked during the second tick's wait start and exit in it, so the events
    // checked above are not none, and their exits' programs are checked.
    assert!(!second.events.is_empty());
    assert!(exits_named > 0);
    processes_changes_check(&ticks, first, second);
    coalitions_check(&ticks, second);
    facts_check(&ticks[1].tick, &run.facts);
    assert!(ticks[1].tick.process_gpu_ns().iter().all(Option::is_none));
}

fn machine_check(ticks: &[RingTick; 2], second: &Second, times: &ObservationTimes) {
    let [before, after] = [&ticks[0].tick, &ticks[1].tick];
    cpus_check(before, after, second);
    memory_check(before, after, second);
    interfaces_check(before, after, second);
    ioreport_check(before, after, second);
    smc_check(after, second);
    battery_check(after, second, times);
    disks_check(before, after, second);
    system_check(after, second);
    assert_eq!(
        value(second, series("processes_refused", 0)),
        Some(i64::from(after.processes_refused))
    );
    assert_eq!(
        value(second, series("processes_gone", 0)),
        Some(i64::from(after.processes_gone))
    );
    for (name, dropped) in [
        ("dropped_starts", after.dropped.starts),
        ("dropped_execs", after.dropped.execs),
        ("dropped_exits", after.dropped.exits),
    ] {
        assert_eq!(
            value(second, series(name, 0)),
            Some(gauge(dropped)),
            "{name}"
        );
    }
    assert_eq!(value(second, series("machine_values_left_out", 0)), Some(0));
}

fn cpus_check(before: &Tick, after: &Tick, second: &Second) {
    assert_eq!(before.cpus.len(), after.cpus.len());
    for (cpu, (then, now)) in before.cpus.iter().zip(&after.cpus).enumerate() {
        let instance = u32::try_from(cpu).unwrap();
        for (name, then, now) in [
            ("cpu_user_ticks", then.user, now.user),
            ("cpu_system_ticks", then.system, now.system),
            ("cpu_nice_ticks", then.nice, now.nice),
            ("cpu_idle_ticks", then.idle, now.idle),
        ] {
            let expected = change(u64::from(then), u64::from(now));
            assert_eq!(
                value(second, series(name, instance)),
                expected,
                "{name} {cpu}"
            );
        }
    }
}

fn memory_check(before: &Tick, after: &Tick, second: &Second) {
    let (then, now) = (&before.memory, &after.memory);
    for (name, read) in [
        ("memory_total_bytes", now.total_bytes),
        ("memory_free_bytes", now.free_bytes),
        ("memory_active_bytes", now.active_bytes),
        ("memory_inactive_bytes", now.inactive_bytes),
        ("memory_speculative_bytes", now.speculative_bytes),
        ("memory_wired_bytes", now.wired_bytes),
        ("memory_compressed_bytes", now.compressed_bytes),
        ("memory_anonymous_bytes", now.anonymous_bytes),
        ("memory_file_backed_bytes", now.file_backed_bytes),
        ("memory_purgeable_bytes", now.purgeable_bytes),
        ("swap_total_bytes", now.swap_total_bytes),
        ("swap_used_bytes", now.swap_used_bytes),
    ] {
        assert_eq!(value(second, series(name, 0)), Some(gauge(read)), "{name}");
    }
    for (name, then, now) in [
        (
            "swapped_in_bytes",
            then.swapped_in_bytes,
            now.swapped_in_bytes,
        ),
        (
            "swapped_out_bytes",
            then.swapped_out_bytes,
            now.swapped_out_bytes,
        ),
        ("memory_pageins", then.pageins, now.pageins),
        ("memory_pageouts", then.pageouts, now.pageouts),
        ("memory_compressions", then.compressions, now.compressions),
        (
            "memory_decompressions",
            then.decompressions,
            now.decompressions,
        ),
    ] {
        assert_eq!(value(second, series(name, 0)), change(then, now), "{name}");
    }
    let pressure = match now.pressure {
        crate::machine::Pressure::Normal => 0,
        crate::machine::Pressure::Warning => 1,
        crate::machine::Pressure::Critical => 2,
    };
    assert_eq!(value(second, series("memory_pressure", 0)), Some(pressure));
}

fn interfaces_check(before: &Tick, after: &Tick, second: &Second) {
    assert!(!after.interfaces.is_empty());
    for now in &after.interfaces {
        let name = now.name.as_str().as_bytes();
        let label = labelled(
            second,
            "interface_received_bytes",
            u64::from(now.index),
            name,
        );
        let instance = label.unwrap_or_else(|| panic!("no label for {}", now.name.as_str()));
        let then = before
            .interfaces
            .iter()
            .find(|then| then.index == now.index && then.name == now.name);
        let counters = |interface: &crate::interfaces::Interface| {
            [
                interface.received_bytes,
                interface.sent_bytes,
                interface.received_packets,
                interface.sent_packets,
                interface.receive_errors,
                interface.send_errors,
                interface.receive_drops,
            ]
        };
        for (offset, now_value) in counters(now).into_iter().enumerate() {
            let reading = code_named("interface_received_bytes") + u16::try_from(offset).unwrap();
            let expected = then.and_then(|then| change(counters(then)[offset], now_value));
            let found = value(second, Series { reading, instance });
            assert_eq!(found, expected, "{} counter {offset}", now.name.as_str());
        }
    }
    assert_eq!(value(second, series("interfaces_left_out", 0)), Some(0));
}

fn ioreport_check(before: &Tick, after: &Tick, second: &Second) {
    assert_eq!(
        second.tick.sources & SOURCE_IOREPORT != 0,
        after.ioreport_read
    );
    if !after.ioreport_read {
        assert_eq!(value(second, series("gpu_energy_nj", 0)), None);
        return;
    }
    let both = before.ioreport_read;
    let expected = both
        .then(|| change(before.gpu_energy_nj, after.gpu_energy_nj))
        .flatten();
    assert_eq!(value(second, series("gpu_energy_nj", 0)), expected);
    for (state, &now) in after.gpu_active_ns.iter().enumerate() {
        let instance = u32::try_from(state).unwrap();
        let then = both.then(|| before.gpu_active_ns.get(state)).flatten();
        let expected = then.and_then(|&then| change(then, now));
        assert_eq!(
            value(second, series("gpu_state_active_ns", instance)),
            expected
        );
    }
    for core in 0..after.core_count() {
        let now = after.core_active_ns(core);
        let then = (both && core < before.core_count()).then(|| before.core_active_ns(core));
        let khz = after.core_state_khz(core);
        for (state, &now_ns) in now.iter().enumerate() {
            let instance = u32::try_from(core * 256 + state).unwrap();
            let state_series = series("core_state_active_ns", instance);
            let expected = then
                .filter(|then| then.len() == now.len())
                .and_then(|then| change(then[state], now_ns));
            assert_eq!(
                value(second, state_series),
                expected,
                "core {core} state {state}"
            );
            let label = second
                .labels
                .iter()
                .find(|label| label.series == state_series);
            let known = khz.get(state).copied().filter(|&khz| khz > 0);
            assert_eq!(label.map(|label| label.number), known.map(u64::from));
        }
    }
}

fn smc_check(after: &Tick, second: &Second) {
    assert_eq!(second.tick.sources & SOURCE_SMC != 0, after.smc_read);
    if !after.smc_read {
        assert_eq!(value(second, series("power_watts", 0)), None);
        return;
    }
    let as_read = |reading: f32| Some(float(f64::from(reading)));
    assert_eq!(
        value(second, series("power_watts", 0)),
        as_read(after.power_watts)
    );
    assert_eq!(
        value(second, series("soc_celsius", 0)),
        as_read(after.soc_celsius)
    );
    assert_eq!(
        value(second, series("cpu_celsius", 0)),
        after.cpu_celsius.and_then(as_read)
    );
    assert_eq!(
        value(second, series("gpu_celsius", 0)),
        after.gpu_celsius.and_then(as_read)
    );
    for (fan, &rpm) in after.fan_rpm.iter().enumerate() {
        let instance = u32::try_from(fan).unwrap();
        assert_eq!(value(second, series("fan_rpm", instance)), as_read(rpm));
    }
}

/// The second holds the battery reading the ring repeats in its tick while the reading is fresh,
/// and names the battery among its sources only in the tick that read it.
fn battery_check(after: &Tick, second: &Second, times: &ObservationTimes) {
    let read = after
        .battery
        .filter(|battery| battery.source_continuous_ns == times.continuous_ns);
    assert_eq!(second.tick.sources & SOURCE_BATTERY != 0, read.is_some());
    let battery = after.battery.unwrap_or_default();
    let flag = |flag: Option<bool>| flag.map(i64::from);
    let fields = [
        ("battery_charge_current", battery.charge_current.map(gauge)),
        ("battery_charge_maximum", battery.charge_maximum.map(gauge)),
        (
            "battery_full_charge_capacity",
            battery.full_charge_capacity.map(gauge),
        ),
        (
            "battery_design_capacity",
            battery.design_capacity.map(gauge),
        ),
        ("battery_cycle_count", battery.cycle_count.map(gauge)),
        ("battery_charging", flag(battery.charging)),
        ("battery_external_power", flag(battery.external_power)),
        ("battery_voltage_mv", battery.voltage_mv.map(gauge)),
        ("battery_current_ma", battery.current_ma),
        ("battery_adapter_watts", battery.adapter_watts.map(gauge)),
    ];
    for (name, expected) in fields {
        assert_eq!(value(second, series(name, 0)), expected, "{name}");
    }
}

fn disks_check(before: &Tick, after: &Tick, second: &Second) {
    assert_eq!(
        second.tick.sources & SOURCE_DISKS != 0,
        after.disks.is_some()
    );
    let Some(now) = after.disks else {
        return;
    };
    let state = match now.state {
        crate::disks::ScanState::Complete => 0,
        crate::disks::ScanState::Failed => 1,
        crate::disks::ScanState::Exhausted => 2,
        crate::disks::ScanState::Partial => 3,
    };
    assert_eq!(value(second, series("disks_scan_state", 0)), Some(state));
    assert_eq!(value(second, series("disks_left_out", 0)), Some(0));
    for disk in &now.records[..now.count] {
        let name = disk_name(&disk.name);
        let instance = labelled(second, "disk_read_bytes", disk.driver_id, name).unwrap();
        assert_eq!(
            labelled(second, "disk_written_bytes", disk.media_id, b""),
            Some(instance)
        );
        assert_eq!(
            value(second, series("disk_failed", instance)),
            Some(i64::from(disk.failed))
        );
        let then = before.disks.and_then(|then| {
            then.records[..then.count]
                .iter()
                .find(|then| (then.driver_id, then.media_id) == (disk.driver_id, disk.media_id))
                .copied()
        });
        for (offset, (name, now_value)) in disk_counters(disk).into_iter().enumerate() {
            let then_value = then.and_then(|then| disk_counters(&then)[offset].1);
            let expected = then_value
                .zip(now_value)
                .and_then(|(then, now)| change(then, now));
            assert_eq!(value(second, series(name, instance)), expected, "{name}");
        }
    }
}

fn disk_counters(disk: &crate::disks::DiskReading) -> [(&'static str, Option<u64>); 8] {
    [
        ("disk_read_bytes", disk.read_bytes),
        ("disk_written_bytes", disk.write_bytes),
        ("disk_reads", disk.read_operations),
        ("disk_writes", disk.write_operations),
        ("disk_read_ns", disk.read_time_ns),
        ("disk_write_ns", disk.write_time_ns),
        ("disk_read_errors", disk.read_errors),
        ("disk_write_errors", disk.write_errors),
    ]
}

fn disk_name(name: &[u8]) -> &[u8] {
    let end = name
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(name.len());
    &name[..end]
}

fn system_check(after: &Tick, second: &Second) {
    assert_eq!(
        second.tick.sources & SOURCE_SYSTEM != 0,
        after.system.is_some()
    );
    let reading = after.system.unwrap().reading;
    let averages = reading.load_average.map_or([None; 3], |averages| {
        averages.map(|average| Some(float(average)))
    });
    for (name, expected) in [
        ("load_average_1", averages[0]),
        ("load_average_5", averages[1]),
        ("load_average_15", averages[2]),
        ("open_files", reading.open_files.map(gauge)),
        ("open_files_limit", reading.open_files_limit.map(gauge)),
        ("thermal_pressure", reading.thermal_pressure.map(i64::from)),
        (
            "gpu_memory_in_use_bytes",
            reading
                .gpu_memory
                .and_then(|memory| memory.in_use_bytes.map(gauge)),
        ),
        (
            "gpu_memory_allocated_bytes",
            reading
                .gpu_memory
                .and_then(|memory| memory.allocated_bytes.map(gauge)),
        ),
    ] {
        assert_eq!(value(second, series(name, 0)), expected, "{name}");
    }
}

/// The program a ring identity names, as bytes, none where it names no program.
fn ring_program(
    reader: &RingReader,
    identity: &ProcessIdentity,
) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let ProcessIdentity::Measured { program, .. } = identity else {
        return None;
    };
    let mut name = [0; crate::ring::PROGRAM_PATH_BYTES_MAX];
    let mut app = [0; crate::ring::PROGRAM_PATH_BYTES_MAX];
    let (name_length, app_length) = reader
        .copy_program(
            program,
            &mut ProgramBuffers {
                executable_name: &mut name,
                app_path: &mut app,
            },
        )
        .unwrap();
    let app = (app_length > 0).then(|| app[..app_length].to_vec());
    Some((name[..name_length].to_vec(), app))
}

/// The program of files entry `number`, as bytes, none for the unidentified entry.
fn files_program(files: &FilesDictionary, number: u32) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    (number != PROGRAM_UNREAD).then(|| {
        let program = files.program(number);
        (
            program.executable_name.to_vec(),
            program.app_path.map(<[u8]>::to_vec),
        )
    })
}

/// The creation a ring identity names: its unique id and pid version, zeros where unread.
fn creation_of(identity: &ProcessIdentity) -> (u64, i32) {
    let creation = match identity {
        ProcessIdentity::Measured { creation, .. } => Some(*creation),
        ProcessIdentity::Unavailable { creation, .. } => *creation,
    };
    creation.map_or((0, 0), |creation| {
        (creation.unique_id, creation.pid_version)
    })
}

/// The live rows of `second`, those that are not the final usage of an exit.
fn live_rows(second: &Second) -> &[SecondProcess] {
    // An exit may share a live row. Only live samples include the task's threads.
    let count = second
        .processes
        .partition_point(|row| row.usage.has(THREADS));
    &second.processes[..count]
}

fn processes_gauges_check(
    reader: &RingReader,
    files: &FilesDictionary,
    ring: &RingTick,
    second: &Second,
) {
    let rows = live_rows(second);
    assert_eq!(rows.len(), ring.tick.processes.len());
    for (process, row) in ring.tick.processes.iter().zip(rows) {
        let observation = ring
            .identities
            .iter()
            .find(|observation| observation.pid == process.pid);
        let identity = observation.map(|observation| observation.identity);
        assert_eq!(row.identity.pid, process.pid);
        let (unique_id, pid_version) = identity.as_ref().map_or((0, 0), creation_of);
        assert_eq!(
            (row.identity.unique_id, row.identity.pid_version),
            (unique_id, pid_version)
        );
        assert_eq!(row.identity.start_awake_ns, process.usage.awake_ns_at_start);
        let expected = identity.and_then(|identity| ring_program(reader, &identity));
        assert_eq!(
            files_program(files, row.program),
            expected,
            "pid {}",
            process.pid
        );
        let gauges = [
            process.usage.resident_bytes,
            process.usage.footprint_bytes,
            u64::try_from(process.task.threads).unwrap(),
        ];
        for (offset, read) in gauges.into_iter().enumerate() {
            let reading = PROCESS_GAUGE_FIRST + offset;
            assert!(row.usage.has(reading));
            assert_eq!(row.usage.values[reading], gauge(read));
        }
    }
}

fn process_counters(process: &crate::processes::Process) -> [u64; PROCESS_GAUGE_FIRST] {
    let (usage, task) = (&process.usage, &process.task);
    [
        usage.user_ns,
        usage.system_ns,
        usage.energy_nj,
        usage.instructions,
        usage.super_instructions,
        usage.cycles,
        usage.idle_wakeups,
        usage.interrupt_wakeups,
        usage.pageins,
        usage.disk_read_bytes,
        usage.disk_written_bytes,
        u64::try_from(task.faults).unwrap(),
        u64::try_from(task.context_switches).unwrap(),
        u64::try_from(task.mach_syscalls).unwrap(),
        u64::try_from(task.unix_syscalls).unwrap(),
    ]
}

fn processes_changes_check(ticks: &[RingTick; 2], first: &Second, second: &Second) {
    for row in live_rows(first) {
        for reading in 0..PROCESS_GAUGE_FIRST {
            assert_eq!(row.usage.absences[reading], Some(Absence::NoBaseline));
        }
    }
    let [before, after] = ticks;
    let first_rows = live_rows(first);
    for (process, row) in after.tick.processes.iter().zip(live_rows(second)) {
        // The App rule takes a change since the read of the same unique id at the tick before,
        // where its start agrees, so an exec, which keeps both, keeps the change
        // (model/src/apps.rs, derive_deltas). A unique id of zero is one the collector could not
        // read.
        let then = before
            .tick
            .processes
            .iter()
            .zip(first_rows)
            .find(|(then, then_row)| {
                then.pid == process.pid
                    && row.identity.unique_id != 0
                    && then_row.identity.unique_id == row.identity.unique_id
            });
        for (reading, now) in process_counters(process).into_iter().enumerate() {
            match then {
                None => assert_eq!(row.usage.absences[reading], Some(Absence::NoBaseline)),
                Some((_, then_row))
                    if then_row.identity.start_awake_ns != row.identity.start_awake_ns =>
                {
                    assert_eq!(row.usage.absences[reading], Some(Absence::OtherCreation));
                }
                Some((then, _)) => match change(process_counters(then)[reading], now) {
                    Some(expected) => assert_eq!(row.usage.values[reading], expected),
                    None => assert_eq!(row.usage.absences[reading], Some(Absence::WentBack)),
                },
            }
        }
    }
}

fn coalition_counters(coalition: &crate::coalitions::Coalition) -> [u64; COALITION_READINGS] {
    [
        coalition.tasks_started,
        coalition.tasks_exited,
        coalition.cpu_ns,
        coalition.interrupt_wakeups,
        coalition.idle_wakeups,
        coalition.disk_read_bytes,
        coalition.disk_written_bytes,
        coalition.gpu_ns,
        coalition.energy_nj,
    ]
}

fn coalitions_check(ticks: &[RingTick; 2], second: &Second) {
    let [before, after] = [&ticks[0].tick, &ticks[1].tick];
    assert!(!after.coalitions.is_empty());
    assert_eq!(second.coalitions.len(), after.coalitions.len());
    for now in &after.coalitions {
        let row = second
            .coalitions
            .iter()
            .find(|row| row.coalition == now.id)
            .unwrap_or_else(|| panic!("no coalition {}", now.id));
        let then = before.coalitions.iter().find(|then| then.id == now.id);
        for (reading, now_value) in coalition_counters(now).into_iter().enumerate() {
            match then.map(|then| change(coalition_counters(then)[reading], now_value)) {
                None => assert_eq!(row.usage.absences[reading], Some(Absence::NoBaseline)),
                Some(Some(expected)) => assert_eq!(row.usage.values[reading], expected),
                Some(None) => assert_eq!(row.usage.absences[reading], Some(Absence::WentBack)),
            }
        }
    }
}

/// Checks the events of `second` against the ring's, and gives the exits whose program it
/// checked: against their start's or exec's, or as none where their creation was not read.
fn events_check(files: &FilesDictionary, events: &[RingEvent], second: &Second) -> usize {
    let ring: Vec<&RingEvent> = events
        .iter()
        .filter(|event| event.tick == second.tick.tick)
        .collect();
    assert_eq!(second.events.len(), ring.len(), "tick {}", second.tick.tick);
    let mut exits_named = 0;
    for (event, filled) in ring.into_iter().zip(&second.events) {
        assert_eq!(filled.number, event.number);
        let (kind, pid) = match event.event {
            Event::Start { pid, coalition } => (
                EventKind::Start {
                    coalition: coalition.unwrap_or(0),
                },
                pid,
            ),
            Event::Exec { pid } => (EventKind::Exec, pid),
            Event::Exit { pid, noticed, .. } => {
                let noticed = match noticed {
                    Noticed::OnExit => ExitNoticed::OnExit,
                    Noticed::AlreadyExited => ExitNoticed::AlreadyExited,
                };
                (EventKind::Exit(noticed), pid)
            }
        };
        assert_eq!((filled.kind, filled.identity.pid), (kind, pid));
        let (unique_id, pid_version) = creation_of(&event.identity.identity);
        assert_eq!(
            (filled.identity.unique_id, filled.identity.pid_version),
            (unique_id, pid_version)
        );
        if matches!(kind, EventKind::Exit(_)) {
            // The ring names no program for an exit. The files name the one the process's
            // start or exec named, where the run saw it.
            let started = events.iter().rev().find(|started| {
                started.number < event.number
                    && !matches!(started.event, Event::Exit { .. })
                    && started.identity.pid == pid
                    && creation_of(&started.identity.identity) == (unique_id, pid_version)
                    && started.program.is_some()
            });
            if (unique_id, pid_version) == (0, 0) {
                // An exit whose creation was not read names no process the run read, so the
                // files name no program for it.
                assert_eq!(filled.program, PROGRAM_UNREAD);
                exits_named += 1;
            } else if let Some(started) = started {
                assert_eq!(files_program(files, filled.program), started.program);
                exits_named += 1;
            }
        } else {
            assert_eq!(files_program(files, filled.program), event.program);
        }
        if let Event::Exit { last, .. } = &event.event {
            exit_row_check(second, filled, last);
        }
    }
    exits_named
}

/// An exit's final usage is its process's row in the same second.
fn exit_row_check(
    second: &Second,
    event: &SecondEvent,
    last: &Result<crate::processes::Usage, crate::processes::Unreadable>,
) {
    let row = second
        .processes
        .iter()
        .rev()
        .find(|row| row.identity == event.identity)
        .unwrap();
    match last {
        Ok(_) if event.identity.unique_id == 0 => {
            // The ring retains the unverified numeric read. The file cannot
            // attach a possible replacement's start or gauges to this notice.
            assert_eq!(row.identity.start_awake_ns, 0);
            assert_eq!(row.usage.present, 0);
        }
        Ok(_) if row.usage.has(THREADS) => {
            // The live row's gauges were checked against the sweep above.
            assert_ne!(event.identity.unique_id, 0);
        }
        Ok(usage) => {
            assert_eq!(row.identity.start_awake_ns, usage.awake_ns_at_start);
            assert_eq!(
                row.usage.values[PROCESS_GAUGE_FIRST],
                gauge(usage.resident_bytes)
            );
        }
        Err(crate::processes::Unreadable::Refused) => {
            assert_eq!(row.usage.absences[0], Some(Absence::Refused));
        }
        Err(crate::processes::Unreadable::Gone) => {
            assert_eq!(row.usage.absences[0], Some(Absence::ExitUnknown));
        }
    }
}

fn facts_check(after: &Tick, facts: &[u8]) {
    let machine = after.system.unwrap().machine;
    let decoded = facts_decode(facts).unwrap();
    let text = |fact: Option<crate::system::FactText>| fact.map(|fact| fact.as_str().to_owned());
    let bytes = |fact: Option<&[u8]>| fact.map(|fact| String::from_utf8(fact.to_vec()).unwrap());
    assert_eq!(bytes(decoded.model), text(machine.model));
    assert_eq!(bytes(decoded.chip), text(machine.chip));
    assert_eq!(bytes(decoded.architecture), text(machine.architecture));
    assert_eq!(decoded.cpu_cores, machine.cpu_cores);
    assert_eq!(decoded.gpu_cores, machine.gpu_cores);
    assert_eq!(decoded.memory_bytes, machine.memory_bytes);
    let levels = machine
        .levels
        .map(|levels| levels.map(|level| (level.name.as_str().to_owned(), level.logical_cpus)));
    let decoded_levels = decoded
        .levels
        .map(|levels| levels.map(|level| (bytes(Some(level.name)).unwrap(), level.logical_cpus)));
    assert_eq!(decoded_levels, levels);
    assert_eq!(
        decoded.boot_wall_ns,
        after.system.unwrap().reading.boot_wall_ns
    );
}
