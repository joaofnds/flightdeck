use std::fs;
use std::path::Path;

use model::programs::Program;
use recording_files::facts::{Facts, facts_encode};
use recording_files::minute::MinuteEncoder;
use recording_files::names::{date_name, minute_name, open_name};
use recording_files::open_file::{
    Appended, DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader,
};
use recording_files::second::{
    Absence, Attribution, DISK_WRITTEN_BYTES, EventKind, ExitNoticed, PROCESS_READINGS,
    ProcessIdentity, SYSTEM_NS, Second, SecondEvent, SecondProcess, USER_NS, Usage,
};

use super::{arguments, inspect};

const START: u64 = 1_796_119_200;
const RUN: [u8; 16] = [0xab; 16];

#[test]
fn the_same_incident_reads_from_open_and_sealed_files() {
    // Goal: a seal preserves the evidence for two processes sharing a name, including an unknown
    // change, without identifying a bystander.
    // Method: write an unselected process, two probes and an exit, then compare both reports.
    let path = scratch::directory().join("incident");
    fs::create_dir_all(path.join("open")).unwrap();
    let open = path
        .join("open")
        .join(open_name(START / 60, RUN, 0).as_str());
    let bytes = incident();
    fs::write(&open, &bytes).unwrap();
    let report = read(&path);
    let tick = format!("tick\t{START}000000000\t{}\t0\t1\t1\t2", "ab".repeat(16));
    assert!(report.contains(&format!("{tick}\t-\t-\t-\t-\t-\t-\n")));
    assert!(report.contains("\t41\t101\t1\t0\tfd_probe_pair\tNoBaseline\t0\t3\tApp\n"));
    assert!(report.contains("\t42\t102\t1\t0\tfd_probe_pair\t3\t1\t1\n"));
    assert!(!report.contains("bystander"));
    assert!(!report.contains("\t43\t"));
    assert_detail_matches_raw(&report);
    for owner in ["app", "group"] {
        assert!(report.contains(&format!(
            "rank\trange\t-\t{owner}\tfd_probe_pair\tcpu_ns\t700000\t1\t1\t700000\n"
        )));
        let tick = format!("rank\ttick\t1796119200000000000\t{owner}");
        assert!(report.contains(&format!(
            "{tick}\tfd_probe_pair\tdisk_written_bytes\t6\t2\t0\t6\n"
        )));
    }
    let mut decoded = DecodedFile::new();
    assert!(
        OpenFileReader::new()
            .read(bytes.as_slice(), &mut decoded)
            .header
    );
    let mut sealed = Vec::new();
    MinuteEncoder::new()
        .encode(&decoded, START, &mut sealed)
        .unwrap();
    let date = path.join(date_name(START / 86_400).as_str());
    fs::create_dir(&date).unwrap();
    let minute = minute_name(START / 60, RUN, 0, START);
    fs::write(date.join(minute.as_str()), sealed).unwrap();
    assert!(inspect(&path, &[41], START..START + 1, &mut Vec::new()).is_err());
    fs::remove_file(open).unwrap();
    assert_eq!(report, read(&path));
}

#[test]
fn an_all_unknown_range_has_no_mean_even_with_an_empty_tick() {
    // Goal: a zero sum alone cannot distinguish inactivity from missing baselines.
    // Method: read one tick with unknown changes and a second tick without the processes.
    let path = scratch::directory().join("unknown");
    let directory = path.join("open");
    fs::create_dir_all(&directory).unwrap();
    let open = directory.join(open_name(START / 60, RUN, 0).as_str());
    let mut second = probes();
    for row in &mut second.processes {
        row.usage.withhold(USER_NS, Absence::NoBaseline);
    }
    let mut empty = Second::new();
    empty.tick = second.tick;
    empty.tick.wall_ns += 1_000_000_000;
    empty.tick.awake_ns += 1_000_000_000;
    empty.tick.continuous_ns += 1_000_000_000;
    empty.tick.tick += 1;
    fs::write(open, recording(&[second, empty])).unwrap();
    let mut output = Vec::new();
    inspect(&path, &[41, 42], START..START + 2, &mut output).unwrap();
    let report = String::from_utf8(output).unwrap();
    assert_eq!(report.matches("tick\t1796119201000000000\t").count(), 1);
    assert!(report.contains("rank\trange\t-\tapp\tfd_probe_pair\tcpu_ns\t0\t0\t2\t-\n"));
    assert!(
        report
            .contains("rank\ttick\t1796119200000000000\tapp\tfd_probe_pair\tcpu_ns\t0\t0\t2\t-\n")
    );
}

#[test]
fn two_ticks_in_one_wall_second_have_separate_incident_rankings() {
    // Goal: a combined second must not be reported twice as independent tick ranks.
    // Method: record a later tick one nanosecond after the first.
    let path = scratch::directory().join("same-second");
    let directory = path.join("open");
    fs::create_dir_all(&directory).unwrap();
    let open = directory.join(open_name(START / 60, RUN, 0).as_str());
    let mut next = probes();
    next.events.clear();
    next.processes[1].usage.values[USER_NS] = 0;
    next.tick.tick += 1;
    next.tick.awake_ns += 1;
    next.tick.continuous_ns += 1;
    next.tick.wall_ns += 1;
    fs::write(&open, recording(&[probes(), next])).unwrap();
    let report = read(&path);
    for kind in ["app", "group"] {
        for (offset, mean) in [(0, 700_000), (1, 0)] {
            let time = START * 1_000_000_000 + offset;
            assert!(report.contains(&format!(
                "rank\ttick\t{time}\t{kind}\tfd_probe_pair\tcpu_ns\t{mean}\t1\t1\t{mean}\n"
            )));
        }
    }
}

#[test]
fn the_incident_format_cannot_distinguish_two_ranks_at_the_same_nanosecond() {
    // Goal: a rank identifies its tick only by wall nanoseconds.
    // Method: keep the timestamp identical while advancing the tick number.
    let path = scratch::directory().join("same-instant");
    let directory = path.join("open");
    fs::create_dir_all(&directory).unwrap();
    let open = directory.join(open_name(START / 60, RUN, 0).as_str());
    let mut next = Second::new();
    next.tick = probes().tick;
    next.tick.tick += 1;
    next.tick.awake_ns += 1;
    next.tick.continuous_ns += 1;
    fs::write(open, recording(&[probes(), next])).unwrap();
    let error = inspect(&path, &[41], START..START + 1, &mut Vec::new()).unwrap_err();
    assert!(error.to_string().contains("ambiguous wall nanosecond"));
}

#[test]
fn only_requested_evidence_leaves_the_recording() {
    // Goal: preserve every sweep while keeping other processes and private names out.
    // Method: request only the bystander's pid, then the second before the recorded tick.
    let path = scratch::directory().join("private");
    let directory = path.join("open");
    fs::create_dir_all(&directory).unwrap();
    let open = directory.join(open_name(START / 60, RUN, 0).as_str());
    let bytes = incident();
    fs::write(&open, &bytes).unwrap();
    let mut output = Vec::new();
    inspect(&path, &[43], START..START + 1, &mut output).unwrap();
    let report = String::from_utf8(output).unwrap();
    assert_eq!(report.lines().count(), 2);
    assert!(report.starts_with("tick\t"));
    assert!(report.contains("\t43\t103\t1\t0\t-\t700000\t0\t3\tApp\n"));
    assert!(!report.contains("bystander"));
    let mut before = Vec::new();
    inspect(&path, &[41], START - 1..START, &mut before).unwrap();
    assert!(before.is_empty());
    fs::write(&open, &bytes[..bytes.len() - 1]).unwrap();
    assert!(inspect(&path, &[43], START..START + 1, &mut before).is_err());
}

#[test]
fn the_request_bounds_the_read_before_it_opens_any_recording() {
    // Goal: reject an unbounded interval or an unintended selection.
    // Method: pass the longest supported range, then malformed and out-of-range arguments.
    let parse = |pids, end| {
        let words = [
            "--directory",
            "test",
            "--pids",
            pids,
            "--from",
            "3",
            "--to",
            end,
        ];
        arguments(words.into_iter().map(Into::into))
    };
    let request = parse("41,42", "123").unwrap();
    assert_eq!(request.pids, [41, 42]);
    assert_eq!(request.seconds, 3..123);
    for pid in ["", "41,", "bad", "-2", "0"] {
        assert!(parse(pid, "4").is_err());
    }
    for end in ["2", "3", "124", "18446744073709551615"] {
        assert!(parse("41", end).is_err());
    }
}

fn read(path: &Path) -> String {
    let mut report = Vec::new();
    inspect(path, &[41, 42], START..START + 1, &mut report).unwrap();
    String::from_utf8(report).unwrap()
}

fn incident() -> Vec<u8> {
    recording(&[probes()])
}

#[test]
fn a_bundled_probe_cannot_be_ranked_as_a_bare_executable() {
    // Goal: a wrong App key must not look like missing evidence.
    // Method: put the same probe inside a bundle and ask for the usual ranks.
    let path = scratch::directory().join("bundled");
    let directory = path.join("open");
    fs::create_dir_all(&directory).unwrap();
    let open = directory.join(open_name(START / 60, RUN, 0).as_str());
    fs::write(open, recorded(&[probes()], Some(b"/Probe.app"))).unwrap();
    assert!(inspect(&path, &[41], START..START + 1, &mut Vec::new()).is_err());
}

fn recording(seconds: &[Second]) -> Vec<u8> {
    recorded(seconds, None)
}

fn recorded(seconds: &[Second], app_path: Option<&[u8]>) -> Vec<u8> {
    let mut writer = OpenFileWriter::new();
    let mut bytes = Vec::new();
    let mut facts = [0; 128];
    let length = facts_encode(&Facts::default(), &mut facts).unwrap();
    let header = OpenHeader {
        run: RUN,
        part: 0,
        wall_minute: START / 60,
        boot: 1,
        retention_offset_ns: 0,
        facts: &facts[..length],
    };
    writer.begin(&header, &mut bytes).unwrap();
    let programs = |entry| Program {
        executable_name: if entry == 0 {
            b"fd_probe_pair"
        } else {
            b"bystander"
        },
        app_path,
    };
    for second in seconds {
        assert!(matches!(
            writer.append(second, programs, &mut bytes).unwrap(),
            Appended::Written
        ));
    }
    bytes
}

fn probes() -> Second {
    let mut second = Second::new();
    second.tick.tick = 1;
    second.tick.wall_ns = START * 1_000_000_000;
    second.tick.awake_ns = 1;
    second.tick.continuous_ns = 2;
    second.tick.elapsed_ns = Some(1_000_000_000);
    for pid in 41..=43 {
        let mut usage = Usage::read([0; PROCESS_READINGS]);
        usage.values[USER_NS] = 700_000;
        usage.values[SYSTEM_NS] = 0;
        usage.values[DISK_WRITTEN_BYTES] = 3;
        if pid == 41 {
            usage.withhold(USER_NS, Absence::NoBaseline);
        }
        let identity = ProcessIdentity {
            pid,
            unique_id: u64::try_from(pid + 60).unwrap(),
            pid_version: 1,
            start_awake_ns: 0,
        };
        second.processes.push(SecondProcess {
            identity,
            program: u32::from(pid == 43),
            usage,
            attribution: Attribution::App,
        });
        if pid == 42 {
            second.events.push(SecondEvent {
                exit: None,
                number: 1,
                kind: EventKind::Exit(ExitNoticed::OnExit),
                identity,
                program: 0,
            });
        }
    }
    second
}

#[test]
fn the_incident_report_distinguishes_final_counters_from_a_rate() {
    // Goal: a final measurement, including a zero, can be compared with the source by ID.
    // Method: read a selected process with a 0.7 ms change and 300 ns of lifetime CPU.
    use recording_files::exit::{ExitCPU, ExitEvidence, FinalCPU, Image};
    let path = scratch::directory().join("lifetime");
    let directory = path.join("open");
    fs::create_dir_all(&directory).unwrap();
    let mut second = probes();
    second.events[0].exit = Some(ExitEvidence {
        watched_unique_id: std::num::NonZeroU64::new(102),
        pid_version: Some(1),
        parent: None,
        exit_awake_ns: Ok(1),
        cpu: ExitCPU::Verified(FinalCPU {
            user_ns: Some(300),
            system_ns: Some(0),
            start_awake_ns: Some(0),
        }),
        image: Ok(Image {
            first_tick: 1,
            last_tick: 1,
        }),
    });
    let open = directory.join(open_name(START / 60, RUN, 0).as_str());
    fs::write(open, recording(&[second])).unwrap();

    let mut output = Vec::new();
    inspect(&path, &[42], START..START + 1, &mut output).unwrap();
    let report = String::from_utf8(output).unwrap();

    assert!(!report.contains("\t41\t"));
    assert!(report.contains(&format!(
        "lifetime\t{START}000000000\t{}\t0\t1\t42\t102\t1\t0\tfd_probe_pair\
         \t1\t300\t0\t0\t1\t-\t-\t1\t1\t102\n",
        "ab".repeat(16)
    )));
    assert!(report.contains("fd_probe_pair\t700000\t0\t3\tApp\n"));
    assert_detail_matches_raw(&report);
}

#[test]
fn the_incident_report_marks_a_minimum_apart_from_final_counters() {
    // Goal: a reader of the lifetime line cannot take an observed minimum for final CPU.
    // Method: read a selected exit whose final usage read found the process gone.
    use recording_files::exit::{ExitCPU, ExitEvidence, FinalCPUUnavailable, Image};
    let path = scratch::directory().join("minimum");
    let directory = path.join("open");
    fs::create_dir_all(&directory).unwrap();
    let mut second = probes();
    second.events[0].exit = Some(ExitEvidence {
        watched_unique_id: std::num::NonZeroU64::new(102),
        pid_version: Some(1),
        parent: None,
        exit_awake_ns: Err(recording_files::exit::ExitTimeUnavailable::Unread),
        cpu: ExitCPU::Minimum {
            user_ns: 300,
            system_ns: 0,
            reason: FinalCPUUnavailable::UsageGone,
        },
        image: Ok(Image {
            first_tick: 1,
            last_tick: 1,
        }),
    });
    let open = directory.join(open_name(START / 60, RUN, 0).as_str());
    fs::write(open, recording(&[second])).unwrap();

    let mut output = Vec::new();
    inspect(&path, &[42], START..START + 1, &mut output).unwrap();
    let report = String::from_utf8(output).unwrap();

    assert!(report.contains(&format!(
        "lifetime\t{START}000000000\t{}\t0\t1\t42\t102\t1\t0\tfd_probe_pair\
         \t1\tminimum-user-ns:300\tminimum-system-ns:0\tminimum-reason:UsageGone\
         \tUnread\t-\t-\t1\t1\t102\n",
        "ab".repeat(16)
    )));
    assert!(!report.contains("\t1\t300\t0\t"));
    assert_detail_matches_raw(&report);
}

fn assert_detail_matches_raw(report: &str) {
    let mut raw: Vec<_> = report
        .lines()
        .filter(|line| line.starts_with("row\t") || line.starts_with("lifetime\t"))
        .collect();
    let mut detail: Vec<_> = report
        .lines()
        .filter_map(|line| line.strip_prefix("detail-"))
        .collect();

    raw.sort_unstable();
    detail.sort_unstable();

    assert!(!raw.is_empty());
    assert_eq!(detail, raw);
}
