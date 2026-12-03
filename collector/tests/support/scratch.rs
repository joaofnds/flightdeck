use std::path::PathBuf;

/// A new directory in the test process's directory, named for the test that made it and removed
/// when dropped.
pub struct Scratch {
    pub path: PathBuf,
}

/// The serial of the next directory a test of this process makes.
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Scratch {
    pub fn new(label: &str) -> Self {
        // A count, not the time, since tests that run at once can read one microsecond, the
        // finest macOS gives, and the directory is the test process's own.
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = scratch::directory().join(format!("collector-{label}-{serial}"));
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
