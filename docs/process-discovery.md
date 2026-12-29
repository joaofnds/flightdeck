# Which process starts reach a recording?

**The 0.6.12 recorder caught all 32 independently identified build processes in the [release check](https://github.com/joaofnds/boards/issues/386#issuecomment-7889634943).** A job can still start and finish between observations. The recorder [follows forks while sources open and during sampling](collector.md#one-tick) and [preserves buffered events on Quit](collector.md#stopping-and-failing). The [discovery checks](#discovery-checks) cover short jobs and builds. They do not establish the other [release conditions](implementation-plan.md#measurement-contract).

**Unsettled for the [original Apps run](r7-ac.md#ranked-interaction).** The estimate of 874 missed starts out of 1,630 has no independent list of jobs, lifetimes or pending events. The experiment below deliberately uses those group sizes to test whether shutdown alone can produce a loss that large. It cannot identify what happened in that earlier run or attribute the result to Apps.

## Discovery checks

### C2. A build with known descendants

The [build target](implementation-plan.md#measurement-contract) allows fewer
than 5% missed starts and no full-list drops. Three controlled builds of
Zstandard 1.5.7 passed. Every build process had one recorded start.
In the ordinary run without suspension, the 30 compilers and linker used
4.564 CPU seconds between them. **None had a measured CPU change in history.**
A start can explain what ran while the Mac was busy even when the recorder
cannot tell how much of that activity belonged to the job.

Each private recording used `76475694`, Rust 1.98.0, Mac17,8 and macOS 27.3.
After tick 1, an independent parent launched a coordinator. Two workers each
compiled 15 files. The coordinator then linked the library. The 34 processes
include the coordinator, both workers, every compiler and the linker. The host
estimate also counts unrelated activity.

| 11-second recording | Starts by PID and kernel ID | Full-list drops | Jobs with a CPU change | Host misses by marker |
| --- | ---: | ---: | ---: | ---: |
| Ordinary, watched before resume | 34/34 | 0 | 3/34 | 0/110 |
| Ordinary, running at launch | 34/34 | 0 | 2/34 | 2/643 |
| Exit trial, running at launch | 34/34 | 0 | 2/34 | 96/4,669 |

All 33 ticks reached sealed files with no omitted rows. In each run the
[incident reader](../recording_files/src/bin/incident_read.rs) found one later
exit notice per PID. Only three exits carried a matching kernel ID in the first
run and one in the second. The private `--trial-exit-cpu` run retained all
34 watch IDs, three verified totals with matching parents, five lower bounds
and 26 unavailable totals. One start preceded the program change. Its next
exec matched the launched PID version under the same kernel ID.

To repeat the build, use the locked `zstd-sys` sources. Sort the C files from
`zstd/lib/{common,compress,decompress,dictBuilder}` by path and alternate them
between the workers. Use Xcode's Clang with `-fintegrated-cc1 -O2 -DZSTD_DISABLE_ASM`,
the library and common include paths, the macOS SDK and a 14.0 deployment target.
Invoke `ld -dylib` directly for arm64 with the SDK and `-lSystem`. Each parent
records every successful spawn, checks the child's kernel ID and parent fields
with `proc_pidinfo` flavor 17, and collects its status and CPU with `wait4`.
Sum only compiler and linker CPU because a worker's wait result includes its children.

For the complete count, start each process suspended, register `NOTE_FORK`
and `NOTE_EXIT` before resuming it and reject a fork by any compiler or linker.
A shell spawning a child exercised the fork check. Repeat without suspension
to check timing. The latter watches attach after launch and could miss an
earlier fork. No compiler or linker reported a fork. These results cover this build tree.
They cannot certify every descendant of an arbitrary Cargo invocation.

### C2. Immediate and delayed reaping

The [E1 recipe](phase-0.md#reproduction) on the same revision and Mac ran
eight pairs twice per waiting policy, swapping executable names. Each
16-second recording had eight jobs between sweeps and eight crossing one
sweep. All 64 jobs had one start, then an exit with the matching watched ID.
One job first appeared under an earlier image and its exec supplied the
expected name and version. No tick dropped a notice or omitted a process row.

| Parent wait | Starts | Verified CPU | Minimum only | CPU unavailable | Measured changes | Matched parents at exit |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Immediate | 32/32 | 0 | 16 | 16 | 0 | 0 |
| Delayed | 32/32 | 32 | 0 | 0 | 16 | 32 |

All immediate final reads returned `UsageGone`. Only jobs crossing a sweep
kept a lower bound. Their last live counters matched replay exactly. The
parents measured 1,708,131 µs across all 32 jobs. With delayed reaping,
replay matched all final probe counters and all 16 changes field by field.
The totals were 1,602,732,684 ns at the probe and 1,607,337 µs at reap.
Twelve system counters were 71,834 to 845,959 ns lower at the probe. The
other 52 counters agreed within 1 µs. The difference remains unexplained.
Ordinary recordings now preserve a [verified watch](recording-format.md#optional-exit-evidence)
when the final image read fails. Lifetime CPU totals and minima remain trial-only.

The [sweep check](../collector/src/collector.rs) starts a child between
chunks, reads its identity, then reaps it before polling for its exit.
It requires one ordered pair, the correct parent at start and the child's
watch ID at exit. The [admission check](../collector/src/tracker/tests/admission_tests.rs)
fills two slots and counts each rejected kind while preserving event order.
The [acquisition](../collector/src/programs/acquisition_tests.rs) and
[exit checks](../collector/src/files/tests/exits.rs) keep independent readings
when the parent changes, access fails or one counter overflows.

### Following through sensor reads and writes

On Mac17,8 with macOS 27.3, a parent started two private six-tick recordings
420 ms apart. From each recording's first continuous timestamp, it projected
ticks 2, 3 and 4 and started five children in sequence at offsets of 0, 8 and
18 ms respectively. Each child asked to sleep 300 µs. The parent recorded the
PID, kernel unique ID and PID version independently and reaped each child at
once. The second pair reversed both the launch order and the three offsets.

| Starts matched in the incident reader | Full identity | PID alone | Absent |
| --- | ---: | ---: | ---: |
| 0.6.13 near its own deadlines | 13 | 3 | 14 |
| With the discovery thread near its own deadlines | 30 | 0 | 0 |
| 0.6.13 between ticks | 28 | 1 | 1 |
| With the discovery thread between ticks | 30 | 0 | 0 |

Each child counted near one recorder's deadline and between ticks for the other.
Actual tick times vary. Of the children born and reaped entirely in the first
30 ms after the recorder read its clock, the discovery thread identified 23
of 23 and 0.6.13 identified 11 of 27. No test job had a duplicate start or a
conflicting identity. All 24 ticks were durable, with no full-list drops.

In a separate serial build of [the same library](#c2-a-build-with-known-descendants),
the recorder kept one start and one exit for each of the 32 known processes
(the parent, 30 compilers and the linker). All 32 starts matched the kernel ID.
In one case the matching program version arrived with the following exec.
All 18 ticks reached disk without omitted rows or dropped events.

The [stalled write check](../collector/src/collector/recording_tests.rs) holds
a file write for a child's entire lifetime, reclaims program entries and stops
the discovery thread. It reopens the file and checks that the next tick kept
the child's name and identity exactly once. The [Quit check](../collector/src/files_run/tests.rs)
requests a stop after an append while the recorder has a start in hand. The
recorder appends that start in one last tick. These trials test particular gaps.
A fork notice names the parent. A child reaped before its own identity can be
read can still be missing or unidentified.

### Earlier discovery trials

These trials used private recordings on Mac17,8 running macOS 27.2.1 and Rust 1.98.0. The comparison starts at `05977de9`, which already preserves buffered events at shutdown. A separate parent recorded each fork, PID, kernel unique ID, PID version and reap time. Each child slept 1 ms. The parent matched those identities against Start events from the incident reader. A matching PID alone can include a job whose program the collector could no longer read.

The following measurements isolated the acquisition change before the additional check on which program to retain across an exec. Each group ran once per build. Background activity varied. The counts apply to these children and do not estimate the Mac's usual loss rate.

| Generated jobs | Before, PID / full identity | With discovery, PID / full identity |
| --- | ---: | ---: |
| 75 starting 10 ms after launch, 3 ms apart | 20 / 19 | 75 / 75 |
| 144 near the next 12 ticks, 12 per tick | 81 / 70 | 128 / 122 |

For the second group, 12 parents scheduled forks at 3 ms offsets from 0 through 33 ms after each projected tick. The projection used the first recorded awake timestamp plus whole seconds. A late tick changes the actual offset. In a separate pair with 30 jobs starting 45 ms after launch, the baseline missed all 30 and the candidate missed the first three. Launch time alone cannot establish whether a child ran after the initial listing.

A disposable timing build logged the initial listing, source opening, waits, IOReport reads and process sweep boundaries. The initial scan took another 2.55 ms after listing. Opening sources and joining the follower took 173.38 ms and the first regular wait began 2.27 ms later. All 57 jobs born and reaped entirely in the opening interval had matching identities in tick 1.

Of the 144 jobs near ticks in that timing run, all 12 born and reaped entirely inside the process sweep matched. All nine wholly inside the IOReport interval and all four wholly between sweep completion and the next wait were absent. Of the remaining 119, 118 had a start and 116 matched by full identity. The timing build added clock reads and diagnostic writes. Its intervals describe that run only.

### Integrated recorder

The final release-mode collector used the same fork schedules, with background
checks running on the Mac. The first two groups shared one recording. The last
used 6 ms sleeps for 12 seconds. All children exited normally. Each matching start
occurred exactly once and none of these ticks dropped an event from a full list.

| Generated jobs | Before, PID / full identity | Integrated, PID / full identity |
| --- | ---: | ---: |
| 75 at startup | 20 / 19 | 75 / 75 |
| 144 near tick boundaries | 81 / 70 | 115 / 109 |
| 1,200 at 100 per second | 1,196 / 1,188 | 1,200 / 1,200 |

The burst near tick boundaries still lost 29 starts and six more identities. The
recorder estimated 139 misses among 2,268 host starts during that run. PID wrap
prevented a host estimate in the steady run, where the parent supplied the
independent count. These deliberately timed bursts are separate from the build test.

A separate parent started 30 named children 55 ms after launch, 3 ms apart, then
60 more 3.5 ms apart between ticks. It reaped the second group before sending
SIGTERM. Tick 1 contained the first 30 and tick 3 contained all 60, each once with
the expected executable name, PID, unique ID and version. All three ticks were durable.

### Sharing CPU clock readings during discovery

Keep the separate clock reads. On an M5 Pro, sharing adjacent CPU timestamps
halved the cost of accounting alone, but the complete discovery thread used
less CPU in two comparisons and more in two. Only the candidate missed children
in these comparisons. The observations cannot tell whether the change caused
those misses.

The candidate based on `b5c413b8` timed the queue wait and notice handling
together. Within a batch each phase used the preceding phase's closing CPU
reading as its opening reading. It kept the PID probes, fallback listings and
identity checks. Timing a fork and exit with empty phase bodies cost 1,780 to
1,811 ns before and 870 to 893 ns with sharing. Each of eight alternating pairs
measured 20,000 such sequences.

For each workload, start the release collectors together with separate
`--files` directories and `--seconds 13`. Two seconds later run
`forkrate 700 8 6 --pids PATH`. Use `incident_read` on each directory to match
starts and exits to the parent's PID list. Measure the discovery thread's user
and system CPU independently with `proc_pidinfo` over ten seconds surrounding
the forks. The last two pairs saw the same children at the same time.

| Pair | Original CPU ms | Shared CPU ms | Original starts and exits | Shared starts and exits |
| --- | ---: | ---: | ---: | ---: |
| Original launched first | 253.1 | 237.1 | 5,600 | 5,600 |
| Candidate launched first | 399.8 | 358.8 | 5,600 | 5,599 |
| Four collectors, first pair | 251.4 | 272.4 | 5,600 | 5,600 |
| Four collectors, second pair | 265.1 | 267.0 | 5,600 | 5,600 |

The missing child left neither a start nor an exit. All shared observations
agreed on lifetime identity. CPU includes other activity on the Mac.

Two four-collector trials with `forkrate 350 5 1` reversed launch order.
Across 7,000 observations per build, the original missed no children and
lacked three start identities. The candidate missed two children and lacked
twelve more start identities. Running one recorder at a time with
`forkrate 350 3 1` twice per build kept all 2,100 starts and exits per build.
The candidate still lacked two identities. No run reported a full-list drop.

### Build check

The integrated recorder met the [build target](implementation-plan.md#measurement-contract)
in three short builds. Each used a fresh target and the same source archive from
`05977de9`. The command was `cargo build --locked --offline --jobs 2 -p collector --bin collector`.
The first build used wrappers that logged their PID and kernel unique ID before
executing the requested program. The last build ran after workspace checks ended.

| Build | Host starts missed by marker estimate | Full-list drops | Durable ticks | Collector CPU, one core |
| --- | ---: | ---: | ---: | ---: |
| With wrappers | 22 / 2,580 (0.85%) | 0 | 21 / 21 | 1.72% |
| Plain | 57 / 1,900 (3.00%) | 0 | 19 / 19 | 1.65% |
| Plain repeat | 53 / 1,909 (2.78%) | 0 | 19 / 19 | 1.74% |

No tick slipped. The collector measured its own CPU after the first tick.
These runs are shorter than the one-minute CPU budget interval. All 20 Rust
compiler, 31 C compiler and four linker driver launches matched exactly one start
on disk by PID and unique ID. The wrappers change timing and cannot count every
descendant. The marker estimate covers the entire Mac, including unrelated work.

For a second check, a parent launched one known child just before each build and
one just after. Between those two PIDs inclusive, the recordings lacked starts at
5 of 1,333, 49 of 1,127 and 67 of 1,914 PID positions respectively. No position
had two starts. Of the starts present, 1,103, 919 and 1,663 lacked a kernel unique
ID. PID positions include skipped numbers, so these gaps cannot identify which
jobs were missed. Counting a start does not imply the recorder identified its program.

### Exit accounting

Two 12-second private recordings with the `incident-probe` feature exercised the
`immediate` and `early` scenarios of `incident_workload`. The incident reader found
one matching start and one subsequent exit for each of the 16 jobs in each run.
All 16 promptly reaped jobs had `UsageGone` for their lifetime CPU. All 16 jobs
whose parent delayed reaping supplied verified totals. Of the 32 individual user
and system counters, 30 agreed with the parent's microsecond readings to within
1 µs. Two system counters were lower by 282,875 and 701,209 ns. The production
recorder does not enable this private lifetime evidence.

## Original investigation

The investigation used `main` at `bb422e1f`, release candidate `2a27ec66` and baseline `84ad1965` on Mac17,8, macOS 27.2.1, Rust 1.98.0. All runs used private recordings. The release collector binaries matched the SHA-256 digests from the AC benchmarks. The tracker and start-count code are identical across the two releases.

## Confirmed on Quit

With the candidate's automation desktop hidden, three parents launched 252 children each. Three more launched 292, 291 and 291. Each parent scheduled forks 2.1 ms apart. Each child slept 6 ms. All children were reaped before Quit. The parents recorded the PID, kernel unique ID and PID version independently. The comparison matched those three fields against start events from the [incident reader](../recording_files/src/bin/incident_read.rs). The desktop used the unmodified release collector.

| Trial in order | Durable ticks | First 756 matched | Last 874 matched | Host estimate, missed / started |
| --- | ---: | ---: | ---: | ---: |
| Quit before tick 3 | 2 | 756 | 0 | 881 / 1,644 |
| Quit one second later | 3 | 756 | 874 | 2 / 1,682 |
| Quit one second later | 3 | 756 | 874 | 3 / 1,644 |
| Quit before tick 3 | 2 | 756 | 0 | 879 / 1,641 |

The first 756 jobs ran between ticks 1 and 2. The next 874 started about 1.12 s after tick 1 and were reaped by 1.74 s after tick 1. All four recordings had zero full-list drops. The host totals include unrelated jobs. The identity matches count only the generated children. These desktop runs measured what reached disk. Only the separate 60-child probe below inspected the tracker buffer.

The desktop's [Quit path](../desktop/src/recording_process.rs#L402) sends SIGTERM. In the two releases tested, the tracker returned when that signal interrupted its wait, even with events still buffered. The [stop check](../collector/src/files_run.rs#L544) ended [the tick](../collector/src/files_run.rs#L436) before the [event drain](../collector/src/collector.rs#L363) and append. The final marker ran [after acquisition ended](../collector/src/files_run.rs#L89). The report credited [starts from completed ticks](../collector/src/files_run.rs#L603), including warm-up. Jobs seen only during the interrupted wait fell inside the measurement interval but outside the last recorded tick.

A disposable probe inspected the undrained tracker after the final marker. In each of two early stops it still held 61 starts, including all 60 known children matched by PID, unique ID and version. Neither recording contained any of their events. After one additional tick both controls contained all 60 starts and exits, with none of the 60 still pending. Both unmodified collectors and two pairs of desktop trials showed the same on-disk result for 60 children. This rules out PID estimation error and event-list capacity as explanations for the missing test children.

### Minimal reproduction

Build `collector` and `recording_build` from the collector package and `incident_read` from recording_files with `cargo build --locked --release`. In zsh, set `bin` to the absolute release directory and `root` to a new private temporary directory. This uses the collector's normal signal path. Each trial writes a private recording, log and reader output below `root`. Remove that temporary directory after inspection.

```sh
set -eo pipefail
umask 077
for delay in 0 1 1 0; do
  trial=$(mktemp -d "$root/trial.XXXXXXXX")
  from=$(date +%s)
  "$bin/collector" --files "$trial/files" --seconds 8 >"$trial/log" 2>&1 &
  recorder=$!
  sleep 2.45
  /bin/sleep 0.05 &
  child=$!
  wait "$child"
  sleep "$delay"
  kill -TERM "$recorder"
  wait "$recorder"
  "$bin/incident_read" --directory "$trial/files" --pids "$child" \
    --from "$from" --to "$((from+12))" >"$trial/report"
  awk -F '\t' '$1=="tick"{t++} $1=="event" && $11==1{s++}
    END{print "ticks",t+0,"child starts",s+0}' "$trial/report"
done
```

On this Mac the four pairs of tick count and start count before the fix were `2 0`, `3 1`, `3 1`, `2 0`. With the fix, expect one start in every trial if the collector observed the child. Even an immediate stop then completes tick 3. A delayed stop may also complete tick 4 if more events arrived. Verify that the child ran after tick 2, since startup time varies. The tiny check filters by PID alone. The larger trials above verify identity independently.

## Confirmed during discovery

**Startup.** The [first marker](../collector/src/files_run.rs#L154) precedes the [initial tracker listing](../collector/src/tracker.rs#L561). The report estimates starts by subtracting [initially live PIDs](../collector/src/run_report.rs#L459) from the interval between markers. In two candidate runs the initial tracker listing ended 166.9 and 163.6 ms before the first wait. In each, a parent started 30 children 3 ms apart, each sleeping 1 ms. All 30 started after that listing and were reaped before the wait. Neither recording contained any of their starts. Moving the same workload into the first wait preserved all 30 identities twice.

**Between waits.** The [tick reads processes](../collector/src/collector.rs#L335) and [takes a listing](../collector/src/collector.rs#L471) on the same thread that [follows forks](../collector/src/tracker.rs#L593). A fork notification prompts [a search for processes still present](../collector/src/tracker/walk.rs#L85). A job can disappear between searches. The scheduled listing can still discover a job during a tick.

- In each revision, a parent forked every 500 ms starting 17 ms after the second tick deadline. All 12 children sleeping 1 ms that started and were reaped between waits were absent. All 12 launched half a second later during waits matched on disk. A separate candidate repeat that timed the listing found seven of 13 near-deadline PIDs. Those seven jobs overlapped the listing call and had unavailable identities. One more fork overlapped the listing but returned after it ended and was absent. All five that began after the listing and were reaped before the next wait were absent. With 40 ms sleeps all 26 identities matched.
- At a steady 100 children/s with 6 ms sleeps, 17 of 1,200 had no start event by PID on each revision. All 1,156 candidate and 1,159 baseline jobs wholly inside a wait had a start by PID. On disk, 1,183 PIDs matched in each run, with full identity for 1,175 on the candidate and 1,176 on the baseline. These counts do not measure lifetime CPU coverage.

The timing probes used disposable release builds. They logged the markers, wait and read boundaries, scheduled listings where indicated, and start identities. The parent recorded the interval from before fork through successful reap with the Mach absolute clock. The collector used the continuous clock. The two clocks agreed within 0.1 ms at sampled ticks in these timed comparisons. Instrumentation can shift a deadline. The comparison depends on measured placement within each trial.

## Build evidence and remaining uncertainty

Each short build compiled the candidate collector with `cargo build --locked --offline --jobs 2 -p collector --bin collector` into an empty target. The two unmodified recorders estimated 3 misses out of 2,031 host starts on the candidate and 169 out of 4,748 on the baseline. Three instrumented candidate trials estimated 924 of 3,929, 2 of 377 and 0 of 358. None reported a full-list drop.

In the 924-miss run, there were 3,931 PID positions between markers. Subtracting two initially live PIDs gave 3,929, equal to the raw interval between the kernel unique IDs. The first 714 PID positions contained no recorded start. Of 3,005 recorded start PIDs, 2,726 lacked unique IDs. The agreement between intervals provides a cross-check on the estimate. Neither identifies the jobs in the gap or proves when they ran.

In three additional builds, a wrapper logged its PID and kernel unique ID before replacing itself with the compiler or linker driver. All 20 Rust compiler, 31 C compiler and four linker driver invocations per build matched start events on disk by those two fields. The image version can change on exec. The unmodified candidate, unmodified baseline and instrumented candidate reported 0 of 372, 0 of 390 and 0 of 364 host starts missed, respectively. The wrapper changes timing and covers only processes launched through it.

**Unsettled for these Cargo builds.** The historical host estimate cannot identify the missing descendants or when the losses occurred. The [controlled build](#c2-a-build-with-known-descendants) uses an independent count.
