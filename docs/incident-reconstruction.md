# Can Flightdeck reconstruct an incident after the process exits?

**Proceed with the application. Redesign process accounting and the desktop query path before expanding the dashboard.** The current implementation can detect a job’s entire lifetime and still leave its CPU work unaccounted for. It can also save enough information to identify the busiest process and then hide that distinction when answering a query. Those failures need different repairs. A complete rewrite has no demonstrated advantage for either one.

## Decision criteria set before code inspection

Three independent reviews started in fresh contexts with only the product goal. Each specified a design and conditions for replacement before inspecting the implementation. The comparison used [production source at 19c21d03](https://github.com/joaofnds/flightdeck/commit/19c21d03349b0c0dae3170d6c0128acff9a5134c) and new experiments. Project instructions governed the work. Earlier architecture reports, historical benchmarks and prior choices of performance targets or chart behavior supplied no acceptance criteria.

| Investigation | Success looks like | Evidence at this revision |
| --- | --- | --- |
| The Mac froze ten minutes ago. What ran? | Find the responsible process lifetime after exit, separate identical helpers and reconcile CPU against known work. | Fails for work completed between sweeps. Some longer-running instances are recoverable from the saved data. |
| What filled the disk while the network was busy overnight? | Distinguish an upload, a download and an unrelated copy. Identify paths and destinations where observable. Explain the remainder. | Interface and disk counters cannot answer this. Ordinary chart navigation stops at one hour. |
| Why did sustained work slow down? | Align independently measured throughput with load, temperature, fans and power. Preserve uncertainty about causation. | Useful correlated readings exist. No sustained thermal or throughput experiment established causation. |

**Starting from zero**, I would build a local recorder independent of rendering, with independent collection schedules and explicit budgets for each source. Preserve three kinds of evidence separately. Samples describe levels or changes over an interval. Lifecycle events describe what happened to a process. Relationships identify the process, executable, parent, file or connection involved, including when that association was valid. Preserve the boot, process creation and monotonic time alongside wall time. Every result should distinguish measured, partial, unavailable and dropped data.

A native viewer would ask one query service for live and historical intervals. The service would return bounded results for a selected entity, interval and resolution. A request to identify a culprit must reach individual observations even when the overview groups thousands of them. A slow query must be replaceable while capture continues. Keep low-cost summaries continuously, with a byte ceiling and separately priced, privacy-sensitive detail. Only always-on evidence can answer questions about an unexpected incident yesterday.

## What the experiments changed

### I1 · Blocking · Sampling time determines whether CPU work survives

Two copies of the same executable performed the same work under different names. Each job lived about 470 ms, hashed a buffer and wrote a 64 KiB file. One group started about 90 ms after each one-second sweep and finished before the next. The other started about 810 ms after a sweep and did its work after the next sweep. A second run exchanged the names. The parent measured each child’s user plus system CPU with `wait4`. A CPU delta is the change between two cumulative readings.

| Across both runs | Finished between sweeps | Crossed a sweep |
| --- | ---: | ---: |
| Jobs with recorded start and exit | 16 / 16 | 16 / 16 |
| CPU measured independently | 718.6 ms | 695.4 ms |
| Jobs with any usable CPU delta in the sealed file | **0 / 16** | **16 / 16** |
| Sum of usable CPU deltas | **None** | **662.5 ms** |
| Sum of usable disk-write deltas | **None** | **1 MiB** |

Each group wrote 1 MiB of logical file content. Logical writes and device traffic are different measurements. The two CPU measures also cover different intervals. A delta after the first observation omits earlier work. The experiment isolates a timing effect. Its frequency in normal use remains unknown.

The [exit reader](../collector/src/tracker.rs#L1235) can obtain final counters. The [conversion to deltas](../collector/src/files/fill.rs#L1127) requires a previous observation and [withholds each counter without one](../collector/src/files/fill.rs#L1273). All 16 between-sweep jobs had `NoBaseline`. Their [event records](../recording_files/src/second.rs#L265) have no field for the lifetime total. In each run the whole-range ranking returned a numeric zero alongside zero known and eight unknown contributions. Treating just that number as inactivity would reverse the diagnosis.

**Change the accounting model first.** Retain verified lifetime totals separately from rates. Count only the residual work that other samples have not already covered. Preserve uncertainty when the execution interval or program is unclear. Repeat the timing swap with immediate reaping, PID reuse and executable changes. Require every available total to survive or carry a reason for exclusion. Sampling more often shrinks the blind interval at a recurring cost. Jobs shorter than that interval can still escape it.

### I2 · Blocking · The saved data can answer a question the viewer cannot

In a separate run, two instances of one executable used 199.5 ms and 20.6 ms of CPU by the parent’s measurement. The production [whole-minute decoder](../recording_files/src/minute/whole.rs#L36) recovered separate process identities with **196.6 ms and 18.4 ms** of usable deltas. The [group query](../recording_files/src/read/decoder.rs#L59) returned **one executable totaling 215.0 ms**. The [desktop table](../desktop/src/live_files_executables.rs#L83) combines members by executable key.

This is direct evidence for incremental work. The existing [process columns](../recording_files/src/minute/encode.rs#L1510) supported a working per-instance read without changing a file. Add a bounded query from a selected App or executable to individual lifetimes and their contributions. Verify it separates two overlapping instances, follows an exit and distinguishes a later reuse of the same PID. This establishes recoverability for the two instances. The cost of scanning hours of raw rows remains unmeasured.

### I3 · Blocking · The answer changes with query width

During a separate 65-second recording, the same fixed one-hour query covered 44 recorded ticks spanning five ten-second buckets. At 600 device pixels the reader returned all 44 ticks. At 300 pixels it returned **one of five buckets and no gap**. Two live reads ten seconds apart agreed. After sealing, the same 300-pixel request returned all five.

[Exact reads include earlier unsealed parts](../recording_files/src/read.rs#L1223). [Summary reads](../recording_files/src/read/summaries.rs#L215) omit the parts the [common reader sets aside](../recording_files/src/read.rs#L1291). Both resolutions need one definition of covered input. Check membership, missing intervals and maxima across rollover, failed sealing and restart. A comparison of graph styles cannot resolve a difference in the underlying records.

## Further decisions from source inspection

* **I4 · Blocking for overnight diagnosis.** The [default retention](../recording_files/src/retention.rs#L199) is a day. [Chart navigation](../desktop/src/live_files_chart.rs#L1679) caps reach at one hour. [Range changes](../desktop/src/live_dashboard.rs#L1640) and [frame construction](../desktop/src/live_files_chart.rs#L385) can initiate a read that [waits for decoding threads](../recording_files/src/read.rs#L1657). Move reads behind a cancellable worker, then test selecting an interval six hours back while collection continues. Measure input to displayed result and peak memory. A visible stall was not timed here.
* **I5 · Blocking for file and network attribution.** An inventory of the [process fields](../recording_files/src/second.rs#L16), lifecycle events and [machine series](../recording_files/src/machine.rs#L119), plus searches for process file descriptors, remote endpoints, flow ownership and parent IDs in the recording path, found no recorded links to answer the transfer question. Start by measuring accessible coverage against known concurrent transfers, descriptor reuse and permission refusals. Require a residual for unattributed bytes. File access, device I/O and network traffic need separate meanings. Host permissions and the cost of deeper tracing remain open.
* **I6 · Blocking for affected upgrades.** [Launch](../desktop/src/live_launch.rs#L343) calls [deletion](../collector/src/recording/delete_older.rs#L17) before [copying retention](../desktop/src/older_recording.rs#L21). For a successfully deleted, unlocked recording requiring an [older writer protocol](../collector/src/recording/format.rs#L30), the later preference lookup accepts the missing directory. Test an eligible legacy fixture with a nondefault period. Preserve a readable fallback and verify the preference before retirement. This was a source trace only.
* **I7 · Should fix before claiming low overhead.** On an 18-core M5 Pro with 48 GiB and macOS 27.2.1, the 65-second collector reported 1.98% of one core and zero slipped ticks. Peak footprint was 31.3 MiB. Its [marker-based estimate](../collector/src/run_report.rs#L510) reported 397 missed process starts out of 4,309 with zero full-buffer drops. Those estimates concern the entire host, separate from the 32 measured jobs. Report source coverage as well as overflow. Compare the same workload unmonitored, recording in the background and displaying charts. Measure slowdown, energy, wakeups, physical writes, memory and input-to-display latency across sleep and restarts. The [thermal view](../desktop/src/live_projection.rs#L1732) warrants keeping for this comparison.

## Cost and alternatives

Estimates below are engineering judgment for one experienced engineer, including integration and regression testing. The alternatives overlap. The full replacement range allows roughly 2–4 months for acquisition and lifecycle, 3–6 for storage and queries, 2–4 for presentation and 2–4 for integration and reliability. No production migration was timed.

| Choice | Order of magnitude | What would justify it |
| --- | ---: | --- |
| Prove the incremental design | 2–4 weeks | Preserve exit totals through replay, expose per-instance results and move one historical query off the UI. Compare it with the same workloads. |
| Harden recording and migration | 3–7 weeks | Version lifetime records, reconcile counters, unify coverage and exercise upgrade, recovery and retention. |
| Replace the desktop query path | 6–12 weeks | Bound caches and outstanding reads, add per-instance drill-down and make longer history interactive across views. |
| Replace storage and querying together | 3–6 months | A competing design beats the repaired path on the same ingestion, recovery, storage growth and historical queries. |
| Rebuild to comparable capability | 9–18 months, low confidence | Several essential workflows remain blocked by inseparable constraints and an alternative demonstrates lower total cost including migration. |

A credible fresh alternative is a local database such as SQLite indexing time-batched blocks, process lifetimes and relationships. It could simplify new cross-entity queries. It also incurs indexing, writing and compatibility costs. Compare it against a small index over the existing files using the same incident trace. Neither approach can restore an exit total discarded upstream. There is no comparative prototype demonstrating that changing the storage engine earns its cost.

Allow another **2–6 months** for rich file and connection attribution under either design, contingent on an access and power experiment. At a hypothetical 10,000 events/s and 64 bytes each, uncompressed events alone would add 55.3 GB/day. Aggregating by process and destination reduces storage but makes some individual events unrecoverable. Decide how much detail must be available retrospectively and label that horizon.

## Reproduction and limits

Use an isolated release build of `collector` and `recording_build` with Rust 1.98.0. All runs used private directories with `collector --files PATH --seconds N`. The installed recording processes remained active. For I1, use two 16-second runs of eight pairs each. Time launches relative to the first recording notification, one pair per second. Each copy waits until 310 ms from launch, hashes a 4 MiB buffer 48 times, writes one new 64 KiB file and exits at about 470 ms. Reap at 740 ms. Confirm the observed sampling pattern in the actual rows. Check both the open files and `MinuteFile::decode_whole` after sealing, restarting the collector if an earlier part remains open. Compare with `Points::ranked_apps` for CPU and bytes written.

For I2, start two instances together for 8.5 seconds, doing seven batches with 36 and three hashing passes respectively. Compare whole-minute rows with `Points::ranked_groups`. For I3, cross a wall-minute boundary before the first sealing pass. Freeze the same range ending just into the second minute, compare exact timestamps binned by ten seconds with `Reader::read` at both widths, and repeat after sealing.

These tests exercised the release collector, on-disk files and reader. Desktop conclusions here come from code inspection. No day-long power test, alternate database benchmark, cross-hardware study, privileged tracing, full local test suite or actual user recording migration was performed.
