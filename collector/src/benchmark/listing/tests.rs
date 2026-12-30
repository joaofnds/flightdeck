use super::{hundredths_of, read, running};
use crate::clock::Timebase;
use crate::processes::{own_pid, read_usage};
use std::process::{Child, Command, Stdio};

/// A shell that spends CPU, says so and then sleeps until it is dropped.
struct Asleep(Child);

impl Asleep {
    fn start() -> Self {
        use std::io::Read;
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                "i=0; while [ $i -lt 30000 ]; do i=$((i+1)); done; echo; read _",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let said = child.stdout.as_mut().unwrap().read(&mut [0]).unwrap();
        assert_eq!(said, 1);
        Self(child)
    }

    fn pid(&self) -> i32 {
        i32::try_from(self.0.id()).unwrap()
    }
}

impl Drop for Asleep {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

#[test]
fn brackets_the_exact_cpu_of_a_child_it_can_also_read_directly() {
    // Goal: the rounded time and its margin hold the child's real CPU, and the worker is left out.
    // Method: in a process with no other child, start two, name one as the worker, and compare
    // the other with its own counters on both sides of the read.
    crate::tests::with_diagnostics(
        "benchmark::listing::tests::brackets_the_exact_cpu_of_a_child_it_can_also_read_directly",
        || {
            let timebase = Timebase::read().unwrap();
            let (worker, listing) = (Asleep::start(), Asleep::start());
            let exact = || {
                let usage = read_usage(timebase, listing.pid()).unwrap().unwrap();
                usage.user_ns + usage.system_ns
            };

            let before = exact();
            let reads = read(timebase, own_pid().unwrap(), worker.pid()).unwrap();
            let after = exact();

            assert_eq!(reads.len(), 1);
            assert_eq!(reads[0].pid, listing.pid());
            assert!(reads[0].start < reads[0].end);
            assert!(reads[0].cpu_min <= after, "{reads:?} {after}");
            assert!(before <= reads[0].cpu_max, "{reads:?} {before}");
            assert!(before > 10_000_000, "{before}");
        },
    );
}

#[test]
fn leaves_out_a_child_that_ended_and_was_not_reaped() {
    // Goal: the zero time of a zombie never becomes a bound.
    // Method: in a process with no other child, wait for one to end without reaping it.
    crate::tests::with_diagnostics(
        "benchmark::listing::tests::leaves_out_a_child_that_ended_and_was_not_reaped",
        || {
            use std::io::Read;
            let mut ended = Command::new("/usr/bin/true")
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let read_after_end = ended.stdout.as_mut().unwrap().read(&mut [0]).unwrap();
            assert_eq!(read_after_end, 0);

            let reads = read(Timebase::read().unwrap(), own_pid().unwrap(), 0).unwrap();

            ended.wait().unwrap();
            assert_eq!(reads, []);
        },
    );
}

#[test]
fn takes_the_row_of_a_sleeping_child() {
    assert_eq!(
        running("  42    7 S      0:00.39", 7).unwrap(),
        Some((42, 39))
    );
}

#[test]
fn takes_the_row_of_a_running_foreground_child() {
    assert_eq!(running("42 7 R+ 12:03.40", 7).unwrap(), Some((42, 72_340)));
}

#[test]
fn leaves_out_a_zombie() {
    assert_eq!(running("42 7 Z 0:00.00", 7).unwrap(), None);
}

#[test]
fn leaves_out_a_child_lost_while_it_was_read() {
    assert_eq!(running("42 7 ? 0:00.00", 7).unwrap(), None);
}

#[test]
fn leaves_out_a_process_another_parent_started() {
    assert_eq!(running("42 1 S 0:00.39", 7).unwrap(), None);
}

#[test]
fn refuses_a_row_with_another_column() {
    assert!(running("42 7 S 0:00.39 top", 7).is_err());
}

#[test]
fn refuses_a_time_with_sixty_seconds() {
    assert_eq!(hundredths_of("0:60.00"), None);
}

#[test]
fn refuses_a_time_without_hundredths() {
    assert_eq!(hundredths_of("1:02"), None);
}
