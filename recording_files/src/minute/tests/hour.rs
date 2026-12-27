//! What the build of an hour takes from a minute: the ten-second summaries of its lines and of
//! its Apps and process groups, which the minute's seconds say.
use super::super::ids;
use super::{
    CPU_USER, DecodedFile, MinuteFile, open_minute, open_minute_of_lines,
    open_minute_of_lines_then, open_minute_with, sealed,
};
use crate::ReadError;
use crate::facts::facts_decode;
use crate::lines::{Line, LineCode, SecondReadings, line_each, line_value};
use crate::machine::code;
use crate::minute::{MINUTE_MAGIC, SPANS, minute_offset};
use crate::second::MachineValue;
use crate::summary::{AppSummary, LineSummary, Name};
use crate::test_files::{columns_of, columns_written, minute_with_codes, span_summary};

/// A line and the summary of each of its spans.
type LineHeld = (Line, [LineSummary; SPANS]);

/// The summaries of each line the seconds of `open` draw, by line: the count, the sum and the
/// highest of what `line_value` reads in each span, each named by its second, computed apart from
/// the hour's own summaries.
fn line_summaries_of(open: &DecodedFile) -> Vec<LineHeld> {
    let facts = facts_decode(&open.tables.facts).unwrap();
    let levels = facts
        .levels
        .map(|levels| levels.map(|level| level.logical_cpus));
    let mut labels = open.tables.labels.clone();
    labels.sort_by_key(|label| label.series);
    let mut read = std::collections::BTreeMap::new();
    for (tick, second) in open.tables.ticks.iter().zip(&open.seconds) {
        let range = crate::convert::usize_from_u32(second.machine.start)
            ..crate::convert::usize_from_u32(second.machine.end);
        let mut machine = open.machine[range].to_vec();
        machine.sort_by_key(|value| value.series);
        let readings = SecondReadings::new(tick, &machine, levels, &labels);
        let name = Name {
            offset: minute_offset(tick.wall_ns),
            run: 0,
            part: open.tables.part,
            tick: tick.tick,
        };
        line_each(&readings, |line| {
            let Some(value) = line_value(line, &readings) else {
                return;
            };
            let spans = read
                .entry((line.code(), line.instance()))
                .or_insert((line, [const { Vec::new() }; SPANS]));
            let span = usize::try_from(name.offset / 10).unwrap();
            spans.1[span].push((name, value));
        });
    }
    read.into_values()
        .map(|(line, spans)| (line, spans.map(|readings| span_summary(&readings))))
        .collect()
}

/// A reader of an hour's minutes at its first, `bytes`.
fn hour_reader(bytes: &[u8]) -> MinuteFile {
    let mut minute = MinuteFile::for_hour();
    minute.hour_begin();
    minute.input_read(0, bytes).unwrap();
    minute
}

/// The summaries of each line the hour takes from the minute file `bytes`, by line.
fn line_summaries_read(bytes: &[u8]) -> Result<Vec<LineHeld>, ReadError> {
    let mut minute = hour_reader(bytes);
    let mut codes = Vec::new();
    minute.hour_line_codes(bytes, |code| codes.push(code))?;
    let mut summaries: Vec<LineHeld> = Vec::new();
    for code in codes {
        minute.hour_lines_each(bytes, code, |instance, span, summary| {
            let line = Line::of(code.code(), instance).unwrap();
            if span == 0 {
                summaries.push((line, [LineSummary::default(); SPANS]));
            }
            let (held, spans) = summaries.last_mut().unwrap();
            assert_eq!(*held, line);
            spans[span] = *summary;
        })?;
    }
    Ok(summaries)
}

#[test]
fn each_line_the_seconds_draw_keeps_the_mean_and_the_highest_of_each_span() {
    // Goal: a page draws a whole-Mac line's older readings from the line's summary, which the
    // hour computes with the one function that computes the line's seconds (TASK-224 AC #1).
    // Method: seal a minute whose seconds read every reading a line is made of, and compare each
    // line's summaries with the count, the sum and the highest of what `line_value` reads in each
    // span of the open file's seconds.
    let open = open_minute_of_lines();
    let expected = line_summaries_of(&open);

    let read = line_summaries_read(&sealed(&open)).unwrap();

    assert_eq!(read, expected);
    let mut drawn = crate::lines::tests::full_second_lines();
    drawn.sort_by_key(|line| (line.code(), line.instance()));
    let summarized: Vec<Line> = expected.iter().map(|&(line, _)| line).collect();
    assert_eq!(
        summarized, drawn,
        "the minute draws every line of the full second"
    );
}

#[test]
fn a_line_s_highest_names_its_second_and_tick() {
    // Goal: a line's ten-second summary keeps its exact highest and names it, so a hold reaches
    // it (glossary, Peak).
    // Method: seal the minute of lines, whose CPU 0 is busier at second 13 alone, and read the
    // CPU busy line's second span.
    let bytes = sealed(&open_minute_of_lines());

    let summaries = line_summaries_read(&bytes).unwrap();

    let busy = summaries.iter().find(|(line, _)| *line == Line::CpuBusy);
    let high = busy.unwrap().1[1].high.unwrap();
    assert_eq!(
        high.name,
        Name {
            offset: 13,
            run: 0,
            part: 4,
            tick: 53
        }
    );
}

#[test]
fn a_line_reads_the_first_value_of_a_series_a_second_holds_twice() {
    // Goal: a line reads the first value of a series a second holds twice, as the file keeps it,
    // so a line never disagrees with the readings it is made of.
    // Method: seal the minute of lines with a second copy of CPU 0's user ticks at second 20, a
    // million ticks higher, and compare its lines with those of the minute without it.
    let once = line_summaries_read(&sealed(&open_minute_of_lines()));
    let open = open_minute_of_lines_then(|offset, second| {
        let user = second
            .machine
            .iter()
            .find(|one| one.series.reading == code("cpu_user_ticks") && one.series.instance == 0);
        if let (20, Some(&first)) = (offset, user) {
            second.machine.push(MachineValue {
                value: first.value + 1_000_000,
                ..first
            });
        }
    });

    let read = line_summaries_read(&sealed(&open));

    assert_eq!(read, once);
}

#[test]
fn a_line_reads_the_clocks_of_a_label_table_out_of_series_order() {
    // Goal: an open file lists its labels in the order its seconds first named them, so a line
    // finds a core's clock whatever that order is.
    // Method: seal the minute of lines with each second naming its clocks from the last core to
    // the first, and compare its lines with those of the minute naming them in order.
    let in_order = line_summaries_read(&sealed(&open_minute_of_lines()));
    let open = open_minute_of_lines_then(|_, second| second.labels.reverse());

    let read = line_summaries_read(&sealed(&open));

    assert_eq!(read, in_order);
}

#[test]
fn a_line_no_second_of_the_minute_drew_has_no_summaries() {
    // Goal: a line whose readings no second of the minute read is a gap to a page, not damage
    // (commit c7281434).
    // Method: seal a minute whose only whole-Mac reading is CPU 3's user ticks, which draw no
    // line, and read the power line's summaries.
    let bytes = sealed(&open_minute(60, 3));
    let mut spans = 0;

    let read = hour_reader(&bytes).hour_lines_each(
        bytes.as_slice(),
        LineCode::of(Line::Power.code()).unwrap(),
        |_, _, _| spans += 1,
    );

    assert_eq!((read, spans), (Ok(()), 0));
}

#[test]
fn a_reading_this_build_does_not_know_leaves_every_line_it_does() {
    // Goal: a minute file a later build sealed may hold a reading this build does not know, and
    // this build takes every line it knows from the file.
    // Method: copy the column of the CPU's user ticks under a reading no build has, CRCs made to
    // match, and compare the lines with those of the file without it.
    let valid = sealed(&open_minute_of_lines());
    let (mut columns, fields) = columns_of(&valid, MINUTE_MAGIC);
    let known = ids::machine(CPU_USER.reading);
    let place = (columns.iter())
        .rposition(|column| matches!(ids::column_of(column.id), Some(ids::Column::Machine(_))))
        .unwrap();
    let mut unknown = columns
        .iter()
        .find(|column| column.id == known)
        .unwrap()
        .clone();
    unknown.id = ids::machine(u16::MAX);
    columns.insert(place + 1, unknown);
    let bytes = columns_written(&(columns, fields), MINUTE_MAGIC).unwrap();

    let read = line_summaries_read(&bytes);

    assert_eq!(read, line_summaries_read(&valid));
}

#[test]
fn a_minute_a_reading_of_which_fails_its_checks_gives_an_hour_no_line() {
    // Goal: a line of a level adds up its cores, so without one reading it would say less than
    // the Mac did, and an hour takes no line of such a minute.
    // Method: end the column of the CPU's user ticks early, CRCs made to match, and ask for the
    // lines.
    let valid = sealed(&open_minute_of_lines());
    let bytes = minute_with_codes(&valid, ids::machine(CPU_USER.reading), |codes| {
        codes.truncate(codes.len() - 1);
    });

    let read = line_summaries_read(&bytes);

    assert_eq!(read, Err(ReadError::Refused));
}

/// The summaries of measure `measure` of each App, or each process group, of the minute file
/// `bytes`, by owner and span.
fn owner_summaries_read(
    bytes: &[u8],
    (measure, by_group): (usize, bool),
) -> Vec<(usize, usize, AppSummary)> {
    let mut minute = hour_reader(bytes);
    let apps = minute.apps(bytes).unwrap().len();
    let groups = minute.groups(bytes, apps).unwrap().len();
    let owners = if by_group { groups } else { apps };
    let mut summaries = Vec::new();
    minute
        .hour_owners_each(
            bytes,
            (measure, by_group),
            (owners, 0..owners),
            |_| true,
            |owner, span, summary| summaries.push((owner, span, *summary)),
        )
        .unwrap();
    summaries
}

#[test]
fn an_app_s_summary_sums_its_members_and_leaves_out_withheld_changes() {
    // Goal: an App's CPU over a span sums every member whose change is known, leaves out a
    // withheld change and one across an exec, and counts them as partial.
    // Method: seal a minute of three tools, the third with its CPU withheld at second 5 and
    // across an exec at second 6, and read the third tool's App over span 0, whose first
    // second has no elapsed time.
    let bytes = sealed(&open_minute(60, 3));
    let apps = MinuteFile::read(bytes.as_slice())
        .unwrap()
        .apps(bytes.as_slice())
        .unwrap();

    let summaries = owner_summaries_read(&bytes, (0, false));

    let tool = apps.iter().position(|(_, key)| key == b"tool-2").unwrap();
    let own: Vec<_> = summaries
        .iter()
        .filter(|&&(app, _, _)| app == tool)
        .collect();
    let &&(_, span, first) = own.first().unwrap();
    assert_eq!(own.len(), SPANS);
    assert_eq!(span, 0);
    assert_eq!(
        first.sum,
        [1, 2, 3, 4, 7, 8, 9].iter().sum::<i64>() * 3_000_000
    );
    assert_eq!(first.withheld, 2_000_000_000);
    assert_eq!(first.partial, 2);
}

#[test]
fn an_app_s_highest_second_sums_its_process_groups() {
    // Goal: an App of two executables reads as busy as both were in one second, not as the
    // busiest seconds of each.
    // Method: seal a minute of 13 processes, of which 10, 11 and 12 run three executables of
    // Brave's, process 10 busiest at second 3 and process 11 at second 4, by a little more
    // together at 4, and read Brave's CPU over span 0.
    use crate::second::USER_NS;
    let open = open_minute_with(12, 13, |offset, second| {
        let busy = match offset {
            3 => [900, 100, 0],
            4 => [200, 850, 0],
            _ => [10, 10, 10],
        };
        for (process, milliseconds) in second.processes[10..].iter_mut().zip(busy) {
            process.usage.values[USER_NS] = milliseconds * 1_000_000;
        }
    });
    let bytes = sealed(&open);
    let apps = MinuteFile::read(bytes.as_slice())
        .unwrap()
        .apps(bytes.as_slice())
        .unwrap();
    let brave = apps
        .iter()
        .position(|(_, key)| key.ends_with(b"Brave Browser.app"))
        .unwrap();

    let summaries = owner_summaries_read(&bytes, (0, false));

    let (_, _, first) = summaries
        .iter()
        .find(|&&(app, span, _)| (app, span) == (brave, 0))
        .unwrap();
    let highest = first.high.unwrap();
    assert_eq!(highest.reading.value, 1_050_000_000);
    assert_eq!(highest.name.offset, 4);
}

#[test]
fn a_span_no_second_of_which_an_app_ran_in_has_no_summary() {
    // Goal: a chart breaks an App's line where it did not run, rather than draw a zero.
    // Method: seal a minute whose third tool runs in its first ten seconds alone, and read the
    // spans it has.
    let open = open_minute_with(60, 3, |offset, second| {
        if offset >= 10 {
            second.processes.truncate(2);
        }
    });

    let summaries = owner_summaries_read(&sealed(&open), (1, true));

    let mut spans = [0; 3];
    for (owner, _, _) in summaries {
        spans[owner] += 1;
    }
    assert_eq!(spans, [6, 6, 1]);
}

#[test]
fn an_hour_s_reader_keeps_the_lines_of_each_minute_apart() {
    // Goal: a build comes back to each minute for every line, so what the reader keeps of one
    // never answers for another.
    // Method: read the lines of two minutes, one busier than the other, in turn and then in turn
    // again, and compare each with what a reader of that minute alone gives.
    let quiet = sealed(&open_minute_of_lines());
    let busy = sealed(&open_minute_of_lines_then(|_offset, second| {
        for value in &mut second.machine {
            if value.series.reading == code("cpu_user_ticks") {
                value.value *= 3;
            }
        }
    }));
    let line = LineCode::of(Line::CpuBusy.code()).unwrap();
    let alone = [&quiet, &busy].map(|bytes| {
        let mut spans = Vec::new();
        hour_reader(bytes)
            .hour_lines_each(bytes.as_slice(), line, |_, _, summary| spans.push(*summary))
            .unwrap();
        spans
    });
    let mut minute = MinuteFile::for_hour();
    minute.hour_begin();
    let mut read = Vec::new();

    for _ in 0..2 {
        for (index, bytes) in [&quiet, &busy].into_iter().enumerate() {
            let mut spans = Vec::new();
            minute.input_read(index, bytes.as_slice()).unwrap();
            minute
                .hour_lines_each(bytes.as_slice(), line, |_, _, summary| spans.push(*summary))
                .unwrap();
            read.push(spans);
        }
    }

    assert_ne!(alone[0], alone[1]);
    assert_eq!(read[..2], alone);
    assert_eq!(read[2..], alone);
}
