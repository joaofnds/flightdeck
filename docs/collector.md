# How the collector works

The collector is the recording process. It reads available system and process counters on a
one-second schedule, without root, and records each tick into the recording's files, which the
desktop app reads to draw every page. This page describes how the collector's parts fit together,
what happens in one tick, and why each part is built the way it is. The format of the files it
writes, how it seals, builds and deletes them, and how the app runs it are in
[recording-format.md](recording-format.md). The measurements behind the choices are in
[recording-research.md](recording-research.md), and this page names the section each number comes
from. [Terms](#terms) explains the macOS calls and the parts of the recording that the page names.
How to build and run the collector is in the [README](../README.md#collector).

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
  events --> wait
  events --> read

  append --> open[("Open files")]
  open --> seal
  seal --> minutes[("Minute files")]
  seal -->|starts one per build| builder["recording_build"]
  builder --> periods[("Hour and day files")]
  app["Desktop app"] -->|starts, stops at quit| collector
  collector -->|state changes, tick progress and cleanup results| app
  open --> app
  minutes --> app
  periods --> app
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
Where the app asks, one more thread reads the standard input the app holds
open and stops the run when it ends. Marker children at the start and end of a run supply the
pids that bound the count of processes it missed.

At startup the recorder saves the tracker's first PID listing before any rescan can
replace it. While the acquisition thread opens the hardware sources, a temporary
thread follows forks, execs and exits on the same kqueue the recorder will use for
the rest of the run. It borrows the tracker and the recording's program dictionary
until the two threads join. The first tick includes those events. The temporary
thread checks for completion between waits with 5 ms deadlines and stops after at
most 2,000 waits. Processing the last batch of events can take the join past its
deadline. The initial scan itself and the remaining work to open the recording can
still miss short jobs.

## One tick

```mermaid
sequenceDiagram
  participant K as kernel
  participant C as collector
  participant F as open file
  participant S as seal thread

  Note over C: asleep in kevent
  K-->>C: a process forked
  C->>K: look for new pids, watch them
  K-->>C: a process exited
  C->>K: read final usage if the event fits
  Note over C: asleep in kevent
  K-->>C: timer: the tick's deadline
  C->>K: read battery, disks, system readings
  C->>K: read machine, interfaces, IOReport, SMC
  C->>K: reconcile the PID listing
  loop up to 32 processes at a time
    C->>K: read usage and identity
    C->>K: take one pending event batch without waiting
  end
  C->>K: read the coalitions
  C->>F: fill the tick's second and append it
  Note over S: once a minute, seal the open files
```

Each tick has an absolute deadline, a whole number of seconds after the run started, on
`mach_continuous_time`. That clock keeps counting while the Mac sleeps, so a sleep shows up
as slipped ticks rather than as a pause in the clock. The collector registers the deadline as
a kqueue timer and sleeps in `kevent` until it fires. The acquisition thread uses no CPU
while asleep; the diagnostic writer may still be delivering a report. The
same kqueue carries a watch on every process, so a fork, an exec or an exit wakes it early to
handle that event, and it goes back to sleep until the deadline.

When the deadline fires, the collector takes the tick's clocks and reads, in this order: the
battery, which it refreshes only once every 60 seconds; the disks; the system readings, such
as the load average, open files, thermal pressure, GPU memory and each core's clocks;
the machine's counters; the network interfaces; IOReport's frequency
states and the GPU's energy; and the SMC's temperatures and fans. Then it lists every pid
and reconciles that listing with the tracker before reading the processes in PID order.
Otherwise a listing taken before a fork could undo a later discovery and cause a second
start for the same process on the next tick. The collector drains the tick's events and
reads the resource coalitions those processes belong to. Every reading of the tick carries
the same tick number and the clocks taken at its start, so readings of one second join on
equality.

Between source reads and after each group of up to 32 processes the recorder takes
one batch of up to 64 kernel notices without waiting. Each batch follows the same
rules as a wake between ticks, including the limit on retained events. The tracker
uses separate scratch space so these reads cannot add rows or diagnostics to the
scheduled process sweep. A job that finishes and is reaped entirely inside one call
or during the final writes may still go unseen. The [discovery trials](process-discovery.md)
measure these gaps separately from loss due to a full event list.

The recorder marks the last PID and the number of events already held after each
group, before the next poll. When a process changes programs or a PID is reused,
those marks tell the recorder which name it read last. The sweep keeps the name it
actually saw. A later notice can supply the name for an exit on the next tick.
If a PID disappears from a listing and returns, the tracker checks its kernel
unique ID before counting another start. It can match either the verified watch
or a replacement already seen while the previous owner's exit was still queued.
The tracker installs the replacement's watch once the earlier watch ends.

When the event list fills, a dropped start can belong to a process born after the
scheduled listing. The recorder takes a fresh listing for coalition recovery in
that case, leaving the sweep's PID order intact.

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
record when acquisition started. The first tick of a run warms the collector up, and the run's
report leaves it out.

If acquisition runs past later deadlines, the observation keeps its starting tick number
and clocks; the next tick is the first deadline still ahead after the work finishes. Both
kinds of skipped ticks count as slips and have no readings. The collector takes one
observation per acquisition and does not fill gaps with catch-up readings.

For example, if tick 10 was recorded and the next wait ends just after deadline 20, the next
second carries tick 20. Ticks 11 through 19 have no readings. Its gauges are still usable,
but App rates are unavailable across that gap. A valid tick 21 can recover rates using the
actual elapsed acquisition time since tick 20.

Each second holds what the recording process itself spent since the tick before: its CPU time
and its memory footprint, copied from its own process row, which the Self-monitoring page draws.
When a run ends, the collector writes to its standard error what it cost and counted over its
ticks past the first, broken down by source, with appending each second and the seal thread's
passes among them (`collector/src/run_report.rs`).

## Following processes between ticks

Most processes that start and exit on a Mac live for milliseconds. In one measured minute,
2,007 of the 2,016 processes that started and exited lived under a second, with a median of
6 ms (Process starts and exits without root). A read once a second sees almost none of them.

The collector places a kqueue watch (`EVFILT_PROC` with `NOTE_FORK`, `NOTE_EXEC` and
`NOTE_EXIT`) on every process. macOS allows that without root, on other users' processes
too. The kernel no longer names the child of a fork (`NOTE_TRACK` is unsupported), so a fork
only says that some parent forked. The collector answers it by walking the pids past the
newest it knows, asking each whether a process holds it, and watching each new one; where the
walk accounts for fewer pids than the forks since it last looked, it lists every pid, compares
the list with the one it knows and watches each new pid
([recording-research.md](recording-research.md#how-the-collector-finds-new-processes)). An exec
or an exit starts no look.

Each listing reuses the PID buffer allocated at startup. The native call fills its spare
capacity, and the collector exposes only the returned, count-checked and PID-validated
prefix. It does not clear the unused suffix before another scan.

When a process exits, its final usage stays readable until its parent reaps it, so the
collector reads it on an admitted exit event. A process a rescan finds already gone is read
then if the event fits and its usage is still readable. In five-minute research runs the
collector read the final usage of 82 to 84% of the processes that exited (Process starts and
exits without root).

A tick holds at most 16,384 process events (`EVENTS_PER_TICK_MAX` in
`collector/src/tracker.rs`), the most a second of the recording holds. A tick drops the events
past that bound and counts them by kind, so a reader knows what is missing. One admission point
checks capacity before optional start and exit payload acquisition and dictionary insertion.
Rejected events still update watch lifecycle and loss accounting. After a tick that
dropped a start, the collector reads the coalition of every listed process, not only the new
ones, so it still learns the coalitions of the processes whose starts it dropped.

Admitted start events and the scheduled identity sweep read executable paths with
`proc_pidpath`. Verified paths enter the run's program dictionary, which numbers each program for
the open file's program table (`collector/src/files.rs`). A rejected start event does not consume
a dictionary entry. An App, as the glossary defines it, comes from the outermost `.app` bundle in
that path.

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
with no events can end at once. A stop during a read lets that tick finish.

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

The SMC reader checks the temperature candidates every tick, polling for process events
between batches of 16 keys. A failed key leaves other temperatures, fan slots and power
readings intact. Every 60 ticks it retries a lost connection or incomplete discovery.
The GPU memory reader and thermal pressure listener also wait 60 ticks between attempts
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

### The recording an older version kept

Earlier releases recorded into `flightdeck.recording`. A default launch asks that recorder
to stop through its control file. After a successful stop request, the app allows up to
ten seconds for the old writer to finish saving. It releases any locks it acquired before
waiting and retries only when an old role lock is busy. It must hold the registration,
recorder, collector, persister and files writer locks together and verify the identity,
retention preference and idle controls before the new collector can start.
If the wait expires, quit the older app, let it finish saving and retry. An unreadable
preference, a change to the recording or its period, or a replaced lock stops the
handoff. Keep a private backup if the error persists. Explicit `--files` launches
skip this handoff.

An explicit period in `recording` wins. Otherwise the app imports `retention/period` from
the older recording, using its one-day default when absent. Import requires the destination
writer lock. The app syncs and reopens the setting before starting collection. It saves
the first files clock before any append can leave an open part. During handoff, an
existing day directory or an open part without a clock, or a damaged clock, stops
startup so a wall correction cannot age existing history. The files writer applies
the period on its own clock. Settings saves and the decision to retire the older
directory share a lock on the files directory.

The background check reads Settings once a minute and verifies legacy history at most
hourly unless the period shortens. It checks each writer 3 or 4 window against the order
link, boot offset and saved clock. The newest verified reading must exceed the period
plus 60 seconds of reader grace. Within a boot only continuous time advances age. After
a restart of the Mac, elapsed wall time is capped at current uptime because the legacy
clock's wall time has no checksum. This can delay removal.

On clean shutdown, 0.3.54 can leave a final recovery record even when it has no
events left to save. For writer 4, the app checks that this record ends the last
verified window of the same run and boot with no extra events or losses. The metadata,
the retention index entry and the seal named by the run and boot must all link to
the same file. Its index time can delay removal. It cannot establish age by itself.
The check indexes at most 4,096 final records and preserves the whole recording if
it finds more.

Writer 3 recovery records, incomplete publications, unverified recovery data and a
missing clock all keep the recording. A surviving shared-memory ring also keeps it.
The app never unlinks rings by name. A failed check logs the reason and stops cleanup
until the next launch. Leave recovery files in place. See
[Inspect an older recording](legacy-inspection.md) for private viewing.

Only an expired tree can receive a retirement receipt in the files directory. It records
the recording identity and both roots’ devices, inodes and creation times, plus 20 bytes per entry for
the inode, birth time and path checksum, up to 1,048,576 entries. The app syncs the receipt
before renaming the directory to `flightdeck.retiring.<identity>` without overwriting.
A restart checks the receipt and reacquires both protocols' locks. While the directory
still has its original identity file, it must pass the age and idle checks again.
Renaming that file to `retiring.identity` and syncing the directory commits retirement.
A partial cleanup may retain only entries from the receipt, apart from empty locks.
The app removes the receipt after syncing removal of the directory. It leaves an
unidentified `flightdeck.deleting` sibling untouched.

## Why it is built this way

Each choice below names what was weighed against it and what decided it, or says that it is
still open.

**Read the kernel directly, and start no program while collecting.** Every reading comes from
a system call or a framework call in the collector's own process. A monitor that runs `ps` or
`nettop` each sample pays for a new process, its startup and text parsing on every read, and
`nettop` alone takes about 30 ms of CPU and 5 seconds a run. The research found that reading
the kernel is the cost and moving the data is nearly free (Reading the kernel is what costs
CPU, not moving the data). The collector starts only the builder of hour and day files, from
the seal thread, and the marker children at a run's start and end, never one a tick.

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

**Coalitions catch some of what the process reads miss.** A resource coalition's CPU time,
energy, disk bytes and GPU time include tasks that have exited, and every coalition answers
without root, root's included. So the cost of a short process, or of one that refuses to be read,
lands in its coalition's totals, provided the collector learned that coalition from a process it
listed or saw start. A coalition whose processes are all gone before a rescan is never read, a
coalition with no process left is dropped, and 8 to 74% of the GPU's active time was charged to
no coalition (Coalitions keep what polling misses). The call has no SDK header and its struct
layout comes from XNU's source, so a macOS update can break it.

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

The recorder and its helpers together get at most 5% of one core over any five awake minutes
and 6% over any awake minute, at rest and at 1,000 forks a second. The
[rolling checks](implementation-plan.md#recording-cpu) include startup and shutdown.
Each process's peak physical footprint in normal use must stay within 64 MiB. The
[memory limits](implementation-plan.md#recorder-and-builder-memory) cover capacity, damaged
history and the return to normal use in the same process. The run's
report compares the collector's own CPU over the reported ticks with the sustained 5%
target (`BUDGET_SHARE_OF_A_CORE` in `collector/src/run_report.rs`). It reports builder CPU
separately. Neither figure establishes compliance with the rolling limits. Source meters
measure thread CPU. Measure elapsed driver-call latency separately. Older dated research
describes older workloads and builds, including builds without today's source and identity
reads. Diagnostic loss can make those reports incomplete.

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
([README](../README.md#recording-inspection-tools)).

The costs of appending, sealing, building and deleting, measured on this Mac, are in
[recording-format.md](recording-format.md) under Sealing, Building one and Reading costs.

## Limits

Ordinary recordings omit open files, socket details, per-process network bytes and most events.
The [network trial](recording-research.md#c5-process-network-bytes) reads TCP and UDP
counters just after taking the tick's timestamps. It joins them to process rows after
the sweep. The report charges both steps to `process network` and encoding to appending
and sealing. A failed query clears the baseline and closes the subscription. The
collector tries again after 60 ticks. The rest of the recording continues.

Without root, about a third of processes, those of other users such as `launchd` and
`WindowServer`, refuse `proc_pid_rusage`. Their starts and exits still arrive through kqueue
and part of their usage through coalition totals.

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
a process's CPU time, energy, instructions and cycles, disk bytes read and written, wakeups,
page-ins, resident memory and memory footprint, the figure Activity Monitor shows as a
process's memory. All but the two memory readings are counters since the process started. It
and `proc_pidinfo` together cost about 4 to 12 µs a process.

**Process identity.** macOS reuses pids. The collector reads the kernel's process unique ID and
PID version around usage and executable-path acquisition, and each file's process table keeps
them for every process it names (`collector/src/identity.rs`;
[recording-format.md](recording-format.md), Identity, written once a file). The unique ID
distinguishes process creations; the PID version also detects an exec during acquisition. The
program dictionary binds the verified executable to that observation. Refused or changed
identity is explicit and is never replaced by a PID-only guess.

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
recording's state, which the app reads (`collector/src/files/told.rs`).

**Control file.** `recorder.control` in the recording an older version kept, which the app maps
to ask that version's recorder to stop (`collector/src/recording/control.rs`).

## Where the code is

- `collector/src/main.rs`: the process's start, its options and its exit status.
- `collector/src/files_run.rs`: the run: the acquisition loop, the seal thread and the report.
- `collector/src/schedule.rs`: the deadline of each tick.
- `collector/src/collector.rs`: the order of a tick's reads, the sources and their fixed
  capacities.
- `collector/src/tracker.rs`: the kqueue watches, rescans and exit reads.
- `collector/src/processes.rs`, `coalitions.rs`, `ioreport.rs`, `smc.rs`, `machine.rs`,
  `interfaces.rs`, `battery.rs`, `disks.rs`, `system.rs`: one source each.
- `collector/src/programs/`: the executable path of each process.
- `collector/src/identity.rs`: the identity of a process and the program it runs.
- `collector/src/files.rs` and `files/fill.rs`: the run's program dictionary and the filling of
  each tick's second.
- `collector/src/files/told.rs`: the lines that tell the app the recording's state.
- `collector/src/stop.rs`: the stop request and its deadline.
- `collector/src/run_report.rs` and `cost.rs`: the run's report and the per-source cost meter
  behind it.
- `collector/src/diagnostics.rs` and `diagnostics/`: bounded report admission and output.
- `collector/src/recording/`: the build's fingerprint, the tick's clocks and boot, and the
  recording an older version kept: its control file and its deletion.
- `collector/src/bin/recording_build.rs`: the builder of hour and day files.
- `recording_files/src/lifecycle.rs`: the recording's lock, appending, sealing, recovery and
  builds.
- `recording_files/src/retention.rs`: the retention clock and period.
- `desktop/src/recording_process.rs`: how the app starts, restarts and stops the collector.
- `desktop/src/older_recording.rs`: the switch from the recording an older version kept.
