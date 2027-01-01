use recording_files::apps::KeyKind;

use recording_files::read::{Evidence, OwnerReading};

use super::{BoardApp, PROCESSES_APART_MAX, TableList, memory, processes};

/// A process of PID `pid` that used a tenth of a percent of the processor and holds `memory_bytes`.
fn process(pid: i32, memory_bytes: f64) -> BoardApp {
    BoardApp {
        key: (KeyKind::Process, pid.to_be_bytes().to_vec()),
        name: "worker".into(),
        color: None,
        processor_percent: Some(0.1),
        memory_bytes: Some(memory_bytes),
        disk_bytes: None,
        network_bytes: None,
        watts: None,
        processes: None,
        pid: Some(pid),
    }
}

#[test]
fn the_list_of_processes_keeps_the_biggest_of_each_reading_and_the_work_of_the_others() {
    // Goal: a Mac that ran thousands of processes shows the big ones at once and hides no work.
    // Method: list three times as many as it keeps apart for one reading, alike in processor use,
    // the last of which holds the most memory.
    let count = i32::try_from(3 * PROCESSES_APART_MAX).unwrap();
    let every: Vec<_> = (1..=count)
        .map(|pid| process(pid, f64::from(pid)))
        .collect();

    let kept = TableList::Processes.kept(every);

    let (together, apart) = kept.split_last().unwrap();
    assert_eq!(together.key.0, KeyKind::Ungrouped);
    assert!(apart.iter().any(|owner| owner.pid == Some(count)));
    assert!(apart.len() < usize::try_from(count).unwrap());
    let used = kept
        .iter()
        .filter_map(|owner| owner.processor_percent)
        .sum::<f64>();
    assert!((used - 0.1 * f64::from(count)).abs() < 1e-9);
}

#[test]
fn the_process_the_graphs_follow_stands_apart_however_little_it_did() {
    // Goal: a process followed from the search is in the list beside its graphs.
    // Method: list more than are kept apart, and color the one that read least.
    let count = i32::try_from(3 * PROCESSES_APART_MAX).unwrap();
    let mut every: Vec<_> = (1..=count)
        .map(|pid| BoardApp {
            processor_percent: Some(f64::from(pid)),
            ..process(pid, f64::from(pid))
        })
        .collect();
    assert!(!kept_apart(&every, 1));

    every[0].color = Some("#ffffff");

    assert!(kept_apart(&every, 1));
}

/// Whether the list of `every` process shows the one of PID `pid`.
fn kept_apart(every: &[BoardApp], pid: i32) -> bool {
    let kept = TableList::Processes.kept(every.to_vec());
    kept.iter().any(|owner| owner.pid == Some(pid))
}

#[test]
fn a_few_processes_all_stand_apart() {
    // Goal: no row of others stands under a list that leaves none out.
    // Method: list two processes.
    let few = vec![process(1, 1.0), process(2, 2.0)];

    assert_eq!(TableList::Processes.kept(few.clone()), few);
}

#[test]
fn memory_read_only_after_the_processes_exited_is_no_reading() {
    // Goal: a short App never looks like one that used no memory.
    // Method: read an App twice in four seconds, each time as its process exits, then one that
    // held a gigabyte at one of the two.
    let read = |highest: f64, sum: i64| OwnerReading {
        value: Some(highest),
        sum,
        known: Some(2),
        unknown: 0,
        evidence: Evidence::default(),
    };

    let exited = read(0.0, 0);

    assert_eq!(memory(&exited, 4.0), None);
    assert_eq!(processes(&exited, 4.0), Some(0.5));
    assert_eq!(memory(&read(1e9, 1_000_000_000), 4.0), Some(2.5e8));
}
