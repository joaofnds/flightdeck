//! What is counted as coming back, over weeks made minute by minute.
use std::ops::Range;

use super::{Found, Kind, KindTimes, Repeats, Time, seconds_in};
use crate::live_happened::happened;
use crate::live_week::Did;
use crate::live_week::tests::{app, minutes, rested};

const DAY: u64 = 24 * 60;

fn of(repeats: &Repeats, kind: Kind) -> &KindTimes {
    repeats
        .kinds
        .iter()
        .find(|times| times.kind == kind)
        .unwrap()
}

fn when(times: &[Time]) -> Vec<Range<u64>> {
    times.iter().map(|time| time.seconds.clone()).collect()
}

#[test]
fn each_time_the_processor_was_busy_is_counted_with_the_app_that_did_most() {
    // Goal: the reader learns how often it happened and who is behind it. Method: a Mac
    // over half busy three times, twice for one App and once for another.
    let mut made = rested(0..DAY);
    for (busy, name) in [
        (100..110, "Builder"),
        (300..320, "Builder"),
        (700..705, "Player"),
    ] {
        made.whole(|hour| &mut hour.processor, busy.clone(), 80.0);
        made.app(Did::Processor, name, busy.clone(), 60.0);
        made.app(Did::Processor, "Helper", busy, 10.0);
    }

    let repeats = Found::of(&made.week()).within(minutes(0..DAY));

    let processor = of(&repeats, Kind::Processor);
    assert_eq!(
        when(&processor.times),
        [minutes(100..110), minutes(300..320), minutes(700..705)]
    );
    assert_eq!(
        processor.leaders(),
        [(app("Builder"), 2), (app("Player"), 1)]
    );
    let ahead = processor.times[0].ahead.iter();
    let ahead: Vec<_> = ahead.map(|ahead| ahead.did.as_str()).collect();
    assert_eq!(ahead, ["60%", "10%"]);
}

#[test]
fn a_reading_of_the_whole_mac_beside_an_app_says_how_much_of_it_was_the_app_s() {
    // Goal: a list that names the App ahead never gives the whole Mac's reading as that App's.
    // Method: a busy processor and a busy disk of which an App did a part, the disk of which
    // another did all, and memory that grew by more than any App's.
    let mut made = rested(0..DAY);
    made.whole(|hour| &mut hour.processor, 100..110, 80.0);
    made.whole(|hour| &mut hour.processor, 105..106, 90.0);
    made.app(Did::Processor, "Builder", 100..110, 60.0);
    for (busy, name, moved) in [(200..205, "Builder", 150.0), (300..305, "Copier", 200.0)] {
        made.whole(|hour| &mut hour.disk, busy.clone(), 200.0);
        made.app(Did::Disk, name, busy, moved);
    }
    made.whole(|hour| &mut hour.memory_all, 0..DAY, 32.0);
    made.whole(|hour| &mut hour.memory, 0..DAY, 10.0);
    made.whole(|hour| &mut hour.memory, 400..420, 16.0);
    made.app(Did::Memory, "Builder", 0..DAY, 1.0);
    made.app(Did::Memory, "Builder", 400..420, 6.0);

    let repeats = Found::of(&made.week()).within(minutes(0..DAY));

    let listed = |kind| {
        let times = of(&repeats, kind).times.iter();
        times.map(Time::said_beside_leader).collect::<Vec<_>>()
    };
    assert_eq!(
        listed(Kind::Processor),
        ["60% on average, with the processor at 81%, 90% in its busiest minute"]
    );
    assert_eq!(
        listed(Kind::Disk),
        [
            "150 MB/s of the disk's 200 MB/s on average",
            "200 MB/s on average"
        ]
    );
    assert_eq!(
        listed(Kind::Memory),
        ["Up by 5.0 GB of the Mac's 6.0 GB, to 16 of 32 GB"]
    );
}

#[test]
fn a_busy_network_names_the_app_that_moved_most_once_apps_were_recorded() {
    // Goal: downloads that come back say whose they were, those from before Flightdeck recorded it
    // name nobody, and the App that came back three times is listed. Method: a network busy four
    // times, the last three with an App that moved half of it.
    let mut made = rested(0..DAY);
    for start in [100, 300, 500, 700] {
        made.whole(|hour| &mut hour.network, start..start + 5, 10.0);
        if start > 100 {
            made.app(Did::Network, "Backup", start..start + 5, 5.0);
        }
    }

    let repeats = Found::of(&made.week()).within(minutes(0..DAY));

    let network = of(&repeats, Kind::Network);
    let listed = network.times.iter();
    let listed: Vec<_> = listed
        .map(|time| (time.leader().cloned(), time.said_beside_leader()))
        .collect();
    let led = "5.0 MB/s of the network's 10 MB/s on average";
    assert_eq!(listed[0], (None, "10 MB/s on average"));
    assert_eq!(listed[1..], [(); 3].map(|()| (Some(app("Backup")), led)));
    let apps = repeats.apps.iter();
    let apps: Vec<_> = apps
        .map(|own| (own.app.clone(), own.did, own.times.len()))
        .collect();
    assert_eq!(apps, [(app("Backup"), Did::Network, 3)]);
}

#[test]
fn memory_that_grew_by_less_than_an_app_s_is_not_given_as_that_app_s() {
    // Goal: an App whose memory grew while others gave theirs back is not said to have grown by
    // what was left of it.
    // Method: an App up by 9 GB while the Mac's memory goes up by 6.
    let mut made = rested(0..DAY);
    made.whole(|hour| &mut hour.memory_all, 0..DAY, 32.0);
    made.whole(|hour| &mut hour.memory, 0..DAY, 10.0);
    made.whole(|hour| &mut hour.memory, 400..420, 16.0);
    made.app(Did::Memory, "Builder", 0..DAY, 1.0);
    made.app(Did::Memory, "Builder", 400..420, 10.0);

    let repeats = Found::of(&made.week()).within(minutes(0..DAY));

    let grew = &of(&repeats, Kind::Memory).times[0];
    assert_eq!(grew.ahead[0].did, "up by 9.0 GB");
    assert_eq!(
        grew.said_beside_leader(),
        "Up by 9.0 GB as the Mac's grew by 6.0 GB, to 16 of 32 GB"
    );
}

#[test]
fn a_stretch_of_time_counts_the_same_over_a_day_as_over_a_week() {
    // Goal: no window gives another count than a longer one for what both hold. Method: a week in
    // which the disk is busy every three hours, and the last day of it both ways.
    let mut made = rested(0..7 * DAY);
    for hour in (0..7 * 24).step_by(3) {
        made.whole(|hour| &mut hour.disk, hour * 60..hour * 60 + 4, 300.0);
    }
    let found = Found::of(&made.week());

    let day = found.within(minutes(6 * DAY..7 * DAY));
    let week = found.within(minutes(0..7 * DAY));

    let last_day = minutes(6 * DAY..7 * DAY);
    let week = when(&of(&week, Kind::Disk).times).into_iter();
    let week: Vec<_> = week.filter(|time| time.start >= last_day.start).collect();
    assert_eq!(when(&of(&day, Kind::Disk).times), week);
    assert_eq!(week.len(), 8);
}

#[test]
fn what_began_before_the_window_is_counted_and_lasts_only_within_it() {
    // Goal: the first bar of a day is not lost and its length is of that day. Method: fans that
    // spin from ten minutes before the window to five minutes into it.
    let mut made = rested(0..DAY);
    made.whole(|hour| &mut hour.fans, 0..DAY, 1_200.0);
    made.whole(|hour| &mut hour.fans, 50..65, 4_000.0);

    let repeats = Found::of(&made.week()).within(minutes(60..DAY));

    let fans = of(&repeats, Kind::Fans);
    assert_eq!(when(&fans.times), [minutes(50..65)]);
    assert_eq!(seconds_in(&fans.times, &repeats.window), 5 * 60);
}

#[test]
fn time_nobody_recorded_is_told_apart_from_time_in_which_nothing_happened() {
    // Goal: a missing reading never looks like a rest. Method: a Mac busy on both sides of an hour
    // that has no reading.
    let mut made = rested(0..DAY);
    made.whole(|hour| &mut hour.processor, 100..200, 90.0);
    made.unrecorded(120..180);

    let repeats = Found::of(&made.week()).within(minutes(0..DAY));

    assert_eq!(repeats.recorded, [minutes(0..120), minutes(180..DAY)]);
    assert_eq!(
        when(&of(&repeats, Kind::Processor).times),
        [minutes(100..120), minutes(180..200)]
    );
}

#[test]
fn memory_that_grew_says_whose_it_was() {
    // Goal: the reader learns what took the memory, not what holds the most. Method: memory that
    // goes from 10 to 16 GB in two minutes, five of them one App's, beside an App that holds more.
    let mut made = rested(0..DAY);
    made.whole(|hour| &mut hour.memory, 0..60, 10.0);
    made.whole(|hour| &mut hour.memory, 60..DAY, 16.0);
    made.app(Did::Memory, "Holder", 0..DAY, 8.0);
    made.app(Did::Memory, "Builder", 0..60, 0.5);
    made.app(Did::Memory, "Builder", 60..DAY, 5.5);

    let repeats = Found::of(&made.week()).within(minutes(0..DAY));

    let memory = &of(&repeats, Kind::Memory).times;
    assert_eq!(memory.len(), 1);
    assert_eq!(memory[0].said, "Up by 6.0 GB, to 16 of 32 GB");
    assert_eq!(memory[0].leader(), Some(&app("Builder")));
    assert_eq!(memory[0].ahead[0].did, "up by 5.0 GB");
}

#[test]
fn an_app_that_came_back_is_listed_with_each_time_it_did() {
    // Goal: the owner sees an App kick in again and again, also where another did more. Method: an
    // App that uses a tenth of the processor four times while another uses more all day.
    let mut made = rested(0..DAY);
    made.app(Did::Processor, "Server", 0..DAY, 40.0);
    for start in [100, 300, 500, 700] {
        made.app(Did::Processor, "Builder", start..start + 10, 10.0);
    }
    made.app(Did::Processor, "Once", 900..910, 90.0);

    let repeats = Found::of(&made.week()).within(minutes(0..DAY));

    let apps = repeats.apps.iter();
    let apps: Vec<_> = apps.map(|own| (own.app.clone(), own.times.len())).collect();
    assert_eq!(apps, [(app("Builder"), 4)]);
    assert_eq!(repeats.apps[0].times[0].said, "10% on average");
}

#[test]
fn what_macos_called_pressure_is_told_in_its_word() {
    // Goal: the reader gets macOS's own verdict. Method: a minute at warning.
    let mut made = rested(0..DAY);
    made.whole(|hour| &mut hour.memory_pressure, 0..DAY, 0.0);
    made.whole(|hour| &mut hour.memory_pressure, 90..91, 1.0);

    let repeats = Found::of(&made.week()).within(minutes(0..DAY));

    let pressure = &of(&repeats, Kind::MemoryPressure).times;
    assert_eq!(pressure.len(), 1);
    assert_eq!(pressure[0].said, "Rose to warning");
}

#[test]
fn a_week_nobody_recorded_has_nothing_in_it() {
    // Goal: a new recording shows an empty page and no fault. Method: count over no hours.
    let repeats = Found::of(&crate::live_week::Week::default()).within(minutes(0..DAY));

    assert!(repeats.recorded.is_empty());
    assert!(repeats.kinds.iter().all(|kind| kind.times.is_empty()));
    assert!(repeats.apps.is_empty());
}

#[test]
fn the_list_of_what_happened_tells_of_the_same_times() {
    // Goal: the list and the count agree. Method: the fans, the disk and the graphics of one day,
    // told by both.
    let mut made = rested(0..DAY);
    made.whole(|hour| &mut hour.fans, 0..DAY, 1_200.0);
    made.whole(|hour| &mut hour.disk, 0..DAY, 1.0);
    made.whole(|hour| &mut hour.graphics, 0..DAY, 5.0);
    for start in [100, 300, 500] {
        made.whole(|hour| &mut hour.fans, start..start + 10, 3_000.0);
        made.whole(|hour| &mut hour.disk, start + 20..start + 25, 400.0);
        made.whole(|hour| &mut hour.graphics, start + 30..start + 40, 90.0);
    }
    let week = made.week();

    let told = happened(&week.lines(), week.seconds());

    let repeats = Found::of(&week).within(minutes(0..DAY));
    let titled = |title: &str| {
        let own = told.iter().filter(|told| told.title == title);
        let mut own: Vec<_> = own.map(|told| told.seconds.clone()).collect();
        own.reverse();
        own
    };
    assert_eq!(
        titled("The fans spun up"),
        when(&of(&repeats, Kind::Fans).times)
    );
    assert_eq!(
        titled("The disk was busy"),
        when(&of(&repeats, Kind::Disk).times)
    );
    assert_eq!(
        titled("The graphics were busy"),
        when(&of(&repeats, Kind::Graphics).times)
    );
}
