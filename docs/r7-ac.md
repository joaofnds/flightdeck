# R7 on AC power, 14 December 2026

**This candidate did not clear R7.** The private candidate met the short recorder CPU, hidden desktop CPU and visible Overview CPU limits. One Apps run reported 874 missed starts out of 1,630 despite saving every tick. The ranked trials timed work inside the app. Actual presentation and the first frame a user sees after reopening still need measurement.

The [measurement contract](implementation-plan.md#measurement-contract) sets the limits. The [preflight record](https://github.com/joaofnds/boards/issues/520) holds the individual timings, misses, resource counters and recording digests. The [discovery investigation](https://github.com/joaofnds/boards/issues/386) tracks the discrepancy.

## Conditions

Baseline B is `84ad196579857b008ac3f6091f845852aaf94337`. Candidate C is `2a27ec665c1c7a9de5cd06dd8dc9b8942cb6e7bf`. Both ran on Mac17,8, 18 logical CPUs, macOS 27.2.1, Rust 1.98.0. The host limits were 12,000 processes and 8,000 per user. The last scan of each short standalone run read 614 to 627 processes with 354 refusals.

Build each revision in its own archive with locked dependencies and the [bundle check](../justfile). Use the packaged executables with private homes, temporary directories and fresh `--files` roots. Use the release build with the automation feature only for the ranked trials. The trials left login registration, installation and power settings alone. Check for AC, thermal warnings and competing builds and collectors at both ends. These checks cannot identify all competing work between samples. Background applications remained available. Runs were serial, with the order of the revisions reversed between workloads.

A separate process sampled `proc_pid_rusage` v6 every 250 ms, converting Mach time to seconds. CPU is the change in user plus system time divided by elapsed time, as a percentage of one core. For 66-second runs use the samples nearest seconds 2 and 62. Peaks use the highest reported lifetime physical footprint. The simultaneous peak uses the largest sum at one sample. A short helper can run between samples, and a process can reach a higher peak before exit. Energy comes from the process energy counter. Disk writes are bytes attributed to that process by the OS. They can differ from logical writes and from file sizes. The meter did not measure GPU activity, network traffic or whole-machine energy.

## Recording

Start the packaged collector with `--seconds 66`. At second two start the candidate's [fork generator](../collector/src/bin/forkrate.rs) with the requested rate, 60 seconds and a 6 ms sleep per child. Use two generators at 872/s for 1,744/s. Also run each workload alone. Each cell with a pair gives B then C.

| Forks/s | CPU % | Peak MiB | Missed starts B | Missed starts C | Late forks alone / B / C |
| ---: | ---: | ---: | ---: | ---: | ---: |
| Rest | 2.55 / 2.51 | 26.17 / 29.17 | 0 of 76 | 1 of 847 | None requested |
| 100 | 3.33 / 3.24 | 33.00 / 24.73 | 18 of 7,109 | 33 of 7,620 | 0 / 1 / 1 |
| 1,000 | 3.60 / 3.61 | 47.58 / 48.20 | Unknown | 3 of 60,085 | 423 / 640 / 474 |
| 1,744 | 5.85 / 5.69 | 52.70 / 50.28 | Unknown | Unknown | 110 / 226 / 198 |

These runs used the former 5% one-minute ceiling at rest and at 1,000/s. They were too short to check the [five-minute limit](implementation-plan.md#recording-cpu). Both recorders stayed below 64 MiB. All eight recordings made 66 ticks durable with zero slips, late appends or full-list drops. The generators completed and reaped 6,000, 60,000 and 104,640 children respectively in each condition. Late means the next scheduled start had arrived. Exclude setup pilots and an interrupted 1,744/s baseline whose log command stopped the run before the final report.

At 1,000/s the recorder averaged 77.64 / 67.35 mW, with 353 / 356 interrupt wakeups, 1,114,112 / 1,597,440 disk bytes written and 6,458,653 / 7,347,481 logical bytes written. A single pair with different background activity cannot establish an energy saving or a write regression.

The [start estimate](../collector/src/run_report.rs) counts the PID interval between marker children, subtracts PIDs already live on the first scan, then compares with observed starts. Possible wrap or more starts observed than estimated leaves the result unknown. These are host estimates. The generator independently counts its own jobs. A durable tick does not establish that every short job was discovered.

## Builds and summaries

Build the candidate collector into separate empty targets with `cargo build --locked --offline --jobs 2 -p collector --bin collector`. The builds took 15.21 s alone, 15.53 s with B and 15.24 s with C and produced identical binaries. B missed 6 of 863 estimated starts and C missed 2 of 352, both below 5% with zero full-list drops. The candidate's 100/s trial and the baseline's short build each left one open part. The next launch on a copy sealed each part.

For the longer trial, run C alone with `--seconds 3630`. Starting two seconds in, launch one clean release build every minute for an hour, using the same Cargo command with `--release --jobs 1` in place of `--jobs 2`. Leave the Mac available for ordinary use. Each of the 60 builds matched the packaged collector byte for byte. Build times ranged from 23.11 to 24.99 s, median 23.30 s. Each minute included ordinary host activity between builds. With only one revision measured for an hour, sustained slowdown remains unknown.

- The collector averaged 2.07% of one core over the timed hour. The busiest minute used 2.22%. Recorder peak was 39.74 MiB and sampled simultaneous recorder plus builder peak was 72.67 MiB. The 64 MiB limit applies to each process separately.
- All 3,630 samples were durable at exit. The recorder reported zero slips, zero missed append deadlines and zero full-list drops. The second-level Overview reader found no gaps across all 3,630 seconds. The collector reported possible PID wrap, so discovery over the hour remains unknown.
- The collector averaged 27.71 mW, with 19 idle and 21,187 interrupt wakeups, 90,112 disk bytes read, 41,115,648 disk bytes written and 91,621,817 logical bytes written. At exit the 61 minute files occupied 23,363,896 bytes by length and the completed hour file 9,257,498 bytes. These figures exclude the reserve. The writes exclude the builder.
- Replay the [packaged builder](../collector/src/bin/recording_build.rs) with `/usr/bin/time -l`, grouping the 23 and 38 minute files by UTC hour. Peak footprints were 35.34 and 36.34 MiB. The first output matched the live hour file byte for byte. Building a day file from those outputs peaked at 16.64 MiB. A separate complete generated hour at 1,000 processes peaked at 31.11 MiB and its day summary at 13.75 MiB. All five replays reported zero omitted inputs, columns, Apps and groups.

## Desktop

Run the packaged app directly with `--closed`, which the build measured here named `--agent`, for 66 seconds, or use `--seconds 66 --page overview` and `--page apps`. To test failure, put a regular file at `open` inside a disposable recording. Each agent logged three refusals. Each pair gives B then C.

| Mode | Desktop CPU % | Recorder CPU % | Desktop peak MiB | Simultaneous MiB | Tick to draw p95 in ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Hidden | 0.036 / 0.039 | 2.58 / 2.62 | 15.5 / 15.4 | 42.0 / 38.3 | Hidden |
| Hidden, recorder refused | 0.032 / 0.033 | Unavailable | 15.2 / 15.0 | 15.1 / 15.0 | Hidden |
| Overview | 0.95 / 1.18 | 2.65 / 2.75 | 230.3 / 253.0 | 258.5 / 286.2 | 32.53 / 34.37 |
| Overview repeat | 0.92 / 0.94 | 2.65 / 2.64 | 244.8 / 244.3 | 273.0 / 269.8 | 33.11 / 33.23 |
| Apps | 2.02 / 2.04 | 2.58 / 2.63 | 271.5 / 269.8 | 287.6 / 287.9 | 44.57 / 44.04 |

The hidden app stayed below 0.1% and Overview below 3%. The first Overview pair saw 76 and 4,224 host starts respectively. Its CPU difference shrank on reversal. Every timed 66-second window reported 65 durable ticks and 65 chart draws. Each retained its last 64 consecutive timings. Sum tick to watch and watch to draw for each second before ranking. On the candidate the two stages separately had p95 of 28.36 and 6.50 ms for Overview, 27.71 and 6.23 ms on repeat, and 27.28 and 17.35 ms for Apps.

## Ranked interaction

Generate the previous 61 complete UTC minutes in a private directory with the [benchmark writer](../recording_files/src/bin/recording_bench.rs). The temporary generator called `windows_write` with that interval, 1,000 processes and 25% changing. Verify 61 minute files before launching with `--files` and `--control`. The app adds live seconds with fewer readable processes. The trials reused the page cache without controlling it.

Use the [automation protocol](window-resume-performance.md) at 1,320 × 900 points, scale 2. Show the window, enable `profile-resume` and warm each page at 60 minutes. Alternate 15 and 60 minutes 20 times each on Overview then Apps. Switch, hold a second 10% to 89% back, return to live, scroll 520 points down and back at (760, 520), then hover at (300, 760) and (430, 760). Leave 200 ms between measured steps. Repeat Apps alone in reverse build order. The combined run on each build had one 15-minute Apps hold beyond the generated interval. All repeat holds landed in generated history. The baseline also lost focus near the end of the combined run. The driver checked visibility at startup. Continuous visibility and occlusion remain unverified.

Each cell gives median / 19th ordered value / worst in milliseconds for 20 trials. Misses sort last. Switch, hold and scroll end at CPU frame completion. Hover ends when the page has the readings. Neither endpoint proves presentation.

| Run | Page | Minutes | Switch | Hold | Scroll down | Scroll up | First hover | Second hover |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| B | Overview | 15 | 17.93 / 20.14 / 20.63 | 31.39 / 34.96 / 35.18 | 29.29 / 33.84 / 36.18 | 29.19 / 31.50 / 31.63 | 17.96 / 20.33 / 20.41 | 17.85 / 20.04 / 20.79 |
| B | Overview | 60 | 49.58 / 52.07 / 54.81 | 45.30 / 49.39 / 49.92 | 54.46 / 63.15 / 63.73 | 55.38 / 70.89 / miss | 30.87 / 33.30 / 33.50 | 30.69 / 32.47 / 33.21 |
| B | Apps | 15 | 28.43 / 31.87 / 32.24 | 45.25 / 52.47 / 53.12 | 57.01 / 60.70 / 79.07 | 37.30 / 40.27 / miss | 20.14 / 20.95 / 21.45 | 19.51 / 20.36 / 20.44 |
| B | Apps | 60 | 42.13 / 45.08 / 56.62 | 60.95 / 67.09 / 67.23 | 68.20 / 73.13 / miss | 45.64 / 49.98 / miss | 22.31 / 24.87 / 24.92 | 22.52 / 24.30 / 24.52 |
| C | Overview | 15 | 16.27 / 18.47 / 19.56 | 30.11 / 34.55 / 35.29 | 29.58 / 31.80 / 38.50 | 27.86 / 32.27 / 32.55 | 16.63 / 18.21 / 18.23 | 16.72 / 18.78 / 19.09 |
| C | Overview | 60 | 47.21 / 60.47 / 70.86 | 40.41 / 47.59 / 48.61 | 53.15 / 58.74 / 63.47 | 54.42 / 56.96 / 57.01 | 29.21 / 31.97 / 32.58 | 28.90 / 32.17 / 34.45 |
| C | Apps | 15 | 28.45 / 34.17 / 46.13 | 43.66 / 49.10 / 49.20 | 55.31 / 71.75 / 73.60 | 34.95 / 38.93 / 39.37 | 18.82 / 20.21 / 20.28 | 18.46 / 19.86 / 20.17 |
| C | Apps | 60 | 40.49 / 42.99 / 45.32 | 58.36 / 64.19 / 64.28 | 68.39 / 81.76 / 87.65 | 44.77 / 47.62 / 63.27 | 22.47 / 24.51 / 24.62 | 21.80 / 22.86 / 23.18 |
| B repeat | Apps | 15 | 26.99 / 29.20 / 33.96 | 44.54 / 48.59 / 48.73 | 38.95 / 47.39 / 69.51 | 5.21 / 6.28 / 6.47 | 25.79 / 27.26 / 27.83 | 18.47 / 19.16 / 19.26 |
| B repeat | Apps | 60 | 39.79 / 51.54 / 53.06 | 58.63 / 65.40 / 65.69 | 51.14 / 66.53 / miss | 5.33 / 6.58 / 7.58 | 34.56 / 36.14 / 36.22 | 22.57 / 24.09 / 24.11 |
| C repeat | Apps | 15 | 25.82 / 30.49 / 31.40 | 43.09 / 47.96 / 48.63 | 38.27 / 44.09 / 46.27 | 5.24 / 6.30 / miss | 24.72 / 26.81 / 26.90 | 18.62 / 19.45 / 19.89 |
| C repeat | Apps | 60 | 40.56 / 43.60 / 44.11 | 57.69 / 64.83 / 65.06 | 51.36 / 59.08 / 63.68 | 5.26 / 6.25 / 6.63 | 34.64 / 36.22 / 38.11 | 22.48 / 23.32 / 23.80 |

Both revisions returned every requested hold second. Five baseline scrolls and one candidate scroll reported that no list moved. Keep them as misses. In the Apps-only repeat, each successful upward scroll took one frame. The combined runs usually took two. The repeat therefore cannot establish a faster redraw of newly visible charts.

The driver flagged all 480 hover moves because [the input result](../desktop/src/control.rs) reports whether propagation stopped. Each move increased the hover count and produced a complete reading on the requested page. The second point always showed a later second. The table uses those app reports. The driver flags remain in the evidence.

The Apps-only candidate repeat found 756 starts out of an estimated 1,630, a 53.6% shortfall. The baseline found 3,490 of 3,726. Both had zero full-list drops. The combined runs missed 22 of 4,622 on C and 233 of 11,100 on B. These workloads lack an independent host start count. Isolate discovery with known jobs before attributing the difference to the reader or tracker.

Peak desktop footprint was 648.55 / 671.63 MiB in the combined runs. Both met the 1 GiB limit in force during the trial and exceed the [current desktop budget](implementation-plan.md#desktop-memory).

After minimizing 60-minute Overview for 61 seconds, one `profile-cycle` per build reached a fresh CPU frame in 26.89 / 60.50 ms. Both advanced the reported second by 61. This is a single minimized-window observation. It cannot certify the first visible frame, login-agent restoration or a reopen p95.

## What remains open

For [R7](implementation-plan.md#switch-decision), verify actual presentation, including hover and the first frame after reopening, with 20 observations per condition after 1 minute, 20 minutes and over an hour hidden. Use the isolated test agent and verify the full process count throughout. Repeat on battery and across sleep and wake. Check GPU, network, combined resource use, capacity, recovery and release behavior on the same candidate. Daily storage and tick loss require the full-day observation in O1.
