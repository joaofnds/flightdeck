# Flightdeck implementation plan

**Watch your Mac work in real time. Go back to any moment in the recording and understand what happened.** Both experiences matter equally. Flightdeck should feel like a fast, native Mac app even when there are hundreds of readings to explore. [TMOG](https://www.tmog.org/) and [MacPulse](https://www.macpulse.app/) are references for the feel of live monitoring. Datadog and Grafana are references for the breadth of metrics and the depth of investigation. The [design direction](design-direction.md) holds the designs the owner compared, the one they approved and the looks they rejected.

## From Live to an explanation

**Watch.** Start a build with Overview open. Watch CPU and disk activity rise and fall as the busiest Apps change places. The charts should be a pleasure to watch even when nothing is wrong. Make the latest value easy to pick out against the trend. Use a shared time axis so the eye can follow a burst across charts without comparing timestamps by hand.

**Rewind.** Hear the fans spin up and come back ten minutes later. Find when they accelerated, hold that second and look back at the load and temperatures leading up to it. Was there one brief spike, a sustained load or a series of bursts? Carry the time and range from the machine overview into Apps and down to a process, even one that has since exited. Recording continues throughout. Return to Live in one action.

**Explain.** Show what changed first, which processes contributed and what the recording cannot establish. A rise in GPU use alongside an App's CPU spike is a lead. Attributing the GPU work to that App requires evidence of ownership. Likewise, an exit alone cannot tell us whether a process was killed.

**First demonstration.** Watch two identically named processes run together in Live. Ten minutes later, reopen the recording. Which process did more work, how much CPU did it use and what evidence is missing? Compare the answer with the parent process's independent measurements in the [incident experiments](incident-reconstruction.md). Keep ordinary recordings and private trials with [exit evidence](recording-format.md#optional-exit-evidence) separate.

## What ships

**21 December 2026.** [Flightdeck 0.6.14](https://github.com/joaofnds/flightdeck/releases/tag/0.6.14) (`657c1a8e`) records to files and reads them on every page. The released collector captured [60 of 60 controlled process starts](https://github.com/joaofnds/boards/issues/386#issuecomment-7903366385). The installed window [resumed recording after a lock failure](#o1-installed-recording). The [R7 measurements](#switch-decision) remain incomplete.

**Start and stop.** After installing, open Flightdeck. The app starts one [collector](../desktop/src/recording_process.rs) for the recording. The collector can run `recording_build` to make summaries. Closing the window keeps recording in the menu bar. Quit stops it. After a crash the app [comes back](architecture.md#running-as-the-app-macos-opens) with its window closed. After login or a restart, open Flightdeck to record again.

**Explore.** The default Live view shows the last 15 minutes, or less if retention is shorter. Follow a spike, compare two readings on a line chart or pin one second and carry it into Apps. Use [Find process](../desktop/src/live_process_inspection.rs) at a pinned second even on a day chart. To search a whole interval, narrow it to an hour or less. Return to Live to follow the newest tick.

**Look further back.** Flightdeck keeps one day by default. Change retention in Settings → Recording. The [time picker](../desktop/README.md) offers six hours, one day and seven days as retention allows. Ordinary ranges stop at the shorter of retention and a week. Widening a chart cannot restore expired readings. Shortening retention hides expired readings on the next query. [Disk cleanup](#r3-cleanup-exception) can take several passes.

**Keep experiments separate.** A controlled session can add a 30-day choice and custom ranges through 90 days. The [ordinary collector](../collector/src/files_run.rs) omits final CPU counters at exit. It records numeric traffic counts on reported sockets. The collector accepts `--trial-exit-cpu` and `--trial-network` only for new trial recordings. App and executable names and App paths are recorded. Open file paths and socket endpoints stay out of ordinary recordings.

### What can I find out?

The controls below are available in the release. The examples describe particular recordings. A controlled experiment can check an answer against independent measurements that a normal recording cannot provide.

| Question | What the evidence shows | Where the answer stops |
| --- | --- | --- |
| Can I watch my Mac work? | Choose Last 1 minute to follow a burst. CPU, GPU, memory, disk, power and network plots [advance together](#live-motion-and-inspection). Hover to inspect, drag to compare or pin a second. | A missing reading leaves a gap. The earlier motion trial exceeded the one-minute view's CPU budget. Smooth delivery on the release still needs a presentation measurement. |
| Why did the fans speed up ten minutes ago? | Find the exact peak in Data, hold it and compare the preceding second. The [controlled spike](#v1-verification) led from CPU, temperature and fans to the busiest App and its worker at both window widths. [Real sensor readings](#c3-verification) showed the fans accelerating as the CPU warmed. | The spike was synthetic. The sensor run alone cannot identify the responsible process or prove throttling. |
| Which job ran, even if it has exited? | In Apps, use Find process. The [same-name demonstration](#r7-incident-and-release-decision) distinguished two real jobs after reopening and identified the heavier one from sampled CPU. | An exit alone cannot establish a kill or its cause. Short jobs can escape discovery. [Lifetime totals and observed minimums](recording-format.md#optional-exit-evidence) require a separate trial. |
| Which App used the GPU? | Holding the [GPU peak](#gpu-and-power) recovered 39.1% activity and 216 mW. Independent Metal timings confirmed that a job outside the top ten for CPU and process power ran during that second. | The recording alone could not identify the job from the peak. The [available GPU counters](coverage.md#look-up-a-reading) cannot reliably assign GPU work to an App. |
| Which App or process grew when memory use rose? | Hold the peak, open Apps and sort by Footprint. Compare with a second before the rise. Use Find process to [compare instances](#memory-and-disk-spikes) of one executable by resident memory and footprint. | Overview ranks resident memory. Neither ranking orders Apps by growth. A rise in footprint alone cannot establish memory pressure. |
| Who wrote to disk? | Hold the highest Write reading, open the leading App in Storage and check the process at that second. The [disk investigation](#memory-and-disk-spikes) recovered the exact 32 MiB write after the writer exited. | The App ranking combines reads and writes. The process write count cannot identify a file, explain every device write or tell how much space the file still occupies. |
| Did power fall when a job ended? | Hold the App's peak in Energy and compare the seconds around its exit. [Whole-Mac power](#gpu-and-power) fell from 15.0 to 13.1 W the next second. Its highest reading came before either test job started. | The App's line ended with an unavailable reading. That gap cannot measure a fall to zero or attribute the Mac's change to the job. |
| Can I investigate last night? | Open a day of retained history, find a peak in the summaries and pin it. Inspect that second in Apps. Zoom to an hour or less to search across the interval. | Exact detail needs the underlying recording. The [six-hour transfer replay](sensitive-detail.md#c7-six-hour-transfer-replay) used private evidence. Process cards and the pages by App show what each process sent and received over connections that leave the Mac. Counts cannot establish the destination. |

**Where does the investigation stop?** The [coverage inventory](coverage.md) identifies available readings. A held second connects them across pages. Identifying a contributor also requires evidence at the right level. An App total can hide several processes, and a machine counter can include work that no App ranking explains.

### What remains

**Work on metric completeness now.** Start with [C1](#phase-5-coverage). Check what a held second can explain on the installed Mac, then identify the missing measurement or identity behind each unanswered question. The [recording comparison](coverage.md#gpu-and-temperature-replay) shows driver activity on installed 0.6.15 and individual temperatures in an isolated 0.6.17 recording. Device activity alone cannot identify an App, and a sensor key alone cannot identify a physical location.

**For v1, measure daily use on one release.** The [startup and retention evidence](https://github.com/joaofnds/boards/issues/359#issuecomment-7903850417) awaits owner review on [#374](https://github.com/joaofnds/boards/issues/374) and [#353](https://github.com/joaofnds/boards/issues/353). Once both are complete, confirm the release and [check compatibility](#o2-daily-use). The [one-day replay](#one-day-retention) checks which readings survive expiry. [O1 and O2](#installed-observations) need elapsed time to establish daily writes, missed awake ticks, memory growth and continued Live updates.

**Keep the other limits visible.** [R7](#switch-decision) needs a suitable load Mac. [O3](#o3-ranked-history) needs ranked history timings. [C5](#phase-5-coverage) counts what processes exchange within the Mac from reported sockets alone. Check [capture during bursts](#recording-cpu) separately from CPU cost. The ten-minute investigation needs neither a month of history nor sensitive detail.

### Where to find the evidence

| Question | Record |
| --- | --- |
| What did the original recorder miss? | [Phase 0](#phase-0-baseline) covers the incident baseline and the [measurement contract](#measurement-contract). |
| Can we identify a short-lived job and account for its CPU? | [Phase 1](#phase-1-process-history) separates sampled work, lower bounds and verified totals. |
| Can we trust the recording after a restart or retention change? | [Phase 2](#phase-2-recording-safety) covers recovery, health and R7. |
| Can we move from Live to one earlier second? | [Phase 3](#phase-3-historical-queries) covers queries, navigation and inspection. |
| Can we identify the contributors? | [Phase 4](#phase-4-investigation) follows CPU, memory, disk, GPU and power incidents. |
| Which measurements can we add safely? | [Phase 5](#phase-5-coverage) covers sensors, process discovery, network and sensitive detail. |

The [execution index](#execution-index) links the results by acceptance ID. The [incident study](incident-reconstruction.md) and [architecture audit](architecture-audit.md) examined `19c21d03`. Reproduce a reported failure on the target revision before changing code. If the case already passes, keep the regression test and record the result. Use the [installed observations](#installed-observations) for release evidence.

### How to judge progress

Use the [same incident](#from-live-to-an-explanation) across phases. Judge the experience against these questions and the cost against the [measurement contract](#measurement-contract).

| Quality | What to check |
| --- | --- |
| Completeness | Can we find both jobs after they exit? Count missed starts separately from missing CPU readings. |
| Trustworthiness | Do Live, the held reading and the reopened recording agree for the same tick? Can someone tell a measured zero from a gap, and a minimum from a total? |
| Availability | Try a measured zero, an unsupported sensor, a failed read and a stopped collector. Does each reading keep its status through recording and display? Check that a whole interval without a measurement leaves a gap in both line and fill at every zoom level. |
| Attribution | Can someone distinguish whole-Mac power from work attributed to processes? Keep core types separate. Reuse a PID and verify that history and process actions follow the original creation on the correct boot. |
| Privacy | Can someone investigate locally without sending recordings, hardware details, process names or identifiers off the Mac? Check file permissions and what the app reveals before the user chooses to share. |
| Immediacy | Can someone interrupt a transition, scrub to the spike, switch pages and resume Live while new ticks arrive? Measure through the first correct visible frame. |
| Visual quality | Does each native Mac page answer a clear question at a glance? Can someone distinguish a burst from sustained work and still pick out the same event at a different width? Review the sequence in motion. |
| Efficiency | How much does watching change the workload? Compare workload alone, hidden recording and visible monitoring at equal fidelity. Check that Self-monitoring names which processes its figures cover. |

When a check fails, record its effect on the user and the release decision. Before another optimization experiment, name the decision its result could change and when to stop. If the result would leave the next action unchanged, keep the failure visible and return to the remaining independent checks.

## Phase 0. Baseline

**Owner and scope.** The measurement owner extends the [collector fixtures](../collector/src/files/tests.rs), [recording benchmark](../recording_files/src/bin/recording_bench.rs) and [desktop timings](../desktop/src/live_files_timings.rs) as needed. Limit this step to tests, instrumentation and reproducible workloads. Leave capture policy, file contents and chart behavior unchanged. This covers I7 and S6.

### Reproduce the baseline

1. Record the source revision, pending changes, toolchain, hardware, OS, power source, thermal state, existing monitors, process counts and recording options. Reconcile concurrent edits before assigning files. Build the production helpers from the same revision. Use private, empty directories for each run. Keep the installed app and its data untouched.

   ```sh
   cargo build --locked --release -p collector --bin collector --bin recording_build
   cargo build --locked --release -p recording_files --bin recording_bench
   ```

2. **E1. Reproduce the loss.** Build a small Rust workload outside the sampling path. Follow the [two-run recipe](incident-reconstruction.md#reproduction-and-limits) with a fresh `collector --files PATH --seconds 16` per run. Swap the names of two executable copies between runs. Launch eight pairs per run at roughly 90 and 810 ms after a sweep. Each job lasts about 470 ms. Record actual births, work, exits and reaps. The parent records each child's user and system CPU with `wait4`. Classify by actual sweep crossings and retain mistimed trials in the report. Repeat with immediate reaping separately.
3. Join the parent's 32 rows to observed starts, verified exits, available final counters, sampled changes, open records, sealed records, query results and displayed values. Capture the collector's pre-conversion values in the test build. Compare with instrumentation disabled for timing. Report missed discovery, access refusal, identity failure, buffer overflow, conversion loss and query loss separately. A job never discovered is still in the denominator. The original 16 between-sweep jobs used 718.6 ms and yielded zero usable changes. The repeat need not consume exactly that CPU time.
4. **E2. Establish independent controls.** Run the same-name pair and the 44-tick rollover from the recipe. Check that the parent identifies the heavier child, raw rows separate the pair, and exact rows can independently produce the five expected spans. Save the original and observed answers at each stage. If timing or identity prevents a valid comparison, fix the experiment first. A passing result requires enough evidence to locate any divergence.
5. **E3. Freeze the cost comparison.** Record the manifest, commands, instrumentation checks, raw E1 and E2 observations and one baseline cost run for each of the workload alone, hidden recording and visible recording. Use one fixed 15-minute view on the same input. A second operator must be able to reproduce the loss or explain where the result differs. Hand off the smallest deterministic failing input, or a passing regression if already repaired. That completes the baseline. Further work needs its own authorization. Candidate comparisons, repeated interactions, long observations and hardware variants belong to later checks.

### Measurement contract

Once a candidate exists, use paired release builds on the same Mac, same input and power state, alternating baseline and candidate. Separate idle, ordinary use around 860 processes, a build, bursts of short jobs, sleep and wake, and deliberately delayed writes. Compare the workload alone, recording with the window hidden, and the same recording with Overview and Apps visible. If an installed monitor remains active, label the extra cost and leave the single-collector result open. Run on battery and external power. Use generated fixtures for capacity first, including 12,000 listed and 8,000 readable processes. Report actual host limits separately.

Use a [closed start](../desktop/src/live_launch_closed.rs) of a release-profile build's bundle with the build's own identity and a private files path in an isolated environment for actual hide and reopen. The [launch check](../justfile) builds debug binaries, so reuse its isolation with release binaries for timings. A [plain files window](../desktop/README.md) exits on last close. Verify the test app's identity and recording root before measuring and remove only its own files afterward. If isolated reopen is unavailable, mark that measurement pending. The initial hidden-cost sample can use the automation window, labeled as a proxy.

For each Flightdeck process, including the builder, and their simultaneous total, record current and peak physical footprint, CPU as a share of one core, GPU, disk reads and writes, space retained per hour, network bytes, energy, wakeups, workload slowdown, latency and completeness. Distinguish derived figures, reserved memory and measured footprint. Retain the workload's independent counts and recording digests. A performance improvement requires a gain without a regression in the other measures at equal fidelity. Report uncertainty or a trade-off when the runs cannot establish that.

| Measure | Workload and existing target |
| --- | --- |
| Recording | Under 5% of one core [at full speed](#recording-cpu) in every rolling awake minute beside a [steady load](#recording-cpu) of up to 1,100 process starts a second. Check [bursts separately](#recording-cpu). Report 100 and 1,744 forks/s separately. Under 0.1% missed awake ticks over a day. Under 5% missed starts during a build with zero drops from a full event list. |
| Memory | [All Flightdeck processes together](#combined-memory) at most 512 MiB. [Desktop](#desktop-memory) at most 416 MiB. [Recorder and builder](#recorder-and-builder-memory) each at most 64 MiB in normal use, with separate limits for capacity and repair. |
| Desktop CPU | [Hidden desktop](#hidden-desktop-cpu) below 0.1% of one core over any five consecutive awake minutes, even on recorder failure. Visible Overview below 3%. |
| Storage | At 1,000 processes, under 1.5 GB kept for a day and under 4 GiB written per day. Measure a real 24 hours including open files, sealing, summaries, retries and filesystem costs. Separate physical writes from logical bytes. |
| Interaction | Overview and Apps with rankings, 1,320 × 900 points, at least 1,000 processes, 15 and 60 minutes. Reopen a closed window after 1 minute, 20 minutes and over an hour within 150 ms at p95. Keep range switch, hold, hover, scroll into view and [live updates](#reopen-freshness) each within 100 ms at p95. Check freshness on every reopen. |
| Longer ranges | Reopen and switch with ranking within 100 ms through one day and 500 ms at 30 days, p95. Report a week and 90 days. Keep first, warm and verified cold results separate. |

The existing product requirements for drawing every page from files and extending the range picker set the ranked desktop timings above. Reconfirm those thresholds in the active work record before collecting the baseline. The [reader benchmarks](recording-format.md#reading-costs) time a different workload. Track both series separately. The [185 ms first ranked day read](architecture-audit.md#what-the-desktop-would-pay-for-reads) is a warning for O3, outside R7's short-range workload. Keep the [recording budget](../CONTRIBUTING.md#collector) on a one-core basis. Use 20 trials per interaction and condition, keep all values, report median, 19th ordered value for p95 and worst. Include timeouts as misses. Compare run-to-run spread before attributing small changes. Record page-cache conditions. An uncached copy is a proxy for a cold start.

Timestamp event, observation, append, watch, query, frame construction and actual presentation separately. Count observations that never reach a frame. A callback before rendering cannot prove presentation. Validate with frame capture on a real Mac and label proxies. **Proposed additional targets** are p95 under 250 ms from observation to presentation and under 50 ms for warm inspection. These measure different intervals and leave the existing limits intact. Keep energy and wakeup deltas visible until absolute budgets are agreed.

#### Reopen freshness

At the show request, identify the newest complete tick available to the reader. The first visible live frame must show the selected range through at least that tick. All visible charts, rankings and labels must agree on the snapshot. A single older or mixed frame fails, even if the next frame corrects it. A held view must keep the exact held reading while retained and [hide it once expired](#r3-cleanup-exception).

The 150 ms p95 budget covers creating the window and presenting its contents. Time it from the show request until the first complete, correct frame, including loading. Showing an existing window keeps the 100 ms p95 limit.

In Live, measure each tick completed after the show request from the later of append completion and the first visible frame until the frame showing that tick. A tick already on the first visible frame takes zero milliseconds to update. Once the window is visible, the clock starts at append completion. Keep the 100 ms p95 limit and record the full time from append to display as well.

Exercise both a completed write before the request and a final write between the opening read and the first visible frame. Check that the latter appears in Live without another write. Match the displayed reading to the recording by run and tick. If timing uncertainty could change the verdict, keep the timings, mark the trial inconclusive and repeat with the order established.

#### Recording CPU

Count the user and system work of the recorder and all its helpers together, once each, from launch through exit. Include startup, recovery, work left by a previous run, sealing and shutdown. Charge work when it runs, even if a parent collects the child's counters later. Sleep pauses the clock.

**One core at full speed.** Every share here is a share of the cycles an M5 Pro Performance core turns at its top clock, 4.38 GHz, so 5% is 219 million cycles a second. macOS runs the recorder on those cores at about 1.9 GHz, where the same work takes over twice as long. Activity Monitor shows time, so it can show about 11% for work that just meets the limit. A limit on time would judge the clock macOS picked instead of the work. Count cycles with `ri_cycles` of `proc_pid_rusage`. macOS gives only the CPU time of a helper that runs as root, such as `top`, so charge that time at the lowest clock of any core, 1.308 GHz, in a lower bound and at the highest, 4.608 GHz, in an upper one. The clocks are those `ioreg -r -n pmgr` gave on an M5 Pro on 31 December 2026: its Performance cores run from 1.344 to 4.38 GHz and its Super cores from 1.308 to 4.608 GHz. Report the CPU time beside the cycles.

**Every rolling minute.** Use less than 13.14 billion cycles in every 60 consecutive awake seconds (under 5% of one core at full speed), regardless of event count. This holds beside a steady load of up to 1,100 process starts a second, with the bursts below on top of it. The busiest minute this Mac had recorded by 31 December 2026 had 844. Beside a heavier steady load, report the CPU without a verdict. Include windows that cross minute boundaries or overlap any part of a burst. Continue through at least one full normal minute after the last burst and report that minute separately. Run C4 for at least five awake minutes with both file and socket recording enabled.

**Bursts.** Define the burst interval from the workload before measuring CPU. Count starts, execs and exits during that interval, including reported drops. Use independent counts when available. Divide the cycles spent during the burst by its awake duration. The recorder saves a burst over the six seconds after it, so hold each of those seconds to the same share and let the worst decide. Report the duration and event count alongside the result. The rolling limit applies to minutes with a burst too.

| Events in the burst | Share of one core at full speed during the burst |
| --- | --- |
| 0 to 100,000 | Under 5% |
| 100,001 to 200,000 | Under 7.5% |
| 200,001 to 300,000 | Under 10% |
| More than 300,000 | Report separately |

A full event list dropping even one event fails capture at any load. Never thin the sample to meet a CPU limit. Check starts missed before discovery separately.

**Controlled R7 switch preflight.** At rest and at 1,000 forks/s, also check the five-minute total. Allow at most 65.7 billion cycles, the same 5%, in every 300 consecutive awake seconds.

Start the recorder through launchd, as the app starts, since macOS picks other cores for a program started from a shell. The [same work took 3.76% of a core's time from launchd and 2.69% from a shell](architecture-verdict.md#the-43-and-the-216-are-nearly-the-same-work) for about the same cycles. Compare two builds by cycles too.

Run each required workload for at least 300 awake seconds. Report each burst and the worst window at each required length. Bound the uncertainty at both edges, including helper lifetimes. If the lower bound violates a limit, the check fails even in a short run. A pass requires every applicable upper bound to meet its limit. Missing measurements, an incomplete run or an interval that straddles a limit leave the check open.

#### Hidden desktop CPU

Measure the desktop process alone while its window is closed. Test normal recording and recorder failure separately. Count user and system CPU time, including work the desktop does to handle failures and retries. Sleep pauses the clock. Opening the window or restarting the desktop ends the interval.

Require less than 300 ms of CPU time in every rolling 300 awake seconds. Report the highest CPU use over any 60 awake seconds separately. A short burst counts toward the five-minute total but has no separate limit.

**The limit covers what the menu bar shows before anyone changes it.** It was set while a closed window drew nothing, and the owner kept it on 2026-12-26 once the app also drew [the processor's graph](chart-research.md#decisions). With the graph and the bars beside it, the worst five minutes of fifteen took 180 ms on an M5 Pro at rest, against 49 ms with nothing in the menu bar, and five in which the Mac built and tested software took 236 ms. A user can choose a look that costs more, and one with six numbers that change every second took 346 ms, over the limit. Measure such a look beside the first one whenever the menu bar's drawing changes, and measure both on a Mac at rest too, since its processor then runs at half its speed and the same work takes about twice as long.

Measure at least five consecutive awake minutes per condition. Never combine separate waits. Bound the uncertainty at both edges of each window. A lower bound of 300 ms or more fails the check. A pass requires the upper bound to stay below 300 ms throughout. Leave shorter or inconclusive observations open.

#### Visible desktop CPU

The desktop must use below 3% of one core while its window shows Overview, which has since become two pages, Simple, which the app opens with, and Everything. The limit holds at one update a second. Count time rather than cycles, leave the recorder out, and report each page and range apart, since the charts glide and a shorter range moves them further each second.

**The range the app opens with is within the limit, and one minute is past it.** On 2027-01-01 an M5 Pro on AC power showed a copy of a six-day recording in a window of 1,320 × 900 points at 2× scale, while a recorder went on adding this Mac's own processes. `proc_pid_rusage` gave the CPU time of a release build of `8294dff2`, averaged over each stretch.

| Page | 1 minute | 15 minutes |
| --- | ---: | ---: |
| Simple | 2.4–4.5% | 1.7% |
| Everything | 3.3% | 1.9% |
| Apps | 3.5% | 2.0% |

The spread over one minute comes from the clock the cores ran at, since the cycles of every run come to 2.2–3.1% of a core at full speed. Over 1,000 generated processes, `just r7 motion` put one minute of Everything at 4.7–6.4%. Two updates a second cost 4.2–5.9% over one minute and four cost 9.0–11.5%. The limit leaves those out, since the user asks for them.

About a third of the cost of one minute is ranking every App again over each second, and a quarter is painting the glide. Carrying the ranking from one second to the next would save part of that third at the price of a second copy of every App's readings, so it waits until someone finds one minute too costly to leave open.

#### Combined memory

Flightdeck's peak combined physical footprint must stay at or below 512 MiB (536,870,912 bytes) from startup through shutdown, including capacity tests and repair. At each instant, sum the current footprints of the desktop, recorder, builders and every other running Flightdeck helper. Count each process once. The individual limits still apply.

Report the highest simultaneous total. Separate lifetime peaks can occur at different times, so their sum gives only an upper bound. Account for short-lived helpers and gaps between samples. A confirmed excess fails the check. If the evidence cannot rule out an excess or prove one, leave the check open. Check [buffer reservations](#recorder-and-builder-memory) separately.

#### Desktop memory

The desktop's peak physical footprint must stay at or below **416 MiB (436,207,616 bytes)** from launch through exit. Count all graphics memory macOS charges to the process. At that ceiling, the [combined limit](#combined-memory) leaves 96 MiB for the recorder and all helpers together. If they use 128 MiB at the same instant, the desktop can use at most 384 MiB.

Read the kernel's lifetime maximum through exit. Include opening the window, switching between ranked Overview and Apps, inspecting a historical spike and returning to Live. Keep the same process through those interactions so the peak includes any memory retained across views. A sample above the limit establishes a miss. Samples below it alone cannot establish a pass.

**Why 416 MiB?** On the M5 Pro, a [15-minute Live trial](https://github.com/joaofnds/boards/issues/520#issuecomment-7811859044) on `253a60cd` reached 290.8 MiB before the window appeared and 386.8 MiB by the time Overview returned to its original size. A single Metal clear without Flightdeck reproduced 84 MiB of the graphics cost. The ceiling allows 29.2 MiB above that observed peak while leaving room for one recorder at its [96 MiB capacity limit](#recorder-and-builder-memory). The trial covered neither the full workflow nor the simultaneous total.

The [ranked candidate](r7-ac.md#ranked-interaction) peaked at 671.63 MiB across Overview and Apps. The desktop alone exceeded both limits. [Apps alone](r7-ac.md#desktop) reached 269.8 MiB and the [sparse day replay](#execution-index) reached 241.3 MiB on Overview. Neither result establishes a pass across views.

On a [populated day with four visible App histories](https://github.com/joaofnds/boards/issues/463#issuecomment-7804715597), the reader retained 2,765,804 App summaries. Their 104-byte entries accounted for 274 MiB of the 298 MiB the range added to the reader’s requested heap. The four plotted series added 5 MiB. In the desktop, scrolling back freed about 302 MiB of heap allocations, but the process still occupied 697 MiB. In a reader-only trial, packing the summaries after validation reduced the range’s heap increase to 95 MiB and added 84–102 ms to the first read. Keep that extra pass out of the app. Any alternative must preserve the rankings, peaks, evidence and Other lines, and pass the desktop check through shutdown.

The [hourly reader](https://github.com/joaofnds/boards/issues/463#issuecomment-7805290561) keeps each App’s minute summary in 48 bytes and adds at most 48 bytes for counts and withheld time. Even if every reading carries losses, the retained row data stays below the former 108 bytes per summary and point index. On the M5 Pro, all 2,765,804 summaries matched. Median reader peak fell from 359.5 to 180.7 MiB and the first read from 304 to 238 ms. Cached reads including ranking and series preparation took 6.08 and 6.28 ms respectively.

The desktop stays within its limit through a tour of every page at every range. On 2027-01-01 a release build of `8294dff2` went through the tour three times, each in a process of its own, on an M5 Pro, with the window shown at 1,320 × 900 points over a copy of a six-day recording that went on growing. It turned to each of the seven pages at each range. `footprint` gave the current footprint after each step and the kernel's lifetime peak so far. The table has the highest of the three.

| Step | Now | Lifetime peak |
| --- | --- | --- |
| Launch at 15 minutes | 228 MiB | 260 MiB |
| 15 minutes, every page | 243 MiB | 280 MiB |
| An hour, every page | 249 MiB | 323 MiB |
| 4 hours, every page | 278 MiB | 323 MiB |
| A day of averages, every page | 294 MiB | 386 MiB |
| A day, a held second and back to Live | 290 MiB | 386 MiB |
| A day of the busiest seconds, every page | 270 MiB | 386 MiB |
| A day of the highest seconds, every page | 269 MiB | 386 MiB |
| Five days of the highest seconds, every page | 308 MiB | 409 MiB |
| 15 minutes again | 294 MiB | 409 MiB |
| 40 seconds later | 244 MiB | 409 MiB |

Measure over a copy whose hour files were built again from its own minute files. A copied file gets a new inode, so the hour files of a plain copy no longer name their minutes ([Verifying the inputs of a summary](recording-format.md#verifying-the-inputs-of-a-summary)), and the app decodes every minute of the last day in their place. Over a plain copy a day by its highest seconds took 1.2 s, where it takes 0.1 s over the recording itself.

Two things outside the tour still pass the limit. Editing a page that shows a day by its highest seconds reads graphs no saved summary answers, so it decodes the whole day for them, and peaked at 418 and 423 MiB. Three random walks of 30 seconds that changed the range or the page about every second, by the highest seconds of 15 minutes to five days, peaked at 409, 415 and 440 MiB. The threads that decode a day's rows share 48 MiB. Over that day a share of 32 MiB took 295 ms in place of 180 and lowered no peak of the tour.

The same tour peaked at 1,010 MiB on `bf63d675`, at 515 MiB on `97788fed` and at 445 MiB on `3af721c3`, each over a plain copy. Over the copy above it peaked at 462 MiB while a page still kept every range it had left in the last 30 seconds. Twelve seconds after its window closed, `a9e40277` held 89 MiB. Keep the desktop check open.

**What macOS takes for graphics.** Of the 280 MiB an open window held at 15 minutes, 122 were graphics memory and 46 the two buffers macOS shows the window from. The app cannot give the first back while it draws. On the same Mac a program that cleared a single 64 × 64 target once was charged 91 MiB for it, and one that cleared a target of 2,640 × 1,800 pixels 116 MiB, its texture of 19 MiB included. Five seconds later macOS had taken 86 MiB of that back. The multisampled target GPUI draws into is memoryless and is charged nothing.

In a separate 15-minute comparison on `9361fa05`, Live and saved history both exceeded the former 256 MiB limit by the time Overview was visible. The test used 1,000 generated processes and a private recorder. Limiting decoding to four workers slowed page changes and still exceeded that limit by at least 89 MiB. Keep the default worker count.

#### Recorder and builder memory

Choose the workload before each run. Measure peak physical footprint separately for each process, including startup, rollover, sealing and shutdown. Sample both processes together to measure their combined cost. Their independent peaks can occur at different times.

| Workload | Physical footprint limit |
| --- | --- |
| Normal use, including ordinary restart, rest, 100, 1,000 and 1,744 forks/s, an hour of heavy builds and routine hour and day summaries | 64 MiB each |
| Capacity, including maximum process lists with churn and full event batches, repeated seals, multipart history and dense summaries | 96 MiB each |
| Startup repair that reconciles damaged history | 192 MiB for the recorder alone during repair and for at most 60 seconds after recording resumes |

Outside the repair window, 96 MiB is the absolute ceiling. The normal tests still have to pass at 64 MiB. Within 60 seconds of resuming normal recording after repair or the end of a capacity burst, the same process must return to 64 MiB or less. Check current footprint at the deadline and the peak from then through at least one further seal and shutdown. Keep the lifetime peak too. A restart invalidates the return test. Exercise repeated damage and the largest supported columns.

Check buffer reservations independently. Compute the maximum live bytes requested at each supported host limit from actual type sizes and buffer capacities. Allow 160 MiB for regular recorder startup buffers at 12,000 process slots and 512 MiB for the construction of one hour or day builder. Larger hosts need an explicit calculation before any increase. Bound temporary repair memory separately, including concurrent decodes, growing buffers, codec workspaces and competing copies. Guard against increases in these bounds. Stacks, native allocations and allocator overhead count toward physical footprint. Preserve event capacity, names, one-second sampling and recovery guarantees.

## Phase 1. Process history

**Owner and scope.** One lead owns the collector, recording contract and one read-only Apps inspection route. Use CPU first. Keep the one-second cadence, existing rate definition and current chart drawings. The [glossary](../GLOSSARY.md) distinguishes a process from its App. A program change can change the App while the process continues. This phase addresses I1, I2, B4, the process portion of B5 and S4, and proves one query for I4 and S1.

### Steps and acceptance

1. **P1. Preserve a verified exit once.** Start with a failing inspection test for a job that exits between sweeps. Isolate it with `TickRead`, `second_of` and a verified exit carrying 300 ms of CPU in the [collector tests](../collector/src/files/tests.rs). The [conversion](../collector/src/files/fill.rs) withholds the change of a job older than the preceding tick without a sample from it. Keep that rate unavailable. Preserve the final user and system counters, units, provenance, creation, program evidence and time bounds separately, including when a live row already exists for that tick. A numeric result needs the [exit witness](../collector/src/programs/exit.rs) and the watched creation. Preserve valid fields if another read fails. Record a reason for every unavailable field.
2. **P2. Preserve identity.** Key a verified lifetime by boot and creation evidence, check PID and start, and keep the program version and its interval separately. Use source, run, part and tick for an observation. Verify [tracker](../collector/src/tracker.rs) notices against the watched creation. Version or pin [program references](../collector/src/files.rs) until queued users finish. Test a failed initial lookup that succeeds on tick 2, a refused minute followed by slot reuse, PID reuse before an exit read, exec, and a reboot. Require correct attribution at each observation or explicit uncertainty. Unverified identities must never merge by PID alone. Preserve known parentage and the distinction between occurrence and observation time.
3. **P3. Round-trip the evidence.** Extend the [second](../recording_files/src/second.rs), open record and immutable minute together, adding bounded optional exit data inside the tick's integrity boundary. Test ordinary and trial recordings, mixed minutes, malformed lengths, interrupted writes, recovery and resealing. Keep trial writes isolated. Never reinterpret a rate column. Measure bytes per exit, peak buffers and [capacity limits](../recording_files/src/bounds.rs) before enabling writes.
4. **P4. Reconcile one incident.** In the [reader](../recording_files/src/read.rs), fetch individual process rows for the selected App, executable and interval. Use exact columns for detail, preserving existing group totals for the overview. Bound the page and return a continuation with the recording generation. Resolve collisions with the full `ReadingName` and raw tick rows. A name alone still reaches wall-second aggregates in `ranked_apps_of`. Two same-second ticks at 100% and 0% must inspect as 100% and 0%. Only the explicitly combined equal-duration interval may show 50%.
5. **P5. Demonstrate the result in the app.** From [Apps](https://github.com/joaofnds/flightdeck/blob/ab072fd549bc973bd838aa2511a62bbdf9ed3dcf/desktop/src/live_files_executables.rs), select a group, find a process by name or PID, inspect CPU and coverage after exit, reopen the recording and repeat. Move this one read off the UI using Q1's request rules. Two overlapping instances must remain individually visible under one group, including the heavier child identified by E2. Replay E1 live, sealed and after restart. Match every verified source counter exactly in its stored unit. Report differences from the independent parent separately, with the intervals and precision each measured. Explain every exclusion. A run with no verified totals cannot establish success.

### P1 verification

[Conversion](../collector/src/files/fill.rs) retains one [lifetime observation](../collector/src/files/exit.rs) per admitted exit until the next fill. It requires a matching watch generation, the watched process creation in a read after the usage, and a native exit timestamp for numeric CPU. Program evidence must match the creation and image version. [P2](#p2-verification) protects earlier names across dictionary reuse. P1 left both layouts unchanged, so its recordings lack these totals.

The [fixture](../collector/src/files/tests.rs) keeps the 300 ms total with no baseline or with a 40 ms baseline. The sampled change is unavailable or 260 ms respectively. With 220 ms at a live read in the exit tick, the [same-tick test](../collector/src/files/tests/exits.rs) keeps one 180 ms change and the separate 300 ms total.

On `d6a08193`, four private 16-second [short-job runs](phase-0.md#short-jobs) produced one result for each of 64 exits. All 32 delayed-reap jobs retained both counters exactly. The 16 without a live sample accounted for 735.604492 ms, compared with 735.962 ms from the parent's microsecond readings. The other 16 accounted for 682.629826 ms against 683.096 ms. With immediate reaping only two of 32 had verifiable CPU. Both matched. The remaining 30 usage reads returned `Gone`. Missing coverage at acquisition remains a limit on the answer a user can get.

At the tested process limit of 12,000, the exit buffer reserves 16,384 × 120 bytes and the program lookup reserves 56,768 × 4 bytes, about 2.09 MiB in total. The full-batch test observed zero allocator calls during conversion with process rows already full. The release collector without the probe used 2.10% and 2.17% of one core in two 16-second runs. Neither missed a tick. Baseline runs on `e002d33e` saw 15,539 and 377 forks during concurrent tests. These runs cannot establish the incremental CPU cost or clear R7.

### P2 verification

The [collector](../collector/src/files/fill/observations.rs) distinguishes the lifetime from the program observed during it. A lifetime has a boot, nonzero kernel ID, PID and an optional start time. A measured zero and a missing start stay distinct in memory. An image records its PID version and the first and last ticks of consecutive name readings. A gap breaks that interval. The tick clocks date the batch. They cannot date an exec. Each observation identifies its sweep position or numbered notice, run, tick and the part that accepted it. A failed append leaves the part absent.

The [native reads](../collector/src/programs/native.rs) retain matching parent evidence from the same calls that check the child. A parent change alone leaves the child intact. The [conversion](../collector/src/files/fill.rs) resolves queued exits before replacing name history. It checks the watched creation and any known start, including the previous occupant's start when a PID changes hands during the tick. The [dictionary](../collector/src/files.rs) pins referenced entries until rollover can safely free them. When a numeric sweep loses creation evidence, the old name cannot outlive its start check.

P2 used the existing [file layout](../recording_files/src/open_file.rs). It gives each unverified observation its own entry. A recovered name or start gets a new entry without changing earlier rows. In the [lookup test](../collector/src/files/tests/identity.rs), tick 2 has a name. The existing App rule withholds the change across the unnamed baseline. Tick 3 contributes 300 ms to the App in both [open and sealed reads](../recording_files/src/read/apps_tests.rs). Tests also cover a refused minute, dictionary reuse, conflicting starts, an older queued exec, a simulated reboot and [wall time moving backward](../collector/src/files_run/tests.rs).

On `97a347ca`, the [delayed short-job run](phase-0.md#short-jobs) produced identical sorted reports for the open snapshot and the reopened sealed minute. All 32 notices and 24 process rows matched the 16 children's reported IDs, versions and names. For eight children the start time first became available at exit. For all 16 exits, the recorded process start time matched the probe and the converted CPU counters matched the source readings. Parent, interval and lifetime CPU evidence stayed in memory at that revision. Older recordings cannot reveal names already lost.

At 12,000 process slots the main additional buffer reservations total about 4.07 MiB. The writer accounts for 2 MiB (131,072 keys growing from 16 to 32 bytes). The two notice buffers and the sweep add 716,288 bytes, the 16,384 exits add 655,360 bytes and the 56,768 history entries add 14 bytes each. The full exit conversion test counted zero heap calls. Unknown identities can fill a part sooner.

Two private 16-second release runs on `97a347ca` used 2.07% and 1.99% of one core with 3,023 and 3,553 forks. Peak footprints were 30.9 and 30.0 MiB. Both reported zero slips. Two baseline runs on `fc35b384` used 1.84% and 2.68% with 1,253 and 4,927 forks. Concurrent work varied substantially. These short runs establish neither the incremental cost nor R7 compliance.

### P3 verification

**Keep extended writes isolated.** The reader at `46c636d1` reported an incomplete open part and refused the extended sealed minute. Old recovery can discard complete ticks. [Trial writes](recording-format.md#optional-exit-evidence) require the probe feature, a jobs manifest variable and a fresh private directory named `files`. The current reader accepts both layouts. In a separate ordinary recording, the previous collector ran for two ticks, the current one for three and the previous one again for two. Both readers agreed on the seven ticks and the earlier sealed files kept their checksums.

On `d90a4ca5`, two 16-second [delayed runs](phase-0.md#reproduction) on Mac17,8, macOS 27.2.1, matched all 32 children's final user and system counters, starts, watch IDs, PID versions and names. Each exit carried parent evidence and an ordered image interval. Each sorted incident report matched across the live snapshot, stop and recovery by the ordinary collector. The [recovery test](../recording_files/src/lifecycle/tests/exits.rs) tears the following tick and interrupts sealing before rename. After a second restart, the complete 300 ms exit appears once and the older exit still has no lifetime total.

The same runs captured 469 and 1,506 host exits, including the children. Only 56 and 762 had both counters. In the first run, 371 lacked a verified watch, 38 had lost the usage read, three were refused and one had lost creation evidence. Preserving a reason cannot recover missed CPU. P4 must show coverage alongside each total.

Re-encoding each extended minute reproduced its bytes. Removing only the optional payloads from those same events reduced sealed size by 1,936 and 16,514 bytes, or 4.13 and 10.97 bytes per exit. The uncompressed event deltas were 5,107 and 38,489 bytes. These figures exclude any changes to process and program entries. A [payload](../recording_files/src/exit.rs) costs at most 95 bytes including its length.

At capacity, the collector's event buffer reserves 1.875 MiB more (56 to 176 bytes per event). Whole-file inspection reserves 15 MiB more (24 to 144 bytes per event). The live chart cache validates the tick without retaining events, saving its previous 3 MiB reservation. The [capacity test](../recording_files/src/minute/tests/capacity.rs) filled 131,072 maximum-width exits in eight ticks, required a new part on the next append and recovered every exit. Append and streaming seal counted zero heap calls. The capacity test process peaked at 72.2 MiB including synthetic files and full decode. The second probe collector peaked at 29.0 MiB. Both short runs reported zero slips. Neither run establishes R7.

### P4 verification

The [incident reader](../recording_files/src/read/incident.rs) at `fa30531d` returns the exact observations for one App and executable. Select a process by boot and kernel identity to [reconcile its counters](../recording_files/src/read/incident/lifetime.rs). In the [collision fixture](../recording_files/src/read/incident/tests.rs), two holds in one wall second returned **100% and 0%** of one core, both open and sealed. Combining the two equal intervals returned 50%. The overview still combines ticks by wall second. R5 covers those consumers.

A page covers at most one part and 256 observations. A selection spans at most one hour and 4,096 parts. The continuation owns the decoder and checks the current file. Publish only after the final page rechecks the full file list, versions, root and retention cutoff. Restart on error. A hold can inspect the preceding part of the same run within an hour of the tick to verify its baseline across sleep or a clock adjustment. Without a usable predecessor the rate stays unavailable. The [collector](../collector/src/files/fill.rs) now clears just the counter that overflowed. The [minute decoder](../recording_files/src/minute/whole.rs) accepts a backwards clock correction within the same wall second.

Three private 16-second [trials](phase-0.md#checking-process-detail) on Mac17,8, macOS 27.2.1, matched 66 sample rows and 34 extended exits between raw and paged reads. All 34 focused queries matched the probe's final user and system counters, both in the stationary open snapshot and after restart and sealing. Each counter equaled the sum of its located changes and the remainder. The latter cannot be assigned to a tick or App.

| Workload | Jobs | Final CPU (ns) | Located (ns) | Unplaced (ns) |
| --- | ---: | ---: | ---: | ---: |
| Early and late | 16 | 745,021,073 | 356,757,582 | 388,263,491 |
| Executables swapped | 16 | 922,273,532 | 418,799,126 | 503,474,406 |
| Overlapping pair | 2 | 323,403,998 | 270,884,291 | 52,519,707 |

All 16 jobs between sweeps kept their totals with no sampled rate. The 16 that crossed one sweep each had one measured change. The pair shared an executable but used 34,950,457 and 288,453,541 ns individually. The independent parent's `wait4` readings have microsecond precision. Two system counters at the exit probe were 77,959 and 636,250 ns lower than the parent's readings at reap. The cause remains open. The other 66 differences were 0 to 958 ns. Host discovery missed 249 of 2,051 starts, 2 of 1,823 and 0 of 285 respectively, with zero drops from full event lists. These short trials establish agreement on the selected jobs only.

The 257-process fixture retained 4,083,336 heap bytes for the first page and continuation, down from 77,600,174 with whole-file reservations. Across the six short release replays, mean read time per focused query ranged from 0.74 to 1.44 ms with a previously read recording. The largest peak footprint of the process running the group and focused queries was 11.34 MiB. A full part can cost more. [Q1](#q1-verification) measures cancellation and presentation for group coverage. P5 covers individual inspection. R7 remains open.

### P5 verification

**Find process ships in Apps.** In the [0.6.12 check](https://github.com/joaofnds/boards/issues/369#issuecomment-7886315000), searching by name and PID opened the same process detail at a held second in a day view. The check used an automation build from the tag and a private copy of three sealed minutes. A process without a recorded name was searchable by PID.

[Find process](../desktop/README.md) searches the displayed group or all groups. Choose **Whole range** to expand a pinned reading when the interval is at most an hour. The [reader](../recording_files/src/read/incident/search.rs) scans samples, starts, execs and exits, prefers an exact PID and reports truncation after 128 distinct matches. Selecting one keeps its boot, kernel ID and original group bytes. It drops the list before reading the detail. Returning searches again so a later exit cannot sit beside an expired result. The ordinary writer omits verified final counters.

**Overlapping jobs (E2).** In a visible release build, select the App and its named group at a tick containing both jobs, search by name, expand to the full interval and inspect each exit. Reopen after restarting the recorder and repeat. The heavier child used 293,470,999 ns and the lighter one 43,494,833 ns. Their parent reported 293,470 and 43,494 µs respectively. Each had eight measured changes and one unavailable sample. Of 336,965,832 ns total, 277,599,958 ns could be placed. A PID search selected the lighter job independently.

**Short jobs (E1).** A private release harness opened each of three recordings from an open-file snapshot, after sealing and after recorder restart. It entered each PID in the native field and read the selected view's values. All 102 inspections matched both source counters, identity, sampled coverage and placement. The 16 jobs between sweeps had no sampled rate. The 16 that crossed one sweep each had one measured change. The two delayed-reap runs, with names swapped, retained 964,068,531 and 603,750,073 ns, of which 423,821,501 and 279,026,960 ns were located.

The probe read cumulative user and system nanoseconds at exit before conversion. The independent parent read cumulative microseconds at reap with `wait4`. Across those 34 jobs, 67 of 68 probe readings were 0 to 958 ns above or equal to the parent after unit conversion. One system reading was 3,609,041 ns against 3,914 µs, a difference of −304,959 ns. The different observation times and precision do not establish the cause. The desktop preserves the source reading.

**Active writer.** The desktop queried every job during two 18-second private recordings, then repeated the queries on sealed and restarted copies. All 32 delayed exits matched at each stage. Three system counters were lower than at reap by 41,584, 418,084 and 1,027,500 ns. The other 61 differences were 0 to 958 ns. In an additional live-only rehearsal all 32 counters matched the probe, with four system readings below the parent by 39,250 to 370,334 ns.

With immediate reaping only **one of 32** exits supplied verified CPU. That job retained 53,877,333 ns at all three stages. The parent reported 53,877 µs. The other 31 returned `Gone` at acquisition. Sixteen had identifiable samples with no lifetime total and 15 had no selectable creation. The swapped run had zero verified exits and establishes no positive result. C2 owns this acquisition gap. Across the pair, two open snapshots and four active trials the recorder missed 0/84, 2/70, 0/340, 13/754, 9/1,725, 0/130 and 1/220 host starts respectively. The live-only rehearsal missed 0/47. No full event list dropped a start. These counts include unrelated host activity.

**Cost on Mac17,8, macOS 27.2.1, Rust 1.98.0.** The trial alternated `dd307e24` and `5d531a0c` in two balanced blocks at 1,320 × 900 points and 2× scale. Each build made 48 switches between one and fifteen minutes in Apps on copies of the same short sealed recording. Median desktop CPU was 10.795 and 10.823 ms. Time through CPU frame completion was 10.765 and 10.795 ms at the median, 13.500 and 12.549 ms at p95. Peak footprints were 255,690,096 and 255,378,800 bytes. Both reported zero disk read bytes for those switches.

Across the 102 inspections the median search and detail costs were 7.34 and 8.90 ms of desktop CPU. Median elapsed times were 24.92 and 26.24 ms including socket traffic and polling. The desktop peaked at 344.9 MiB. The [buffer calculation](https://github.com/joaofnds/flightdeck/blob/ab072fd549bc973bd838aa2511a62bbdf9ed3dcf/desktop/src/live_incident.rs) now allows 851 MiB including the retained search result, with the same exclusions as Q1. These small warm trials cannot establish GPU presentation, full-hour performance or the release memory target.

**Repeated opens.** In separate runs of 36 recording opens each, the baseline finished at 376.7 MiB, the candidate without searches at 352.6 MiB and the candidate with 408 inspections at 435.2 MiB. On a single recording, 420 inspections peaked at 247.9 MiB and ended at 237.9 MiB. Alternating nine opens with inspections and nine without, across 90 opens, peaked at 454.5 MiB and ended at 441.1 MiB. At the ninth and ninetieth opens `vmmap` reported 30.6 and 114.3 MiB of dirty pages in empty malloc regions. This accounts for part of the footprint growth. It does not bound long-term use. Repeat source changes under R7 and check retained allocations separately from allocator pages.

### How to count the work

| Evidence for one lifetime | Answer the user can rely on |
| --- | --- |
| Verified final CPU 300 ms, no adjacent samples, entire lifetime between two consecutive ticks | Show 300 ms of lifetime work, all of it located in the second between those ticks. |
| Verified final CPU 300 ms, no adjacent samples, entire lifetime inside the range but across a missed tick | Show 300 ms of lifetime work and an unavailable sampled rate. |
| Final CPU 300 ms, non-overlapping measured changes of 180 ms and 80 ms | Show 300 ms total, of which 260 ms is located and 40 ms has no finer placement. Adding all three would invent 260 ms. |
| The range cuts the lifetime, a prior part expired, or an exec changed owners | Count only work whose bounds and owner fit the selection. Show the lifetime separately when available. Keep unplaced CPU out of individual seconds and App shares without proof. |
| Counter reset, overlapping evidence, final below the measured sum, or uncertain creation | Mark the conflict and preserve verified observations. Never clamp a contradiction into an apparently complete result. |

Use the lifetime total once for a fully established lifetime. Derive a residual only with complete non-overlapping evidence for the same counter and lifetime. Reconcile from saved rows. [Filling precedes append](../collector/src/files_run.rs), so a collector subtotal can include a tick never written. Repeat P4 after a failed append, eviction, missed ticks, sleep, collector restart, an overflowing field between valid values and a changed core count. An unprovable join stays partial. Keep machine, coalition and process totals independent.

Use the [recording fixtures](../recording_files/src/read/apps_tests.rs) to append and seal identical inputs and the [executable table tests](https://github.com/joaofnds/flightdeck/blob/ab072fd549bc973bd838aa2511a62bbdf9ed3dcf/desktop/src/live_files_executables_tests.rs) to compare the displayed rows. Include a start stored with time zero followed by a verified exit. Preserve the later time evidence even when the [open dictionary](../recording_files/src/open_file.rs) already knows the identity. Check the [exit time](../collector/src/processes.rs) before reducing it to a Boolean. If only observation bounds survive, disclose their precision.

**Decision after P5.** Proceed when a real short job survives replay, both same-name jobs are distinguishable, deterministic cases reconcile and the proof's memory, CPU and short-range comparison has no unexplained regression. The full performance verdict belongs to R7, O1 and O3. If the OS cannot supply evidence, quantify coverage before changing acquisition. If available evidence is lost, repair the first divergent stage. Faster polling alone leaves shorter jobs exposed.

## Phase 2. Recording safety

The recording owner handles lifecycle and retention. The reader owner handles coverage and absence. The desktop owner handles launch and status. Start each case with an isolated failing fixture. No case requires a fault in an installed recording.

### Startup and recovery

- **R1. Isolate the recording (B1, I6).** The [default launch](../desktop/src/live_launch.rs) and [closed start](../desktop/src/live_launch_closed.rs) use only `recording` and the current preferences in the Flightdeck folder. An explicit recording path stays separate. Never import, stop or delete another version’s recording. Verify a fresh home and an unusable sibling beside the recording.
- **R2. Recover the last intact copy (B2).** Interrupt [sealing](../recording_files/src/lifecycle/seal.rs) after `MinuteRenamed` at 90 ticks. Truncate the replacement to 64 bytes. Recovery must return all 90 once, including original identities and values, instead of 30. Verify content against complete input, rebuild a faulty replacement and finish file and directory syncs before retiring its source. Repeat across every sync failure and a second restart. Test a torn tail, damaged header, interior corruption and both copies damaged. Preserve recoverable data, isolate damage and report exact gaps or unknown extent. Distinguish sampled, appended and durable data. A process kill cannot certify power-loss durability.

  Test the loss allowance of one unsealed minute against the [60-second seal pass](../recording_files/src/lifecycle.rs). Close a part just after a pass and delay the next one. **Proposed bound** for healthy recording is at most 60 seconds of observations awaiting durable storage. Check the oldest unsynced tick at every phase offset, including a slow builder. If a pass cannot meet the bound, schedule a bounded checkpoint independently of summary building and reprice writes. On failure expose the actual backlog and stop claiming healthy recording. Hold R7 until the bound is met or a different loss policy is explicitly accepted.
- **R3. Bound retention and space (B7, D2).** Force four consecutive seal failures, then allow repair across restart. Retry within bounded work and backoff. Preserve a sole usable copy until expiry. Apply one retention cutoff to reads, open parts, sealed and derived files, caches and interrupted cleanup. Shorten retention, cross sleep and a clock reversal, corrupt the period file and test many failed runs. Hide expired observations on the next live query, including warm reads and holds. Remove wholly expired files at the next seal within the [4,096 deletion limit](../recording_files/src/lifecycle.rs). For larger cuts, test 4,097 expired entries and require progress every pass until none remain. The [accepted exception](#r3-cleanup-exception) permits multiple passes for large cuts. Show how much work remains. Refuse destructive cleanup on ambiguous policy and show the delay. Measure oldest backlog age, allocated and touched memory, bytes including temporary copies, and time to exhaustion. Reserve space to finish a seal. If capacity runs out, pause with a visible reason and retry when safe. A policy that shortens history or imposes a new byte cap needs a decision.

  Force a summary to straddle the cutoff. Exclude expired inputs by recomputing from kept children or label the span incomplete. A prior peak whose exact tick expired cannot become a fresh hold. Check that [opened copies](recording-format.md) remain read-only at their saved clock. Price temporary retention of mixed files separately. C6 must bound deletion of sensitive detail independently of summary expiry.

### R1 verification

The [launch tests](../desktop/src/live_launch_tests.rs) open the recording before preferences exist, check that an unrelated sibling remains untouched and keep a closed start's named recording separate from the user’s preferences. Recovery tests apply to the current format.

### R2 verification

**B2.** On `1c80b670`, the [interrupted seal](../recording_files/src/lifecycle/recovery_tests.rs) returned 30 of 90 ticks after truncation to 64 bytes. On `10c9ff15`, a standalone replay interrupted publication at `MinuteRenamed` and truncated the 6,866-byte replacement to 64 bytes. The public reader returned 30 ticks before repair and all 90 original identities and values exactly once on each of two restarts.

Independent review found that another interruption could hide the last intact tick and a clock reversal could expire intact data. [Recovery](recording-format.md#recovery) now checks the temporary and published repairs, can recover a unique isolated copy and excludes unverified stamps from retention and summaries. With 8,191 undated links, damage to both headers filled the last slot and deferred repair. All 8,192 survived exactly one day. The next two passes removed 4,096 each, and restart completed without dropping a seal. Repeated short runs with incomplete recovery can delay expiry. Test that case in R3.

The [checkpoint tests](../collector/src/files_run/checkpoint/tests.rs) run 180 observations at each of 60 phase offsets with no progress from the sealer. With one second allowed for each flush, the maximum wait was 31 awake seconds. Even a failed batch reports completed syncs. A missed deadline or failed clock check stops healthy recording.

**Live cost and coverage.** During local checks, a 65-second development run on `10c9ff15` confirmed 65 of 65 samples with zero slips, four file syncs, three directory syncs and a maximum delay of 30.015 seconds. The collector used 2.64% of one core and wrote 1,126,400 bytes. Operating system confirmations cannot establish physical power-loss behavior. Repeat the cost measurements under controlled load on the release candidate.

The collector missed 485 of 6,914 process starts (7.0%) with zero drops from a full event list. A second workload on `e901f4f7` missed 637 of 7,146 (8.9%). Both exceed the 5% target. The [coverage investigation](https://github.com/joaofnds/boards/issues/386) remains open. Checkpoint confirmation covers the samples that reached storage.

**Integrated verification.** On `10c9ff15`, `just check` passed with 1,895 root, 1,271 desktop and 1,306 automation test executions, plus the text backend and bundle checks. The root suite includes 41 recovery and 15 checkpoint cases. Both optimized `just test-recording-capacity` cases passed on the same snapshot. The [R2 work record](https://github.com/joaofnds/boards/issues/514) holds the measurements and review findings.

### R3 verification

**B7 and D2.** On `7c67c57c`, [four consecutive failures](../recording_files/src/lifecycle/tests/backlog.rs) spanning a restart recovered all six ticks once, with the new run using the same part number. A pass attempts at most 61 eligible parts, rotating across runs. Deferred retries wait 2, 4, 8 and then 16 passes. The [collector](../collector/src/files_run.rs) clears the warning after repair. It reports the oldest closed part by its newest checked tick, falling back to the first observed failure for unreadable parts. That fallback restarts with the process. [R6](#r6-verification) repeats the current state after a missed notification.

Independent review exposed two risks to the last recoverable tick. A delayed repair could replace a longer isolated copy with a prefix or move the clock far enough to expire a fresh sealed minute. [Recovery tests](../recording_files/src/lifecycle/recovery_tests.rs) now keep all 90 ticks through a temporarily unreadable isolated copy and keep both fresh readings across a 90,000-second wall reversal and reboot. Three starts with a failed repair over 90,000 elapsed seconds no longer reset the age of isolated evidence.

**Visibility and cleanup.** A [warm summary](../recording_files/src/read/levels_tests.rs) across midnight agreed with the retained seconds at minute, ten-minute and hour levels. A [held page](../desktop/src/live_files_open_tests.rs) lost its expired reading without a new append. In a separate 500-process fixture a 60-tick minute, hour and day retained 30 visible ticks after the cut. Advancing the source by a day left zero. A write-protected copy still returned 30 with all file hashes unchanged. While mixed, the three files occupied 8,192, 12,288 and 12,288 bytes respectively. All 32,768 bytes remained until expiry. C6 must address physical removal of sensitive detail independently.

On this Mac a scan of 4,097 retained names took about 2 ms in a warm directory. After sleep and a wall reversal, 4,096 removals took 64 ms and the last took less than 1 ms on the next pass. Letting the hour and day end also added two derived files to the cut, leaving three removals on pass two. Failed unlinks no longer consume slots or strand later writable files. A corrupt period, failed clock publication, incomplete listing or ambiguous replacement leaves evidence in place and reports the delay. A crash after the first unlink leaves the new cutoff visible. An active part must close before reclamation. Multi-pass cuts exceed the next-seal target. The [follow-up](#r3-cleanup-exception) records the decision on that delay.

**Cost and exhaustion.** Two development trials denied publication for 2 and 64 runs respectively, each with a single 500-process tick. After 125 seconds the recorder reported the correct count and age in both trials. A 60-second period hid all ticks on the next warm read. The next pass removed all closed parts. With 64 runs, the Rust allocator reported 72.1 MiB live with the recorder and 471.7 MiB with the warm reader, peaking at 471.8 MiB. Whole-process resident samples were 24.7 and 39.3 MiB. R7 still needs release footprint measurements. The 64 sources occupied 262,144 bytes, rising to 266,240 with a temporary minute before reserve creation. The stalled directory then occupied 1,314,816 bytes including the reserve and clock.

The [space tests](../recording_files/src/lifecycle/append/space_tests.rs) filled private 8 and 32 MiB volumes. The larger example sealed 1,949,591 compressed bytes into 1,698,536 bytes with 16-bit varying values. With free space, the same workload peaked at 4,698,112 allocated bytes in named files during publication plus a 3 MiB unlinked reserve. An extreme synthetic variant using 44-bit values for every field including thread count returned `InvalidData` and retained its source. The space trial covers encodable rows. The base reserve is 1 MiB. Extra space targets twice the compressed input in total, so a larger expansion may still require retry. The open directory reserves one slot for publication. From empty, 4,095 unresolved parts would fill it in 68 hours 15 minutes at one per minute or 68 minutes 15 seconds at one per second, assuming no expiry or repair. A full listing, unavailable reserve or full volume pauses recording with a reason. No new byte cap or change to the one-day default.

**Live run.** During local checks the development collector confirmed 65 of 65 samples, with zero slips, 30.012 seconds maximum confirmation delay and 2.73% of one core. Its two minutes occupied 716,800 bytes. At that rate 1 GiB beyond the reserve would last about 27 hours without reclamation, excluding summary and filesystem overhead. It missed 794 of 9,379 starts (8.5%) with zero event-list drops, above the 5% target tracked in [#386](https://github.com/joaofnds/boards/issues/386).

**Integrated verification.** On `7c67c57c`, `just check` passed with 1,923 workspace, 1,276 desktop and 1,311 automation test executions, plus the text backend and bundle checks. Both optimized `just test-recording-capacity` tests passed. The [R3 work record](https://github.com/joaofnds/boards/issues/515) includes the review findings and remaining limits.

### One-day retention

**Local verification for [#353](https://github.com/joaofnds/boards/issues/353) on `8b28c4c8`.** Settings accepted days, hours and minutes before the collector's first tick. After reopening, the collector recorded with the saved 1,381-minute period. In a separate restart, shortening 37 minutes to one minute before the first seal changed an expired 51.3°C reading to Unavailable. The picker refused that second and Live resumed with a fresh reading.

**Across a restart**, the [retention clock](recording-format.md#retention) counts sleep and excludes time powered off. After a simulated eight-day clock jump across boots, the picker could still open a reading exactly at the cutoff. It refused the preceding second without moving the hold.

**At the default of one day**, a replay of 86,497 consecutive seconds returned all 86,400 retained seconds with their expected values. In a copy kept one second longer, the extra second showed 98°C, 8 GiB of wired memory and process Ember. With the default period the highest readings were 83°C and 4 GiB. Selecting the peak held the first retained second, and only Beacon remained in process search. The recorder removed the fully expired minute. The next minute still held 23 retained seconds. Its file disappeared when the last one expired.

**Before hour summaries were available**, the CPU, power, resident memory and disk charts by App matched the same charts with hour summaries for all 1,439 whole minutes. The two partial minutes contributed to peak inspection. A separate replay with 80 concurrent Apps and one refused process per second kept the selection through a day, six hours and a day again. The charts marked the affected readings as subtotals.

### R3 cleanup exception

**Decision.** For current process recordings, the user accepted multiple passes when a cut exceeds 4,096 eligible files. Hide expired readings on the next query, including warm reads and holds. Remove up to 4,096 files per pass, sharing that allowance across closed parts, isolated evidence and sealed files. A failed unlink consumes no slot. Leave unsafe inputs alone and report the failure. This exception changes neither the chosen period nor the lifetime of mixed files. It grants no extension for future sensitive detail under C6.

**What the user sees.** The dashboard reports pending or failed cleanup alongside recording warnings. Settings shows the most recent pass, including successful removals and the number left. An incomplete listing gives a lower bound or an unknown count. The collector repeats the [pass result](recording-format.md#retention) after each append result so a missed notification can recover. It uses existing listings and a fixed buffer. There is no new file or per-tick scan.

**Verification.** On this Mac a private development run using matched helpers appended, checkpointed and sealed 126 of 126 ticks without a slip. Of 4,097 expired minute names, one remained after the first pass at 61 seconds and none at 121 seconds. The collector repeated the pending result 60 times and the last removal six times. A first trial with mismatched helpers stopped at tick 121 as required. The matched run used 2.35% of a core during other checks. This whole-run observation includes acquisition and recording. Incremental overhead remains unmeasured.

Review caught a false alarm for a foreign copy, lost counts after interrupted listings and a missing report on shutdown before sampling. The [regression tests](../recording_files/src/lifecycle/tests/backlog.rs) and [collector tests](../collector/src/files_run/progress.rs) cover the corrections. At `bf50abeb`, `just check` passed 1,981 workspace, 1,313 desktop and 1,348 automation test executions, text backend and bundle checks. Both optimized capacity tests passed. [#519](https://github.com/joaofnds/boards/issues/519) records the trial. A separate inventory found obsolete executables in the rebuilt test bundle, tracked under R7.

### Reading and recording health

- **R4. Make coverage independent of width (B3, I3).** Give [exact and summary reads](../recording_files/src/read/plan.rs) one definition of covered run, part, tick and generation. A summary replaces only the inputs it proves it covers. Merge earlier open parts and use intact children for omitted or corrupt inputs. Bound fallback memory and signal incomplete answers. Compare against a separately reduced exact scan with the same span edges. The 44-tick case at 300 and 600 pixels must cover all five buckets. The 90-tick case at 360 and 568 pixels must cover all nine. Force 125 parts with the sole peak in part 121. Before and after seal, rebuild, same-name replacement and restart, verify membership, first values, maxima, counts, App totals and gaps with both a warm and a fresh reader. Evict stale generations, including for a paused reader.
- **R5. Distinguish missing data from zero (B5).** Carry measured, missing, refused and dropped counts alongside each value through [App reductions](../recording_files/src/read/apps/points.rs), machine lines, Other, rankings and desktop readouts. Reserve a way to report overflow even when the data buffer fills. Compare genuine zero with all energy refused, partial owners, a corrupt App column, reset network counters, the 257th disk and 4,097 machine values. Expect a measured zero only for known inactivity, a labeled subtotal for incomplete evidence and an explicit gap or reason for no evidence. Repeat P4's two ticks through [Top Apps](https://github.com/joaofnds/flightdeck/blob/ab072fd549bc973bd838aa2511a62bbdf9ed3dcf/desktop/src/live_files_rankings.rs), the [Apps list](https://github.com/joaofnds/flightdeck/blob/ab072fd549bc973bd838aa2511a62bbdf9ed3dcf/desktop/src/live_files_app_list.rs), executable rows and links, open and sealed. Each hold must agree with the exact tick, including after a resize. The two held cards must show 100% and 0% respectively.
- **R6. Tell the user when recording stops (B6).** Publish the latest sample, append, durable seal, backlog age, lost counts and reason from [files mode](../collector/src/files_run.rs). Repeat current state after missed notifications. After one good tick, stall writes, fill the status pipe, fail an interface scan with disk space available, fill a disposable volume and crash the recorder repeatedly. Verify distinct states while visible and hidden, bounded logs, retry and recovery without resetting healthy sources. Measure append latency against tick deadlines. Add a bounded writer queue only if slow I/O causes missed deadlines and a prototype accounts for memory, backpressure, ordering and the extra uncommitted window.

### R4 verification

**Width and membership.** The [rollover probe](../recording_files/src/bin/incident_rollover.rs) reduces the exact ticks independently. On `682120b7`, the open reads found one of five Open Files spans and three of nine CPU spans without a gap. The open-part fix in `9f3dedd0` was already present at the R4 starting revision. On `5aa8be17` all 56 comparisons matched on fresh and warm reads before and after sealing. The 44-tick recording gave all five spans at 300 and 600 pixels. The 90-tick recording gave all nine at 360 and 568 pixels. The CPU baseline counts as a tick and leaves its value absent.

**Partial builds.** The [125-part test](../recording_files/src/read/levels_tests/coverage.rs) put the only spike in part 121. The starting reader reported 120 at part 119 instead of 999. The hour had omitted five inputs and the day had inherited that hour. The [source checks](recording-format.md#verifying-the-inputs-of-a-summary) now preserve line sums, peak identities, counts, App CPU and elapsed totals at every level through sealing, restart and rebuild. Replacing a minute under an unchanged name also invalidates otherwise complete summaries. The [held page](https://github.com/joaofnds/flightdeck/blob/ab072fd549bc973bd838aa2511a62bbdf9ed3dcf/desktop/src/live_incident_tests.rs) refreshes after replacement with a watch and when polling above its 16-file limit.

**Cost and limits.** With one machine line and one App measure, the partial day and hour required 127 file opens cold and two warm. The read charged 279,125 bytes against the separate 32 MiB fallback allowance. One byte less than the measured requirement failed the read without returning a prefix. This measures retained payload. R7 still needs whole-process measurements. A midnight exact read opened two minutes and one manifest, then reused all three. Sealed files must be immutable and replaced atomically. Copies can require finer reads. A reader can report lost sources only when some evidence survives.

**Review.** The [R4 work record](https://github.com/joaofnds/boards/issues/516) covers the independent findings and regression cases. A request cutting both edge spans previously counted 54 ms of App CPU over nine seconds. The chart and ranking now agree on 105 ms over ten. The [damage cases](../recording_files/src/read/gaps_tests.rs) cover races, lost inputs, incomplete open prefixes and intact alternatives. A recovered source counts once. An unrecovered loss sets `Points::incomplete()` even for an App-only read. The [R5 checks](#r5-verification) cover how the surviving readings display that loss.

**Integrated verification.** On `543974fd`, `just check` passed with 1,935 workspace, 1,282 desktop and 1,317 automation test executions, plus the text backend and bundle checks. Both optimized `just test-recording-capacity` tests passed.

### R5 verification

**What the user sees.** A measured zero stays zero. A missing baseline or a refused reading alone leaves a gap. A value with incomplete evidence shows a subtotal. The [App tests](../recording_files/src/read/apps_tests.rs) distinguish two refused energy readings, an idle process paired with a refusal and two idle processes. Other and the rankings retain the counts. A damaged measure leaves the [held App and executable](../desktop/src/live_files_hold_tests.rs) with a reason while the intact measures remain usable. A denied process sweep qualifies the total without adding that PID to every App.

**Two ticks in one second.** Before the fix the first held card showed 50%. The [window test](../desktop/src/live_files_hold_tests.rs) now shows 100% and 0% on the two Top Apps cards, including after resizing to spans. It clicks through the Apps list and executable rows and repeats after sealing. The chart labels the shared point `50% combined`. The [incident report](../recording_files/src/bin/incident_read/tests.rs) keeps two ranks a nanosecond apart. It refuses identical wall timestamps because its rank rows carry only wall nanoseconds.

**Collection and storage.** The [collector cases](../collector/src/files/fill/coverage_tests.rs) retain the 257th disk as one loss. With 4,097 inputs and three status values, 4,093 inputs fit. The counter reports all four displaced or omitted inputs with no allocation during the fill. The [Receive card](../desktop/src/live_files_projection_tests.rs) distinguishes two resets, one recovered idle interface and two idle interfaces. The [format](recording-format.md#counts-behind-a-reading) adds optional counts. In one synthetic minute with 400 Apps present on every tick, the member column used 1,516 stored bytes and the line counts used 168 of the file's 10,210 bytes. The repetitive fixture cannot predict daily storage.

**Review and limits.** The [work record](https://github.com/joaofnds/boards/issues/517) covers the independent findings. The reader checks saved group membership against each tick, preserves source identity when counts fail and marks surviving values in spans with a lost part. Timeline cells and the [Data table](../desktop/src/live_chart_inspector.rs) keep the loss with the corresponding value, mean and peak. The all-unknown [baseline](phase-0.md) now returns no mean for the tick or the range. Older minutes can retain unknown counts without their original causes. Missing source files cannot reveal how many ticks they lost.

**Read cost.** The [older-minute regression](../recording_files/src/read/apps_tests.rs) first exceeded one minute's share of the 32 MiB fallback budget. Reducing dense rows before caching brought it to 319,757 bytes. A separate run extended the fixture to 60 minutes with both new minute columns removed. It returned 360 ten-second points, 400 Apps and 1,440,000 measured CPU observations with 19,185,420 bytes charged. This covers one measure. The [125-part fallback](../recording_files/src/read/levels_tests/coverage.rs) charged 320,125 bytes with 127 file opens cold and two warm. All 56 rollover comparisons matched. R7 still needs whole-process costs and interaction times.

**Integrated verification.** On `69fd1d87`, `just check` passed with 1,960 workspace, 1,299 desktop and 1,334 automation test executions, plus the text backend and bundle checks. Both optimized `just test-recording-capacity` cases passed.

### R6 verification

**What the user sees.** The [desktop supervisor](../desktop/src/recording_process_policy.rs) reports a stall after three seconds without progress, allowing two missed one-second samples. It distinguishes a write still in flight from silence after a completed tick. Settings shows the latest sampled, appended, checkpointed and sealed tick, the oldest pending work and the run's losses. A failed network scan leaves other sources recording. The [status protocol](recording-format.md#how-the-app-runs-the-recording-process) preserves the old command-line transitions. A reader that opts in gets a full snapshot on both sides of each write.

**Faults.** A private build of `faea34f5` delayed the second append for four seconds just before writing and gave the next two interface scans a one-byte buffer. The GPUI test saw “Recording stalled while writing tick 2 for 3 s” with no window. The notice appeared on opening. Both failed scans produced one diagnostic in total and a network warning. The same process recovered by tick 9, with four skipped ticks still shown. The [pipe test](../collector/tests/files_state.rs) kept the pipe full through two writes verified on disk, then observed recording again without a new transition. An ordinary write refusal reported a gap, and freeing a disposable volume after a full-disk pause resumed recording on a new wall minute.

**Supervision.** [Window tests](../desktop/src/collector_lifecycle_application_tests.rs) suspended and resumed the same child twice, with the window open and closed. A suspended child could have a nonzero PID from `waitid`. Checking whether the event describes an exit prevents the supervisor from killing a suspended recorder. After three quick kills with no window the supervisor stopped retrying. Opening the window and clicking Retry started a recorder that appended a sample.

**Cost and decision.** During local checks on Mac17,8, macOS 27.2.1 and Rust 1.98.0, the release collector at `faea34f5` appended, checkpointed and sealed 65 of 65 scheduled ticks. The longest append took 16.24 ms. None began late or crossed the next one-second deadline. Peak time awaiting confirmation was 30.05 s. The 131 progress reports used 6,514 bytes in total. The collector averaged 2.08% of one core after warmup. Possible PID wrap prevented a missed-process estimate. Keep synchronous appends. Only the deliberately delayed writer crossed a deadline. This short run cannot establish performance under sustained disk pressure or meet the R7 measurement requirement.

**Review.** The [work record](https://github.com/joaofnds/boards/issues/518) covers the failure cases. A checkpoint failure now counts a sample that could not be written. Late confirmations and final seals survive the error report. With a 61-second delay inside the second append, the watchdog reported the overdue checkpoint. The final snapshot showed tick 2 appended and sealed, with only tick 1 confirmed by the checkpoint worker. The failed run still reported the slow append. A newly pending seal ages between passes. A malformed success cannot clear a gap, and losing the outcome line cannot hide a delivered pause or keep resetting the stall timer.

**Integrated verification.** On `faea34f5`, `just check` passed with 1,976 workspace, 1,308 desktop and 1,343 automation test executions, plus the text backend and local bundle checks. Both optimized `just test-recording-capacity` tests passed. These checks cover an isolated build. The installed agent and the default recording pipeline were left unchanged.

### Switch decision

**The switch shipped. R7 remains open.** The [installed checks](#installed-observations) showed the app using one files collector. The separate persister (`682120b7`) and ring (`ac39a372`) are gone. The desktop and collector ship together. Startup leaves earlier recordings alone (`7f8b161c`).

The [switch record](https://github.com/joaofnds/boards/issues/385#issuecomment-7866016316) closed with partial evidence. The owner later [accepted the login change](https://github.com/joaofnds/boards/issues/385#issuecomment-7866703641) without rebooting. The memory, CPU and presentation checks still require their own results.

**R7. Verify the recording and display together (D1).** Apply [B1–B8](architecture-audit.md#blocking-the-default-switch), P1–P5, R1–R6, Q1–Q2 and the [measurement contract](#measurement-contract) to one isolated candidate. A passing test on one revision cannot fill a gap on another. Keep the [release checklist](r7.md#release-checklist) alongside the reports.

- Use the [R7 suite](r7.md) for the incident (`just r7`), visible CPU (`just r7 motion`) and 20-trial interaction series (`just r7 ranked`). Repeat the incident while sealing and changing views. Verify actual presentation and freshness on ranked Overview and Apps at 15 and 60 minutes.
- Check [recorder and builder memory](#recorder-and-builder-memory), desktop and simultaneous peak footprint, and recording and window CPU. Test high process limits, sleep, delayed writes and synthetic capacity. Reserve the controlled hour of builds for a suitable load Mac. Keep heavy loads off the development Mac.
- Run the [check and capacity jobs](../.github/workflows/check.yml). Inventory the packaged helpers and dependencies. Preserve the desktop pins and verify independence from the ring, persister, Store and Polars. Check for one collector, files-only page reads, bounded logs and recovery after three quick recorder exits. Keep the operating diagram and usage guide in sync.

Silent loss, a mixed view, inaccessible retained history without recovery, a missed limit or an unmeasured case prevents an R7 pass. [O1](#installed-observations) covers installed behavior, daily bytes and awake tick loss. C2 checks discovery against independently counted starts. O3 covers longer ranges. Installation, publication and changes to a running monitor require separate authorization.

### R7 incident and release decision

**Earlier event loss.** On `6b2c6965`, under [intermittent light builds](https://github.com/joaofnds/boards/issues/520#issuecomment-7797766250) the hidden desktop met its CPU budget. The recorder kept all 307 ticks but dropped 169 starts and 170 exits at tick 265. The controlled hour of builds still needs a suitable Mac. Keep that load off the development Mac.

**Earlier candidate.** On `570de3e4` one hidden desktop used at least 329.347 ms of CPU in less than 300 awake seconds during a build on Mac17,8. The allowance is under 300 ms in any five awake minutes. The [single-agent measurement](https://github.com/joaofnds/boards/issues/520#issuecomment-7766708505) rules out that candidate. The [comparison](https://github.com/joaofnds/boards/issues/542#issuecomment-7769429586) also saw the failure after a single close. Repeated reopening is unnecessary to reproduce it. The result on `948ba6ff` is unknown.

**From Live to history.** On `948ba6ff`, a release build with automation showed both [jobs named `fd_probe_pair`](../collector/src/bin/incident_workload.rs) running together. Ten minutes after exit a fresh desktop found the same two kernel IDs in the ordinary recording. The heavier job accounted for 200.032 ms of measured CPU against 17.319 ms for the lighter one. The parent measured lifetime totals of 205.959 ms and 23.786 ms respectively. The desktop identified the heavier job and correctly marked both lifetime totals unavailable.

**What survived the seal.** A separate run recorded the pair in ordinary mode and with a second collector using `--trial-exit-cpu` in a private directory. Both saved the same two identities. In each recording the [incident reader](../recording_files/src/bin/incident_read.rs) returned identical sorted results from an open snapshot, after sealing and after shutdown. The ten-second interval included 20 process rows, two starts and two exits.

The desktop held one second while switching between Overview and Apps 35 times across publication. All 70 state checks reported a visible window and the same selection. The Apps captures before and after matched byte for byte, with two instances and a 4.4% CPU subtotal. Returning to Live cleared the hold. These checks cannot rule out a transient between samples or measure the time to the first visible frame.

**Ten minutes after exit.** A fresh desktop opened each recording. Both searches found the same two kernel IDs. All four process details matched their respective snapshots from before sealing. Holding the same second in the reopened trial again showed two instances and 4.4% CPU with partial coverage.

| Job | CPU located in sampled intervals, both recordings | Lifetime CPU, private trial | Parent's independent `wait4` |
| --- | ---: | ---: | ---: |
| Heavier | 234.214 ms | 240.288 ms | 240.568 ms |
| Lighter | 31.414 ms | 37.347 ms | 37.346 ms |

Each job had nine measured changes and one missing baseline. Ordinary history reported partial coverage and no lifetime total. The heavier job's trial system counter was 0.280 ms below the parent's. The difference remains unexplained. Neither job was reaped immediately. Across the whole run the ordinary collector estimated 14 missed starts out of 1,671 and the trial estimated 18 out of 1,701. Both captured the pair. This comparison cannot establish general discovery coverage or single-recorder cost.

**Coverage across widths.** The [rollover check](phase-0.md#independent-controls) found all five file-count spans at 300 pixels and all nine CPU spans at 360 pixels. First values, peaks, peak times and counts matched the 600- and 568-pixel controls respectively. All 56 span comparisons agreed across fresh and repeated reads before and after sealing.

**Local checks.** On `948ba6ff`, `just check test-recording-capacity` passed, including regression tests for each of [B1–B8](architecture-audit.md#blocking-the-default-switch), the local bundle check and both optimized recording capacity cases. The bundle contained only `collector` and `recording_build` in Helpers. All three executables matched their release binaries byte for byte and linked only system libraries. The desktop dependency stayed at `c4ef90c5`. The [block 0.1.6 warning](https://github.com/joaofnds/boards/issues/508) remains.

**Process events.** At tick 265 the tracker ran out of room. A replay of 16,723 attempts in one tick reproduced the 169 dropped starts and 170 dropped exits. The same attempts across two drains lost none. All admitted events survived sealing. The original counts cannot tell us how many distinct jobs ran or why the attempts accumulated.

The [tracker, writer, reader and recovery](recording-format.md#bounds-and-what-the-writer-does-at-each) share one limit of 20,736 events per tick. The [admission test](../collector/src/tracker/tests/admission_tests.rs) replays the counts of seven ticks that overflowed at 16,384, the largest with 20,459 events. The [capacity test](../recording_files/src/lifecycle/tests/capacity.rs) checks that a full tick and its successor survive a restart.

**Interactions are within 100 ms.** On `587f6273`, `just r7 ranked` timed 20 trials of each switch, hold, scroll and hover of Everything and Apps at 15 and 60 minutes, over an hour of 1,000 generated processes, on Mac17,8 with macOS 27.3 on AC power. None missed. The slowest p95 was 83.4 ms, a hold of Everything at 15 minutes, and the slowest single trial 92.9 ms, a switch to Apps. The desktop peaked at 381 MiB and every process together at 388 MiB, sampled every 50 ms. Before that commit a scroll of Everything over an hour had a p95 of 101.5 ms, since taking the large graph out of view read the hour again. The timings end at the CPU frame, so presentation is still open.

**Outstanding R7 evidence.** On a suitable test Mac, use one pinned candidate for [B1–B8](architecture-audit.md#blocking-the-default-switch) and the full [measurement contract](#measurement-contract). Include the isolated agent on AC and battery, sleep and wake, the controlled build hour and actual presentation on ranked Overview and Apps. Check [discovery](process-discovery.md#c2-a-build-with-known-descendants) against independently counted starts. If the event list fills, distinguish repeat observations and long intervals between drains from distinct jobs before reconsidering capacity.

### R7 private preflight

**Preflight incomplete on this revision.** The [preflight record](https://github.com/joaofnds/boards/issues/520) covers `3953649b` on Mac17,8, macOS 27.2.1, Rust 1.98.0 and AC power. The figures below come from that revision unless explicitly marked otherwise. The short trials support continued private work. They do not establish the paired workload, presentation or battery budgets.

**Package.** A reused build of `bf50abeb` passed validation with 82,871,664 bytes of retired executables still in Helpers. Rebuilding the same output with `3953649b` left only `collector` and `recording_build`. The [packager](../desktop/src/bundle.rs) refuses unknown helpers, redirected output paths and competing builds. It checks the identity of each retired executable before removing it. An interrupted staged copy can be rebuilt. The bundle and build executables matched byte for byte. All three linked only system libraries. Neither lockfile listed Polars, persister, ringbuf, shared_memory or store. The desktop pin stayed at `c4ef90c5`.

**Local checks.** An isolated archive passed `just check test-recording-capacity` with 1,981 workspace, 1,321 desktop, 1,356 automation and two optimized capacity test executions, plus the text backend and bundle checks. The desktop still reports the [block 0.1.6 warning](https://github.com/joaofnds/boards/issues/508). The test bundle ran directly with private `--files` roots. No login registration, installation or publication.

**Recording and viewing.** The packaged app started one collector child in each sampled mode. I used `proc_pid_rusage` every 250 ms, converted CPU time with the Mach timebase and read the lifetime maximum physical footprint at the last sample. The simultaneous footprint is the largest sampled sum. The hidden and visible trials used separate runs of the same bundle. Other checks ran concurrently.

| Observation | Result | Limits of the observation |
| --- | --- | --- |
| Direct `--agent`, 63.6 s sampled | Desktop 0.026% of a core and 15.3 MiB peak. Collector 2.56% by its meter and 34.8 MiB peak. Simultaneous 49.5 MiB. | All 65 ticks durable with no slips. The collector missed 389 of 5,220 starts (7.45%) with zero full-list drops. This warrants a controlled comparison against the 5% build target. Track discovery in [#386](https://github.com/joaofnds/boards/issues/386). |
| Agent failure | A 1,048,577-byte log was trimmed to zero. Three quick helper exits stopped further launches. Hidden CPU was 0.025% for 20.2 s after the stop. | GPUI tests exercised Retry. Direct agent launch omits launchd and real window restoration. |
| Timed Overview, 1,320 × 900 points | Desktop 0.90% of a core over 61.1 s and 230 MiB peak. Collector 2.36% by its meter. Simultaneous 252.9 MiB. | 66 ticks and 66 chart draws. The last 64 reported p95 tick to watch of 27.65 ms, watch to draw of 6.36 ms and paired total of 32.68 ms. Actual presentation remains unknown. |
| Standalone collector after checks | All 65 ticks appended, checkpointed and sealed. Zero slips. 2.64% of a core, 28.3 MiB peak, 794,624 bytes written and 536,327 bytes in minute files. | 142 of 142 starts detected. Last scan read 670 processes with 354 refusals. No inference about a day or sustained churn. |

**Storage and reads.** With 1,000 generated processes and 25% changing, the format estimated 1,582,078,790 bytes per day, above the 1.5 GB goal. The estimate repeats templates. O1 needs actual daily retention and writes. Two builds from 60 minute files and two from 24 hour files produced identical outputs within each pair, with no reported omissions. Peak builder footprints were 31.2 and 15.6 MiB respectively. Sealing three synthetic minutes with 8,000 changing processes took 12 parts and peaked at 28.3 MiB for the benchmark alone. Neither this nor host limits of 12,000 and 8,000 establish full collector capacity. The [reader benchmark](../recording_files/src/bin/recording_bench.rs) at 1,320 pixels with one thread and App seconds gave 31.5 and 99.1 ms p95 over 20 warm reads of 15 and 60 minutes. The same benchmark binary during earlier checks gave 30.5 and 121.9 ms. These timings omit presentation and use a separate App read path.

**Incident and recovery.** The [phase 0 recipes](phase-0.md#reproduction) produced identical sorted open and sealed reports, and identical raw and paged details, for both name orders and the same-name pair. The ordinary recordings had no sampled change for 16 early jobs using 777.71 ms of parent-measured CPU. The opt-in trial matched all 34 verified lifetime totals to the probe by PID, unique ID and version. Keep those trials separate. During a seal the hidden automation window switched between Apps and Overview and between 15 and 60 minutes twelve times. All 16 jobs appeared in both reads, each without a baseline. The final offscreen frame settled. Both rollover fixtures matched all 56 bucket comparisons.

### R7 workload and interaction measurements

**Limits of this run.** The standalone candidate stayed within the CPU and memory budgets at 1,000 forks/s in one minute on AC. The process-limit fixture covered only part of the recorder. The desktop timer excludes display presentation.

**Short jobs.** The comparison used the packaged release collectors from `84ad1965` and `3953649b` on the same Mac. Each recorded 64 ticks. About 1.5 seconds after launch the same [generator](../collector/src/bin/forkrate.rs) started a 60-second run with 6 ms children. CPU is the change in collector user plus system time over that minute divided by elapsed time. Peak physical footprint is the lifetime maximum at the last sample. Misses are the collector's marker counts for the whole host. A PID wrap prevents counting misses.

| Revision | Requested forks/s | Forks completed | CPU, one core | Peak MiB | Missed starts |
| --- | ---: | ---: | ---: | ---: | ---: |
| `84ad1965` | 1,000 | 60,000 | 3.73% | 45.41 | Unknown |
| `3953649b` | 1,000 | 60,000 | 3.70% | 44.25 | 10 of 60,144 |
| `3953649b` | 100 | 6,000 | 3.24% | 27.20 | 33 of 6,124 |
| `3953649b` | 1,744 | 104,640 | 5.11% | 52.38 | Unknown |

All four runs made 64 ticks durable with zero slips and zero events dropped from a full list. The 1,744/s trial used two generators at 872/s. These runs used the former 5% one-minute ceiling at rest and at 1,000/s. They were too short to check the [five-minute limit](#recording-cpu). The workload alone and both 1,000/s runs completed 60,000 forks, with 3,022, 3,883 and 4,144 forks finishing after the next scheduled start respectively. An earlier baseline overlapped two synthetic collectors and was excluded. The repeat checked for competing collectors and builds at both ends. One pair cannot establish a speedup.

**Build discovery.** Building the same collector with two jobs into separate empty targets took 13.04 s alone, 13.13 s alongside the baseline and 13.05 s alongside the candidate. All three builds produced identical binaries. The collectors found 360 of 360 and 348 of 348 host starts respectively. Both made 15 ticks durable with no slips or full-list drops. This short build cannot explain the earlier loss during concurrent checks or establish discovery over an hour of builds.

**Process limits.** Two simultaneous release fixtures supplied a list of 12,000 processes with 8,000 readable, replacing zero or 80 identities per second. Numeric and identity reads were synthetic except for the collector itself. The tracker watched the actual host. Both fixtures made all 210 ticks durable without slips. Peak collector footprints were 50.8 and 49.8 MiB respectively. Whole-run CPU was 4.47% and 5.35% of a core during overlapping work. Repeat in isolation with the tracker under load.

Each fixture stopped with 13 sealed parts and two older parts still open. The packaged collector reopened copies of each recording and sealed the remaining parts, leaving all 15 original parts sealed. Rebuilding from those parts peaked at 41.2 and 43.3 MiB for hour files and at most 20.7 MiB for day files. The hour summaries reported zero omitted inputs, columns or Apps. The [ranking cap](recording-format.md#the-tables-rows-are-capped) excluded 5,339 and 21,866 process groups respectively. These summaries cover only 210 seconds. Keep the underlying minutes when investigating individual groups.

**Desktop interaction.** A separate release build with automation on the same revision opened 61 complete minutes produced by the [benchmark generator](../recording_files/src/bin/recording_bench.rs). The fixture used its minute writer with current timestamps, 1,000 processes and 25% changing. The newest minute came from the live collector with fewer readable processes. Two synthetic capacity runs shared the Mac. At 1,320 × 900 points, the test alternated between ranges 20 times in each direction per page. After each switch it held a generated second and returned to live. All 160 measurements completed on the requested page. Every hold returned the requested second. Peak reported footprint was 585.1 MiB. The session reused the page cache without controlling it.

| Page and destination | Range switch in ms, median / p95 / max | Hold in ms, median / p95 / max |
| --- | --- | --- |
| Overview, 15 minutes | 13.45 / 16.51 / 16.77 | 13.77 / 15.78 / 15.83 |
| Overview, 60 minutes | 43.04 / 44.40 / 44.67 | 26.39 / 35.57 / 38.73 |
| Apps, 15 minutes | 27.57 / 28.91 / 29.45 | 32.78 / 34.42 / 36.52 |
| Apps, 60 minutes | 38.49 / 41.41 / 59.00 | 47.23 / 51.59 / 54.63 |

The [timer](../desktop/src/live_resume_metrics.rs) ends at CPU frame completion. A separate 60-minute Overview probe after 61 seconds minimized took 43.06 ms and advanced the reported second by 61. Neither probe establishes actual presentation or what a user saw first. On shutdown after the interaction series, the collector left one earlier part open. The next launch sealed it.

### R7 delayed writes

**Delayed write.** A separate instrumented build delayed the first write of the second append by four seconds. The undelayed control kept all 12 ticks. The delayed append took 4,005.66 ms and crossed one deadline. The recorder reported four lost ticks and resumed at tick 7. Disk reads returned exactly ticks 1, 2 and 7 through 14, then all eight ticks of the next run. This checks gap reporting and recovery. It does not measure storage contention or the installed desktop warning.

**Remaining checks.** Verify the app's return after a crash and its failure reporting on an isolated test Mac. Alternate baseline and candidate runs on battery and AC. Include sustained builds for an hour, sleep and wake, delayed writes and combined resource costs with the app hidden and visible. Verify first and presented frames for all ranked interactions at both ranges after 1 minute, 20 minutes and over an hour hidden. Keep all 20 trials per condition including timeouts. Repeat the incident on that candidate.

## Phase 3. Historical queries

**Owner and scope.** The desktop lead owns [dashboard requests](../desktop/src/live_dashboard.rs), the [files chart](../desktop/src/live_files_chart.rs) and publication of the visible view. The reader owner supplies bounded results. Leave acquisition and drawing rules alone.

- **Q1. Keep input responsive (S1, I4).** Start with P4's query. Give a background worker sole ownership of its reader, with one active and one replaceable pending request. Cancel obsolete work between bounded chunks. Identify source generation, route, range, resolution, selection and request sequence. Reject late completions. Cap decoder, cache and replacement-view bytes together, including all open runs. Delay an old read, scrub, scroll and switch repeatedly. Verify input still works, memory stays bounded and the newest request wins even while ticks arrive. Measure discarded work and latency through presentation.
- **Q2. Publish one consistent view (B8).** Validate a new source by reading its requested page before exchanging the source label, links, exact hold, range, plots and coverage together. An unreadable day under a valid root must preserve the prior source and hold. Keep the last consistent view while a visible window waits, marking pending previews. On reopening a live window suppress stale content until the first fresh view is ready. Test every frame during rapid hovers across gaps, failed opens and out-of-order completions. Check pinned and live reopen separately. Loading time counts toward the deadline.
- **Q3. Remove repeated work (S1).** Migrate remaining routes off synchronous file work in render, navigation and watch callbacks. Cache immutable parts by generation and extend the active part only for appended rows. Reuse rankings and one App list. Fetch visible series and required readouts only. Compare exact results with full recomputation across every route, including source changes. Trace reads and joins off the UI thread, test cancellation during shutdown and run the interaction matrix. Retire each displaced path after parity.
- **Q4. Reach retained time (S2, I4).** The [ordinary picker](../desktop/README.md) gained history through one week in [0.6.0](https://github.com/joaofnds/flightdeck/releases/tag/0.6.0) (`59619000`). From Live, find the leading App at a six-hour-old spike and verify the same exact selection across pages. Retain the tests for absolute time, pan, zoom, previous interval, return to Live, sleep, midnight, repeated local time and expiry during a hold. Vary retention below 15 minutes and beyond a month. Use controlled sessions for the 30-day preset and deterministic functional and capacity checks through 90 days. Track ranked latency and memory in [O3](#o3-ranked-history).

### Q4 private verification

**Original controlled trial.** In `7127f3e4`, [`range extended`](../desktop/README.md) enabled the longer picker for one session. The recording's retention limits each choice. Use summaries to find activity, then pin a second to inspect it. Zoom to an hour or less for exact App and process group peaks and whole-interval group coverage. The picker accepts a local date and time and asks for the UTC offset when a clock reading repeats. Earlier and Later move half a window. Previous interval moves back a full window. Zoom keeps the selected reading.

**From Live to an older App.** The [desktop tests](../desktop/src/control_tests.rs) found Alpha leading six hours earlier, just before midnight, when it was absent from Live. The same second survived the move from Overview to Apps and zoom. Live returned to the latest tick. A sparse 90-day fixture reached the oldest second by dragging. The [recording tests](../desktop/src/live_files_open_tests.rs) distinguished both occurrences of 02:30 in Madrid, showed no reading in the gap and removed a held reading when it expired. On that trial build a fresh `flightctl` session restored the former one-hour limit.

**Sleep and wake.** A [single-run replay](../recording_files/src/stated.rs) skipped 7,200 seconds across Madrid’s repeated hour. In a controlled six-hour window the first 02:30 showed 51°C. The second 02:30 fell during sleep and showed no reading. The first and last sleeping seconds also stayed empty. Go selected 70°C at wake and Live followed the newest tick at 71°C without changing the six-hour range.

**One week of summaries.** Prioritize the last few hours, a day and a week for everyday investigation. The recording’s retention period determines how far back the user can go. In a seven-day replay, asking for 30 days showed seven. Three recorded seconds per ten-minute span populated all 1,008 spans. The chart, peak table and CPU rankings agreed with day summaries, with hour summaries and with minute files alone. Selecting the 97°C peak led to the same second in Overview and Apps, with Render leading at 95% CPU. Live returned to Editor at 20%.

**Long-range boundary.** Adding one populated minute on each of the preceding 83 days produced a 90-day range with 251 populated hours. The oldest day was inspectable and the same peak remained selectable. This checks navigation and summary accuracy. Dense 90-day capacity remains unmeasured. Keep cold ranked timings in [O3](#installed-observations) and the [private results](https://github.com/joaofnds/boards/issues/463) separate from release acceptance.

### Live motion and inspection

**In 0.6.12.** Live continues under a stationary pointer (`0eed10ea`). A hold fixes the selected time. Drag across a line chart at one-second resolution or use Shift with the arrow keys to compare two readings. Each visible line shows the endpoints and the change, in percentage points for percentages. A missing or incomplete endpoint leaves the change unavailable. On summary charts a drag zooms. [Clear or Escape](../desktop/README.md) returns to Live if the comparison started there.

**Shared timing verified in a controlled window.** At `948ba6ff`, [flightctl](../desktop/README.md) reported the same time offset for moving plots in all 28 samples across Overview, GPU, Memory, Storage and Energy. The held GPU, memory, disk and power readings matched after reopening.

**Inspection preserved the peak.** At `9458f941`, a private collector replayed 20% CPU, a three-second 100% burst, seven seconds at 70% and a missing reading. With motion on and off, hover, hold, changing from one to five minutes and reopening the recording identified the same peak tick within each run. All 27 displayed seconds matched the saved chart. Live resumed at the newest reading. On that build motion stopped during hover, hold and minimization. Four sampled images showed the burst moving left without losing its shape. Both modes left a break at the missing reading.

**The one-minute view exceeded the CPU budget.** With the stock collector on Mac17,8, the one-minute Overview used 6.1–11.6% of one core with motion and 0.6–1.3% with Reduce Motion. All four eight-second intervals with motion exceeded the [3% target](#measurement-contract). At the default 15-minute scale with partial history, the desktop used 2.2–2.7% with motion. These short comparisons used a visible 1,320 × 900 window at 2× scale. Focus changed during measurement. In the one-minute view, motion raised desktop interrupt wakeups from 10–15 to 113–119 per second. Whole-Mac GPU activity varied in both directions. Foreground acceptance and physical frame delivery remain unverified.

Animate the arrival of a completed point and the transition between ranges so a burst stays easy to follow. Keep labels legible, units visible and series colours tied to identity as Apps change rank. A new tick should draw attention to what changed without making the whole dashboard flash or shift.

Keep motion in the presentation layer. Follow the [chart decisions](chart-research.md#decisions) on even time, complete spans and gaps. Show the latest value and its age as soon as the reading is available. The trend can still end at the last complete span. Never invent intermediate measurements, move an old peak to a different time or draw through a gap. A hold stops the timeline at the selected reading. Returning to Live goes straight to the newest available data without playing back the intervening ticks.

**How to evaluate it.** Watch a quiet interval, the [three-second burst](#phase-4-investigation) and a sustained load on the same scale. Check that motion continues under hover, pauses on hold and responds to a range change. Check that the selected time still identifies the same saved reading. Compare successive frames for jumps, flicker and delayed updates, then compare CPU, GPU, energy and wakeups with motion disabled. Respect macOS Reduce Motion and stop animation work when hidden. The same values, gaps and controls must remain available with motion off.

### Q1 verification

On the files Apps page, selecting a process group shows measured and unavailable CPU sample counts. The [worker](https://github.com/joaofnds/flightdeck/blob/ab072fd549bc973bd838aa2511a62bbdf9ed3dcf/desktop/src/live_incident.rs) owns the incident reader. It checks cancellation before opening and between pages of at most one part and 256 observations. A blocked read can still delay the next request. The window retains one active request and only the latest replacement. It accepts a final answer only for the current sequence, even if a user returns to the original selection.

The query includes the source generation, route, interval, resolution, group and exact reading when held. An append inside a dragged interval can change the answer without changing a plotted span. The [reader](../recording_files/src/read/open_cache.rs) counts contributing ticks by part, including a partial leading minute. Ticks outside the interval leave that selection alone. Chart preparation and this revision check still run on the window thread. Q3 covers the remaining reads.

On a Mac17,8 running macOS 27.2.1, the release build with automation recorded privately while displaying a 1,320 × 900 point window at 2×. The last collector tick read 699 processes in each trial. Time ran from sending the control command to the first captured frame showing the expected count, using the window server's display timestamp. Two group selections at a held second displayed 19 and five measured samples in 39 and 19 ms respectively.

In a separate build, the first worker paused 700 ms after reading one page. During the pause the test changed groups, scrubbed, scrolled both ways, switched to CPU and back, changed ranges and selected a final second. The open file grew and the window continued rendering. The controller replaced nine pending requests and discarded one completed page. The final selection displayed five measured samples and zero unavailable 523 ms after the last input. These trials do not establish percentiles. A later refresh briefly displayed the loading message again. Q2 covers continuity during refresh and failure.

With eight open runs, 3,500-byte App names and five measures, one chart reader retained 117,855,960 heap bytes on its first read, down from 466,017,112 at `8c5a0890`. It returned all eight identities on the second read. Keeping two decoders costs additional reads after eviction. A set of open chart points above 32 MiB fails the read.

The [buffer budgets](../recording_files/src/read/incident/memory.rs) allow 501 MiB for one incident reader, 194 MiB for each of two chart readers' open decoders and retained points including replacements, and 32 KiB for requests and replies. The Q1 sum was below 849 MiB and is below 853 MiB with the memory of coalitions and 856 MiB with what started each process. With the external traffic of each process it is below 890 MiB. [P5](#p5-verification) adds the bounded search result. This excludes sealed chart caches, temporary ranking work, allocator overhead, rendering and other application memory. The largest desktop footprints sampled every 20 ms were 302 and 315 MiB respectively. Short samples can miss peaks. The release memory target remains unverified.

### Q2 verification

**The first visible reading matters.** The [page reader](../desktop/src/live_files_chart.rs) checks the requested page before replacing the recording. With an unreadable day under a readable root and two runs at the same second, the window kept the exact held run, its links, plot, range and source through the first draw and the next tick. A valid open showed the new values before a tick. Durations carry over. A dragged interval belongs to one recording and resets on a switch.

The [group view](https://github.com/joaofnds/flightdeck/blob/ab072fd549bc973bd838aa2511a62bbdf9ed3dcf/desktop/src/live_incident.rs) retains one displayed selection during a new coverage read. It marks an update in progress or a failed update and lets Go to latest cancel a requested pin. Frame tests crossed gaps in both directions, pinned a preview before and after the reply, switched from an interval to its final tick, replaced pending requests and recovered a failed worker read. An append between dispatch and execution changed both the plotted points and the counts. The [Q3 worker](#q3-verification) checks for that append before publishing the group. Opening another recording also drops cached open rows, so a failed open can cost a refill.

On show, a transient hover ends before the first read, even when the file watch wakes first. Tests advanced the live recording while hidden and verified the newest live reading or the exact pinned reading on the first draw. A failed refresh showed no old points. The CPU timer includes waiting for group coverage and ends before GPU presentation.

**The 100 ms p95 target remains unverified.** On Mac17,8 with macOS 27.2.1 and Rust 1.98.0, a release build with automation displayed Overview at 1,320 × 900 points and 2× scale. The final collector tick read 672 processes. After 1.63 seconds minimized, the first captured live frame advanced one second and the pinned frame retained its reading. From sending Show to the first window frame available to ScreenCaptureKit, the two trials took 567 and 571 ms respectively. From the app's show measurement start through CPU frame completion they took 18.1 and 13.5 ms. The capture interval includes the restore and any delay before capture resumed. It cannot establish what was visible during that gap. The [agent reopen workload](#measurement-contract) with longer histories and hidden periods remains pending for R7.

### Q3 verification

**One page read runs at a time.** The [page worker](../desktop/src/live_files_work.rs) takes the readers and watch while the window keeps the displayed page. A changed route or selection replaces the pending request. Wakes during a read request one further pass. Closing the window cancels work between files. A file already being decoded can finish. Opening a recording checks the requested page before replacing the old one.

The [reader](../recording_files/src/read.rs) reuses immutable parts by generation and extends an intact open part from its prior tick count. A change to the recording, retention cutoff, relevant labels or requested series can require a fresh read. Tests counted the process rows visited after an append and checked rankings when new App keys changed the order. The Apps page reuses the columns used to pick the first App only for that exact tick. A readout can request a measure without building a hidden chart's series.

**Private verification.** Across all 11 routes, [page tests](../desktop/src/live_files_chart_tests.rs) compared plots, readouts, rankings, App lists, groups and the selected reading with a fresh reader after an append and a recording change. A release build with automation loaded all 44 combinations of route, 15 or 60 minutes and 960 or 1,320 points wide, once live and once from a saved recording. The recordings covered only part of each range. The window kept its pin after a refused open and quit with a read pending.

**Immediate hover.** When the page already holds exact seconds, it can rank the pointed second in memory so the value and links follow the cursor in the same frame. The worker still checks the recording for changes, including loss of access, and can rank that second again. On a chart of spans the cursor waits with the prior values until the exact reading arrives.

**First frame exception.** A restored window waits for a worker before showing its charts. If macOS asks for a frame before reporting visibility, that first draw can also wait. This preserves [reopen freshness](#reopen-freshness). Ordinary navigation, watch callbacks and subsequent draws return without waiting for a file read. The [control counters](../desktop/README.md) check worker activity. They do not measure display latency or settle R7.

## Phase 4. Investigation

**V1. Explain a spike (S3).** The desktop owner connects existing charts, Data tables and inspection. Preserve the established drawing rules. Display the latest reading and age separately from a completed span. Distinguish representative samples, time-weighted means and exact peaks. Use exact lookup when App summaries lack the peak. Never label an average as an individual observation.

Inject three seconds at 100% among twelve at 20%. Watch the burst in Live. When all fifteen readings fall in one 15-second span, the trend should show 36% and the exact peak should remain 100%. Ten minutes later, find the peak at both widths, hold its exact tick and compare CPU, temperature, fans, App and process with the preceding interval. Return to Live and check that the latest reading agrees with the recording.

Retain the passing 90 °C legend control with an overlapping 60 °C run. Swap ranks of identical display names and verify visibility follows identity. Check pointer, keyboard focus, pin and unpin. Verify with a visible release build and the underlying records. Correlation alone cannot establish that heat caused a slowdown.

### V1 verification

In a visible release build with automation, Live showed three 100% readings among twelve at 20%. At the end of the span, Data showed the latest reading at 20%, the 15-second trend at 36% and the peak at 100%. A separate reader checked the recorded seconds. The private generator restarted during the wait. The replacement recording matched every byte of the earlier readings.

More than ten minutes after the burst, the 960- and 1,320-point windows both held the first peak at tick 36. Compared with tick 35, CPU rose from 20% to 100%, temperature from 60 to 90 °C and fan speed from 1,200 to 3,600 rpm. Kestrel and its worker each rose from 20% to 180% of one core. Returning to Live at each width matched the newest recorded tick. These synthetic readings demonstrate comparison across pages. They establish no cause.

At 450 points the [Data table](../desktop/src/live_chart_inspector.rs) held the 90 °C reading even when another run read 60 °C in the same second. The [App lookup](../desktop/src/live_files_peaks.rs) recovered Kestrel’s 180% peak behind the span mean. After two identically named Apps dropped out of the ranking and returned in reverse order, the same bundle stayed hidden. Pointer preview, keyboard selection and release of the hold passed.

### Memory and disk spikes

Two short jobs ran together in a visible release build with automation and ordinary recording settings. One touched 256 MiB of private memory. The other wrote and synced one file six ticks later. Both sampled their own macOS counters. More than ten minutes after recording stopped, the saved recording gave the same peaks and Find process matched both PIDs and kernel IDs. The rankings are subtotals because macOS refused some process reads.

**Memory.** App memory rose from 23.3 to 23.5 GiB at tick 6. The highest reading, 23.6 GiB at tick 17, came eleven seconds later. The job missed the ten largest Apps by resident memory. At the peak, sorting Apps by Footprint put it ninth. Moving between ticks 5 and 6 with the picker open kept the same ten Apps in place. Only that row changed at the displayed precision, from 1.6 to 258 MiB. The job also led CPU at tick 6.

That App had one process. Its recorded footprint rose from 1,638,736 to 270,221,840 bytes, matching its own readings. The writer's footprint stayed flat. Memory pressure stayed normal. macOS still charged the memory job for the pages after it released its buffer. Footprint alone cannot tell when a program stopped using memory.

**Two instances of one executable.** In a separate ordinary recording, one worker touched 16 MiB and the other stayed idle. After both exited, Find process returned both at the same held second. The [process card](../desktop/src/live_process_detail.rs) showed the first worker's footprint rising from 1.3 to 17.3 MiB across two held seconds. The other stayed at 1.3 MiB. Both workers' kernel IDs and all eight resident and footprint readings matched their own macOS measurements exactly in bytes. Use Back to results to compare instances without moving the hold.

**Disk.** Live and the saved Data table agreed on a device write peak of 34.8 MB/s at tick 12. Storage led to the writer at 33.5 MB/s of disk I/O. Its App history showed zero on either side. Find process kept the held second and reported 33,554,432 bytes written. That matched the worker's counter increase, the file length and the recorded row. The memory job wrote zero bytes that second. The device rate covers the whole Mac.

### GPU and power

A 22-second ordinary recording on an M5 Pro covered two separate bursts. One job submitted short Metal commands for four seconds. The other did intermittent CPU work for four seconds, then exited. The visible release build with automation showed both bursts in Live. More than ten minutes later, reopening the recording recovered the same peaks. Holding a second kept it selected across Overview, GPU, Energy and Apps.

**GPU.** Holding the highest Busy reading selected tick 8. GPU power also peaked there. The recorded active states summed to 391.9 ms over 1,001.3 ms (39.1%). The GPU used 216.4 mJ in that interval (216 mW). Metal independently timed 72.8 ms of this job's commands in the same interval. Other work can run concurrently, so those timings cannot divide the GPU total among Apps.

The job was outside the top ten for both CPU and process power. Searching by its known name found the right kernel ID and 2.7 mW of process power. The [collector](../collector/src/collector.rs) withholds per-process GPU time because the driver's PID can be reused. The job exited, but the exit notice at tick 11 lacked a verified identity. Find process reported no recorded exit for that identity.

**Power.** The CPU job led the measured Apps at tick 17 with 315 mW. Some process reads were refused, so the ranking was partial. Its own energy counter rose by 1.0707 J during the work. The five overlapping recorded intervals summed to 1.0710 J. The sampling boundaries differed. Find process confirmed the exit over the full range. The App's last interval at tick 18 showed 136 mW. Tick 19 showed no reading.

Whole-Mac power rose from 11.8 W at tick 17 to 15.0 W at the exit tick, then fell to 13.1 W. All 22 system readings were present. The peak of 20.8 W at tick 2 preceded both jobs. The recording establishes the timing of the fall, but cannot say how much the exit contributed.

## Phase 5. Coverage

Use the questions people bring to the timeline to prioritize depth within each source. What was using memory when pressure rose? Which processes were writing when disk activity spiked? Did a drop in energy use coincide with a job finishing, or did the readings stop? For each question, identify the machine reading, the App or process evidence needed to explain it and how far back both remain available. Show the limit when the recording answers only part of the question.

**C1. Inventory.** The acquisition owner maintains a row for each reading exposed by Activity Monitor, iStat Menus, the sysmon dashboards, System Information, Stats, TG Pro, Mac Performance Monitor, btop and TMOG, plus the fields needed by the three [incident questions](incident-reconstruction.md#decision-criteria-set-before-code-inspection). Record source, units, scope, cadence, identity, permissions, availability, measured cost, retention, replay check and owner. Mark each recorded with evidence, missing, or inaccessible with a tested reason. Each feasible missing reading needs a delivery owner. An inaccessible or deferred outcome remains open until its limitation is accepted.

The [coverage inventory](coverage.md) distinguishes private trials from ordinary installed recordings. The [reference comparison](coverage.md#menus-and-optional-views) identifies which readings depend on the device, a license or extra access. Confirm the remaining label-only fields against live menus before claiming exhaustive coverage. C1 can proceed while the [daily-use observations](#o2-daily-use) remain open.

| Acceptance and owner | Production change and deciding test |
| --- | --- |
| **C2. Processes** · acquisition (S4) | Separate missed discovery from lost accounting in E1. Exercise births during a sweep, immediate reaping and a build with known children. Test parent identity, event order, dropped notices and independently readable fields. Report starts seen over actual starts, full-buffer losses and CPU coverage separately. Meet the build target defined in phase 0. |
| **C3. Devices and sensors** · acquisition (S5) | Persist channel identity, units, confidence and freshness for temperature, fans, frequency, power, battery, thermal events, GPU and device inventory. Swap equal-size channels, fail one fan, reorder cores, change the hottest sensor and reconnect a source. Retry optional sources sparingly. Preserve unaffected readings and withhold unverified GPU ownership. Align throughput and thermal readings on a sustained workload. Verify on another chip family and a fanless Mac. |
| **C4. Files** · acquisition and history (I5, S7) | Measure unprivileged file and socket descriptor snapshots. Test known opens, rapid close and reuse, rename, a simultaneous independent copy and a denied process. At a held second, find the actual open files and sockets for each observed process, including after exit. Report snapshot misses and permission refusals. An open path alone supplies no transfer count. |
| **C5. Network** · acquisition and history (I5, S7) | At a held second, show bytes sent and received by each process that macOS reports without elevated access. Measure source cost and check each minute of a five-minute run against the [recording limit](#recording-cpu). Then test flow attribution under C7. Keep loopback, external interfaces and logical file writes separate. |
| **C6. Sensitive detail policy** · product and recording (S7) | Before persisting paths or endpoints, agree [what the recorder may keep](sensitive-detail.md), with permission, byte and expiry limits. Test the policy with synthetic data. State the oldest recoverable detail. A burst enabled after an incident cannot recover it. Leave privileged tracing outside this plan. |
| **C7. Overnight diagnosis** · reader and desktop (I5, S7) | Replay a concurrent upload, download, local traffic and unrelated copy from six hours ago, including short connections and reused identities. Show process, endpoint and validity interval where proven. Reconcile comparable totals, report unattributed bytes and avoid inferring that a particular open file supplied a flow without direct evidence. |
| **C8. Enforce privacy** · recording (S7) | With controlled sensitive data verify denial, revocation, stopping capture, redaction, expiry in all derived data and absence from diagnostics. Test expiry across failed seals. No sensitive source is enabled for users before this passes. |

After E3, a feasibility probe may measure which metadata is accessible on controlled local operations without retaining private details. Keep results separate from C4–C8 delivery. Repeat the E3 comparison for each source alone and together. Re-run the overnight transfer and slowdown investigations through the desktop. An inventory or a permission probe cannot close a delivery case. Queue new work for review when it changes the agreed scope.

### C3 verification

On 16 December 2026 a private release recorder on a Mac17,8 (M5 Pro, macOS 27.3)
saved all 72 ticks in two minute files. Replaying the [device and sensor evidence](recording-format.md#device-and-sensor-evidence)
found 18 core channels, both GPU channels, two fans and battery refreshes at ticks
1 and 61. All 63 CPU and 42 GPU temperature candidates gave usable readings.
The SoC maximum covered 164 of 165 candidates. Eight different keys supplied the
GPU maximum. A fixed sensor chosen at startup would have missed some of those peaks.

A single worker repeatedly hashed a 1 MiB buffer for 66 seconds. Each independently
timed one-second interval contained exactly one recorded tick. The first 15 intervals
averaged 5,628 MiB/s, 56.8 °C at the hottest CPU sensor and 1,878 RPM on fan 0.
The last 15 averaged 5,418 MiB/s, 65.5 °C and 2,404 RPM. Thermal state and pressure
stayed nominal throughout. The recording shows the fan speeding up as the CPU got
hotter. It cannot establish why throughput fell.

The recorder used 1.78% of one core with no slips. The SMC accounted for 2.29 ms
of CPU per second, up from 0.12 ms at `bd02bdb3`. Re-encoding the same two parts
without the new evidence reduced their combined size from 772,396 to 761,804 bytes.
Background process activity differed between runs. The recorder estimated 325 missed
starts out of 2,172 in this run and 33 out of 4,530 at baseline. These totals cannot
isolate a change in discovery. See [C2](process-discovery.md#c2-a-build-with-known-descendants)
for the controlled test with known children.

Tests cover channel swaps, a changed core order, partial failures, recovery and a
fanless controller. Repeat the sealed replay on another chip family and a physical
fanless Mac. Check the family and clock inferences, native units, fan count and
missing readings against the hardware before closing C3.

## Installed observations

### O1. Installed recording

**Partly observed.** The [0.4.8 and 0.5.0 checks](https://github.com/joaofnds/boards/issues/385#issuecomment-7851302944) covered the files process tree, recorder scheduling, agent restart, activation, Quit and the stop after three quick collector exits. [First open, uninstall, retention and window close](https://github.com/joaofnds/boards/issues/385#issuecomment-7851648183) have separate evidence. The cask test kept the recording on uninstall. The retention test changed the period file and observed expiry. It did not drive Settings on the installed release.

**[Opening after Quit on 0.6.12](https://github.com/joaofnds/boards/issues/374#issuecomment-7891606332).** macOS confirmed that Flightdeck and its subprocesses had exited. One normal open started a new agent and collector. The sealed minute contained the new run's first three ticks. The first sample was timestamped 1.79 seconds after launch. The desktop reader found the new collector at that second and showed CPU utilization from the second tick, once it had a baseline. This Mac already had the agent registered.

On [0.6.12](https://github.com/joaofnds/boards/issues/385#issuecomment-7866385314), the agent's property list is in Application Support, outside the login folder. A real reboot was [waived](https://github.com/joaofnds/boards/issues/385#issuecomment-7866703641).

**Retention after Quit on 0.6.13.** The installed agent and both helpers matched the release archive. Two private recordings held the same CPU sample at 14.3%. When the app reopened after that sample was a minute old, the one-day copy still showed it. The one-minute copy had removed the expired file, refused the old second and still showed a newer reading at 15%. In a repeat with copies differing only in their saved period, only the one-day copy kept the original sample.

The installed agent handled SIGTERM through its Quit path. The release excludes the control socket, so `flightctl` drove Settings and inspected the charts in an automation build of the same tag with the installed helpers. Settings showed the correct period for each recording after reopening. The [controlled replay](#one-day-retention) checks the exact cutoff.

**Recovery after quick exits on 0.6.13.** Holding the lock on a private recording forced each collector to exit within ten seconds. When the lock was released after two exits, the installed agent automatically started one collector, which saved five new ticks. On a second copy the lock was released after [three consecutive exits](../desktop/src/recording_process_policy.rs). Over the next 7.1 seconds the agent kept running, no collector started and the recording stayed byte-for-byte unchanged.

The automation build of 0.6.13 used the installed helpers. Its hidden window still showed “Recording stopped: another recording process holds the lock” seven seconds after the lock was released. Clicking **Retry recording** cleared the notice and started one collector. After Quit, the reader found four new consecutive ticks. The five original ticks and their collector rows matched the saved readings exactly. In a separate run, retrying while the lock was still held caused three more attempts, then the same notice. Retry worked once the lock was free.

**[Retry in the installed 0.6.14 window](https://github.com/joaofnds/boards/issues/385#issuecomment-7903647129).** After three quick exits on a private recording, Overview kept the lock warning visible even after the lock was free. One click on **Retry recording** started one collector, cleared the warning and returned the window to Live. The charts left a gap during the stop. After shutdown the reader recovered all 50 new ticks and the five original ticks with their original collector rows unchanged.

**The installed recorder exceeded both CPU limits under concurrent activity.** In the [busy-host run](https://github.com/joaofnds/boards/issues/385#issuecomment-7867153955) with about 1,140 processes at 1,000 forks/s, the worst minute took 7.87 CPU seconds against 3.6 allowed. The worst five minutes took 28.62 seconds against 15. [Alternating one-minute runs](https://github.com/joaofnds/boards/issues/385#issuecomment-7867384888) with less concurrent churn put both revisions near 5% of a core. Those runs cannot establish the five-minute result or attribute the busy-host miss to a release change.

In the installed run the hidden desktop used at most 237 ms of CPU in five minutes, within 300 ms. The recorder peaked at 60.3 MiB. Separate packaged builder replays peaked at 57.0 MiB for an hour and 19.1 MiB for a day. These measurements leave simultaneous peak memory, the visible desktop and ranked interactions open. A 1.42 GB snapshot of retained files cannot establish daily writes or missed awake ticks.

**For a full O1 result**, use the checked bundle and one installed recorder. Verify install, startup, one collector at default scheduling priority, window close, Finder activation, crash recovery, Retry, Quit and uninstall cleanup. Observe retention, the 15- and 60-minute interactions and [all daily costs and losses](#measurement-contract) over a full day. On a failure, stop further rollout, protect the recording and use the rehearsed recovery route.

### O2. Daily use

**[Candidate check on 0.6.14](https://github.com/joaofnds/boards/issues/359#issuecomment-7903850417).** On the M5 Pro with macOS 27.3, the installed bundle passed its release check and retention was one day. The first 19 sealed parts contained 1,121 consecutive seconds with the same desktop and collector identities throughout. The seven-day observation has not started.

**Before starting the clock.** Use the [Homebrew installation](../README.md#install) of the designated release. Confirm that recording advances after opening on Apple Silicon with macOS 14.4 to 15. On the reference M5 Pro, verify that a fresh install leaves Flightdeck stopped, one open starts one collector, closing the window keeps it running and Quit stops it. Finish the Quit check and any deliberate failures before starting the observation.

**Seven days of normal use.** Keep the same build, desktop and collector running. Alternate visible and closed windows each day. Confirm that every recorded second within retention remains accessible and expired readings stay out of queries, including [while cleanup is pending](#r3-cleanup-exception). Trace an earlier spike to its App. A Flightdeck crash report, a page showing a failure or a wait over ten seconds for readings fails the check.

**Memory.** This run supplies the [week-long memory check](https://github.com/joaofnds/boards/issues/357). Populate at least an hour of history before the baseline. On days one and seven, compare settled five-minute windows with the same page, range and window state. For the desktop and collector separately, the median physical footprint in each state may grow by at most 10%. Check peak limits separately for the [desktop](#desktop-memory), [collector and builders](#recorder-and-builder-memory) and [all processes together](#combined-memory). Include each builder while it runs. The collector writes the recording itself.

**Continuous Live updates.** On the same release, separately leave one window open past seven days. Confirm that displayed timestamps keep advancing across that boundary without errors. Reopening the window during the alternating-window run cannot prove this. Both observations are required to finish v1. A change of build requires fresh evidence.

### O3. Ranked history

**Navigation shipped. Timing and memory remain open.** Start with a few hours, a day and a week. The checks below timed command replies, including polling. They do not measure display latency.

- **Range changes.** In the [populated-day replay](https://github.com/joaofnds/boards/issues/463#issuecomment-7803881908), p95 through ranked confirmation was 46.5 ms for six hours, 58.0 ms for a day and 65.6 ms to hold the spike. Reopening after 550 ms closed took 135.9 ms at p95, above the 100 ms longer-range target.
- **Returning from Apps.** Reusing the last visible Overview charts avoided [four offscreen histories](https://github.com/joaofnds/boards/issues/463#issuecomment-7804070846). [Return p95](https://github.com/joaofnds/boards/issues/463#issuecomment-7804347232) fell from 389.9 to 46.9 ms across 20 warm trials per build. All 40 ranking entries and four histories on scroll matched. Opening Apps took 332.6 ms at p95.
- **Memory across views.** Desktop peak reached 411 MiB during round trips and 815 MiB in a separate run that scrolled to the histories. Combined samples reached 420 and 832 MiB respectively. With [compact hourly summaries](https://github.com/joaofnds/boards/issues/463#issuecomment-7805290561), the desktop alone peaked at 623 MiB through shutdown.
- **Pinned App.** A later [controlled day view](https://github.com/joaofnds/boards/issues/376#issuecomment-7853951297) covered about eleven hours of copied history. The reply showed the selected App after 68 ms. Its visible histories finished after 1,573 ms. The desktop peaked at 361.0 MiB through the return to Live. The [change shipped in 0.6.1](https://github.com/joaofnds/boards/issues/376#issuecomment-7854229919). This single run cannot establish p95 or combined memory.

Read saved history in place or rebuild summaries [after copying](https://github.com/joaofnds/boards/issues/463#issuecomment-7803674763). Changed file identities can force a read of the underlying minutes. Measure ranked reopen, range changes and time to inspect a spike. Keep the first useful reading, completed histories and actual presentation separate. Record peak desktop and combined footprint through shutdown. Apply the [range targets](#measurement-contract) through a day and at 30 days. Report a week and 90 days separately. Reserve 30 and 90 days for controlled sessions. Label generated history, warm reads and verified cold reads. A sparse replay proves navigation only. Use actual recordings for the cold result and leave missing conditions open.

## When to change the architecture

Keep the native renderer, independent collector, append path and immutable files while these experiments can succeed. If bounded reads still miss latency or storage targets, compare a small index over the files with a local database indexing time blocks and relationships. Replay the same ingestion, recovery, churn, history and UI workloads, including the cost to migrate. Budget roughly 3–6 months for replacement only after a prototype wins. Reconsider rendering only if prepared views still miss measured presentation targets. Reopen a full rebuild only if several essential workflows remain blocked across those boundaries and a prototype beats the incremental path including migration. The [replacement estimate](incident-reconstruction.md#cost-and-alternatives) of 9–18 months has low confidence.

## Execution index

**Start with [what ships](#what-ships) and [what remains](#what-remains).** The table records the evidence for each acceptance test. “Private” describes where a test ran. The same code may also ship in the app. A successful demonstration covers the case observed on that revision.

Check current ownership before starting a repeat. The broader inventory can proceed with partial per-process traffic coverage. V1 below names the spike investigation. The v1 milestone ends with [O2](#o2-daily-use).

| Acceptance | Prerequisites | Responsible role | Evidence status | Revision / evidence / review | Remaining check or limit |
| --- | --- | --- | --- | --- | --- |
| E1 | Phase 0 approval | Codex | Measured | [9160af7e, reviewed](phase-0.md#short-jobs) | Repeat on a candidate. |
| E2 | E1 | Codex | Measured | [9160af7e, reviewed](phase-0.md#independent-controls) | Keep both controls. |
| E3 | E1, E2 | Codex | Measured | [b159f492, automation proxy](phase-0.md#cost-comparison) | Pair with a candidate under controlled load. |
| P1 | E3 | Codex | Verified in memory | [053f2d95, d6a08193, reviewed](#p1-verification) | Repeat on the recording candidate. |
| P2 | P1 | Codex | Verified at conversion and on existing file fields | [a7f95767, 97a347ca, 699fae62](#p2-verification) | Repeat with the extended record. |
| P3 | P2 | Codex | Verified in private recordings | [b662e291, fc09751f, d90a4ca5, review findings fixed](#p3-verification) | Keep trial exit evidence isolated. |
| P4 | P3 | Codex | Verified in private recordings | [6d346061, 1a8c231a, fa30531d, review findings fixed](#p4-verification) | Publish only the complete result in Q1. |
| Q1 | P4 | Codex | Verified in private recordings | [c75010b5, bee13725, 11332b8e, review findings fixed](#q1-verification) | Repeat on a release candidate. |
| Q2 | Q1 | Codex | Verified in private recordings | [bbdc51c5, 97a89fc8, review findings fixed](#q2-verification) | Repeat with the agent under R7. |
| P5 | Q1–Q2 | Codex | Process search shipped | [Held-second inspection on 0.6.12 and trials at ac441d0c, 11e0171a and 5d531a0c](#p5-verification) | Repeat with ordinary writes. Verify sampled CPU separately from trial exit counters. |
| R1 | E3 | Codex | Shipped with the files recorder | [Current recording and isolated launch](#r1-verification) | Keep the default and explicit paths separate. |
| R2 | E3 | Codex | Verified in private recordings | [16fcc94f, 10c9ff15, review findings fixed](#r2-verification) | Repeat recovery and checkpoint cost measurements on the R7 candidate. |
| R3 | E3 | Codex | Shipped. Default day still needs full verification. | [94107e51 through 7c67c57c](#r3-verification) | [Large cuts can span multiple passes.](#r3-cleanup-exception) |
| R4 | E3 | Codex | Verified in private recordings | [153b8423 through 543974fd, review findings fixed](#r4-verification) | Repeat on the R7 candidate and measure whole-process costs. |
| R5 | E3, P4 | Codex | Verified in private recordings | [25373182 through 69fd1d87, review findings fixed](#r5-verification) | Repeat on the R7 candidate and measure costs on real recordings. |
| R6 | E3 | Codex | Verified in private recordings | [fa67507f through faea34f5, review findings fixed](#r6-verification) | Repeat with the packaged helpers on the R7 candidate. |
| R7 | P5, Q1–Q2, R1–R6 | Lead, Codex preflight | Files shipped. Verification incomplete. | [Process events dropped](#r7-incident-and-release-decision), [ranked memory misses](#desktop-memory) and [installed CPU miss](#o1-installed-recording) on distinct runs. | Verify [all cases](#switch-decision) on one candidate on a suitable Mac. |
| O1 | Authorized release, R7 still open | Release owner | Partial through 0.6.14 | [Startup, retention, installed Retry, CPU and peak footprints](#o1-installed-recording) | Ranked interactions, combined cost, daily writes and awake tick loss. |
| Q3 | Q1–Q2, R4–R5 | Codex | Verified in private recordings with a first-frame exception | [f83a8278, 975dac94, worker and cache checks](#q3-verification) | Keep the reopen check in R7. |
| Q4 | Q3, files release, R7 still open | Codex Q4 | Shipped through a week in 0.6.0 | [Weekly summaries, sparse 90-day boundary, exact selection, sleep replay and picker](#q4-private-verification) | 30 and 90 days stay controlled. See [O3](#o3-ranked-history) for performance. |
| V1 | Q3, P5 | Codex | Verified in private recordings | [f75dfda6, CPU](#v1-verification), [19c12ad3, memory and disk, replay checked at c5521340](#memory-and-disk-spikes), [05d64458, GPU and power](#gpu-and-power) | Retain the overlap and rank checks. |
| C1 | Installed recording | Acquisition | Compared through 0.6.17 | [Sealed replay](coverage.md#gpu-and-temperature-replay) and [process observations](coverage.md#process-observations-and-access) | Confirm live TMOG Pro inspectors and device-specific sensor menus. |
| C2 | E3, P2 for identity changes | Acquisition | Build discovery passed with the 0.6.12 helper | [32/32 independently identified starts, zero full-list drops](https://github.com/joaofnds/boards/issues/386#issuecomment-7889634943) in a private recording. [Earlier controlled builds](process-discovery.md#c2-a-build-with-known-descendants) captured 34/34. | This counts identified launches. It cannot certify every descendant, [lifetime CPU](process-discovery.md#c2-immediate-and-delayed-reaping) or R7 under sustained load. |
| C3 | C1 | Acquisition | Verified on M5 Pro, hardware checks pending | [Sealed replay and sustained work](#c3-verification) | Repeat on another chip family and a fanless Mac. |
| C6 | E3, user decision on sensitive data | Product and recording | Independent opt-ins approved 16 December 2026, temporary socket receipt approved 21 December | [Privacy limits and socket handling](sensitive-detail.md#what-a-socket-lookup-receives) | Settings explains the temporary receipt. Both sources ship off on the owner's decision of 1 January 2027, and only the user turns one on. |
| C4 | C1, P4, C6 | Acquisition | Verified controlled acquisition, private storage and desktop replay | [Held files, sockets and listeners after exit](sensitive-detail.md#c4-controlled-descriptor-history) | Verify storage within the per-source limits, installed grants, cleanup, broader process coverage and the E3 cost comparison [in the installed app](sensitive-detail.md#still-to-check). |
| C5 | E3, scheduled network work | Codex C5 | Ordinary recordings hold every process's [external traffic](recording-research.md#what-every-process-sends-and-receives), HTTP/2 and HTTP/3 included, and what stays within the Mac from reported sockets only | At `3014a0ac`, [8 of 8 held readings matched](recording-research.md#connections-shorter-than-a-second). [QUIC over loopback](recording-research.md#quic-over-loopback) appeared under UDP. The earlier [five-minute trial](recording-research.md#controlled-transfer-and-cost) peaked at 2.92% of one core. | Keep flow attribution in C7. |
| C7 | C4, C5, C6, Q4 | Reader and desktop | Q4 navigation verified in private replay | [From the network peak to five processes and back to Live](sensitive-detail.md#c7-six-hour-transfer-replay) | Repeat with authorized sources, separately and together, in the installed app. |
| C8 | C4, C6, C7 | Recording | Verified with controlled inputs | [Revocation, held detail and expiry across failed seals](sensitive-detail.md#c8-controlled-privacy-checks) | Both choices ship off. Verify grants, scheduling and deletion [in the installed recorder](sensitive-detail.md#still-to-check) and repeat E3. |
| O2 | O1, Q4, C2, C5, remaining v1 work and authorized v1 release | Release owner | Pending | [Daily use](#o2-daily-use) | Check compatibility, observe daily use and memory through day seven, and verify uninterrupted Live updates separately. |
| O3 | Q4 | Codex Q4 | Earlier misses in reopening and memory | [Ranked replays and pinned App timings](#o3-ranked-history) | Presentation, verified cold reads, a week, 30 and 90 days remain pending. |

**How to run the work.** One implementing lead owns shared contracts, reviews the complete diff and verifies the evidence. Delegate independent fixtures, measurements or disjoint production work to Codex agents. Give each a goal, input revision, exact acceptance IDs, permitted files, exclusions, the provider policy and evidence to return. Use Codex for reviewers and any further delegation. Keep the work with the lead if Codex is unavailable. Use a fresh independent reviewer at each integration boundary, especially format changes and cleanup. Resolve objections against measured behavior before proceeding.

Start each change with one failing case. Keep deterministic checks in the existing root, desktop and capacity jobs. Run `just check` and applicable capacity recipes before integration. Keep physical hardware and long observations separate. A package ends when its cases pass on its integrated revision and review is resolved. Record a failure, blocked ID or outstanding observation explicitly. Never convert a missing measurement into a pass by dropping a source, shortening history or relaxing a limit.

At each handoff update the row with the actual owner, status, revision, evidence reference and review result. Keep raw results in the authorized work record by acceptance ID, with the workload manifest, before and after values, reproducer, failures and remaining uncertainty. Keep private captures local and remove temporary data after extracting safe evidence. Record HEAD, owned paths, concurrent scopes, blockers and next action. Reconcile those against the working tree and active owners on resumption. Independent approved work may continue while observations run.

### Handoff prompt

> Read [what ships](#what-ships) and [what remains](#what-remains) first. Match each open question to the revision and observation that could settle it. Preserve the [R3 cleanup exception](#r3-cleanup-exception) for current process recordings. Keep extended exit evidence and sensitive detail isolated. Preserve the limits on reported process traffic. Record measured failures and unknowns separately. Check the [execution index](#execution-index) before repeating work.
