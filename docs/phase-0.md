# Flightdeck incident baseline

**Keep the architecture. Hold the switch to files.** Sixteen short jobs used 717.848 ms of CPU. The collector obtained verified final counters for all of them. The recording kept their identities and lost the totals. A range ranking then showed zero CPU. Two other experiments isolated failures in grouping and summary coverage. Each has a narrower repair than replacing the recorder, storage engine or desktop.

This completes [phase 0](implementation-plan.md#phase-0-baseline). [R7](implementation-plan.md#switch-decision) is now required before the switch. The opt-in files path still fails preflight. No default, file format, collection policy, chart or installation changed.

## Short jobs

The parent ran eight pairs twice, exchanging the executable names. Each child lived about 470 ms, hashed 4 MiB 48 times starting about 310 ms after entry, and wrote 65,536 bytes. Launch targets were 90 and 810 ms after each sweep. The first experiment delayed waiting until 740 ms after launch. The second started waiting immediately. A separate control used the ordinary collector.

CPU times below are totals in milliseconds. Each row contains 16 children. The final runs added child-reported creation IDs and live samples to the initial exit-only probe. The preliminary 909.133 ms between sweeps and the final 717.848 ms both yielded no measured changes. The parent measured user plus system CPU with `wait4`. Final counters came from the collector before conversion. A total over verified exits covers only the indicated subset. A dash means no measured change or no probe.

| Reap policy and observed sweeps | Parent | Verified exits | CPU at those exits | Usable changes | CPU in changes | Recorded write deltas |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Delayed, between sweeps | 717.848 | 16 | 714.960 | 0 | – | – |
| Delayed, one sweep | 718.878 | 16 | 715.697 | 16 | 649.645 | 1 MiB |
| Immediate, between sweeps | 672.217 | 3 | 122.627 | 0 | – | – |
| Immediate, one sweep | 678.449 | 6 | 257.665 | 6 | 239.752 | 384 KiB |
| Probe off, delayed, between sweeps | 700.086 | – | – | 0 | – | – |
| Probe off, delayed, one sweep | 709.779 | – | – | 16 | 655.120 | 1 MiB |

**Discovery.** All 96 short jobs had starts and exits. Two starts preceded the named exec. The child’s own unique ID and PID version matched the named creation. All 64 instrumented jobs had the expected number of live samples. Entry and last report are userspace bounds, and the tick clock precedes the scan. The closest endpoint was over 115 ms from a tick. No timing exclusions were necessary. All compared ticks reported zero omitted process rows and zero dropped starts, execs and exits. Host-wide refusals of 353 or 354 processes per tick were outside the probe set.

**Acquisition.** The delayed exits all supplied CPU and write counters. Immediate reaping left 22 final reads gone and one numeric read without a verified creation. The probe withheld that number. This leaves 9 verified exits out of 32. The result varied with timing. A preliminary run had only 2. A format change cannot recover a missed kernel read. The parent and final CPU readings are independent observations at different instants. Keep their small differences visible.

**Conversion.** Every available change for a crossing job equaled the difference of the two pre-conversion readings, field by field. The first live sample itself established a baseline. Each delayed job between sweeps instead had a single `NoBaseline` row. Even the 1 MiB of verified final writes across those 16 jobs disappeared as usable history. This is where the lifetime counters need a separate representation.

**Storage and query.** Sorted output for the same interval matched across stationary open and sealed copies, including events, absences, readings and ranks. When all eight early contributions for one executable were unknown, the App and group rankings returned zero known, eight unknown and a numeric mean of zero over the range. On the exact tick the mean was unavailable. The [two-tick test](../recording_files/src/bin/incident_read/tests.rs) isolates this distinction. The [R5 check](implementation-plan.md#r5-verification) keeps both counts and now requires an unavailable mean for the range and the tick.

**Display.** On copies of the sealed runs, the Apps picker showed `Unavailable` for the early jobs with verified exits. The crossing jobs showed 5.2, 4.0, 4.4, 5.1, 3.9, 3.8, 4.2 and 3.6% of one core. After swapping names the values were 3.5, 3.9, 4.0, 3.9, 3.9, 4.1, 3.6 and 4.0%. The six measurable immediate exits also appeared, at 3.9–4.4%. These are aggregate readings at held seconds. A new baseline and the preceding job’s exit can share a row. A lost identity can leave no named contribution. The offscreen frames establish the displayed text. Presentation latency remains unmeasured.

## Independent controls

**Two children with one executable.** Both lived for 8.5 seconds and ran seven batches, one with 36 passes per batch and one with three. Each had eight live samples. The heavier child was the same in all three measurements.

| CPU in ms | Heavy | Light |
| --- | ---: | ---: |
| Parent | 253.030 | 27.057 |
| Verified exit | 252.304 | 27.006 |
| Sum of exact changes | 204.093 | 17.455 |

The production App and group queries each returned 221.548 ms across 16 known changes and two missing baselines. The Apps picker showed a single `fd_probe_pair` with two members, including 3.6% at the first measurable tick. The two identities survive sealing. An individual answer requires a way to select them in the reader and desktop.

**Minute rollover.** The [fixture](../recording_files/src/bin/incident_rollover/fixture.rs) writes 40 ticks into one minute and four into the next. In the hour ending at Unix second 1800000064, the 600-pixel read returned all 44 ticks both times. Grouping by timestamp independently produced these ten-second spans for the open file count.

| Span start | First | Peak at tick | 300 pixels before seal | After seal |
| ---: | ---: | --- | --- | --- |
| 1800000020 | 1 | 110 at 9 | Missing | Matches |
| 1800000030 | 11 | 120 at 19 | Missing | Matches |
| 1800000040 | 21 | 130 at 29 | Missing | Matches |
| 1800000050 | 31 | 140 at 39 | Missing | Matches |
| 1800000060 | 41 | 144 at 43 | Matches | Matches |

Neither query reported a gap. Sealing restored all five spans including the peak identities. R4 should compare the exact and summary answers while both parts are still open.

## Cost comparison

Measured on 12 December 2026 on an Apple M5 Pro, 18 CPUs, 48 GiB, macOS 27.2.1 (26B131), Rust 1.98.0. AC power at 52% and thermal state 0 before and after the measurements. The installed app, recorder, collector and persister stayed running. Other builds and tests were active. The comparison measures an additional Flightdeck instance under varying load.

The final comparison used one trial each of the same delayed workload alone, with hidden Overview and with visible Overview. The 15-minute view was 1,320 × 900 points at 2× and held a short recording. Each measurement covered nine seconds. The parent measured 720.522, 690.887 and 676.386 ms of child CPU respectively. Last reap occurred at 8.554, 8.557 and 8.554 seconds. The schedule includes sleeps. These runs cannot establish a slowdown or a performance gain.

| Mode and process | CPU, % of one core | Final / maximum sampled MiB | Logical writes, KiB | Energy, mJ | Interrupt wakeups |
| --- | ---: | ---: | ---: | ---: | ---: |
| Hidden desktop | 0.027 | 81.9 / 92.0 | 0 | 5 | 40 |
| Hidden collector | 2.080 | 15.7 / 15.7 | 200 | 365 | 54 |
| Hidden combined | 2.106 | 97.6 / 107.1 | 200 | 370 | 94 |
| Visible desktop | 0.560 | 233.8 / 233.8 | 0 | 213 | 120 |
| Visible collector | 2.778 | 17.3 / 17.3 | 216 | 505 | 53 |
| Visible combined | 3.338 | 251.1 / 251.1 | 216 | 718 | 173 |

The desktop’s lifetime peak was 179.7 MiB hidden and 233.8 MiB visible. Combined peaks use simultaneous samples. Both runs reported zero idle wakeups and zero attributed physical I/O during the interval. Collector shutdown reports covered longer windows. The resulting minute files were 225,244 and 264,896 bytes, excluding the reserve, clock and filesystem overhead. Neither sample captured a builder. The collector reported 0.00 ms of builder CPU per second. GPU, network, builder peaks, daily storage and actual frame latency remain unmeasured.

Both recordings found all 16 jobs with eight usable changes and zero event drops. Host-wide discovery differed sharply. The collector reported 121 missed starts out of 1,487 hidden and 924 out of 6,622 visible. One instrumented immediate-reap trial reached 6.66% of a core and missed 7,020 of 22,817 starts. Those short, concurrent runs warrant investigation under controlled load. They cannot establish compliance with the minute or build budgets. The hidden automation window is a proxy for the background app.

## Reproduction

Use the production code at `b159f492` and the measurement changes in `9160af7e`. The desktop and plain helpers were built from a private archive of the former while desktop and viewer tests changed elsewhere. To reconstruct that tree, apply the collector and recording_files changes from the latter to the archive. The collector and recording packages differed only by the diagnostic changes. The same recipe was checked again after the header was shared in `29920141`. Build in a private copy with locked dependencies. Keep both collector builds in separate directories with their matching builder.

```sh
cargo build --locked --release -p collector --bin collector --bin recording_build --bin incident_workload
cargo build --locked --release -p recording_files --bin incident_read --bin recording_bench
cargo build --locked --release --manifest-path desktop/Cargo.toml --features automation --bins
cargo build --locked --release --target-dir target/probe -p collector --features incident-probe --bin collector --bin recording_build
cargo run --locked --release -p recording_files --features fixtures --bin incident_rollover -- --fixture
bin="$PWD/target/release"
probe="$PWD/target/probe/release"
```

Run the following in a fresh zsh session with those two paths set. Change `scenario` for each new directory to `early`, `swapped`, `immediate`, `immediate-swapped` or `pair`. Repeat the delayed runs with `probe="$bin"` for the uninstrumented control. The ordinary collector ignores the diagnostic variable. Keep every recording private.

```sh
set -e
set -o pipefail
umask 077
trial=$(mktemp -d /private/tmp/flightdeck-trial.XXXXXXXX)
mkdir "$trial/jobs"
scenario=early
from=$(date +%s)
FLIGHTDECK_INCIDENT_JOBS="$trial/jobs.tsv" "$probe/collector" \
  --files "$trial/files" --seconds 16 2>"$trial/log" | {
  read -r hello
  read -r state
  test "$hello" = 'flightdeck recording process 1'
  test "$state" = recording
  printf x | "$bin/incident_workload" --directory "$trial/jobs" \
    --scenario "$scenario" >"$trial/jobs.tsv"
  sleep 1.9
  cp -R "$trial/files" "$trial/snapshot"
  cat >"$trial/observations"
}
if [ -n "$(ls -A "$trial/files/open")" ]
then
  "$bin/collector" --files "$trial/files" --seconds 2
fi
pids=$(awk 'NR > 1 {print $1}' "$trial/jobs.tsv" | paste -sd, -)
to=$(awk 'NR > 1 && $8 > last {last=$8} END {printf "%.0f", int(last/1e9)+2}' "$trial/jobs.tsv")
for stage in snapshot files
do
  "$bin/incident_read" --directory "$trial/$stage" --pids "$pids" \
    --from "$from" --to "$to" | LC_ALL=C sort >"$trial/$stage.tsv"
done
diff "$trial/snapshot.tsv" "$trial/files.tsv"
```

The measured harness started the workload first and wrote one byte to its stdin on the collector’s `recording` line. The compact recipe starts it on that line, adding executable setup to the offset. Verify crossings against actual timestamps. A smoke run of the recipe returned 16 children, 24 probe observations and identical sorted reports. Snapshot while the collector is between writes. Reject a torn or duplicate part. A two-second restart can finish sealing a leftover open part. Confirm that the original parts are sealed and keep the empty `open` directory. After checking the reports, remove the private trial directory and disposable copies.

- Join [parent rows](../collector/src/bin/incident_workload.rs) to [probe rows](../collector/src/files_run/incident.rs) by PID, unique ID and PID version. The first eight probe fields are kind, tick, PID, unique ID, PID version, identity status, user ns and system ns. The ninth is bytes written for `live` and `exit`. The [P1 probe](implementation-plan.md#p1-verification) adds `lifetime` rows with the start instant in awake nanoseconds in that column. Match each to its exit and compare the counters separately. Exclude lifetime rows from differences and sums. Never attribute a number by PID alone. Compare each live sample with the next live or exit sample. Check the [reader’s output schema](../recording_files/src/bin/incident_read.rs) for absences and drops. Query ranks cover the whole named executable. Keep unrelated copies of the same name out of the recording.

### Checking process detail

For [P4](implementation-plan.md#p4-verification), build the collector, workload, builder and reader from the same P4 revision. Run the recipe above for `early`, `swapped` and `pair`, each in a fresh directory. Before removing each trial, compare the named probes from the raw decoder with the paged query. Keep duplicate rows in the comparison.

```sh
for stage in snapshot files
do
  awk '$1 == "row" || $1 == "lifetime"' "$trial/$stage.tsv" >"$trial/$stage.raw"
  sed -n 's/^detail-//p' "$trial/$stage.tsv" | LC_ALL=C sort >"$trial/$stage.detail"
  test -s "$trial/$stage.detail"
  diff "$trial/$stage.raw" "$trial/$stage.detail"
done
```

For each selected exit, call [`Incident::for_process`](../recording_files/src/read/incident.rs) with the same selection, the row's boot and its process identity. Follow every continuation, including on an empty page. Discard the whole result on error. On the final page compare the user and system lifetime counters with the probe's `exit` fields, then compare each located subtotal with the saved changes. For a complete lifetime, located plus unplaced must equal the corresponding final counter. Keep an absent sampled rate unavailable even when the lifetime is known.

The diagnostic command compares ranks too, so it refuses repeated wall seconds. Run `cargo test --locked -p recording_files --lib read::incident` for the [exact holds and reconciliation fixtures](../recording_files/src/read/incident/tests.rs), including the repeated second in both file layouts.

### Desktop and cost controls

- Use [desktop automation](../desktop/README.md) with `--files` on a disposable copy and a private `--control` socket. Set `resize 1320 900`, `range 15` and `navigate apps`. Send `inspect SECOND` for ticks 2–10, open the App picker, search for `fd` and check settled screenshots. Quit that instance.
- For cost, use fresh directories, the plain collector and `navigate overview`. Send `profile-resume` and only for the visible run send `show`. Confirm visibility with `state`. Start the workload three seconds after the first `tick 1 records` message. Sample the desktop and its collector every 250 ms with [proc_pid_rusage v6](../collector/src/processes.rs). Convert CPU ticks with the Mach timebase, divide by elapsed time and sum footprints before taking the maximum. Recheck the recording for actual crossings. An earlier unsynchronized trial missed every sweep in both modes.
- The probe is opt-in. It reserves 32,768 observations, filters against the completed private `jobs.tsv` at shutdown and rejects ambiguous identities. A preliminary probe stopped early during churn. The revised probe let all 16 ticks finish and explicitly rejected one overfull pair trial. A fresh pair supplied the valid readings above. For the delayed runs, mean tick lateness was 2.5 and 2.5 ms with instrumentation, 3.4 and 4.6 ms without. There were no slipped ticks. Both delayed controls retained the same pattern with and without instrumentation. Attribution of timing differences remains open.

## First change to test

The [collector fixture](../collector/src/files/tests.rs) `a_verified_exit_between_sweeps_has_no_sampled_rate` converts a verified 300 ms exit twice. With a 40 ms preceding sample it returns a 260 ms change. Without that sample it returns `NoBaseline`. Keep both assertions. [P1](implementation-plan.md#p1-verification) checks for the 300 ms lifetime total exactly once at conversion, including when there was no live sample. Recovering it after reopening requires P3.
