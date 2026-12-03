//! The byte-breakdown tool, `recording_sizes`, run as a person runs it on files it cannot read.

#[cfg(test)]
#[path = "support/scratch.rs"]
mod scratch;

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use super::scratch::Scratch;
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn names_the_file_it_cannot_open() {
        // Goal: of several files, the one the tool cannot open is named in its error.
        // Method: ask for the sizes of a file that does not exist.
        let scratch = Scratch::new("missing");
        let missing = scratch.join("10-05Z-missing.minute");

        let error = sizes_error(&missing);

        assert!(error.contains(&missing.display().to_string()), "{error}");
    }

    #[test]
    fn names_the_file_that_is_no_recording_file() {
        // Goal: a file that is no minute, hour or day file is named in the tool's error,
        // rather than reported as invalid data alone.
        // Method: ask for the sizes of a file of text.
        let scratch = Scratch::new("text");
        let text = scratch.join("notes.minute");
        std::fs::write(&text, b"not a recording file").unwrap();

        let error = sizes_error(&text);

        assert!(error.contains(&text.display().to_string()), "{error}");
    }

    /// Runs the tool on `file`, which it must refuse, and gives what it wrote to its error.
    fn sizes_error(file: &Path) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_recording_sizes"))
            .arg("--file")
            .arg(file)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    }
}
