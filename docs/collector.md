# How the collector works

The collector is the recording process. It reads available system and process counters on a
one-second schedule, without root, and records each tick into the recording's files, which the
desktop app reads to draw every page. This page describes how the collector's parts fit together,
what happens in one tick, and why each part is built the way it is. The format of the files it
writes, how it seals, builds and deletes them, and how the app runs it are in
[recording-format.md](recording-format.md). The measurements behind the choices are in
[recording-research.md](recording-research.md), and this page names the section each number comes
from. [Terms](#terms) explains the macOS calls and the parts of the recording that the page names.
How to build and run the collector is in the [contributor guide](../CONTRIBUTING.md#collector).

## The parts

```mermaid
flowchart TB
  subgraph macos["macOS, read without root"]
    procs["Processes<br/>proc_pid_rusage, proc_pidinfo"]
    events["Process events<br/>kqueue on every pid"]
    hw["Hardware<br/>IOReport, SMC, IOKit"]
    coal["Resource coalitions<br/>energy, disk, GPU"]
  end

  subgraph collector["collector process"]
    follow["Discovery thread<br/>while opening, waiting, reading sensors and writing"]
    wait["Wait<br/>kevent until the deadline"]
    read["Read every source<br/>into buffers sized at startup"]
    append["Append<br/>the tick's second to the open file"]
    wait --> read --> append
    seal["Seal thread<br/>once a minute"]
    reports["Bounded diagnostic queue"] --> output["Diagnostic writer thread"]
    append -.-> reports
  end

  procs --> read
  hw --> read
  coal --> read
  events --> follow
  follow -->|shared tracker| read
  events -->|at the deadline and during the PID sweep| read

  append --> open[("Open files")]
  open --> seal
  seal --> minutes[("Minute files")]
  seal -->|starts one per build| builder["recording_build"]
  builder --> periods[("Hour and day files")]
  append -->|the processes read, where the app asks| worker["History worker<br/>recording_build"]
  worker -->|where the user turned one on| private[("Histories of open files and sockets")]
  app["Desktop app"] -->|starts, stops at quit| collector
  collector -->|state changes, tick progress and cleanup results| app
  open --> app
  minutes --> app
  periods --> app
  private --> app
```

The app starts the collector as `collector --files PATH --until-input-ends` and reads what it
writes ([architecture.md](architecture.md#processes-and-data-flow)). One process records a
recording at a time, through the recording's lock.

One acquisition thread asks the kernel for readings and appends each tick's second to the open
file. A seal thread passes once a minute: it turns the open files into minute files, starts
`recording_build` as a process of its own to build the hour file of each ended hour and the day
file of each ended day, and removes up to 4,096 expired files per pass. The reader applies
the cutoff even while a large cleanup continues. The app reports failures and outstanding
work from the [latest pass](recording-format.md#retention). A separate diagnostic thread
writes reports from a bounded queue, so a blocked destination cannot stop acquisition.
Another [watches for the moment](../collector/src/smc/renewal.rs) at which the SMC renews the Mac's
power, for about a second as the run starts, after a sleep and every ten minutes.
Where the app asks, one more thread reads the standard input the app holds
open and stops the run when it ends. Two marker children bracket a run. Their PIDs
give an estimate of starts after subtracting the PIDs already live at the first scan.
The report separates starts kept in samples, starts dropped from full samples and
the unexplained difference. The markers include time before tracking starts and
after it stops, so the difference alone cannot establish how many starts went unseen.
If the markers fail, wrap visibly or leave too few PIDs for the observed forks or
starts, the report keeps the sample counts and omits the estimate.

The recorder saves the tracker's first PID listing before any rescan can replace it.
A [discovery thread](../collector/src/collector/follower.rs) starts before the hardware
sources open and keeps listening through recording recovery and the first tick. Before
the thread starts, the recorder [registers a control pipe](../collector/src/tracker/discovery_wait.rs)
on the tracker's kqueue. A byte on the pipe asks discovery to yield the queue to
acquisition. Closing the pipe stops discovery. In either case discovery first
handles any process notices returned with the pipe event. A process that ran
before its parent was watched can still go unseen.

## One tick

```mermaid
sequenceDiagram
  participant K as kernel
  participant C as acquisition thread
  participant D as discovery thread
  participant F as open file
  participant S as seal thread

  Note over C: asleep in kevent
  K-->>D: a process forked
  D->>K: look for new pids, watch them
  D->>K: read the processes that started lately, sooner than the tick
  K-->>D: a process exited
  D->>K: read final usage if the event fits
  K-->>C: timer: the tick's deadline
  C->>D: request the process queue
  C->>K: check for a pending batch and release the queue
  par Reads of the whole Mac
    C->>K: read battery, disks, system readings
    C->>K: read machine, interfaces, IOReport
  and Process discovery
    D->>K: handle ready batches
  end
  C->>K: reconcile the PID listing
  loop up to 32 processes at a time
    C->>K: read usage and identity
    C->>K: take one pending event batch without waiting
  end
  Note over C,D: drain events and counts for this tick
  par Finish this tick
    C->>K: read the coalitions, then the SMC
    C->>F: fill the tick's second and append it
  and Start the next tick
    D->>K: handle ready batches
  end
  Note over S: once a minute, seal the open files
```

Ordinary recording and the private `--trial-events` run both give acquisition
a separate timer so discovery can use the tracker throughout the wait.

The trial writes process events in pages of up to 4,096. The writer stores each
process identity beside its event, so it can leave building a process table to
the reader. It stores program names once per page and writes events in order. Each
run of up to 512 events gives its first event number and starts with a fresh base
for the PID, unique ID and start time. The writer stores changes in those fields
and keeps the PID version, program reference and exit evidence with the event.
The incident reader reconstructs the identities and checks every event number
against the published sweep. Ordinary sample files reject these runs.

The writer syncs each page in a private directory. Once the event count matches
the sweep, it syncs the directory and renames it to publish the sweep. If a page
write or sync fails before publication, the next startup discards the pending pages.

Each tick has an absolute deadline on `mach_continuous_time`, a second after the one before.
That clock keeps counting while the Mac sleeps, so a sleep shows up as slipped ticks rather than as
a pause in the clock. The first tick falls due as the run starts. The ticks after it
[move](../collector/src/files_run/alignment.rs), by a tenth of a second each at most, until they
fall due just after the SMC renews the Mac's power, whose readings each cover the second before
([recording-format.md](recording-format.md#device-and-sensor-evidence)). Of the two ways there
they take the one that leaves no wall second without a tick. The collector registers the deadline as
a kqueue timer and sleeps in `kevent` until it fires. The acquisition thread uses no CPU
while asleep. The diagnostic writer may still be delivering a report.

When the deadline fires, the collector takes the tick's clocks and reads, in this order: the
battery, which it refreshes only once every 60 seconds; the disks; the system readings, such as the
load average, open files, thermal pressure, GPU driver statistics and each core's clocks; the
machine's counters; the network interfaces; and IOReport's frequency states and the GPU's energy.
Then it lists every pid and reconciles that listing with the tracker before reading the processes in
PID order. Otherwise a listing taken before a fork could undo a later discovery and cause a second
start for the same process on the next tick. The collector drains the tick's events. It names a
program for each coalition none of whose processes gave the tick a reading, so that the coalition's
totals count for that program's App ([recording-format.md](recording-format.md), What one second
holds), and reads the totals of the resource coalitions with a process macOS refused it. It then
takes what `top` has printed of the memory of the processes macOS refused. The collector reads the
pipe without waiting. It uses a listing only after all the rows named in its header arrive, and only
for processes whose creation and executable version still match the sweep before the listing. An
incomplete listing expires after ten seconds. A missed sweep before a later listing, for example
across sleep, discards the listing and clears the old footprints.

Where no `nettop` runs yet, it starts one here, so that its reports come at the same place of every
tick to come.

It reads the SMC's temperatures, fans and power after that. The SMC takes about 52 ms to answer, and
none of its readings is a counter, so reading it late harms none of them. A rate divides a
counter's change by the time between two ticks' clocks, so a counter read late holds work of the
next second, and its rate reads too high in this one and too low in the next. With the SMC read
before the processes, a program using one core read 1.35 cores and then 0.64 wherever the SMC
stalled for 350 ms, and with it read last it read 1.00 in both.

While the SMC answers, `nettop` prints what every process received and sent in the second. The
collector takes that last. Where it has not come yet, as on a Mac whose SMC answers sooner, the tick
waits for it until 80 ms after the events were drained, and then until the program printed nothing
for a millisecond, so that a report counts whole. It counts only where one report came since the
tick before, near this one and about a second after the last
([recording-format.md](recording-format.md#external-traffic)).

Every reading of the tick carries the same tick number and the clocks taken at its start, so
readings of one second join on equality.

A fork notice identifies the parent. The recorder has to find the child before it
disappears. While acquisition reads sensors, reads coalitions or appends a second,
the discovery thread takes up to 64 kernel notices directly from the process
queue. It locks the tracker only after the wait returns, so the writer can
still look up program names during the wait.

Acquisition holds the queue and tracker while reconciling and sweeping the
PID list. During the sweep it handles one pending batch after each
group of up to 32 processes. Both threads use the same event limit, watches, program
dictionary and scratch space for notices. Events and counts move to the tick
together. A notice handled after that drain goes to the next tick. The CPU report
includes both threads' charges at each end of its interval. That keeps discovery
work during the first append in warmup even when its events reach tick two.

A short job can still escape between observations, including during a single batch
or group. The [discovery trials](process-discovery.md) distinguish these misses from
full event lists.

The recorder marks the last PID and the number of events already held after each
group, before the next poll. When a process changes programs or a PID is reused,
those marks tell the recorder which name it read last. The sweep keeps the name it
actually saw. A later notice can supply the name for an exit on the next tick.
If a PID disappears from a listing and returns, the tracker checks its kernel
unique ID before counting another start. It can match either the verified watch
or a replacement already seen while the previous owner's exit was still queued.
The tracker installs the replacement's watch once the earlier watch ends.

The collector reads the accelerator's `PerformanceStatistics` dictionary once per
tick. The GPU page shows device, renderer and tiler utilization together. Their
work can overlap and the driver does not say how long it sampled. Keep each
percentage separate from Busy, which Flightdeck computes from IOReport state
times. Hold a second to inspect [driver memory, scene and recovery readings](recording-format.md#gpu-driver-readings).

New process and App GPU readings are unavailable. The GPU driver's client counters name
only a PID, which cannot establish the owning process after PID reuse. The collector
therefore skips this acquisition. Machine GPU activity, energy and memory, and resource
coalition readings remain available.

It then fills the tick into a second, storing each counter as its change since the tick before
in the same run, and appends the second to the open file
([recording-format.md](recording-format.md), What one second holds and The open file). A full disk
pauses appending, and the collector tells the app, rather than ending the run. The seal thread
works apart from the ticks, so a seal or a build never delays one.

If a wait runs past additional deadlines, a regular observation takes the tick number of
the most recent deadline already reached. The missed ticks leave a gap before it, so its App
rates are unavailable and a valid consecutive successor can recover rates. The clocks still
record when acquisition started. The first tick of a run is due as its schedule starts, since a
window that opens waits for it. It warms the collector up, and the run's report leaves it out.

If acquisition runs past later deadlines, the observation keeps its starting tick number
and clocks; the next tick is the first deadline still ahead after the work finishes. Both
kinds of skipped ticks count as slips and have no readings. The collector takes one
observation per acquisition and does not fill gaps with catch-up readings.

For example, if tick 10 was recorded and the next wait ends just after deadline 20, the next
second carries tick 20. Ticks 11 through 19 have no readings. Its gauges are still usable,
but App rates are unavailable across that gap. A valid tick 21 can recover rates using the
actual elapsed acquisition time since tick 20.

When a sample skips one or more ticks, even during warm-up, the collector sends one
`collector: missed deadline` line to the best-effort diagnostic queue. It names the requested
tick, the tick recorded and the next tick due. `missed_before` counts deadlines skipped while
waiting and `missed_after` counts those skipped during the work. A late start that still leaves
time to finish before the next deadline produces no line.

`late_ns` measures how late the work started. With a separate sample timer, `timer_late_ns`
measures lateness when the wait returned and `poll_wait_ns` measures the time spent taking
the tracker just afterwards. `active_ns` measures elapsed time from choosing the tick through
the end of the work. Compare it with `cpu_ns` on the sampling thread to spot time off CPU.

The six parts of `active_ns` are reading, preparation, filling the second, reporting before
the write, appending and work after the append. Some fields detail time already counted.
`read_ns` includes the process sweep, event drain, coalitions and SMC sensors. The first
three include `tracker_wait_ns`. When the independent event journal runs, `after_append_ns`
includes `submit_ns`, the handoff to its writer. An unused timer or submission reads `none`.
If the thread clock fails, `cpu_ns` reads `unavailable`.

Each second holds what the recording process itself spent since the tick before: its CPU time
and its memory footprint, copied from its own process row, which the graphs "Flightdeck
recorder" and "Flightdeck recorder's memory" draw. When a run ends, the collector writes to its
standard error what it cost and counted over its ticks past the first, broken down by source,
with appending each second and the seal thread's passes among them
(`collector/src/run_report.rs`).

## Following processes between ticks

Most processes that start and exit on a Mac live for milliseconds. In one measured minute,
2,007 of the 2,016 processes that started and exited lived under a second, with a median of
6 ms (Process starts and exits without root). A read once a second sees almost none of them.

The collector places a kqueue watch (`EVFILT_PROC` with `NOTE_FORK`, `NOTE_EXEC` and
`NOTE_EXIT`) on every process. macOS allows that without root, on other users' processes
too. The kernel no longer names the child of a fork (`NOTE_TRACK` is unsupported), so a fork
only says that some parent forked. The collector answers it by walking the pids past the
newest it knows, reading which process holds each, and watching each new one; where the
walk accounts for fewer pids than the forks since it last looked, it lists every pid, compares
the list with the one it knows and watches each new pid
([recording-research.md](recording-research.md#how-the-collector-finds-new-processes)). An exec
or an exit starts no look.

When a batch calls for a search, the tracker checks PIDs before reading programs
or final usage for older notices. It still reports those execs and exits before the
new starts. Only an exit matching the current watch can mark its owner as exited.
An unreaped owner can still appear in a listing, so the tracker checks for a live
replacement before reporting another start at that PID. If the child disappears
after discovery, its start can survive without an identity. If it disappears before
discovery, the parent notice alone cannot supply its PID.

Each listing reuses the PID buffer allocated at startup. The native call fills its spare
capacity, and the collector exposes only the returned, count-checked and PID-validated
prefix. It does not clear the unused suffix before another scan.

When a process exits, its final usage stays readable until its parent reaps it, so the
collector reads it on an admitted exit event. A process a rescan finds already gone is read
then if the event fits and its usage is still readable. In five-minute research runs the
collector read the final usage of 82 to 84% of the processes that exited (Process starts and
exits without root). That final usage, and the first reading of a process still running at the
next tick, count from zero where the process started after the tick before, so a build's
short compilers reach their App's rates
([recording-format.md](recording-format.md), What one second holds).

A compiler's parent reaps it at once, and its last second can hold several seconds of CPU time. So
the discovery thread also reads the processes it saw start, on beats 25 ms apart. It reads each on
the beat after it found it, and on every beat again while the process works, which is where it used
an eighth of a core or more since it was last read. While the process rests the time between two
readings doubles, and it is never less than a fiftieth of the process's age. Once it would reach a
second the ticks alone read the process. An exit whose final usage or creation is gone takes the
last of these readings for all but its memory, which the process no longer holds. It claims no
lifetime total unless that reading came after the exit. An `exec` drops the reading before it, since
that one is of another program, and the process is read again as one just found. More than 16
processes read so at once are each read less often, so that a beat reads 16 on average at most, and
past 512 the ticks alone read the next one found
([recording-research.md](recording-research.md#what-a-process-used-that-its-parent-reaped)).

A tick holds at most 20,736 process events (`EVENTS_PER_TICK_MAX` in
`collector/src/tracker.rs`), the most a second of the recording holds. A tick drops the events
past that bound and counts them by kind, so a reader knows what is missing. One admission point
checks capacity before optional start and exit payload acquisition and dictionary insertion.
Rejected events still update watch lifecycle and loss accounting. The next sweep lists the
processes whose starts a tick dropped, and learns their coalitions there. The first rate of such a
coalition comes one second later than it would have.

Admitted start events and the scheduled identity sweep read executable paths with
`proc_pidpath`. Verified paths enter the run's program dictionary, which numbers each program for
the open file's program table (`collector/src/files.rs`). A rejected start event does not consume
a dictionary entry. An App, as the glossary defines it, comes from the outermost `.app` bundle in
that path.

The sweep reads the path of a process in two ticks and then keeps its program for as long as the
process keeps its unique ID and PID version, which another program or another process changes
(`collector/src/programs/sweep.rs`). The second read is there because a path read in the middle of
an exec can be that of the program before. The sweep reads each path again once in sixty ticks, so
an App moved while it runs goes by its new path within a minute. The App a program counts for
decides the tick (`collector/src/programs/turn.rs`). The paths of one App are read in one tick, so a
moved App changes its path for all its processes at once. A process it starts between the move and
that tick has the new path from its start and counts for a second App until then. The Apps spread
over the sixty ticks, so no tick pays for all of them. A process the last sweep named costs one
read of its identity, taken after its usage, where the unique ID and PID version still match. macOS
gives no path once the program's file is deleted, as an update of a running App can do, so a process
whose path was read twice keeps its program then.

The writer borrows each name only while reading its length or encoding it in memory.
File creation, compression and disk writes leave discovery free to use the dictionary.
When a new file opens, reclaim keeps both the names in use and those interned since
the last reclaim. That includes names discovered after the drain.

## Diagnostics cannot hold up recording

The collector installs a process-local diagnostic service at startup. If its writer cannot
start, reporting is disabled without preventing recording.
Each producer formats into fixed storage and attempts to submit a complete group using
nonwaiting locks. Four queue slots each hold up to 8 KiB. A full queue, two producers
submitting at once, a diagnostic reported before an earlier one is submitted, or an
oversized group drops that diagnostic group and increments a reason-specific counter; it
does not wait or end collection. The writer parks when there is no work and owns the
potentially blocking writes to duplicated stdout and stderr descriptors.

A failed destination is disabled. Loss summaries go to an available destination when
delivery can proceed. If the writer itself blocks, diagnostic delivery can stop while
recording continues. When the run ends the collector allows up to 100 ms for final diagnostics
and then exits without waiting indefinitely for the writer. Diagnostic delivery is therefore
best-effort; recorded readings go to the recording's files, not this queue.

The lines that tell the app the recording's state go to a pipe the collector never waits on: a
line the pipe has no room for is dropped and reported, and the recording goes on
([recording-format.md](recording-format.md), How the app runs the recording process).

## Stopping and failing

Ctrl-C and SIGTERM ask the run to stop, and so does the end of a `--seconds` run, or, given
`--until-input-ends`, the end of the standard input, which the app holds open and never writes,
so the kernel ends the run however the app ends. If a signal interrupts the wait with process
events already in hand, the collector finishes that tick at its original deadline. This can
add the rest of a second to Quit. The tick records the events with the identities captured
when the collector saw them, even for a process that has since exited. An interrupted wait
with no events can end at once. A stop during a read lets that tick finish. If Quit
arrives during an append, the recorder joins the listener before checking for events
already admitted for the next tick. Those events get one last scheduled tick.
With `--seconds`, the first tick at or past the limit joins the listener before
its drain. The final append cannot add another tick.

After the last tick the seal thread makes one more pass, which seals the run's last file. The
collector then writes its report and exits. The first stop request sets an alarm of 150 seconds
(`STOP_LIMIT_SECONDS` in `collector/src/recording/mod.rs`), whose default action ends the
process, so a collector stuck in a tick lets go of its recording. The app's quit waits 5 s
for the exit before it kills the process group. A seal cut short is finished by the next start's
recovery, and a build cut short is built again then.

A recording deleted, moved to the Trash or made again while it records ends the run, since
nothing it records would reach the app that reads the recording's path. The acquisition thread
looks once a tick. A seal thread that ends, by an error or a panic, ends the acquisition too,
since the collector would otherwise append with no seal, build or retention behind it. A builder
of another build than the running collector, which a bundle replaced while the collector ran,
ends the run, and the app starts the collector again from the bundle as it is.

An optional source can fail while the rest of the tick continues. Check each value and
its [recorded evidence](recording-format.md#device-and-sensor-evidence) before using it.
An interface scan, disk scan or battery refresh can fail independently. The collector
checks for the battery again after 60 seconds of continuous time, including sleep.

The SMC reader reads every four-byte float key beginning with `T` once each tick. On an
M5 Pro the reader takes about 5.5 ms of CPU a second for 268 keys, of which reading the
103 outside the chip each second rather than every ten costs 1.4. A failed key
leaves other temperatures, fan slots and power readings intact. Every 60 ticks the reader
retries a lost connection or incomplete discovery.

Individual temperatures go into the tick last, so a full tick can truncate their list
without displacing other measurements.

The GPU statistics reader and thermal pressure listener also wait 60 ticks between attempts
to reconnect. A native call that never returns can still block collection.

IOReport learns channel names, drivers, units and ordered states when it subscribes.
When the provider changes the order of its channels, the collector matches each to its
original slot. A missing or mismatched channel loses its baseline. Its next good sample
starts a new interval while other channels continue. A failed sample of the whole
subscription breaks all its intervals. A missing subscription, a new provider or a
changed clock table needs a recorder restart to learn the new layout.

A failed read of the machine, the processes or the coalitions ends the run,
as does a metering failure or a failed assertion, since the release build aborts on a panic.
The collector tells the app why it stops in its last line, and the app starts it again after a
wait that grows with each exit in a row ([recording-format.md](recording-format.md), How the app
runs the recording process). Each start recovers what the run before it left unsealed.

## Why it is built this way

Each choice below names what was weighed against it and what decided it, or says that it is
still open.

**Read the kernel directly, and start a program only for what the kernel refuses.** Every reading
but two comes from a system call or a framework call in the collector's own process. A monitor that
runs `ps` or `nettop` each sample pays for a new process, its startup and text parsing on every read, and
`nettop` alone takes about 30 ms of CPU a run, and 5 seconds unless `-n` turns off its lookup of
address names. The research found that reading the kernel is the cost and moving the data is nearly
free (Reading the kernel is what costs CPU, not moving the data). The first reading is the memory of
the processes of other users, which
macOS gives to root alone and totals for no coalition. Without it, `fseventsd` held 47 GB on a Mac
of 48 while Flightdeck named no program that did. A helper installed as root would read it for
less, but it needs an administrator's password and leaves a part of Flightdeck running as root.
`/usr/bin/top` already runs as root for any user. Starting it for each listing took 0.35 s of CPU
per minute on an M5 Pro with some 700 processes (2026-12-29). The collector now starts one
child for the whole run, so a run pays for one startup. Top sleeps 62 seconds after it prints, two
more than the minute the recorder's CPU is limited over, so no minute pays for two listings of one
child. A minute may pay for the end of a child that failed and the start of the next. The collector
counts each wait from the listing before it, and the drift never adds up. At shutdown the collector
stops the child and waits briefly for its CPU total. If that total is missing, it cannot report the
listing cost or subtract it to find the builder cost. A child whose collector was killed ends
within about a minute, when it prints a listing nobody can read.

The second is what each process receives and sends, which one `nettop` reports every second of the
run. Running on, it costs 2.6 to 4.5 ms of CPU a second rather than the 30 ms of a fresh one, and it
ends at its next report once the collector is gone
([recording-research.md](recording-research.md#what-every-process-sends-and-receives), with the
other ways weighed). It is started anew where its reports come elsewhere in the second, as after the
recorder moved its ticks, and where it has grown past 32 MiB, since it keeps some of every process
that used the network. It rests for 60 ticks after a failure and where it took more than 2% of a
core over ten. The collector otherwise starts
only the builder of hour and day files, from the seal thread, and the marker children at a run's
start and end.

**Sleep until a deadline or an event, and never poll.** Waiting in `kevent` on a timer and the
process watches means the collector runs only when there is work. Following processes this way
measured 31 to 139 µs of CPU a fork (Reading the kernel is what costs CPU), and it sees
processes that live a few milliseconds, which a poll of the process table once a second misses.
Looking for new pids on every fork, rather than at the collector's own pace, is an exception
that [coding-style.md](coding-style.md) records, taken because it misses the fewest processes.

**Absolute deadlines at the default quality of service.** A loop that sleeps a second after
each pass drifts: a probe built that way drifted 9 seconds over 300. Deadlines counted from the
start keep one tick number per second, which is what lets readings join. At the default QoS
class ticks started 3.9 ms late on average, and at utility or background 45 to 61 ms late for
the same CPU, so the lower classes save nothing (What is read, and how often).

**Counters make once a second enough.** CPU time, energy, disk bytes, wakeups and page-ins are
counters since a process started, so reading them once a second keeps every total and loses only
the shape inside the second. Gauges such as resident memory lose a peak between reads, which is
the known limit of this rate. Reading everything at 100 ms was estimated at 28 to 48% of a core,
so a faster mode would have to narrow to one process tree (Counters make slower reads lossless
in total, and Reading the kernel is what costs CPU).

**Coalitions catch some of what the process reads miss.** A resource coalition's CPU time, energy,
disk bytes and GPU time include tasks that have exited, and every coalition answers without root,
root's included. So the cost of a short process, or of one that refuses to be read, lands in its
coalition's totals. The Apps count those totals only where no process of the coalition gave a
reading, since they do not say which share a read process already counted, so what a short process
of a readable App used can still show in no App. The collector therefore reads a coalition only
while macOS refuses it one of the coalition's processes. A coalition whose processes are all gone
before a rescan is never read, and 8 to 74% of the GPU's active time was charged to no coalition
(Coalitions keep what polling misses). The call has no SDK header and its struct layout comes from
XNU's source, so a macOS update can break it.

**Buffers sized at startup, no allocation of its own per tick.** Every buffer the collector owns
is sized at startup from the machine's limits (`kern.maxproc` for the pid list, the core count,
the tracker's event bound) and the format's bounds, and a tick fills them without growing them,
which assertions check. That bounds collector-owned storage and removes buffer growth from the
sampling path ([recording-format.md](recording-format.md), What the recording process
allocates). Several macOS calls allocate memory of their own on each read:
`IOReportCreateSamples`, `host_processor_info`, and the IOKit property reads behind the disks,
the battery and the GPU statistics. No call found gives the IOReport and CPU readings without
root in memory the caller owns (Reading the kernel is what costs CPU), and the IOKit reads have
not been searched for one.

**One process writes the recording's files.** The collector appends each second to a file it
owns and seals each minute itself, so no second process, no shared memory and no handoff stand
between a reading and the disk. The format, its bounds and the reasons for each choice are in
[recording-format.md](recording-format.md). Hour and day builds run in `recording_build`, a
process of its own, since a build's memory grows with the Apps a period names, and in its own
process its pages go back to macOS when it exits and a build that crashes on a damaged input
costs that build alone ([recording-format.md](recording-format.md), What the recording process
allocates).

**Rust.** The user ruled to stay in Rust (Decisions). The comparison behind that ruling found
performance does not decide it: the same sweep of every process and coalition in Zig used 18 µs
a second less user time, while its total CPU varied more between runs of one language than
between the two, since over 90% of it was system time (Rust against Zig).

**Assertions stay on in production.** The release profile keeps overflow checks and aborts on a
panic, following [coding-style.md](coding-style.md). A collector that finds its own state
wrong stops instead of recording wrong readings, and the next start recovers what it left
unsealed.

## Cost and budget

The [recording CPU budget](implementation-plan.md#recording-cpu) requires less than 5% of one core
at full speed in every rolling 60 awake seconds, including windows that overlap a burst. It counts
cycles, since the time the same work takes depends on the clock macOS picks. Count the recorder and
its helpers together, including startup and shutdown. Check each burst separately against the limit
for its event count, including dropped events. Report the first full minute after the burst
separately. The builder rests to keep to 0.2% of a core at full speed, so an hour or day file
adds about 120 ms at full speed to a minute
([recording-format.md](recording-format.md#building-one)). The controlled R7 preflight has separate
limits at rest and at 1,000 forks a second. Each process's peak physical footprint in
normal use must stay within 64 MiB. The [memory
limits](implementation-plan.md#recorder-and-builder-memory) cover capacity, damaged history and the
return to normal use in the same process. The run's report gives the collector's own CPU over the
reported ticks. It reports builder CPU separately. Neither figure establishes compliance with the
rolling limits. Source meters measure thread CPU. Measure elapsed driver-call latency separately.
Older dated research describes older workloads and builds, including builds without today's source
and identity reads. Diagnostic loss can make those reports incomplete.

The budget governs release checks. The recorder does not throttle sampling to meet it.
Rescan-policy changes still need collector
completeness and cost benchmarks. Whole-system power, wakeups, long-run memory and application
latency also need separate measurements.

In the research's runs, IOReport was the most expensive source read every tick, then the sweep of
every process and the coalitions, and in the busier run process tracking cost more than those
three together. Tracking dominates in a burst of forks. A generator aiming at 1,600 forks a second
fell behind and forked in bursts of up to 2,932 a second, and took the collector to 9.9% of a core
over that minute. A minute holding a 30-second burst of 1,744 forks a second cost 4.87 to 8.1%,
and a look delayed by 5 ms brought the same minute to 2.7 to 2.8% at the price of missing more of
the short processes (Decisions). `burst_minute` repeats that minute against a collector
([recording inspection tools](../CONTRIBUTING.md#recording-inspection-tools)).

The costs of appending, sealing, building and deleting, measured on this Mac, are in
[recording-format.md](recording-format.md) under Sealing, Building one and Reading costs.

## What started a process

A process counts for the App that started it, however many programs lie between them, so a compiler
a shell in an editor ran counts for the editor. macOS puts an App and everything it starts in one
resource coalition, so the collector names the program of a coalition's founding process, its oldest
one, as what started each process of it (`collector/src/coalitions/programs.rs`). *Measured* on
2026-12-29 on this Mac, that named the same App as macOS's own record of who answers for a process
in 520 of 522 processes.

- The founder keeps its place after it exits, since what it started keeps running. Its name so
  outlives the reclaim of the program dictionary.
- launchd starts most programs through `xpcproxy`, which execs them, so an exec of the founder names
  it again.
- A program launchd started on its own, such as a daemon, founds a coalition, so it counts for
  itself.
- A tick that reads no path of the founder names nobody, and the next tick asks again. A founder
  that exits before its path is read, or after an exec nothing read the new program of, keeps its
  place without a name, so what it started counts for nobody rather than for itself.
- A run that starts after the founder exited takes the oldest process left, and keeps it, so a
  server that outlived its editor counts for itself once the collector restarts. macOS gives no
  sign of it, since the kernel names launchd as the parent of a process whose parent is gone.
- The totals macOS gives of a coalition whose processes it refuses count for the oldest process
  left, as what started them too, though the founder may be gone.

The parent a process names would not do. A process whose parent exits gets launchd for a parent, and
a server left running by a shell that ended would so count for nobody.

## Limits

Ordinary recordings omit open files, socket details and most events.
The [collector](recording-research.md#c5-process-network-bytes) reads TCP and UDP
counters just after taking the tick's timestamps. It joins them to process rows after
the sweep. The report charges both steps to `process network` and encoding to appending
and sealing. A failed query clears the baseline and closes the subscription. The
collector subscribes again at the next tick, or after 60 ticks where a query failed in the minute
before, so one second with more closed sockets than macOS holds for a reader costs that second and
the next. The rest of the recording continues.

Without root, about a third of processes, those of other users such as `launchd` and
`WindowServer`, refuse `proc_pid_rusage`. Their starts and exits still arrive through kqueue
and their CPU time, energy, disk bytes and wakeups through coalition totals, which count for the
App of the coalition's oldest process. Their memory comes from `top`, about once a minute and
rounded down as `top` prints it. Nothing gives their threads or page-ins, so those Apps have none.
One coalition holds the kernel's own process and `launchd`, so `kernel_task` counts both.

The retention period is one day unless set otherwise, in Settings or, for a collector run
without the app, in `period` inside the recording, a file holding a whole number of seconds from
60 up. A reading stops showing as soon as it passes the period. Its file is deleted at the next
seal after that, at most 4,096 files a seal, so a much shorter period takes a while to free the
disk ([recording-format.md](recording-format.md), Retention). A disk with no room for a second
pauses appending, which leaves a gap. A process stuck in a read keeps the files it has open until
it exits, which macOS gives no other process a way to end.

## Terms

The [glossary](../GLOSSARY.md) defines the words of the domain this page uses, such as tick,
missed tick, recording, resource coalition and SMC. The words below name the machinery: the
macOS calls the collector makes and the parts of the recording. Where a section above says more,
the entry points to it.

### Reading macOS

**libproc.** macOS's calls that ask about one process by its pid. `proc_listallpids` lists
every pid, `proc_pid_rusage` gives a process's usage so far, `proc_pidinfo` gives its counts of
threads, faults, system calls and context switches and the coalitions it belongs to, and
`proc_pidpath` gives the path of its executable. They need no root for the user's own
processes. The usage and the counts are refused for the processes of other users, about a third
of all processes.

**`proc_pid_rusage`.** The collector asks for its sixth version (`RUSAGE_INFO_V6`), which gives
a process's CPU time and the part of it spent on the Mac's fastest cores, energy, instructions
and cycles, disk bytes read and written, wakeups, page-ins, resident memory and memory
footprint, the figure Activity Monitor shows as a process's memory. All but the two memory
readings are counters since the process started. It and `proc_pidinfo` together cost about 4 to
12 µs a process. A process with no thread running, whose CPU time, resident memory, faults, system
calls and context switches all stand where the last sweep read them, keeps the usage of that sweep
(`collector/src/processes.rs`), since 83 to 85% of processes stand still from one second to the
next and this call is the larger part of a sweep. Of 24,651 such readings on the M5 Pro, no counter
had moved and the memory footprint had in three, so every tenth sweep reads each process whole and a
footprint is at most ten sweeps old.

**Process identity.** macOS reuses pids. The collector reads the kernel's process unique ID and
PID version around usage and executable-path acquisition, and each file's process table keeps
them for every process it names (`collector/src/identity.rs`;
[recording-format.md](recording-format.md), Identity, written once a file). The unique ID
distinguishes process creations; the PID version also detects an exec, during acquisition or
since the last tick. The program dictionary binds the verified executable to that observation.
Refused or changed identity is explicit and is never replaced by a PID-only guess.

**sysctl.** macOS's named values about the system, such as `hw.memsize`, `vm.swapusage`,
`kern.memorystatus_vm_pressure_level` and `kern.maxproc`, which the collector reads for the
machine's memory, swap, memory pressure and the most processes it must make room for.

**kqueue and `kevent`.** A kqueue is a queue in the kernel to which a program adds the things
it wants to hear about. `kevent` adds them, sleeps until one fires, and returns what fired. The
collector adds a watch on each pid for fork, exec and exit (`EVFILT_PROC`) and a timer for the
next tick's deadline (`EVFILT_TIMER`), so one call waits on all of them. Following processes
between ticks says how a fork is answered.

**Reaping.** A process that exits stays in the process table, as a zombie, until its parent
collects its exit status with `wait`. Until then its final usage can still be read.

**The tick's clocks.** Each tick takes three clocks at its start. Wall time is the calendar
time the user sees. Continuous time, `mach_continuous_time`, counts on while the Mac sleeps,
and the tick deadlines and the kqueue timer count on it (`NOTE_MACH_CONTINUOUS_TIME`), so a
change to the wall clock moves no deadline. Awake time, `mach_absolute_time`, stops while the
Mac sleeps, and is the clock of process start times.

**Quality of service class.** The label a thread gives macOS for how urgent its work is, from
user-interactive down to background. The lower the class, the later the research saw the
collector's timer fire, which is why the collector runs at the default class (Why it is built
this way).

**IOReport.** A private Apple framework, with no public header, that gives counters the
kernel's drivers keep. The collector reads three groups of its channels: the time each CPU core
spent in each performance state, the same for the GPU, and from the Energy Model group only the
GPU's energy. Since each channel is a counter, the difference between two reads is what the
second between them spent. Every read allocates inside the framework. The machine's power comes
from the SMC instead.

**IOKit.** Apple's framework for drivers and devices. Its registry holds a node for each
device, whose properties the collector reads for the disks, the battery, the GPU and the cores'
clocks, and it is how the collector reaches the SMC.

### The recording

[recording-format.md](recording-format.md) defines each part under Terms: the open file, the
minute, hour and day files, the run, the part, the level and the retained stamp.

**Program dictionary.** The run's numbering of the programs its processes run, each an
executable name and the path of its outermost `.app` bundle, which the collector reclaims at
each new open file, since a file's program table starts empty (`collector/src/files.rs`).

**Told line.** One line the collector writes to its standard output at each change of the
recording's state, or, for an app that asks, at each second for its progress and its readings,
which the app reads (`collector/src/files/told.rs`).

## Where the code is

- `collector/src/main.rs`: the process's start, its options and its exit status.
- `collector/src/files_run.rs`: the run: the acquisition loop, the seal thread and the report.
- `collector/src/schedule.rs`: the deadline of each tick.
- `collector/src/files_run/alignment.rs` and `smc/renewal.rs`: where in the second the ticks fall
  due.
- `collector/src/collector.rs`: the order of a tick's reads, the sources and their fixed
  capacities.
- `collector/src/tracker.rs`: the kqueue watches, rescans and exit reads.
- `collector/src/processes.rs`, `coalitions.rs`, `ioreport.rs`, `smc.rs`, `machine.rs`,
  `interfaces.rs`, `battery.rs`, `disks.rs`, `system.rs`: one source each.
- `collector/src/coalitions/programs.rs`: the program whose App a coalition's totals count for, and
  the program that started each process.
- `collector/src/footprints.rs` and `footprints/`: the memory of the processes macOS refuses, from
  `top`'s listing.
- `collector/src/external_traffic.rs` and `external_traffic/`: what every process received and sent
  on any interface but loopback, from `nettop`'s reports.
- `collector/src/child_program.rs`: a program the collector runs beside its ticks and reads without
  waiting.
- `collector/src/programs/`: the executable path of each process.
- `collector/src/identity.rs`: the identity of a process and the program it runs.
- `collector/src/files.rs` and `files/fill.rs`: the run's program dictionary and the filling of
  each tick's second.
- `collector/src/between.rs` and `between/`: the readings the desktop app takes between two ticks,
  in its own process ([architecture.md](architecture.md#between-two-seconds)).
- `collector/src/files/told.rs`: the lines that tell the app the recording's state and the
  readings of each second.
- `collector/src/stop.rs`: the stop request and its deadline.
- `collector/src/run_report.rs` and `cost.rs`: the run's report and the per-source cost meter
  behind it.
- `collector/src/diagnostics.rs` and `diagnostics/`: bounded report admission and output.
- `collector/src/recording/`: the build fingerprint, child processes, clocks and boot identity.
- `collector/src/bin/recording_build.rs`: the builder of hour and day files.
- `recording_files/src/lifecycle.rs`: the recording's lock, appending, sealing, recovery and
  builds.
- `recording_files/src/retention.rs`: the retention clock and period.
- `desktop/src/recording_process.rs`: how the app starts, restarts and stops the collector.
