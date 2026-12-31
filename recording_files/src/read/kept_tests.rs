//! What a read takes from the files of the last one where a page asks something else of them: other
//! lines of the Mac, the programs of another App, or other readings of the same Apps.
use std::ops::Range;
use std::path::{Path, PathBuf};

use model::programs::Program;

use super::apart_tests::{HOUR, HOURS, Page, SURGE_MINUTES, Told, bundles, surge_files, told_page};
use super::apps::OPEN_ROWS;
use super::apps_tests::{
    CPU, DISK, MEMORY, MINUTE, MORNING, Ran, program_ran, programs_run, two_apps,
};
use super::gaps_tests::column_damaged;
use super::hours_tests::{hour_built, hour_file};
use super::retention_tests::retention_saved;
use super::{By, OpenFilesDecoded, Question, Reader};
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::lines::{Line, LineCode};
use crate::machine::code;
use crate::minute::{MINUTE_MAGIC, ids};
use crate::period::{Period, ids as period_ids};
use crate::second::{
    Attribution, DISK_READ_BYTES, MachineValue, PROCESS_READINGS, RESIDENT_BYTES, Second, Series,
    USER_NS,
};

/// What two pages draw of the Mac.
const WIRED: &[Line] = &[Line::MemoryWired];
const COMPRESSED: &[Line] = &[Line::MemoryCompressed];
/// The minutes recorded, in some of which Surge runs beside Steady.
const MINUTES: u64 = 20;
/// The levels an hour and its minutes answer alone, from the file it is in or added up.
const LEVELS: [Level; 3] = [Level::TenSeconds, Level::Minute, Level::TenMinutes];
/// The levels an hour's file keeps.
const LEVELS_KEPT: [Level; 2] = [Level::TenSeconds, Level::Minute];

/// The program that reads the disk for Steady and uses next to none of the processor.
const LOADER: u32 = 2;

fn programs_of(program: u32) -> Program<'static> {
    match program {
        LOADER => Program {
            executable_name: b"loader",
            ..two_apps(0)
        },
        _ => two_apps(program),
    }
}

/// Records twenty minutes at `path` of two lines of the Mac and of three readings of the Apps, and
/// seals them.
fn recorded(path: &Path) {
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    seconds_recorded(&mut process, &mut mac, 0..MINUTES * MINUTE);
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
}

/// Has `process` record ticks `ticks` of what `recorded` records.
fn seconds_recorded(process: &mut Process, mac: &mut Mac, ticks: Range<u64>) {
    let mut second = Second::new();
    for tick in ticks {
        second_at(&mut second, mac, tick, 0);
        second.machine.clear();
        for (reading, value) in [("memory_wired_bytes", 700), ("memory_compressed_bytes", 90)] {
            second.machine.push(MachineValue {
                series: Series {
                    reading: code(reading),
                    instance: 0,
                },
                value: i64::try_from(tick % value).unwrap(),
            });
        }
        let surge = if SURGE_MINUTES.contains(&(tick / MINUTE)) {
            Ran::Using(tick * 1_000_000)
        } else {
            Ran::Not
        };
        let readings = [USER_NS, RESIDENT_BYTES, DISK_READ_BYTES];
        programs_run(&mut second, &readings, [Ran::Using(300_000_000), surge]);
        let mut loaded = [0; PROCESS_READINGS];
        loaded[DISK_READ_BYTES] = 200_000_000;
        program_ran(&mut second, LOADER, loaded, Attribution::App);
        let appended = process.appender.append(&second, programs_of);
        assert_eq!(appended, Outcome::Written);
        mac.wait(1);
    }
}

/// The files a read of the hour takes that Surge has rows in: the hour's own where it is `built`,
/// else those of the minutes it ran in.
fn files(path: &Path, built: bool) -> Vec<PathBuf> {
    if built {
        vec![hour_file(path)]
    } else {
        surge_files(path)
    }
}

/// Damages the readings of `line` in `file`, that of an hour where it is `built`.
fn line_damaged(file: &Path, built: bool, line: Line) {
    if built {
        let column = period_ids::line(Level::Minute, LineCode::of(line.code()).unwrap(), 0);
        column_damaged(file, Period::Hour.magic(), column);
    } else {
        let reading = match line {
            Line::MemoryWired => "memory_wired_bytes",
            _ => "memory_compressed_bytes",
        };
        column_damaged(file, MINUTE_MAGIC, ids::machine(code(reading)));
    }
}

/// Damages what the Apps read under `measure` in `file`, that of an hour where it is `built`.
fn apps_damaged(file: &Path, built: bool, measure: usize) {
    if built {
        for level in LEVELS_KEPT {
            let column = period_ids::owner(level, true, measure, 0);
            column_damaged(file, Period::Hour.magic(), column);
        }
    } else {
        column_damaged(file, MINUTE_MAGIC, ids::group_sums(measure));
    }
}

/// The Apps' `measures`, with both of them apart.
fn apps(measures: &[usize]) -> Question {
    Question::new(By::App, measures).apart(&bundles())
}

/// The programs of App `index` of `bundles`.
fn programs(index: usize) -> Question {
    Question::new(By::Executable, &[CPU, MEMORY]).of_app(bundles()[index].clone())
}

/// What a new reader draws of `page`.
fn told_new(path: &Path, page: Page<'_>, at: (Level, Range<u64>)) -> Told {
    told_page(&mut Reader::new(), path, page, at).0
}

/// Has a reader draw `held`, damages the files with `damaged`, and asserts that it still draws
/// `asked` as a new reader did before, whether the hour has a file or not.
fn draws_after(name: &str, (held, asked): (Page<'_>, Page<'_>), damaged: impl Fn(&Path, bool)) {
    for built in [false, true] {
        for level in LEVELS {
            let scratch = Scratch::new(name);
            let path = recording_path(&scratch.0);
            recorded(&path);
            if built {
                hour_built(&path);
            }
            let mut reader = Reader::new();
            told_page(&mut reader, &path, held, (level, HOURS));
            let new = told_new(&path, asked, (level, HOURS));
            for file in files(&path, built) {
                damaged(&file, built);
            }

            let (after, _) = told_page(&mut reader, &path, asked, (level, HOURS));

            assert_eq!(after, new, "{built} {level:?}");
        }
    }
}

#[test]
fn a_page_of_other_lines_reads_the_apps_of_no_file_again() {
    // Goal: turning to a page whose graphs draw other lines of the Mac costs those lines alone,
    // since every page ranks the same Apps.
    // Method: draw the wired memory beside the Apps, damage what the Apps used of the processor,
    // then draw the compressed memory beside them.
    let apps = [apps(&[CPU, MEMORY])];
    let pages = ((WIRED, &apps[..]), (COMPRESSED, &apps[..]));

    draws_after("kept-lines", pages, |file, built| {
        apps_damaged(file, built, CPU);
    });
}

#[test]
fn a_page_that_splits_another_app_reads_its_programs_alone() {
    // Goal: once another App leads, the page reads that App's programs and nothing it drew before.
    // Method: draw the Apps and the programs of Steady, damage the page's line, then draw the
    // programs of Surge in place of Steady's.
    let steady = [apps(&[CPU, MEMORY]), programs(0)];
    let surge = [apps(&[CPU, MEMORY]), programs(1)];
    let pages = ((WIRED, &steady[..]), (WIRED, &surge[..]));

    draws_after("kept-programs", pages, |file, built| {
        line_damaged(file, built, WIRED[0]);
    });
}

#[test]
fn a_page_of_another_reading_reads_no_reading_it_drew() {
    // Goal: graphs of the processor and of the disk after graphs of the processor and the memory
    // read the disk alone.
    // Method: draw the processor and the memory by App, damage the processor, then draw it beside
    // the disk.
    let (before, after) = ([apps(&[CPU, MEMORY])], [apps(&[CPU, DISK])]);
    let pages = ((WIRED, &before[..]), (WIRED, &after[..]));

    draws_after("kept-measures", pages, |file, built| {
        apps_damaged(file, built, CPU);
    });
}

#[test]
fn a_page_that_asks_less_opens_no_file() {
    // Goal: a page that stops splitting an App into its programs, or drawing a reading by App,
    // draws from memory.
    // Method: draw the Apps and the programs of Steady, then the processor by App alone, and count
    // the files opened.
    let scratch = Scratch::new("kept-less");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let (more, less) = ([apps(&[CPU, MEMORY]), programs(0)], [apps(&[CPU])]);
    for level in LEVELS {
        let mut reader = Reader::new();
        told_page(&mut reader, &path, (WIRED, &more), (level, HOUR));

        let (after, opened) = told_page(&mut reader, &path, (WIRED, &less), (level, HOUR));

        assert_eq!(after, told_new(&path, (WIRED, &less), (level, HOUR)));
        assert_eq!(opened, 0, "{level:?}");
    }
}

/// Has a reader draw the seconds of `held`, damages the minutes of `path` with `damaged`, and
/// asserts that it still draws those of `asked` as a new reader did before.
fn draws_seconds_after(
    name: &str,
    (held, asked): (Page<'_>, Page<'_>),
    damaged: impl Fn(&Path),
) -> u64 {
    let scratch = Scratch::new(name);
    let path = recording_path(&scratch.0);
    recorded(&path);
    let mut reader = Reader::new();
    told_page(&mut reader, &path, held, (Level::Second, HOUR));
    let new = told_new(&path, asked, (Level::Second, HOUR));
    for file in surge_files(&path) {
        damaged(&file);
    }

    let (after, opened) = told_page(&mut reader, &path, asked, (Level::Second, HOUR));

    assert_eq!(after, new);
    opened
}

#[test]
fn seconds_of_a_page_that_asks_more_read_nothing_it_drew() {
    // Goal: a page that starts to draw more graphs, as one being edited does, holds each minute
    // once while the page before it still shows, and waits on the new graphs alone.
    // Method: draw the processor by App, damage it and the page's line, then draw the disk by App
    // beside it.
    let (before, after) = ([apps(&[CPU])], [apps(&[DISK]), apps(&[CPU])]);
    let pages = ((WIRED, &before[..]), (WIRED, &after[..]));

    draws_seconds_after("kept-seconds-more", pages, |file| {
        apps_damaged(file, false, CPU);
        line_damaged(file, false, WIRED[0]);
    });
}

#[test]
fn seconds_of_a_page_of_other_lines_read_no_app_it_drew() {
    // Goal: turning to a page whose graphs draw other lines of the Mac costs those lines alone.
    // Method: draw the wired memory beside the processor by App, damage the processor, then draw
    // the compressed memory beside it.
    let apps = [apps(&[CPU])];
    let pages = ((WIRED, &apps[..]), (COMPRESSED, &apps[..]));

    draws_seconds_after("kept-seconds-lines", pages, |file| {
        apps_damaged(file, false, CPU);
    });
}

#[test]
fn seconds_of_a_page_that_asks_something_else_read_no_line_it_drew() {
    // Goal: a page whose graphs split another reading waits on that reading alone.
    // Method: draw the wired memory beside the processor by App, damage the memory, then draw it
    // beside the disk by App.
    let (before, after) = ([apps(&[CPU])], [apps(&[DISK])]);
    let pages = ((WIRED, &before[..]), (WIRED, &after[..]));

    draws_seconds_after("kept-seconds-other", pages, |file| {
        line_damaged(file, false, WIRED[0]);
    });
}

#[test]
fn seconds_of_a_page_that_asks_less_open_no_file() {
    // Goal: a page that is no longer edited draws from memory.
    // Method: draw the processor and the disk by App, then the processor alone, and count the
    // files opened.
    let (more, less) = ([apps(&[CPU]), apps(&[DISK])], [apps(&[CPU])]);
    let pages = ((WIRED, &more[..]), (WIRED, &less[..]));

    let opened = draws_seconds_after("kept-seconds-less", pages, |_| {});

    assert_eq!(opened, 0);
}

#[test]
fn a_reader_that_starts_from_another_opens_no_file_it_kept() {
    // Goal: the page read as the pointer comes to its tab takes what the shown page read, which
    // the shown page then still has.
    // Method: draw a page, have a second reader start from the first and draw the page too, then
    // draw it with the first again, and count the files each opened.
    let scratch = Scratch::new("kept-start");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let page = [apps(&[CPU, MEMORY]), programs(0)];
    for level in LEVELS {
        let mut shown = Reader::new();
        let (drawn, _) = told_page(&mut shown, &path, (WIRED, &page), (level, HOUR));

        let mut ahead = Reader::starting_from(&shown);
        let (first, opened) = told_page(&mut ahead, &path, (WIRED, &page), (level, HOUR));
        let (again, opened_again) = told_page(&mut shown, &path, (WIRED, &page), (level, HOUR));

        assert_eq!(first, drawn);
        assert_eq!(again, drawn);
        assert_eq!((opened, opened_again), (0, 0), "{level:?}");
    }
}

/// What `reader` draws of `page` at `level`, which is what a new one draws, and the rows of
/// processes it read for it of the file still open.
fn open_rows_read(reader: &mut Reader, path: &Path, page: Page<'_>, level: Level) -> usize {
    OPEN_ROWS.set(0);
    let (told, _) = told_page(reader, path, page, (level, HOURS));
    let read = OPEN_ROWS.get();
    assert_eq!(told, told_new(path, page, (level, HOURS)), "{level:?}");
    read
}

#[test]
fn the_readers_of_a_page_read_each_process_of_the_open_minute_once() {
    // Goal: the minute being recorded, whose file keeps no sums, costs a page one read of each
    // process a second, however many readers the page has and whatever the page before it drew.
    // Method: draw two readings of the Apps over half a minute that ran two processes, then draw
    // them with another reader beside other lines, draw one other reading, and after one more
    // second draw the first page again, and count the processes each read.
    const PROCESSES: usize = 2;
    for level in [Level::Second, Level::TenSeconds, Level::Minute] {
        let scratch = Scratch::new("kept-open");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(MORNING);
        let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
        seconds_recorded(&mut process, &mut mac, 0..30);
        let (memory, disk) = ([apps(&[CPU, MEMORY])], [apps(&[CPU, DISK])]);
        let opens = OpenFilesDecoded::default();
        let (mut reader, mut beside) = (Reader::sharing(&opens), Reader::sharing(&opens));

        let first = open_rows_read(&mut reader, &path, (WIRED, &memory), level);
        let lines = open_rows_read(&mut beside, &path, (COMPRESSED, &memory), level);
        let reading = open_rows_read(&mut beside, &path, (COMPRESSED, &disk), level);
        seconds_recorded(&mut process, &mut mac, 30..31);
        let back = open_rows_read(&mut reader, &path, (WIRED, &memory), level);

        assert_eq!(first, 2 * 30 * PROCESSES, "{level:?}");
        assert_eq!(lines, 0, "{level:?}");
        assert_eq!(reading, 30 * PROCESSES, "{level:?}");
        assert_eq!(back, 2 * PROCESSES, "{level:?}");
    }
}

/// Records at `path` two seconds of Steady and Surge for each of `named`, the programs that started
/// them as the recorder knew them then, and hands `drawn` its place in `named` after each pair.
fn started_recorded(path: &Path, named: &[[u32; 2]], mut drawn: impl FnMut(usize)) {
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 0..2 * named.len() {
        second_at(&mut second, &mac, u64::try_from(tick).unwrap(), 0);
        programs_run(&mut second, &[USER_NS], [Ran::Using(300_000_000); 2]);
        second.starters.extend(named[tick / 2]);
        let appended = process.appender.append(&second, programs_of);
        assert_eq!(appended, Outcome::Written);
        mac.wait(1);
        if tick % 2 == 1 {
            drawn(tick / 2);
        }
    }
}

#[test]
fn a_starter_the_recorder_finds_late_counts_from_the_first_second() {
    // Goal: where the recorder first reads what started a process some seconds into a minute, or
    // reads another in its place, the page says at once what it says of the minute once it is
    // sealed: that all the process did counts for the one that started it.
    // Method: record two programs whose starters are unknown, then known, then the same, and then
    // changed so that one started nothing, and after each have one reader go on and compare it with
    // a new one, counting the processes it read again.
    const UNKNOWN: u32 = crate::second::PROGRAM_UNREAD;
    const STEADY: u32 = 0;
    const SURGE: u32 = 1;
    let [steady, _] = bundles();
    let asked = [
        Question::new(By::Starter, &[CPU]),
        Question::new(By::Started, &[CPU]),
        apps(&[CPU]).started_by(steady),
    ];
    for level in [Level::Second, Level::TenSeconds, Level::Minute] {
        let scratch = Scratch::new("kept-starters");
        let path = recording_path(&scratch.0);
        let mut reader = Reader::new();
        let mut read = Vec::new();
        let named = [
            [UNKNOWN, UNKNOWN],
            [STEADY, STEADY],
            [STEADY, STEADY],
            [SURGE, SURGE],
        ];

        started_recorded(&path, &named, |_| {
            read.push(open_rows_read(&mut reader, &path, (&[], &asked), level));
        });

        assert_eq!(read, [12, 24, 12, 48], "{level:?}");
    }
}

/// The questions pages ask together, one page's in each.
fn pages() -> Vec<Vec<Question>> {
    let [steady, surge] = bundles();
    let every = Question::new(By::App, &[CPU, MEMORY]);
    let process = |pid| Question::new(By::Process, &[CPU]).of_process(pid);
    vec![
        vec![],
        vec![every.clone()],
        vec![every.clone().apart(std::slice::from_ref(&steady))],
        vec![
            every.clone().apart(std::slice::from_ref(&surge)),
            programs(1),
        ],
        vec![programs(0), apps(&[DISK, CPU])],
        vec![apps(&[DISK]), apps(&[CPU, DISK])],
        vec![apps(&[CPU, DISK]), programs(0), process(100)],
        vec![
            apps(&[MEMORY]),
            Question::new(By::App, &[CPU, MEMORY]).biggest(),
        ],
        vec![apps(&[CPU, MEMORY]), every.clone().of_app(surge.clone())],
        vec![every.clone().of_app(surge), programs(0)],
        vec![apps(&[CPU, MEMORY]), process(100)],
        vec![apps(&[CPU, MEMORY]), process(100), process(101)],
        vec![process(101), every.started_by(steady)],
        vec![Question::new(By::Executable, &[CPU]).biggest()],
        vec![Question::new(By::Executable, &[DISK, CPU]).biggest()],
    ]
}

/// Asserts that a reader that drew any page draws every other as a new one does, of the recording
/// at `path`.
fn draws_every_page_alike(path: &Path) {
    let pages = pages();
    for level in [
        Level::Second,
        Level::TenSeconds,
        Level::Minute,
        Level::TenMinutes,
    ] {
        let page = |lines, index: usize| (lines, pages[index].as_slice());
        let drawn = |lines| -> Vec<Told> {
            let new = |index| told_new(path, page(lines, index), (level, HOURS));
            (0..pages.len()).map(new).collect()
        };
        let new = [WIRED, COMPRESSED, &[]].map(|lines| (lines, drawn(lines)));
        for held in 0..pages.len() {
            for (lines, new) in &new {
                for (asked, new) in new.iter().enumerate() {
                    let mut reader = Reader::new();
                    let lines_held = [WIRED, &[]][(held + asked) % 2];
                    told_page(&mut reader, path, page(lines_held, held), (level, HOURS));

                    let (after, _) =
                        told_page(&mut reader, path, page(lines, asked), (level, HOURS));

                    assert_eq!(after, *new, "{level:?} {held} {asked} {lines:?}");
                }
            }
        }
    }
}

#[test]
fn a_reader_draws_any_page_after_any_other_as_a_new_one_does() {
    // Goal: no page draws what a file kept for another page that asked something else.
    // Method: have one reader draw each pair of pages one after the other, of an hour's minutes
    // and of its file, and compare the second with what a new reader draws.
    let scratch = Scratch::new("kept-pairs");
    let path = recording_path(&scratch.0);
    recorded(&path);
    draws_every_page_alike(&path);
    hour_built(&path);
    draws_every_page_alike(&path);
}

#[test]
fn a_reader_draws_any_page_of_a_damaged_recording_as_a_new_one_does() {
    // Goal: a page says what a file lost where the page before it did not draw that, and says
    // nothing of what it does not draw.
    // Method: damage the wired memory, one reading of the Apps and another in three minutes, then
    // draw each pair of pages one after the other and compare the second with a new reader's.
    let scratch = Scratch::new("kept-damaged");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let [first, second, third] = <[PathBuf; 3]>::try_from(surge_files(&path)).unwrap();
    line_damaged(&first, false, WIRED[0]);
    apps_damaged(&second, false, CPU);
    apps_damaged(&third, false, DISK);
    draws_every_page_alike(&path);
}

#[test]
fn a_reader_draws_any_page_of_a_minute_the_retention_period_cuts_as_a_new_one_does() {
    // Goal: turning pages counts no process of the minute the period cuts twice.
    // Method: shorten the period to end within the sixth minute, then draw each pair of pages one
    // after the other and compare the second with a new reader's.
    let scratch = Scratch::new("kept-cut");
    let path = recording_path(&scratch.0);
    recorded(&path);
    retention_saved(&path, b"600", MORNING + 18 * MINUTE + 30);
    draws_every_page_alike(&path);
}

#[test]
fn a_reader_draws_any_page_of_the_open_minute_after_any_other_as_a_new_one_does() {
    // Goal: no page counts a process of the minute being recorded for another App than a new read
    // does, whatever the page before it grouped the processes into.
    // Method: have one reader draw each pair of pages one after the other, at every two levels, of
    // a minute Surge left halfway, and compare the second with what a new reader draws.
    let scratch = Scratch::new("kept-open-pairs");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let surge_left = SURGE_MINUTES.end * MINUTE;
    seconds_recorded(&mut process, &mut mac, surge_left - 30..surge_left + 10);
    let levels = [Level::Second, Level::TenSeconds, Level::Minute];
    let pages = pages();
    for level in levels {
        for asked in &pages {
            let new = told_new(&path, (WIRED, asked), (level, HOURS));
            for held in &pages {
                for level_held in levels {
                    let mut reader = Reader::new();
                    told_page(&mut reader, &path, (WIRED, held), (level_held, HOURS));

                    let (after, _) = told_page(&mut reader, &path, (WIRED, asked), (level, HOURS));

                    assert_eq!(after, new, "{level_held:?} {held:?} {level:?} {asked:?}");
                }
            }
        }
    }
}
