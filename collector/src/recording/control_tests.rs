use std::path::PathBuf;

use super::*;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        let path = scratch::directory().join(format!(
            "fd-control-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        private::create_private_dir(&path).unwrap();
        Self(path)
    }

    /// Rewrites the writer the recording's identity requires as `writer`.
    fn with_writer(&self, writer: u32) {
        let identity = std::fs::read_to_string(self.0.join("identity")).unwrap();
        let mut lines: Vec<&str> = identity.lines().collect();
        let required = format!("{writer:08x}");
        lines[2] = &required;
        let rewritten = format!("{}\n", lines.join("\n"));
        private::atomic_write(&self.0, "identity", rewritten.as_bytes()).unwrap();
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn a_control_file_still_at_its_path_is_not_removed() {
    // Goal: a stop written to the file a recorder maps is taken as delivered.
    // Method: ask of a file left where it was made.
    let directory = Directory::new();
    let control = Control::create(&directory.0).unwrap();

    assert!(!control.removed().unwrap());
}

#[test]
fn a_control_file_whose_recording_was_deleted_is_removed() {
    // Goal: a stop through a file nobody keeps is not taken as delivered.
    // Method: delete the file after it was mapped.
    let directory = Directory::new();
    let control = Control::create(&directory.0).unwrap();

    std::fs::remove_file(directory.0.join("recorder.control")).unwrap();

    assert!(control.removed().unwrap());
}

#[test]
fn a_control_file_made_again_at_its_path_is_removed() {
    // Goal: a recorder that renewed its file is asked through the new one.
    // Method: write the same bytes again at the path after the file was mapped.
    let directory = Directory::new();
    let control = Control::create(&directory.0).unwrap();
    let bytes = std::fs::read(directory.0.join("recorder.control")).unwrap();

    private::atomic_write(&directory.0, "recorder.control", &bytes).unwrap();

    assert!(control.removed().unwrap());
}

#[test]
fn a_stop_whose_file_is_replaced_at_every_attempt_gives_up() {
    // Goal: a request ends when a recorder renews the file faster than it can write a stop.
    // Method: make the file again after every open the request makes.
    let directory = Directory::new();
    let root = directory.0.as_path();
    drop(Control::create(root).unwrap());
    let opens = std::cell::Cell::new(0);

    let result = Control::request_recording_stop_through(root, |root| {
        let control = Control::open_across_builds(root, true)?;
        opens.set(opens.get() + 1);
        let bytes = std::fs::read(root.join("recorder.control"))?;
        private::atomic_write(root, "recorder.control", &bytes)?;
        Ok(control)
    });

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(opens.get(), STOP_ATTEMPTS_MAX);
}

#[test]
fn a_stop_across_builds_reaches_the_recording_while_another_process_holds_its_registration() {
    // Goal: the app's step that stops an older build's recorder waits for no registration.
    // Method: hold the registration lock for the whole request.
    let directory = Directory::new();
    let control = Control::create(&directory.0).unwrap();
    let _registration =
        private::FileLock::try_lock(&directory.0.join("registration.lock")).unwrap();

    Control::request_recording_stop_across_builds(&directory.0).unwrap();

    assert!(control.stopping());
}

#[test]
fn a_read_only_mapping_cannot_ask_a_stop() {
    // Goal: only the request writes a stop, through a mapping it opened to write.
    // Method: ask a stop through a mapping opened to read.
    let directory = Directory::new();
    drop(Control::create(&directory.0).unwrap());
    let reader = Control::open(&directory.0).unwrap();

    let result = reader.request_stop();

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert!(!reader.stopping());
}

#[test]
fn a_stop_across_builds_reaches_a_control_file_another_build_wrote() {
    // Goal: this build can ask another build's recorder to stop.
    // Method: change only the build word of a control file and ask across builds.
    let directory = Directory::new();
    let control = Control::create(&directory.0).unwrap();
    control.word(BUILD_WORD).fetch_xor(1, Ordering::SeqCst);

    Control::request_recording_stop_across_builds(&directory.0).unwrap();

    assert!(control.stopping());
}

#[test]
fn a_stop_across_builds_refuses_a_file_of_another_magic() {
    // Goal: a stop across builds writes nothing into a file of another layout.
    // Method: change the MAGIC of a control file and ask across builds.
    let directory = Directory::new();
    let control = Control::create(&directory.0).unwrap();
    control.word(0).fetch_xor(1, Ordering::SeqCst);

    let result = Control::request_recording_stop_across_builds(&directory.0);

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert!(!control.stopping());
}

#[test]
fn a_stop_across_builds_refuses_a_file_of_another_recording() {
    // Goal: a control file left beside another recording's identity receives no stop.
    // Method: change the recording words of a control file and ask across builds.
    let directory = Directory::new();
    let control = Control::create(&directory.0).unwrap();
    control.word(1).fetch_xor(1, Ordering::SeqCst);

    let result = Control::request_recording_stop_across_builds(&directory.0);

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert!(!control.stopping());
}

#[test]
fn a_stop_across_builds_refuses_a_control_file_of_another_size() {
    // Goal: a file of another length is never mapped as a control file.
    // Method: grow a control file by a byte and ask across builds.
    let directory = Directory::new();
    drop(Control::create(&directory.0).unwrap());
    let mut bytes = std::fs::read(directory.0.join("recorder.control")).unwrap();
    bytes.push(0);
    private::atomic_write(&directory.0, "recorder.control", &bytes).unwrap();

    let result = Control::request_recording_stop_across_builds(&directory.0);

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn a_stop_across_builds_of_a_recording_without_a_control_file_finds_none() {
    // Goal: a recording with no recorder stays apart from a control file that fails the checks.
    // Method: ask across builds in a directory that holds no control file.
    let directory = Directory::new();

    let result = Control::request_recording_stop_across_builds(&directory.0);

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
}

#[test]
fn a_stop_across_builds_refuses_a_recording_that_needs_a_newer_writer() {
    // Goal: the app never stops a recording that a version newer than its own runs.
    // Method: raise the writer the recording's identity requires past this build's, then ask
    // across builds.
    let directory = Directory::new();
    let control = Control::create(&directory.0).unwrap();
    directory.with_writer(format::WRITER_PROTOCOL + 1);

    let result = Control::request_recording_stop_across_builds(&directory.0);

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Unsupported);
    assert!(!control.stopping());
}

#[test]
fn a_stop_across_builds_reaches_a_recording_that_needs_an_older_writer() {
    // Goal: the app stops the recorder an older build left, whose recording it replaces.
    // Method: lower the writer the recording's identity requires below this build's, then ask
    // across builds and read the stop.
    let directory = Directory::new();
    let control = Control::create(&directory.0).unwrap();
    directory.with_writer(format::WRITER_PROTOCOL - 1);

    Control::request_recording_stop_across_builds(&directory.0).unwrap();

    assert!(control.stopping());
}

#[test]
fn the_stop_and_its_boot_keep_their_words_while_the_magic_stands() {
    // Goal: the stop lands where an older version's recorder reads it, so moving one of its
    // words needs a new MAGIC.
    // Method: pin the MAGIC, ask for a stop across builds, and read the words from the file's
    // bytes at their fixed places.
    assert_eq!(
        MAGIC, 0x6664_6374_726c_0002,
        "Moving a word of the header needs a new MAGIC"
    );
    let directory = Directory::new();
    drop(Control::create(&directory.0).unwrap());

    Control::request_recording_stop_across_builds(&directory.0).unwrap();

    let bytes = std::fs::read(directory.0.join("recorder.control")).unwrap();
    let word =
        |index: usize| u64::from_ne_bytes(bytes[index * 8..(index + 1) * 8].try_into().unwrap());
    assert_eq!(word(6), super::super::BUILD);
    assert_ne!(word(5), 0);
    assert_eq!([word(7), word(8)], super::super::boot_identity().unwrap().0);
}
