use gpui::{px, size};

use super::{
    Fans, Heard, Part, Readings, Spoken, When, busiest, lasted, modules, others_named, percent,
    spoken,
};
use crate::chart_axes::clock;
use crate::charts::facts::{Highest, LineFacts};
use crate::live_board::{Module, Placed};
use crate::live_split_recorded::SplitRecorded;

/// The last second of the half hour the page speaks of, at noon in UTC.
const LAST: u64 = 1_796_126_400;
const HALF_HOUR: u64 = 1800;

fn half_hour() -> When {
    When {
        words: "in the last 30 minutes".into(),
        second: false,
        seconds: HALF_HOUR,
        last: LAST,
        day: LAST,
        young: None,
    }
}

fn one_second() -> When {
    When {
        words: "at 12:00:00".into(),
        second: true,
        seconds: 1,
        ..half_hour()
    }
}

/// A line that read `value` in every second, and never went apart from it.
fn heard(name: &str, value: f32) -> Heard {
    Heard {
        name: name.into(),
        color: 0,
        value: Some(value),
        facts: LineFacts {
            mean: Some(value),
            highest: None,
            seconds_read: HALF_HOUR,
        },
    }
}

/// The lines of a chart by App: `apps`, then what no App used and what the whole Mac did.
fn stack(apps: &[(&str, f32)], no_app: f32, whole: f32) -> Vec<Heard> {
    let mut lines: Vec<_> = apps
        .iter()
        .map(|(name, value)| heard(name, *value))
        .collect();
    lines.push(heard("Other apps", 0.0));
    lines.push(heard("Rest of the Mac", no_app));
    lines.push(heard("Whole Mac", whole));
    lines
}

fn readings(lines: Vec<Heard>) -> Readings {
    Readings {
        when: half_hour(),
        lines,
        split: SplitRecorded::Whole,
        ways: None,
        all: None,
        verdict: None,
        fans: None,
        busy: None,
        purpose: None,
        started: None,
        program: None,
    }
}

/// The highest the line went, over `seconds`, five minutes before the last second.
const fn highest(value: f32, seconds: u64) -> Highest {
    Highest {
        value,
        seconds,
        second: LAST - 300,
        level_seconds: seconds,
    }
}

fn said(headline: &str, lines: &[&[&str]]) -> Spoken {
    let line = |sentences: &&[&str]| sentences.iter().map(|text| (*text).to_owned()).collect();
    Spoken {
        headline: headline.into(),
        lines: lines.iter().map(line).collect(),
    }
}

/// The rows the last module of `placed` ends at.
fn end_row(placed: &[Placed]) -> u16 {
    placed
        .iter()
        .map(|(_, place)| place.row + place.rows)
        .max()
        .unwrap()
}

mod the_layout {
    use super::{Module, Part, end_row, modules, px, size};
    use crate::live_board::{COLUMNS, ROW_PITCH};
    use crate::live_board_ids as id;

    #[test]
    fn fills_the_window_and_never_passes_its_foot() {
        // Goal: the page has no scroll and no empty stretch in a window tall enough for it.
        // Method: lay it out at each height a window can have, a pixel apart.
        for height in 544_u16..1_400 {
            let room = f32::from(height);

            let placed = modules(size(px(1200.0), px(room)), Part::Processor);

            let end = f32::from(end_row(&placed)) * ROW_PITCH;
            assert!(end <= room, "{height} px holds rows to {end}");
            assert!(room - end < ROW_PITCH + 4.0, "{height} px leaves {end}");
        }
    }

    #[test]
    fn keeps_the_chart_its_room_in_a_short_window() {
        // Goal: a short window scrolls rather than squash the one chart the page is for.
        // Method: lay it out in two windows too short for it.
        let rows = |height| end_row(&modules(size(px(900.0), px(height)), Part::Disk));

        assert_eq!(rows(120.0), rows(1.0));
        assert!(rows(1.0) > 12);
    }

    #[test]
    fn needs_less_height_for_a_chart_that_stands_alone() {
        // Goal: a chart with nothing under it takes a scroll only where it has no room of its own,
        // and the list beside a chart over its split reaches no further than beside that one.
        // Method: lay out one of each kind in a window too short for the split.
        let placed = |part| modules(size(px(900.0), px(480.0)), part);
        let alone = placed(Part::Graphics);
        let split = placed(Part::Disk);

        assert_eq!(end_row(&alone), 15);
        assert_eq!(end_row(&split), 18);
        assert_eq!(split[0], alone[0]);
    }

    #[test]
    fn splits_only_what_the_recording_has_by_app() {
        // Goal: a part the recording has for the whole Mac alone gives its chart all the room.
        // Method: lay out one of each kind in one window, and read what stands under the chart.
        let under = |part: Part| {
            let placed = modules(size(px(1200.0), px(800.0)), part);
            let chart = placed[2].1;
            let flow = placed
                .get(3)
                .map(|(module, place)| (module.clone(), place.row));
            (chart.row + chart.rows, flow)
        };

        assert_eq!(under(Part::Graphics), (26, None));
        assert_eq!(under(Part::Power), (16, Some((Module::Flow, 16))));
    }

    #[test]
    fn gives_the_list_more_of_a_narrow_window() {
        // Goal: a part's name and reading fit beside each other at every width.
        // Method: read the list's columns at three widths, and that both sides fill the board.
        let columns = |width| {
            let placed = modules(size(px(width), px(800.0)), Part::Memory);
            let [(_, list), (_, answer), (chart, plot), (_, flow)] = &placed[..] else {
                panic!("the page has four modules, not {}", placed.len());
            };
            assert_eq!(flow.columns, plot.columns);
            assert_eq!(*chart, Module::Chart(id::MEMORY.into()));
            assert_eq!(list.columns + answer.columns, COLUMNS);
            assert_eq!(list.columns + plot.columns, COLUMNS);
            list.columns
        };

        assert_eq!([1400.0, 1000.0, 700.0].map(columns), [2, 3, 4]);
    }
}

#[test]
fn the_list_goes_round_at_its_ends() {
    // Goal: holding a key never leaves the list. Method: step past each end, and within it.
    assert_eq!(Part::Temperature.step(true), Part::Processor);
    assert_eq!(Part::Processor.step(false), Part::Temperature);
    assert_eq!(Part::Processor.step(true), Part::Memory);
}

mod by_app {
    use super::{
        Highest, Part, Readings, SplitRecorded, Spoken, clock, heard, highest, one_second,
        others_named, readings, said, spoken, stack,
    };

    #[test]
    fn the_app_behind_most_of_it_leads_with_its_share() {
        // Goal: the first thing read is who did it. Method: one App at three quarters of the work.
        let readings = readings(stack(&[("node", 6.0), ("Safari", 1.0)], 1.0, 8.0));

        assert_eq!(
            spoken(Part::Processor, &readings),
            said(
                "node did 75% of the processor's work in the last 30 minutes",
                &[&["The Mac used 8.0% of its processor on average."]]
            )
        );
    }

    #[test]
    fn the_leading_app_s_busiest_program_is_named_where_it_ran_others() {
        // Goal: the words go one step past the App, and say nothing its name said already.
        // Method: give a program most of the App's work, then the program named as the App, then
        // one that did it all.
        let whole = "The Mac used 10% of its processor on average.";
        let lines = |name: &str, part: f32| {
            let mut readings = readings(stack(&[("T3 Code", 6.0)], 1.0, 10.0));
            readings.program = Some((name.into(), part));
            spoken(Part::Processor, &readings).lines
        };

        assert_eq!(
            lines("biome", 0.43),
            [["Its biome program did 43% of that."], [whole]]
        );
        assert_eq!(
            lines("Main program", 0.6),
            [["Its main program did 60% of that."], [whole]]
        );
        assert_eq!(lines("node", 0.999), [[whole]]);
    }

    #[test]
    fn what_started_the_leading_app_is_told_after_all_that_the_app_did() {
        // Goal: "it" is never read as the App that started the one the headline names. Method: an
        // App that another started some of, in front with a quarter and with three quarters.
        let started = "Terminal started some of it.";
        let about_it = |part, node: f32| {
            let mut readings = readings(stack(&[("node", node)], 0.5, 8.0));
            readings.started = Some(started.into());
            readings.program = Some(("biome".into(), 0.43));
            spoken(part, &readings).lines.remove(0)
        };
        let biome = "Its biome program did 43% of that.";

        let used = "It used 2.0% of the processor, 25% of the work done.";
        assert_eq!(about_it(Part::Processor, 2.0), [used, biome, started]);
        assert_eq!(about_it(Part::Processor, 6.0), [biome, started]);
        let held = "It held 2.0 GB on average.";
        let biome = "Its biome program held 43% of that.";
        assert_eq!(about_it(Part::Memory, 2.0), [held, biome, started]);
    }

    #[test]
    fn an_app_that_leads_with_less_than_half_is_not_said_to_be_behind_it_all() {
        // Goal: leading is not the same as causing. Method: the same App at a quarter of it.
        let lines = || stack(&[("Safari", 1.0), ("node", 2.0)], 1.0, 8.0);
        let said = |part| {
            let Spoken { headline, lines } = spoken(part, &readings(lines()));
            (headline, lines[0].join(" "))
        };
        let words = |headline: &str, line: &str| {
            (
                format!("{headline} in the last 30 minutes"),
                line.to_owned(),
            )
        };

        assert_eq!(
            said(Part::Processor),
            words(
                "node used the processor most",
                "It used 2.0% of the processor, 25% of the work done."
            )
        );
        assert_eq!(
            said(Part::Power),
            words("node used the most power", "It used 25% of the total.")
        );
        assert_eq!(
            said(Part::Disk),
            words("node used the disk most", "It moved 25% of the data.")
        );
    }

    #[test]
    fn what_belongs_to_no_app_is_not_blamed_on_the_leading_one() {
        // Goal: where macOS ties most of it to no App, the page says so before it names one, and
        // says nothing of a program of the App, since the sentence that names the App may not
        // fit. Method: no App has three quarters of the power, and one of node's programs drew
        // part of what node did.
        let mut lines = stack(&[("node", 8.0)], 30.0, 40.0);
        lines.last_mut().unwrap().facts.highest = Some(highest(90.0, 60));
        let mut readings = readings(lines);
        readings.program = Some(("biome".into(), 0.43));
        let time = clock(super::LAST - 300, false);

        assert_eq!(
            spoken(Part::Power, &readings),
            said(
                "The Mac drew 40 W on average in the last 30 minutes",
                &[
                    &[
                        "75% of it belongs to no app.",
                        "node used the most of any app, 20% of it.",
                        "macOS measures the whole Mac, but gives apps only the power their own \
                         work used.",
                    ],
                    &[&format!(
                        "The graph peaks at 90 W for one minute around {time}."
                    )]
                ]
            )
        );
    }

    #[test]
    fn a_disk_no_app_touched_names_none() {
        // Goal: no App is made up to fill the sentence. Method: every byte is no App's.
        let Spoken { headline, lines } =
            spoken(Part::Disk, &readings(stack(&[("node", 0.0)], 4.0, 4.0)));

        assert_eq!(
            headline,
            "The disk moved 4.0 MB/s on average in the last 30 minutes"
        );
        assert_eq!(lines, [["None of it belongs to an app."]]);
    }

    #[test]
    fn a_quiet_mac_blames_nobody() {
        // Goal: an idle Mac reads as good news, though some App always leads.
        // Method: under a core in use, all of it one App's.
        let quiet = readings(stack(&[("node", 0.4)], 0.0, 0.4));

        assert_eq!(
            spoken(Part::Processor, &quiet),
            said(
                "The Mac was quiet in the last 30 minutes",
                &[
                    &["The Mac used 0.40% of its processor on average."],
                    &["No single app used much."]
                ]
            )
        );
        assert_eq!(super::busiest(&quiet.lines), None);
    }

    #[test]
    fn a_time_that_still_goes_on_is_told_as_one() {
        // Goal: the first sentence a new user reads is one a person would say.
        // Method: a quiet processor, an idle disk, both kinds of graphics and a part with no
        // reading, each since the recording began.
        let headline = |part, lines| {
            let mut readings = readings(lines);
            readings.when.words = "since the recording began".into();
            let Spoken { headline, .. } = spoken(part, &readings);
            headline.replace(" since the recording began", ".")
        };
        let idle = || stack(&[("node", 0.0)], 0.0, 0.0);

        assert_eq!(headline(Part::Processor, idle()), "The Mac has been quiet.");
        assert_eq!(headline(Part::Disk, idle()), "The disk has been idle.");
        assert_eq!(
            headline(Part::Network, idle()),
            "The network has been idle."
        );
        assert_eq!(
            headline(Part::Graphics, vec![heard("Graphics", 0.0)]),
            "Graphics have been idle."
        );
        assert_eq!(
            headline(Part::Graphics, vec![heard("Graphics", 9.0)]),
            "Graphics have been 9.0% busy on average."
        );
        assert_eq!(
            headline(Part::Network, Vec::new()),
            "Nothing has been recorded."
        );
    }

    #[test]
    fn an_idle_disk_is_idle_and_not_missing() {
        // Goal: a measured zero has words of its own. Method: a disk that moved nothing.
        let idle = readings(stack(&[("node", 0.0)], 0.0, 0.0));

        assert_eq!(
            spoken(Part::Disk, &idle),
            said("The disk was idle in the last 30 minutes", &[])
        );
    }

    #[test]
    fn a_time_without_a_reading_is_not_called_zero() {
        // Goal: a missing reading never looks like an idle Mac. Method: the Mac's line has none.
        let mut lines = stack(&[("node", 1.0)], 0.0, 1.0);
        lines.last_mut().unwrap().value = None;
        let missing = said(
            "Nothing was recorded in the last 30 minutes",
            &[&["There is no reading for this time, which is not the same as zero."]],
        );

        for part in Part::ALL.into_iter().filter(|part| part.column().is_some()) {
            assert_eq!(spoken(part, &readings(lines.clone())), missing);
        }
        let apart = Readings {
            split: SplitRecorded::Nothing,
            ..readings(lines)
        };
        assert_eq!(spoken(Part::Network, &apart), missing);
        for part in [Part::Network, Part::Graphics, Part::Temperature] {
            assert_eq!(spoken(part, &readings(Vec::new())), missing);
        }
    }

    #[test]
    fn a_part_with_gaps_says_how_long_it_was_not_read() {
        // Goal: a mean over half the time doesn't pass for the whole. Method: a third went unread.
        let mut lines = stack(&[("node", 6.0)], 0.0, 8.0);
        lines.last_mut().unwrap().facts.seconds_read = 1200;

        let said = spoken(Part::Processor, &readings(lines));

        assert_eq!(
            said.lines[0][1],
            "There is no reading for 10 minutes of that time."
        );
    }

    #[test]
    fn a_gap_too_short_to_see_in_a_long_range_goes_unsaid() {
        // Goal: no words send the reader looking for a gap the chart is too narrow to show.
        // Method: a day with ten minutes unread, then with twenty.
        let said = |unread_minutes: u64| {
            let mut lines = stack(&[("node", 6.0)], 0.0, 8.0);
            lines.last_mut().unwrap().facts.seconds_read = 86_400 - 60 * unread_minutes;
            let mut readings = readings(lines);
            readings.when.seconds = 86_400;
            spoken(Part::Processor, &readings).lines.remove(0)
        };

        assert_eq!(said(10).len(), 1);
        assert_eq!(
            said(20)[1],
            "There is no reading for 20 minutes of that time."
        );
    }

    #[test]
    fn the_highest_point_says_how_long_it_lasted_and_when() {
        // Goal: a peak the words name can be found on the line, and stays true where 20 seconds
        // across two points of it averaged more. Method: a minute, 20 seconds, then a second.
        let highest_said = |value, seconds| {
            let mut lines = stack(&[("node", 6.0)], 0.0, 8.0);
            lines.last_mut().unwrap().facts.highest = Some(highest(value, seconds));
            spoken(Part::Processor, &readings(lines)).lines[0][1].clone()
        };
        let time = clock(super::LAST - 300, false);

        assert_eq!(
            highest_said(12.0, 60),
            format!("The graph peaks at 12% for one minute around {time}.")
        );
        assert_eq!(
            highest_said(12.0, 20),
            format!("The graph peaks at 12% for 20 seconds around {time}.")
        );
        assert_eq!(highest_said(12.0, 1), format!("It reached 12% at {time}."));
    }

    #[test]
    fn a_line_that_stays_at_its_highest_says_for_how_long() {
        // Goal: a Mac that was full for most of the range is not said to have been so for the few
        // seconds of one point. Method: points of five seconds, 20 minutes of them at the highest.
        let mut lines = stack(&[("node", 6.0)], 0.0, 8.0);
        lines.last_mut().unwrap().facts.highest = Some(Highest {
            level_seconds: 1200,
            ..highest(12.0, 5)
        });

        let said = spoken(Part::Processor, &readings(lines)).lines[0][1].clone();

        let time = clock(super::LAST - 300, false);
        assert_eq!(
            said,
            format!("The graph peaks at 12% for 20 minutes around {time}.")
        );
    }

    #[test]
    fn a_peak_is_around_the_minute_it_stands_closest_to() {
        // Goal: a reader who looks for the peak at the time given finds it there on the axis, and
        // no peak is around a time still to come. Method: a minute's mean that ends 29 and 30
        // seconds past a minute, and one that ends 30 past the minute the range ends in.
        let minute = super::LAST / 60 * 60 - 600;
        let around = |second, last| {
            let mut lines = stack(&[("node", 6.0)], 0.0, 8.0);
            lines.last_mut().unwrap().facts.highest = Some(Highest {
                second,
                ..highest(12.0, 60)
            });
            let mut readings = readings(lines);
            readings.when.last = last;
            let said = spoken(Part::Processor, &readings).lines[0][1].clone();
            said.split("around ").nth(1).unwrap().to_owned()
        };
        let at = |second| format!("{}.", clock(second, false));

        assert_eq!(around(minute + 29, super::LAST), at(minute));
        assert_eq!(around(minute + 30, super::LAST), at(minute + 60));
        assert_eq!(around(minute + 30, minute + 45), at(minute));
    }

    #[test]
    fn a_highest_point_that_reads_as_the_average_is_left_out() {
        // Goal: no sentence repeats the reading just given, as "41 GB on average. The graph peaks
        // at 41 GB for one minute" does. Method: a point that rounds to the average, then one
        // that does not, and the temperature, which leads with its highest.
        let lines = |value| {
            let mut lines = stack(&[("node", 6.0)], 0.0, 41.1);
            lines.last_mut().unwrap().facts.highest = Some(highest(value, 60));
            spoken(Part::Memory, &readings(lines)).lines[1].len()
        };
        let mut processor = heard("Processor", 60.1);
        processor.facts.highest = Some(highest(60.3, 60));

        assert_eq!(lines(41.4), 1);
        assert_eq!(lines(41.6), 2);
        assert_eq!(
            spoken(Part::Temperature, &readings(vec![processor])).headline,
            "The processor averaged 60 °C in the last 30 minutes"
        );
    }

    #[test]
    fn a_highest_point_of_another_day_says_which() {
        // Goal: "at 12:00" of a long range is not taken for today's. Method: two days before.
        let second = super::LAST - 2 * 86_400;
        let mut lines = stack(&[("node", 6.0)], 0.0, 8.0);
        lines.last_mut().unwrap().facts.highest = Some(super::Highest {
            second,
            ..highest(12.0, 60)
        });
        lines.last_mut().unwrap().facts.seconds_read = 3 * 86_400;
        let mut readings = readings(lines);
        readings.when.seconds = 3 * 86_400;

        let said = &spoken(Part::Processor, &readings).lines[0][1];

        let time = clock(second, false);
        assert!(
            said.ends_with(&format!("around {time} on 29 Nov.")),
            "{said}"
        );
    }

    #[test]
    fn an_app_the_chart_does_not_name_leads_where_it_used_most() {
        // Goal: at one second the App that did most is named, though the chart, which picks its
        // Apps by the whole range, draws it among the others.
        // Method: put three Apps in the layer of the others, one over all the chart names, one at
        // a tenth of the Mac's work and one too small to name, and read the lines and the headline.
        let mut lines = stack(&[("node", 1.0), ("rustc", 0.0)], 1.0, 10.0);
        lines[2] = heard("Other apps", 8.0);

        others_named(
            &mut lines,
            [("git", 1.5), ("mds", 0.25), ("oracle", 6.25)].into_iter(),
        );

        let read = lines.iter().map(|line| (line.name.as_str(), line.value));
        let read: Vec<_> = read.collect();
        assert_eq!(
            read,
            [
                ("node", Some(1.0)),
                ("rustc", Some(0.0)),
                ("oracle", Some(6.25)),
                ("git", Some(1.5)),
                ("All other apps", Some(0.25)),
                ("Rest of the Mac", Some(1.0)),
                ("Whole Mac", Some(10.0)),
            ]
        );
        let mut readings = readings(lines);
        readings.when = one_second();
        let said = spoken(Part::Processor, &readings);
        assert_eq!(
            said.headline,
            "oracle did 62% of the processor's work at 12:00:00"
        );
    }

    #[test]
    fn a_line_the_chart_draws_for_one_app_alone_is_left_as_it_is() {
        // Goal: an App singled out has no layer of others to name an App of.
        // Method: name the others of a chart of one line.
        let mut lines = vec![heard("node", 1.0)];

        others_named(&mut lines, [("git", 1.5)].into_iter());

        assert_eq!(lines, [heard("node", 1.0)]);
    }

    #[test]
    fn a_picked_second_is_read_and_not_averaged() {
        // Goal: one second has no average. Method: speak of one.
        let mut readings = readings(stack(&[("node", 6.0)], 0.0, 8.0));
        readings.when = one_second();

        assert_eq!(
            spoken(Part::Processor, &readings),
            said(
                "node did 75% of the processor's work at 12:00:00",
                &[&["The Mac used 8.0% of its processor."]]
            )
        );
    }

    #[test]
    fn memory_names_the_app_that_held_most_and_what_macos_makes_of_it() {
        // Goal: how much memory is in use says little without macOS's own verdict on it.
        // Method: read a Mac of 48 GB at each verdict, and at a time without one.
        let words = |verdict| {
            let mut readings = readings(stack(&[("node", 2.0)], 20.0, 24.0));
            (readings.all, readings.verdict) = (Some(48.0), verdict);
            spoken(Part::Memory, &readings)
        };

        assert_eq!(
            words(Some(0)),
            said(
                "node held the most memory in the last 30 minutes",
                &[
                    &["It held 2.0 GB on average."],
                    &[
                        "The Mac had 24 of its 48 GB in use on average.",
                        "macOS reports normal memory pressure."
                    ]
                ]
            )
        );
        assert_eq!(
            words(Some(1)).lines[1][1],
            "macOS reports a memory pressure warning and asks apps to use less."
        );
        assert_eq!(
            words(Some(2)).lines[1][1],
            "macOS reports critical memory pressure and asks apps to use less."
        );
        assert_eq!(words(None).lines[1].len(), 1);
    }

    #[test]
    fn the_app_that_heated_the_mac_is_the_one_that_did_its_work() {
        // Goal: heat has no App of its own, so the page names the one that worked.
        // Method: ask who was behind the work of a busy Mac.
        assert_eq!(
            super::busiest(&stack(&[("node", 6.0)], 0.0, 8.0)),
            Some(("node".into(), 0.75))
        );
        assert_eq!(super::busiest(&[heard("CPU", 1.0)]), None);
    }
}

mod for_the_network {
    use super::{
        HALF_HOUR, Heard, LAST, Part, Readings, SplitRecorded, clock, heard, highest, one_second,
        readings, said, spoken, stack,
    };

    /// A network that moved 1.5 MB/s, a megabyte of it in, over a time whose Apps were `recorded`.
    fn moved(lines: Vec<Heard>, recorded: SplitRecorded) -> Readings {
        Readings {
            split: recorded,
            ways: Some([heard("In", 1.0), heard("Out", 0.5)]),
            ..readings(lines)
        }
    }

    fn by_app() -> Vec<Heard> {
        stack(&[("Safari", 0.9), ("Mail", 0.3)], 0.3, 1.5)
    }

    #[test]
    fn the_app_that_moved_most_leads_and_the_mac_s_bytes_add_up() {
        // Goal: the page says who used the network and how many bytes that came to, which a person
        // knows from a download, not a rate they would have to multiply.
        // Method: an App that moved most of it, one that moved the most and not half, and an hour
        // whose peak stood out.
        let mut lines = by_app();
        lines.last_mut().unwrap().facts.highest = Some(highest(9.0, 60));
        let time = clock(LAST - 300, false);
        let peak = format!("The graph peaks at 9.0 MB/s for one minute around {time}.");
        let bytes = "The Mac received 1.8 GB and sent 900 MB.";

        assert_eq!(
            spoken(Part::Network, &moved(lines.clone(), SplitRecorded::Whole)),
            said(
                "Safari moved 60% of the network's data in the last 30 minutes",
                &[&[bytes, &peak]]
            )
        );
        lines[0].value = Some(0.6);
        assert_eq!(
            spoken(Part::Network, &moved(lines, SplitRecorded::Whole)),
            said(
                "Safari used the network most in the last 30 minutes",
                &[&["It moved 40% of the data."], &[bytes, &peak]]
            )
        );
    }

    #[test]
    fn it_gives_rates_at_one_second() {
        // Goal: at a second, the readings are rates. Method: speak of one.
        let mut readings = moved(by_app(), SplitRecorded::Whole);
        readings.when = one_second();

        assert_eq!(
            spoken(Part::Network, &readings),
            said(
                "Safari moved 60% of the network's data at 12:00:00",
                &[&["The Mac received 1.0 MB/s and sent 500 KB/s."]]
            )
        );
    }

    #[test]
    fn what_belongs_to_no_app_gives_no_app_the_headline() {
        // Goal: an App with a small part of the data is not said to lead it. Method: tie most of it
        // to no App.
        let lines = stack(&[("Safari", 0.3)], 1.2, 1.5);

        assert_eq!(
            spoken(Part::Network, &moved(lines, SplitRecorded::Whole)),
            said(
                "The Mac received 1.8 GB and sent 900 MB in the last 30 minutes",
                &[&[
                    "80% of it belongs to no app.",
                    "Safari used the most of any app, 20% of it."
                ]]
            )
        );
    }

    #[test]
    fn a_time_before_the_apps_were_recorded_speaks_of_the_mac() {
        // Goal: a recording older than the readings by App still says what the Mac moved, and why
        // it names nobody. Method: a stack without its layers, a third of which went unread.
        let mut lines = stack(&[], 0.0, 1.5);
        for layer in &mut lines[..2] {
            layer.value = None;
        }
        lines[2].facts.seconds_read = HALF_HOUR - 600;
        let mut readings = moved(lines, SplitRecorded::Nothing);
        let ways = readings.ways.as_mut().unwrap();
        for way in ways {
            way.facts.seconds_read = HALF_HOUR - 600;
        }

        assert_eq!(
            spoken(Part::Network, &readings),
            said(
                "The Mac received 1.2 GB and sent 600 MB in the last 30 minutes",
                &[
                    &["There is no reading for 10 minutes of that time."],
                    &["Flightdeck didn't record which app it was for then."]
                ]
            )
        );
    }

    #[test]
    fn a_time_with_the_apps_of_its_end_says_since_when() {
        // Goal: an App's part of the whole time, of which the Apps were recorded for less, never
        // reads as its part of the data. Method: Apps recorded for the last ten minutes.
        let began = LAST - 600;
        let time = clock(began, false);

        assert_eq!(
            spoken(Part::Network, &moved(by_app(), SplitRecorded::Since(began))),
            said(
                "The Mac received 1.8 GB and sent 900 MB in the last 30 minutes",
                &[&[
                    &format!("Flightdeck began to record which app it was for at {time}."),
                    "Safari has moved the most since then."
                ]]
            )
        );
    }

    #[test]
    fn a_network_read_as_one_gives_its_rate() {
        // Goal: what was moved is still told where the two ways apart are not read. Method: none.
        let mut readings = moved(by_app(), SplitRecorded::Nothing);
        readings.ways = None;

        assert_eq!(
            spoken(Part::Network, &readings).headline,
            "The Mac moved 1.5 MB/s over the network on average in the last 30 minutes"
        );
    }
}

mod for_the_whole_mac {
    use super::{
        Fans, HALF_HOUR, LAST, Part, clock, heard, highest, one_second, readings, said, spoken,
    };

    const NO_APP: &[&str] = &[
        "This counts the whole Mac.",
        "Flightdeck doesn't record which app it was for yet.",
    ];

    #[test]
    fn graphics_are_busy_or_idle() {
        // Goal: an idle chip is said to be idle, and a busy one has its highest point.
        // Method: read each.
        let mut busy = heard("Graphics", 12.0);
        busy.facts.highest = Some(highest(80.0, 60));
        let time = clock(LAST - 300, false);

        assert_eq!(
            spoken(Part::Graphics, &readings(vec![heard("Graphics", 0.0)])),
            said("Graphics were idle in the last 30 minutes", &[NO_APP])
        );
        assert_eq!(
            spoken(Part::Graphics, &readings(vec![busy])),
            said(
                "Graphics were 12% busy on average in the last 30 minutes",
                &[
                    &[&format!(
                        "The graph peaks at 80% for one minute around {time}."
                    )],
                    NO_APP
                ]
            )
        );
    }

    /// The temperature's words where the fans were fast for `seconds` of the half hour.
    fn heat(seconds: u64) -> super::Spoken {
        spoken(Part::Temperature, &hot(seconds))
    }

    fn hot(seconds: u64) -> super::Readings {
        let mut processor = heard("Processor", 60.0);
        processor.facts.highest = Some(highest(92.0, 60));
        let mut readings = readings(vec![heard("Graphics", 50.0), processor]);
        readings.fans = Some(Fans {
            line: heard("Fans", 1350.0),
            seconds_fast: seconds,
        });
        readings.busy = Some(("node".into(), 0.61));
        readings.verdict = Some(0);
        readings
    }

    #[test]
    fn the_temperature_says_how_hot_it_got_and_who_was_at_work() {
        // Goal: heat, fans and the App behind them stand together. Method: a hot half hour whose
        // fans were fast for ten minutes.
        let time = clock(LAST - 300, false);

        assert_eq!(
            heat(600),
            said(
                &format!("The processor averaged 92 °C for one minute around {time}"),
                &[
                    &[
                        "That was its highest point on the graph.",
                        "It averaged 60 °C in the last 30 minutes.",
                        "The fans were fast for 10 minutes of that time.",
                        "node did 61% of the processor's work.",
                    ],
                    &["macOS reports no heat pressure."],
                ]
            )
        );
    }

    #[test]
    fn the_heat_of_one_second_is_said_to_be_reached() {
        // Goal: only a reading counts as reached, since the mean of a minute hides hotter seconds.
        // Method: a half hour whose highest point is one second.
        let mut readings = hot(600);
        readings.lines[1].facts.highest = Some(highest(92.0, 1));
        let time = clock(LAST - 300, false);

        assert_eq!(
            spoken(Part::Temperature, &readings).headline,
            format!("The processor reached 92 °C at {time}")
        );
    }

    #[test]
    fn fans_that_never_or_always_were_fast_say_so() {
        // Goal: "for 0 seconds" and "for 30 minutes of it" are not how a person says it, and fans
        // that only rest are not said to have been at work.
        // Method: fans still the whole time, at rest the whole time, and fast the whole time.
        let mut still = hot(0);
        still.fans.as_mut().unwrap().line = heard("Fans", 0.0);
        let still = spoken(Part::Temperature, &still);

        assert_eq!(still.lines[0][2], "The fans stayed off.");
        assert_eq!(heat(0).lines[0][2], "The fans stayed slow.");
        assert_eq!(
            heat(HALF_HOUR).lines[0][2],
            "The fans were fast the whole time."
        );
    }

    #[test]
    fn fans_not_always_read_are_not_said_to_have_been_so_the_whole_time() {
        // Goal: words claim no more than was read. Method: a third of the time has no fan speed.
        let words = |speed, seconds_fast| {
            let mut readings = hot(seconds_fast);
            let fans = readings.fans.as_mut().unwrap();
            fans.line = heard("Fans", speed);
            fans.line.facts.seconds_read = 1200;
            spoken(Part::Temperature, &readings).lines[0][2].clone()
        };

        assert_eq!(words(5200.0, 1200), "The fans were fast in every reading.");
        assert_eq!(words(1350.0, 0), "The fans were slow in every reading.");
        assert_eq!(words(0.0, 0), "The fans were off in every reading.");
    }

    #[test]
    fn a_second_has_one_temperature_and_one_fan_speed() {
        // Goal: a picked second reads as it was. Method: fans that stood and that turned.
        let words = |fan_speed| {
            let mut readings = readings(vec![heard("Graphics", 50.0), heard("Processor", 60.0)]);
            readings.when = one_second();
            readings.fans = Some(Fans {
                line: heard("Fans", fan_speed),
                seconds_fast: 0,
            });
            readings.verdict = Some(1);
            spoken(Part::Temperature, &readings)
        };

        assert_eq!(
            words(0.0),
            said(
                "The processor was at 60 °C at 12:00:00",
                &[
                    &["The fans were off."],
                    &["macOS reports heat pressure, so it may slow the Mac down."]
                ]
            )
        );
        assert_eq!(words(2300.0).lines[0], ["The fans were at 2,300 rpm."]);
    }
}

#[test]
fn a_recording_just_begun_says_why_its_graph_is_empty() {
    // Goal: a new user's first screen explains its empty chart. Method: ten seconds recorded.
    let mut readings = readings(stack(&[("node", 6.0)], 0.0, 8.0));
    readings.when.young = Some(10);

    let said = spoken(Part::Processor, &readings);

    assert_eq!(
        said.lines[0],
        [
            "Flightdeck started recording 10 seconds ago, and the graph fills in as each second is \
          read."
        ]
    );
    assert_eq!(said.lines.len(), 2);
}

#[test]
fn a_length_of_time_reads_as_a_person_gives_it() {
    // Goal: no "1 minutes" and no "5400 seconds". Method: each unit on both sides of its edge.
    let said = [
        1, 60, 89, 90, 150, 3_600, 5_399, 5_400, 7_200, 172_799, 172_800, 216_000,
    ]
    .map(lasted);

    assert_eq!(
        said,
        [
            "1 second",
            "1 minute",
            "89 seconds",
            "2 minutes",
            "3 minutes",
            "1 hour",
            "90 minutes",
            "1.5 hours",
            "2 hours",
            "48 hours",
            "2 days",
            "2.5 days",
        ]
    );
}

#[test]
fn a_share_is_never_rounded_to_none_or_to_all() {
    // Goal: an App that did a little did not do nothing. Method: shares beside each end.
    let said = [0.004, 0.01, 0.456, 0.99, 0.996].map(percent);

    assert_eq!(said, ["under 1%", "1%", "46%", "99%", "almost all"]);
}
