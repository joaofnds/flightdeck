pub mod battery;
#[cfg(any(test, feature = "incident-probe"))]
pub mod benchmark;
pub mod between;
pub mod child_program;
pub mod clock;
pub mod clock_states;
pub mod coalitions;
pub mod collector;
pub mod cost;
#[cfg(any(test, feature = "process-history"))]
pub mod descriptors;
pub mod diagnostics;
pub mod disks;
pub mod external_traffic;
pub mod files;
mod fnv;
pub mod footprints;
pub mod gpu_memory;
pub mod helpers;
pub mod identity;
pub mod interfaces;
pub mod ioreport;
mod kernel;
pub mod machine;
pub mod network;
pub mod processes;
pub mod programs;
pub mod recording;
mod registry;
pub mod run_report;
pub mod schedule;
pub mod smc;
pub mod system;
pub mod tracker;

#[cfg(test)]
mod allocator_count;

#[cfg(test)]
#[path = "../tests/support/process.rs"]
mod test_process;

use std::ffi::OsString;

/// The words the program was given after its name, or a usage error naming `program` and the
/// first word that is not UTF-8, where `std::env::args` would panic on it.
pub fn arguments(program: &str) -> Result<Vec<String>, String> {
    arguments_from(program, std::env::args_os().skip(1))
}

fn arguments_from(
    program: &str,
    words: impl Iterator<Item = OsString>,
) -> Result<Vec<String>, String> {
    assert!(!program.is_empty());

    let arguments = words
        .map(|word| {
            word.into_string()
                .map_err(|word| format!("{program}: argument \"{}\" is not UTF-8", word.display()))
        })
        .collect();
    if let Err(usage) = &arguments {
        assert!(usage.starts_with(program));
    }
    arguments
}

/// Widens `value`, which a `usize` holds on every 64-bit Mac.
#[must_use]
pub fn usize_from_u32(value: u32) -> usize {
    const { assert!(size_of::<u32>() <= size_of::<usize>()) };

    match usize::try_from(value) {
        Ok(widened) => widened,
        Err(error) => unreachable!("{error}"),
    }
}

/// Widens `value`, which a `u64` holds on every 64-bit Mac.
#[must_use]
pub fn u64_from_usize(value: usize) -> u64 {
    const { assert!(size_of::<usize>() <= size_of::<u64>()) };

    match u64::try_from(value) {
        Ok(widened) => widened,
        Err(error) => unreachable!("{error}"),
    }
}

/// The longest start of `text` within `bytes_max` bytes that ends where a character does.
#[must_use]
pub fn text_cut(text: &str, bytes_max: usize) -> &str {
    if text.len() <= bytes_max {
        return text;
    }
    // A character takes at most four bytes, so one of the last four places is a boundary.
    for end in (bytes_max.saturating_sub(3)..=bytes_max).rev() {
        if text.is_char_boundary(end) {
            return &text[..end];
        }
    }
    unreachable!("a character takes at most four bytes")
}

/// Pushes `item` onto `list`, whose room was taken at startup for every item it holds, so
/// the push never grows it.
pub(crate) fn push_without_growing<T>(list: &mut Vec<T>, item: T) {
    assert!(list.len() < list.capacity());

    list.push(item);
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt;
    use std::time::Duration;

    use super::*;

    pub(crate) fn with_diagnostics(test: &str, work: impl FnOnce()) {
        const SELECTED: &str = "FLIGHTDECK_OPTIONAL_SOURCE_CHILD";
        const COMPLETED: i32 = 71;
        if std::env::var(SELECTED).is_ok_and(|selected| selected == test) {
            diagnostics::install();
            work();
            diagnostics::exit(COMPLETED);
        }
        // Libtest capture grows its own buffer; count production reporting in a separate process.
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", test, "--no-capture"])
            .env(SELECTED, test);
        let mut child = test_process::OwnedChild::spawn(&mut command);

        let status = child.wait(Duration::from_secs(10));

        assert_eq!(
            status.code(),
            Some(COMPLETED),
            "diagnostic child failed: {test}: {status}"
        );
    }

    #[test]
    fn a_text_cut_never_splits_a_character() {
        // Goal: text cut to a bound keeps whole characters, whatever their width.
        // Method: cut one, two, three and four byte characters at a bound inside each.
        let texts = ["aaaa", "ééé", "€€€", "😀😀😀"];

        let cut = texts.map(|text| text_cut(text, 5));

        assert_eq!(cut, ["aaaa", "éé", "€", "😀"]);
    }

    #[test]
    fn takes_the_words_a_program_was_given() {
        // Goal: words that are UTF-8 come through as they were given.
        // Method: read two words.
        let words = [OsString::from("300"), OsString::from("--pids")];

        let arguments = arguments_from("forkrate", words.into_iter());

        assert_eq!(Ok(vec!["300".to_owned(), "--pids".to_owned()]), arguments);
    }

    #[test]
    fn refuses_a_word_that_is_not_utf8() {
        // Goal: a word that is not UTF-8 is a usage error naming the program and the word,
        // where the standard library's reading panics.
        // Method: read a word whose second byte, 0xff, starts no UTF-8 character.
        let words = [OsString::from("300"), OsString::from_vec(vec![b'1', 0xff])];

        let arguments = arguments_from("forkrate", words.into_iter());

        assert_eq!(
            Err("forkrate: argument \"1\u{fffd}\" is not UTF-8".to_owned()),
            arguments
        );
    }
}
