# Flightdeck architecture review

12 December 2026 · [Source under review](https://github.com/joaofnds/flightdeck/commit/19c21d03349b0c0dae3170d6c0128acff9a5134c) · macOS desktop

**Proceed with the current architecture. Hold the release that makes the new files the default.** A user investigating a CPU spike can get different evidence by resizing a chart, lose the CPU time of a short-lived process, or see an exit attributed to the wrong program. Recovery can discard the last readable copy of a minute. Controlled tests reproduced each of those failures.

Keep Rust, GPUI/Metal, a separate collector, the append-only working files and immutable, column-oriented history. Process and sensor reads consumed most of the measured capture CPU time. Rewriting the collector would still require those reads. A new database would still need to distinguish a missed sample from zero and an exact tick from a wall second. A new renderer would still stall if it waited for the same queries. The strongest case for redesign is **how the desktop requests, identifies and publishes a complete view**.

| Decision | Estimated effort for one experienced engineer | What the user gains |
| --- | ---: | --- |
| Hold the default switch until B1–B8 pass | 30–60 engineering days | Safe upgrade and recovery, consistent history, trustworthy attribution and visible loss |
| Make querying independent of the UI and expose retained history, S1–S3 | 18–35 days | Responsive inspection from a day down to a process, with clear peak and gap semantics |
| Establish operating limits and improve capture, S4–S6 | 12–25 days | Evidence about battery, storage, missed activity and hardware differences |
| Explore file and network detail, S7 | 5–10 days per feasibility study | A measured decision on achievable coverage, permissions and privacy before promising a feature |

These are judgment ranges in person-days, including regression tests. The first row sums the eight estimates below. Other rows can overlap it. They exclude calendar time for long recordings, compatibility with arbitrarily old builds, hardware procurement, platform approvals and a privileged service. A rewrite estimate would require specifying which existing behavior could be lost. There is no measured reason to incur a second migration.

## What runs and what to preserve

The installed app, **0.3.54**, ran recorder, collector and persister against `flightdeck.recording`. The [architecture diagram](architecture.md#L13) and [resume measurements](window-resume-performance.md#L7) describe that family. The [desktop launch](../desktop/src/live_launch.rs#L45) at the reviewed revision starts [collector in files mode](../desktop/src/recording_process.rs#L45), and [eleven routes](../desktop/src/live_files_projection.rs#L53) read the new recording. The [standalone command](../collector/src/main.rs#L59) still supports the earlier path. Charging ring memory or Parquet work to the new desktop would misdirect optimization.

| Boundary | Work, admission and lifetime | Keep |
| --- | --- | --- |
| Mac to [collector](../collector/src/files_run.rs#L353) | Drain lifecycle notices between one-second samples. Scan PIDs, counters, coalitions, interfaces, disks, IOReport and SMC. Battery refreshes [once a minute](../collector/src/battery.rs#L114). Events accrue until the tick. | Separate wall, continuous and awake clocks, stable creation checks, refusal to ascribe GPU usage by PID alone. |
| Collector to [open part](../recording_files/src/lifecycle/append.rs#L111) | Convert counters to deltas, keep gauges, intern identities, compress and append on the sampling thread. [Limits](../recording_files/src/bounds.rs#L7) include 28,384 process rows, 16,384 events and 4,096 machine values per tick, 256 KiB raw pieces and 131,072 process rows per part. Rotate at minute changes or earlier when needed. | Explicit absence reasons, preallocated buffers, checksums, rollback to a whole tick and disk-full pause. A readable append precedes the seal. The append path does not request a disk sync per second. |
| [Sealer](../recording_files/src/lifecycle/seal.rs#L549) to history | Background pass every 60 s. Write and sync a temporary minute, rename, sync the directory, then retire the open copy. A child builds derived hours and days. [Retention](../recording_files/src/retention.rs#L183) defaults to 24 h, configurable from 60 s to ten 366-day years. | Private directory and writer lock, recovery of whole records, independent builder memory, retention clock and exact source minutes. |
| [Reader](../recording_files/src/level.rs#L51) to [dashboard](../desktop/src/live_files_chart.rs#L385) | Plan by time and device pixels, cache sealed data, extend open reads, rank Apps, project panels, reduce to plot width and paint. Watches and interaction can request another read. | Reuse immutable results, draw visible plots, preserve named maxima, a shared hold, per-core heatmaps and access to the underlying data. |

## Evidence about overhead

**Measured on an 18-core Apple M5 Pro, 48 GiB, macOS 27.2.1, Rust 1.98.0.** An isolated release build of the reviewed source recorded for 130 seconds as the signed-in user. The installed recorder and other builds were running during this mixed workload. Idle power and whole-application cost remain unknown.

* The collector reported **2.16% of one core** over ticks 2–130, zero slipped ticks and 3.1 ms mean / 5.1 ms maximum start lateness. Process reads cost 7.48 ms CPU/s, IOReport 5.57, coalitions 2.41, append 0.54 and seal 0.82. No builder CPU was reported. Wall time was 130.39 s, user plus system CPU 2.96 s and peak footprint **34.3 MiB** by `/usr/bin/time -l`. Those numbers fit the [5% recording target](../README.md#L21) and [64 MiB per-process target](recording-format.md#L1425) for this run. They leave the UI and busy builds unpriced.
* The final tick had 817 successful process reads and 354 refusals, about **30% refused**. That percentage describes rows. The unknown share of CPU could differ substantially. The run saw 20,067 forks. PID wrap prevented a complete missed-process count. Zero event-buffer drops cannot establish complete discovery.
* A 132 s query across four files returned 2,332 values. Normal restart sealed the outstanding open part and the same query returned 2,332 again. This checks counts only. B2 covers recovery with a damaged duplicate.

### What the desktop would pay for reads

A release harness used the production [Reader](../recording_files/src/read.rs#L711) against [generated data](../recording_files/src/bin/recording_bench.rs#L340) for 1,000 processes, 25% changing. It requested 18 Overview lines and four App measures, ranked each and built points for up to eight named Apps plus Other, following [the chart code](../desktop/src/live_files_apps.rs#L448). Each row used a fresh process, one first query and 40 identical repeats with the reader retained. The OS cache was left alone. Times include ranking and point construction. They exclude the rest of page projection, layout, paint and presentation.

| Range and plot width | Reader resolution | Files read first / repeat | First, ms | Repeat p50 / p95, ms | Peak process footprint |
| --- | --- | ---: | ---: | ---: | ---: |
| 15 min, 568 px | 1 s | 15 / 1 | 13.2 | 1.94 / 2.28 | 54.9 MiB |
| 1 h, 568 px | 1 s | 60 / 1 | 24.8 | 5.57 / 5.97 | 125.2 MiB |
| 1 h, 360 px | 10 s | 60 / 1 | 60.7 | 2.69 / 2.93 | 45.9 MiB |
| 24 h, 568 px | 1 min | 83 / 1 | 185.2 | 5.76 / 6.16 | 151.5 MiB |

A narrower chart can take longer to open. Three further first reads of an hour took 34–82 ms at 360 px and 24–30 ms at 568 px. The [second-level path](../recording_files/src/read.rs#L1657) joins parallel decoders, while [summaries](../recording_files/src/read/summaries.rs#L279) visit files serially. The timings do not isolate that cause. In the first 568 px hour series, warm medians were 1.10 ms reading and **4.47 ms ranking and building points**. Faster disk I/O alone would leave most repeat work intact.

The generator repeats an hour template, with a partial newest minute. Mean minute size was 919,194 B, the hour 10,611,236 B and the day summary 1,216,686 B. Its projection of **1.58 GB kept per day** means about **47 GB for 30 days** at that mix. This is a capacity estimate. The project's [1.5 GB kept and 4 GiB written daily budgets](recording-format.md#L1315) need an actual day including appends, rewrites and filesystem overhead. The [100 ms day and 500 ms month targets](recording-format.md#L1348) use a different read workload. The 185 ms sample shows why the richer query needs its own target.

## Blocking the default switch

Each finding names the evidence and the check that should decide whether it is closed. **Reproduced** means a controlled input exercised the production functions. **Trace** means the code establishes a path but its occurrence on a real Mac is unmeasured. Parentheses preserve the acquisition (A), recording (R) and presentation (P) review references.

### B1. Establish ownership before deleting history · 3–6 days (R7, A14)

**Reproduced in the existing [cleanup test](../collector/src/recording/delete_older.rs#L451).** A private sibling called `flightdeck.deleting` containing only a saved file is removed even without an old recording. [Launch](../desktop/src/live_launch.rs#L343) calls [cleanup](../collector/src/recording/delete_older.rs#L17) before checking the old version. An unreadable registry does not prevent removal. [Legacy locks](../collector/src/recording/holder.rs#L116) also differ from the [current writer lock](../recording_files/src/lifecycle.rs#L127). Collision with an active recording is a risk, untested in place.

Require proof that the directory belongs to this particular interrupted deletion and respect both writer protocols. Preserve ambiguous directories. Test a sentinel, a live files writer, an incompatible legacy root and a real interrupted deletion in disposable directories. The [legacy protocol at this revision](../collector/src/recording/format.rs#L12) and at tag 0.3.54 is 4. A recording declaring protocol 4 would fall outside the older-writer deletion condition. Carrying the retention preference alone does not make old data browsable in the new reader.

### B2. Verify a replacement before retiring its source · 3–6 days (R4, R12)

**Reproduced.** Interrupt after `MinuteRenamed` at 90 ticks. Truncate only the new 6,370-byte minute to 64 bytes, leaving its complete open source. Restart. The reader went from **90 ticks to 30 and one gap**. No open files survived. This requires an interrupted handoff plus damage. A crash alone was not shown to lose those ticks.

[Recovery](../recording_files/src/lifecycle/seal.rs#L557) accepts a [matching filename](../recording_files/src/lifecycle/seal.rs#L615). Validate the replacement against the recovered input, rebuild a bad copy, and complete pending directory syncs before removing the source. Keep the extra read on the exceptional path. Inject failures after rename and at each sync. Verify every acknowledged tick is readable exactly once when either copy is intact. Test torn tails separately from corruption in the middle, where [valid-prefix recovery](../recording_files/src/open_file/reader.rs#L767) can forfeit later records. Physical power loss remains untested.

### B3. Give every resolution the same input coverage · 4–8 days (R1, R2, R8, P01)

**Reproduced in two cases.** With 90 consecutive ticks across a rollover, a 568 px hour returned 90 ticks and 89 CPU readings. A 360 px hour returned **3 of 9 ten-second spans**, with zero reported gaps. After sealing it returned all nine. [Earlier open parts](../recording_files/src/read.rs#L1254) are merged for exact reads but missed by [summary reads](../recording_files/src/read/summaries.rs#L215).

A second fixture forced 125 parts by stepping the wall clock back two seconds per elapsed second. The first reading of one ten-second span was 15% in raw data and 47% in the summary, again without a gap. The maximum in that span happened to survive. The [builder caps inputs](../recording_files/src/lifecycle/seal.rs#L895) at [120 per hour](../recording_files/src/bounds.rs#L85), yet the [planner skips every constituent minute](../recording_files/src/read/plan.rs#L163). [Earlier generated workloads](recording-format.md#L619) reached 531 parts per hour.

Use one coverage plan for exact and reduced reads. Summaries must identify covered inputs and generation. Read uncovered or corrupt portions from intact children, or expose a gap. Bound fallback work. Place the sole spike in part 121 and compare the spike, first value, counts and App totals before and after each build. Compare a warm and fresh reader after same-name replacement because the [cache matches by name, level and request](../recording_files/src/read/summaries.rs#L312).

### B4. Keep process identity valid for its whole lifetime · 5–10 days (A02, A07, A08, R3, R13)

**Reproduced.** The first program lookup failed for a process whose creation identity was known. Every subsequent lookup supplied the correct name. At tick 2, 300 ms of CPU remained Ungrouped before and after sealing. Tick 62 resolved to the App. The [file dictionary](../recording_files/src/open_file.rs#L429) fixes the program on first sight. The [fallback key](../recording_files/src/open_file.rs#L166) also merges unknown creations by PID.

A second probe kept a PID listed but unreadable through the next minute. [Reclaim](../collector/src/files.rs#L106) freed slot 0. A different executable took that slot before the original process's verified exit arrived. Its [cached program](../collector/src/files/fill.rs#L1168) resolved to the unrelated executable. Without reuse a [held-entry assertion](../collector/src/files.rs#L89) is at risk. These are synthetic inputs. Frequency is unknown.

Version program associations at the observation where evidence changes. Pin live references or validate generations. Use the actual [tick listing](../collector/src/tracker.rs#L574) for liveness and bind [queued exits](../collector/src/tracker.rs#L1089) to the watched creation. Replay the two probes, then reuse a PID between notice and read, change executable and withhold identity. Require correct attribution or explicit uncertainty. Budget for versioned decoding of earlier files.

### B5. Keep exact selections and missing data honest · 5–10 days (A04, A05, P03, P04, P10)

**Reproduced.** Two equal-duration ticks in one run and part shared a wall second. One spent 100% of a core and the other 0%. [Both named rankings](../recording_files/src/read.rs#L411) returned **50%**, open and sealed. This is documented aggregation exposed as an [individual reading](../desktop/src/live_files_rankings.rs#L23). Keep a full run, part and tick key for inspection. Label combined intervals explicitly.

All process energy withheld produced an unknown ranked value but **0 W** through the [Other calculation](../recording_files/src/read/apps/points.rs#L131) used by the [Process power card](../desktop/src/live_files_apps.rs#L383). A measured zero produced the same total. An empty set of network deltas with elapsed time returned [0 B/s](../recording_files/src/lines.rs#L552).

Carry known, missing, partial and refused counts with values through storage and display. Reserve space for loss counters before [the machine buffer fills](../collector/src/files/fill.rs#L223). Include [omitted disks](../collector/src/files/fill.rs#L475) and [refused owner columns](../recording_files/src/read/apps.rs#L642). Compare true zero with total refusal, partial coverage, a reset interface, the 257th disk identity, a corrupt App column and 4,097 machine values. Expect different answers wherever evidence differs.

### B6. Expose actual recording progress · 3–6 days (A03, A09, R5)

**Trace.** An [append gap](../collector/src/files_run.rs#L558) logs an error and retains the prior state. A [failed status write](../collector/src/files_run.rs#L649) can lose the transition. The [supervisor](../desktop/src/recording_process_policy.rs#L213) can stay quiet even as the separate [freshness label](../desktop/src/live_dashboard.rs#L1876) changes to Waiting. An [oversized interface dump](../collector/src/interfaces.rs#L191) and a full disk can both be reported as disk full.

Publish last sampled, appended and sealed positions, oldest backlog age, drop counts and a typed reason. Repeat the latest state after missed notifications. After one good tick, stall or fail writes, fill the status pipe and exceed an input limit with free space. Require a specific notice and correct recovery without restarting healthy sources.

### B7. Make retention cover failed seals · 4–8 days (R6, R9, R11, R12)

**Trace.** [Current parts get three attempts](../recording_files/src/lifecycle/seal.rs#L487), older runs [one recovery attempt](../recording_files/src/lifecycle/seal.rs#L358). [Retention visits day directories](../recording_files/src/lifecycle/seal.rs#L937), while [open selection](../recording_files/src/read/plan.rs#L97) uses the requested minute. Raw data can outlive the selected period. At one stranded part per minute the 4,096-entry listing fills in about 68 hours. Startup also recovers before sampling.

Retry with bounded backoff, apply expiry to abandoned parts, disclose delayed cleanup and protect the only recoverable copy until expiry. Test repair after the fourth pass, restart, a corrupt period file, sleep and clock changes. Check bytes on disk and direct reads. Cap the total backlog and reader allocation across runs. The [reader retains a decoder for each matching run](../recording_files/src/read.rs#L1284). Each [open decoder](../recording_files/src/open_file/reader.rs#L199) reserves at least 18 MiB for process values alone (131,072 × 18 × 8). Capacity can exceed charged memory by a wide margin. Measure both across many runs.

### B8. Change recordings atomically · 3–6 days (P05, P09)

**Trace.** [Open](../desktop/src/native_workflows.rs#L423) accepts a [directory with an open subdirectory](../recording_files/src/read.rs#L1747) and [clears the previous hold](../desktop/src/live_dashboard.rs#L1315) before proving the new page readable. Losing the selection follows from this order. A stale chart under the new source label is possible, visually unconfirmed. [Hover](../desktop/src/live_hover_controller.rs#L77) similarly retargets before a deferred read finishes.

Publish the source, range, exact selection, coverage, cards, links and plots together after a successful read. Retain the old view on failure and mark pending previews. Test an unreadable day under a valid root and a rapid pointer sweep across gaps. Check every frame's labels and link targets against its data.

## Should fix to reach the product goal

### S1. Move variable work out of the frame · 8–15 days (P06, P07, P08, R10)

[Render](../desktop/src/live_dashboard.rs#L2031), [watch updates and navigation](../desktop/src/live_files_chart.rs#L263) can synchronously list, decode, join threads and project a page. Incremental byte reads still lead to [regrouping open rows](../recording_files/src/read/apps.rs#L659) per measure. At 1,000 rows/s and four measures, rescanning after every append for 60 s implies 7.32 million row visits versus 240,000 in one pass each. This is operation counting. [Apps](../desktop/src/live_files_chart.rs#L1337) can even materialize the full list to choose a first key and [materialize it again](../desktop/src/live_files_chart.rs#L1360) when a selection already exists.

Let one background worker own the reader. Coalesce obsolete requests, reject stale results, cap parallelism by bytes as well as cores and keep the last consistent view interactive. Cache the sealed range independently of the selected instant. Update only the appended rows of the active part, reuse one App list and fetch only visible series plus required readouts. Limit the queue to one pending request and cap the size of the replacement view. Test a deliberately slow read while scrolling, scrubbing, switching source and resuming. Measure input to presented frame, peak memory and work discarded.

### S2. Make retained time navigable · 6–12 days (P14, R10)

**Observed in GPUI.** Requesting 1,440 minutes in a hidden 1,320 × 900 point window produced “Last 60 minutes” on Overview and CPU. The [chart cap](../desktop/src/live_files_chart.rs#L1677), [picker](../desktop/src/time_range.rs#L181) and [keyboard bounds](../desktop/src/live_chart_view.rs#L771) restrict normal exploration. A [chosen second can be read separately](../desktop/src/live_files_chart.rs#L1453). That does not provide the surrounding hour yesterday.

Provide a retained-time overview, absolute time, pan, drag to zoom, previous interval and return to Live. Keep the same instant across routes. Mark sleep, missing and expired periods. Use derived files to find the interval and exact minutes to inspect it. Index periods before scanning years of directories. Test a two-hour-old peak across midnight, a repeated local time and a retention period shorter than the default 15-minute view. Verify a day and month on actual recordings before enabling those presets.

### S3. Make the spike explainable · 4–8 days (P02, P11, P12, P15)

The [agreed chart](chart-research.md#L422) is a calm trend. Three seconds at 100% amid twelve at 20% draw as 36% in a complete 15 s mean. A fresh event can wait for that span to end. Coarser [machine summaries](../recording_files/src/read/summaries.rs#L150) retain first and highest readings, while Apps have other aggregation rules. A mean of first samples can differ from a mean over all seconds. The [inspector](../desktop/src/live_chart_inspector.rs#L181) explicitly limits peak recovery for Apps and stacks.

Keep the line. Show the latest reading and its age separately. Make “jump to peak” and the peak time obvious, distinguish representative samples from elapsed-time averages, and use the exact tick to compare CPU, temperature, fan response, App and executable against the preceding interval. A three-second burst should remain discoverable ten minutes later at either width. If a true long-range mean is required, store weighted sums and covered duration, with a format and disk cost beyond the UI estimate.

**Passing control, P02.** In the [450-point fixture](../desktop/src/live_files_hold_tests.rs#L257) with 50, 90, 50 °C and an overlapping 60 °C run, picking the maximum yielded 90 °C in both summary and legend. The suspected legend failure was not reproduced. Add the legend assertion to the permanent test when widening history. Also test duplicate bundle names swapping ranks because [visibility uses display text](../desktop/src/live_chart_view.rs#L915), and step with the keyboard with and without a pin because [keyboard preview clears pointer hover](../desktop/src/live_hover_controller.rs#L86). Key preferences by stable identity and provide a visible keyboard position.

### S4. Account for work between ticks · 4–8 days (A01, A06, A11, A12, A13)

**Reproduced.** A verified exec and exit between samples with 300 ms final user CPU yielded two events, one process row and [NoBaseline](../collector/src/files/fill.rs#L1273). Suppressing an invented rate is right. Losing the independently measured lifetime total makes a burst of short compiler jobs hard to explain. [Task-query refusal](../collector/src/processes.rs#L331) can also discard usable usage. The [event schema](../recording_files/src/second.rs#L265) records capture order and identity without parentage or an independent occurrence timestamp.

Preserve a distinct lifetime total, provenance and time bounds for verified exits. Prevent double counting with live deltas. Keep partial fields and record parent identity when available. Run known children with short and delayed reaping, compare actual starts, final CPU and stored totals, and price the extra bytes. Test one overflowing counter between two valid values and a changing core count for [stale baselines](../collector/src/files/fill.rs#L1100). If the format cannot change yet, publish how much work is unattributed.

### S5. Make sensor coverage comparable · 4–9 days (A09, A10)

[SMC](../collector/src/smc.rs#L572) picks the hottest matching sensors at open. One failed fan read can invalidate the whole sample. [IOReport](../collector/src/ioreport.rs#L517) associates cores by order and [frequency selection](../collector/src/clock_states.rs#L27) infers a table by state count. Missing optional sources at [startup](../collector/src/collector.rs#L78) can stay absent. Do not equate selected temperature with the hottest core every second.

Persist channel keys, units, mapping confidence, last success and freshness. Isolate independent failures, retry optional opens sparingly and reset only affected baselines on topology changes. Swap equal-size channels, fail one fan, change the hottest sensor across restart and reconnect a source. Confirm on another chip family and a fanless Mac. Hardware incidence remains unknown.

### S6. Put a price on the complete application · 4–8 days of instrumentation (A13, P13, R11)

[Current timing](../desktop/src/live_dashboard.rs#L2054) marks a frame before constructing the view. [Hover completion](../desktop/src/live_files_chart.rs#L343) precedes rebuilding. [CI](../.github/workflows/check.yml#L18) exercises [capacity and desktop jobs](../.github/workflows/check.yml#L144) but skips hardware-only tests. Add deterministic equivalence and failure fixtures there. Run a separate opt-in Mac workload with and without Flightdeck, on battery and AC, hidden and visible, idle, compiling, forking, sleeping, waking and under slow I/O. Include startup recovery, builder, desktop, GPU, wakeups, physical writes, dropped frames, missing events and a real 24-hour soak.

Proposed acceptance targets for discussion are p95 under 250 ms from observation to visible current value, p95 under 50 ms from input to visible inspection and no unexplained lost intervals. Also count generated ticks that never reach a frame. A one-second cadence can already add almost a second before observation. Time that separately. The [serial append](../collector/src/files_run.rs#L363) can push a tick past its deadline. Introduce a bounded writer queue only if slow-write tests justify its extra copies, memory and crash window.

### S7. Extend coverage in tiers · 5–10 days per feasibility study (A12, P15)

The [18 process fields](../recording_files/src/second.rs#L16) include CPU, energy, memory and disk usage. [System open files](../collector/src/system.rs#L137) is a count. [Interface counters](../collector/src/files/fill.rs#L380) exclude [loopback](../collector/src/interfaces.rs#L201). A search of the collector and file schemas for descriptor enumeration, socket ownership, remote endpoints and parent identifiers found no recorded process-to-file or process-to-flow history. “Which program sent those bytes, where, and which file did it read?” cannot be reconstructed from these totals.

| Capability | Candidate and deciding experiment | Additional effort if feasible |
| --- | --- | ---: |
| Open files | Sample descriptor changes with periodic validation. Exercise same-number reuse, rapid opens and two users. Count misses and refusals. An open descriptor alone cannot establish whether the process transferred bytes. | 10–20 days |
| Network | Try per-process byte totals first, then time-bounded flow summaries. Compare known local and external transfers, short connections, PID reuse and unavailable ownership. | 15–30 days |
| Detailed incident capture | Opt-in, time-limited detail with visible permission, redaction, expiry and byte limits. Verify that stopping it stops collection and removes expired sensitive records. | 10–20 days plus platform work |

Keep cheap aggregate counters always on. Charge each additional source against missed ticks, energy, resident bytes and daily writes. [Past probes](recording-research.md#L510) found descriptor refusals and reuse, and [shelling out for network readings](recording-research.md#L226) was expensive. Those results do not settle current platform access. A burst started after an incident cannot reconstruct earlier paths. If retrospective file-level completeness is mandatory, decide the always-on privacy, permission and retention budget before promising it.

## Advisory decisions and verification limits

* **D1 · Preserve one supported migration route (A14, A15, R14).** Update the operating diagram and map the [packaged legacy helpers](../justfile#L35) to actual duties. Provide read-only access or an explicit export and rollback path before retiring them. The [collector follows the app’s input pipe](../desktop/src/recording_process.rs#L46). A hidden window can keep recording, but an app exit leaves an interval no query can recover. Decide whether recording must survive a quit before adding an independent service. Estimate 2–4 days for the inventory and upgrade fixtures, 10–20 more for a compatibility reader if needed. Verify upgrade, downgrade, quit, hidden-window recording and disk use with both formats. Keep [GPUI's pinned changes](../desktop/README.md#L98) until equivalent behavior is measured.
* **D2 · Set a storage ceiling (R6, R10).** Estimate 3–6 days for byte accounting, remaining-time estimates and an explicit low-space policy. Avoid silently shortening the promised history. Test extreme churn and end-of-retention reads before considering longer segments or an alternate store. Reconsider storage if representative workloads still miss the agreed cost and query limits after coverage is correct and work is bounded. Reconsider the renderer only if profiling with ready-made views still misses interaction targets.
* **Scope.** The [project check for the audited commit](https://github.com/joaofnds/flightdeck/actions/runs/49027683868) succeeded. Isolated release tests exercised collector conversion, recording levels, Apps, gaps and recovery, with diagnostic probes added only to a disposable copy. The hidden GPUI session and two selection tests used the reviewed desktop source with locally built debug dependencies. They establish behavior only. Release frame rates remain unmeasured. The working branch advanced during review. A scoped diff showed only tests and fixtures changed in the reviewed paths. No full local suite, physical power cut, live upgrade, elevated collection, month-long capture or cross-hardware validation was performed.
* **Repeat the measurements.** Build release `collector`, `recording_build` and `recording_bench` with the locked workspace. Use an empty private directory with `collector --files PATH --seconds 130`. Query the recorded interval using [lines](../recording_files/src/bin/recording_bench.rs#L14) with five runs, 568 pixels, one thread and the page cache enabled. For the table use `recording_bench generate --directory DIR --processes 1000 --changing 25 --days 1`. End each query at Unix second 1,796,133,600. Use `Points::with_apps`, measures 0–3, `ranked_apps_in` then `app_points`, excluding Ungrouped from the eight named lines. The benchmark's standalone App reader follows different rules. The fault cases above specify the inputs and expected observations for permanent tests.

**When to revisit the verdict.** Reopen the architecture decision if a representative incident still cannot be reconstructed within the agreed CPU, memory, write and interaction limits after isolating query work and correcting coverage. Replace the layer shown to exceed its budget. A ground-up rewrite needs evidence that the constraints conflict across layers even with those changes.
