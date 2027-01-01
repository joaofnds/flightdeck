use std::cell::Cell;
use std::ffi::OsString;
use std::io::{self, Read};
use std::time::{Duration, Instant};

use super::watch;

/// The pipe of an app that ends once it has run `lasts`, which is when a read of it returns.
struct Life<'clock> {
    clock: &'clock Cell<Instant>,
    lasts: Duration,
}

impl Read for Life<'_> {
    fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
        self.clock.set(self.clock.get() + self.lasts);
        Ok(0)
    }
}

/// What the watcher of an app that ran `lasts` runs once the app is gone, started with `words`.
fn watched(lasts: Duration, words: &[&str]) -> io::Result<Option<Vec<OsString>>> {
    let clock = Cell::new(Instant::now());
    let mut life = Life {
        clock: &clock,
        lasts,
    };
    let words = words.iter().map(OsString::from);

    let open = watch(words, &mut life, || clock.get())?;

    Ok(open.map(|open| {
        let program = std::iter::once(open.get_program());
        program.chain(open.get_args()).map(OsString::from).collect()
    }))
}

#[test]
fn an_app_that_ran_ten_seconds_comes_back_through_launch_services() {
    // Goal: the app that comes back is one Launch Services starts, so macOS lists it as it
    // lists the app the user opened, and a new one, since macOS may still list the one that
    // crashed.
    // Method: end the pipe of an app that ran ten seconds and read what its watcher runs.
    let words = ["/Applications/Flightdeck.app", "--files", "/f", "--closed"];

    let open = watched(Duration::from_secs(10), &words).unwrap();

    let expected = [
        "/usr/bin/open",
        "-n",
        "-g",
        "/Applications/Flightdeck.app",
        "--args",
        "--files",
        "/f",
        "--closed",
    ];
    assert_eq!(open, Some(expected.map(OsString::from).to_vec()));
}

#[test]
fn an_app_that_ended_at_its_start_does_not_come_back() {
    // Goal: an app that crashes as it starts would crash again, so it stays down and never
    // loops.
    // Method: end the pipe of an app a millisecond short of ten seconds old.
    let words = ["/Applications/Flightdeck.app", "--closed"];

    let open = watched(Duration::from_millis(9_999), &words).unwrap();

    assert_eq!(open, None);
}

#[test]
fn a_watcher_told_no_bundle_is_refused() {
    // Goal: a watcher that could open nothing says so as it starts, not once its app is gone.
    // Method: start one with no words.
    let refused = watched(Duration::from_secs(10), &[]).unwrap_err();

    assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
}
