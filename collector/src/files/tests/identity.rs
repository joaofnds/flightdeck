use super::*;
use crate::files::{Image, Observation, Source};
use crate::programs::Parent;
use recording_files::lifecycle::AppendPosition;

#[test]
fn a_refused_minute_does_not_rename_the_process_at_exit() {
    // Goal: a queued exit keeps the program its image ran while unrelated slots turn over.
    // Method: keep only the listing across two rolls, then reuse a slot before draining.
    let mut dictionary = FilesDictionary::new();
    let spare = intern(&mut dictionary, b"temporary", None);
    let original = intern(&mut dictionary, b"original", None);
    let mut fill = fill();
    let id = creation(7, 1);
    let first = TickRead::default().live(process(42, 40), measured(id, original));
    second_of(&mut fill, &first, 1);
    let mut refused = TickRead::default();
    refused.listing.push(42);
    let mut observation = observed(
        42,
        ProcessIdentity::Unavailable {
            creation: Some(id),
            reason: IdentityUnavailable::Refused,
        },
    );
    observation.usage = UsageAvailability::Refused;
    refused.identities.push(observation);
    for tick in [2, 62] {
        let second = second_of(&mut fill, &refused, tick);
        dictionary.reclaim(&second, &fill);
    }

    let replacement = intern(&mut dictionary, b"replacement", None);
    let exit = TickRead::default().exit(42, id, usage(90, 0));
    let second = second_of(&mut fill, &exit, 63);

    assert_eq!(
        dictionary.program(second.events[0].program).executable_name,
        b"original"
    );
    assert_eq!(fill.exit_cpu()[0].program(), Ok(original));
    assert_eq!(fill.exit_cpu()[0].image.unwrap().last_tick, 1);
    assert_eq!(replacement, spare);
    let empty = second_of(&mut fill, &TickRead::default(), 64);
    dictionary.reclaim(&empty, &fill);
    assert_eq!(intern(&mut dictionary, b"next", None), original);
}

#[test]
fn an_unobserved_exec_cannot_inherit_the_previous_image() {
    // Goal: a verified lifetime can outlast the program the last sample named.
    // Method: observe one version live, then see the next only at exit.
    let mut fill = fill();
    let first = TickRead::default().live(process(42, 40), measured(creation(7, 1), 2));
    second_of(&mut fill, &first, 1);
    let exit = TickRead::default().exit(42, creation(7, 2), usage(90, 0));

    let second = second_of(&mut fill, &exit, 2);

    assert_eq!(second.events[0].program, PROGRAM_UNREAD);
    assert_eq!(second.processes[0].program, PROGRAM_UNREAD);
    assert_eq!(user_time(&second.processes[0]), Ok(50));
    assert!(fill.exit_cpu()[0].program().is_err());
}

#[test]
fn a_replacement_start_cannot_date_the_watched_process() {
    // Goal: stale watch notices cannot attach the replacement's start or its gauges.
    // Method: read the new PID owner after a notice for its predecessor.
    let mut fill = fill();
    let mut read = TickRead::default().exit(42, creation(8, 1), usage(90, 700));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.watched_unique_id = Some(7);

    let second = second_of(&mut fill, &read, 2);

    assert_eq!(second.events[0].identity.start_awake_ns, 0);
    assert!(
        !second.processes[0]
            .usage
            .has(recording_files::second::FOOTPRINT_BYTES)
    );
}

fn inspect(fill: &mut SecondFill, read: &TickRead, boot: u128, tick: u64) -> Vec<Observation> {
    inspect_after(fill, read, boot, tick, |_, _| {})
}

/// The evidence of `read` at tick `tick`, after `located` has seen the located second, as a
/// new part reclaims the dictionary there.
fn inspect_after(
    fill: &mut SecondFill,
    read: &TickRead,
    boot: u128,
    tick: u64,
    located: impl FnOnce(&Second, &SecondFill),
) -> Vec<Observation> {
    let mut second = second_of(fill, read, tick);
    second.tick.tick = tick;
    second.tick.awake_ns = 1_000_000_000;
    fill.locate(AppendPosition {
        boot,
        run: [3; 16],
        part: Some(5),
        tick,
    });
    located(&second, fill);
    let parent = Parent {
        unique_id: 99.try_into().unwrap(),
        original_pid_version: 6,
    };
    let parents = vec![Some(parent); read.identities.len()];
    fill.evidence(&second, &read.identities, &parents, &read.event_identities)
        .collect()
}

#[test]
fn the_name_interval_starts_at_recovery_and_ends_at_exec() {
    // Goal: a later name never backfills an unread sample, even across a reboot.
    // Method: retry at tick two, measure again, exec, then repeat the IDs on another boot.
    let mut run = fill();
    let id = creation(7, 1);
    let initial = TickRead::default().live(
        process(42, 0),
        ProcessIdentity::Unavailable {
            creation: Some(id),
            reason: IdentityUnavailable::Refused,
        },
    );
    let named = TickRead::default().live(process(42, 300), measured(id, 2));
    let after = TickRead::default().live(process(42, 500), measured(creation(7, 2), 3));

    let first = inspect(&mut run, &initial, 11, 1)[0];
    let recovered = inspect(&mut run, &named, 11, 2)[0];
    let repeated = inspect(&mut run, &named, 11, 3)[0];
    let changed = inspect(&mut run, &after, 11, 4)[0];
    let reboot = inspect(&mut fill(), &after, 12, 4)[0];

    assert_eq!(first.source, Source::Sweep(0));
    assert_eq!(first.image, None);
    assert_eq!(first.parent.unwrap().unique_id.get(), 99);
    assert_eq!(first.lifetime, changed.lifetime);
    assert_eq!(first.lifetime.unwrap().start_awake_ns, Some(0));
    assert_ne!(changed.lifetime, reboot.lifetime);
    assert_eq!(recovered.image.unwrap().first_tick, 2);
    assert_eq!(
        repeated.image,
        Some(Image {
            pid_version: 1,
            program: 2,
            first_tick: 2,
            last_tick: 3,
        })
    );
    assert_eq!(
        changed.image,
        Some(Image {
            pid_version: 2,
            program: 3,
            first_tick: 4,
            last_tick: 4,
        })
    );
}

#[test]
fn numbered_notices_keep_occurrence_separate_from_observation() {
    // Goal: same-tick notices are individually addressable and retain native timing.
    // Method: an exec and exit between sweeps share one later observation clock.
    let id = creation(7, 2);
    let read = TickRead::default()
        .exec(42, measured(id, 2))
        .exit(42, id, usage(90, 17));

    let items = inspect(&mut fill(), &read, 11, 9);

    assert_eq!(items.len(), 2);
    assert_eq!(items[0].source, Source::Exec(1));
    assert_eq!(items[0].lifetime.unwrap().start_awake_ns, None);
    assert_eq!(items[1].source, Source::Exit(2));
    assert_eq!(items[1].position, items[0].position);
    assert_eq!(items[1].lifetime.unwrap().start_awake_ns, Some(17));
    assert_eq!(items[1].exit_awake_ns, Some(900_000_000));
    assert_eq!(items[1].observed.awake_ns, 1_000_000_000);
}

#[test]
fn a_watch_alone_identifies_the_exit_in_the_current_tick() {
    // Goal: inspection keeps a reaped child's lifetime without borrowing its earlier image.
    // Method: observe the start, then lose the closing creation read around a numeric result.
    let id = creation(7, 2);
    let mut read = TickRead::default()
        .start(42, measured(id, 3))
        .exit(42, id, usage(90, 17));
    let EventCreation::Exit(source) = &mut read.event_identities[1].creation else {
        unreachable!();
    };
    source.creation = Err(IdentityUnavailable::Gone);

    let items = inspect(&mut fill(), &read, 11, 9);

    assert_eq!(items[0].lifetime.unwrap().unique_id.get(), 7);
    assert_eq!(items[1].lifetime, items[0].lifetime);
    assert_eq!(items[1].version, None);
    assert_eq!(items[1].image, None);
    assert_eq!(items[1].parent, None);
    assert_eq!(items[1].exit_awake_ns, None);
}

#[test]
fn zero_creations_share_neither_a_baseline_nor_a_row() {
    // Goal: the reserved creation number never witnesses an identity.
    // Method: repeat a measured PID with unique ID zero, then drain a notice for that PID.
    let mut run = fill();
    let unknown = creation(0, 1);
    let before = TickRead::default().live(process(42, 40), measured(unknown, 2));
    let after = TickRead::default()
        .live(process(42, 70), measured(unknown, 2))
        .exit(42, unknown, usage(90, 0));

    second_of(&mut run, &before, 1);
    let second = second_of(&mut run, &after, 2);

    assert_eq!(second.processes.len(), 2);
    assert_eq!(second.processes[0].program, PROGRAM_UNREAD);
    assert_eq!(
        user_time(&second.processes[0]),
        Err(Some(Absence::NoBaseline))
    );
    let items = inspect(&mut fill(), &after, 11, 2);
    assert!(items.iter().all(|item| item.lifetime.is_none()));
}

#[test]
fn disagreeing_starts_rule_out_a_name_even_when_the_version_matches() {
    // Goal: a conflicting process start prevents reusing both a rate and a name.
    // Method: a final read disagrees with a live sample under the same kernel ID.
    let mut run = fill();
    let id = creation(7, 1);
    let read = TickRead::default()
        .live(process(42, 70), measured(id, 2))
        .exit(42, id, usage(90, 17));

    let second = second_of(&mut run, &read, 2);

    assert_eq!(second.events[0].program, PROGRAM_UNREAD);
    assert_eq!(
        run.exit_cpu()[0].program(),
        Err(ProgramUnavailable::Changed)
    );
    assert!(user_time(&second.processes[1]).is_err());
}

#[test]
fn an_exit_keeps_the_whole_observed_interval() {
    // Goal: a final read cannot shrink the last measured program interval.
    // Method: run two consecutive sweeps of the image, then drain a later exit.
    let mut run = fill();
    let id = creation(7, 1);
    let named = TickRead::default().live(process(42, 300), measured(id, 2));
    inspect(&mut run, &named, 11, 2);
    let prior = inspect(&mut run, &named, 11, 3)[0];
    let ended = TickRead::default().exit(42, id, usage(350, 0));

    let exit = inspect(&mut run, &ended, 11, 4)[0];

    assert_eq!(exit.image, prior.image);

    let mut run = fill();
    inspect(&mut run, &named, 11, 2);
    let same_tick = named.exit(42, id, usage(350, 0));
    let items = inspect(&mut run, &same_tick, 11, 3);
    assert_eq!(items[0].image, prior.image);
    assert_eq!(items[1].image, prior.image);
}

#[test]
fn a_refused_usage_read_does_not_discard_a_known_name_on_the_next_tick() {
    // Goal: preserve program evidence even when no numeric baseline was available.
    // Method: read the name alone, then recover usage at exit in the next tick.
    let mut run = fill();
    let id = creation(7, 1);
    let mut named = TickRead::default();
    let mut name = observed(42, measured(id, 2));
    name.usage = UsageAvailability::Refused;
    named.identities.push(name);
    named.listing.push(42);
    let prior = inspect(&mut run, &named, 11, 2)[0];
    let ended = TickRead::default().exit(42, id, usage(350, 0));

    let exit = inspect(&mut run, &ended, 11, 3)[0];

    assert_eq!(exit.image, prior.image);
    assert_eq!(exit.image.unwrap().program, 2);
}

#[test]
fn the_previous_name_survives_only_while_start_evidence_agrees() {
    // Goal: a refused path cannot erase a measured name or carry it across a start change.
    // Method: change only the start on a numeric sweep and the following exit.
    for start in [0, 17] {
        let mut run = fill();
        let id = creation(7, 1);
        let first = TickRead::default()
            .live(process(42, 40), measured(id, 2))
            .exec(42, measured(id, 2));
        let mut numeric = process(42, 70);
        numeric.usage.awake_ns_at_start = start;
        let later = TickRead::default().live(
            numeric,
            ProcessIdentity::Unavailable {
                creation: Some(id),
                reason: IdentityUnavailable::Refused,
            },
        );
        second_of(&mut run, &first, 1);
        second_of(&mut run, &later, 2);

        let ended = TickRead::default().exit(42, id, usage(90, start));
        let second = second_of(&mut run, &ended, 3);

        assert_eq!(
            second.events[0].program,
            if start == 0 { 2 } else { PROGRAM_UNREAD }
        );
    }
}

#[test]
fn a_recovered_name_needs_a_named_baseline_for_the_app_change() {
    // Goal: withhold the uncertain change and attribute the next 300 ms to the App.
    // Method: fail a lookup once, then observe the same version twice with a name.
    let mut run = fill();
    let id = creation(7, 1);
    let first = TickRead::default().live(
        process(42, 0),
        ProcessIdentity::Unavailable {
            creation: Some(id),
            reason: IdentityUnavailable::Refused,
        },
    );
    let named = |total| TickRead::default().live(process(42, total), measured(id, 2));

    second_of(&mut run, &first, 1);
    let recovered = second_of(&mut run, &named(300_000_000), 2);
    let next = second_of(&mut run, &named(600_000_000), 3);

    assert_eq!(recovered.processes[0].program, 2);
    assert_eq!(
        recovered.processes[0].attribution,
        Attribution::WithheldAcrossExec
    );
    assert_eq!(next.processes[0].attribution, Attribution::App);
    assert_eq!(user_time(&next.processes[0]), Ok(300_000_000));
}

#[test]
fn the_displaced_start_is_checked_before_using_the_queued_exec() {
    // Goal: a new PID owner cannot hide a conflict between the prior sample and an exit.
    // Method: the exit matches the queued exec's version but reports another start.
    let mut run = fill();
    let first = TickRead::default().live(process(42, 40), measured(creation(7, 1), 2));
    second_of(&mut run, &first, 1);
    let ended = creation(7, 2);
    let later = TickRead::default()
        .live(process(42, 10), measured(creation(8, 1), 4))
        .exec(42, measured(ended, 3))
        .exit(42, ended, usage(90, 17));

    let second = second_of(&mut run, &later, 2);

    assert_eq!(second.events[1].program, PROGRAM_UNREAD);
    assert_eq!(run.exit_cpu()[0].image, Err(ProgramUnavailable::Changed));
}

#[test]
fn an_older_notice_cannot_erase_the_newer_sweep() {
    // Goal: a queued exec may predate the sweep that drains it.
    // Method: measure the next image or another PID owner in the sweep, then exit it.
    for current in [creation(7, 2), creation(8, 1)] {
        let mut run = fill();
        let read = TickRead::default()
            .live(process(42, 20), measured(current, 3))
            .exec(42, measured(creation(7, 1), 2));
        let sample = inspect(&mut run, &read, 11, 1)[0];
        let ended = TickRead::default().exit(42, current, usage(90, 0));

        let exit = inspect(&mut run, &ended, 11, 2)[0];

        assert_eq!(exit.image, sample.image);
    }
}

/// What a tick takes after the sweep read its pids.
type Later = fn(TickRead) -> TickRead;

#[test]
fn a_notice_after_the_pids_chunk_names_the_process_that_exits_next_tick() {
    // Goal: a program read after the sweep read its pid is newer than the sweep's, so an exec
    // or a new owner of the pid between two chunks keeps its name until it exits.
    // Method: sweep one image, then take an exec, or an exit and a replacement's start, after
    // the pid's chunk, and exit the newer process in the next tick.
    let cases: [(Later, ProcessCreation); 2] = [
        (
            |read| read.exec(42, measured(creation(7, 2), 3)),
            creation(7, 2),
        ),
        (
            |read| {
                read.exit(42, creation(7, 1), usage(30, 0))
                    .start(42, measured(creation(8, 1), 3))
            },
            creation(8, 1),
        ),
    ];
    for (later, ended) in cases {
        let mut run = fill();
        let swept = TickRead::default()
            .live(process(42, 20), measured(creation(7, 1), 2))
            .swept(42);
        second_of(&mut run, &later(swept), 1);
        let exit = TickRead::default().exit(42, ended, usage(90, 0));

        second_of(&mut run, &exit, 2);

        assert_eq!(run.exit_cpu()[0].program(), Ok(3));
    }
}

#[test]
fn a_notice_after_a_path_only_sweep_names_the_process_that_exits_next_tick() {
    // Goal: a name the sweep read without counters gives way to a later exec as a full read
    // does.
    // Method: name both programs in a tick of other pids and reclaim, so only this tick's
    // references hold them, then sweep one pid's name with its usage refused, take an exec
    // after its chunk, reclaim as a new part does, read the sweep's evidence, and exit the new
    // image in the next tick.
    let mut dictionary = FilesDictionary::new();
    let swept = intern(&mut dictionary, b"swept", None);
    let exec = intern(&mut dictionary, b"exec", None);
    let mut run = fill();
    let earlier = TickRead::default()
        .live(process(41, 20), measured(creation(5, 1), swept))
        .live(process(43, 20), measured(creation(6, 1), exec));
    let second = second_of(&mut run, &earlier, 0);
    dictionary.reclaim(&second, &run);
    let mut read = TickRead::default();
    let mut name = observed(42, measured(creation(7, 1), swept));
    name.usage = UsageAvailability::Refused;
    read.identities.push(name);
    read.listing.push(42);
    let read = read.swept(42).exec(42, measured(creation(7, 2), exec));
    let sample = inspect_after(&mut run, &read, 11, 1, |second, run| {
        dictionary.reclaim(second, run);
    })[0];
    let exit = TickRead::default().exit(42, creation(7, 2), usage(90, 0));

    second_of(&mut run, &exit, 2);

    let image = sample.image.unwrap();
    assert_eq!(image.program, swept);
    assert_eq!(dictionary.program(image.program).executable_name, b"swept");
    assert_eq!(run.exit_cpu()[0].program(), Ok(exec));
}

#[test]
fn a_later_exec_keeps_the_whole_interval_of_the_swept_image() {
    // Goal: an exec read after the sweep names the next image without cutting the interval
    // the sweep measured for the image it read.
    // Method: sweep one image in two ticks, take an exec after its chunk in the second, then
    // exit the new image in the third.
    let mut run = fill();
    let first = TickRead::default().live(process(42, 20), measured(creation(7, 1), 2));
    let later = TickRead::default()
        .live(process(42, 30), measured(creation(7, 1), 2))
        .swept(42)
        .exec(42, measured(creation(7, 2), 3));
    inspect(&mut run, &first, 11, 1);
    let sample = inspect(&mut run, &later, 11, 2)[0];
    let exit = TickRead::default().exit(42, creation(7, 2), usage(90, 0));

    second_of(&mut run, &exit, 3);

    assert_eq!(
        sample.image,
        Some(Image {
            pid_version: 1,
            program: 2,
            first_tick: 1,
            last_tick: 2,
        })
    );
    assert_eq!(run.exit_cpu()[0].program(), Ok(3));
}

#[test]
fn a_notice_before_the_pids_chunk_keeps_the_sweep() {
    // Goal: only the chunk that holds a pid dates its sweep, so a notice taken after an earlier
    // chunk still predates the sweep's read of the pid.
    // Method: end a chunk below pid 42, take an older exec, end the chunk holding 42, and exit
    // the swept image in the next tick.
    let mut run = fill();
    let read = TickRead::default()
        .live(process(42, 20), measured(creation(7, 2), 3))
        .swept(41)
        .exec(42, measured(creation(7, 1), 2))
        .swept(50);
    second_of(&mut run, &read, 1);
    let exit = TickRead::default().exit(42, creation(7, 2), usage(90, 0));

    second_of(&mut run, &exit, 2);

    assert_eq!(run.exit_cpu()[0].program(), Ok(3));
}

#[test]
fn an_unnamed_notice_after_the_sweep_gives_its_image_no_older_name() {
    // Goal: a later exec whose name failed leaves its image unnamed rather than named as the
    // swept image.
    // Method: sweep one image, take an exec with its name refused after its chunk, and exit the
    // new image in the next tick.
    let mut run = fill();
    let refused = ProcessIdentity::Unavailable {
        creation: Some(creation(7, 2)),
        reason: IdentityUnavailable::Refused,
    };
    let read = TickRead::default()
        .live(process(42, 20), measured(creation(7, 1), 2))
        .swept(42)
        .exec(42, refused);
    second_of(&mut run, &read, 1);
    let exit = TickRead::default().exit(42, creation(7, 2), usage(90, 0));

    second_of(&mut run, &exit, 2);

    assert!(run.exit_cpu()[0].program().is_err());
}

#[test]
fn an_exit_after_a_later_exec_in_the_same_tick_names_the_new_image() {
    // Goal: a process that execs and exits between two chunks is named by its exec.
    // Method: sweep one image, take an exec and the new image's exit after its chunk.
    let mut run = fill();
    let read = TickRead::default()
        .live(process(42, 20), measured(creation(7, 1), 2))
        .swept(42)
        .exec(42, measured(creation(7, 2), 3))
        .exit(42, creation(7, 2), usage(90, 0));

    second_of(&mut run, &read, 1);

    assert_eq!(run.exit_cpu()[0].program(), Ok(3));
}

#[test]
fn a_replacement_does_not_consume_the_previous_owners_name() {
    // Goal: preserve the old image across a failed path even if the next sweep reuses the PID.
    // Method: after a refused name, see the replacement and the old exit in one tick.
    let mut run = fill();
    let old = creation(7, 1);
    let first = TickRead::default().live(process(42, 20), measured(old, 2));
    let refused = TickRead::default().live(
        process(42, 30),
        ProcessIdentity::Unavailable {
            creation: Some(old),
            reason: IdentityUnavailable::Refused,
        },
    );
    let prior = inspect(&mut run, &first, 11, 1)[0];
    inspect(&mut run, &refused, 11, 2);
    let next = TickRead::default()
        .live(process(42, 10), measured(creation(8, 1), 3))
        .exit(42, old, usage(90, 0));

    let items = inspect(&mut run, &next, 11, 3);

    assert_eq!(items[1].image, prior.image);
    assert_eq!(items[0].image.unwrap().program, 3);
}

#[test]
fn a_path_only_replacement_survives_the_next_numeric_read() {
    // Goal: stale counters cannot invalidate a newer process's name.
    // Method: replace one PID, read its new program and counters on different ticks.
    let mut run = fill();
    let prior = TickRead::default().live(process(42, 20), measured(creation(7, 1), 2));
    let id = creation(8, 1);
    let mut named = TickRead::default();
    let mut name = observed(42, measured(id, 3));
    name.usage = UsageAvailability::Refused;
    named.identities.push(name);
    named.listing.push(42);
    let numeric = TickRead::default().live(
        process(42, 10),
        ProcessIdentity::Unavailable {
            creation: Some(id),
            reason: IdentityUnavailable::Refused,
        },
    );
    inspect(&mut run, &prior, 11, 1);
    let sample = inspect(&mut run, &named, 11, 2)[0];
    inspect(&mut run, &numeric, 11, 3);
    let ended = TickRead::default().exit(42, id, usage(90, 0));

    let exit = inspect(&mut run, &ended, 11, 4)[0];

    assert_eq!(exit.image, sample.image);
}

#[test]
fn an_unverified_sweep_cannot_detach_a_name_from_its_start_guard() {
    // Goal: a PID alone cannot carry an old name after its start evidence was displaced.
    // Method: lose creation on a numeric sweep, then drain an exit with a conflicting start.
    let mut run = fill();
    let id = creation(7, 1);
    let first = TickRead::default().live(process(42, 40), measured(id, 2));
    let unknown = TickRead::default().live(
        process(42, 60),
        ProcessIdentity::Unavailable {
            creation: None,
            reason: IdentityUnavailable::Refused,
        },
    );
    second_of(&mut run, &first, 1);
    second_of(&mut run, &unknown, 2);

    let ended = TickRead::default().exit(42, id, usage(90, 17));
    let second = second_of(&mut run, &ended, 3);

    assert_eq!(second.events[0].program, PROGRAM_UNREAD);
}

/// A tick that sweeps pid 42's name as `identity` with its usage refused.
fn path_only(identity: ProcessIdentity) -> TickRead {
    let mut read = TickRead::default();
    let mut name = observed(42, identity);
    name.usage = UsageAvailability::Refused;
    read.identities.push(name);
    read.listing.push(42);
    read
}

#[test]
fn a_path_only_sweep_and_its_exit_in_one_tick_give_one_interval() {
    // Goal: an exit drained in the tick whose sweep read the name without counters dates the
    // image as the sweep's evidence does, from the tick it was first named.
    // Method: name one image in a full read, then sweep its name with usage refused and drain
    // its exit in the next tick.
    let mut run = fill();
    let named = measured(creation(7, 1), 2);
    let first = TickRead::default().live(process(42, 20), named);
    let later = path_only(named).exit(42, creation(7, 1), usage(90, 0));
    inspect(&mut run, &first, 11, 1);

    let items = inspect(&mut run, &later, 11, 2);

    let interval = Some(Image {
        pid_version: 1,
        program: 2,
        first_tick: 1,
        last_tick: 2,
    });
    assert_eq!(items[0].image, interval);
    assert_eq!(items[1].image, interval);
}

#[test]
fn a_later_exec_and_exit_keep_the_interval_of_a_path_only_sweep() {
    // Goal: an exec read after a sweep that read the name without counters, and the exit of
    // the new image, leave the swept image's interval whole.
    // Method: name one image in a full read, then sweep its name with usage refused, take an
    // exec after its chunk and the new image's exit in the next tick.
    let mut run = fill();
    let named = measured(creation(7, 1), 2);
    let first = TickRead::default().live(process(42, 20), named);
    let later = path_only(named)
        .swept(42)
        .exec(42, measured(creation(7, 2), 3))
        .exit(42, creation(7, 2), usage(90, 0));
    inspect(&mut run, &first, 11, 1);

    let items = inspect(&mut run, &later, 11, 2);

    assert_eq!(
        items[0].image,
        Some(Image {
            pid_version: 1,
            program: 2,
            first_tick: 1,
            last_tick: 2,
        })
    );
    assert_eq!(run.exit_cpu()[0].program(), Ok(3));
}
