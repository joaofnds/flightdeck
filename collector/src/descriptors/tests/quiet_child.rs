//! A child that makes no system call between two orders, with a file under one number.

use super::child::spawn_with_streams_only;
use crate::descriptors::calls;
use crate::test_process::OwnedChild;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const ATTEMPTS: usize = 1_000;
const PAUSE: Duration = Duration::from_millis(10);

pub(super) struct QuietChild {
    process: OwnedChild,
    root: PathBuf,
}

impl QuietChild {
    /// The number of its standard output, which is the file.
    pub(super) const NUMBER: i32 = 1;

    /// Starts in `root` and returns once the child waits in a read.
    pub(super) fn new(root: &Path) -> Self {
        let first = std::fs::File::create_new(root.join("first")).unwrap();
        let process = spawn_with_streams_only(
            Command::new("/bin/sh")
                .args([
                    "-c",
                    "read order; exec 1>replacement; : >replaced; read order; true",
                ])
                .current_dir(root)
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::from(first))
                .stderr(Stdio::null()),
        );
        let child = Self {
            process,
            root: root.to_owned(),
        };
        child.settle();
        child
    }

    pub(super) fn child(&mut self) -> &mut Child {
        &mut self.process.child
    }

    /// Another process renames the file while the child sleeps.
    pub(super) fn rename_from_outside(&self) {
        std::fs::rename(self.root.join("first"), self.root.join("renamed")).unwrap();
    }

    /// The child puts another file under the same number, then waits again.
    pub(super) fn replace(&mut self) {
        self.order();
        for _attempt in 0..ATTEMPTS {
            if self.root.join("replaced").exists() {
                self.settle();
                return;
            }
            std::thread::sleep(PAUSE);
        }
        panic!("the child never replaced its file");
    }

    pub(super) fn finish(&mut self) {
        drop(self.process.child.stdin.take());
        assert!(self.process.wait(Duration::from_secs(5)).success());
    }

    fn order(&mut self) {
        let input = self.process.child.stdin.as_mut().unwrap();
        input.write_all(b"\n").unwrap();
    }

    fn settle(&self) {
        let pid = i32::try_from(self.process.child.id()).unwrap();
        for _attempt in 0..ATTEMPTS {
            let count = calls::read(pid).unwrap();
            std::thread::sleep(PAUSE);
            if calls::read(pid) == Ok(count) {
                return;
            }
        }
        panic!("the child never came to rest");
    }
}
