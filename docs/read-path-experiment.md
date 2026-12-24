# Read path experiment

22 December 2026 · today's code at `71c69d84` · M5 Pro, macOS 27.3 · predictions written before the prototype

**Build the new query for the questions it can answer. Speed alone doesn't justify it.** The [architecture verdict](architecture-verdict.md) proposed replacing the code between the saved files and the charts. A prototype of one general query drew App charts beside today's reader on the same recordings.

- **New questions work.** It charts any of the 18 readings saved for each process, by App, executable or single process, filtered by App, name or PID. Today's reader ranks ten fixed measures by App or process group.
- **Peak memory fell by 27%**, from 616 to 448 MiB. That still misses the 416 MiB limit.
- **A 67-line change to today's reader gave the same speed.**

The query is now [built into today's reader](#the-library-answers-any-of-these-questions), and [a dashboard's description asks it](#a-dashboard-draws-any-reading-from-its-description). The reader's part added about 1,900 lines without tests and the dashboards' part about 1,700, where I had predicted the code would shrink. The measurements before those sections are the prototype's.

## Every value matched today's

Reading each range both ways gave no differences, over up to 26 million values a run. That covered 15 minutes to 7 days on a generated week of 1,000 processes, and 45 minutes of this Mac. A second check moved the range one step at a time and compared reused answers with fresh ones.

## The speed came from using every core

Today's reader opens a long range's saved summaries one at a time. "Parallel" below is that reader with a scratch change that opens them on every core.

| In the app, medians | Today | Parallel | New query |
| --- | --- | --- | --- |
| Open App histories, 1 hour | 16 ms | 12 ms | 19 ms |
| 6 hours | 245 ms | 76 ms | 77 ms |
| 24 hours | 150 ms | 54 ms | 50 ms |
| 7 days | 143 ms | 44 ms | 49 ms |
| Return to a range just read | 11 to 23 ms | 9 to 23 ms | 9 to 36 ms |
| Open another page at 7 days | 60 to 82 ms | 66 to 84 ms | 33 to 40 ms |
| Peak memory | 616 MiB | 657 MiB | 448 MiB |
| Memory back at 15 minutes | 434 MiB | 424 MiB | 446 MiB |

Each column is three alternating rounds, except the new query's two. An earlier set of three gave it a peak of 444 MiB, and today's reader 604.

**The new query costs more CPU.** The worst case is one App's page over an hour, timed in the library: 48 ms against 28, and 2.3 times the CPU. Following the live Mac costs about the same as today, within the noise of two runs.

## Only the new query lowers the peak, and it still misses the limit

Today's reader keeps every App's readings for every file, then ranks. The new query ranks first and keeps points only for likely winners. For six hours of App charts the library peaked at 39 MiB against 256, and the parallel version at 319.

The app shows less of that gain, because graphics memory takes about 170 MiB before a chart is drawn. My test in the verdict was 416 MiB, and 448 fails it. The file format isn't the cause.

Ranking first could also be added to today's reader. I estimated 5 to 10 sessions for that and didn't try it.

## The app can chart what nobody planned

I drew four charts in the running app from a small data file, without rebuilding: page faults by App, system calls by App, the footprint of each `claude` process, and the busiest processes. The prototype answered each over a day in 95 to 617 ms.

## New whole-Mac readings cost the same as before

The verdict's three readings that touched 25, 26 and 29 files are readings of the whole Mac, which this query doesn't handle. Of the 2,488 lines they added, 1,057 are tests and 666 are the read path.

## The library answers any of these questions

The query went into today's reader rather than beside it, so one copy of the rules for gaps, retention and restarts serves both, and none of today's reader goes. [`recording_query`](../recording_files/src/bin/recording_query.rs) prints its answers.

For the ten readings release 0.6.21 ranks, it gave the same order, values and missing counts at every level. It also reads macOS's totals for a group of processes, which the prototype couldn't, so WindowServer has CPU. A reading macOS gives nobody is missing rather than zero.

| Whole command, files cached | 1 hour | 6 hours | 24 hours | 7 days | Peak memory |
| --- | --- | --- | --- | --- | --- |
| CPU by executable | 20 ms | 140 ms | 370 ms | 2.4 s | 83 MiB |
| Processes matching a name | 10 ms | 60 ms | 210 ms | 1.4 s | 54 MiB |
| One process | 10 ms | 50 ms | 190 ms | 1.2 s | 53 MiB |
| Busiest processes, over longer spans | 30 ms | 150 ms | 520 ms | 3.7 s | 106 MiB |

These ran on six threads, where the prototype used all 18 cores. A first version took twice as long, because it unpacked each minute into about 10 MB of rows and the threads waited on memory. A minute now unpacks only the readings asked.

**The busiest processes need a longer span than a chart draws.** At the chart's own spans the answer passes the reader's 32 MiB and is refused. A graph of them has to rank over longer spans first, then ask for the ones it draws.

The generated week's page faults are all zero, which halves the time a read of them takes, so the prototype's page fault chart was a light case. An uncached disk and a week of real data are still untested.

## A dashboard draws any reading from its description

A graph can now split any of the 18 readings by App, program or process, without code of its own. It asks twice: over longer spans for who read most, then for the few it draws. The dashboard's other graphs draw first and don't wait.

This is a dashboard with three such graphs added, page faults by App, the memory of each process whose name holds "claude" and the busiest processes, on the generated week:

| Range | The other graphs drew after | All three drew after |
| --- | --- | --- |
| 15 minutes | 0.02 s | 0.07 s |
| 1 hour | 0.09 s | 0.23 s |
| 6 hours | 0.08 s | 0.43 s |
| 24 hours | 0.31 s | 1.5 to 1.7 s |
| 7 days | 0.32 s | 9.2 to 9.6 s |

The week's nine seconds are the first look alone. Shown again it took 0.9 s, and following it reads only the newest files. Hour and day files keep sums of ten readings only, so the first look decodes every minute file twice. Keeping sums of the other ten there would shorten it, for larger files. I haven't tried that.

**The first look is shorter since files are read on up to twelve threads.** On 24 December, on the same Mac and a generated week, a new graph of one App's memory by process and one of threads by App took 5.8 s the first time and 1.2 s once their files were in the disk cache. These are other graphs than the three above, so the figures don't compare exactly. No dashboard that ships holds such a graph, so the recording format stays as it is unless the owner asks.

- **Memory stayed under the 416 MiB limit.** The most over every range was 396 MiB with the three graphs and 358 without them.
- **The dashboards that ship cost what they did.** Their values are the same, and following the live Mac takes the same CPU within the noise.
- **The three graphs cost most at one minute**, where everyone is ranked again each second. They added about 0.5% of a core on a quiet Mac, and 1.8% while 200 processes a second started.

## A long range reads as many points as it draws

Past half an hour, dashboards lagged under the pointer, and worse the longer the range. Reading was not too slow. The page read too often, and more than it could draw. Every second under the pointer was read from the files, and no read ended before the pointer moved on, so over a day 1 of 120 moves got its readings. The points were a minute wide at most, so a week had 10,080 for a plot with room for a few hundred.

Since `8e8d8355` a range reads the widest saved span that is no wider than a drawn point, and the pointer is answered from the points already in memory. Measured on the M5 Pro over a generated week of 1,000 processes, in two alternating rounds of release 0.8.7 and that build:

| | 0.8.7 | Since |
| --- | --- | --- |
| 120 pointer moves over a day | 72 to 73 reads, 517 to 521% of a core | 1 read, 40 to 41% |
| 120 pointer moves over a week | 37 reads, 331 to 336% | 1 read, 35 to 36% |
| Day shown again | 63 to 65 ms | 65 to 66 ms |
| Week shown again | 225 to 285 ms | 64 to 150 ms |
| Week, first look | 217 to 221 ms | 234 to 245 ms |

- **The first look didn't gain.** Its time goes to opening the week's files, not to the points.
- **A held second is still read exactly.** Only the pointer's answer is the mean of a point.
- **A real week was never measured.** The owner's recording keeps one day.
- **Drawing part of a point needs shorter spans than the table can hold.** [Chart research](chart-research.md#ways-to-condense-many-seconds-into-one-point) says how the graphs read them apart, and what that costs.

## A slow chart read was asked for again before it ended

At `73801af3` a read slower than a quarter second was asked for again as soon as it ended. The page checks four times a second whether the recording changed, and it took a read still running for a change it had missed. The busiest processes over a day never stopped reading, at about five cores. The check now waits for the read to end.

## A failed chart read used a whole core

The app had this defect at `971050fe`. When a chart read failed, the page tried again every quarter second for as long as it stayed open. That held 101% of a core.

I triggered it by opening six hours of App histories on a copied recording. Copying changes the files' identities, so the reader refuses the hour files and falls back to minutes, which exceed its 32 MiB budget. A page whose read failed now rests [fifty times as long as that read took](../desktop/src/live_files_work.rs), up to a minute. Another range or page still reads at once.

## The owner chose to build the query with the new pages

I estimated 40 to 80 sessions, down from 150 to 250, because whole-Mac lines stay where they are.

The parallel change was built on 23 December (`7df9b4c6`, `8840dbe7`). A range's files are read on up to twelve threads, and [the recording format](recording-format.md) holds its timings. All eighteen cores saved another 9 ms on an hour for 24 MB more, and left none for the recorder.
