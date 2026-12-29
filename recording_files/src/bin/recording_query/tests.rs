use std::fs;
use std::path::PathBuf;

use model::programs::Program;
use recording_files::facts::{Facts, facts_encode};
use recording_files::names::open_name;
use recording_files::open_file::{Appended, OpenFileWriter, OpenHeader};
use recording_files::second::{
    Absence, Attribution, PROCESS_READING_NAMES, PROCESS_READINGS, PROGRAM_UNREAD, ProcessIdentity,
    Second, SecondProcess, Usage,
};

use super::{Request, answer, arguments, unanswered};

const START: u64 = 1_796_119_200;
const RUN: [u8; 16] = [0xab; 16];
const FAULTS: usize = 11;
const THREADS: usize = 17;

/// The programs the recording's processes run, each by its entry.
const BRAVE: u32 = 0;
const BRAVE_HELPER: u32 = 1;
const CLAUDE: u32 = 2;

#[test]
fn groups_print_highest_first_with_the_mean_and_the_change_of_a_counter() {
    // Goal: a reading no page ranks prints for each App, in order.
    // Method: record two seconds in which Brave's processes fault more than one named claude.
    let path = recorded("apps");

    let printed = asked(&path, "--readings faults --by app");

    assert_eq!(
        printed,
        "span\t1\nseconds\t2\nelapsed_ns\t2000000000\nfiles\tcomplete\n\
         reading\tfaults\t2\t6\t2\t0\t0\n\
         owner\tfaults\t1\tbundle:/Applications/Brave.app\t-\t50\t100\t2\t2\t0\t0\n\
         owner\tfaults\t2\texecutable:claude\t-\t5\t10\t4\t0\t0\t0\n"
    );
}

#[test]
fn a_gauge_prints_its_highest_reading() {
    // Goal: a count of threads is never averaged as a rate.
    // Method: ask the threads of one executable whose two processes hold three each.
    let path = recorded("gauge");

    let printed = asked(&path, "--readings threads --by executable --name claude");

    assert!(printed.ends_with("owner\tthreads\t1\texecutable:claude\t-\t6\t12\t4\t0\t0\t0\n"));
}

#[test]
fn a_process_whose_reading_is_missing_does_not_print_a_zero() {
    // Goal: nobody takes a reading macOS withheld for a process that did nothing.
    // Method: ask for the faults of three processes, one that faulted, one that did not, and one
    // whose every change had no baseline.
    let path = recorded("missing");

    let printed = asked(&path, "--readings faults --by process");

    assert_eq!(
        owners(&printed),
        [
            "owner\tfaults\t1\tprocess:Brave\t41\t50\t100\t2\t0\t0\t0",
            "owner\tfaults\t2\tprocess:claude\t43\t5\t10\t2\t0\t0\t0",
            "owner\tfaults\t3\tprocess:claude\t44\t0\t0\t2\t0\t0\t0",
            "owner\tfaults\t4\tprocess:Brave Helper\t42\t-\t0\t0\t2\t0\t0",
        ]
    );
}

#[test]
fn an_app_asked_as_it_prints_keeps_only_its_groups() {
    // Goal: an App a person sees in one answer can be asked about in the next.
    // Method: pass the bundle an answer prints, and ask for its executables.
    let path = recorded("of-app");

    let printed = asked(
        &path,
        "--readings faults --by executable --app bundle:/Applications/Brave.app",
    );

    assert_eq!(
        owners(&printed),
        [
            "owner\tfaults\t1\texecutable:Brave\t-\t50\t100\t2\t0\t0\t0",
            "owner\tfaults\t2\texecutable:Brave Helper\t-\t-\t0\t0\t2\t0\t0",
        ]
    );
}

#[test]
fn a_process_counts_for_the_app_that_started_it() {
    // Goal: a person learns what an App set in motion, and not only what ran in it.
    // Method: record Brave starting its helper and one of two processes named claude, whose other
    // nobody is known to have started, and ask by starter and then for what ran of Brave's.
    let path = recorded("starters");

    let starters = asked(&path, "--readings faults --by starter");
    let started = asked(
        &path,
        "--readings faults --by process --started-by bundle:/Applications/Brave.app",
    );

    assert_eq!(
        owners(&starters),
        ["owner\tfaults\t1\tbundle:/Applications/Brave.app\t-\t55\t110\t4\t2\t0\t0"]
    );
    assert_eq!(
        owners(&started),
        [
            "owner\tfaults\t1\tprocess:Brave\t41\t50\t100\t2\t0\t0\t0",
            "owner\tfaults\t2\tprocess:claude\t43\t5\t10\t2\t0\t0\t0",
            "owner\tfaults\t3\tprocess:Brave Helper\t42\t-\t0\t0\t2\t0\t0",
        ]
    );
}

#[test]
fn a_pid_keeps_only_its_process() {
    // Goal: one process answers alone.
    // Method: ask for the pid of one of two processes of one name.
    let path = recorded("pid");

    let printed = asked(&path, "--readings faults --by process --pid 43");

    assert_eq!(
        owners(&printed),
        ["owner\tfaults\t1\tprocess:claude\t43\t5\t10\t2\t0\t0\t0"]
    );
}

#[test]
fn the_count_of_rows_leaves_the_lowest_out() {
    // Goal: a busy Mac's thousand processes print only as far as asked, and say how many there are.
    // Method: ask for one row of the four processes.
    let path = recorded("rows");

    let printed = asked(&path, "--readings faults --by process --rows 1");

    assert!(printed.contains("reading\tfaults\t4\t"));
    assert_eq!(owners(&printed).len(), 1);
}

#[test]
fn a_question_past_the_memory_bound_says_so() {
    // Goal: a person learns to narrow the question, not that the recording is damaged.
    // Method: name the failure a read past its bound gives.
    let error = unanswered(recording_files::ReadError::Unreadable(
        std::io::ErrorKind::OutOfMemory,
    ));

    assert_eq!(error.kind(), std::io::ErrorKind::OutOfMemory);
    assert!(
        error
            .to_string()
            .contains("more memory than a read may hold")
    );
}

#[test]
fn every_reading_of_a_process_has_a_name_to_ask_it_by() {
    // Goal: no reading the files save is out of reach.
    // Method: ask for all eighteen at once by the names the format gives them.
    let readings = PROCESS_READING_NAMES.join(",");

    let request = parsed(&format!("--readings {readings} --by app")).unwrap();

    assert_eq!(request.measures.len(), PROCESS_READINGS);
}

macro_rules! refused {
    ($($name:ident: $words:literal;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a mistyped question ends with how to ask one, before any file opens.
            // Method: change one argument of a question that parses.
            assert_eq!(
                parsed($words).err().unwrap().kind(),
                std::io::ErrorKind::InvalidInput
            );
        }
    )*};
}

refused! {
    refuses_a_reading_no_process_has: "--readings temperature --by app";
    refuses_a_reading_asked_twice: "--readings faults,faults --by app";
    refuses_a_question_without_a_reading: "--by app";
    refuses_a_grouping_it_does_not_know: "--readings faults --by user";
    refuses_a_question_without_a_grouping: "--readings faults";
    refuses_an_empty_name: "--readings faults --by app --name=";
    refuses_an_app_without_its_kind: "--readings faults --by app --app Brave";
    refuses_a_pid_that_is_no_number: "--readings faults --by app --pid claude";
    refuses_a_span_the_recording_does_not_keep: "--readings faults --by app --span 7";
    refuses_a_flag_it_does_not_know: "--readings faults --by app --top 5";
    refuses_a_flag_without_its_value: "--readings faults --by app --pid";
    refuses_a_range_that_ends_before_it_starts: "--readings faults --by app --to 1";
    refuses_seconds_over_more_than_a_day: "--readings faults --by app --span 1 --to 1796219200";
}

/// What the command prints for `words` about the two seconds of the recording at `path`.
fn asked(path: &std::path::Path, words: &str) -> String {
    let mut request = parsed(words).unwrap();
    path.clone_into(&mut request.recording);
    let mut output = Vec::new();
    answer(&request, &mut output).unwrap();
    String::from_utf8(output).unwrap()
}

/// `words` as the command takes them after a recording and a range of two seconds, either of
/// which a later flag of `words` replaces.
fn parsed(words: &str) -> std::io::Result<Request> {
    let range = format!("--directory recording --from {START} --to {}", START + 2);
    let words = format!("{range} {words}");
    let flag = words
        .split(' ')
        .flat_map(|word| match word.strip_suffix('=') {
            Some(flag) => vec![flag, ""],
            None => vec![word],
        });
    arguments(flag.map(Into::into).collect::<Vec<_>>().into_iter())
}

fn owners(printed: &str) -> Vec<&str> {
    printed
        .lines()
        .filter(|line| line.starts_with("owner\t"))
        .collect()
}

/// An open recording of two seconds, in which two processes of Brave and two named claude run.
fn recorded(name: &str) -> PathBuf {
    let path = scratch::directory().join(format!("query-{name}"));
    let directory = path.join("open");
    fs::create_dir_all(&directory).unwrap();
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
    let mut writer = OpenFileWriter::new();
    let mut bytes = Vec::new();
    writer.begin(&header, &mut bytes).unwrap();
    for tick in 0..2 {
        assert!(matches!(
            writer.append(&second(tick), program, &mut bytes).unwrap(),
            Appended::Written
        ));
    }
    let open = open_name(START / 60, RUN, 0);
    fs::write(directory.join(open.as_str()), bytes).unwrap();
    path
}

fn program(entry: u32) -> Program<'static> {
    let brave = Some(b"/Applications/Brave.app".as_slice());
    let (executable_name, app_path): (&[u8], _) = match entry {
        BRAVE => (b"Brave", brave),
        BRAVE_HELPER => (b"Brave Helper", brave),
        CLAUDE => (b"claude", None),
        _ => panic!("the recording runs no program {entry}"),
    };
    Program {
        executable_name,
        app_path,
    }
}

fn second(tick: u64) -> Second {
    let mut second = Second::new();
    second.tick.tick = tick + 1;
    second.tick.wall_ns = (START + tick) * 1_000_000_000;
    second.tick.awake_ns = tick * 1_000_000_000 + 1;
    second.tick.continuous_ns = tick * 1_000_000_000 + 1;
    second.tick.elapsed_ns = Some(1_000_000_000);
    for (pid, program, starter, faults) in [
        (41, BRAVE, BRAVE, Some(50)),
        (42, BRAVE_HELPER, BRAVE, None),
        (43, CLAUDE, BRAVE, Some(5)),
        (44, CLAUDE, PROGRAM_UNREAD, Some(0)),
    ] {
        second.starters.push(starter);
        let mut usage = Usage::read([0; PROCESS_READINGS]);
        usage.values[THREADS] = 3;
        match faults {
            Some(faults) => usage.values[FAULTS] = faults,
            None => usage.withhold(FAULTS, Absence::NoBaseline),
        }
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid,
                unique_id: u64::from(pid.unsigned_abs()) + 60,
                pid_version: 1,
                start_awake_ns: 0,
            },
            program,
            usage,
            attribution: Attribution::App,
        });
    }
    second
}
