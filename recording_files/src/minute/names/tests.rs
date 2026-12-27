use super::{NamesRoom, names_read, names_segments};
use crate::Refusal;
use crate::apps::{AppGrouping, KeyKind};
use crate::convert::u32_from_usize;
use crate::open_file::{FileProcess, FileProgram, OpenTables};
use crate::second::ProcessIdentity;
use crate::test_files::ColumnHeld;

/// A process group as a read hands it out: its App's kind and key, its name, and whether its App
/// begins with it.
type Named = (KeyKind, Vec<u8>, Vec<u8>, bool);

/// The column of the names of a minute whose processes ran `programs`, each an executable's name
/// and its App's path, and one process whose program nobody read where `ungrouped`.
fn written(programs: &[(&str, Option<&str>)], ungrouped: bool) -> ColumnHeld {
    let mut tables = OpenTables::new();
    let mut text = |bytes: &str| {
        let start = u32_from_usize(tables.program_text.len());
        tables.program_text.extend_from_slice(bytes.as_bytes());
        start..u32_from_usize(tables.program_text.len())
    };
    for (name, path) in programs {
        let executable_name = text(name);
        let app_path = path.map(&mut text);
        tables.programs.push(FileProgram {
            executable_name,
            app_path,
        });
    }
    let read = (0..programs.len()).map(|program| Some(u32_from_usize(program)));
    for program in read.chain(ungrouped.then_some(None)) {
        tables.processes.push(FileProcess {
            identity: ProcessIdentity {
                pid: 1,
                unique_id: 1,
                pid_version: 1,
                start_awake_ns: 1,
            },
            program,
        });
    }
    let mut grouping = AppGrouping::new();
    grouping.group(&tables);
    let mut column = ColumnHeld::default();
    names_segments(&grouping, &tables.program_text, &mut column).unwrap();
    column
}

fn read(bytes: &[u8], count: usize) -> Result<Vec<Named>, Refusal> {
    let mut names = Vec::new();
    names_read(bytes, count, &mut NamesRoom::default(), |group| {
        let (key, name) = (group.key.to_vec(), group.name.to_vec());
        names.push((group.kind, key, name, group.begins));
        Ok(())
    })?;
    Ok(names)
}

fn named(kind: KeyKind, key: &str, name: &str, begins: bool) -> Named {
    (kind, key.into(), name.into(), begins)
}

const BRAVE: &str = "/Applications/Brave Browser.app";
const BRAVE_BETA: &str = "/Applications/Brave Browser Beta.app";

#[test]
fn the_names_read_back_by_app() {
    // Goal: every App and executable keeps its name, whatever the names around it share.
    // Method: write bundles whose paths share their start, two of one bundle's executables, tools
    // one of whose names starts another's, and a process nobody named, and read them.
    use KeyKind::{Bundle, Executable, Ungrouped};
    let column = written(
        &[
            ("zsh", None),
            ("Brave Browser", Some(BRAVE)),
            ("Brave Browser Helper", Some(BRAVE)),
            ("Brave Browser", Some(BRAVE_BETA)),
            ("zshrc", None),
            ("cargo", None),
        ],
        true,
    );

    let names = read(&column.bytes, column.values);

    assert_eq!(
        names,
        Ok(vec![
            named(Bundle, BRAVE_BETA, "Brave Browser", true),
            named(Bundle, BRAVE, "Brave Browser", true),
            named(Bundle, BRAVE, "Brave Browser Helper", false),
            named(Executable, "cargo", "cargo", true),
            named(Executable, "zsh", "zsh", true),
            named(Executable, "zshrc", "zshrc", true),
            named(Ungrouped, "", "", true),
        ])
    );
}

#[test]
fn a_name_past_the_most_bytes_of_one_is_refused() {
    // Goal: the room for a name holds any the reader takes.
    // Method: read a name of the most bytes one has and one of a byte more, each made of what it
    // shares and the rest.
    let most = crate::bounds::NAME_BYTES_MAX;
    let of = |shared: usize, rest: usize| {
        let mut column = vec![1, 0];
        push_count(&mut column, most - 1);
        column.extend(std::iter::repeat_n(b'a', most - 1));
        column.push(1);
        push_count(&mut column, shared);
        push_count(&mut column, rest);
        column.extend(std::iter::repeat_n(b'b', rest));
        read(&column, 2).map(|names| names[1].1.len())
    };

    assert_eq!(of(most - 1, 1), Ok(most));
    assert_eq!(of(most - 1, 2), Err(Refusal));
}

fn push_count(column: &mut Vec<u8>, count: usize) {
    let mut bytes = [0; 10];
    let mut writer = crate::varint::Writer::new(&mut bytes);
    writer.unsigned(u64::try_from(count).unwrap()).unwrap();
    let length = writer.length();
    column.extend_from_slice(&bytes[..length]);
}

macro_rules! refused_names_cases {
    ($($name:ident: $count:expr, $bytes:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a damaged column names no App twice and none that has no name of its kind, so
            // a page never counts one App's readings for another.
            // Method: read the bytes of such a column.
            assert_eq!(read($bytes, $count), Err(Refusal));
        }
    )*};
}

// Each group is its App's kind, then what its key shares with the one before, how many bytes
// follow and those, and for a bundle the same of its executable's name.
refused_names_cases! {
    refuses_a_kind_no_app_has: 1, &[3, 0, 1, b'a'];
    refuses_a_key_that_goes_back: 2, &[1, 0, 1, b'b', 1, 0, 1, b'a'];
    refuses_a_key_that_ends_where_the_one_before_goes_on: 2, &[1, 0, 2, b'a', b'b', 1, 1, 0];
    refuses_a_kind_that_goes_back: 2, &[1, 0, 1, b'a', 0, 0, 1, b'b', 0, 1, b'c'];
    refuses_an_executable_twice: 2, &[1, 0, 1, b'a', 1, 1, 0];
    refuses_a_bundle_s_executable_twice: 2, &[0, 0, 1, b'a', 0, 1, b'c', 0, 1, 0, 1, 0];
    refuses_a_bundle_s_executable_that_goes_back:
        2, &[0, 0, 1, b'a', 0, 1, b'c', 0, 1, 0, 0, 1, b'b'];
    refuses_an_unnamed_group_with_a_name: 1, &[2, 0, 1, b'a'];
    refuses_an_unnamed_group_twice: 2, &[2, 0, 0, 2, 0, 0];
    refuses_a_share_past_the_name_before: 1, &[1, 1, 0];
    refuses_a_name_past_the_column: 1, &[1, 0, 2, b'a'];
    refuses_a_byte_after_the_last_group: 1, &[1, 0, 1, b'a', 0];
}
