# Read path experiment

22 December 2026 · today's code at `71c69d84` · M5 Pro, macOS 27.3 · predictions written before the prototype

**Build the new query for the questions it can answer. Speed alone doesn't justify it.** The [architecture verdict](architecture-verdict.md) proposed replacing the code between the saved files and the charts. A prototype of one general query drew App charts beside today's reader on the same recordings.

- **New questions work.** It charts any of the 18 readings saved for each process, by App, executable or single process, filtered by App, name or PID. Today's reader ranks ten fixed measures by App or process group.
- **Peak memory fell by 27%**, from 616 to 448 MiB. That still misses the 416 MiB limit.
- **A 67-line change to today's reader gave the same speed.**
- **The code shrinks less than I predicted.** I estimate 1.5 lines removed for each line added, and I had predicted two.

Build it with the redesigned pages. Moving today's pages onto it first would be work done twice.

## Every value matched today's

Reading each range both ways gave no differences, over up to 26 million values a run. That covered 15 minutes to 7 days on a generated week of 1,000 processes, and 45 minutes of this Mac. A second check moved the range one step at a time and compared reused answers with fresh ones. It had caught a real mistake in the prototype, so it can find one.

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

I drew four charts in the running app from a small data file, without rebuilding: page faults by App, system calls by App, the footprint of each `claude` process, and the busiest processes.

| First read, in the library | 1 hour | 6 hours | 24 hours | 7 days |
| --- | --- | --- | --- | --- |
| Page faults by App | 8 ms | 25 ms | 95 ms | 1.0 s |
| Processes matching a name | 33 ms | 126 ms | 460 ms | not run |
| One process | 21 ms | 97 ms | 379 ms | 2.7 s |
| Busiest processes | 60 ms | 170 ms | 617 ms | 3.5 s |

Process questions over a day miss the verdict's 300 ms goal. Busiest processes over a week used 60 seconds of CPU and 505 MiB, so that range needs a limit or a saved summary.

## New whole-Mac readings cost the same as before

The prototype query is about 1,720 lines. About 2,511 lines of today's reader could go once every App chart and the Apps page use it. I counted those in the source and deleted nothing.

The verdict's three readings that touched 25, 26 and 29 files are readings of the whole Mac, which this query doesn't handle. Of the 2,488 lines they added, 1,057 are tests and 666 are the read path. Even a perfect read path would save about a quarter of the next one's lines.

## What the prototype leaves out

- **Coalitions.** The files save nine totals for each, and the query can't read them. A measurement for the redesign found that processes explain 58% of one day's CPU time and coalitions 93%, so the new pages will probably need them.
- **The Apps page and whole-Mac lines**, which still use today's reader.
- **Names of peaks**, and today's marking of spans whose files can't be read.
- **An uncached disk**, and a week of real data.

The prototype is a patch against `71c69d84`, kept outside this repository with its measuring scripts.

## A failed chart read uses a whole core

Today's app has this defect, reproduced at `971050fe`. When a chart read fails, the page tries again every quarter second for as long as it stays open. That held 101% of a core.

I triggered it by opening six hours of App histories on a copied recording. Copying changes the files' identities, so the reader refuses the hour files and falls back to minutes, which exceed its 32 MiB budget. [The page's timer](../desktop/src/live_files_chart.rs#L304) doesn't wait after a failure. [Held-second reads](../desktop/src/live_incident.rs#L533) already wait two seconds.

## Go ahead with the query, on the new pages

1. **Build the query with the redesigned pages, and delete the old App ranking when its last page goes?** Yes. I estimate 40 to 80 sessions, down from 150 to 250, because whole-Mac lines stay where they are.
2. **Fix the repeated failing read first?** Yes. It is small and wastes a core today.

I would skip the parallel change. It saves a tenth of a second or two on the first open of a long range, raises a peak that is already over its limit, and the query would replace it.
