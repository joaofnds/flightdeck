use std::path::Path;
use std::time::{Duration, Instant};

use super::{Build, BuildRequest, ChildBuild};
use crate::allocator_count::allocator_calls_in;
use crate::names::Name;
use crate::period::{Period, PeriodName};

#[test]
fn a_build_asked_after_and_ended_allocates_nothing() {
    // Goal: the recording process allocates nothing once it has started (docs/coding-style.md,
    // Memory), and it starts a builder every hour and asks after it at every pass.
    // Method: count the allocations of a build by a program that exits 1, asked after until it has
    // ended, and of one by a program that writes without end, which is ended.
    let deadline = Duration::from_secs(60);
    let [mut failing, mut endless] = ["/usr/bin/false", "/usr/bin/yes"]
        .map(|program| ChildBuild::new(Path::new(program), 1, 2_000, deadline).unwrap());
    let (date, output) = (Name::text("2026-12-01"), Name::text(".10Z-7.hour.tmp"));
    let inputs = [Name::text("10-00Z.minute"); 60];
    let request = BuildRequest {
        period: Period::Hour,
        name: PeriodName {
            start: 10,
            stamp: 7,
        },
        date: &date,
        inputs: &inputs,
        inputs_past_bound: 0,
        output: &output,
    };
    let recording = Path::new("/private/tmp/recording");

    let mut ended = None;
    let calls = allocator_calls_in(|| {
        let started = Instant::now();
        assert!(failing.build(recording, &request).unwrap().is_none());
        while ended.is_none() && started.elapsed() < deadline {
            std::thread::sleep(Duration::from_millis(1));
            ended = failing.ended();
        }
        assert!(endless.build(recording, &request).unwrap().is_none());
        assert!(endless.ended().is_none());
        endless.cancel();
    });

    assert!(ended.unwrap().is_err());
    assert_eq!(calls, 0);
}
