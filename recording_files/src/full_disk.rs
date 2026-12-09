//! A small disk image that a test attaches and fills, so a write meets the real `ENOSPC` of a
//! full disk rather than one a double makes up. The tests of every layer that meets a full disk
//! use it: the appender here, the collector's process, and the app over that process.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a drop goes on asking for the image to detach, since a process killed a moment ago
/// may still hold a file on it.
const DETACH_LIMIT: Duration = Duration::from_secs(30);
const DETACH_INTERVAL: Duration = Duration::from_millis(200);
/// The sizes `fill` writes, each down to a byte, so no room a smaller write could take is left.
const FILL_CHUNK_BYTES: [usize; 4] = [65_536, 4_096, 512, 1];
/// The writes of each size, a bound far above what any image `attached` makes takes.
const FILL_CHUNKS_MAX: usize = 1 << 20;

/// An HFS+ disk image of `size_mebibytes`, attached at `mount` under a directory of its own.
/// Dropping it detaches the image and removes the directory, and a failure to do either fails
/// the test. A drop while a failed test unwinds reports such a failure instead, so the test's
/// own failure is the one that shows, and leaves the directory where the image stays attached,
/// since removing it would reach into the mounted disk.
pub struct Disk {
    directory: PathBuf,
    mount: PathBuf,
    /// The image's whole disk, which still names it once the volume has unmounted.
    device: String,
}

impl Disk {
    /// Attaches a new image named for `label` in the test process's directory. An image that
    /// cannot be made or attached leaves no directory behind.
    pub fn attached(label: &str, size_mebibytes: u32) -> io::Result<Self> {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let directory = scratch::directory().join(format!(
            "fd-full-disk-{label}-{}-{}",
            std::process::id(),
            since.as_nanos()
        ));
        std::fs::create_dir(&directory)?;
        match attached_device(&directory, size_mebibytes) {
            Ok(device) => Ok(Self {
                mount: directory.join("mount"),
                directory,
                device,
            }),
            Err(error) => {
                std::fs::remove_dir_all(&directory)?;
                Err(error)
            }
        }
    }

    /// Where the image is mounted.
    #[must_use]
    pub fn mount(&self) -> &Path {
        &self.mount
    }

    /// Whether the image detached within `DETACH_LIMIT`.
    fn drop_detached(&self) -> bool {
        let asked = Instant::now();
        loop {
            let detached = Command::new("hdiutil")
                .args(["detach", "-quiet", "-force", &self.device])
                .status()
                .is_ok_and(|status| status.success());
            if detached || asked.elapsed() >= DETACH_LIMIT {
                return detached;
            }
            std::thread::sleep(DETACH_INTERVAL);
        }
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let detached = self.drop_detached();
        if std::thread::panicking() {
            if !detached {
                eprintln!("the disk image at {} stayed attached", self.mount.display());
                return;
            }
            if let Err(error) = std::fs::remove_dir_all(&self.directory) {
                eprintln!("{} stayed: {error}", self.directory.display());
            }
            return;
        }
        assert!(
            detached,
            "the disk image at {} stayed attached",
            self.mount.display()
        );
        let removed = std::fs::remove_dir_all(&self.directory);
        assert!(removed.is_ok(), "{}: {removed:?}", self.directory.display());
    }
}

/// Makes an image of `size_mebibytes` in `directory`, attaches it at `mount` there, and gives
/// the whole disk it attached as.
fn attached_device(directory: &Path, size_mebibytes: u32) -> io::Result<String> {
    let image = directory.join("disk.dmg");
    let size = format!("{size_mebibytes}m");
    let created = Command::new("hdiutil")
        .args([
            "create", "-quiet", "-size", &size, "-fs", "HFS+", "-layout", "NONE",
        ])
        .args(["-volname", "fdfull"])
        .arg(&image)
        .output()?;
    attached_ran(&created, "hdiutil create")?;
    let attached = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-noautoopen", "-mountpoint"])
        .arg(directory.join("mount"))
        .arg(&image)
        .output()?;
    attached_ran(&attached, "hdiutil attach")?;
    let listed = String::from_utf8_lossy(&attached.stdout);
    match listed.split_whitespace().next() {
        Some(device) if device.starts_with("/dev/disk") => Ok(device.to_owned()),
        _ => Err(io::Error::other(format!(
            "hdiutil attach named no disk: {listed}"
        ))),
    }
}

/// An error naming `command` where its run in `output` failed.
fn attached_ran(output: &std::process::Output, command: &str) -> io::Result<()> {
    if output.status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{command}: {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    )))
}

/// Writes zeros to a new file at `path` until the disk refuses more, so the disk is full.
pub fn fill(path: &Path) -> io::Result<()> {
    let mut file = File::create(path)?;
    for size in FILL_CHUNK_BYTES {
        let chunk = vec![0_u8; size];
        for _chunk in 0..FILL_CHUNKS_MAX {
            match file.write_all(&chunk) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::StorageFull => break,
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

/// Empties and removes the filler `fill` wrote at `path`, so its room is free at once. A removal
/// alone frees nothing while another process, such as one indexing the volume, holds the file
/// open, and emptying it frees its blocks whoever holds it.
pub fn free(path: &Path) -> io::Result<()> {
    File::options().write(true).open(path)?.set_len(0)?;
    std::fs::remove_file(path)
}
