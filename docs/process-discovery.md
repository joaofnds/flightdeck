# Which process starts reach a recording?

**Stop the switch.** In the releases tested below, a process could be missing from history even if every sampled tick was durable. Flightdeck could fail to discover a short job or quit before transferring its observed start to a tick. The collector's single missed-start count included both. The [current shutdown behavior](collector.md#stopping-and-failing) protects buffered events. Discovery during startup and sampling remains a separate problem.

**Unsettled for the [original Apps run](r7-ac.md#ranked-interaction).** The estimate of 874 missed starts out of 1,630 has no independent list of jobs, lifetimes or pending events. The experiment below deliberately uses those group sizes to test whether shutdown alone can produce a loss that large. It cannot identify what happened in that earlier run or attribute the result to Apps.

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

The desktop's [Quit path](../desktop/src/recording_process.rs#L402) sends SIGTERM. In the two releases tested, the tracker returned when that signal interrupted its wait, even with events still buffered. The [stop check](../collector/src/files_run.rs#L530) ended [the tick](../collector/src/files_run.rs#L429) before the [event drain](../collector/src/collector.rs#L266) and append. The final marker ran [after acquisition ended](../collector/src/files_run.rs#L89). The report credited [starts from completed ticks](../collector/src/files_run.rs#L589), including warm-up. Jobs seen only during the interrupted wait fell inside the measurement interval but outside the last recorded tick.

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

**Startup.** The [first marker](../collector/src/files_run.rs#L154) precedes the [initial tracker listing](../collector/src/tracker.rs#L544). The report estimates starts by subtracting [initially live PIDs](../collector/src/run_report.rs#L459) from the interval between markers. In two candidate runs the initial tracker listing ended 166.9 and 163.6 ms before the first wait. In each, a parent started 30 children 3 ms apart, each sleeping 1 ms. All 30 started after that listing and were reaped before the wait. Neither recording contained any of their starts. Moving the same workload into the first wait preserved all 30 identities twice.

**Between waits.** The [tick reads processes](../collector/src/collector.rs#L250) and [takes a listing](../collector/src/collector.rs#L335) on the same thread that [follows forks](../collector/src/tracker.rs#L576). A fork notification prompts [a search for processes still present](../collector/src/tracker/walk.rs#L85). A job can disappear between searches. The scheduled listing can still discover a job during a tick.

- In each revision, a parent forked every 500 ms starting 17 ms after the second tick deadline. All 12 children sleeping 1 ms that started and were reaped between waits were absent. All 12 launched half a second later during waits matched on disk. A separate candidate repeat that timed the listing found seven of 13 near-deadline PIDs. Those seven jobs overlapped the listing call and had unavailable identities. One more fork overlapped the listing but returned after it ended and was absent. All five that began after the listing and were reaped before the next wait were absent. With 40 ms sleeps all 26 identities matched.
- At a steady 100 children/s with 6 ms sleeps, 17 of 1,200 had no start event by PID on each revision. All 1,156 candidate and 1,159 baseline jobs wholly inside a wait had a start by PID. On disk, 1,183 PIDs matched in each run, with full identity for 1,175 on the candidate and 1,176 on the baseline. These counts do not measure lifetime CPU coverage.

The timing probes used disposable release builds. They logged the markers, wait and read boundaries, scheduled listings where indicated, and start identities. The parent recorded the interval from before fork through successful reap with the Mach absolute clock. The collector used the continuous clock. The two clocks agreed within 0.1 ms at sampled ticks in these timed comparisons. Instrumentation can shift a deadline. The comparison depends on measured placement within each trial.

## Build evidence and remaining uncertainty

Each short build compiled the candidate collector with `cargo build --locked --offline --jobs 2 -p collector --bin collector` into an empty target. The two unmodified recorders estimated 3 misses out of 2,031 host starts on the candidate and 169 out of 4,748 on the baseline. Three instrumented candidate trials estimated 924 of 3,929, 2 of 377 and 0 of 358. None reported a full-list drop.

In the 924-miss run, there were 3,931 PID positions between markers. Subtracting two initially live PIDs gave 3,929, equal to the raw interval between the kernel unique IDs. The first 714 PID positions contained no recorded start. Of 3,005 recorded start PIDs, 2,726 lacked unique IDs. The agreement between intervals provides a cross-check on the estimate. Neither identifies the jobs in the gap or proves when they ran.

In three additional builds, a wrapper logged its PID and kernel unique ID before replacing itself with the compiler or linker driver. All 20 Rust compiler, 31 C compiler and four linker driver invocations per build matched start events on disk by those two fields. The image version can change on exec. The unmodified candidate, unmodified baseline and instrumented candidate reported 0 of 372, 0 of 390 and 0 of 364 host starts missed, respectively. The wrapper changes timing and covers only processes launched through it.

**Unsettled.** The [build target](implementation-plan.md#measurement-contract) remains unverified across all build descendants. Deciding where the original losses occurred would require independent birth and reap times, the tracker events still pending at stop and the completed events for the same workload. The historical host estimate alone cannot supply them.
