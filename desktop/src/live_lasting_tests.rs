//! What is still going, over weeks made minute by minute.
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;

use super::{Keeps, Lasting, Outgrowing, outgrowing, still_going};
use crate::live_week::Did;
use crate::live_week::tests::{Made, app, minutes, rested};

const HOUR: u64 = 60;
/// Of a Mac of eight cores, in percent.
const ONE_CORE: f32 = 12.5;

/// A recording of `hours` hours of a Mac of eight cores and 32 GB, of which every App rests.
fn made(hours: u64) -> Made {
    let mut made = rested(0..hours * HOUR);
    made.whole(|hour| &mut hour.cores, 0..hours * HOUR, 8.0);
    made
}

/// Has the memory of `name` go evenly from `first` to `last` over `over`.
fn climbs(made: &mut Made, name: &str, over: Range<u64>, (first, last): (f32, f32)) {
    let length = (over.end - over.start).to_f32().unwrap();
    for minute in over.clone() {
        let share = (minute - over.start).to_f32().unwrap() / length;
        let value = first + (last - first) * share;
        made.app(Did::Memory, name, minute..minute + 1, value);
    }
}

fn titles(made: Made) -> Vec<String> {
    let lasting = still_going(&made.week());
    lasting.iter().map(Lasting::title).collect()
}

fn details(made: Made) -> Vec<String> {
    let lasting = still_going(&made.week());
    lasting.iter().map(Lasting::detail).collect()
}

#[test]
fn an_app_that_keeps_a_core_busy_for_hours_is_still_going() {
    // Goal: a program that runs away is named with what it takes and for how long. Method: one
    // core for the last seven hours of ten.
    let mut made = made(10);
    made.app(Did::Processor, "Runaway", 3 * HOUR..10 * HOUR, ONE_CORE);

    let lasting = still_going(&made.week());

    assert_eq!(lasting.len(), 1);
    assert_eq!(lasting[0].app, app("Runaway"));
    assert_eq!(lasting[0].seconds, minutes(3 * HOUR..10 * HOUR));
    assert_eq!(lasting[0].title(), "Runaway keeps a core busy");
    assert_eq!(lasting[0].detail(), "13% of the processor for 7 hours");
}

#[test]
fn several_cores_are_counted() {
    // Goal: the title says how much is busy. Method: three cores for seven hours.
    let mut made = made(10);
    let worked = 3 * HOUR..10 * HOUR;
    made.app(Did::Processor, "Runaway", worked, 3.0 * ONE_CORE);

    assert_eq!(titles(made), ["Runaway keeps 3 cores busy"]);
}

#[test]
fn work_that_ended_is_not_still_going() {
    // Goal: nothing is flagged that needs nothing done. Method: one core for eight hours that ended
    // ten minutes ago.
    let mut made = made(10);
    let worked = HOUR..10 * HOUR - 10;
    made.app(Did::Processor, "Runaway", worked, ONE_CORE);

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn work_of_less_than_six_hours_is_not_lasting() {
    // Goal: a long build is not flagged. Method: one core for one minute less than six hours.
    let mut made = made(10);
    let worked = 4 * HOUR + 1..10 * HOUR;
    made.app(Did::Processor, "Build", worked, ONE_CORE);

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn a_short_pause_does_not_end_it() {
    // Goal: one slow minute does not start the hours again. Method: a pause of five minutes in
    // the middle of seven hours.
    let mut made = made(10);
    let worked = 3 * HOUR..10 * HOUR;
    made.app(Did::Processor, "Runaway", worked, ONE_CORE);
    made.app(Did::Processor, "Runaway", 6 * HOUR..6 * HOUR + 5, 0.0);

    assert_eq!(details(made), ["12% of the processor for 7 hours"]);
}

#[test]
fn work_that_stops_and_starts_is_not_lasting() {
    // Goal: an app used all day is not flagged. Method: eight hours in which one minute in ten
    // is at rest.
    let mut made = made(10);
    made.app(Did::Processor, "Used", 2 * HOUR..10 * HOUR, ONE_CORE);
    for pause in (2 * HOUR..10 * HOUR).step_by(10) {
        made.app(Did::Processor, "Used", pause..pause + 1, 0.0);
    }

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn sleep_neither_ends_it_nor_counts() {
    // Goal: the hours told are those it ran. Method: four hours nobody recorded in the middle of
    // twelve.
    let mut made = made(16);
    made.app(Did::Processor, "Runaway", 4 * HOUR..16 * HOUR, ONE_CORE);
    made.unrecorded(8 * HOUR..12 * HOUR);

    assert_eq!(details(made), ["13% of the processor for 8 hours"]);
}

#[test]
fn what_began_before_the_recording_says_so() {
    // Goal: no start is told that nobody saw. Method: one core over all that is kept.
    let mut made = made(80);
    made.app(Did::Processor, "Runaway", 0..80 * HOUR, ONE_CORE);

    assert_eq!(details(made), ["13% of the processor for at least 3 days"]);
}

#[test]
fn an_app_whose_memory_climbs_for_hours_is_still_going() {
    // Goal: a leak is named with what it has and since when. Method: 2 GB for three hours, and then
    // a climb to 12 GB in eight.
    let mut made = made(11);
    made.app(Did::Memory, "Leaky", 0..3 * HOUR, 2.0);
    climbs(&mut made, "Leaky", 3 * HOUR..11 * HOUR, (2.0, 12.0));

    let lasting = still_going(&made.week());

    assert_eq!(lasting.len(), 1);
    assert_eq!(lasting[0].title(), "Leaky keeps taking memory");
    assert!(matches!(lasting[0].keeps, Keeps::Taking { gigabytes } if gigabytes > 11.9));
    assert!(lasting[0].detail().starts_with("12 GB now, growing since "));
}

#[test]
fn memory_that_was_climbing_before_the_recording_says_so() {
    // Goal: no start is told that nobody saw. Method: a climb over all that is kept.
    let mut made = made(9);
    climbs(&mut made, "Leaky", 0..9 * HOUR, (4.0, 14.0));

    assert_eq!(details(made), ["14 GB now, growing for at least 9 hours"]);
}

#[test]
fn memory_taken_at_once_does_not_keep_growing() {
    // Goal: opening something large is not a leak. Method: a jump from 2 to 12 GB in the middle of
    // ten hours.
    let mut made = made(10);
    made.app(Did::Memory, "Large", 0..5 * HOUR, 2.0);
    made.app(Did::Memory, "Large", 5 * HOUR..10 * HOUR, 12.0);

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn memory_given_back_is_not_taken() {
    // Goal: an app that takes and gives back is not flagged. Method: a climb to 14 GB that fell to
    // 8 an hour ago.
    let mut made = made(10);
    climbs(&mut made, "Tidy", 0..9 * HOUR, (2.0, 14.0));
    made.app(Did::Memory, "Tidy", 9 * HOUR..10 * HOUR, 8.0);

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn a_few_minutes_without_a_reading_do_not_start_a_climb_again() {
    // Goal: a restart of the recorder, after which macOS's own programs have no memory for a
    // moment, hides no leak. Method: a climb of nine hours that reads nothing for three minutes
    // two hours ago.
    let mut made = made(10);
    climbs(&mut made, "Leaky", 0..10 * HOUR, (4.0, 14.0));
    made.app(Did::Memory, "Leaky", 8 * HOUR..8 * HOUR + 3, 0.0);

    assert_eq!(details(made), ["14 GB now, growing for at least 10 hours"]);
}

#[test]
fn memory_given_back_a_minute_ago_is_not_told_as_held() {
    // Goal: what the user ended is gone from the page. Method: a climb of nine hours of a program
    // that then reads next to nothing.
    let mut made = made(10);
    climbs(&mut made, "Leaky", 0..10 * HOUR, (4.0, 14.0));
    made.app(Did::Memory, "Leaky", 10 * HOUR - 1..10 * HOUR, 0.2);

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn a_little_memory_is_not_worth_telling() {
    // Goal: only what the Mac may run short of is told. Method: a climb of 3 GB on a Mac of 32.
    let mut made = made(10);
    climbs(&mut made, "Little", 0..10 * HOUR, (1.0, 4.0));

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn a_climb_of_less_than_six_hours_is_not_lasting() {
    // Goal: an app that fills up over a morning is not flagged. Method: 2 GB for five hours and
    // then a climb to 12 in five.
    let mut made = made(10);
    made.app(Did::Memory, "Filling", 0..5 * HOUR, 2.0);
    climbs(&mut made, "Filling", 5 * HOUR..10 * HOUR, (2.0, 12.0));

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn the_one_that_holds_most_is_told_first() {
    // Goal: what a short module has room for is what matters most. Method: two climbs, the lower of
    // the App whose name comes first.
    let mut made = made(10);
    climbs(&mut made, "Alpha", 0..10 * HOUR, (2.0, 10.0));
    climbs(&mut made, "Beta", 0..10 * HOUR, (2.0, 14.0));

    assert_eq!(
        titles(made),
        ["Beta keeps taking memory", "Alpha keeps taking memory"]
    );
}

#[test]
fn memory_is_told_before_the_processor() {
    // Goal: what may stop the Mac stands first. Method: one App that does both.
    let mut made = made(10);
    made.app(Did::Processor, "Both", 0..10 * HOUR, ONE_CORE);
    climbs(&mut made, "Both", 0..10 * HOUR, (2.0, 12.0));

    assert_eq!(
        titles(made),
        ["Both keeps taking memory", "Both keeps a core busy"]
    );
}

#[test]
fn its_graph_follows_the_time_and_leaves_out_what_nobody_recorded() {
    // Goal: the graph shows the climb with its true shape. Method: a climb that stands still in its
    // middle third, while the Mac sleeps.
    let mut made = made(12);
    climbs(&mut made, "Leaky", 0..4 * HOUR, (2.0, 8.0));
    climbs(&mut made, "Leaky", 8 * HOUR..12 * HOUR, (8.0, 14.0));
    made.unrecorded(4 * HOUR..8 * HOUR);

    let lasting = still_going(&made.week());

    let graph = &lasting[0].graph;
    let third = graph.len() / 3;
    assert!(graph[..third].iter().all(Option::is_some));
    assert!(graph[third + 1..2 * third].iter().all(Option::is_none));
    assert!(graph[third - 1] > graph[0]);
    assert!(graph[graph.len() - 1].unwrap() > 13.5);
}

/// What outgrew the rest on a Mac on which `fseventsd` climbs to 24 GB while all other programs
/// hold `others` gigabytes together.
fn outgrown_beside(others: f32) -> Option<Outgrowing> {
    let mut made = made(10);
    let fseventsd = (KeyKind::Executable, b"fseventsd".to_vec());
    for minute in 0..10 * HOUR {
        let value = 24.0 * (minute + 1).to_f32().unwrap() / 600.0;
        made.keyed(Did::Memory, &fseventsd, minute..minute + 1, value);
    }
    made.whole(|hour| &mut hour.memory_held, 0..10 * HOUR, 24.0 + others);
    let week = made.week();
    outgrowing(&week, &still_going(&week))
}

#[test]
fn a_program_that_holds_more_than_all_others_is_told_beside_them() {
    // Goal: the user reads how far out of proportion it is and what the program is. Method:
    // 24 GB beside 7.
    let outgrown = outgrown_beside(7.0).unwrap();

    assert_eq!(
        outgrown.headline(),
        "fseventsd has kept taking memory for at least 10 hours"
    );
    assert_eq!(
        outgrown.sentences(None),
        [
            "It holds 24 GB, over three times what all other programs hold together.",
            "It is the part of macOS that tells programs when files change.",
        ]
    );
}

#[test]
fn a_program_barely_past_all_others_is_not_told_as_a_multiple() {
    // Goal: no factor is overstated. Method: 24 GB beside 13.
    let outgrown = outgrown_beside(13.0).unwrap();

    assert_eq!(
        outgrown.sentences(None)[0],
        "It holds 24 GB, more than all other programs hold together."
    );
}

#[test]
fn a_program_the_others_outweigh_has_not_outgrown_them() {
    // Goal: the Simple page speaks up only where one program is the story. Method: 24 GB beside
    // 25.
    assert_eq!(outgrown_beside(25.0), None);
}

#[test]
fn a_climb_that_levelled_off_is_not_still_going() {
    // Goal: "keeps taking" is true when it is read. Method: a climb of twenty hours to 24 GB that
    // has stood there for five.
    let mut made = made(25);
    climbs(&mut made, "Full", 0..20 * HOUR, (1.0, 24.0));
    made.app(Did::Memory, "Full", 20 * HOUR..25 * HOUR, 24.0);

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn a_climb_is_dated_from_where_it_left_the_level_it_had() {
    // Goal: the day and the time told are those it began at. Method: 2 GB for ten hours and then an
    // even climb of 38.
    let mut made = made(48);
    made.app(Did::Memory, "Leaky", 0..10 * HOUR, 2.0);
    climbs(&mut made, "Leaky", 10 * HOUR..48 * HOUR, (2.0, 30.0));

    let began = still_going(&made.week())[0].seconds.start;

    let told = minutes(10 * HOUR - 20..10 * HOUR + 20);
    assert!(told.contains(&began), "{}", (began - told.start) / 60);
}

#[test]
fn a_program_first_read_while_it_held_much_was_growing_before() {
    // Goal: the first minute somebody read is not told as the beginning. Method: thirty hours
    // without a reading of its memory, as an older version recorded them, and then a climb from 20
    // to 30 GB.
    let mut made = made(38);
    climbs(&mut made, "Leaky", 30 * HOUR..38 * HOUR, (20.0, 30.0));

    assert_eq!(details(made), ["30 GB now, growing for at least 8 hours"]);
}

#[test]
fn a_level_seen_before_the_climb_is_no_part_of_it() {
    // Goal: "for at least" is said only where the beginning is unknown. Method: 2 GB for the first
    // fifteen hours of a week and then a climb over the rest.
    let mut made = made(160);
    made.app(Did::Memory, "Leaky", 0..15 * HOUR, 2.0);
    climbs(&mut made, "Leaky", 15 * HOUR..160 * HOUR, (2.0, 30.0));

    let lasting = still_going(&made.week());

    assert!(!lasting[0].began_before);
}

#[test]
fn a_climb_that_rests_for_an_hour_or_two_goes_on() {
    // Goal: a leak that grows with the work is told while the user is at lunch. Method: 16 hours of
    // which each third one takes 4 GB and the last two take nothing.
    let mut made = made(16);
    for third in 0..5 {
        let held = 1.0 + 4.0 * third.to_f32().unwrap();
        let (first, rest) = (3 * third * HOUR, (3 * third + 1) * HOUR);
        climbs(&mut made, "Leaky", first..rest, (held, held + 4.0));
        made.app(Did::Memory, "Leaky", rest..rest + 2 * HOUR, held + 4.0);
    }
    climbs(&mut made, "Leaky", 15 * HOUR..16 * HOUR, (21.0, 25.0));

    assert_eq!(titles(made), ["Leaky keeps taking memory"]);
}

#[test]
fn a_program_that_ended_two_minutes_ago_keeps_nothing_busy() {
    // Goal: the row goes as the program does. Method: one core for ten hours but the last two
    // minutes.
    let mut made = made(10);
    made.app(Did::Processor, "Runaway", 0..10 * HOUR - 2, ONE_CORE);

    assert_eq!(titles(made), Vec::<String>::new());
}

#[test]
fn a_browser_that_fills_over_a_day_of_a_small_mac_is_not_flagged() {
    // Goal: ordinary use is left alone. Method: 2.4 GB more over nine hours, an eighth and more of
    // the 16 GB the Mac has.
    let mut made = made(9);
    made.whole(|hour| &mut hour.memory_all, 0..9 * HOUR, 16.0);
    climbs(&mut made, "Browser", 0..9 * HOUR, (3.0, 5.4));

    assert_eq!(titles(made), Vec::<String>::new());
}
