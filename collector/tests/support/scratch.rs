use std::path::PathBuf;

/// A new directory in the test process's directory, named for the test that made it and removed
/// when dropped.
pub struct Scratch {
    pub path: PathBuf,
}

impl Scratch {
    pub fn new(label: &str) -> Self {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let path = scratch::directory().join(format!(
            "collector-{label}-{}-{}",
            std::process::id(),
            since.as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self { path }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A failure to remove the directory while a failed test unwinds is reported, not
        // asserted, since a panic during the unwind would abort every test of the binary.
        let removed = std::fs::remove_dir_all(&self.path);
        if std::thread::panicking() {
            if let Err(error) = removed {
                eprintln!("{} stayed: {error}", self.path.display());
            }
            return;
        }
        removed.unwrap();
    }
}
