# Drawing dense readings on a line chart

This document holds what is known about drawing Flightdeck's line charts so they stay readable. It
covers how other monitors and dashboards draw, what visualization research and critical-system
practice say, what was measured, which drawings were tried and ruled out, which decisions were
taken, and which are still open. Read it before you change how a chart draws its readings. How a page
looks, and the looks the owner rejected, are in [design-direction.md](design-direction.md). Sources
were read on 2026-12-05 and 2026-12-06 unless a section says otherwise. A claim that is reasoning
rather than a source or a measurement is labelled as inference.

## The problem in numbers

Until the first of the Decisions below, a chart drew one Point per reading (see
[GLOSSARY.md](../GLOSSARY.md), Point). The collector reads the Mac once a second. Overview's
default range is the last 15 minutes (`HISTORY_SECONDS = 900` in
[desktop/src/time_range.rs](../desktop/src/time_range.rs)), and its CPU card's plot is 356 points
wide and 180 tall in a window 1280 points wide (the app's `chart_paint` log, measured before
every window drew from the recording files), so 900
readings per line fall on 356 points: 2.5 readings per point, or about 1.3 per device pixel on a
Retina display. The lab measurements below took a plot 270 points wide, 3.3 readings per point.
With three CPU lines (All cores, Performance and Super) on one chart, the lines fill most of the
plot as a block of colour. The owner's words on 2026-12-05: "Our charts are too full of edges, like
it is hard to comprehend ... it feels like just a block of color".

The curve alone could not solve this. The renderer used for the measurements bent each stretch
halfway across, as GNOME System Monitor does, and drew stretches 2 points wide or less straight.
At 0.3 points per reading every stretch on the card was straight. GNOME looks smooth
because it shows about 60 readings, each several pixels wide. Every 1 Hz reading that swings from
5% to 100% and back draws a near-vertical stroke, and by inference from Cleveland's banking
(below), no aspect ratio that fits a card makes those strokes readable.

The owner set the frame on 2026-12-05: smoothing belongs only in how a chart draws ("that
smoothing should only happen in the presentation layer, in the actual UI"). The recording, the
legend's values, a hover, the Data table, a Peak and a Hold keep the exact readings.

The product has been here before. Commit 316fea1f replaced a drawing that averaged each pixel's
readings into one point, because a CPU burst reached the line two to six publications after its
first 100% reading. The drawing of Decision 1 accepts more of that lateness, on the owner's word.
A burst test checked the app's part of it on the release build, at the 5 and 15 minute ranges:
a steady 10% then bursts of 100% starting at five places in a span, failing where the line passes
70% before the publication that completes the first span whose mean passes it, or not within a
tick of the page after it. It measured the in-memory store the windows drew from before they drew
from the recording files, and went with that store, so no test measures burst lateness on the
windows that draw from the files.

## What the evidence supports

Each principle says how strong its support is. The sections after it give the detail.

1. **A chart names its job before it picks a drawing.** Several studies agree. No drawing serves
   every task. A plain line is best for exact values and poor for averages, minimums and ranges,
   where drawings that mark the mean or the extremes win (Albers, Correll and Gleicher 2014: "no
   one encoding will dominate in every task"). Twelve smoothing methods scored on eight tasks give
   the same answer (Rosen and Quadri, LineSmooth: "no single method is best for all visual
   analytics tasks"). Monthly means of daily data "support more accurate trend recognition and
   prediction" than every day drawn (Proma, Quadri and Rosen, preprint). The jobs a system
   monitor's chart can have are to notice a spike now, read the trend over the last minutes, find
   when something happened, and compare lines. The CPU card's job is set below, under its own
   heading.
2. **Smoothing filters add lag, and lag costs the "spike now" job.** A standard, a vendor and the
   measurements here agree. The FAA's standard for flight displays says filtering "should not
   introduce significant positioning errors or create system lag that makes it difficult to
   perform the intended task" (AC 25-11B, 5.9.1). A patient monitor manual says "The longer the
   averaging time configured, the longer the time needed until the numerical values reflect the
   physiological event" (Philips IntelliVue MP5). Measured here, the filters show a burst 3 to 10
   publications late (see Measurements). Smoothing does help the trend job: people found long-term
   deviations 21.3% more accurately and 23.9% faster on smoothed lines (Rong and Bailis 2017), on
   static charts 800 px wide.
3. **Averages hide CPU peaks, so keep the highest reading.** Several practitioners agree. "Observing
   CPU load over the time span of a minute won't reveal even quite long-lived spikes" (Google SRE
   book). "Averages hide the presence of devices at 100% utilization" (Brendan Gregg). Datadog's
   documentation says its default average "tends to smooth out graphs as you zoom out", and offers
   `.rollup(max)`. A span's mean is below its highest reading whenever the span holds a lower one,
   so a burst shorter than a span draws lower than it reached. For a whole-Mac chart's readings
   older than sixteen minutes, Flightdeck keeps the mean of each ten seconds for the line and
   their highest reading for the Data table and the chart of states. An averaged line keeps each
   line's highest reading findable in its Data table (GLOSSARY.md, Peak), since a band beside the
   mean confused the owner (Options ruled out).
4. **A drawn point changes only when its own data changes.** This is inference from three
   findings, and no study tested it on a live chart. Motion and flicker are seen in under a
   quarter of a second and in peripheral vision (Healey; Heer and Robertson 2007: motion "is easily
   perceived in peripheral vision"), so a point that changes where no reading arrived draws the eye
   to nothing. The FAA asks that display elements not "produce unintended dynamic effects" (AC
   25-11B, 5.9.1). A gradual change is the kind people miss (Simons and Rensink 2005), so a point
   that creeps up as its span fills hides the burst it stands for. The every-reading drawing,
   which the charts used until 2026-12-06, kept this promise only within its newest sixteen
   minutes. At the 30 and 60 minute ranges, it drew ten seconds as one point, their first reading,
   once the first of them aged past sixteen minutes, so points changed at that seam every ten
   seconds. The drawing of Decision 1 keeps a point's value from the frame it appears in to the
   frame it leaves.
5. **A scrolling chart moves smoothly.** The FAA says "Graphic objects that translate or rotate
   should do so smoothly without distracting or objectionable jitter, jerkiness, or ratcheting
   effects" (AC 25-11B, 5.9). A jump of one reading each second depends on the range. At 15
   minutes that jump is 0.3 points, under a device pixel. On a 2-minute chart it would be about 2
   points a second, which is the ratcheting the rule names (inference). GNOME glides the newest
   reading in instead (below). The moved-points measure below counts changes of value, not this
   scroll, so it does not see ratcheting.
6. **An even time axis over a squeezed one.** One study and two sets of authors' expectations.
   In the closest study, a chart of uniform scale beat every two-scale chart, except a cut-out with
   a clear break on some tasks (Isenberg et al. 2011, 15 participants, charts 1200 px wide, judging
   positions, lengths and slopes, not reading time series). The authors of a compressed event
   timeline expect compression to do "similar or worse" than a plain timeline when "the data is
   uniformly sensed", as Flightdeck's readings are (Wong and Elmqvist, EventLines). A logarithmic
   timeline that gives recent data more room has been proposed, but its authors left the user
   study for later (Krstajic, Bertini and Keim, CloudLines). No study, and no critical-system
   practice found, supports a continuously squeezed axis for a line chart.
7. **A short, fast view apart from a long, coarse one.** Practice, not a study. Every smooth
   desktop monitor shows about 60 readings (GNOME, Mission Center, Stats, Windows Task Manager,
   bottom). Patient monitors draw fast "hi-res trend waves" on their own, and keep screen trends of
   30 minutes to 12 hours, with older data stored at a coarser resolution (Philips). Dashboards
   that show long ranges reduce to about one point per pixel or fewer (Grafana, Netdata, Datadog).
8. **The current value stands beside the trend.** Practice and one small study. The FAA asks for
   "a means to rapidly identify a change in airspeed (for example, speed trend vector or
   acceleration cue)" (AC 25-11B, A.4.6). Ten anaesthetists watching readings updated every second
   detected changes 10.9% faster when a rate indicator was added to the value and trend, and
   their accuracy did not differ significantly (median 97% with it, 100% without, P = 0.8)
   (Kennedy and Merry 2011). Process-control guidance says trends should "depict both the normal
   and abnormal ranges" (Hollifield, High Performance HMI). Flightdeck's legend already shows
   each line's current value. A rate cue and a normal range are not built.

## What other tools do

### Desktop monitors

They show few readings, each with several pixels, and with one exception reduce nothing.

| Tool | Readings shown | Smoothing | Curve |
|---|---|---|---|
| GNOME System Monitor | 60 by default (30 to 600), one a second | none | halfway bezier |
| Mission Center | 60 by default (10 to 600) | none | halfway bezier, off by default |
| Stats (macOS) | 60 | none | straight segments |
| Windows Task Manager | 60 seconds | none known | straight with a fill (inferred from screenshots) |
| bottom | 60 s at one a second | none | braille line |
| KDE Plasma System Monitor | 60 s by default, sampled past 2000 points | none | monotone cubic |
| KSysGuard | width / 6 px | (2 × newest + previous) / 3, on by default | cubic bezier |
| btop | two readings per character cell | none | braille |

GNOME redraws ten times per reading and slides the newest reading in from the right edge over one
interval (`load-graph.cpp`: `x_offset += x_step * (1 - render_counter / double(frames_per_unit))`).
The line glides instead of jumping, and by inference from that offset the newest reading is fully
in view up to one interval late. iStat Menus 7 moved to stepped history graphs, and its users
asked for the smooth lines back. Its developer said history values "are averages of time periods
in question". macOS Activity Monitor draws columns at a 5 s update by default (inferred from
screenshots).

### Dashboards that show long ranges

- **Grafana:** asks for at most as many points as the panel has pixels ("Max data points": "The
  default value is the width (or number of pixels) of the graph"). The reduction is the query's,
  usually a mean over the automatic interval. Its plotting library, uPlot, draws each pixel
  column that holds several points as its entry, lowest, highest and exit values
  (`src/paths/linear.js`), so peaks survive. "Smooth" is a monotone cubic.
- **Datadog:** rolls every series up by average by default, at most 1,500 points per series and
  about 300 intervals. A line graph over 15 minutes uses 5 s intervals, and over an hour 20 s,
  about 180 points whatever the width. Smoothing functions (`autosmooth`, `ewma_1` to `ewma_20`,
  `median_3` to `median_9`) apply only when the user adds them. Intervals align to Unix time.
- **Netdata:** asks for as many points as pixels and averages each group by default, with min,
  max, median and "extremes" (min and max per group) as options. Groups align to the clock: 10 s
  groups start at a Unix time divisible by 10. On its public demo, which stores a reading a
  second, a 15-minute chart draws 300 points, each the mean of 3 s, and its newest point appears
  only once its group is complete and is never redrawn (its API polled four times on
  2026-12-06).
- **Prometheus UI:** evaluates the query every `range / 250` seconds at medium density. A raw gauge
  is sampled, not averaged, so by inference from the range-query model a peak between steps is
  skipped.

Fed a reading a second, Grafana draws the block of colour too. Grafana 13.3.2, run locally on
2026-12-06 and given the owner's 900 readings a line over 15 minutes, drew the block in its linear
and smooth styles and on a panel twice as wide. The calm look of a dashboard comes from coarse
stored data. The same Grafana given what each tool would have stored drew a Prometheus scrape of
1 s at its default step, a 6 s mean every 5 s and 180 points, still spiky, which is the evidence
against spans as short as 5 s on the Overview card. It drew the Datadog agent's 15 s means calm,
with both bursts of 100% and the trend kept and a short spike of 70% lost, and a 60 s scrape under
a 4-minute mean with both bursts flattened to about 40%. The images and the dashboard are on the
backlog board, under `evidence/TASK-228-tools-2026-12-06/`. Netdata, the one dashboard whose
newest points were checked, draws only complete groups. Grafana's and Datadog's newest points
were not checked, and desktop monitors such as GNOME's glide the newest reading in instead.

### TMOG's squeezed time axis

TMOG, a macOS system monitor, splits each chart into four quarters of equal width. Each quarter
holds r times the time of the quarter to its right, where 1 + r + r² + r³ = M. M is a setting
from 4 to 63, 15 by default. At 15, r is 2 and the quarters hold 1, 2, 4 and 8 parts of the
range. The setting's own text: "Older time is compressed smoothly. At 15, four equal-width
regions contain 1, 2, 4 and 8 history; the live quarter tracks the grid 1:1". The binary names
"decimation preserves left boundary topology", and nothing in it names a mean of history, so by
inference older readings are thinned when they crowd, not averaged. The line is a monotone cubic
throughout, and it ends at the third-newest reading, two behind the newest, so it scrolls at a
constant speed. These facts come from reading TMOG's binary, settings strings and screenshots,
which are not public.

The consequence: TMOG's older quarters are denser than its newest, not smoother. In its own
screenshots the left of each line wiggles more finely than the right. The look of "raw on the
right, smoothed to the left" needs the older quarters averaged, which TMOG does not appear to do.

### Critical-system practice

- **Process control** (Hollifield and Perez, High Performance HMI, ISA): "The most glaring
  deficiency in HMI today is the general lack of properly implemented trends." Trends are embedded
  in the graphics, show "the normal and abnormal ranges", and are combined with an analog value
  indicator. Bright colour is kept for abnormal situations. Show "no more than 3 or 4 traces on a
  single trend", or more when the operator looks for the one trace that leaves the bunch. Embedded
  trends in its examples span 1 to 2 hours. ISA-101, EEMUA 201 and the ASM Consortium guidelines
  are paid or member-only and were not read.
- **Aviation** (FAA AC 25-11B): the motion, filtering and lag rules quoted above, plus "Speed,
  altitude, or vertical rate trend indicators should have appropriate hysteresis and damping to
  be useful and non-distracting" (A.4.5), and a quick-glance sense of limits (A.4.4). A third-party
  guide to the Garmin G1000 says its airspeed trend vector shows "the approximate airspeed that
  will be reached in six seconds"; the FAA text names no horizon. By inference, flight displays
  carry the value, its limits and a trend vector, and no history strip.
- **Patient monitors** (Philips IntelliVue MP5 manual): trends are stored "as measured by the
  monitor, they are not averaged values", with the newest at the highest resolution. A horizon
  view shows the trend against a baseline, a deviation bar and a rate arrow over 2, 5 or 10
  minutes. Related values such as systolic and diastolic pressure can be drawn as a filled band.
  In a study of 32 ICU nurses, an integrated graphical display with trends found more abnormal
  variables than a table (Anders et al. 2012).
- **Operations** (Google SRE book; Brendan Gregg): record CPU each second into 5% buckets so brief
  hotspots stay visible. Gregg draws per-CPU utilization as a heat map (time across, utilization
  up, count of CPUs as shade) because "Averages hide the presence of devices at 100%
  utilization", and "a total utilization of, say, 70% can hide short bursts of 100%".
- **Situation awareness and ecological interface design:** Endsley's principles include "Use
  information filtering carefully" (known secondhand, through a 2020 paper's table). Vicente and
  Rasmussen ask for "a consistent one-to-one mapping between the work domain constraints and the
  cues". By inference, a chart whose part shows one reading while new and the mean of ten seconds
  after it ages has to make that change visible.

### Perception studies, and how far they carry

None of these studies tested a chart like the Overview card: 270 points wide, refreshed every
second, read at a glance. Their pixel sizes are display pixels of their own setups, often not
Retina. Each finding transfers by reasoning, and its setup is given so you can judge how far.

| Study | Setup | Finding | Transfer to the card |
|---|---|---|---|
| Albers, Correll, Gleicher, CHI 2014 | 360 daily points, static, crowd workers, 20 s | Marking monthly means or extremes beats a plain line on average, minimum and range tasks | Fits "which minute was busiest". Says nothing about noticing a new reading |
| Rong and Bailis, ASAP, VLDB 2017 | 800 px, static, 700 crowd workers | Smoothing found long-term deviations 21.3% more accurately, 23.9% faster. Authors suggest an exact layer under the smoothed line | Supports smoothing for the trend job, not for one-second spikes |
| Proma, Quadri, Rosen (preprint) | 72 participants, about three years of daily data | Monthly means did as well as every day and better for trends | Supports means per span for the trend job |
| Jugel et al., M4, VLDB 2014 | metrics only | Keeping each pixel's first, last, lowest and highest reading draws exactly the full chart | On this card the full chart is the block, so M4 keeps the block |
| Van Der Donckt et al. (preprint) | metrics only | LTTB "exhibited high instability when numerous peaks are present". Bins aligned to the clock do not change as the view moves | Rules out LTTB for live CPU. Supports clock-aligned spans |
| Moritz et al. (preprint) | 140 and 420 participants | "estimates of average value are biased toward areas of higher variability" | A flickering stretch looks busier than it was |
| Proma, Correll, Quadri, Rosen (preprint) | 20 participants redrew noisy charts | "people struggle to distinguish between true extrema in the data and fluctuations caused by noise" | In the block, a real burst and a flicker look alike |
| Javed, McDonnel, Elmqvist, InfoVis 2010 | 900 px wide, 48 to 192 px tall, 16 students | Superimposed lines win local tasks, one chart per line wins dispersed ones. Smaller charts cost correctness, not time | Together suits comparing clusters at a moment. Split suits following each line |
| Heer, Kong, Agrawala, CHI 2009 | 500 px wide, 30 students | Value-reading error grows below 24 px of height | Three split charts in 180 points leave about 55 each, above that knee |
| Isenberg et al., TVCG 2011 | 1200 px wide, 15 participants | Uniform scale beat all dual-scale charts except a clear cut-out | Weighs against a squeezed axis |
| Robertson et al., TVCG 2008 | animated bubble charts | Animation was the least effective form for analysis | Weighs against motion as a carrier of meaning |
| Talbot, Gerth, Hanrahan, TVCG 2012 | slope judgments | Errors are not minimized at 45°; flatter, wider charts read better | The card's aspect ratio is set by the layout |

Heer and Agrawala's multi-scale banking notes that Cleveland's remedy for a noisy series is to
smooth first and bank the trend. By inference, at a fixed 1.5 aspect ratio 1 Hz swings cannot be
banked until the high frequencies are removed or given more pixels.

## Measurements

These numbers come from a browser lab outside the repository that draws CPU charts with the same
rules as `charts.rs`, including the 2-point straight stretch. Its input was one M5 Pro Mac's 24
hours of 1 Hz CPU readings (86,459 seconds with no gaps), exported from a recording on
2026-12-05. They were measured on 2026-12-06 at a 900-second range and a 270-point plot, on the
All cores line alone. The method below is precise enough to reimplement.

Definitions:

- **Span:** the seconds one reduced point covers. The lab picks the smallest of 1, 2, 3, 5, 10,
  15, 20, 30, 60, 120, 180, 300, 600, 900, 1800 or 3600 s that is at least
  `ceil(range × points per point / plot width)`. At 900 s, 270 points and 3 points per point, a
  span is 10 s. Spans align to the clock, so a span starts at a second divisible by its length.
- **Burst lateness:** a synthetic line holds 10% and then steps to 100%. Starting at the first
  100% reading, redraw the chart once per new reading (each redraw is a publication), and count
  the publications until the newest drawn point is at or above 70%. Repeat with the step at each
  offset within a span (up to 12 offsets), and keep the worst. On a chart that ends k readings
  behind the newest, only points at least k seconds old count.
- **Moved points:** draw the chart ending at second s and again ending at s + 1. Group each
  drawing's points by the second they stand at. For each second of the first drawing that is
  still on the chart, count its points when the second drawing's group differs. Points that
  appear at a second that had none are not counted, and neither is the scroll. Over 300
  consecutive seconds ending at the recording's newest, report the seconds in which any point
  moved, and the most in one second.

| Drawing | Burst lateness, publications | Seconds with a moved point, of 300 | Most in one second |
|---|---|---|---|
| Every reading (until 2026-12-06) | 0 | 0 | 0 |
| Highest per span, 3 points | 0 | 270 | 1 |
| LTTB, 3 points | 0 | 300 | 57 |
| Lowest and highest per column (Grafana, M4), 1 point | 0 | 240 | 4 |
| Centred mean, 9 s | 3 | 300 | 4 |
| Gaussian, 5 s | 5 | 300 | 15 |
| Trailing mean, 10 s | 6 | 0 | 0 |
| Exponential mean, 10 s | 10 | 0 | 0 |
| Mean per span, 3 points, newest span as its mean so far | 6 | 270 | 1 |
| Mean per span, 3 points, newest span drawn as every reading | 1 | 30 | 9 |
| Squeezed (M 15), newest quarter every reading, older quarters' mean per 3 points | 0 | 40 | 14 |
| Squeezed (M 63) over 1 h, same | 0 | 37 | 10 |
| Squeezed (M 15) as TMOG draws it, every reading, ending 2 readings behind | 2 | 0 | 0 |

Two notes on the table. The lab's per-column drawing rounds its column to a 5 s span, about 1.5
points wide, rather than one device pixel. At 900 s the every-reading drawing has no seam,
since the seam of the 30 and 60 minute ranges is sixteen minutes back (principle 4).

Short bursts older than the seam, measured over a 1-hour range at 270 points: a 5-second burst
at 100% over a steady 20%, older than sixteen minutes, at each of the ten offsets within a
ten-second stride. Drawn as Flightdeck drew it until 2026-12-23, the first reading of each ten
seconds, the line reaches 70% at 5 of the 10 offsets. Drawn through the first and the highest
reading of each ten seconds, it reaches 70% at all 10. Drawn as it is now, the mean of each ten
seconds, it rises at all 10, to 60% at 6 of them and to 44% or 52% at the rest (by arithmetic), and
the Data table keeps the exact reading.

Two timed checks with the owner, on 2026-12-06, compared drawings by the owner's answers to
questions on recorded windows with a known event added. The first, on 15-minute windows, told none
of four drawings apart. The second compared the every-reading drawing, with each older ten seconds
drawn through its first and highest reading, against the mean with a lowest-to-highest band, on
recorded hours at 270 points, with a staircase per drawing and question. Each threshold is the
margin in points above the hour's other readings at which about 71% of answers were right:

| Question | First and highest | Mean and band |
|---|---|---|
| Click the burst | 17, 9 of 12 right, median 10 s off | 28, 8 of 12 right, median 22 s off |
| Rise or fall | 3.3, 12 of 12 | 5.8, 10 of 12 |
| Comes back or once | 35, 7 of 12 | 21.5, 9 of 12 |

The mean and band missed bursts of 3 and 5 seconds at 18, 24 and 30 points, where the other
drawing missed none at 18 or more, the cost principle 3 names. The comes-back answers leaned to
"comes back" whatever the drawing, so they measured the question more than the drawings. One
person answered twelve questions per drawing and question. The owner's fan profile answers to
sustained loads as well as spikes, which neither check asked about (the card's job).

Seen at 270 × 180 points: TMOG's drawing is a block on its left, Grafana's columns look like
the every-reading block, the squeezed axis with older quarters averaged is clean, and the
every-reading drawing over 1 minute is smooth with no filter.

## Ways to condense many seconds into one point

The owner asked on 2026-12-24 which ways of condensing suit Flightdeck, and for the user to be able
to switch between them. Sources in this section were read that day.

**No study or vendor names one best way.** Albers, Correll and Gleicher tested eight drawings on six
tasks and found that "different designs support different tasks". Drawings that mark the statistic
asked about mostly did best at it, such as monthly averages for comparing averages and marked
outliers for finding outliers, though box plots mark the highest day and were worse than a plain
line at finding it. The search found no study that compares averages, peaks, percentiles and heat maps on a
monitor's readings. What the tools agree on is an average by default, with others to pick:

| Tool | Default | Others offered |
|---|---|---|
| Datadog | average | min, max, sum, count, plus smoothing (`autosmooth`, moving averages, medians) and heat maps |
| Splunk Observability | average for a gauge | min, max, latest, sum, count, rate, lag |
| Sysdig | average | rate, max, min, sum. Its guide uses max to find short spikes over long periods |
| CloudWatch | chosen per graph | average, min, max, percentiles, trimmed means, share of readings within bounds |
| metrictank (Graphite) | average, max for counters | min, max, sum |
| Netflix Atlas | matches how the series were added up | min, max, sum, average |

**The owner's decision, on 2026-12-24.** One switch sets how every graph condenses its seconds, and
it offers the average, the busiest stretch and the highest second, starting on the average. "there
is no single strategy that fits well every single graph, but I do believe that we should have one
switch for everything and allow overrides. We can start by just having one single switch for
everything and then later if we feel like we need to override, then we implement that." The owner
also finds these three "really simple" and wants "other, more useful ones". Every reading counts the
same when ways are compared: "let's treat every single metric with the same importance". An earlier
comparison here ranked the ways by how closely they followed the fan speed, which the owner's own
fan profile sets from the hottest sensor, so it said little about any other graph.

**What each way says, on a real day.** The last 23 hours of the owner's Mac on 2026-12-24, 82,763
seconds, were condensed into 138 points of ten minutes. The first two columns give the share of the
variation of the ten-second readings the drawing follows, where 1 is all of it. The others count,
of the day's ten highest separate minutes, those that kept at least 80% of their height. The busiest
stretch is a minute here, so it keeps all ten by construction. Steps are at most 40 level stretches,
each at its mean, that part where the reading changed.

| Reading | Average follows | Steps follow | Average keeps | Highest second keeps | Steps keep |
|---|---|---|---|---|---|
| Processor | 0.36 | 0.39 | 1 | 10 | 2 |
| Memory | 0.78 | 0.90 | 7 | 10 | 10 |
| Swap | 0.94 | 1.00 | 5 | 10 | 10 |
| Graphics | 0.32 | 0.51 | 0 | 10 | 7 |
| Disk | 0.90 | 0.96 | 7 | 10 | 9 |
| Network | 0.03 | 0.99 | 0 | 10 | 9 |
| Power | 0.42 | 0.48 | 1 | 10 | 1 |
| Temperature | 0.64 | 0.68 | 5 | 10 | 5 |

The highest second pays for keeping them all. In this share of the points it stands more than half
again above the busiest minute, so it draws a blip as if it had lasted: network 100%, disk 99%,
graphics 96%, processor 53%, power 44%, temperature 13%, memory 1% and swap 0%. It stands at the
top of the scale, where points can't be told apart, in 55% of the processor's. It is one day of one
Mac, busy with builds, so the order matters more than the figures. No way is best for every
reading, which is the owner's case for a choice.

**Past three hours the highest second draws the busiest minute,** as the owner agreed on 2027-01-01:
asked whether "Highest second" should show the busiest minute on long ranges, they answered "yes".
On the night before, ten minutes to a point, the processor's line of highest seconds ran along 100%
for hours while builds kept it at 20% to 40%, and it stood far above its Apps, which each draw a
mean.
The busiest minute shows which hours were busy, and the Apps fill the height under it. The card at
the pointer still gives the highest second of the point and when it was, and the Data table that of
the range.

- **The range decides, not the length of a point.** The graphs of one page differ in width, so at
  three hours their points stand for one, two and three minutes, and a rule by the point would draw
  two kinds of line on one page.
- **The busiest stretch draws the same minute there.** Over six hours it drew the busiest ten
  seconds, which would have stood above the highest second's line.
- **Over a week both draw the busiest ten minutes of an hour,** since a week's graphs read nothing
  shorter, and each graph's heading says so.

**How it was measured,** so it can be repeated on another day or for another way:

- **Input:** every second of the range through `recording_files`' reader, for the processor's busy
  sum, memory used, swap used, graphics activity, disk read and written, network received, power
  and processor temperature.
- **Follows:** take the mean of each ten seconds. The figure is one minus the squared distance of
  those means from the drawing, over their squared distance from the day's mean.
- **Keeps:** rank the day's clock minutes by their mean, and take the ten highest that fall in ten
  different points. The drawing keeps one where it stands at 80% or more of that minute's mean.
- **A blip:** a point whose highest second is over 1.5 times its busiest minute. **At the top:** a
  point whose highest second is at least 94% of the day's highest.
- **Steps:** the level stretches with the least squared error over the ten-second means, plus a
  charge for each stretch, found with the PELT algorithm. The charge starts at three times the
  noise variance, read from the median change between neighbours, times the logarithm of the count,
  and rises until 40 stretches or fewer are left.

**Steps fitted to the whole range move.** Every second of the owner's Mac from 21 to 22 December was
fitted again as each new point arrived, over 30 minutes, an hour, 4 hours and 23 hours. Levels far
from the newest second shifted in 4% to 100% of the updates, mostly in a fifth or more, which
principle 4 rules out. A fit over the whole window depends on every reading in it.

**Steps fitted a block at a time hold still and end where nothing changed.** Release 0.8.10 offered
them as a fourth way of the switch, built in commit c56122a3. It cut the clock into blocks of six
points and parted each unbroken side of a block into at most four steps once the window held all of
the block. A block the window cut drew its points' averages, so up to six points at each end of a
graph were not steps. A step started and ended on pieces of a fifth of a point, or on the readings
the page read where those were longer, and always ended with its block. The Apps of a stack shared
the steps of the Mac's line, since the layers would not add up otherwise, so a step one of them ran
for part of spread its work over the whole step.

A block ended its last step whatever the reading did, so a reading that never moved drew one level
for each block, and a hover gave each a beginning and an end. Five graphs of the owner's Mac were
hovered every 290 seconds over 23 hours on 2026-12-25, with a block to each hour. 59 pairs of steps
met at the end of a block, and in 26 of them the two levels were within 10% of each other: swap 8 of
9, memory 7 of 10, processor 4 of 20, graphics 4 of 10 and power 3 of 10. So a step did not say
reliably when something began or ended, least of all for the readings that hold a level, which steps
were meant to suit.

The owner agreed on 2026-12-25 to take them out. Joining two such steps at their shared mean should
make the ends true, at the price of moving levels already drawn a little. That was not tried.

Part of the steps' lead in the table above was their being scored on the readings they were fitted
to. Fitting the pieces to every other second and scoring on the seconds left out gives the share of
those seconds' variation each drawing follows, the median of 40 windows of an hour and of 6 of 23
hours. Swap stayed at zero that day.

| Reading | 1 h, average | 1 h, steps | 23 h, average | 23 h, steps |
|---|---|---|---|---|
| Processor | 0.75 | 0.82 | 0.46 | 0.61 |
| Memory | 0.74 | 0.87 | 0.90 | 0.93 |
| Graphics | 0.38 | 0.79 | 0.71 | 0.82 |
| Disk | 0.38 | 0.54 | 0.35 | 0.67 |
| Network | -0.02 | -0.34 | 0.16 | 0.89 |
| Power | 0.73 | 0.83 | 0.53 | 0.66 |
| Temperature | 0.89 | 0.93 | 0.76 | 0.83 |

Steps drew about seven levels where the average draws twelve points. Network traffic within an hour
comes in bursts of a second that neither drawing follows. Blocks of twelve points with eight steps
gained up to 0.12 more, and were turned down because twice as much of the graph would redraw at once.

On the live app the blocks held still. Two pictures of the owner's hour, taken 62 seconds apart in
the release build, had the Mac's line at the same height in all but 21 of 1,339 columns of pixels.
Those 21 were in the blocks the window cut at the two ends. At 30 minutes the app took 3.6% and 3.1%
of a core drawing steps, and 3.7% and 3.9% drawing averages, in turns of 22 seconds on a busy Mac.

**The ways weighed:**

- **Average.** The height is how much went on. A one-minute burst in ten quiet minutes shows at a
  tenth of its height.
- **Busiest stretch.** The highest average of any shorter stretch inside the point, such as the
  busiest minute of ten. A burst that lasted keeps its height and a blip of a second does not. A
  line stands above what went on for most of the point, so its area is no longer an amount.
- **Highest second.** No burst is missed, but one second looks the same as ten minutes.
- **Steps**, taken out after one release. Level stretches that part where the reading changed,
  however long each is, so that a graph says when something began, when it ended and how high it
  stood. The method is known as change point detection, and Bayesian Blocks (Scargle et al.) is one
  form of it, made for astronomers' bursts. Neither way of fitting them on a live chart kept both
  the levels still and the ends true, as told above. The owner disliked the look too.
- **Time spent high**, not built. The share of each point spent above a level, as CloudWatch's
  percentile rank gives. It tells one busy minute from ten, and needs a level for each reading.
- **Quietest stretch**, not built. The lowest average of a shorter stretch, which shows work that
  never stops, such as memory that is not given back. It would pick from the same shorter
  spans the busiest stretch reads, so by inference it costs the same.
- **Running total**, not built. Everything since the left edge added up, as Datadog's cumulative sum
  draws. It says how much a build or a download came to, and steep means fast. It suits only
  readings that add up, such as core-seconds, bytes and energy. Memory and temperature don't.
- **The same time earlier**, not built. Datadog's timeshift draws a past day or week behind the
  present one, and its documentation says a shifted line is of little value alone. It answers
  whether this is normal. The recording keeps one day by default, so there is often no earlier day.
- **An expected band**, not built. Datadog's anomaly detection draws "a gray band on the metric
  showing the expected behavior", and its algorithms with a weekly season need three weeks of
  history. The default recording is too short for it, and the owner could not read a band beside a
  line (Options ruled out).
- **95th percentile.** The level passed for a twentieth of the point. Percentiles of short
  stretches do not combine into the percentile of a long one (Schwartz), and the recording keeps
  none, so each view would read every second again or the files would have to keep a histogram.
- **Trend.** A sliding average over a longer window, as Datadog's smoothing draws. It shows
  direction and blurs when a load began (Options ruled out, as the main line).
- **Time at each level.** A heat map, with a column for each point, a row for each level and the
  shade giving how long the Mac spent there. It alone separates a steady 9 cores from 18 half of
  the time, which is why Gregg and Schwartz recommend heat maps. It needs every second or a
  histogram, and it cannot show which App did it. Correll and others found that color beat the usual
  line graph for finding the stretch with the highest average (CHI 2012, abstract only).
- **Every second.** Exact while a point of the plot holds a second. Past that it is the block of The
  problem in numbers.
- **One reading of each point** is ruled out. It drops what happened between, by chance.

**Only averages stack.** The Apps' averages over the same seconds add up to the Mac's, apart from
the late readings of Decision 5. Each App's own highest falls at a different second, so those do not
add up. Under the busiest stretch, a stack averages every App over the Mac's busiest stretch, so its
layers add up and say which App did it. Under the highest second the Mac's line stands at the second
while each layer is the App's mean over the reading that holds it, since over a long range the
recording keeps each App's own highest and not what it read in the Mac's. The line then floats above
the layers.

**What a busiest stretch is.** Where the recording has each second of a point, the point is cut into
five, so a stretch is a fifth of it. A point shorter than ten seconds draws its mean, since a
stretch of it would be a blip. Over a longer range a stretch is one of the spans the page read, and
it reads at least three to a point, so a day's points of ten minutes pick from minutes. The graph
names both, as in "busiest minute in 10 min". A stretch a gap cut short gives way to a whole one of
the same point, and draws only where the point has no whole one.

**Why the graphs read apart from the table.** The table ranks every App, and over a day every App's
minutes take more memory than one read may. The table therefore keeps the coarse spans, and the
graphs read shorter ones for the Apps they draw alone, with the others in one sum. On the owner's
day that took 0.18 s for the busiest stretch against 0.13 s for the average, with a peak of 337 MB
against 331 MB. Raising the limit was tried at 48 MB and 64 MB, and neither held a day. A busier day,
of 1,868 Apps, passed it even so, and the graphs drew plain averages without a word. Each graph's
measure is therefore read for the Apps that graph draws, and alone where all together still pass the
limit. An App has a layer by the most it read in one point rather than in the whole range, since the
work of a day makes a small App pass for a tall one: 400 did by that, 218 do now, and 165 were ever
tall enough to see. A range that
begins or ends within one of the table's spans reads that span in shorter ones, since the table left
it out before and gave an App another share of an hour than the graphs beside it.

**Open, for the owner:** which of the ways not built to add, if any, and which graphs, if any, should
keep a way of their own.

## Options ruled out

Each of these was tried in the lab or weighed against the sources. Don't try them again without
new evidence against what ruled them out.

- **Smoothing filters as the main line** (exponential, trailing, centred, gaussian): they lower
  peaks, the centred and gaussian filters change their newest points every second, and the
  exponential mean needs its whole history: cutting its lookback at six time constants moved 353
  drawn points a second. They were also ruled out for being 3 to 10 publications late on a burst,
  a reason the drawing of Decision 1 no longer has over them, since it is later still. What
  separates them now is that the dashboards the owner holds up, Grafana, Datadog and Netdata, draw
  clock-aligned means, and a trailing filter's points change every second.
- **Rolling median:** removes one-second spikes entirely ("if, on the other hand, those peaks
  represent important data, they will be lost with a MEDIAN filter", LineSmooth).
- **LTTB:** unstable when peaks are many, and it changed points in every second here, up to 57.
- **Lowest and highest per pixel (M4, Grafana's columns):** exact by design, so it draws the same
  block, and its newest column changes in most seconds.
- **The newest span drawn as its mean so far:** the newest point creeps up as the span fills, 6
  publications late on a burst at a 10 s span, and it changes in nearly every second. That is a
  gradual change, the kind people miss.
- **The newest span drawn as every reading, beside older spans drawn as their means**, which
  release 0.3.48 drew: the owner on 2026-12-06: "the latest points are really flaky and it gets
  smooth to the left, which is just weird". Netdata, the one dashboard whose newest points were
  checked, does not draw its newest seconds that way (What other tools do).
- **A squeezed time axis**, both as TMOG draws it and with the older quarters averaged. As TMOG
  draws it, the older quarters are denser and the block returns. Averaged, it looks clean, but
  points change at the quarter edges where no reading arrived, the evidence favours an even
  scale, and finding when something happened costs accuracy across a change of scale.
- **An Overview card that always shows the last 2 minutes**, with the picked range only on the CPU
  page: the owner reaches the Mac 5 to 10 minutes after the fans spin up, so the spike has left a
  2-minute card by then (the card's job, above).
- **Steps in place of a line:** fitted over the whole range, levels already drawn move. Fitted a
  block at a time, steps end where nothing changed (Ways to condense many seconds into one point).
- **Drawing preferences in the product:** declined by the owner on 2026-12-06, who asked on
  2026-12-24 for a choice of how points are condensed (Ways to condense many seconds into one
  point). Any other preference stays ruled out. A study of people choosing their own
  simplification asks for "strong defaults" (Proma and Rosen, preprint).
- **A band or faint line of each span's highest readings beside the line:** the owner on
  2026-12-06: "I don't like the ones that have the shadow that peaks only in the shadow. I don't
  know what that means."
- **Every reading as its own point where the readings outnumber the plot's points**, which the card
  drew until 2026-12-06 at 15 minutes and within the newest sixteen minutes of a longer range: the
  owner on 2026-12-06 finds it "really confusing". It is the block of colour of The problem in
  numbers.
- **Timed checks of drawings with the owner answering:** two rounds (Measurements) asked the owner
  up to 72 questions, on drawings that look unlike Flightdeck's charts, and assumed the fans follow
  CPU spikes alone, which the owner's fan profile does not (the card's job). The owner on
  2026-12-06 found the drawings "really hard to follow and understand, especially because some of
  them are using designs that we don't use today", and asked: "you did an extensive thorough study
  of data visualization and graphs, right? So, why are you asking me those questions?" Choose the
  drawing from the evidence here, and let the owner judge it on the app itself.

## The CPU card's job

The owner set it on 2026-12-06. Flightdeck exists to find out what the Mac was doing when its fans
spun up, which is often minutes before the owner reaches it: "I should be able to be like doing
something in the same room and realize that the [fans spun up] and then finish what I'm doing. And
like five or ten minutes later, get to the machine and see and be able to go back and see what was
going on and be able to spot the problem". Trends matter too: "I want to be able to see if
something is trending up or down, or if the graphs have a clear pattern of spikes that I can
identify".

A pattern of spikes means spikes that keep coming back, not ones at a steady interval. The owner
on 2026-12-06: "It is pretty rare that a system would have spikes at a regular interval ... if
I'm noticing my fans going up all of the time, I want to know that probably it's that ... Rust
compiler pegging my CPU, and even though it is not a regular interval, is not like a clock
ticking. I want to be able to go back and see, yeah, the Rust compiler is kicking in quite
frequently".

The fans follow temperature, not CPU use alone. The owner on 2026-12-06: "I have a custom fan
profile that spins up the fans based on the hottest sensor with no weighting. So if I have a
spike, the [fans] will go up ... But also, if I have a sustained load, the temperature might go up
as well, even if it's not 100% CPU utilization. So that could spin the [fans] up as well."
Flightdeck's fan chart shows when the fans rose.

So the CPU card's first job is to show the load over the last 5 to 15 minutes, without knowing
beforehand when to look, so the owner can tell a spike from a sustained load before the fans
rose. Its second is to read the trend and see spikes that keep coming back. Noticing a spike the
second it happens matters less, since the owner is often away from the screen when it does. Three
things follow, the last two by inference:

- The line reads plainly at the card's size, since the owner could not follow the drawings that
  kept every reading or a band (Options ruled out).
- A spike stays a visible rise in the line wherever it falls in the range, though a mean draws a
  spike shorter than its span lower than it reached. Its exact reading stays in the Data table
  (principle 3).
- The line draws a sustained load at the level it held. A line of each span's highest reading
  would draw a load swinging between 10% and 40% at 40%.

## Decisions

1. **How a chart draws where its range holds more seconds than its plot has room for.** The
   owner approved a mean per span on 2026-12-06 ("yeah go for it"). Its first build drew the
   newest span as every reading, which the owner found "just weird" (Options ruled out). After
   the tools research (What other tools do), the owner agreed ("agree") to the drawing
   `desktop/src/charts.rs` draws now. Each chart draws one line per measure, in the card's look
   and with no band. Time splits into clock-aligned spans, the shortest of 1, 2, 5, 10, 15, 20,
   30 or 60 seconds and on up to a day that leaves each point at least 4 points of the plot
   (`POINT_SPACING_PIXELS_MIN`) and holds whole readings, either lying inside one reading or
   holding several whole. The span follows the plot's width, not
   a fixed count of points, on the owner's direction: "we should have a amount of points per
   pixel and define based on that like a resolution ... as soon as the window grows, like we
   full-screen the app ... it will look too smooth". On the owner's Overview card, about 270
   points wide, fifteen minutes take 15 s spans, about 60 points, as calm as Grafana drew the
   Datadog agent's 15 s means. Thirty minutes take 30 s, and an hour 60 s. A plot with room for
   4 points a second draws each reading as its own point.

   Each span the window holds whole draws as one point at the mean of its readings, each counted
   for the seconds it covers, at the span's end. Since 2026-12-24 the user can have the point draw
   the span's busiest stretch or highest second instead (Ways to condense many seconds into one
   point). The line waits for the newest span to finish, and the chart trails the clock by as much
   (Decision 4), so every point is whole and at its final height before the plot reaches it. The
   chart also reads and draws a few points older than its range, so the line crosses the left edge
   and nothing there changes as it leaves. Until 2026-12-25 each point was fitted into the edges
   instead. The plot uncovered a new segment over a tick, kept the points it had drawn at the
   other edge, and worked out a first point from what the range held of the span it cut. Each edge
   had a rule for each way a chart can move, and the owner met the ways without one as a chart that
   was "eating chunks of seconds" at both of them. A line begins inside the plot only where the
   recording does, or after a missed tick, and starts level where its first second does. A missed
   tick breaks the line, no mean reaches across it, and each side of the break draws the mean of its
   own readings in the span. A reading that covers more than one span, such as a ten-second reading
   older than sixteen minutes, draws as it is. On a stacked chart, a span where an App starts or
   stops draws each reading on every line, so each line stands on the one below it. Every chart
   drawn against the clock draws this way, since they share one drawing. No filter and no squeezed
   axis.

   Its costs:
   - A burst reaches the line only once a span it fills ends. By arithmetic, not measured: on a
     15 s span, a burst of 100% over 10% that starts 6 s into a span lifts that span's mean to
     64%, so the line reaches 70% only at the end of the next span, 23 publications after the
     burst's first reading by the count of the Measurements table, against the 2 to 6 that commit
     316fea1f removed. The owner agreed to give up the burst on the line in the publication that
     brought it.
   - A burst shorter than a span draws lower than it reached. On a 15 s span, a 3 s burst of
     100% over 20% draws at 36% at most, with its exact reading in the Data table (GLOSSARY.md,
     Peak).
   - The value axis still spans every reading in view, drawn or not. On a chart that scales to
     its readings, a new high in the newest span raises the axis before the line shows it, and
     above a burst shorter than a span the line leaves the headroom of the reading it no longer
     reaches. A board's chart scales to its points instead (Decision 5).
   - The line shows a reading later than the headings do. A plot that draws a second as a point
     trails the clock by 3.5 seconds, and one that draws ten as a point by 12.5. The legend, hover,
     Data table and held readings use the recording's exact values, but for a hover over a board's
     long range (Decision 5).
   - A span a missed tick splits draws each side's mean, so a reading alone between two missed
     ticks in one span draws as a curve of one point. Until 2026-12-25 that was a dot 3 points
     across, and in pictures of the app it was hard to find. A process that ran for under a second
     was one dot in a quarter of an hour, and of a Mac that slept through the night but for a
     minute or two an hour, each wake was a few specks on every chart. Such a curve now draws level
     over its seconds as a column, at least 4 points across (`CURVE_WIDTH_MIN` in
     `desktop/src/charts.rs`). A curve narrower than that whose seconds lie in two spans draws at
     the mean of both, since the two points stood so close that the line between them was a
     needle. The rows of cores and of states keep the same least width.

2. **Follow the slope through a climb.** Levelling off at every reading makes steady changes
   look like steps. [The line renderer](../desktop/src/charts_trace.rs) uses the harmonic mean
   of adjacent slopes at a point and a horizontal tangent at a reversal. Each bend stays between
   its endpoints. A bend takes the slope it shares with the segment after it, so a chart that draws
   every second waits for one more before it shows a point, and no bend changes in view. Where points
   stand for longer, that wait would be a point's length, so the bend follows the segment before it
   alone. The point keeps its measured height. Stacked areas use the same cuts on both
   sides of a shared edge so a thin layer cannot cross the one below it.

3. **Distinguish inactivity from missing evidence.** A CPU level with zero time in every
   reported active state has no active frequency. A disk direction with no completed operations
   and no elapsed request time has no mean latency. Breaking at each such tick can turn a
   trend into a scatter plot. In the one-second data, count those ticks toward time covered
   but leave them out of the average. A whole span without a reading breaks the line and its
   shading. Even a thin link suggested a value where the Data table had none. Between readings in
   adjacent spans keep the limit of idle seconds at what a point stands for, and at 15 where it
   stands for less. A limit of 15 seconds under every range drew a disk at rest as a row of dashes
   over an hour. Longer pauses, missing counters with no usable reading, missed ticks and changes
   of run break the line. An idle tick stays unavailable on inspection. The ten-second summaries
   do not keep which of their seconds were idle, but one that counts no disk operation in a
   direction had none to take the time of.

4. **The clock moves the charts, and nothing else does.** The owner chose gliding over a step a
   second on 2026-12-22 ("I like gliding"), against a limit of 3% of one core for the visible app.
   The first build moved each chart to rest over the second after a reading arrived. A chart then
   depended on when that reading came, on whether the window drew it in time and on what lay over
   it, and each case that went wrong got a rule of its own. On 2026-12-25 the owner had met charts
   that stopped under the range's menu, that lost a column of cells at both ends for a second and
   took it back, and that jumped after a scroll. They asked for the motion to be engineered "from
   first principle ... even if we have to rewrite that shit from scratch".

   Now where the right edge of a page's charts stands [follows from the clock
   alone](../desktop/src/live_plot_time.rs). It trails the clock by the seconds a point stands for,
   one more where each second is a point (Decision 2), and half a second to two and a half seconds
   to spare for a reading that comes late. The least to spare was one and a half seconds until
   2026-12-29, when the owner asked for charts that feel live. Readings came 1.6 to 2.1 seconds
   before the edge needed them then, on an M5 Pro. With half a second they come 0.5 to 1.4 seconds
   before, beside two more windows and a build that kept its cores busy too. Charts whose points stand for as many seconds share an
   edge. One edge for the whole page was tried first, and it held the large charts back for the
   points of the small ones, by two minutes over an hour and by half an hour over a day. A chart
   that stops, for a hold, a drag or a step, stops where it is.

   A reading that comes later than that leaves its seconds blank at the right end until it is there,
   and the chart moves on meanwhile. The first version of this rule had the edge wait at the last
   whole point and make up for it once the readings went on. With the collector held for 3 seconds a
   chart of a minute then stood for 2.1 seconds and rushed, which is what the owner calls a stutter.
   Only 5 seconds past the last reading does the edge wait, since the collector has then stopped and
   a chart that went on would empty itself of the last readings there are.

   A chart let go slides from where it stood to its place over 0.4 seconds where it has every reading
   it slides over, and is there at once where it does not. After a pause of 20 seconds it used to
   leap to the first place it had readings for and slide from there.

   Each chart draws pictures of a stretch of time a little longer than its range. While the page
   stands still, [macOS moves them](../desktop/src/live_plot_stage.rs) on layers beneath everything
   the window draws, by whole pixels and at most 30 times a second, for longer than the next reading
   takes to come. The layers know nothing of the page, so a menu, a card, a line under the pointer
   or a busy app cannot stop them. While anything on the page changes places, as in a scroll or a
   resize, [the window draws the same pictures itself](../desktop/src/live_plot_surface.rs) in the
   same frame as the text beside them, since macOS shows what a layer and what the window draws up
   to a frame apart. It hands the charts back once six frames in a row lie alike. A hidden window and
   a screenshot are drawn that way too. Both show one drawing of each chart, which
   [macOS converts](../desktop/src/charts_converter.rs) for the window in a quarter of a
   millisecond, and a chart out of view keeps its drawing. When each of the two drew its own, every
   scroll drew every chart in view again as it began and once more as it ended, up to 18 ms for one
   stack of 64 Apps, and the page stood for two to four of the screen's refreshes.

   Drawing the layers above the window, as the first build did, needed a hole for each card and
   menu, and a handover each time one opened or closed. Having the window draw every step needs
   neither, and took 5.2% of a core for six charts where layers took 1.6% to 2.0%, on a MacBook Pro
   Mac17,8 (M5 Pro) in a window of 1320 by 900. Fifteen charts over one minute now take 1.9% there,
   beside 7% for WindowServer, which moves the layers.

   `flightctl`'s `motion` command turns the rule into numbers: over a minute no chart leaps more
   than a pixel, goes back, shows a part of its plot bare or draws a second in view again, whatever
   the user does to the page. Run it after a change to anything named here.

   Its costs:
   - The charts trail the headings, as Decision 1 says.
   - A chart whose readings raise its value axis has all of its pictures drawn again, and eases to
     the new limit over a quarter of a second.
   - Someone who asks macOS for less motion gets charts that stand at the newest second read, and
     step. Over a range long enough that a pixel stands for several seconds, they step by a pixel.

5. **Many charts share one board.** The owner approved a prototype of it on 2026-12-22
   ("approved"), after asking for "something that feels like a well-built Datadog dashboard".
   [The board](../desktop/src/live_board_view.rs) keeps Decisions 1 to 4 and changes what a chart
   needs when sixteen others stand beside it.
   - On a graph by App a full color names an App, and the line of the whole Mac over it is white. A
     graph of the whole Mac draws no App, so its lines and what comes in and goes out take a blue, a
     green and a purple. They were white, gray and steel blue until the owner picked these on
     2026-12-28. The owner could not follow charts without names beside their colors, so every stack
     names its largest layers under it and every one under the pointer.
   - The parts of one whole of the Mac, such as what memory holds, stack as the approved prototype
     drew them. As lines, locked and compressed memory lay almost on each other, a look the owner
     had rejected. The third layer alone is yellow, so that it shows between two blues.
   - The network is such a stack too, of what each App received and sent together, since the page
     answers who used it first. It was one line of what came in above the axis and one of what went out
     below, which Network in and out still draws beside it. The time before 0.8.34 recorded no App's
     network and draws the top line over one layer that says so, since an empty stack would read as an
     idle network.
   - A chart by App is a stack of opaque layers with the whole Mac's reading as its top line. What
     no App accounts for is a layer of its own, so the stack never leaves part of the Mac out
     unsaid. A point works it out from the means of the Mac and of the Apps and not from what each of
     its seconds left, since the Mac's power is read a second or two after the work, and the Apps
     pass it in one second of a point and fall short of it in the next. The top line, the heading, the Data table's highest reading and a held second always
     give the Mac's own reading, as the owner agreed on 2026-12-24, and the layers pass the line
     where the Apps add up to more. A line that followed the Apps' sum gave a Mac of 18 cores a
     highest of 24.2. Where the collector stalls between reading the Mac's CPU and reading the
     processes, they keep running, so that second counts more than a second of their work and the
     next one less. Stalling a copy of it for 350 ms made one busy process read 1.32 cores and then
     0.68. In that second of 24.2 cores the processes were read at least 236 ms late, which accounts
     for about 4 of the 7.6 cores over the Mac, and the next second read 8.5 under it. Disk passes
     the Mac too, in 178 of 900 seconds, and what else puts it there is not known.
   - Every reading of the processor is a part of the whole processor, so 100% is every core busy. They
     were numbers of cores until 2026-12-28, and the owner could not read them: "I'm seeing Git
     taking 5.8 cores. What is that supposed to mean? ... I don't know how much that is or what
     percentage of the CPU is being used by it." [Windows' Task
     Manager](https://aloiskraus.wordpress.com/2025/02/09/windows-task-manager-shows-misleading-values/)
     divides by all the cores too. [Activity
     Monitor](https://eclecticlight.co/2026/02/14/explainer-cpu-in-activity-monitor/) gives a
     process 100% for each core it fills, up to 1,800% on 18 cores, so its reading of a process
     compares with none of the whole Mac.
   - Each kind of core has a graph by App, which always ends at all the cores of that kind, so that
     one height is one share in both. The owner asked "which cores are being used, what superior
     performance means for the process, and what percentage of the cores are being used". A part of
     the whole processor hides the kind, and a second on a slower core does less work than one on a
     faster, as Oakley says of Activity Monitor's percent. macOS counts a process's time on the
     faster kind and never says which single core ran it, so the graph of the cores shows the whole
     Mac alone and its help says so. The table of Apps has no column for the kind, since a part of
     an App's own time beside a part of the processor reads as the same thing. A process's card
     gives that part, in words.
   - Recordings made before 2026-12-28 hold no kind for an App. There these two graphs draw the
     Mac's line alone under "Apps not recorded", since layers at zero would say that no App ran.
   - The two graphs take their readings from the table's read. With a read of their own they doubled
     the time a page of 15 minutes takes, 220 ms against 111 ms, and in the table's it takes 144 ms.
   - The processor's graph ends at 100% however far the layers pass it, since no App uses more than
     there is. Memory has no such end. A footprint counts what macOS compressed or
     moved to swap, and the Mac's reading only what is in RAM, so the Apps can hold more than the
     Mac has. Their sum was above the Mac's in 879 of 900 seconds of a busy quarter hour, and once
     read 77 of 48 GB.
   - Where the layers of the Memory graph pass all the memory the Mac has, the graph says so, as the
     owner agreed on 2026-12-29 ("agree") to a prototype. The heading reads "69 GB asked for, 21 GB
     more than fits", a dashed line reads "All 48 GB", the white line runs along the top of the
     layers, and the last row of the hover card is "Asked for". This is the one graph whose top line
     and heading are not the Mac's own reading. That reading stays under 48 GB however much programs
     ask for, so with it a program that had taken 47 GB showed as a Mac with 40 of 48 GB in use. The
     Data table and the sentences of Simple keep the Mac's own reading. The graph takes this form
     only while its axis passes the memory the Mac has, so a range in which everything fitted looks as
     it did.
   - What is still going has a graph of its own beside its words, as the owner agreed on 2026-12-29
     ("agree") to a prototype. It draws the App alone from the beginning of what is told to now, from
     zero to its highest and without an axis, since the words beside it hold the reading and the
     time. It breaks where nobody recorded. The same program, once it holds more than all others
     together, takes over the sentence of Simple's Memory. "All your apps" was the prototype's word,
     and was untrue of a tool that is no app and of an app macOS ships. An App counts from 0.8 of a
     core over six recorded hours, or from growth of 4 GB and an eighth of the Mac's memory over as
     long. Those bounds were run over seven days of the owner's recording at every sixth hour, on
     which they named `fseventsd` at its core for 32 hours and nothing else.
   - Memory grows for as long as the least an App holds in each three recorded hours is at least 0.1
     GB more than in the three before. The first rule took the whole climb at once and wanted a part of
     it in each quarter and in the newest tenth, and each climb of another shape needed an exception.
     Both were run over 65 hours of the owner's recording in which `fseventsd` took 47 GB. The
     recording has no reading of its memory, so the memory of the Mac that no App accounted for stood
     in for it, which also holds what macOS keeps for files. Checked at each hour, the first rule told
     of it at 2 and the present one at 14, and neither named an App. To the present one a rest of more
     than three hours can look like the end of a climb. Neither has been run on the memory a program
     read while it leaked.
   - One App or process can be singled out by a press on its name. Every chart by App then draws it
     alone, in its color and to its own scale, and its heading reads it instead of the Mac. It was
     drawn at first as the lowest layer with all the others in gray over it, at the whole Mac's
     scale. Most Apps in the table do so little beside the rest of the Mac that their layer was a
     line along the bottom of a gray block, though the note in the strip said "Only" and the name.
   - A process alone draws only over the seconds it ran in, and the heading and the hover card say
     "Not running" outside them. At zero it looked like a process that rested, and the graph hid when
     it started and ended, which is what a reader who follows one looks for. Means over the range
     still count those seconds as nothing used, so that they agree with the table. An App keeps its
     zeros, since the processes of a build come and go within a second and breaks at each would
     cut it to pieces. Where one graph read the process in a second and another did not, as when it exited
     before macOS was asked for its memory, the other says "No reading" there, since it did run.
   - A graph of states fills a row for each thing that is in one state at a time, such as the memory
     pressure, from where it entered the state to where it left it, with the state's name inside.
     The state each row spends most of its time in is dark, so the others stand out. A missed second
     stays empty. Of a span of seconds a row of macOS's verdicts shows the highest it gave, as in
     the glossary's Point, since a verdict has no mean. The fans and the battery show the state the
     span's mean is in. The fans showed their highest at first, and over twelve hours, whose cells
     are minutes, one fast second in each made them fast for eleven, while the page said 80 minutes.
   - Every core has a row of cells, one for each span the chart's plot has room for, which go from
     green over yellow to red as the core was busier in it. Cells told apart by brightness alone
     said less to the owner, who asked for these back on 2026-12-27 ("those convey the information
     way better than just brightness"). Eighteen crossing lines could not be told apart, and their
     mean hides the one core a program keeps full, which is why Gregg draws such readings as a heat
     map. A core at rest is a leaf green and a full one a coral, as in the owner's own Grafana. The
     green was darker than every busier color at first, so that a reader who confuses the hues still
     told them apart, but over the whole plot of a resting Mac it looked murky. That reader has a
     core's exact reading under the pointer. Every one of the colors is at least five times as light
     as the module, so that none looks like a missing reading, whose cell stays empty. The cells of
     a core touch, since a gap after each striped a core that did the same for minutes.
   - A graph a description adds may split programs or single processes. They take pale tints of
     the Apps' colors, since a full color on a board names an App. Grays were tried first and
     could not be told apart in the legend. The owner has not judged the tints yet.
   - A graph that names no reading of the whole Mac ends at the sum of what its processes read,
     with no layer for the rest.
   - A graph that asks the recording who read most draws after the others, which don't wait for it.
     Its plot stays empty for half a second and then says "Loading", since a word on every change
     of range would flicker.
   - An axis ends at a round limit, or at everything the Mac has, and a short chart labels its
     ends alone.
   - An axis fits the points the chart draws, not every reading in view as in Decision 1. Over half
     an hour one second of disk traffic ended the axis at 2 GB/s while the line stayed under 400
     MB/s, and on the Simple page, where one chart fills the window, most of it was empty. The
     axis now moves just before a new highest point comes into view. The second itself
     is no longer hinted at by the empty room above the line, and pointing at it still reads it.
   - Pointing draws one line down every chart, with no second line across, which hid the layers
     of a chart this short.
   - The charts glide on under the pointer. They stepped once a second there at first, since the
     window drawing each step of all fifteen took 13% of a core, and the owner rejected the step on
     2026-12-23 ("I want that also when the mouse is over the graph"). With the layers left in
     place, a pointer resting on a chart took 4.9% to 5.4% of a core, against 4.4% to
     5.1% for stepping and 3.2% to 3.7% with no pointer, all measured together on a busy Mac. The
     page draws once more a second, when the slide brings the next second under the pointer.
   - The hover card starts with what is under the pointer: the layer of a stack, the area of a
     line, or else the nearest line. The owner asked for it on 2026-12-23 ("I want the top metric of
     the table to be the thing that is under the mouse point"). Below it a stack's card reads the
     whole Mac and then the Apps, the one that read most first, since who used most is what a
     reader asks of a second. They stood in the order of the layers at first, which put the App
     that read most last. An App under a fiftieth of the whole counts in "Other apps". Above a
     stack the whole Mac stays first, since no App is there.
   - Over more than half an hour the board reads about one point for each its widest graph draws,
     whatever the range, and a hover shows the means over the point under the pointer. The owner
     asked on 2026-12-24 for a long range to load no more than it draws, with peaks kept, so that
     "the graph feels as smooth as looking at the last minute". Every hovered second was read from
     the files before, and with the pointer moving no read ended before the next move asked for
     another second, so 1 of 120 moves over a day got its readings. The table's heading names the
     stretch it averages, and holding the second gives its exact readings.
   - The hover card names the whole Mac's highest reading of the point and its second over a long
     range too. The Data table names each App's of the range and holds it.
   - A line through each point's highest reading instead of its mean, measured over a day of the
     owner's Mac on 2026-12-24, stands at 18 cores, all the Mac has, at 56% of its 143 points. Hours
     of builds then draw as one flat line, where the means run from 2 to 14 cores and tell them
     apart. The switch offers it and starts on the mean.
   - No second in view ever changes its color or its place in the stack. The owner rejected colors
     that move on 2026-12-23 ("a big no. The colours should be consistent") and again on 2026-12-25
     ("I don't want, for example, the [bun] process to switch colours mid-graph"). Two rules tried
     in between only made it rarer. Both gave layers to the six Apps that read most and drew the
     rest gray, so an App that entered or left the six turned color over all it had drawn. Ranking
     over the range did that 475 times an hour on the Processor chart, and keeping an App until
     another read 25% more did it 10 times. Any chart that picks a few Apps has to pick again.
     Now [every App whose layer reaches a point of the chart's height
     has one](../desktop/src/live_files_board_layers.rs), from before its first second comes into
     view until its last has left the plot, which is a little after it has left the range. The order
     holds while the range slides, and a newcomer goes on top, since below the others it would lift
     them. Another range starts anew with the biggest at the bottom.
     Read again second by second from the owner's recording, the charts of Processor, Memory, Disk
     and Power redrew no second in 600 reads over a minute, 300 over five, 200 over fifteen, 150
     over an hour and 60 over six hours. With the order left to change they redrew hundreds over a
     minute. Beside six layers the new chart costs no more, 2.3% of a core against 2.5% with fifteen
     charts over a minute on a busy Mac.
   - A chart has room for 512 layers, which is more than any range needed. It held 64 at first, and
     the charts that ask the files for their own Apps 24, which the busiest stretches of the
     recording filled then. Over eight hours of it on 2026-12-25 and 26, with several builds at
     once, a minute needed a median of 52 to 70 layers and up to 185, a quarter of an hour
     142 and up to 294. A full chart drew the next App gray and gave it a color once another had
     left, over seconds in view. Replayed second by second, it repainted an App on the Processor
     chart in 53 of 840 reads over a minute, and with room for all of them in none of 1,440, nor on
     Memory and Power. Beside 64 layers the page costs up to 0.3% of a core more, on a MacBook Pro
     Mac17,8 (M5 Pro), and a day of 237 layers opens as fast and holds 35 MB more.
   - The key names as many Apps as before, those that read most, and sums the others as "Other
     apps" beside a swatch of several colors. Names may change there as the range moves on, since
     that repaints nothing. While it moves, an App passes another once its mean is a quarter
     higher, so two that do about alike don't trade places every second. A range that comes to
     rest, as one picked or let go, names its Apps anew in the order of the table. The hover card
     lists the eight largest and always the one under the pointer, so any band can be named by
     pointing at it.
   - An App's color is its own for good, on every page and range and after a restart. A Mac that
     builds software has more Apps than colors a reader can tell apart, so several share one. A new
     App takes the color that shows least on the page and never one its layer would touch, and
     nobody's changes once given. It keeps clear of the ten that read most in its graph, which the
     key and the table name. Keeping clear of the ten that stood highest left an App that works all
     day, such as `WindowServer`, to share its color with the tools of a build. Before, two Apps
     that shared a color and met in a chart made one of them move, and on 2026-12-25 five pages over
     ten ranges changed an App's color 13 times, Brave Browser's among three. Ten colors were too
     few while every small tool took one of them.
   - Ten soft hues are the full colors, and ten slate blues are for the many small tools. The owner
     picked both from three sets on 2026-12-28, each drawn over the same recorded hour of builds
     ([Datadog's default palette](https://docs.datadoghq.com/dashboards/guide/widget_colors/) has
     six, and the owner's own Grafana draws a graph with two or three). Twenty equally strong ones,
     which followed Grafana's and Datadog's larger sets, were turned down the same day ("I'm not sure
     I like the colors still"). A build runs some sixty tools, so each of its peaks was confetti
     whichever the hues. Twenty hues of one lightness were calmer and still confetti, and faint
     fills under a line of each layer's own turned sixty layers to mud. Before those, browns and
     olives had made every busy stretch muddy.
   - An App with a bundle has a full color, and a tool has one from when it does a fifth of all a
     graph adds up to and stands a tenth of its height. The app sees nearly every tool first in its
     first second, when it is small, so a tool that grows has its full color from the next run on
     and nothing in view is repainted. Over a day of the owner's builds, with a new run every two
     hours, full colors drew four fifths of the processor's graph. Twenty hours of them were then
     replayed through the menu bar's minute and a window of 15 minutes, in steps of 15 seconds with a
     new run every 100 minutes. Two of the six Apps that the processor's key names had one color in
     13% of the views, against 8% with twenty full colors, and the new runs changed 9 full colors
     where they had changed 25. A quiet color never changes for another quiet one. With a bar of a
     tenth instead of a fifth more tools had a full color than there are, and two of one stood side
     by side. Having two leaders of one color part at the next run brought the 13% down to 8% and
     changed 64 full colors, so it was left out.
   - Every full color is at least 0.085 from any other in Oklab, and every quiet one 0.04 from the
     next and from the gray of the other Apps. All of them stand 3:1 or more from the module.
   - An App too low for a layer is gray, summed with what no App accounts for. A higher bar than one
     point was tried and let an App turn from gray to color where it had drawn a band one could see.
   - A chart keeps its pictures until a point it does not hold is about to come into view, so over
     an hour it is drawn once in tens of seconds and only moved in between.
   - The next picture of a chart of curves [copies what stays](../desktop/src/charts_kept.rs) of the
     last one and draws only what comes after it. Drawn whole each time, a graph of 64 Apps over
     five minutes drew every one of its shapes again for one new point. A whole drawing also blends
     the edges of the layers beside an App that starts or ends another way over their full length,
     so a copy keeps the seconds in view as they were.
   - A stack's curve between two points under 4 points apart is straight. It strayed from a
     straight line by under half a point, and over five minutes it made the board's shapes four
     times as heavy.

   Fifteen charts gliding over one minute, on the Mac and window of Decision 4, took 2.5% to 2.8%
   of a core over five minutes each on 2026-12-24, on a quiet Mac and beside this repository's
   checks, and 2.0% in a minute under a full build, whose cores run at a faster clock.
   WindowServer took 13% to 18%, and one tour of every dashboard over half an hour peaked at 417
   MB. The first build took 4.2% while the Mac was busy. Flat fills replaced a gradient of one
   color, which Core Graphics works out for every pixel. The pictures are in the screen's own
   color space, so macOS converts none of a layer. The page draws once a second, where it also drew
   when a read started and when an age no board shows had changed. A stack is painted from its top
   layer down, each reaching behind the ones under it, since painting each layer's own band
   followed every edge between two layers twice and took twice as long. An App that ended keeps
   its place empty, so only a layer that stands on another for its whole length reaches behind it.

   The 64 layers of 2026-12-25 cost nothing more over a minute, whose every second is a point, but
   over a longer range they doubled the work of adding every App up. The page did that each second,
   although at 15 minutes a point of the widest graph ends only every 5 or so, and it took 4.2% of a
   core there and 8% at half an hour. It now adds them up when a point of any graph ends and reads
   the newest second alone in between, which leaves 2.1% and 2.8%. What the Apps table says of the
   whole range moves on with the graphs.

6. **The menu bar shows what the user chose, and until they do the processor's last minute by App
   beside bars for memory and graphics.** The owner picked the graph on 2026-12-26 from four designs
   shown on the same recorded minutes ("I really like that one"). The others were a needle, the name
   of the busiest App and numbers alone. The same day they asked for upright bars of the processor,
   the memory and the graphics, saw them drawn four ways beside the graph, and settled on a choice:
   "If we have to choose, I would say by app, but I would like it to be configurable."
   - [The choice](../desktop/src/menu_bar_choice.rs) is of nine readings, each as a bar, a ring, a
     number or a graph, in any order, by App where the recording has Apps for it, in the menu bar's
     own ink, in a color of the user's own, or in one that turns orange and red as the reading runs
     high. iStat Menus and Stats offer the same forms. An item of its own for each reading, which
     both have, is left out, since macOS hides whole items where the notch leaves no room.
   - The processor also has a bar for each core. They are two points wide and one apart, so the 18
     of an M5 Pro take less room than a graph. They are in one color even by App, since no reading
     says which App a core ran. All of them are [one path](../desktop/src/menu_bar_core_bars.rs) on
     one layer, since what macOS charges for is a layer that changes.
   - A reading without an end, such as a temperature or a disk's traffic, takes no bar and no ring,
     since a full one would mean nothing.
   - The network's number can be in bits a second, which is what a link is sold by.
   - A number is written in the menu bar's own ink unless the user wants it in its reading's color. A
     reading by App keeps the ink, since each App has a color of its own.
   - A bar that nobody read is a dashed outline, a core a dashed line and a number a dash, and a
     graph is empty over the seconds that nobody read. A bar of zero has a foot of one point, and a
     graph by App a line along its foot over every second read, so the two never look alike. Without
     that line, a disk at rest for a quarter of a minute looked like a gap as long.
   - The bars, rings and numbers give the mean of the last five seconds, since one second jumps
     about, and change every two unless the user wants another pace. A number keeps the room of its
     widest value, so that nothing beside it moves.
   - A bar by App splits what the last five seconds read as the Apps shared the ten before the graph's
     last draw. An App with less than a sixteenth of it would be thinner than a point, so it
     joins the gray at the top.
   - [The graph's layers](../desktop/src/menu_bar_graph.rs) are the Apps of the Processor chart in
     the colors the window gives them, since both read one set of colors. It is 60 points wide and 18
     tall, and a point stands for five seconds. An App that would take less than a quarter of a
     point joins the other Apps in gray, as nearly all of some eighty do on a Mac at rest, since each
     layer costs as much however thin it is.
   - It ends at the whole processor. Nothing beside it says where it ends, so on a scale that fits
     its readings one busy core would look like all of them. Every graph of a reading that has an end
     ends there.
   - The line of the whole Mac is what lies along the foot. It is as thick as a core and a half is
     high here, so at its own height it was all one saw on a Mac at rest.
   - A graph that takes its color from its reading's level is drawn again as soon as the level
     changes, so that it never stands calm beside a red bar.
   - Its ground is the menu bar's own ink at 14%, so that both ends show on any wallpaper and a minute
     with no reading looks empty rather than like a Mac at rest.
   - macOS glides it as it does the window's charts, so the app works on it only to draw new points.
     It draws one every five seconds, so its newest end trails the clock by 6.5 seconds. The popover
     has the newest seconds.
   - The app draws it from [what the recorder tells it](../collector/src/files/told/apps.rs) of each
     second: the readings of the whole Mac, each App that used the processor for 10 ms or more, and
     the others as one. The files hold the same, but reading ten new seconds from them took 3.1 ms on
     one recorded trace. The owner kept [the limit](implementation-plan.md#hidden-desktop-cpu) on a
     closed window at 0.1% of a core on 2026-12-26, which is 300 ms in five minutes, and an app that
     read its graph from the files every ten seconds took 308 ms in its worst five on a Mac at rest.
     The bars and numbers come from the same lines, since reading them from the files took 2.4 ms
     each time.
   - Telling only the eleven Apps that did most, as many as one line of the pipe holds, was tried
     first. Over a day with many software builds, on 18 cores, those it left out could take 2.9 points
     of the graph's 18 from the layers. What the rule now leaves out takes 0.03 at most.
   - A graph of memory, power or disk by App comes from the files, and so then do all the others,
     since the recorder tells only the processor's Apps. One graph by App is read every ten seconds,
     two every 20 and more every 30, the processor's counted, and they trail the clock by as much
     more. A graph over more minutes than one is read as a point of it ends, which over five minutes
     makes that up to 40.
   - With what a new user has, the app with its window closed took 180 ms in the worst five minutes
     of fifteen on a MacBook Pro Mac17,8 (M5 Pro) at rest, which is 0.060% of a core, and 236 ms in
     five in which the Mac built and tested software. With nothing in the menu bar it took 49 ms at
     rest.
   - A look that also has six numbers which change every second took 346 ms, or 0.115%, over the
     limit, since macOS draws each changed number in about 0.04 ms. Side by side, the app took as long
     where it drew each number once into a picture and showed that again, so a number is a text layer
     of macOS.

   A click on it opens [its popover](../desktop/src/menu_bar_popover.rs), which the owner saw with the
   graph. It draws the last five minutes the same way in 300 by 76 points, with the time at both ends
   and the readings in words.
   - It names the five Apps that used the most, on average or in the second under the pointer, since
     its graph has as many layers as the window's and no room for their key.
   - Memory, temperature, fans, disk and network have one line each where the graph is of one color.
     Disk and network draw the sum of what went both ways, since two lines in 18 points of height read
     as one.
   - While it stood open with the window closed, the app took 0.6% of a core on the same Mac.

   A warning sign stands left of the graph while the recording lacks readings, since a graph that
   ended a while ago looks like one of a Mac at rest from across the room. The graph stays, as the
   window's do. The popover says what is wrong above its own graph, in as much more height as the
   words take, so that nothing in it is covered or squeezed.

7. **What keeps coming back is counted by the minute, whatever range the graphs show.** The owner
   picked the design on 2026-12-27 from two shown on their own recorded minutes ("I like your
   proposal, and I want you to build it"). Each of eight things that can happen has one lane of time
   with a bar for every time it did, in the color of the App that did most in it, and the other
   design, a lane for each App, is a second view of the same page.
   - A count has to say the same however far out the reader has zoomed. Counted from the points of a
     graph it did not, since a point that averages ten minutes hides a build of three. The page reads
     [a week of minutes](../desktop/src/live_week.rs), which the recording keeps for its whole
     retention period, and finds the times once for both the day and the week.
   - What happened reads the same minutes where the graphs add a point less often than once a minute,
     so the list tells of a warning as soon as the count does and agrees with it. Over one day of the
     owner's recording both gave 38 times for the fans and 30 for memory and the disk.
   - A busy processor is the one thing they tell apart. The count has each time it went over half
     busy. The list names the Apps that worked hard, and a busy processor only where those did less
     than half of its work, since a second line for the same work reads as a second thing that
     happened.
   - [The rules](../desktop/src/live_stretches.rs) turn on at one reading and off at a lower one, and
     bridge a few quiet minutes, so work that pauses for a moment counts once.
   - A stretch nobody recorded has no lane under it, where a quiet one has an empty lane, since
     nothing recorded is not the same as nothing happened. A week leaves out the days before the
     recording began.
   - A time has the App that did most over it, and none where the recording cannot say, as for the
     graphics, and for the network before Flightdeck recorded it by App.
   - The first read of a day takes about a quarter of a second, and of a week under two, on a MacBook
     Pro Mac17,8 (M5 Pro). It runs beside the page, the day first, and each minute after that reads
     only the hour that changed.

Ideas from the sources not yet tried: a rate cue beside the current value, and a normal range drawn
behind the trend.

## Sources

Read in full or in the cited section:

- GNOME System Monitor, `src/load-graph.cpp`: https://gitlab.gnome.org/GNOME/gnome-system-monitor
- KDE KQuickCharts, `src/LineChart.cpp`: https://github.com/KDE/kquickcharts
- Mission Center: https://gitlab.com/mission-center-devs/mission-center
- Stats, `Kit/plugins/Charts.swift`: https://github.com/exelban/stats
- btop: https://github.com/aristocratos/btop
- bottom: https://github.com/ClementTsang/bottom
- uPlot, `src/paths/linear.js`: https://github.com/leeoniya/uPlot
- Grafana query options: https://grafana.com/docs/grafana/latest/panels-visualizations/query-transform-data/
- Datadog rollup: https://docs.datadoghq.com/dashboards/functions/rollup/
- Datadog smoothing: https://docs.datadoghq.com/dashboards/functions/smoothing/
- Datadog granularity guide: https://docs.datadoghq.com/metrics/guide/what-is-the-granularity-of-my-graphs-am-i-seeing-raw-data-or-aggregates-on-my-graph/
- Datadog algorithms, anomalies: https://docs.datadoghq.com/dashboards/functions/algorithms/
- Datadog timeshift: https://docs.datadoghq.com/dashboards/functions/timeshift/
- Datadog arithmetic, cumulative sum: https://docs.datadoghq.com/dashboards/functions/arithmetic/
- Datadog, why zooming out smooths a graph: https://docs.datadoghq.com/metrics/guide/why-does-zooming-out-a-timeframe-also-smooth-out-my-graphs/
- Splunk rollups: https://help.splunk.com/en/splunk-observability-cloud/create-dashboards-and-charts/create-charts/data-resolution-and-rollups-in-charts
- Sysdig data aggregation: https://docs.sysdig.com/en/sysdig-monitor/data-aggregation/
- CloudWatch statistics: https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/Statistics-definitions.html
- metrictank consolidation: https://github.com/grafana/metrictank/blob/master/docs/consolidation.md
- Netflix Atlas consolidation: https://netflix.github.io/atlas-docs/concepts/consolidation
- Schwartz, "Why Percentiles Don't Work the Way You Think": https://www.solarwinds.com/blog/why-percentiles-dont-work-the-way-you-think
- Netdata queries: https://learn.netdata.cloud/docs/developer-and-contributor-corner/rest-api/queries
- Prometheus UI, `web/ui/mantine-ui/src/state/queryPageSlice.ts`: https://github.com/prometheus/prometheus
- FAA AC 25-11B: https://www.faa.gov/documentlibrary/media/advisory_circular/ac_25-11b.pdf
- Hollifield and Perez, High Performance HMI: https://www.isa.org/getmedia/06130a38-f7af-4b35-8c9c-2c34f25c1977/The-High-Performance-HMI-Overview-v2-01.pdf
- Philips IntelliVue MP5 manual, a third-party copy: http://www.frankshospitalworkshop.com/equipment/documents/ecg/user_manuals/Philips%20IntelliVue%20MP5%20Patient%20Monitor%20-%20User%20manual.pdf
- Kennedy and Merry 2011, DOI 10.1177/0310057X1103900513 (abstract)
- Anders et al. 2012, https://pmc.ncbi.nlm.nih.gov/articles/PMC3414670/ (abstract)
- Google SRE book: https://sre.google/sre-book/monitoring-distributed-systems/ (read as quotes and summaries)
- Brendan Gregg: https://www.brendangregg.com/HeatMaps/utilization.html, https://www.brendangregg.com/usemethod.html
- Vicente and Rasmussen 1992: https://backend.orbit.dtu.dk/ws/files/158017888/SMC.PDF
- Albers, Correll, Gleicher 2014: https://pmc.ncbi.nlm.nih.gov/articles/PMC4204486/
- Correll, Albers, Franconeri and Gleicher 2012: https://graphics.cs.wisc.edu/Papers/2012/CAFG12/
  (abstract)
- Rong and Bailis 2017: https://www.vldb.org/pvldb/vol10/p1358-rong.pdf
- Rosen and Quadri, LineSmooth: https://arxiv.org/abs/2007.13882
- Van Der Donckt et al.: https://arxiv.org/abs/2304.00900
- Moritz et al.: https://arxiv.org/abs/2308.03903
- Scargle, Norris, Jackson and Chiang 2013, Bayesian Blocks: https://arxiv.org/abs/1207.5578
- Proma, Quadri and Rosen: https://arxiv.org/abs/2510.11912
- Proma, Correll, Quadri, Rosen: https://arxiv.org/abs/2510.11927
- Proma and Rosen: https://arxiv.org/abs/2605.16661
- Wong and Elmqvist, EventLines: https://arxiv.org/abs/2507.17320
- Isenberg et al. 2011: https://petra.isenberg.cc/publications/papers/Isenberg_2011_ASO.pdf
- Cited by title, full text read: Jugel et al., "M4: A Visualization-Oriented Time Series Data
  Aggregation", VLDB 2014; Javed, McDonnel and Elmqvist, "Graphical Perception of Multiple Time
  Series", TVCG 2010; Heer, Kong and Agrawala, "Sizing the Horizon", CHI 2009; Heer and Agrawala,
  "Multi-Scale Banking to 45°", TVCG 2006; Talbot, Gerth and Hanrahan, "An Empirical Model of
  Slope Ratio Comparisons", TVCG 2012; Heer and Robertson, "Animated Transitions in Statistical
  Data Graphics", TVCG 2007; Robertson et al., "Effectiveness of Animation in Trend
  Visualization", TVCG 2008; Simons and Rensink, "Change blindness: past, present, and future",
  Trends in Cognitive Sciences 9(1), 2005; Krstajic, Bertini and Keim, "CloudLines", TVCG 2011.
- Healey, "Perception in Visualization", NC State web survey, read through a page summary.

Known only secondhand or not read: ISA-101, EEMUA 201 and the ASM Consortium guidelines (paid or
member-only); Endsley's own papers (her principles through
https://pmc.ncbi.nlm.nih.gov/articles/PMC7287818/); the Garmin G1000 trend vector, through a
third-party guide; Steinarsson's LTTB thesis; Healey and Enns' TVCG paper; Fuchs et al. CHI 2013;
Cleveland's books; the closed-source Windows Task Manager, Activity Monitor and iStat Menus, known
through documentation, guides, developer posts and screenshots; TMOG, known through its binary and
screenshots.
