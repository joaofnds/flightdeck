# Window resume performance

The [architecture guide](architecture.md) describes the process boundaries, reader
ownership and window-state decisions. This report records their measured costs and
the protocol for reproducing them.

Every page draws from the recording's files. A window macOS hides lets go of what its charts
read, and the charts keep the seconds the files held before the hide until the files are read
again (`files_chart_hidden` in `desktop/src/live_files_chart.rs`). A window shown again reads
the files at its next frame, so the charts it draws hold no second older than those the files
held at the show (`files_chart_read_since_hidden`). A watch on the files the recording appends
to wakes the page as a second lands, so a shown window draws each second as it arrives rather
than at the page's next tick (`desktop/src/live_files_watch.rs`).

The measurements below were made on builds whose live pages read through an in-memory store
fed by a shared-memory ring, which the files replaced. They record what that design cost and
say nothing of the files' resume, which the protocol under Profiling and reproduction measures.

## Measurements

Measured on 2026-10-26, Apple M5 Pro, macOS 27.0.1 (26A434), release builds with six
Polars compute threads and one asynchronous thread. The frozen real recording held
7,882 sealed windows and a 120-publication live ring; the current 1,080 observations
held 498,050 App rows. Both builds read the same immutable files, dictionary bytes,
raw counters, run identities and endpoint, publication 12,671.

These measurements predate holding the loaded hour and keeping the Store active on
other live pages: the builds they measured loaded only the selected period. The
measurements of returning to Overview and switching ranges below cover the current
behavior.

Native windows were explicitly shown and activated at 1,320 × 900 logical pixels,
display scale 2. Automation started Animate fans off; no hardware reveal was requested
and scrolling stayed at the top. The recorded hardware animation state was inactive.
macOS Reduce Motion was not recorded, and background activity was not controlled.
The primary matrices ran baseline then optimized; reverse-order checks are recorded
below. Archived measured executables have these SHA-256 identities:

| Executable | SHA-256 |
| --- | --- |
| Native baseline | `a27c3f289fb97676422db0be404b19aecd01f09fdd88e4d96cecc2a8baf08f11` |
| Native optimized | `f02da685c5fb7b4f616bd4abe723dc79c2320d0f20aecfd15af3c4389aeca0c6` |
| Store baseline | `d62bdefd45cfa697cd761046362ef14d017bca5fbf2bc83a4ce5070319a56723` |
| Store optimized | `7ecb74f2a2ef01038aa41b59fe843d7234cc2f17b321e31dff12e776dfb9b5ea` |
| Native final repeat | `1306137d40f8b361ab35dd046d62358089873e72dc7da04ccd4692e3a1f57e32` |

The baseline uses production behavior from `a68f115` with the same opt-in measurement
code. The commit `measure live window resume through the native frame` supplies that
instrumented baseline; its successor contains the optimizations. Build each revision
in turn and preserve the release executables to compare them against one fixture owner.

Native latency runs from the production visibility callback to the end of the first CPU
frame that draws a fresh, drawable Store View on Overview, as that frame is handed to the
GPU. It includes UI scheduling and projection, and excludes GPU display latency. The
samples below ended later, at the start of the frame after that one, so each is an upper
bound on the frame's completion. That later frame also waits out GPUI's cap of about 30
frames a second for a window that is not focused. The restore samples below began at
the visibility callback. A show the app makes now begins its epoch as it shows the window
(Profiling and reproduction), so a restore sample taken now also covers the wait for macOS's
report of the show, which no sample here measures, and is not comparable with these. CPU time
sums all process threads. Seven warm restores follow one discarded warmup for each range. The
harness verifies ingestion has parked before each show; it never forces a draw while awaiting the
measured frame.

| Selected range | Warm native frame, before → after (median ms) | Process CPU, before → after (median ms) |
| --- | ---: | ---: |
| 5 minutes | 172.1 → 19.5 | 507.7 → 10.3 |
| 15 minutes | 209.9 → 23.8 | 787.0 → 16.2 |
| 60 minutes | 264.3 → 23.7 | 1,093.6 → 17.8 |

A reverse-order repeat with that day's final implementation, seven warm 15-minute restores
per build, measured 21.5 ms and 11.7 ms CPU for optimized, then 207.0 ms and 758.4 ms
CPU for baseline. The final repeat includes the post-admission overwrite recovery and
reopen scheduling corrections. Foreground loss or incomplete initial histories invalidate
a run; the repeat waits for complete initial histories before its discarded warmup.

These warm restores have no new publications. A second experiment starts each fresh
process behind the frozen endpoint, parks ingestion, then reveals 1,800 publications.
This exceeded ring retention, so the measured builds reloaded the selected period.
Checkpoints hide whole sealed minutes, so the initial displayed endpoint is about 30
minutes behind.
All measured restores reached the captured endpoint without error. Three independent
processes per build and range give these medians:

| Selected range | Native frame after long gap, before → after (ms) | Process CPU, before → after (ms) |
| --- | ---: | ---: |
| 5 minutes | 183.5 → 143.3 | 638.5 → 305.9 |
| 60 minutes | 282.8 → 237.1 | 1,375.6 → 841.5 |

The Store-only gated benchmark separates ingestion from UI and the legacy reader.
For a covered 30-publication gap, median wall time falls from 147.6 to 28.3 ms with
five minutes selected, and 240.2 to 30.0 ms with an hour selected. The corresponding
CPU times fall from 308.5 to 27.6 ms and 856.6 to 28.9 ms. For the 1,800-publication
gap, wall time falls from 145.7 to 128.5 ms and 239.2 to 220.4 ms respectively.

Warm native restores submit zero page-reader requests, versus one before. A pinned
native restore submits zero requests and keeps the Store inactive and paused. The
Store's footprint stays between 248.1 and 248.3 MB over 100 warm restores, with a
248.3 MB lifetime peak. Warm native lifetime peaks across the three ranges reach
899 MB, versus 1,317 MB before. Cold hour restores do not improve peak footprint:
the three-process maximum is 1,152 MB versus 1,100 MB, while the retained presentation
and replacement overlap.

The files were filesystem-cache warm: measured disk-read bytes were zero. These
numbers establish neither cold-storage performance nor a percentile latency target.
They are local observations on a busy development Mac, not timing thresholds for CI.

### Returning to Overview and switching ranges

Measured on 2026-10-28, Apple M5 Pro, macOS 27.2 (26B123), release builds with the same
pools. Background activity was not controlled. Each native figure is the CPU frame upper
bound described above, from one fresh process. The measured executables have these
SHA-256 identities:

| Executable | SHA-256 |
| --- | --- |
| `flightdeck` | `9a5222b5aba807cabacc8d8012a49691fcb4b7ef9f62bf6e8748ec75bc314bf9` |
| `flightdeck-control` | `1963146e4d1f54f68bf3863e6cd111ec1895695abd6dbaa92f3e9ecc232d49cb` |
| `resume_bench` | `b304d649512af600859112e0fddb8440beefebcc624b3040073a31a1a1dca871` |

The fixture froze the newest 150 sealed windows of the real recording. With the CPU page
showing, the fixture revealed 150 or 3,500 publications at once, and the return to
Overview then drew in 14.9 and 14.8 ms, with 28.4 and 21.6 ms of process CPU. The Store
had kept its View current on CPU, so the return drew that View at once. The navigation
still asks the page reader for the page, as every navigation does, and the charts do not
wait for its reply.

Revealing a gap at once is not what a real stay does. It overruns the ring of the active
Store, which then goes on from the ring's oldest publication and leaves the overwritten
seconds out of its View, so the measured Views lacked most of the gap. A real stay
publishes one second at a time, which the Store ingests as it goes. Two real stays on the
live recording could not be measured: about 15 s and 60 s into them, macOS reported the
window as not visible, likely covered by other windows, so it parked the Store as a
hidden window does and drew no frames to time. A View holds at most the loaded hour
however long the stay, and redrawing a whole hour's View on live Overview took 5.8 to
14.6 ms on the live recording, but a return after a real stay of minutes or an hour was
not observed.

Switching among 5, 15, 30 and 60 minutes on live Overview drew in 5.6 to 14.1 ms before
leaving Overview and 6.5 to 13.9 ms after returning, in both fixture processes. No switch
submitted a page-reader request or changed the Store's version, so each redrew the hour
the Store already held. Measured disk-read bytes were zero, which is weaker evidence,
since the files were filesystem-cache warm.

Ingesting on other pages showed no CPU cost the measurement could resolve. Over 60 s on
the CPU page of the live recording, this revision used 6.99 and 6.94 s of CPU, against
5.15, 6.92, 7.22 and 8.30 s across four runs of the base `8e7e663`, which parked the
Store there. The base's own runs spread over about 3 s, or 5% of one core, so a smaller
cost would not show.

A hidden window parks the Store, and showing it reads the sealed minutes it missed. The
Store-only gated benchmark, three fresh processes per gap, gives these medians in
milliseconds. A gap counts publications, about one a second. A 30-publication gap stays
inside the ring and reads no sealed minute. The base reloaded only the selected period,
so after a gap longer than 15 minutes it read less than this revision with 15 minutes
selected, and kept only the newest 1,043 seconds where this revision keeps the loaded
hour. Past about half an hour, the catch-up costs about what reloading the whole hour
does. The base and this revision were not run interleaved, and a build of this change
from before its last corrections measured 259.1 ms at 3,500, so differences of about 10%
are within what reruns showed:

| Gap (publications) | This revision, wall / CPU | Base at 15 minutes, wall / CPU | Base at 60 minutes, wall / CPU |
| ---: | ---: | ---: | ---: |
| 30 | 23.3 / 22.3 | 23.9 / 23.6 | 22.5 / 22.5 |
| 150 | 89.4 / 180.9 | 137.6 / 489.9 | 209.2 / 789.5 |
| 1,800 | 207.1 / 665.5 | 138.9 / 504.9 | 206.0 / 777.6 |
| 3,500 | 236.1 / 782.7 | 135.4 / 481.7 | 202.7 / 760.7 |

The read benchmark's test build measured a return again on 2026-11-16, on an Apple M5 Pro
with the bench recording. A return that continues the store's seconds after a gap of 20, 40
and 59 minutes took 0.50 to 0.59 s, 0.75 to 0.81 s and 1.19 to 1.24 s in three runs, about
0.33 ms for each further second it handed over. A return after an hour or more, whose hour
no longer holds the store's newest second, loads the hour in place of the seconds the store
holds. Decoding one minute at a time, as it did until that day, that took 3.82 to 3.89 s.
Decoding six neighbouring minutes at once, over a store that held the hour, it took 1.09 to
1.23 s in four runs, and 1.84 and 2.05 s in two runs made while another program used seven
cores. The store then held the same machine seconds, Apps, earlier seconds, sampled seconds
and rankings as after a load one minute at a time, and the same 338 stretches.

Six minutes at once cost memory. The footprint peak of the benchmark's process was 351 to
412 MB, against 154 to 167 MB one minute at a time, and the store's budget peak was 400 to
546 MB, against 118 MB. Under a byte limit of 300, 200 and 150 MB the load six at once left
minutes out and handed over 2,354, 1,200 and 780 of the hour's 3,374 seconds. The Store
retries such a load at once, one minute at a time, which took 3.68 to 3.95 s in three runs.
In a trial that was not kept, three minutes at once took 1.71 to 1.94 s and two took 2.47 to
2.58 s.

### Charting Apps over the loaded hour

Measured on 2026-10-28 on the same machine, on a fixture of the newest 150 sealed windows
of the real recording, with fresh processes run one after the other on that fixture: one
of this revision, one of the base, then a second of this revision. The base is `37630ad`,
whose Store chose each chart's leading Apps at every publish over its newest 960 seconds.
This revision has the page choose them over the picked range each time it draws a View,
so at every publish as well as at every range switch, and the View holds each App's sums
for every ten seconds of the loaded hour. The measured executables have these SHA-256
identities:

| Executable | SHA-256 |
| --- | --- |
| `flightdeck` | `7fcdf50e4644f8c528ba20f27231c5192b015cc0f43fc1a65a8a0a87278e58f9` |
| `flightdeck-control` | `1963146e4d1f54f68bf3863e6cd111ec1895695abd6dbaa92f3e9ecc232d49cb` |
| `resume_bench` | `5d8277fec5fc29f4544a5eb947f31fc7fb96b63be2529805491efbf1dcbd6236` |
| base `flightdeck` | `6913f92c01b17c23171cf30a308c9e5091bf0efc0541869a945a9d590fe1d8ff` |
| base `flightdeck-control` | `d9f87594209bf13a9029a38222a309ff36ba8196bda0cf8470f92fd98038b19d` |

At 60 minutes, Overview's CPU, Memory, Disk and Energy charts by App drew their Apps
across the whole hour, and a hover on the older part of the CPU and Memory charts listed
each App's mean over its ten seconds.

Ten switches among 5, 15, 30 and 60 minutes drew in 50.7 to 59.2 ms with 20.4 to 26.7 ms
of process CPU, against 34.2 to 38.4 ms, and once 9.3 ms, with 6.9 to 11.7 ms of process
CPU for the base. An earlier process of this revision on the same fixture drew its
switches in 17.4 to 29.9 ms with 15.8 to 23.6 ms of CPU, so the frame bound moves between
processes by more than the two builds differ, and the process CPU is the steadier
comparison. No switch submitted a page-reader request or changed the Store's version, and
measured disk-read bytes were zero. A `sample` of 20 switches between 5 and 15 minutes put
about 10 ms of each on the main thread, nearly all of it in building the charts by App from
the View, and about 7 ms of that in attributing the Apps of each second and stretch.

Between switches the page draws each View the Store publishes. On the live recording at 60
minutes, about one View a second, a `sample` of 61 Views found the main thread busy about
13 ms per View. About 4.8 ms of each went to drawing the charts by App from the View: about
3.8 ms choosing their leaders over the hour and about 0.7 ms attributing their Apps. The
process used 1.76 s of CPU over the 62 seconds, while another process on the machine held
about 660% CPU and the load average stood at 9.76.

The process footprint read 790 to 818 MB for this revision and 739 to 762 MB for the base.

The Store's startup was measured alone, with `resume_bench` built from each revision with
one addition: after its startup record it takes Views until one holds every App the
revision loads, and reports that View. For this revision that is a View whose
`apps_loaded` is set. The base holds no Apps of the older minutes, so its probe waits for a
View whose cohorts cover a second. These probe builds ran five times each, alternating
between builds, on a fixture frozen later from the newest 150 windows, whose newest second
stood 261 seconds after the first fixture's. Their SHA-256 identities are
`8fe612867acd362a2e1cd25802867c6dda23b0a27376a85796f0a6c2dadee52a` for this revision and
`feca0529ffbb8224ac372f1d5bac5b7cd0a109e715977b2d465c81f028b6a8b2` for the base.

| Store startup, five runs | This revision | Base |
| --- | --- | --- |
| Wall time to a View with every App | 324.9 to 385.6 ms, median 364.8 | 253.7 to 288.7 ms, median 256.7 |
| Process CPU | 1,382 to 1,611 ms, median 1,535 | 815 to 879 ms, median 826 |
| Process footprint | 343.7 to 352.8 MiB, median 348.8 | 236.0 to 251.7 MiB, median 243.0 |

Both Views held 516,553 App rows at their 1,080 seconds, and neither process read bytes
from disk. The rows decoded differ: the base decodes the Apps of the minutes those seconds
span, and this revision decodes the Apps of every loaded minute to add them up by stretch.
A Time Profiler run of one startup of each put 555 ms of the loader threads in reading App
rows for this revision against 147 ms for the base. In an earlier run of each that recorded
both Views, the startup record's View already held every App: until `d9391c3` the Store
published no View before it held the whole hour's Apps.

The Store now hands over its first View once it holds every minute's machine seconds and
the live span's Apps, which the default 15-minute range draws, and adds the older minutes'
Apps to its stretches once the window has taken that View. Launches were measured on
2026-10-29 with the native app, eight of each build interleaved on a frozen copy of the
real recording, each with its own collector, while the load average stood at 2.5 to 4.7.
The time is from spawning the app to the first card reading its control socket reports.

| Native launch, eight runs | `d9391c3` | Without the wait for the first View | Base |
| --- | --- | --- | --- |
| First readings, median | 325.4 ms | 357.8 ms | 335.8 ms |
| Median difference from the base in the same round | -11.4 ms | +20.4 ms | |
| Rounds later than the base | 4 of 8 | 8 of 8 | |

Without the wait, the pass's loaders take the cores the window's first frame needs. A
probe build of the change without the wait, launched three times, found the first View held
the live span's 1,080 seconds and 8 Apps in each chart by App, 20 ms before the first
readings, and the View with the older minutes' Apps followed about 230 to 250 ms later. The
wait changes only when that second View comes. The launched `flightdeck`
executables have the SHA-256 identities
`7fd29af824e30bc5d0302cf2790e8239706ecf4965589607a4db66f93d45a098` for `d9391c3` and
`120c25f4b488562edee23c6fa8a4acc27643d51aab4def7394fa48aac2583cad` for the base.

The pass decodes the older minutes' Apps on three loaders, where those launches ran six. One
more ends the pass sooner and takes the footprint higher while it runs. `just read-benchmark`
runs the loaders alone, with no Store taking what they hand over. On an hour of an Apple M5
Pro at about 860 processes, on 2026-11-16, six loaders decoded it in 169 ms and took the
process's footprint from 7 MB to 168 MB, and three in 252 ms and to 113 MB, the lowest of five
runs of each in turn. In three runs of each, two loaders read 352 ms and 91 MB, and one
655 ms and 75 MB.

The Store reserves the stretches when it starts: 375 buffers of 2,048 rows, whatever the hour
holds, which a page holds in RAM only once a stretch writes to it. A row took 152 bytes when
this was measured, 116.7 MB (111.3 MiB) in all. A row adds up GPU time too and keeps once what
its amounts repeat of one another, so it takes 88 bytes and the reservation is 67.6 MB
(64.5 MiB), which this pair did not measure. A row whose amounts do not repeat keeps them in
160 bytes outside the reservation, which 3.2% of the rows of this Mac's stretches did.
`vmmap -summary` of one process of each, once it held every App, counted
327.7 MiB allocated in malloc zones for this revision against 198.0 MiB for the base. Of the
difference, 43 MiB more sat in malloc regions holding live data and 59 MiB more in freed
regions that stay dirty, and an earlier pair put the freed difference at 88 MiB. The live
difference is above the 19 MB the stretches were estimated at when they were chosen. The
reservation is half the 135 MB that holding every App at every second of the hour would take
at 461 Apps a second, and the stretches fill it only if each holds 2,048 Apps.

## Profiling and reproduction

Build the app at the release profile's optimization with debug assertions on, since a dev build
times unoptimized app code, with the recording process and its builder beside it:

```console
export CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true
cargo build --locked --release --target-dir target/files-measure -p collector \
  --bin collector --bin recording_build
cargo build --locked --release --target-dir target/files-measure \
  --manifest-path desktop/Cargo.toml --features automation --bin flightdeck --bin flightdeck-control
```

For native samples:

```console
flightdeck --files FILES --control SOCKET --minutes 15 --seconds 120
flightdeck-control --socket SOCKET --command show --command profile-resume \
  --command 'range 5' --command profile-cycle
```

`--control` exists only in automation builds, and the window it opens records into `FILES`,
a new directory outside the Flightdeck folder. `profile-cycle` minimizes the window, waits
until macOS reports it hidden, shows it again and returns after a new measurement epoch
completes. Every show the app makes, that of `show`, of `profile-cycle` or of a click on the
menu bar icon, runs the one show of the window the app has, which starts its epoch as it shows
the window, since a frame may draw before macOS reports the show, and that report starts no
second epoch. A show the app did not make starts its epoch at macOS's report of it.

The measured frame is the first that draws the files as read since the window hid, or the
first after that read failed, which the sample's `files_failure` then names. After
`profile-navigate` it is the first frame that draws the charts in view from the files read for the
page moved to. `profile-scroll X Y DELTA_Y` scrolls `DELTA_Y` points down at the point `X Y` as a
scroll wheel does and returns the first frame that draws from the files every chart the scroll
brought into view. Timing starts at dispatch. When the list has just rebuilt its rows, it waits
one frame before applying the wheel distance. That frame counts toward `frames` and cannot finish
the measurement. A newly visible chart can take a further frame to populate once the page knows
which charts are in view. A scroll that leaves the list in place is refused, including one
clamped at the end of the list.

To measure pointer moves, match each `move X Y` reply's `hover_id` to the same ID in
`hovers.latest` for that window. Check the route and second as well as `complete_ms`. A null
ID means the move started no new preview, as when it stayed on the same second. A null time
means the preview never completed successfully. Scrolling can bring a new plot under a
stationary pointer and produce its own timing. The total count includes those hovers too.
Read the report before its last 64 entries roll past the moves under test.

For a return after a gap, minimize the window, wait out the gap while the recording process
records, and issue `profile-cycle`. Polling `state` while the measured frame is pending forces
draws and invalidates the timing.

To measure a return to Overview from another page, launch with a `--seconds` deadline longer
than the run, since the app quits when it elapses:

```console
flightdeck --files FILES --control SOCKET --minutes 15 --seconds 600
flightdeck-control --socket SOCKET --command show --command profile-resume
flightdeck-control --socket SOCKET --command 'profile-range 60'
flightdeck-control --socket SOCKET --command 'navigate cpu'
flightdeck-control --socket SOCKET --command 'profile-navigate overview'
```

Send `profile-resume` before the timed commands: `profile-navigate`, `profile-range` and
`profile-hold` time nothing until it has enabled the measurements, and otherwise fail
after 5 s with "fresh resume frame did not arrive". Keep the window uncovered throughout,
since a window macOS reports as not visible lets go of what its charts read and draws no
frames to time.

`profile-navigate ROUTE` opens the route as a sidebar click does and returns the measured
frame of the page moved to. `profile-range MINUTES` picks the range as the range picker does
and returns the first frame after it, on every page and with a second held. `profile-hold
SECOND` holds the second as a click on a chart of the live Mac does and returns the first
frame after the hold has that second's complete reading, or after its read failed, which the
sample's `hold_failure` then names. It refuses a second past the last second the charts draw,
which no click picks, and any hold while the app follows no live Mac or has read none of its
seconds yet, on whichever page is open.

For stack profiling, attach `/usr/bin/sample PID 3 1 -mayDie -file OUTPUT` while a
separate control client runs repeated cycles. Use those samples for attribution, not
latency comparisons. The desktop tests of this measurement are in
[`live_files_resume_tests.rs`](../desktop/src/live_files_resume_tests.rs).
