use std::path::PathBuf;

use super::write;
use crate::lines::Line;
use crate::read::{Points, Reader};

/// The folder a test of `label` writes its recording to, which no other test names.
fn output(label: &str) -> PathBuf {
    scratch::directory().join(format!("stated-{label}"))
}

#[test]
fn sleep_advances_the_tick_and_continuous_clock_but_gives_no_rate_at_wake() {
    // Goal: a wake keeps the run and leaves the sleeping seconds unmeasured.
    // Method: read the clocks from an open file across a three-second sleep.
    let output = output("wake");
    let written = write("second 6000\nwake 6004\nsecond 6005\n", &output);
    assert_eq!(written, Ok(3));
    let path = std::fs::read_dir(output.join("open"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut file = crate::open_file::DecodedFile::new();

    let status = crate::open_file::OpenFileReader::new()
        .read(&std::fs::File::open(path).unwrap(), &mut file);

    assert!(!status.stopped_early);
    let ticks = &file.tables.ticks;
    assert_eq!(ticks.len(), 3);
    assert_eq!(ticks[1].tick, 4);
    assert_eq!(ticks[1].continuous_ns, 5_000_000_000);
    assert_eq!(ticks[1].awake_ns, 2_000_000_000);
    assert_eq!(ticks[1].elapsed_ns, None);
    assert_eq!(ticks[2].awake_ns, 3_000_000_000);
    assert_eq!(ticks[2].elapsed_ns, Some(1_000_000_000));
}

#[test]
fn a_missed_tick_advances_every_clock_and_gives_no_rate_after_it() {
    // Goal: a second stated after a missed tick stands where the collector's own would, in the same
    // run, with a gap in the tick numbers and no elapsed time.
    // Method: miss two ticks of three seconds and read the clocks from the open file.
    let output = output("miss");
    let written = write("second 6000\nmiss 6003\nsecond 6004\n", &output);
    assert_eq!(written, Ok(3));
    let open = std::fs::read_dir(output.join("open")).unwrap();
    let paths: Vec<_> = open.map(|entry| entry.unwrap().path()).collect();
    assert_eq!(paths.len(), 1);
    let mut file = crate::open_file::DecodedFile::new();

    let status = crate::open_file::OpenFileReader::new()
        .read(&std::fs::File::open(&paths[0]).unwrap(), &mut file);

    assert!(!status.stopped_early);
    let ticks = &file.tables.ticks;
    assert_eq!(ticks.len(), 3);
    assert_eq!(ticks[1].tick, 3);
    assert_eq!(ticks[1].continuous_ns, 4_000_000_000);
    assert_eq!(ticks[1].awake_ns, 4_000_000_000);
    assert_eq!(ticks[1].elapsed_ns, None);
    assert_eq!(ticks[2].tick, 4);
    assert_eq!(ticks[2].elapsed_ns, Some(1_000_000_000));
}

#[test]
fn write_writes_the_readings_the_text_states() {
    // Goal: the recording holds each second the text states, with the readings stated for it.
    // Method: state three seconds of one CPU, idle, then busy 30 and 60 of its 100 ticks, each
    // of its four tick readings stated, write them, and read the CPU's busy share of each second
    // back from the recording.
    let output = output("readings");
    let text = "\
        # One CPU.\n\
        second 6000\n\
        reading cpu_user_ticks.0 0\n\
        reading cpu_system_ticks.0 0\n\
        reading cpu_nice_ticks.0 0\n\
        reading cpu_idle_ticks.0 100\n\
        \n\
        second 6001\n\
        reading cpu_user_ticks.0 30\n\
        reading cpu_system_ticks.0 0\n\
        reading cpu_nice_ticks.0 0\n\
        reading cpu_idle_ticks.0 70\n\
        second 6002\n\
        reading cpu_user_ticks.0 60\n\
        reading cpu_system_ticks.0 0\n\
        reading cpu_nice_ticks.0 0\n\
        reading cpu_idle_ticks.0 40\n";

    let written = write(text, &output);

    let line = Line::LogicalCpuBusy(0);
    let mut points = Points::new(&[line]);
    Reader::new()
        .read_seconds(&output, 6000..6003, &mut points)
        .unwrap();
    let read: Vec<_> = (0..points.count())
        .map(|index| (points.wall_second(index), points.value(index, line)))
        .collect();
    assert_eq!(written, Ok(3));
    assert_eq!(read, [(6000, None), (6001, Some(30.0)), (6002, Some(60.0))]);
}

#[test]
fn write_begins_another_run_at_run() {
    // Goal: the seconds after `run` are another run's, so they need not follow the last second
    // and their first gives no rate, as after a collector restart.
    // Method: state two seconds, `run`, then two seconds a minute later, write them, and read
    // the CPU's busy share of the four seconds back.
    let output = output("runs");
    let text = "\
        second 6000\n\
        second 6001\n\
        reading cpu_user_ticks 10\n\
        reading cpu_system_ticks 0\n\
        reading cpu_nice_ticks 0\n\
        reading cpu_idle_ticks 90\n\
        run\n\
        second 6060\n\
        reading cpu_user_ticks 20\n\
        reading cpu_system_ticks 0\n\
        reading cpu_nice_ticks 0\n\
        reading cpu_idle_ticks 80\n\
        second 6061\n\
        reading cpu_user_ticks 20\n\
        reading cpu_system_ticks 0\n\
        reading cpu_nice_ticks 0\n\
        reading cpu_idle_ticks 80\n";

    let written = write(text, &output);

    let line = Line::LogicalCpuBusy(0);
    let mut points = Points::new(&[line]);
    Reader::new()
        .read_seconds(&output, 6000..6062, &mut points)
        .unwrap();
    let read: Vec<_> = (0..points.count())
        .map(|index| (points.wall_second(index), points.value(index, line)))
        .filter(|(_, value)| value.is_some())
        .collect();
    assert_eq!(written, Ok(4));
    assert_eq!(read, [(6001, Some(10.0)), (6061, Some(20.0))]);
}

#[test]
fn write_refuses_an_output_that_exists_and_leaves_it() {
    // Goal: the writer never writes into a folder that holds something already.
    // Method: make the output folder with a file in it, write a text of one second to it, and
    // read the refusal and the file.
    let output = output("exists");
    std::fs::create_dir_all(&output).unwrap();
    std::fs::write(output.join("kept"), b"kept").unwrap();

    let written = write("second 6000\n", &output);

    assert_eq!(written, Err(format!("{} exists already", output.display())));
    assert_eq!(std::fs::read(output.join("kept")).unwrap(), b"kept");
}

#[test]
fn write_leaves_no_output_where_it_refuses_the_text() {
    // Goal: a refused text leaves no part of a recording behind for a check to open by mistake.
    // Method: write a text whose second second holds a statement no line may hold, and look
    // for the output folder.
    let output = output("refused");

    let written = write(
        "second 6000\nsecond 6001\nreadng memory_pressure 1\n",
        &output,
    );

    assert_eq!(
        written,
        Err("line 3: unknown statement \"readng\"".to_owned())
    );
    assert!(!output.exists());
}

macro_rules! refusal_cases {
    ($($name:ident: $text:expr => $refusal:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: the writer says which line of a text it refuses and why.
                // Method: write the text and read the refusal.
                let output = output(stringify!($name));

                let written = write($text, &output);

                assert_eq!(written, Err($refusal.to_owned()));
                assert!(!output.exists());
            }
        )*
    };
}

refusal_cases! {
    wake_past_the_clock: "second 0\nwake 18446744073" => "line 2: run exceeds the continuous clock";
    second_past_the_clock: "second 18446744074" => "line 1: wall time exceeds the clock";
    wake_needs_a_prior_second: "wake 5" => "line 1: wake needs a previous second in this run";
    wake_needs_a_gap: "second 5\nwake 6" => "line 2: wake must skip at least one second";
    wake_cannot_go_back: "second 5\nwake 4" => "line 2: wake must skip at least one second";
    write_refuses_a_text_of_no_second: "# Nothing.\n" => "the text states no second";
    write_refuses_a_reading_before_any_second:
        "reading memory_pressure 1\n" => "line 1: reading comes before any second";
    write_refuses_a_reading_no_file_names:
        "second 5\nreading cpu_usr_ticks 1\n"
        => "line 2: no whole-Mac reading is named \"cpu_usr_ticks\"";
    write_refuses_an_instance_past_the_reading_s_bound:
        "second 5\nreading memory_pressure.1 1\n" => "line 2: memory_pressure has no instance 1";
    write_refuses_a_reading_stated_twice_in_a_second:
        "second 5\nreading memory_pressure 1\nreading memory_pressure.0 2\n"
        => "line 3: memory_pressure.0 is stated twice in this second";
    write_refuses_a_counter_that_went_back:
        "second 5\nreading cpu_user_ticks -1\n"
        => "line 2: cpu_user_ticks is a counter, whose change is never negative";
    write_refuses_a_value_that_is_no_number:
        "second 5\nreading memory_pressure high\n" => "line 2: \"high\" is not a whole number";
    write_refuses_a_second_that_does_not_follow_the_last:
        "second 5\nsecond 7\n"
        => "line 2: second 7 does not follow second 5; begin another run with run";
    write_refuses_a_usage_before_any_process:
        "second 5\nusage user_ns 1\n" => "line 2: usage comes before any process of this second";
    write_refuses_a_usage_no_process_has:
        "second 5\nprocess 7 a\nusage cpu_ns 1\n"
        => "line 3: no process reading is named \"cpu_ns\"";
    write_refuses_a_usage_stated_twice:
        "second 5\nprocess 7 a\nusage user_ns 1\nusage user_ns 2\n"
        => "line 4: user_ns is stated twice for this process";
    write_refuses_a_process_stated_twice_in_a_second:
        "second 5\nprocess 7 a\nprocess 7 b\n"
        => "line 3: process 7 is stated twice in this second";
    write_refuses_a_word_past_a_statement_s_end:
        "second 5 6\n" => "line 1: \"6\" is past the statement's end";
    write_refuses_a_statement_cut_short:
        "second 5\nreading memory_pressure\n" => "line 2: reading needs a value";
}
