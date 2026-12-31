# Flightdeck architecture verdict

22 December 2026 · measured at `7ac9b792` · M5 Pro, 48 GiB, macOS 27.3, on AC power with other builds running

**Replace one layer and keep the rest. Don't start over.** Replace the read path between the saved files and the charts: the reader's fixed list of requests and the chart definitions written into the code. Keep the collector, the split into processes, the file format and the GPUI renderer.

The [read path experiment](read-path-experiment.md) then tested that replacement. It supports a smaller one, for process readings only, and its costs and gains replace this document's estimates for the read path.

Three goals fail because of how that layer was designed:

- **Nobody can chart what wasn't planned.** The app can ask only for about 70 whole-Mac lines, ten measures by App or process group, and a process search over at most an hour. The files already hold more. A 72-line prototype read them directly and charted any process reading, grouped by App, in 6 to 23 ms for an hour and 143 to 274 ms for a day.
- **Memory is unbounded in heavy use.** With App histories on screen the desktop peaked at 803 MiB. A read keeps every App's summary for every file, to draw eight Apps. The prototype ranked and charted all 224 Apps over a week in 34 MiB.
- **Each new reading needs new code in every layer.** Three added on 21 December touched 25, 26 and 29 files. All three are readings of the whole Mac, and the read path is 27% of the lines they added, so replacing it saves about a quarter of that cost.

Pages, reader and results share one contract, so a fix inside the reader alone leaves the pages unable to ask. That is why I call it a replacement. It is about 21,000 of 121,000 lines without tests.

Starting over isn't justified. The recorder's cost is mostly macOS calls any rewrite would repeat. The files answer quickly, readings reach the screen in about 16 ms, and the app launches in a quarter of a second.

**Long-range charts misled until 23 December.** On ranges over about 1.6 hours at the default window size, whole-Mac lines were built from one sampled second per span. By my calculation over 20 real minutes, a day chart's samples put disk reads at 102 MB/s when the true mean was 28 MB/s. The files now keep each line's sum, so its chart draws the true mean. Spans recorded before then keep their sample until they expire.

**What would change my mind**

- The new query can't draw today's pages within 100 ms and 416 MiB. Then the file format is at fault too. The prototype met the time and peaked at 448 MiB, and graphics memory explains the excess.
- The recorder still breaks its CPU limit at 1,000 process starts a second after the cuts below. Then collection needs a redesign.
- The old read path can't be deleted afterwards. Then this was an addition, and it made the app heavier.

## Most speed goals pass, and memory and flexibility fail

I wrote my limits before opening the two earlier reviews. "Project" is the limit in the [plan](implementation-plan.md#measurement-contract). CPU is percent of one core.

| Goal | My limit | Project limit | Today | Result |
| --- | --- | --- | --- | --- |
| CPU, window closed | 2.5% over a day | 5% over 5 min | 4.3% over 14.5 h | Fails mine, passes the project's when quiet |
| CPU, 1,000 starts/s | none | 6% over 1 min | 13% in the worst minute ([recorded earlier](implementation-plan.md#o1-installed-recording)) | Fail |
| Memory, window closed | 150 MiB | 512 MiB | 205 MiB | Fails mine, passes the project's |
| CPU, window open | 10% in all | 3% for the desktop | Desktop 2.4%, or 6.7% on the one-minute view. The recorder adds 4.3% | The one-minute view fails both |
| Memory, window open | 300 MiB in all | 416 MiB for the desktop | Desktop 300 to 400 MiB, 803 with App histories | Fails mine, fails the project's in heavy use |
| Storage per day | 250 MiB | 1.5 GB | 0.29 GB over a real day with builds running for about half of it, on 27 December. It was 1.95 GB over one of about 1,285 processes on 23 December | Fails mine, passes the project's |
| Reading to screen | 200 ms | none | 16 ms after it is saved | Pass |
| Change range, page or second | 100 ms | 100 ms | 4 to 36 ms, timed before the new readings arrived. Other pages over a week 15 to 122 ms, App histories 132 to 241 ms, process search 245 ms | See below |
| Reopen the window | 300 ms | 150 ms | 87 to 138 ms | Pass |
| Cold launch | 1 s | none | 197 to 242 ms | Pass |
| Any reading, any grouping | 1 h in 100 ms, 24 h in 300 ms, 7 days in 1 s | none | The app can't ask. Prototype 23, 274 and 1,473 ms at worst | Fail |
| New chart without new reader code | yes | none | 25 to 29 files | Fail |
| Long ranges are exact, or say what they lose | yes | Peaks survive | Peaks survive, and lines show the mean of what was recorded since 23 December | Pass |
| Files and network by process | recorded | after trials | Trials only | Fail, with room to add them |
| Smooth scrolling | one frame | none | Not measured | Unknown |

**Changing the range, timed again.** On 23 December, over a copy of a real day and with no window drawn, the Overview opened an hour in about 85 ms and a day in about 30. Everything opened six hours in about 135 ms and a day in about 220, down from about 340 and 1,200 that morning. So the Overview passes, and Everything fails at six hours and a day.

The interaction timings come from three to seven trials each, so they show typical cost and can't establish a 95th percentile.

**Two of my limits were wrong.** 250 MiB a day is out of reach at full detail: Parquet needs about 340 MiB for the process rows alone. Use 1.5 GB. Percent of a core also misleads, as the next section shows. Cycles a second compare fairly: `btop` uses 64 million here at the same refresh rate, and the installed recorder 75 to 100 million.

**Comparable tools on this Mac.** Activity Monitor and its helper used about 2.7% and 68 to 104 MiB. `btop` used 2.4% and 10 MiB. TMOG used 18% and 272 to 286 MiB.

## The 4.3% and the 2.16% are nearly the same work

In the same minute the installed recorder used 4.10%, today's code started from a shell used 2.45%, and the audited build used 2.11%. The audited build's own report said 2.16%, which reproduces the audit.

The difference is mostly which cores macOS picks. The installed recorder spent 10% of its CPU time on the fast Super cores, and the shell runs spent 84% and 98%. Launching one binary both ways at once gave 3.76% through launchd and 2.69% from a shell, for about the same cycles. The launchd run used half the power, 12 mW against 24.

About 10% more cycles are real growth since the audit. The largest part is reading the chip's 165 temperature sensors every second, which raised sensor cost from 0.2 to 3.5 ms of CPU a second.

**Where one tick goes**, in ms of CPU a second: processes 8.1, chip counters 6.5, sensors 3.5, coalitions 2.0, sealing 1.8, saving the tick 0.5. On a week-long recording, sealing rose to 4.8.

**Where desktop memory goes.** About 210 MiB of a settled 342 is graphics memory. App histories add the rest, and the app still held 500 MiB after leaving them.

## Network by process fits now, and files fit only as changes

**Network.** Paired with an ordinary run, the per-process trial cost 3.04% against 3.02% and made the saved minute 0.3% larger. Traffic was light, so a busy network is untested.

**Open files.** Re-reading every descriptor each second cost 15.6 ms in my probe, and the project's own trial took the recorder to 5.1%. Listing descriptors and reading only the new ones, with each process re-read once a minute, cost 3.0 ms. I infer about 0.5% on the installed recorder, which leaves almost nothing under 5%.

This finds which files are open, not the bytes read from each. It can miss a descriptor reused within a minute. About a third of processes refuse to answer without root.

## The files can answer new questions, and the app can't ask them

The prototype's top result matched the generator's known total. DuckDB took 10 ms over the hour that took the prototype 6 to 23, so another database would not make this faster. A week took 1.1 to 1.5 s on eight threads, so week-long queries need the saved summaries or results that fill in progressively.

The prototype read only process readings in sealed minutes, from a warm cache. It didn't handle missing-data counts or the minute still being written.

The [reader's lines](../recording_files/src/lines.rs#L33), the [App results](../recording_files/src/read/apps.rs#L77) and the [chart definitions](../desktop/src/live_projection.rs#L225) are the parts to replace. The wrong long-range means came from summaries that kept only a first and a highest reading. That fix was local: [they now keep a count and a sum](recording-format.md).

## The charts read well, but they are a fixed set

I looked at every page. The charts are legible, gaps are honest, the per-core heatmap is strong, and hold and peak lookup work well.

**Architecture causes these gaps** with Datadog and Grafana: no charts of your own, no chart of a single process, no filter, no overlay of an earlier period, and one App at a time.

**Design work causes these:**

- Axes stretch to a peak that nothing on the chart marks. Network reached 25 MB/s on the axis over a line near 2.
- Process starts, exits and heat changes are recorded but never marked on a chart.
- Legends show only the current value. Minimum, mean and highest sit behind a button.
- About six charts fit a screen. Constant states and zero error counts take full cards.
- App names are cut short in legends, and the same quantity has different names across pages.

The project already [ruled out bands and faint peak lines](chart-research.md#options-ruled-out). A labelled marker at the peak is still open.

## Keep these five parts

- **Collector.** Its cost is macOS calls, and it accounts for short-lived processes, restarts and refusals.
- **Separate recorder process.** The closed desktop costs 0.03 to 0.18%, and recording survives the window.
- **File format.** It takes new columns and answers new queries quickly. I didn't test its crash recovery, which has its own tests.
- **GPUI and Metal.** No visual gap I found comes from the renderer.
- **Background reads.** They keep the window responsive, and the new query can run on them.

## Improvements, ranked by how far they move the goals

Costs are my estimates. One session is one agent thread, reviewers included. From 12 to 22 December, 526 commits came from about 480 sessions, or about one commit each.

| # | Change | Why | Cost | Risk | If skipped |
| --- | --- | --- | --- | --- | --- |
| 1 | One streaming query over process readings (reading, filter, group, range) with charts defined as data. Build the redesigned pages on it, then delete the old App ranking | Unplanned charts, peak memory | 40 to 80 sessions | Two read paths survive | The core goal stays out of reach. Ranking Apps before keeping them would fix the memory alone in 5 to 10 sessions |
| 2 | Save true sums in whole-Mac summaries | Long ranges mislead | Built on 23 December | Spans recorded before then keep their sample | Day and week charts stay wrong |
| 3 | Cut the recorder: find the cause of the 13% minute. Reading the other temperature sensors once a minute rather than every ten seconds would have saved under 1% of it | Closed cost, and room for files | Up to 20 sessions, 3 days | The cause may be in process tracking | No room for open files |
| 4 | Ship network bytes by process | Largest missing data, almost free | 10 to 20 sessions, 2 to 3 days | QUIC may be counted twice | "Who used the network?" has no answer |
| 5 | Record open files as changes | Missing data | 30 to 60 sessions, about a week | Privacy, reused descriptors | "Who had this file open?" has no answer |
| 6 | Mark peaks and events, show legend statistics, fit more charts | Visual quality | 20 to 40 sessions, 3 to 5 days | Low | Charts stay behind Grafana's |
| 7 | Drop saved per-second App totals once queries compute them | Up to 15% of a minute file | 10 to 20 sessions, 2 days, after 1 | Slower live ranking | Heavy days exceed 1.5 GB |
| 8 | Lower the frame rate of the one-minute view | 6.7% CPU | 3 to 5 sessions, under a day | Less smooth motion | That view exceeds its limit |
| 9 | Find what holds 210 MiB of graphics memory | Largest part of open memory | 5 to 10 sessions, 1 to 2 days | It may not shrink. The project measured 84 MiB for a bare window | An open window stays over 300 MiB |
| 10 | Repair the measuring tools | See below | 3 to 5 sessions, under a day | None | Costs can't be rechecked |

Row 9 was settled on 31 December. macOS charges about 91 MiB to any program that draws with Metal, however little, so the graphics memory does not shrink. What the app holds beside it did, and an open window now holds 282 MiB in all after every page was opened at 15 minutes ([Desktop memory](implementation-plan.md#desktop-memory)).

The tools of row 10 were repaired on 23 December. `recording_bench read` reads a day and a week again, and `profile-range` waits for the new readings. `r7 --smoke` still fails on a Mac busier than its generated peak, by design, and now names the reading it found.

## Replacing one layer takes weeks, and starting over loses tested behavior

Git history says the earlier estimates were far too high. The reviews priced a storage and query replacement at 3 to 6 months. The current files replaced the previous store between 1 and 13 December. They priced the eight release blockers at 30 to 60 days. Regression tests for all eight passed on a commit from 16 December, four days later.

| Path | Cost | What you get or lose |
| --- | --- | --- |
| Continue as is | No upfront cost, then about 25 files and 700 to 1,100 lines per reading. Three landed on 21 December, so the tax is code and upkeep more than days | Unplanned charts never arrive |
| Replace the read path for process readings | 40 to 80 sessions | Risks regressions in hold, gaps and ranking. Current tests can compare old and new results |
| Start over | 1,500 to 2,500 sessions, 5 to 8 weeks, low confidence | Loses tested crash recovery, process accounting, sensor handling and 99,000 lines of tests, then meets the same macOS costs |

## The independent reviewer said "continue", and we differ on one word

The reviewer got the evidence and the question without my verdict. It also kept the collector, processes, files and renderer, and put the same query work first.

**Where we differ.** It called the read path a large improvement, because the new query fits on the existing decoder. I call it a replacement, because the pages depend on the old contract and that contract should be deleted. It named this as the strongest argument against its own verdict.

**What it added.** It found the long-range sampling defect, which I then measured. It showed that my storage limit was unreachable, and that the recorded 13% minute was missing from my evidence. It also noted that the file counts above include tests, documents and detail views, which overstates the tax.

**The earlier reviews.** Their "keep" still holds for the collector, files and renderer. The [architecture audit](architecture-audit.md) already named the desktop's requests as the strongest case for redesign, and that work is still open.

## What I could not verify

- The contents of the installed recording. I read only its size, and timed reads of a copy.
- A quiet Mac, battery power, cold disk reads or another Mac model.
- The cause of the 13% minute. I kept heavy load off this Mac.
- The window's effect on WindowServer, which other apps moved between 8% and 40%.
- When a frame reaches the display. I timed to the app's render.
- Week-long behavior with real data. The week was generated, with 1,000 processes.
- The probes and the prototype again later. They were scratch code outside the repository, and I deleted them.

## The owner chose the query, built with the redesigned pages

1. **Add the query for process readings**, with the redesigned pages. It went into today's reader rather than replacing it. The [experiment](read-path-experiment.md) has the numbers.
2. **Fix the long-range means.** The owner first left them to the separate work on how charts are drawn, then said yes to building them on 23 December.
3. **Keep 5% as the only CPU limit, counted since 31 December in the cycles of a core at full speed**, because cycles stay comparable whichever cores macOS picks. Storage stays at 1.5 GB a day, and reading speed comes before it. On 23 December the owner said, "if you're going to compromise in performance to get the size of the storage below the threshold, I would rather have performance back."
4. **Turn on network bytes by process before open files.**
5. **Read every temperature sensor once a second**, the rate of the whole app.
