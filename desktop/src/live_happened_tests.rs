use std::ops::Range;

use super::{Happening, Line, Lines, happened, length_text};
use crate::charts::facts::LineStretch;

/// A second that starts a minute.
const FIRST: u64 = 1_796_126_400;
const HOUR: Range<u64> = FIRST..FIRST + 3600;

/// A line read every ten seconds of an hour, as `value` gives it for the minute it falls in, none
/// for a minute nobody read.
fn line(name: &str, value: impl Fn(u64) -> Option<f32>) -> Line {
    let reads = (0..360).filter_map(|place| {
        let start = FIRST + place * 10;
        Some(LineStretch::whole(start..start + 10, value(place / 6)?))
    });
    Line {
        name: name.into(),
        reads: reads.collect(),
        highs: Vec::new(),
    }
}

/// `line`, each reading of which rose by `over` for its last second.
fn reaching(over: f32, line: Line) -> Line {
    let highs = line.reads.iter().map(|read| {
        let end = read.seconds.end;
        LineStretch::whole(end - 1..end, read.value + over)
    });
    Line {
        highs: highs.collect(),
        ..line
    }
}

/// `value` in the minutes `of` and `rest` in the others.
fn during(of: Range<u64>, value: f32, rest: f32) -> impl Fn(u64) -> Option<f32> {
    move |minute| Some(if of.contains(&minute) { value } else { rest })
}

fn minutes(of: Range<u64>) -> Range<u64> {
    FIRST + of.start * 60..FIRST + of.end * 60
}

fn said(seconds: Range<u64>, title: &str, detail: &str) -> Happening {
    Happening {
        seconds,
        title: title.into(),
        details: detail
            .split(", ")
            .filter(|said| !said.is_empty())
            .map(str::to_owned)
            .collect(),
    }
}

#[test]
fn an_app_that_worked_hard_is_told_from_when_it_began_to_when_it_stopped() {
    // Goal: the list names who worked, when, and how hard on average and at most.
    // Method: an App at 30% for nine minutes, at 45% in one of them, beside an App at 15%.
    let builder = |minute| match minute {
        20 => Some(45.0),
        12..=22 => Some(30.0),
        _ => Some(0.1),
    };
    let lines = Lines {
        processor_apps: vec![line("Builder", builder), line("Reader", |_| Some(15.0))],
        ..Lines::default()
    };

    assert_eq!(
        happened(&lines, &HOUR),
        [said(
            minutes(12..23),
            "Builder worked hard",
            "31% on average, 45% in its busiest 10 seconds"
        )]
    );
}

#[test]
fn work_that_pauses_for_a_moment_is_told_once_and_work_after_a_long_rest_twice() {
    // Goal: a build that waits between two of its steps is one thing that happened.
    // Method: rest for three minutes between two bouts of work, then for four.
    let worked = |rest: Range<u64>| {
        let work = line("Builder", move |minute| {
            Some(if (10..30).contains(&minute) && !rest.contains(&minute) {
                25.0
            } else {
                0.0
            })
        });
        let lines = Lines {
            processor_apps: vec![work],
            ..Lines::default()
        };
        let happenings = happened(&lines, &HOUR).into_iter();
        happenings.map(|found| found.seconds).collect::<Vec<_>>()
    };

    assert_eq!(worked(15..18), [minutes(10..30)]);
    assert_eq!(worked(15..19), [minutes(19..30), minutes(10..15)]);
}

#[test]
fn a_time_nobody_read_ends_what_happened_and_is_no_rest() {
    // Goal: the list never says what went on while the recording has no reading.
    // Method: miss two minutes of an App's work, and twenty of an otherwise quiet hour.
    let missed = |of: Range<u64>, value: f32| {
        line("Builder", move |minute| {
            (!of.contains(&minute)).then_some(value)
        })
    };
    let lines = Lines {
        processor_apps: vec![missed(20..22, 25.0)],
        ..Lines::default()
    };
    let found: Vec<_> = happened(&lines, &HOUR)
        .into_iter()
        .map(|found| found.seconds)
        .collect();
    assert_eq!(found, [minutes(22..60), minutes(0..20)]);

    let lines = Lines {
        processor: missed(20..40, 1.0),
        ..Lines::default()
    };
    assert_eq!(happened(&lines, &HOUR), []);
}

#[test]
fn a_mac_at_rest_is_quiet_only_for_long() {
    // Goal: an hour nobody used the Mac is told, and a pause between two pieces of work is not.
    // Method: rest for forty minutes and for thirty nine, with a sixth of the processor at work
    // around.
    let rested = |minutes: u64| {
        let lines = Lines {
            processor: line("Whole Mac", during(10..10 + minutes, 2.0, 16.0)),
            ..Lines::default()
        };
        happened(&lines, &HOUR)
    };

    assert_eq!(
        rested(40),
        [said(minutes(10..50), "Quiet", "2.0% on average")]
    );
    assert_eq!(rested(39), []);
}

/// What happened in an hour whose processor reads `processor` while `apps` worked.
fn processor_happened(
    processor: impl Fn(u64) -> Option<f32>,
    apps: Vec<Line>,
) -> Vec<(Range<u64>, String, String)> {
    let lines = Lines {
        processor: line("Whole Mac", processor),
        processor_apps: apps,
        ..Lines::default()
    };
    let happened = happened(&lines, &HOUR).into_iter();
    let told = happened.map(|told| {
        let Range { start, end } = told.seconds;
        let minutes = (start - FIRST) / 60..(end - FIRST) / 60;
        (minutes, told.title.clone(), told.detail())
    });
    told.collect()
}

fn told(minutes: Range<u64>, title: &str, detail: &str) -> (Range<u64>, String, String) {
    (minutes, title.into(), detail.into())
}

const BUSY: &str = "The processor was busy";

#[test]
fn a_processor_many_apps_keep_busy_is_told() {
    // Goal: a Mac that many Apps keep busy together does not read as one where nothing happened.
    // Method: keep the processor at 60% for ten minutes, of which the biggest App takes 15%.
    let editor = line("Editor", during(10..20, 15.0, 1.0));

    assert_eq!(
        processor_happened(during(10..20, 60.0, 10.0), vec![editor]),
        [told(
            10..20,
            BUSY,
            "60% on average, with Editor ahead at 15%"
        )]
    );
}

#[test]
fn a_busy_processor_is_not_told_again_beside_the_app_that_kept_it_busy() {
    // Goal: one App's work is told once, and the minutes others worked through its pause once too.
    // Method: an App that does two thirds of the work in two bouts, four minutes apart.
    let bouts = |minute| match minute {
        10..22 | 26..38 => Some(40.0),
        _ => Some(0.0),
    };

    assert_eq!(
        processor_happened(during(10..38, 60.0, 10.0), vec![line("Builder", bouts)]),
        [
            told(26..38, "Builder worked hard", "40% on average"),
            told(22..26, BUSY, "60% on average"),
            told(10..22, "Builder worked hard", "40% on average"),
        ]
    );
}

#[test]
fn a_busy_processor_is_told_beside_an_app_that_did_little_of_its_work() {
    // Goal: an App that works a little all day does not hide what others did meanwhile.
    // Method: an App at 21% all hour, and for twenty minutes of it a processor at 95%.
    let steady = line("Steady", |_| Some(21.0));

    assert_eq!(
        processor_happened(during(20..40, 95.0, 25.0), vec![steady]),
        [
            told(20..40, BUSY, "95% on average, with Steady ahead at 21%"),
            told(0..60, "Steady worked hard", "21% on average"),
        ]
    );
}

#[test]
fn a_processor_is_told_busy_where_most_of_its_work_is_told_of_no_app() {
    // Goal: a processor over half busy is told though neither the App named nor the others were.
    // Method: an App at 21% all hour, and for twenty minutes of it a processor at 69%.
    let steady = line("Steady", |_| Some(21.0));

    assert_eq!(
        processor_happened(during(20..40, 69.0, 25.0), vec![steady]),
        [
            told(20..40, BUSY, "69% on average, with Steady ahead at 21%"),
            told(0..60, "Steady worked hard", "21% on average"),
        ]
    );
}

#[test]
fn a_busy_processor_is_told_from_where_the_work_of_one_app_ended() {
    // Goal: what many Apps did is not hidden by what one did right before.
    // Method: an App at 50% for the first half of an hour the processor is busy all through.
    let builder = line("Builder", during(0..30, 50.0, 0.0));

    assert_eq!(
        processor_happened(|_| Some(60.0), vec![builder]),
        [
            told(30..60, BUSY, "60% on average"),
            told(0..30, "Builder worked hard", "50% on average"),
        ]
    );
}

#[test]
fn busy_graphics_are_told_and_said_to_be_no_apps_in_particular() {
    // Goal: an hour of a game or a model does not read as one where nothing happened, nor as the
    // work of an App the user singled out. Method: keep the graphics at 70% for five minutes, and
    // beside it a processor that hardly works.
    let lines = Lines {
        graphics: line("Graphics", during(5..10, 70.0, 20.0)),
        processor_apps: vec![line("Game", during(5..10, 6.0, 0.0))],
        ..Lines::default()
    };

    assert_eq!(
        happened(&lines, &HOUR),
        [said(
            minutes(5..10),
            "The graphics were busy",
            "70% on average, app not recorded"
        )]
    );
}

#[test]
fn the_disk_names_an_app_only_where_it_moved_half_of_the_data() {
    // Goal: no App is blamed for what several did.
    // Method: 200 MB/s of which the biggest App moved all, then 150, then 90.
    let busy = |app: f32| {
        let lines = Lines {
            disk: line("Whole Mac", during(5..7, 200.0, 1.0)),
            disk_apps: vec![
                line("Reader", during(5..7, 20.0, 0.0)),
                line("Copier", during(5..7, app, 0.0)),
            ],
            ..Lines::default()
        };
        happened(&lines, &HOUR)
    };
    let rates = "200 MB/s on average";

    assert_eq!(
        busy(200.0),
        [said(minutes(5..7), "Copier kept the disk busy", rates)]
    );
    assert_eq!(
        busy(150.0),
        [said(
            minutes(5..7),
            "Copier kept the disk busy",
            &format!("150 MB/s of the disk's {rates}")
        )]
    );
    assert_eq!(
        busy(90.0),
        [said(
            minutes(5..7),
            "The disk was busy",
            &format!("{rates}, with Copier ahead at 90 MB/s")
        )]
    );
}

#[test]
fn a_peak_of_one_second_is_said_to_be_one() {
    // Goal: a peak the graph's averages never come near does not read as if they were wrong.
    // Method: a second at 800 MB/s among a minute of them at 200, in a range of two minutes.
    let reads = (0..120).map(|place| {
        let start = FIRST + place;
        let value = match place {
            50 => 800.0,
            30..90 => 200.0,
            _ => 0.0,
        };
        LineStretch::whole(start..start + 1, value)
    });
    let lines = Lines {
        disk: Line {
            name: "Whole Mac".into(),
            reads: reads.collect(),
            highs: Vec::new(),
        },
        ..Lines::default()
    };

    assert_eq!(
        happened(&lines, &(FIRST..FIRST + 120)),
        [said(
            FIRST + 30..FIRST + 90,
            "The disk was busy",
            "210 MB/s on average, 800 MB/s in its busiest second"
        )]
    );
}

#[test]
fn a_mean_of_minutes_says_how_many_it_is_the_mean_of() {
    // Goal: a day, which is read in minutes or spans of them, says why a stretch stood out and
    // never as if the line had gone no higher. Method: read a day in which an App works for an hour
    // in spans of one minute and of ten, harder in one of them.
    let most = |span: u64| {
        let reads = (0..86_400 / span).map(|place| {
            let start = FIRST + place * span;
            let value = match place * span {
                36_000 => 45.0,
                34_200..37_800 => 30.0,
                _ => 0.0,
            };
            LineStretch::whole(start..start + span, value)
        });
        let builder = Line {
            name: "Builder".into(),
            reads: reads.collect(),
            highs: Vec::new(),
        };
        let lines = Lines {
            processor_apps: vec![builder],
            ..Lines::default()
        };
        let [told] = happened(&lines, &(FIRST..FIRST + 86_400))
            .try_into()
            .expect("one stretch of work");
        told.details[1].clone()
    };

    assert_eq!(most(60), "45% in its busiest minute");
    assert_eq!(most(600), "45% in its busiest 10 minutes");
}

/// What is told of a network that moved 8 MB/s one way and 1 the other for three minutes, or for
/// one where `down` is false the other way around, of which each of `apps` moved as much.
fn network(down: bool, apps: &[(&str, f32)]) -> Happening {
    let moved = |rate| line("", during(5..8, rate, 0.0));
    let (received, sent) = if down { (8.0, 1.0) } else { (1.0, 8.0) };
    let apps = apps.iter().map(|(name, rate)| Line {
        name: (*name).into(),
        ..moved(*rate)
    });
    let lines = Lines {
        network_apps: apps.collect(),
        network: moved(9.0),
        received: moved(received),
        sent: moved(sent),
        ..Lines::default()
    };
    let found = happened(&lines, &HOUR).try_into();
    let [found]: [Happening; 1] = found.expect("one busy stretch");
    found
}

#[test]
fn the_network_says_which_way_the_most_went_and_who_moved_it() {
    // Goal: a download is told from an upload, with the App that did most of it, and no App is said
    // to have sent what may have been another's. Method: move 8 MB/s one way and 1 the other, with
    // an App that did most of both, one that did as much as both ways of it could be, and none
    // ahead.
    let told = |down, apps| {
        let found = network(down, apps);
        let detail = found.detail();
        (found.title, detail)
    };
    let said = |title: &str, detail: &str| (title.to_owned(), detail.to_owned());

    let most = "7.0 MB/s of the network's 9.0 MB/s on average";
    assert_eq!(
        told(true, &[("Safari", 7.0), ("Mail", 1.0)]),
        said("Safari downloaded a lot", most)
    );
    assert_eq!(
        told(false, &[("Safari", 7.0)]),
        said("Safari uploaded a lot", most)
    );
    assert_eq!(
        told(true, &[("Safari", 3.0), ("Mail", 2.0)]),
        said(
            "A large download",
            "9.0 MB/s on average, with Safari ahead at 3.0 MB/s"
        )
    );
    assert_eq!(
        told(false, &[]),
        said("A large upload", "9.0 MB/s on average, app not recorded")
    );
}

#[test]
fn an_app_whose_way_is_not_known_kept_the_network_busy() {
    // Goal: an App is never said to have downloaded what it may have sent. Method: an App that
    // moved most of a network that went both ways alike, and one looked at alone, of which only
    // the sum is known.
    let busy = || line("Backup", during(5..8, 6.0, 0.0));
    let both = Lines {
        network_apps: vec![busy()],
        network: line("", during(5..8, 10.0, 0.0)),
        received: line("", during(5..8, 5.0, 0.0)),
        sent: line("", during(5..8, 5.0, 0.0)),
        ..Lines::default()
    };
    let alone = Lines {
        network_apps: vec![busy()],
        network: busy(),
        ..Lines::default()
    };

    assert_eq!(
        happened(&both, &HOUR),
        [said(
            minutes(5..8),
            "Backup kept the network busy",
            "6.0 MB/s of the network's 10 MB/s on average"
        )]
    );
    assert_eq!(
        happened(&alone, &HOUR),
        [said(
            minutes(5..8),
            "Backup kept the network busy",
            "6.0 MB/s on average"
        )]
    );
}

#[test]
fn memory_that_grew_says_by_how_much_and_whose_most_of_it_was() {
    // Goal: growth is told with what it came to and who grew, and memory that stays high is not.
    // Method: go from 20 GB to 28 over two minutes and stay there, with one App taking 6 of it.
    let climbs = |from: f32, by: f32| {
        move |minute: u64| {
            Some(match minute {
                0..=29 => from,
                30 => from + by / 2.0,
                _ => from + by,
            })
        }
    };
    let lines = Lines {
        memory: line("Whole Mac", climbs(20.0, 8.0)),
        memory_apps: vec![
            line("Reader", climbs(3.0, 1.0)),
            line("Builder", climbs(1.0, 6.0)),
        ],
        memory_all: Some(48.0),
        ..Lines::default()
    };

    let found = happened(&lines, &HOUR);

    // From the last ten seconds at 20 GB to the first at 28.
    let climb = FIRST + 30 * 60 - 10..FIRST + 31 * 60 + 10;
    assert_eq!(
        found,
        [said(
            climb,
            "Memory grew by 8.0 GB",
            "Reached 28 of 48 GB, with Builder up by 6.0 GB"
        )]
    );
}

#[test]
fn no_two_rises_of_the_memory_are_told_as_one() {
    // Goal: the list has a rise once, and says nothing of memory that only came back down.
    // Method: rise by 8 GB, fall back, and rise again within the minutes a rise is looked for in,
    // by enough to tell and by too little, and once more from a fall below where the hour began.
    let rises = |values: &[f32]| {
        let values = values.to_vec();
        let memory = move |minute: u64| {
            let place = usize::try_from(minute.saturating_sub(20)).unwrap();
            values.get(place).or(values.last()).copied()
        };
        let lines = Lines {
            memory: line("Whole Mac", memory),
            ..Lines::default()
        };
        let mut found = happened(&lines, &HOUR);
        found.reverse();
        let told = found
            .into_iter()
            .map(|rise| (rise.title.clone(), rise.detail()));
        told.collect::<Vec<_>>()
    };
    let rise = |by: &str, to: &str| {
        let title = format!("Memory grew by {by} GB");
        (title, format!("Reached {to} GB"))
    };

    let low = [10.0, 18.0, 10.5, 10.5, 10.5];
    let [again, slightly] = [16.0, 13.0].map(|high| rises(&[&low[..], &[high, 10.5]].concat()));
    assert_eq!(again, [rise("8.0", "18"), rise("5.5", "16")]);
    assert_eq!(slightly, [rise("8.0", "18")]);
    assert_eq!(rises(&[30.0, 10.0, 15.0]), [rise("5.0", "15")]);
}

#[test]
fn the_memory_of_one_app_is_never_told_as_the_mac_s() {
    // Goal: while one App is singled out, its growth has its name, and a warning about the whole
    // Mac's memory does not come with what that App had in use.
    // Method: an App that goes from 1 GB to 15 as macOS warns.
    let builder = line("Builder", during(30..60, 15.0, 1.0));
    let lines = Lines {
        memory: builder.clone(),
        memory_apps: vec![builder],
        memory_of: Some("Builder".into()),
        memory_pressure: line("Memory pressure", during(30..32, 1.0, 0.0)),
        ..Lines::default()
    };

    let found = happened(&lines, &HOUR);

    let told: Vec<_> = found.iter().map(|one| (&one.title, one.detail())).collect();
    let told = told.iter().map(|(title, detail)| (&***title, &**detail));
    assert_eq!(
        told.collect::<Vec<_>>(),
        [
            ("Memory pressure rose to warning", ""),
            ("Builder's memory grew by 14 GB", "Reached 15 GB"),
        ]
    );
}

#[test]
fn fans_that_spun_up_say_how_fast_and_what_the_mac_was_doing() {
    // Goal: the list answers what the fans went up for. Method: spin them up for ten minutes in
    // which two Apps work, too little to be told on their own, and the processor heats up.
    let lines = Lines {
        fans: line("Fans", during(20..30, 5200.0, 1350.0)),
        processor_apps: vec![
            line("Reader", during(20..30, 1.0, 0.1)),
            line("Builder", during(20..30, 3.0, 0.1)),
        ],
        heat: line("Processor", during(24..25, 101.0, 60.0)),
        ..Lines::default()
    };

    assert_eq!(
        happened(&lines, &HOUR),
        [Happening {
            seconds: minutes(20..30),
            title: "The fans spun up".into(),
            details: vec![
                "Up to 5,200 rpm".into(),
                "with Builder ahead at 3.0%".into(),
                "processor up to 101 °C".into(),
            ],
        }]
    );
}

#[test]
fn how_far_a_line_went_is_its_highest_second_and_not_a_mean() {
    // Goal: the list never says less than the graph beside it shows. Method: read an hour in means
    // of ten seconds, each with a higher second in it, while the fans and the memory go up.
    let lines = Lines {
        fans: reaching(400.0, line("Fans", during(20..30, 5200.0, 1350.0))),
        heat: reaching(8.0, line("Processor", during(20..30, 88.0, 60.0))),
        memory: reaching(2.0, line("Whole Mac", during(20..60, 29.0, 17.0))),
        memory_all: Some(48.0),
        ..Lines::default()
    };

    let found = happened(&lines, &HOUR).into_iter();

    let found: Vec<_> = found
        .map(|found| (found.title.clone(), found.detail()))
        .collect();
    let told = |title: &str, detail: &str| (title.to_owned(), detail.to_owned());
    assert_eq!(
        found,
        [
            told("The fans spun up", "Up to 5,600 rpm, processor up to 96 °C"),
            told("Memory grew by 12 GB", "Reached 31 of 48 GB"),
        ]
    );
}

#[test]
fn fans_at_rest_are_not_told() {
    // Goal: a Mac whose fans never stop does not read as one whose fans ran all day.
    // Method: an hour at the resting speed of the owner's Mac, and at the fastest found of any.
    let rested = |rest| Lines {
        fans: line("Fans", |_| Some(rest)),
        ..Lines::default()
    };

    assert_eq!(happened(&rested(1350.0), &HOUR), []);
    assert_eq!(happened(&rested(2317.0), &HOUR), []);
}

#[test]
fn each_time_the_fans_spin_up_is_told_on_its_own() {
    // Goal: the list shows how often they go up. Method: three times in an hour, the last two with
    // a rest between them too short to tell apart, on Macs whose fans rest slow and fast.
    let told = |rest| {
        let speed = |minute| match minute {
            5..10 | 30..35 | 38..45 => 5200.0,
            _ => rest,
        };
        let lines = Lines {
            fans: line("Fans", |minute| Some(speed(minute))),
            ..Lines::default()
        };
        let found = happened(&lines, &HOUR).into_iter();
        found.map(|found| found.seconds).collect::<Vec<_>>()
    };

    assert_eq!(told(1350.0), [minutes(30..45), minutes(5..10)]);
    assert_eq!(told(2317.0), [minutes(30..45), minutes(5..10)]);
}

#[test]
fn fans_name_no_app_that_did_nothing() {
    // Goal: an App at rest is not said to be ahead. Method: spin the fans up while the one App
    // there is reads zero.
    let lines = Lines {
        fans: line("Fans", during(20..30, 5200.0, 1350.0)),
        processor_apps: vec![line("Builder", |_| Some(0.0))],
        ..Lines::default()
    };

    assert_eq!(
        happened(&lines, &HOUR),
        [Happening {
            seconds: minutes(20..30),
            title: "The fans spun up".into(),
            details: vec!["Up to 5,200 rpm".into()],
        }]
    );
}

#[test]
fn fans_blame_no_app_while_only_one_is_looked_at() {
    // Goal: an App singled out is not said to be ahead of others the graphs leave out.
    // Method: spin the fans up while the page draws one App alone.
    let builder = line("Builder", |_| Some(0.2));
    let lines = Lines {
        fans: line("Fans", during(20..30, 5200.0, 1350.0)),
        processor_apps: vec![builder],
        memory_of: Some("Builder".into()),
        ..Lines::default()
    };

    assert_eq!(
        happened(&lines, &HOUR),
        [Happening {
            seconds: minutes(20..30),
            title: "The fans spun up".into(),
            details: vec!["Up to 5,200 rpm".into()],
        }]
    );
}

#[test]
fn what_macos_said_of_the_memory_and_the_heat_is_told_with_what_they_read() {
    // Goal: a warning of macOS is in the list even where it lasted seconds, with the worst it
    // came to. Method: a warning of the memory for two minutes that turns critical, and a heat
    // pressure of ten seconds.
    let heat_pressure = (0..360).map(|place| {
        let start = FIRST + place * 10;
        LineStretch::whole(start..start + 10, if place == 60 { 1.0 } else { 0.0 })
    });
    let lines = Lines {
        memory: line("Whole Mac", during(40..42, 47.0, 46.0)),
        memory_all: Some(48.0),
        memory_pressure: line("Memory pressure", |minute| {
            Some(match minute {
                40 => 1.0,
                41 => 2.0,
                _ => 0.0,
            })
        }),
        heat: line("Processor", during(10..11, 104.0, 60.0)),
        heat_pressure: Line {
            name: "Heat pressure".into(),
            reads: heat_pressure.collect(),
            highs: Vec::new(),
        },
        ..Lines::default()
    };

    let heat = FIRST + 600..FIRST + 610;
    assert_eq!(
        happened(&lines, &HOUR),
        [
            said(
                minutes(40..42),
                "Memory pressure rose to critical",
                "Up to 47 of 48 GB in use"
            ),
            said(
                heat,
                "Heat pressure rose to moderate",
                "Processor up to 104 °C"
            ),
        ]
    );
}

#[test]
fn pressure_that_comes_back_within_ten_minutes_is_told_once() {
    // Goal: work in bouts, which lifts the pressure at each of them, does not fill the list with
    // one line said over and over. Method: a minute of pressure, and another after ten and after
    // eleven minutes of calm.
    let pressed = |again: u64| {
        let lines = Lines {
            heat_pressure: line("Heat pressure", move |minute| {
                Some(if minute == 10 || minute == again {
                    1.0
                } else {
                    0.0
                })
            }),
            ..Lines::default()
        };
        happened(&lines, &HOUR)
    };

    let title = "Heat pressure rose to moderate";
    assert_eq!(
        pressed(21),
        [said(minutes(10..22), title, "For 2 min of it")]
    );
    assert_eq!(pressed(22).len(), 2);
}

#[test]
fn a_mean_of_minutes_is_not_called_the_highest() {
    // Goal: a day, which is read in spans of minutes, never gives a mean as how far the line went.
    // Method: read an hour in spans of ten minutes, the heat pressure moderate in one of them.
    let spans = |of: f32, rest: f32| Line {
        name: String::new(),
        reads: (0..6)
            .map(|place| {
                let start = FIRST + place * 600;
                LineStretch::whole(start..start + 600, if place == 3 { of } else { rest })
            })
            .collect(),
        highs: Vec::new(),
    };
    let lines = Lines {
        heat: spans(88.0, 60.0),
        heat_pressure: spans(1.0, 0.0),
        ..Lines::default()
    };

    let found = happened(&lines, &HOUR);

    let detail = "Processor 88 °C on average";
    assert_eq!(
        found,
        [said(
            minutes(30..40),
            "Heat pressure rose to moderate",
            detail
        )]
    );
}

#[test]
fn minutes_whose_highest_second_is_known_say_how_far_the_line_went() {
    // Goal: a range of hours, whose readings each cover a minute, still says how fast the fans
    // went. Method: read an hour in means of a minute, each with its highest second.
    let minute = |place: u64| {
        let start = FIRST + place * 60;
        let speed = if (20..30).contains(&place) {
            5200.0
        } else {
            1350.0
        };
        LineStretch::whole(start..start + 60, speed)
    };
    let fans = Line {
        name: "Fans".into(),
        reads: (0..60).map(minute).collect(),
        highs: Vec::new(),
    };
    let detail = |fans: Line| {
        let lines = Lines {
            fans,
            ..Lines::default()
        };
        let found = happened(&lines, &HOUR);
        assert_eq!(found.len(), 1);
        found[0].detail()
    };

    assert_eq!(detail(fans.clone()), "5,200 rpm on average");
    assert_eq!(detail(reaching(400.0, fans)), "Up to 5,600 rpm");
}

#[test]
fn a_stretch_keeps_its_words_while_the_range_follows_the_mac() {
    // Goal: the list does not flicker as each second comes in. Method: look at the same work from
    // ranges that end at each of twenty seconds.
    let lines = Lines {
        processor_apps: vec![line("Builder", during(20..30, 25.0, 0.0))],
        ..Lines::default()
    };
    let first = happened(&lines, &(FIRST..FIRST + 2400));
    assert_eq!(first.len(), 1);

    for second in 1..20 {
        let range = FIRST + second..FIRST + 2400 + second;
        assert_eq!(happened(&lines, &range), first, "{second} seconds on");
    }
}

#[test]
fn work_in_a_span_the_recording_holds_little_of_is_not_told_as_long_as_the_span() {
    // Goal: a Mac that worked for twenty seconds before it slept is not said to have worked hard
    // for ten minutes. Method: read an hour in spans of ten minutes, one of them busy and recorded
    // for twenty seconds, and then for all of it.
    let app = |recorded: u64| {
        let reads = (0..6).map(|place| {
            let start = FIRST + place * 600;
            let mut read = LineStretch::whole(start..start + 600, 0.0);
            if place == 3 {
                (read.value, read.recorded) = (80.0, recorded);
            }
            read
        });
        Lines {
            processor_apps: vec![Line {
                name: "Builder".into(),
                reads: reads.collect(),
                highs: Vec::new(),
            }],
            ..Lines::default()
        }
    };

    assert_eq!(happened(&app(20), &HOUR), []);
    assert_eq!(happened(&app(600), &HOUR)[0].title, "Builder worked hard");
}

#[test]
fn a_range_read_in_spans_of_ten_minutes_still_says_what_happened() {
    // Goal: a week, which is read in long spans, tells its long stretches, and calls no mean of
    // minutes the highest. Method: read a day in spans of ten minutes, one App busy for three hours
    // of it but for ten minutes after the first.
    let reads = (0..144).map(|place| {
        let start = FIRST + place * 600;
        let busy = (60..78).contains(&place) && place != 66;
        LineStretch::whole(start..start + 600, if busy { 35.0 } else { 0.0 })
    });
    let lines = Lines {
        processor_apps: vec![Line {
            name: "Builder".into(),
            reads: reads.collect(),
            highs: Vec::new(),
        }],
        ..Lines::default()
    };

    let found = happened(&lines, &(FIRST..FIRST + 86_400));

    let detail = "35% on average";
    assert_eq!(
        found,
        [
            said(minutes(670..780), "Builder worked hard", detail),
            said(minutes(600..660), "Builder worked hard", detail),
        ]
    );
}

#[test]
fn a_length_fits_a_narrow_column() {
    assert_eq!(length_text(9), "9 s");
    assert_eq!(length_text(60), "1 min");
    assert_eq!(length_text(560), "9 min");
    assert_eq!(length_text(5_400), "1.5 h");
}
