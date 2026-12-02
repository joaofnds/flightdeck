//! The byte-breakdown tool, `recording_sizes`, run as a person runs it on files it cannot read.

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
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

    /// A directory of the test's own, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("recording-sizes-{label}-{}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl std::ops::Deref for Scratch {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.0) {
                eprintln!("could not remove {}: {error}", self.0.display());
            }
        }
    }
}
