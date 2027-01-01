# What can a recording explain?

**[C1](implementation-plan.md#phase-5-coverage) on one M5 Pro.**
The [installed 0.6.14 replay](#installed-replay) covers CPU and memory by process.
The [comparison](#gpu-and-temperature-replay) adds GPU driver readings on
installed 0.6.15 and sensor histories from an isolated 0.6.17 recording. The largest gap for an
overnight investigation is ownership of network traffic. A disk write and an upload
in the same second can belong to different processes.

| Question at a held second | Replay together | Where the answer stops |
| --- | --- | --- |
| [What ran when the Mac froze?](incident-reconstruction.md) | Compare CPU busy time and memory pressure with each App's footprint and CPU. Open the executable group, separate lifetimes by boot and kernel ID, and check starts, image changes, exits and absences. | A short job can escape discovery or have no CPU baseline. An exit notice does not say who killed a process. Verified lifetime CPU, minimums and parent evidence require the [separate exit trial](recording-format.md#optional-exit-evidence). |
| What filled the disk while the network was busy? | Compare physical reads and writes with non-loopback interface traffic, then inspect process disk activity and bytes on reported sockets. | The interface scan skips loopback. Process traffic can omit web transfers. The ordinary recording lacks volume free space, open files, socket lists and endpoints. Disk traffic alone cannot show retained file size or establish which file supplied an upload. |
| Why did sustained work slow down? | Align load, active clocks, GPU activity, temperatures, fan speeds, thermal state, pressure and power with independently timed units of work. | The hottest sensor can change each second. Its key and the number of usable sensors survive sealing. Individual keys are read each second too. [C3](implementation-plan.md#c3-verification) measured progress separately. Correlation alone cannot prove throttling. |
| Did energy use fall when a job ended? | Compare system watts, GPU watts and attributed energy with the exit notice, elapsed time and presence of each value. | A missing counter or a source failure is a gap. Check the battery reading's age. Only two of the 120 ticks on 0.6.14 refreshed it. |

## Look up a reading

1. Filter [reference readings](coverage-sources.csv) by source, scope or owner. For
   the three investigations, select `Incident`, then `Freeze`, `Transfer` or `Slowdown`.
2. Look up each key in [recording evidence](coverage-recording.csv) for the native
   unit, identity, acquisition source, cadence, replay count and shared cost.
   Start with the version in Population. Unversioned `D.` rows describe the
   0.6.14 installed replay. Other unversioned rows describe the 70-second
   [private baseline](#repeat-the-observation) at `8a9e9ef2`. Costs cover a whole
   source in that run. Count it once. A `+` separates required keys for recorded
   rows. The operation depends on the reading. For example,
   process CPU percent is 100 times the sum of user and system nanoseconds divided
   by elapsed nanoseconds. Both counters must cover the interval.
3. Apply the access and history rules below. A reference row describes a quantity
   at a scope. Repeated devices, users, Apps and sensors are dimensions of that row.
   The same quantity can occur in several tools and panels. Row counts cannot
   measure the percentage of the product that is complete.

**Recorded** means a cited run replayed the quantity or the inputs for it. It makes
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
`Status = missing`. Of the 30 rows, 18 concern transfers, nine concern freezes and three concern
slowdowns. One freeze and all three slowdown rows need independent evidence of CPU time,
work completed, throughput or the cause of throttling.

Across nine tools and the incident questions, 515 rows have replay evidence
and 2,436 are missing. Of the missing rows, 717 are System Information
declarations without observed keys, 337 are Product decisions and four are
validation measurements. The other 1,378 include repeated quantities, hardware
inventory and fields seen only in a reference tool's model.

| Question | Evidence worth adding | What would still be uncertain |
| --- | --- | --- |
| Which App uploaded data? | C5 process bytes by direction and interface class. Keep loopback separate. | The [QUIC trial](recording-research.md#quic-over-loopback) saw UDP counts only. Check for duplicate reporting on a flow with both providers. Linking a file to a destination needs [separate evidence](sensitive-detail.md#c7-six-hour-transfer-replay). |
| Did disk space disappear or was the disk just busy? | C3 free space per APFS container and space in use per volume. For stalls, compare read and write retries with latency. | System and Data share free space. Count it once. Writes cannot identify which volume retained bytes. Retries alone cannot explain a stall. |
| Which App caused a GPU spike? | A reliable link from a driver client to a process lifetime. | Renderer and tiler activity describe the device. Neither a reused PID nor coalition time establishes ownership. The [known Metal job](implementation-plan.md#gpu-and-power) also fell outside the top ten for CPU and process power. |
| Which component heated up before the fan accelerated? | A verified map from key to physical sensor for that model. | Compare the same key from second to second. A peak within a second can still be missed. |
| Did a short process spike in memory before it exited? | C2 peak footprint for the same process lifetime, parent identity, exit status or signal and final CPU evidence. | A lifetime peak can predate the selected interval. A sampled maximum can miss a spike. An exit signal alone cannot identify its sender. |
| Why did the Mac stay awake? | Power mode and sleep assertions with their validity intervals and verified owners. | A system assertion observed once cannot identify a past owner or quantify its energy cost. |

### GPU and temperature replay

On 21 December 2026 the installed 0.6.15 collector saved two minutes from
15:50 to 15:51 UTC inclusive. The 0.6.17 collector ran separately for 14 seconds
with ordinary settings and no trial flags. The desktop reader replayed every
requested second from the sealed files.

| Held reading | Installed 0.6.15, 120 seconds | Isolated 0.6.17, 14 seconds |
| --- | --- | --- |
| [GPU driver](recording-format.md#gpu-driver-readings) | All nine fields on 120 seconds, including measured zeros | All nine on 14 seconds |
| [Individual temperatures](recording-format.md#device-and-sensor-evidence) | Unavailable throughout | Two fresh sweeps ten seconds apart. Each had 268 unique keys, 257 measured and 11 unavailable. The other 12 seconds carried the previous sweep and its age. |
| Overview | Normal memory pressure, nominal thermal state and nominal thermal pressure | Same levels. Neither replay exercised a positive change marker. |

For the installed run, [copy the two sealed minutes](#installed-replay).
For the isolated run, use the private collector's output directory directly.
In `flightctl --recording ROOT`, use `range 15`, then `navigate gpu`, `navigate energy`
or `navigate overview`. For each second, issue `hold SECOND` and `page`. Match
`shown_second` before counting values. On Energy, count distinct labels and
numeric Celsius readings only on sweeps with `age_ns` zero. On GPU, read the
three driver percentages and six driver details. At 15:53:43 UTC on 0.6.17,
IOReport busy time was 0.22% while all three driver percentages were 0%.
Their windows can differ. Renderer and tiler work can overlap.

To verify identity and memory inputs in the same files, call
`MinuteFile::decode_machine` with codes 10, 15 through 19, 114 and 128 through
136. Each tick in each recording had exactly one value for each code.
Code 114 stayed nonzero and constant within each recording. The driver
percentages alone cannot establish this.

For Mac Performance Monitor build 317, add file-backed and purgeable bytes
for cached files. For app memory subtract purgeable from anonymous bytes
and floor at zero. Subtract wired, compressed, app and cached bytes from
total RAM and floor again at zero. At 15:50:00 UTC the cached and remaining
amounts were 24,567,070,720 and 3,354,394,624 bytes respectively. The raw
free-page counter answers a different question.

The 0.6.17 run used 3.25% of one core over ticks 2 through 14. Its SMC work
took 3.82 ms of CPU per second across the whole source. This short run
cannot establish the additional cost of an individual key.

### Replaying the sysmon temperature queries

Use the prefix map in `sysmon-exporter/machine/sensors.go` at `e92d642` and
the positive readings from one fresh sweep. Apply the Mac dashboard's
panel 71 maximum separately to each group. All ten groups had usable
readings in both sweeps. The CPU maximum covered 45 of 46 candidates.
For panels 7 and 16, average only the 20 keys beginning with `TP`. At
15:53:43 UTC their mean was 25.30 °C and their maximum was 26.21 °C.
The desktop's group maximum cannot substitute for that mean.

These are calculations on recorded inputs. The area names follow sysmon's
inferred groups. They do not prove physical placement or give readings
between sweeps.

### Individual temperatures after the 0.6.14 inventory

On 21 December 2026 a private five-minute recording on the M5 Pro preserved
268 [SMC keys](recording-format.md#device-and-sensor-evidence) per sweep.
Energy showed the same 257 temperatures and 11 unavailable readings at a held
second in the 15-minute and one-day views. Compare the same key before and
after a fan change. The key alone cannot establish the sensor's physical location.

### Source checks on the M5 Pro

These are ordinary-user snapshots on macOS 27.3. They establish which fields
were visible on this Mac. Source visibility alone cannot establish replay.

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

On 21 December 2026, the installed 0.6.14 collector on macOS 27.3 recorded a CPU spike.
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
Thermal state uses Foundation's four levels. The SoC mean needs fresh readings for the same keys.
The dashboard's sensor groups differ from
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
| [Activity Monitor](https://support.apple.com/guide/activity-monitor/welcome/mac) 10.14 | 135 | Apple guide, View filters and English localization tables under Resources. Stack samples are on demand. A resource label alone cannot confirm visibility. |
| [System Information](https://support.apple.com/guide/system-information/get-system-information-syspr35536/mac) 11.0 | 1,053 | 334 keys matched reports. The other 719 remain declarations only. See the [report check](#system-information-report-check). Under `/System/Library/SystemProfiler`, use the named reporter's `.spreporter/Contents/Resources/` and check `SPProperties.plist` or `Localizable.loctable`. |
| sysmon at `e92d642` | 400 | In `grafana/dashboards/<name>.json` use panel ID and query letter. The Mac dashboard has 131 targets plus chip and model. Input names omit `sysmon_`. Other rows cover service health and the Claude and Codex usage dashboards, including table columns. Query definitions establish scope. The [sensor check](#replaying-the-sysmon-temperature-queries) uses the exporter too. |
| [Stats](https://github.com/exelban/stats/tree/v3.1.4) | 140 | Tag and module path. Separate optional HID temperatures from SMC keys. Remote and accessory readings depend on configuration. |
| [iStat Menus 7](https://bjango.com/mac/istatmenus/) | 159 | Product examples, media kit, [help](https://bjango.com/help/istatmenus7/), version history and English menu resources from the [7.50.3 archive](https://cdn.istatmenus.app/files/istatmenus7/versions/iStatMenus7.50.3.zip). |
| [TG Pro](https://www.tunabellysoftware.com/support/tgpro_tutorial/) | 28 | Guide, alert and M5 Pro examples, English resources in [2.105](https://www.tunabellysoftware.com/resources/TG%20Pro%202.105.dmg). |
| [TMOG](https://www.tmog.org/) | 220 | Mac screenshots, [Pro examples](https://store.tmog.org/licenses), [release notes](https://www.tmog.org/release-notes.html) and the installed 1.1.0 examples and labels. |
| [btop](https://github.com/aristocratos/btop/tree/v1.4.8) | 74 | Tag and macOS source path. Its used memory adds active and wired pages. Its GPU memory estimate uses system pages. Its GPU temperature averages HID sensors. |
| [Mac Performance Monitor](https://github.com/Zesty0wl/mac-performance-monitor/tree/v2.9.0.317) | 644 | Build 317. Follow each path from `Sources/`. A model can supply a calculation without appearing as its own column. |

### Menus and optional views

Use the files under each app's `Contents/Resources` unless noted below.
An example confirms a display. A translation key identifies a candidate.
It can belong to a different device, edition or screen. A sample image
cannot establish that this Mac supplies the value.

* **TMOG** ships three examples. `DriversSample.png` distinguishes kernel
  memory held by a driver from its size. `AppleSiliconSample.png` shows
  residency by media block. `FlightRecorderSample.png` counts GPU engines
  separately from cores. The seven translations of `Localizable.strings`
  share 1,377 English keys, including connection details, process inspectors
  and storage scans. Live cluster and media detail and trace recording
  require Pro. A socket owner does not establish how many bytes it sent.
* **iStat Menus** puts menu labels under `Contents/Frameworks`. For
  `BBRMenuKit`, `BBRMenubarKit` and `BBRStatisticsKit`, read the matching
  strings file under `Versions/A/Resources/en.lproj` inside the framework.
  The [sensor example](https://bjango.com/images/help/istatmenus7/tab-sensors.jpg)
  separates fan percentage from RPM. The [disk example](https://bjango.com/images/help/istatmenus7/tab-disks.jpg)
  shows two rate pairs without specifying the second window. Its
  [history graphs](https://bjango.com/help/istatmenus7/historygraphs/) average
  six seconds per hourly point and 144 seconds per daily point. A one-second
  spike can therefore have a lower peak in history.
* **TG Pro** distinguishes a hardware-disabled fan from a fan reporting
  zero RPM. The SMART option in `TemperaturePrefsView.nib` cannot establish
  drive support. A numbered Flightdeck fan has no verified left or right
  label, and the averaging window for the menu's RPM remains unknown.

### Process observations and access

In Mac Performance Monitor, `UsageTimelineStore.swift` looks up PID and
start time. It groups samples into buckets of 60 to 3,600 seconds. Creation
can shorten the first bucket. The end follows the bucket width and the
selected window. A bucket containing a sample does not prove continuous
execution. Apple app and media use require a separate per-window opt-in
and Full Disk Access. Neither establishes foreground use.

`HistoryQuery.swift` counts raw process rows with readable footprints.
It weights CPU and footprint by the time to the next such row and assigns
the last row one second. A nine-second interval at 100 MiB followed by
one second at 200 MiB gives 110 MiB. Flightdeck can compute a mean over
covered intervals. It must leave an actual gap uncovered. The reference
disk rate divides cumulative changes by the full first-to-last span.

On 21 December 2026, the installed 0.6.15 replay from 16:57:00 through
16:57:59 UTC held 60 collector footprints of 47,252,008 bytes for one
boot and kernel ID. The CPU view counted 59 measured intervals and one
unavailable. To repeat, copy a sealed minute as in [installed replay](#installed-replay).
In `flightctl --recording ROOT`, use `range 15`, `navigate apps`, then
`process find`, `process search PID`, `process open PROCESS_KEY` and `page`.
Repeat with `hold SECOND` before the search for each footprint. Check
the same process key and shown second. At 16:57:50 UTC, resident memory
was 59,572,224 bytes. Battery reported 14 cycles, a 140 W adapter rating
and 0 W battery flow. The rating cannot substitute for measured draw.

Build 317 registers per-app network tracking as enabled in
`MacPerfMonitorApp.swift` despite the Network view's caption. Users can
disable it. Memory inspection can run locally for owned processes.
Other owners, protected descriptors and threads can require the privileged
helper. The helper also supplies Neural Engine power. The Disk view
requires an available NVMe log for SMART health. These conditions describe
the reference. No extra access was granted to Flightdeck.

### System Information report check

On macOS 27.3, `system_profiler -listDataTypes` listed 51 types. For each type,
run `system_profiler -json -detailLevel mini -timeout 8 TYPE` as an ordinary
user. Retry a missing report with a 30-second timeout as needed for Fonts
and Wi-Fi. Match the bracketed key within that report type, including nested
records. Ignore empty values and container names. Keep the key and report
type only. Names, addresses, paths and identifiers can be private.

The check returned 35 nonempty reports and 16 empty ones. Together with the
earlier observations, 334 catalog entries have a matching key. A key such
as `_name` can occur at several levels. Its presence does not verify each
device, unit or displayed label. The Applications report was empty even at
default detail. The FireWire reporter had declarations but no listed report
type. Neither observation establishes an access refusal.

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
files and sockets for controlled children after exit. Settings in the installed app
offers both histories, off until the user turns one on. Until they are
[checked there](sensitive-detail.md#still-to-check), their inventory rows remain missing.

The process card and every page by App show the
[external traffic](recording-research.md#what-every-process-sends-and-receives) of each
process, HTTP/2 and HTTP/3 included. The card adds what stayed within the Mac at a held
second from the [sockets macOS reports](recording-research.md#c5-process-network-bytes).
Neither count can identify a file, destination or cause.

**Limit of the comparison.** The catalog includes conditional fields even
when the only evidence is a label. Exhaustive coverage still needs confirmation
of the live TMOG Pro inspectors and device-specific iStat Menus and TG Pro
menus. Check their labels, units and scopes against the catalog. Keep a
missing reading separate from a tested access refusal.
