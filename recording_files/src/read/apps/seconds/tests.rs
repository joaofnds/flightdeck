use super::{AppSecond, Observed, Seconds};

/// An hour of a busy Mac's minute files keeps five of these lists a minute.
const OWNERS: u32 = 480;
const TICKS: u32 = 60;

#[test]
fn a_minute_of_mostly_idle_apps_takes_under_two_bytes_a_reading() {
    // Goal: half an hour of every App by the second stays small, since of the readings of 480
    // Apps on the author's Mac only one in seven differed from the reading before it. Method:
    // keep a minute in which each App changes every eighth second, read every reading back, and
    // count the bytes kept.
    let readings = readings(|owner, tick| i64::from(owner) << 32 | i64::from(tick / 8));

    let seconds = Seconds::new(&readings);

    assert_eq!(read_back(&seconds), readings);
    assert!(
        seconds.kept_bytes() < readings.len() * 2,
        "kept {} bytes of {} readings",
        seconds.kept_bytes(),
        readings.len()
    );
}

#[test]
fn a_minute_of_apps_that_all_change_every_second_reads_back_whole() {
    // Goal: readings that never repeat lose nothing. Method: give every reading a sum of its
    // own, and read every reading back.
    let readings = readings(|owner, tick| i64::from(owner * TICKS + tick));

    let seconds = Seconds::new(&readings);

    assert_eq!(read_back(&seconds), readings);
}

#[test]
fn an_app_whose_members_change_while_its_sum_stays_reads_back_whole() {
    // Goal: an idle App that gains or loses a process keeps its right count of processes in each
    // second. Method: give every reading a sum of zero and change the count alone.
    let mut readings = readings(|_, _| 0);
    for (owner, tick, observed) in &mut readings {
        observed.second.known = (*owner + *tick / 20) % 5;
    }

    let seconds = Seconds::new(&readings);

    assert_eq!(read_back(&seconds), readings);
}

#[test]
fn a_minute_whose_apps_all_count_different_processes_stays_as_small() {
    // Goal: a build starts and ends enough processes to give a minute hundreds of combinations of
    // counts, and that minute costs no more than a calm one. Method: give each App a count of its
    // own, let its sum change every eighth second, read every reading back, and count the bytes.
    let mut readings = readings(|owner, tick| i64::from(owner) << 32 | i64::from(tick / 8));
    for (owner, _, observed) in &mut readings {
        observed.second.known = *owner;
    }

    let seconds = Seconds::new(&readings);

    assert_eq!(read_back(&seconds), readings);
    assert!(
        seconds.kept_bytes() < readings.len() * 2,
        "kept {} bytes of {} readings",
        seconds.kept_bytes(),
        readings.len()
    );
}

#[test]
fn a_minute_whose_counts_never_repeat_takes_no_more_than_its_readings() {
    // Goal: the table of combinations never outgrows what it saves. Method: give every reading a
    // combination of its own, read every reading back, and count the bytes.
    let mut readings = readings(|_, _| 0);
    for (owner, tick, observed) in &mut readings {
        observed.second.known = *owner;
        observed.refused = *tick;
    }

    let seconds = Seconds::new(&readings);

    assert_eq!(read_back(&seconds), readings);
    assert!(seconds.kept_bytes() <= readings.len() * size_of::<Observed>());
}

fn readings(sum: impl Fn(u32, u32) -> i64) -> Vec<(u32, u32, Observed)> {
    let of_owner = |owner| {
        let sum = &sum;
        (0..TICKS).map(move |tick| {
            let second = AppSecond {
                known_sum: sum(owner, tick),
                known: 1,
                unknown: 0,
            };
            let observed = Observed {
                second,
                refused: 0,
                dropped: 0,
            };
            (owner, tick, observed)
        })
    };
    (0..OWNERS).flat_map(of_owner).collect()
}

fn read_back(seconds: &Seconds) -> Vec<(u32, u32, Observed)> {
    let place = |index: usize| u32::try_from(index).unwrap();
    (0..seconds.len())
        .map(|index| {
            let owner = place(index) / TICKS;
            (owner, place(index) % TICKS, seconds.at(index))
        })
        .collect()
}
