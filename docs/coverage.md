# What can a recording explain?

**[C1](implementation-plan.md#phase-5-coverage) on Flightdeck 0.6.14.**
The [installed replay](#installed-replay) covers two minutes on one M5 Pro.
The [private baseline](#repeat-the-observation) at `8a9e9ef2` covers 70 seconds.
Both preserve CPU and memory readings for individual jobs. The largest gap for an
overnight investigation is ownership of network traffic. A disk write and an upload
in the same second can belong to different processes.

| Question at a held second | Replay together | Where the answer stops |
| --- | --- | --- |
| [What ran when the Mac froze?](incident-reconstruction.md) | Compare CPU busy time and memory pressure with each App's footprint and CPU. Open the executable group, separate lifetimes by boot and kernel ID, and check starts, image changes, exits and absences. | A short job can escape discovery or have no CPU baseline. An exit notice does not say who killed a process. Verified lifetime CPU, minimums and parent evidence require the [separate exit trial](recording-format.md#optional-exit-evidence). |
| What filled the disk while the network was busy? | Compare physical reads and writes with non-loopback interface traffic, then inspect process read and write deltas. | The interface scan skips loopback. The ordinary recording lacks volume free space, process network bytes, open files, sockets and endpoints. Disk traffic alone cannot show retained file size or establish which file supplied an upload. |
| Why did sustained work slow down? | Align load, active clocks, GPU activity, temperatures, fan speeds, thermal state, pressure and power with independently timed units of work. | The hottest sensor can change each second. Its key and the number of usable sensors survive sealing. Other sensors' histories and work progress are missing. [C3](implementation-plan.md#c3-verification) measured progress separately. Correlation alone cannot prove throttling. |
| Did energy use fall when a job ended? | Compare system watts, GPU watts and attributed energy with the exit notice, elapsed time and presence of each value. | A missing counter or a source failure is a gap. Check the battery reading's age. Only two of the 120 installed ticks refreshed it. |

## Look up a reading

1. Filter [reference readings](coverage-sources.csv) by source, scope or owner. For
   the three investigations, select `Incident`, then `Freeze`, `Transfer` or `Slowdown`.
2. Look up each key in [recording evidence](coverage-recording.csv) for the native
   unit, identity, acquisition source, cadence, replay count and shared cost.
   The `D.` rows count ticks with [device and sensor detail](recording-format.md#device-and-sensor-evidence)
   in the installed replay. Other rows and source costs describe the private baseline. A
   `+` separates required keys. The operation depends on the reading. For example,
   process CPU percent is 100 times the sum of user and system nanoseconds divided
   by elapsed nanoseconds. Both counters must cover the interval.
3. Apply the access and history rules below. A reference row describes a quantity
   at a scope. Repeated devices, users, Apps and sensors are dimensions of that row.
   The same quantity can occur in several tools and panels. Row counts cannot
   measure the percentage of the product that is complete.

**Recorded** means this run replayed the quantity or the inputs for it. It makes
no claim about identical smoothing, window length, vendor formulas, every device
or a matching desktop control. **Missing** means the ordinary recording lacks
evidence for the requested quantity, identity or time basis. Keys beside a missing
reading show the closest evidence and keep the gap open. For example, coalition
GPU time cannot identify an App. The [collector](collector.md#one-tick) withholds
process GPU attribution because a driver PID can be reused. A blank key has no
demonstrated counterpart. A source may be readable even when its cadence, cost,
retention and replay in Flightdeck remain unverified. **Inaccessible** requires
a reproducible refusal with the OS, hardware, permission and reason recorded.
None is claimed here.

### Access and history

All recording keys were read as an ordinary user on one M5 Pro running macOS
27.3 (26C62). No elevation or new permissions were requested. This establishes
access on that host only. Individual tasks can refuse access. Optional sources
depend on the hardware and OS. No sensor value or process identity is guaranteed
on the next tick.

Use the [continuous clock](../collector/src/recording/mod.rs) for uptime. Subtracting
the initial boot timestamp from wall time would count later clock adjustments.
The [source bits](recording-format.md#what-one-second-holds) cover five sources.
Check the scan state, each disk's failure flag and the individual counters before
adding disk changes. The system bit alone cannot establish that a field was read.
An interface reset can leave a subtotal. Select interfaces by index and name
before adding their changes. Loopback never enters those totals.

The [retention period](recording-format.md#retention) applies to all stored keys,
including the underlying rows of derived readings. The [default](../recording_files/src/retention.rs)
is 86,400 seconds. Detail lasts while the corresponding open or minute file is
retained and readable. Hour and day summaries cannot reconstruct process rows.
The [time picker](../desktop/src/live_files_chart.rs) shows up to a week within
retention. Pin a second in a longer view to inspect its processes. To [search
across a range](../desktop/src/live_process_inspection.rs), zoom to an hour
or less.

## Which gaps change an investigation?

Filter the [catalog](coverage-sources.csv) by `Source = Incident` and
`Status = missing`. Of the 30 rows, 18 concern transfers and eight concern
freezes. The four assigned to Validation need independent evidence of CPU time,
work completed, throughput or the cause of throttling.

Across all sources, 2,076 rows are missing on 0.6.14. Set aside those four
validation rows, 897 System Information declarations without an observed
report key and 292 Product rows such as weather and service dashboards.
The remaining 883 still include repeated readings, hardware inventory and
fields seen only in a reference tool's model.

| Question | Evidence worth adding | What would still be uncertain |
| --- | --- | --- |
| Which App uploaded data? | C5 process bytes by direction and interface class. Keep loopback separate. | The [QUIC trial](recording-research.md#quic-over-loopback) saw UDP counts only. Check for duplicate reporting on a flow with both providers. Linking a file to a destination needs [separate evidence](sensitive-detail.md#c7-six-hour-transfer-replay). |
| Did disk space disappear or was the disk just busy? | C3 free space per APFS container and space in use per volume. For stalls, compare read and write retries with latency. | System and Data share free space. Count it once. Writes cannot identify which volume retained bytes. Retries alone cannot explain a stall. |
| What spiked on the GPU? | C3 renderer and tiler activity alongside busy time, power and changes in the recovery count. | These are device readings. Neither the driver's PID nor coalition time identifies the responsible App. The [known Metal job](implementation-plan.md#gpu-and-power) also fell outside the top ten for CPU and process power. |
| Which sensor heated up before the fan accelerated? | C3 temperature history by sensor key, including failed reads and sample age. | The [collector](collector.md#one-tick) already samples candidates. Replay preserves group maxima and their keys. When the winner changes, the two temperatures may come from different sensors. |
| Did a short process spike in memory before it exited? | C2 peak footprint for the same process lifetime, parent identity, exit status or signal and final CPU evidence. | A lifetime peak can predate the selected interval. A sampled maximum can miss a spike. An exit signal alone cannot identify its sender. |
| Why did the Mac stay awake? | Power mode and sleep assertions with their validity intervals and verified owners. | A system assertion observed once cannot identify a past owner or quantify its energy cost. |

### Individual temperatures after the 0.6.14 inventory

On 21 December 2026 a private five-minute recording on the M5 Pro preserved
268 [SMC keys](recording-format.md#device-and-sensor-evidence) per sweep.
Energy showed the same 257 temperatures and 11 unavailable readings at a held
second in the 15-minute and one-day views. Compare the same key before and
after a fan change. Check its age because the individual readings refresh every
ten seconds. The key alone cannot establish the sensor's physical location.

### Source checks on the M5 Pro

These are ordinary-user snapshots on macOS 27.3. They establish which fields
were visible on this Mac. The corresponding catalog entries stay missing until
an ordinary recording can replay them.

* With `ioreg -r -c IOAccelerator -d 1 -a`, one device exposed integer
  `Renderer Utilization %`, `Tiler Utilization %` and `recoveryCount` fields
  under `PerformanceStatistics`. Check the sampling window and counter resets
  before comparing with IOReport. With class `IOBlockStorageDriver`, all four
  entries exposed `Retries (Read)` and `Retries (Write)` under `Statistics`.
* `diskutil apfs list -plist` showed two distinct volume UUIDs for System and
  Data under one container UUID. Check `CapacityFree` on the container and
  `CapacityInUse` on each volume. Keep purgeable and available space separate.
* `netstat -ibn -I lo0` showed input and output bytes on the link row.
  `pmset -g assertions` showed system sleep prevention. Neither observation
  establishes a process lifetime.
* `/usr/bin/time -l /usr/bin/true` reported peak footprint separately from
  maximum resident size for that child. Access to other processes needs a
  separate check. For paging, `sysctl hw.pagesize` and `vm_stat` agreed on
  16,384 bytes. Converting recorded page counts to bytes requires the source
  Mac's page size. The machine replaying the recording may differ.

## Installed replay

On 21 December 2026, the installed collector on macOS 27.3 recorded a CPU spike.
At 06:43:53 UTC the desktop reader showed 99.9% CPU use, 75.6 °C and both fans
at 0 rpm. The hottest CPU sensor was `Tp0C`. Foundation thermal state and system
thermal pressure both stayed nominal. A temperature peak alone cannot show throttling.

To repeat the comparison, copy all sealed parts of two adjacent minutes from one
run into their date directory under a private root with an empty `open/`. Use the
[traversal below](#repeat-the-observation) and check consecutive tick numbers and
wall seconds. Hold the same second with [flightctl](../desktop/README.md) on
Overview, CPU and Energy. The sample covered 06:43 and 06:44 UTC in three parts
of 60, 28 and 32 ticks. Counts below describe that sample only.

| Evidence | What survived sealing |
| --- | --- |
| Machine | All 79 machine codes appeared on all 120 ticks, counting any instance. Of 65 representative lines, 63 had a value every second. Read latency was undefined on seven ticks and write latency on two. Each had zero operations and zero service time in that direction. |
| Temperature | Each tick had usable readings from 63 of 63 CPU candidates, 42 of 42 GPU candidates and 164 of 165 SoC candidates. Four distinct keys supplied CPU maxima over the interval, eight supplied GPU maxima and three supplied SoC maxima. The groups overlap. A complete key list can still have an unreadable sensor. |
| Devices | Each tick identified 18 core channels, two GPU channels, the GPU memory provider and the battery. On exactly two ticks the battery age was zero. Both had the refresh flag set. |
| Processes | All 18 process fields appeared. Of 169,525 rows, 97,305 carried user CPU and 107,863 carried footprint. All nine coalition fields appeared. Each of the ten ranking measures had known contributors for Apps and for both executable groups within Flightdeck. There were no process network rows or extended exit payloads. |
| Changes | Compare each level with its own previous value only across adjacent ticks of one run. A separate `MinuteFile::decode_machine` check of these three levels and their change markers covered the first 4,001 ticks of the same run. Thermal state, thermal pressure and memory pressure stayed constant. No change marker appeared. Positive events still need verification on a Mac that experiences a transition. |

Compare model, chip, CPU and GPU core counts, memory and battery cycles with
`system_profiler -json -detailLevel mini SPHardwareDataType SPDisplaysDataType SPPowerDataType`.
All six matched. For sysmon at `e92d642`, compare `machine/thermal.m` and
`machine/sensors.go` under `sysmon-exporter` with the Mac dashboard queries.
Thermal state uses Foundation's four levels. The SoC mean needs individual
temperatures, and the dashboard's sensor groups differ from
[Flightdeck's groups](../collector/src/smc.rs).

## Repeat the observation

Use an empty private parent directory and a release build with both helpers together.
Run `collector --files "$parent/files" --seconds 70` without trial flags. Record
the build revision, host, the recorder's final report and the range of wall seconds.
After a clean stop, check the recorder's own PID on the stationary recording.
Use Unix seconds, with `from` just before launch and `to` after the last tick.

```sh
incident_read --directory "$parent/files" --pids "$pid" --from "$from" --to "$to" |
  awk -F '\t' '{ count[$1]++ } END { for (kind in count) print kind, count[kind] }'
```

This returned 70 ticks and 70 process rows. For the full counts below, use
the [incident reader's traversal](../recording_files/src/bin/incident_read.rs)
before PID filtering. The command above only checks one process. A separate
diagnostic counted fields in the production reader's decoded data.
Check file names and headers, read each part once
and reject torn or duplicate input. This sample sealed two parts of 27 and 43
ticks with 70 durable ticks, zero slips, 55,180 process rows, 50,740 coalition
rows and 6,298 events. Within each part, intersect nonzero kernel IDs on exits
with IDs on rows carrying user CPU, system CPU and resident bytes. The two
parts had 25 and 223 such IDs respectively. The inventory stores counts only.

| Key | Replay check and meaning of the count |
| --- | --- |
| F, T | Decode [facts](../recording_files/src/facts.rs) per part. Check run, boot and part, then [tick clocks and source bits](../recording_files/src/second.rs). Elapsed time needs a predecessor. Test the `SOURCE_BATTERY` mask (value 4) for a fresh battery read. |
| M | In each [decoded second](../recording_files/src/open_file/reader.rs), count ticks containing at least one instance of the [machine code](../recording_files/src/machine.rs). All 79 appeared. A counter generally first appears on tick two. |
| P, C | Count rows where `usage.has(index)` holds for each of the 18 [process columns](../recording_files/src/second.rs) and nine [coalition columns](../collector/src/files/fill.rs). Count explicit absences separately. Of 55,180 rows, 51,707 carried user CPU and 3,473 carried a reason instead. |
| I | Count populated process and program entries, attributed rows, and labels across the two parts. Require a nonzero unique ID for an image version. PID alone is a lookup hint. Labels can recur in both files. Use the interface index and name, both disk IDs, and the core and state pair for frequency. |
| E | Count event kinds, sequence numbers, start coalitions and exit notices. The sealed rows had 2,674 starts, 958 execs and 2,666 exits. The separate marker check reported 2,709 starts and 35 missed, with zero drops from a full event list. No exit had an extended payload. |
| L | Call [Reader::read_seconds](../recording_files/src/read.rs) across both files and count present `Points::value` results per [line](../recording_files/src/lines.rs). Check CPU 0 and fans 0 and 1 as representative instances. Class names follow the recorded level order. |
| A, G | Request all ten [measures](../recording_files/src/summary.rs). Count ranked App keys with a positive known count, then repeat for executable groups within the unbundled `collector` App. Zero usage with a known contributor counts. A missing contributor does not. |

The recorder reported 1.99% of one core over ticks 2 through 70. CPU figures in
the CSV are milliseconds per second for an entire source. Count each source
once. The tracker breakdown was events 0.55, scans 0.34, starts 0.28, execs
0.14, watches 0.17 and exits 0.11. The process sweep and tracker share identity
work. Battery rounded to 0.00. Header setup, bookkeeping and reader work have
no isolated measurement here. These figures describe this workload only.

## Reference boundaries

The comparison uses labels, report keys, source code and published examples.
No reference app was installed for the comparison. A declared field can be
conditional or internal. Neither the source counts nor the recording counts
establish that a particular menu was visible.

| Reference | Rows | How to check the reference column |
| --- | ---: | --- |
| [Activity Monitor](https://support.apple.com/guide/activity-monitor/welcome/mac) 10.14 | 112 | Apple guide or the named English localization table in the app's Resources directory, including optional columns. |
| [System Information](https://support.apple.com/guide/system-information/get-system-information-syspr35536/mac) 11.0 | 1,053 | Of 51 report types, 15 were sampled for key presence only. 154 keys matched reports. The other 899 are declarations only. Under `/System/Library/SystemProfiler`, use the named reporter's `.spreporter/Contents/Resources/` and check `SPProperties.plist` or `Localizable.loctable`. |
| sysmon at `e92d642` | 399 | In `grafana/dashboards/<name>.json` use panel ID and query letter. The Mac dashboard has 131 targets plus chip and model. Input names omit `sysmon_`. Other rows cover service health and the Claude and Codex usage dashboards, including table columns. Only query definitions were inspected. |
| [Stats](https://github.com/exelban/stats/tree/v3.1.4) | 139 | Tag and module path. Remote and accessory readings depend on configuration. |
| [iStat Menus 7](https://bjango.com/mac/istatmenus/) | 83 | Product examples, media kit and version history. Cropped submenus and sensor variants remain open. |
| [TG Pro](https://www.tunabellysoftware.com/support/tgpro_tutorial/) | 16 | Guide and M5 Pro example. Verify drive support and fan identity on the target hardware. |
| [TMOG](https://www.tmog.org/) | 105 | Mac screenshots and [release notes](https://www.tmog.org/release-notes.html). Secondary dialogs and optional columns still need a walk-through. |
| [btop](https://github.com/aristocratos/btop/tree/v1.4.8) | 74 | Tag and macOS source path. Its used memory adds active and wired pages. Its GPU memory estimate uses system pages. |
| [Mac Performance Monitor](https://github.com/Zesty0wl/mac-performance-monitor/tree/v2.9.0.317) | 457 | Zesty0wl build 317, tag and path. Confirm which model fields reach the UI and which require helpers. |

## Who owns the gaps?

Acquisition maintains the inventory. Reader owns derived lines and rankings.
For missing readings, the owner column routes investigation under the
[coverage plan](implementation-plan.md#phase-5-coverage). C2 covers process
identity and accounting, C3 machine and device sources, C4 descriptors, C5
traffic by process and C7 flow reconstruction. C6 and C8 govern sensitive
details before capture. Validation owns independent workload measurements.
Product must decide whether remote, service, usage and non-machine readings
belong in Flightdeck. A row grants no permission to collect sensitive data.

The [C4 trial](sensitive-detail.md#c4-controlled-descriptor-history) recovered
files and sockets for controlled children after exit. The ordinary recording
still lacks those process readings, so their inventory rows remain missing.

The [C5 trial](recording-research.md#c5-process-network-bytes) shows numeric
traffic for a process at a held second. The ordinary recording still has only
interface totals. Socket counts cannot identify a file, destination or cause.

**C1 remains open.** Check remaining reference views and conditional fields,
resolve uncertain units and scope, and compare new claims with installed recordings.
Record refusals separately from untested fields. Keep each limitation open
until accepted. Recheck the affected rows when a source, identity or format changes.
