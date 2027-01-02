# Recording a Mac every second

Research for a Rust/GPUI app with a Rust recording core that records the whole machine once a second, keeps
the recording, and lets you go back to any second and join what every process, file
and socket was doing. Unless dated otherwise or attributed to a source, numbers below
were measured on this M5 Pro on 2026-10-12 or 2026-10-13. The evidence programs are
described at the end.

## Decisions

- The whole machine is read at most once a second. The measurements go down to
  100 ms to show the headroom, and a later mode may read one process tree at 100 ms.
- The [recording budget](implementation-plan.md#recording-cpu) for everyday use depends on
  process events per awake minute. It returns to under 5% of a core at full speed in the first
  normal minute after a burst. The controlled R7 trials retain their separate limits. Completeness
  comes first, then benchmarks that run on CI, then optimizing against them ("let's try
  to keep it under 5% for now and aim for completeness", 2026-10-13).
- The collector runs without root. Root is planned as an option the user turns on in
  the app, after the readings that need no root ("every single possible visibility point
  that we can make on the computer", 2026-10-19).
- The recording keeps its readings for a retention period the user sets in minutes,
  hours or days, one day by default ("we should definitely have a configurable limit in
  time duration (minutes/hours/days) and default to maybe 1 day", 2026-10-19). At the
  1.10 GB a day the recording reached on 2026-10-18, the default keeps about 1.1 GB.
- A kernel panic or a power loss may lose the minute not yet sealed.
- The collector stays in Rust ("agree, stay in rust", 2026-10-13). Measured against
  Zig, performance did not decide between the two, as Rust against Zig below shows.
- The core is everything a UI client uses, shared by the macOS client and any Windows
  or Linux client that follows. Flightdeck's own work is collecting, storing and
  retrieving metrics so a rich dashboard can be built on them. A UI client may use a UI
  toolkit such as GPUI or Skia. The core takes a dependency only for infrastructure
  that would be a large build of its own, such as persistence or communication between
  processes, and only a battle-tested, fast one. Each crate outside the workspace needs
  a recorded case that weighs how much of it Flightdeck would use, whether code written
  here matches its performance, and what that code would cost to maintain, so iceoryx2
  is weighed against a ring written here ("not just persistence, but like inter process
  communication ... we can just use a package for that is battle tested and really,
  really, really performant", "I would totally allow iceoryx2", "we need to see how much
  of it we would actually use, and if just writing a ring buffer ourselves ... we can
  achieve the same performance, and if it wouldn't be too much of a burden to
  maintain", 2026-10-13).

The original 2026-10-12/13 costs come from release builds made before 1a4b016, which turned
on overflow checks and abort on a panic. Later measurements are dated separately.
These historical results are not current-build performance guarantees; compare identical
workloads and record the build and environment for each new measurement.

Without root and once a second, the collector in Rust measured 2.29% and 1.75% of a core
and 37.5 and 21.7 mW over two five-minute runs of this Mac's use. Seven of their ten
minutes cost 1.2 to 2.2%, and the three that held a burst of forks cost 3.1 to 3.2%,
all inside the budget. That build did not yet read the GPU's I/O Registry statistics,
open files, disk, per-process network, battery or most of the SMC. Adding the ones measured
apart put it at about 2.7% and 2.2%, against the 2.0 to 2.2% estimated. IOReport costs the most of the rows
read every second, then the sweep of every process and the coalitions, and process
tracking cost more than those three together in the busier run. Over 10-second windows
the collector stayed at 1.0 to 2.6% while processes forked up to 161 times a second, as
they did in 53 of 60 windows here, and rose to 3.3 to 8.7% in bursts of 316 to 1,745.
Under one process forking at a steady rate it cost 3.0 to 4.7% a minute from 100 to
1,000 forks a second, and at 1,600 it cost 9.9% over a minute, over the budget, and
19.8% in the 10 seconds the Mac forked 2,932 times a second, mostly from rescanning the
pid list after forks. The collector rescanned after every wake that carries a fork,
because that missed the fewest processes; it now walks the pids past the newest one it knows
and rescans only where a walk falls short (How the collector finds new processes). A minute
holding a generated 30-second burst
of 1,744 forks a second cost 4.87 and 5.04% of a core, the second just over the budget,
and 8.1% in a third run where a burst of this Mac's own fell in the same
minute. Those runs used the build before the interval existed, which rescans after every
wake as an interval of zero does. Its option to
rescan at most once every 5 ms brings that minute to 2.7 to 2.8%, and a probe tracking
at the same interval missed none of 52,320 children that lived 6 ms and were reaped within
10 ms of exiting. In five minutes of this Mac's use while a test suite ran, at up to 76
forks a second over 10 seconds, the collector cost the same 2% a minute at 5 ms as when
it rescanned after every wake, and missed 1,910 of 3,077 processes against 36. The walk
keeps both: at 1,000 forks a second it took the recording process from 4.98% to 3.79% of a
core and missed 180 processes against the rescan's 176, medians of five runs each (How the
collector finds new processes). A kqueue
watch on every process sees nearly every process start and exit without root, which
polling cannot. Root would add the usage and open files of the third of processes owned
by other users, and file and socket events as they happen.

## Reading the kernel is what costs CPU, not moving the data

| Step | CPU |
|---|---|
| `proc_pid_rusage` and task info for the 665 to 699 processes readable without root, paced every 100 ms or once a second at the default quality of service | 2.8 to 8.3 ms and 2.3 to 9.3 mJ a pass, 4 to 12 µs a process, varying from run to run at either pace |
| The same calls in a tight loop, for comparison | 1.7 µs a process, which a loop that sleeps between passes does not reach |
| CPU ticks of every core, memory, network interfaces, the pid list, in C, tight loop | 3.2 µs, 0.4 µs, 25 µs, 8.8 µs |
| Usage of all 679 coalitions, in C, tight loop | 1.0 ms |
| Listing each process's open files | 1.4 ms a pass |
| Resolving the 7,462 open files to a path or socket | 8 to 20 ms a pass |
| The SMC: 268 temperature keys and 2 fans, in the Go collector | 6.0 ms CPU, 52 ms wall |
| One SMC key, paced every 100 ms | 33 µs CPU, 272 µs wall |
| IOReport: CPU and GPU frequency states and GPU energy | 5.9 ms in Go. In C, paced, 4.5 ms for the 18 cores' states, 0.5 ms for the GPU's, 0.65 ms for its energy |
| GPU from the I/O Registry, in Go | 2.2 ms |
| Watching every process's fork, exec and exit with kqueue, rescanning the pid list after each wake that carries a fork, as the collector did by default until 038f3845 | 0.13% of a core at 7 process starts a second, 0.32% at 34. In the collector, 53 to 65 µs a fork over a whole run of this Mac's use, 43 µs in a burst of 1,745 forks a second, and 139 µs and 34 µs a fork under one process forking at a steady 100 and 1,000 a second, 31 to 63 µs in the windows of a steady 1,600 |
| Running `nettop` once for per-process network bytes | about 30 ms CPU, 5 s wall, or 0.06 s wall with `-n`, which looks up no address names |
| Handing a tick of 610 records (9.8 KB) to another process through a shared-memory ring, paced at 10 ticks a second, the reader woken once a tick | 33 µs writer, 20 µs reader, 10 µJ together, per tick |
| The same through a Unix socket | 50 µs writer, 30 µs reader, 12 µJ together |
| The ring with a reader that looks at each 60 Hz screen frame instead of being woken | 14 µs writer, 52 µs reader, 13 µJ together, 7.3 reader wakeups a tick |

Reading every process once a second costs 0.3 to 0.8% of one core and 2.3 to 9.3 mW.
Where the sweep runs moves its CPU time: over the 10-second windows of the collector's
three runs, the more of a window's instructions ran on Super cores, the less CPU time
the sweep took, with correlations of −0.47 to −0.94, while its energy followed no
consistent direction. The same sweep at 100 ms costs 3 to 8%, and reading every source
above at 100 ms, open files and the SMC included, adds up to 28 to 48% of a core from
parts measured apart, so a 100 ms mode has to narrow to a process tree. At 4 to 12 µs a
process, a tree of 50 processes read every 100 ms costs 2 to 6 ms a second, 0.2 to 0.6%
of a core. The Go rows include Go's runtime: the CPU ticks cost 186 µs a read through
the Go collector and 3.2 µs in C, so those rows are upper bounds. IOReport and the SMC
are the exceptions. IOReport cost 4.8 to 9.0 ms a second in the collector in Rust,
against 5.9 ms in Go. An SMC key costs 27 to 33 µs in the collector in Rust, against
about 22 µs a key in the Go collector, so the rest of the SMC may cost 7 to 9 ms a read
in Rust rather than 6, which the 100 ms sum above uses.

A count of the malloc family's calls after startup finds 143 a tick, all inside
`IOReportCreateSamples` and the release of the samples it returns, as Evidence
describes. The count does not see memory the kernel allocates, such as the array
`host_processor_info` returns on every read of the cores' CPU ticks, which the collector
frees with `vm_deallocate`. docs/coding-style.md allows both, since no call found
gives these readings without root in memory the collector owns. Without root,
`host_processors`, which would read each processor into the caller's buffer, and
`host_get_host_priv_port` both return KERN_INVALID_ARGUMENT, and `kern.cp_times` does not
exist (probed 2026-10-14 on macOS 27.0.1). No IOReport call the collector knows takes a
sample into memory the caller passes.

The GPU's memory comes from the accelerator's `PerformanceStatistics` dictionary.
`IORegistryEntryGetProperty`, which copies a property into the caller's buffer, returned
kIOReturnBadArgument (0xe00002c2) for that dictionary and the clients' `AppUsage` arrays
when probed on 2026-10-22 on macOS 27.0.1. The collector reads the memory dictionary with
`IORegistryEntryCreateCFProperty`, whose native allocations docs/coding-style.md allows too.
Their malloc-family cost has not been measured.

Process GPU attribution is unavailable. The clients' `IOUserClientCreator` property is a
PID/name diagnostic string, not a process-creation identity. A current PID lookup cannot
prove that a retained client belongs to that process, so the collector does not read or
join client counters. A task-bound replacement, `TASK_POWER_INFO_V2`, returned zero GPU
time on this Mac while an existing client's counter advanced by 69,186,250 ns over about
three seconds, with unchanged creation identity (2026-10-27, Apple M5 Pro, macOS 27.0.1).
Apple's [ARM GPU accounting] writes coalition statistics and returns zero from
`ml_gpu_stat`; its [client cleanup] delegates to the driver. These observations establish
no trustworthy replacement yet. Machine GPU readings and historical decoding remain.

[ARM GPU accounting]: https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/osfmk/arm64/machine_routines.c#L2762
[client cleanup]: https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/iokit/Kernel/IOUserClient.cpp#L1979

Handing a tick over costs 53 to 80 µs of CPU for writer and reader together, so at
one tick a second the transport is under 0.01% of a core. The ring with a reader woken
once a tick is the cheapest. A reader paced to the screen costs more, because it wakes
seven times for each tick it finds. NATS, ZeroMQ, Kafka and Iggy are built for millions
of messages a second between machines. This workload is one tick a second on one
machine.

### Rust against Zig

A rewrite keeps the same system calls, so what a language can change is mostly user
time, the time spent in the collector's own code and the libraries it calls. Over a
minute on AC power that held 14 forks, the collector in Rust spent 0.08 s in user time
and 0.99 s in system time, 124 ms of it starting up, and 1.58% of a core after that.
User time also counts the code of IOReport and the system library, so rewriting the
collector as it reads today could save at most 1.3 ms a second, 0.13% of a core, and
only by taking its own code to zero. That historical bound left out the
open-file list, the GPU, and the persister, which sorts, encodes and compresses each
window in user space, where a language and its compiler matter most. The persister's
2026-10-15 implementation measurements appear under Persistence measurements. It leaves out
tracking in a burst of forks too, which was not measured this way.

The sweep of every process and every coalition was also written in Zig and run against
the same sweep through the collector's own Rust code, alternating, three runs of each
back to back and seven once a second. Both made the same calls, reading 469 processes
and 572 coalitions a round back to back, and 464 to 481 processes and 572 to 579
coalitions once a second. Zig's user time was lower on average at both paces, 139
against 144 µs a round back to back and 357 against 375 µs once a second, which once a
second is 18 µs, 0.002% of a core. That difference belongs to the two builds as much as
to the two languages. Zig was built as one unit with `-OReleaseFast`, which turns its
assertions off, while the Rust program called the collector crate under the default
release profile and keeps the coalitions in a `BTreeSet` where the Zig code scans an
array. System time was 91% of a round back to back and 96% once a second, and it varied
more between runs of one language than between the two. Once a second, single runs took
7,700 to 9,405 µs of CPU a round in Rust and 7,809 to 9,236 µs in Zig, and on average
Zig took 211 µs more. Those rounds averaged 8.6 to 8.8 ms, against 6.2 ms a second for
the same reads inside the collector over the minute above. The comparison sweeps
straight after a one-second sleep, where the collector sweeps after its other reads in
the same wake, which may explain the gap but was not tested. These figures compare the
two languages and do not give the sweep's cost. Only CPU time was compared, not energy,
memory or startup.

On this evidence performance does not decide between the two languages.

## Collecting once a second

### Counters make slower reads lossless in total

CPU time, energy, instructions, disk bytes, wakeups and page-ins are counters since
the process started. Reading them once a second keeps every total and loses only the
shape inside the second. Reading a slow source every 10 or 60 seconds loses nothing
more.

Gauges do not have that property. Resident memory and footprint are the value at the
moment of the read, so a peak between two reads is lost. The rusage record also keeps
each process's peak footprint since a reset, `ri_interval_max_phys_footprint`. The
call that resets it, `proc_reset_footprint_interval`, is exported by the system
library but has no header in the SDK, so a peak per second rests on a private call.

### What is read, and how often

This table records the original research build and its measurements. In particular,
“not read yet” is historical: later builds added disk, battery and system readings.
The [collector guide](collector.md#one-tick) describes current acquisition, including
the decision to leave new process GPU attribution unavailable.

| Every | What | Cost per read, measured apart | In the collector, ms of CPU a second |
|---|---|---|---|
| 1 s | CPU ticks of every core, memory and swap, network interfaces, the pid list | under 0.1 ms in a tight loop | 0.03 to 0.11 for the CPUs and memory, 0.17 to 0.62 for the interfaces, the pid list counted with the processes |
| 1 s | Every process readable without root | 2.8 to 8.3 ms CPU and 2.3 to 9.3 mJ, paced, varying from run to run | 2.5 to 5.3 |
| 1 s | Every coalition | 1.0 ms in a tight loop | 1.7 to 3.5 |
| 1 s | IOReport, GPU | 5.9 ms and 2.2 ms in Go | 4.8 to 9.0 for IOReport, the I/O Registry's GPU not read yet |
| 1 s | The open-file list of every process readable without root, resolving only descriptors that are new | 1.4 ms to list, the few changes to resolve | not read yet |
| 1 s | A few SMC keys: the SoC sensor that was hottest at startup, fans, system power | 33 µs CPU a key, paced, in C | 0.09 to 0.19 for 4 keys |
| 1 s | Bytes and operations per disk | not measured | not read yet |
| 1 s | Network bytes per process | [Reported sockets](#c5-process-network-bytes), and [every process's external traffic](#what-every-process-sends-and-receives) | 0.15 to 0.36 for the sockets, 2.6 to 4.5 in the `nettop` that reports the traffic |
| 10 s | The rest of the 268 SMC temperatures, on their own thread | 6 ms CPU and 52 ms wall in Go | not read yet |
| 60 s | Battery charge and health | not measured | not read yet |
| 60 s | Every open file and socket, resolved in full, as a keyframe | 10 to 20 ms | not read yet |
| As they happen | Process fork, exec and exit, from kqueue, walking the pids past the newest known after every wake that carries a fork and listing every pid where the walk falls short (How the collector finds new processes); the figures here are of the rescan after every such wake, or at most once every N ms with `--rescan-ms`, which the walk replaced in 038f3845 | 0.13 to 0.32% of a core, rescanning after every fork | 0.1 to 15 at 1 to 161 forks a second as this Mac forked, 22 to 74 in its bursts of 316 to 1,745 and 14 to 184 under one process forking at a steady 100 to 1,600 when it rescanned after every wake that carried a fork; with `--rescan-ms 5`, 13.6 to 14.7 over a minute holding a 30-second burst of 1,744. A probe's tracker alone, under a steady 100 to 1,600, took 13.1 to 44.1 rescanning after every wake and 12.9 to 24.8 at 5 ms |

Network interfaces have to be read with `sysctl` and `NET_RT_IFLIST2`, whose `if_data64`
counts bytes in 64 bits. The `if_data` that `getifaddrs` hands back counts them in 32
bits, which wrap every 4 GB. The original probe used `nettop` and the private
NetworkStatistics framework. Without root `nettop` reported
processes of root and four system users beside the user's own. Running `nettop` itself
costs about 30 ms of CPU a sample, and 5 seconds unless `-n` turns off its lookup of
address names. C5 reads the underlying kernel counters in the collector. On 2026-10-19
the user's account read 95 GPU clients without root with `ioreg -l -w0 -r -c
AGXAccelerator`. Each carried an `IOUserClientCreator` PID/name
and `accumulatedGPUTime` in nanoseconds. Those fields expose client counters, but do not
establish their process ownership; the attribution decision above governs collection.

Summed from parts measured apart, the collector was estimated at 20 to 22 ms a second,
2.0 to 2.2% of one core. The collector in Rust reads every row above with a cost in its
last column, rows estimated at 16 to 18 ms. In two five-minute runs it spent 22.9 and
17.5 ms a second, 2.29% and 1.75% of a core, at 37.5 and 21.7 mW, and `time` agreed
with the first at 2.33%. Processes forked 182 and 85 times a second on average, and
process tracking accounts for the difference. It cost 11.7 and 4.6 ms a second, against
1.3 to 3.2 ms estimated from 7 to 34 process starts a second. The other rows came in
under their estimate, 11.1 and 12.8 ms against 14.4. IOReport cost the most, 5.1 and
6.2 ms against 5.9, then the sweep of every process at 3.2 and 3.6 ms against 7.3, a
figure from an earlier paced probe near the top of the 2.8 to 8.3 ms measured since,
and the coalitions at about 2.4 ms in both against 1.0 in a tight loop.

At their costs measured apart, the rows not read yet add 4.4 to 4.8 ms a second for the
GPU, the open-file list, the rest of the SMC every 10 seconds and the keyframe every 60.
That puts the busier run at about 2.7% of a core over its five minutes, half a point
over the estimate, and the quieter at about 2.2%, the top of the estimate. Minute by
minute, the three minutes that held a burst would come to about 3.5 to 3.7%, inside the
budget, before disk, per-process network, battery and the persister, which that
observation did not measure. Persistence measurements below cover the current encoder.

Over 10-second windows, the 53 of 60 windows at 3 to 161 forks a second cost 1.0 to 2.6%
of a core, 1.39% and 16.5 mW on average in the quieter run and 1.57% and 28.6 mW in the
busier. The seven windows at 316 to 1,745 forks a second cost 3.3 to 8.7% and up to 117
mW, and tracking took 22 to 74 ms of each of their seconds. In the two bursts of the
quieter run, rescanning the pid list took 78% of tracking, the kevent calls and their
events 11 to 13%, and reading and watching the new and exited processes 9 to 11%. A run
without IOReport and the SMC split the same way, 0.95% on average at up to 147 forks a
second and 6.5 to 8.0% in bursts of 870 to 1,650. Ticks started 2.9 and 3.0 ms late on
average and 8 ms at most, with no slips. Every one of the seven burst windows fell in
one of the three minutes that cost 3.1 to 3.2%.

Until 038f3845 the collector rescanned once per wake that carries a fork by default, and a
wake returns up to 64 events, so forks that arrived together shared a rescan and forks spread
evenly each paid for one. Under one process forking at an even rate for a minute, each child living
6 ms, the collector counted 103 to 146 forks a second at a rate of 100, since the rest
of the Mac forks too, and cost 3.0% of a core, 2.6 to 3.2% in its windows, with
tracking at 14 to 20 ms. At 300 it cost 4.7% and at 1,000 it cost 4.4%. Between those
two, tracking rose only from 28 to 32 ms a second to 33 to 35 ms, because more forks
shared each wake, and the totals differ by where the collector ran: 65% and 100% of its
instructions on Super cores, and 16.5 and 9.7 ms for the rows read every second. At
1,600 the generator missed 96,470 of its 105,600 deadlines and caught up in bursts, so
the collector counted 1,505 to 2,932 forks a second in its windows. It cost 9.9% over
the minute, 5.7 to 7.9% in the four windows at 1,505 to 1,634 forks a second, and 13.3%
and 19.8% in the windows at 2,297 and 2,932, where tracking took 121 and 184 ms and 55%
and 26% of instructions ran on Super cores. Rescanning took 62 to 84% of tracking in
every window, 114 µs a fork at 100 a second and 21 µs at 1,000. Rescanning after every wake
keeps a minute of steady forking inside the budget up to 1,000 forks a second and puts
it over at 1,600. With the 4.4 to 4.8 ms a second of the rows not read yet, the minute
at 300 would come to about 5.2%, over the budget, and the one at 1,000 to about 4.9%.

With `--rescan-ms`, the collector of these runs rescanned at most once per interval instead.
A fork rescanned at once when the last rescan's listing ended at least an interval ago, and
otherwise armed a timer for an interval after it, which rescanned if a fork was still
pending. The once-a-second listing counted as a rescan, though it was not itself held back,
so it could land within an interval of a rescan once a second. In a
minute of the collector holding a 30-second burst of 1,744 forks a second from two
generators, each child living 6 ms and reaped by its generator within 10 ms of exiting,
the collector cost:

| Rescan | Collector over the minute, three runs | Tracking, ms a second | Children the probe missed at the same interval, of 52,320 | Children whose final usage the probe read |
|---|---|---|---|---|
| After every wake carrying a fork | 4.87 to 5.04%, and 8.08% in a run that also held a burst of this Mac's own, 73,302 forks in the minute against 51,896 to 53,290 | 35.3 to 35.6, and 68.9 | 0 | 99.5 to 99.8% |
| At most every 5 ms | 2.74 to 2.78% | 13.6 to 14.7 | 0 | 99.7 to 99.8% |
| At most every 10 ms | 2.47 to 2.63% | 10.3 to 11.5 | 2,205 to 2,473 | 95.2 to 95.7% |
| At most every 20 ms | 2.16 to 2.31% | 7.8 to 8.8 | 20,485 to 21,118 | 59.5 to 60.7% |
| At most every 50 ms | 1.69 to 2.06% | 5.4 to 5.9 | 39,180 to 39,554 | 24.2 to 25.0% |

The probe ran at the interval of its row, 0 for the first, which rescans whenever a fork
is pending, and it ran beside the collector, costing 5.2 to 9.2% of a core in the first
row and 2.7 to 2.9% at 5 ms, so contention may have raised the first row's cost. A child stays listed from its fork until its generator reaps it, 6 to 16 ms,
so the misses rise sharply once the interval passes that span, since a child that exits
and is reaped between two rescans is never listed. A process that lives under 5 ms and
is reaped at once, as many of this Mac's own are, can still be missed at 5 ms, and these
runs cannot show how often. All four intervals kept the minute at 2.8% or less,
and no interval between 0 and 5 ms was tried. With the 4.4 to 4.8 ms a second of the
rows not read yet, such a minute would come to about 3.3% at 5 ms, inside the budget at
every interval tried, and to about 5.3 to 5.5% rescanning after every wake, over it.

Under one process forking steadily for 30 seconds, each child living 6 ms, the probe's
tracker cost, rescanning after every wake against at most every 5 ms, with the final
usage read for 99.5 to 99.9% of children in every row:

| Forks a second | Tracking, ms a second | Rescanning, ms a second | Children missed |
|---|---|---|---|
| 100 | 13.1 against 12.9 | 10.1 against 9.8 | none of 3,000 either way |
| 300 | 27.9 against 24.8 | 20.0 against 16.3 | none of 9,000 |
| 1,000 | 30.2 against 15.9 | 19.3 against 4.5 | none of 30,000 |
| 1,600, from two generators | 44.1 against 23.3 | 27.2 against 6.1 | none of 48,000 |

At 100 a second forks come 10 ms apart, so nearly every one still rescans at once, and
the interval saves little until forks come closer together than 5 ms. The rest of
tracking, the kevent calls, the reads and the watches, grows with the forks and is not
throttled: at 1,600 it came to 17.2 ms a second. No collector ran at a steady rate at 5 ms.
With the other rows at the 13.1 to 13.8 ms a second they took in the 5 ms burst minutes,
the probe's tracking would put the collector at about 3.8% at a steady 300 and 3.7% at
1,600, against about 4.1 to 4.2% and 5.7 to 5.8% rescanning after every wake, all of
it inference. The collector itself cost 9.9% at 1,600 rescanning after every wake, but in
that run the generator caught up in bursts of up to 2,932 forks a second.

This Mac's own processes can be missed far more often than the generator's children.
Two collectors ran side by side for five minutes, one rescanning after every wake that
carried a fork and one at most every 5 ms, while a test suite ran and the Mac forked at
up to 76 a second over 10 seconds. Both cost 1.95 to 2.05% a minute, 2.00 and 2.01% over
the run, so the interval saved no CPU there. Against the pid sequence the first missed
36 of 3,078 processes started and the one at 5 ms missed 1,910 of 3,077. In five minutes of
quieter use at 5 ms, at up to 7 forks a second over 10 seconds, the collector cost 1.81
to 1.91% a minute and missed 144 of 708. The likely reason, not yet measured, is
that many of these processes exit and are reaped within a few milliseconds, so they are
gone before a rescan held back for 5 ms lists them, while the generator's stayed listed
for 6 to 16 ms. At 5 ms, with two of the 30-second bursts of 1,744 forks a second added to five
minutes of use, the collector cost 1.92 to 2.82% a minute. Rescanning after every wake,
in five minutes of quiet use at up to 13 forks a second over 10 seconds, the collector
cost 1.31 to 1.72% a minute and missed none of 888 processes, and in the next five
minutes, while a test suite built and ran, at up to 54 forks a second, 1.60 to 1.77% a
minute and 46 of 2,616, or 1.8%. In the five minutes after that, 10 seconds of this
Mac's own use held 4,904 forks, 490 a second with 190 execs, from no generator and from a
source not identified. That window cost 3.68% of a core and tracking 20.2 ms a second,
its minute 1.98%, and the run's minutes 1.77 to 1.98%. It missed 175 of 5,887
processes, or 3.0%.

Ticks have to be scheduled on absolute deadlines from the monotonic clock. The
sampler used here slept one second after each pass and drifted 9 seconds over 300,
so 10 of its intervals were two seconds long. A shared tick number is what lets every
reading of the same second join on equality. At the default quality of service, paced
ticks started 3.9 ms late on average and 5.1 ms at most. At utility and background they
started 45 to 61 ms late on average across runs, with the same CPU per tick, so the
lower classes save nothing measured here.

### Coalitions keep what polling misses

macOS puts every process in a resource coalition, roughly one per app or launchd job:
998 processes in 679 coalitions here. `coalition_info_resource_usage` reads a
coalition's CPU time, wakeups, disk bytes, GPU time and energy, and every one of the
679 answered without root, including the coalitions of root's processes. Its counters
include tasks that have exited: this session's own coalition reports 259,887 tasks
started and 259,860 exited. A child that burned 2 seconds of CPU and was reaped still
counted in its coalition's CPU time afterwards. So the cost of short-lived processes
lands in their coalition's totals, and so does the usage of processes the collector
cannot read without root.

A coalition counts tasks, which is not the same as processes: in one minute the
coalitions counted 2,670 tasks started while 2,025 pids were handed out. The CPU time
counts mach ticks, 24 million a second here, not nanoseconds: two seconds of CPU in
one process moved its coalition's count by 59 million. Energy counts nanojoules, since a
process's coalition gained 1.01 to 1.15 times the energy the process itself reported
over two runs. GPU time counts nanoseconds. Summed over every coalition it came to 0.26
to 0.92 of the GPU's active time in IOReport, and read as mach ticks the same sum would
be 11 to 38 times that active time. The rest of the GPU's active time, 8 to 74%, was
charged to no coalition the probe read.

The collector learns a coalition only from a process a walk or a listing finds, so a
coalition whose every process is gone before then is never read. In two minutes in which
launchd forked 20 times, the lookup succeeded for all 47 new processes, and each of the
3 new coalitions among them stayed readable for at least a second after its process
exited. How often the collector misses a coalition over a longer run is not measured.

The function is exported by the kernel library but has no header in the SDK. The
struct layout comes from XNU's open source and can change with any macOS update. How
closely coalitions match the outermost `.app` bundle is not checked, so their totals
are not yet known to be per-app totals.

### Process starts and exits without root

Polling once a second misses nearly every process. In a minute with 2,016 processes
that started and exited, 2,007 lived under a second, with a median of 6 ms and 90% under
53 ms.

A kqueue watch (`EVFILT_PROC` with `NOTE_FORK`, `NOTE_EXEC` and `NOTE_EXIT`) can be
placed on every process without root, root's included: 3,037 watches in one minute and
none refused, and the collector placed about 8,700 in five minutes with none refused,
finding the other 16,947 of its 25,647 new processes already exited. The kernel no
longer names the child on a fork (`sys/event.h` says `NOTE_TRACK` has been unsupported
since 10.5), so after a fork the collector looks for the new processes, once per wake that
carries a fork, and watches whatever is new: it rescanned the pid list until 2026-12-03, and
now walks the pids past the newest one it knows (How the collector finds new processes).
Two runs of a lab probe that rescanned after every fork found 835 of 845 and 2,024 of 2,025
new pids, each in the rescan right after its parent's fork, and a poll once a second found
none the rescans had missed. `posix_spawn` reports a fork to the watch on its parent the
same as `fork` does, so a look after the fork finds processes started either way.

An exited process's final usage stays readable until its parent reaps it. Reading it
on the exit event succeeded for 87% and 65% of exits in those two runs (730 of 835,
1,316 of 2,017), and for 60% in a five-minute run of the collector (5,238 of 8,688),
where the parent had reaped 38% before the read. That run's rescans found 66% of new
processes already exited, too late to watch, and the collector read 96% of those when
it found them (16,283 of 16,947). Over every exit, seen on its event or found already
exited, the collector read the final usage of 82 to 84% in three five-minute runs. The
rest still count in their coalition's totals, provided the collector learned that
coalition.

### What a process used that its parent reaped

The exits the collector cannot read are few, and in a compile they held much of the CPU time,
since a compiler works on several cores to its end and its parent reaps it within microseconds. On
an M5 Pro with macOS 27.3, on 2026-12-30, a compile of three crates was recorded for 36 seconds
beside a probe that read every resource coalition each tick. 16 to 20% of the exits were unread,
and 8.6 to 13% of the CPU time macOS charged to the compile's coalition stood under no process,
up to six cores in one second.

| Way to name it | What it gave |
| --- | --- |
| Read exits before anything else on a wake, on a thread of the highest priority | 11.8% of the exits still unread and 9% of the CPU time still unnamed, since the parent wakes first |
| The coalition's total, less its processes | The exact amount, but in almost every such second several programs of the coalition had ended unread |
| The parent's count of its reaped children's CPU time | About half, with the compiler and the linker it ran mixed |
| Read every process each 120, 60, 25 or 12 ms and keep the last reading | 15.5, 18.2, 20.3 and 21.46 of the 21.49 s |

The collector does the last for the processes that started lately and work, at 25 ms. Two collectors
then recorded one compile side by side, one of them without these readings. It left 22.7% of the
coalition's CPU time under no process, and the other 0.2%. The seconds in which a compiler ended
that ran before the collector started are left out, since the collector follows only the processes
it saw start. No process counted more than its own last reading showed.

A reading takes three kernel calls. During a compile it cost 3.0 µs of CPU time where 32 were taken
together, 4.5 µs where 8 were and 11 µs alone, so the processes share their beats. A beat reads at
most 16 on average, which costs under 0.3% of a core however many processes work at once. In a
compile beside other work the collector took 2.34% of a core with these readings and 2.23% without
them, and on a quiet Mac the readings took 0.02 ms of CPU a second.

### How the collector finds new processes

After a wake that carries a fork, the collector walks the pids past the newest pid it knows: it
reads the identity of the process at each pid, running or exited and not yet reaped, skips the
pids of processes it already knows, and stops after 16 pids in a row that no process holds, or
after one once the pids it accounted for up to the last new process it found are at least the
forks since it last looked. Where the pids it accounted for up to the last new
process it found are fewer than the forks since it last looked, the walk has lost its place, and
it lists every pid and compares, as it did after every such wake before 038f3845. The tick's
listing once a second stays, and moves the newest pid known to the newest new process it finds.
*Measured* on 2026-12-03 in a pre-registered experiment on a build of fb36cd1f with the three ways
side by side, five runs each, interleaved, at a load under 4 (TASK-223's evidence
`f12-rescan-experiment.md` on the board, which holds the plan as written before the runs, every
run and the deviations):

| Load | Rescan after every wake (before) | Walk of 64, no rescan | Walk of 16, rescan when short (built, with one difference below) |
|---|---|---|---|
| Rest, CPU | 2.36% | 2.28% | 2.35% |
| Rest, missed | 4.5 | 31 | 5 |
| 100 forks a second, CPU | 3.58% | 3.44% | 2.88% |
| 100 forks a second, missed | 41 | 47 | 35 |
| 1,000 forks a second, CPU | 4.98%, two of five runs over 5% | 5.62% | 3.79%, none over |
| 1,000 forks a second, scans ms a second | 17.59 | 21.94 | 4.66 |
| 1,000 forks a second, missed | 176 | 1,218 | 180 |
| 1,744 forks a second, CPU | 7.09% | 8.43% | 5.26% |
| 1,744 forks a second, missed | 301 | 2,134 | 320 |
| The collector's unit tests, CPU | 2.20% | 2.19% | 2.13% |
| The collector's unit tests, missed | 51 | 69 | 52.5 |
| Today's collector at 1,000 forks a second, CPU | 4.68% | 5.54% | 3.61% |
| Today's collector at 1,000 forks a second, missed | 203 | 221.5 | 192 |

Medians of the runs the plan kept, the recording process unless named, a minute each, 40 s at 1,744;
figures beside the installed app's collector are upper bounds. Misses are counted against the pids
handed out between a marker child before the first scan and one after the last tick. The walk of 16
stayed within the plan's bound on misses at every load, its median at most 1.1 times the rescan's
plus 10, though above the rescan's in four of the six rows, and put the recording process under 5%
of a core at 1,000 forks a second, where the rescan's median was 4.98%. A walk of 64 cost more than
a listing, 65 probes of about 0.3 µs each in the running collector against one listing of about 800
pids, and missed seven times as many: a walk alone loses its place whenever more pids than it walks
go by unseen, as before its first walk, and only the next listing finds it again, while the rescan
when short finds it at the next fork.

These figures are of the experiment's build, whose third way was the walk 038f3845 built with one
difference: the built walk does not take for a new process a pid that a process the tracker saw
exit still holds unreaped, and asks `proc_pidinfo` there, as the listing's check for a reused pid
does. The built walk was checked only against the rescan in pairs of 20-second runs during this
Mac's own forking, at a one-minute load of 3.6 to 11.8, so upper bounds outside the plan
(`f12-runs/storm/`): in the busiest pair the rescan missed 391 of 6,237 processes, 6.3%, and the
walk 155 of 2,536, 6.1%. On the build that ships the walk missed within 6 processes of the rescan
in each of eight pairs run side by side, from rest to 1,744 forks a second (The recording process
against today's collector, On the build that ships).

The stop after one pid came later. kqueue can fold two forks into one, as told below, so such a
walk can stop with a process still ahead of it, which the next fork or the next listing finds.
*Measured* on 2026-12-31 on 67302028 with walks that stop after 16, 4, 2 and one empty pids once
every fork is accounted for, side by side on the same forks. Of 7,770 children started 5 to 15 at
a time and living up to 8 ms, they left 33, 18, 23 and 15 unexplained, and of 8,754 started 2 to 6
at a time and living up to 3 ms, 4, 5, 3 and 4. At 1,000 forks a second a start cost 100,600
cycles with the walk of 16 and 87,800 with the stop after 4.

Until then the walk asked `kill(pid, 0)` whether a process held the pid, and read the identity of
the process it found afterwards. One read does both. *Measured* the same day, side by side, twice:
92,600 and 82,000 cycles a start with `kill`, 87,500 and 78,800 without it, the starts found and
those left unexplained within one of each other in 11,000.

Pids are handed out one past the last, skipping pids in use, and wrap from 99,998 to 100 (a run
of children went 99,996, 99,997, 99,998, 100, 101). kqueue folds the forks of one parent
between two reads into one event, so the forks counted are at most the pids handed out, and a
walk that accounted for fewer pids than forks is short. A zombie answers `kill` and
`proc_pid_rusage` and is listed, and answers `proc_pidinfo` with `PROC_PIDUNIQIDENTIFIERINFO`
where its argument is 1, which the walk asks for, but not with `PROC_PIDT_SHORTBSDINFO`, which
tells the walk whether a new process holds the pid of one that exited before. Costs a call at a
load of 2 to 4: `proc_listallpids` of about 800 pids 6.7 to 7.9 µs, `kill(pid, 0)` on a pid no
process holds 0.088 µs, `proc_listchildpids` 6.8 to 7.1 µs whatever the parent, since the
kernel walks every process either way, which is why listing the children of each forking parent
was not tried.

What the walk leaves open: a process whose pid is handed out while a walk passes it, and that
becomes visible only after a later pid is found, falls behind the newest pid known, and only a
listing finds it, where the rescan found it at the next fork. In the unit-test load, where many
processes fork at once, the walk's misses ranged 24 to 105 against the rescan's 36 to 113, so
four runs each cannot tell the two apart.

Why today's collector seemed to miss fewer processes than the recording process: until d7cb013b,
the recording process's report took its last marker child after the stop's seal pass, so it
counted the processes started in its own stop, 40 to 300 ms of them, as missed. With the marker
taken after the last tick, as today's collector takes it, the two missed the same: 173 to 216
against 200 to 203 at 1,000 forks a second (*measured* by switching where the marker is taken,
the same evidence). What both miss, about 3 a second at 1,000 forks a second, comes from the
13.5 ms a tick the tracker does not drain while the tick reads.

kqueue does not report file opens, file closes or socket connections. Those come from
Endpoint Security, which needs root and an entitlement Apple grants, or from
`/usr/bin/eslogger`, which needs root and Full Disk Access and whose man page says its
output is not an API.

### Open files without root

The open-file list of 325 of 1,015 processes, all of them other users', is refused
without root. For the rest, listing every process's descriptors each second costs
1.4 ms, and only the descriptors whose number or type is new need resolving. That
misses a descriptor reused for a different file: in the sample, 51 of about 950
changes reused the same number and type, and 10.7% of descriptors (pipes, kqueues and
others) carry no identity to compare. The full keyframe every 60 seconds corrects those.

A process that made no Unix system call since its last scan opened, closed and replaced
nothing, so its files need no new read. `proc_taskinfo` counts those calls. Over 45 seconds
under a compile load on the M5 Pro, none of some 141,000 file readings changed while that
count stood still, and 53% of them belonged to processes whose count did, or 67% in
ordinary use. Only 13% of the sockets did, so the recorder reads sockets at every tick.
Another process can rename a file without a call from the one that holds it open, so the
recorder reads every path again within ten seconds, and until then the list can show the
name from before.

### What root would add

Without root, 321 of 990 processes refuse `proc_pid_rusage`, `launchd` and
`WindowServer` among them, and the same third refuse their open-file list. Their
starts and exits still come through kqueue, their network bytes through
NetworkStatistics, and their usage as coalition totals. Root would read them one by
one and add Endpoint Security's file and socket events. An app installs a root launch
daemon with `SMAppService` (macOS 13). The SDK header says an app that contains a
launch daemon must be notarized, and a registered daemon can wait on the user's
approval in System Settings.

Other sources were ruled out:

- The audit trail behind `/dev/auditpipe` has been deprecated since macOS 11 and
  disabled since macOS 14, with Endpoint Security named as its replacement.
- The kernel's trace buffer, which `fs_usage` reads through the private ktrace
  framework, sees system calls and file activity as they happen but needs root and a
  private interface.
- `sysmond` runs as root and Activity Monitor reads it through `libsysmon`, which the
  SDK ships as a library with no header and no documentation.
- BSD process accounting records carry no pid and a command name cut to 10 characters
  (`sys/acct.h`), so they cannot be joined to the process table.

### C5 process network bytes

On 16 December 2026 a private recording on an M5 Pro running macOS 27.3
showed both sides of a transfer without root. Run the release collector with
`--files "$trial/files" --trial-network --seconds 306` under a fresh private
directory. Open it in the matching desktop, hold a second on Apps, then find
and open a process. The card reports bytes over the interval ending at the
selected tick. Ordinary recordings now run the same query. The first tick has
no baseline and shows dashes.

The collector subscribes to TCP and UDP using the private
[XNU statistics protocol](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/net/ntstat.h).
It queries immediately after reading the tick clocks. Waiting until after
the process sweep put one transfer in the preceding tick under load.
The [implementation](../collector/src/network/control.rs) accepts only the
observed update layouts. It clears the receive buffer after parsing. No
addresses, ports, socket names or payloads go into this reading.

For a continuing socket, subtract readings on adjacent ticks with the same
source reference, provider, socket start, PID and nonzero kernel process ID.
For a new kernel TCP or UDP socket, count its first report in full only when
the socket opened after the previous successful query finished and reported
bytes in at least one direction. This includes a socket seen only when it
closed. A first report with both counters at zero can serve as a baseline.
Only adjacent readings can establish an idle interval.
Compare the [kernel timestamps](https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/bsd/net/ntstat.c#L2509-L2512)
and query completions on the continuous clock. A userland provider's
registration time cannot establish when its counters began.

Reject stale reports, impossible times and conflicting ownership across a
query's pages. When a live update and a later closing report agree on the
socket and owner and both counters held steady or grew, use the close once.
Discard counter reversals and rows that could name two process images. If
only some sources contribute, say that some are missing. If none can, show
dashes.
A failed query, a reported loss of a final update or more than 16,384 reports
resets the baseline. The next successful query establishes a new one.
Under the pointer the card says that some web traffic can be missing, even
when all reports contributed. A socket that leaves no update or a process
that leaves no matching row can still be missed.

Only consistent TCP interface flags identify loopback or another interface.
The [kernel](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/net/ntstat.c)
can describe UDP with its last outgoing interface even when the totals include
other traffic. Keep UDP and ambiguous TCP apart as unknown, which the card adds
to the whole and never says stayed within the Mac. Other interfaces can include
tunnels. No count proves internet use, a destination or a file write.

#### Connections shorter than a second

On 17 December 2026 on the same Mac, two processes exchanged known payloads
over fresh IPv4 loopback sockets once a second for four rounds. Each round
opened and closed both TCP and UDP between adjacent ticks. Both peers checked
the bytes received. In the 12-second release trial, all eight exchanges ended
at least 644 ms before the next tick. All 12 ticks reached disk.

Holding each of the four seconds on Apps gave eight Unavailable process
cards before the change. With `--trial-network`, all eight now matched.
One process sent 4,096 B and received 1,024 B on Loopback and sent 512 B and
received 768 B on Unknown interface. The other showed the reverse each time.
With the flag off, all eight still showed Unavailable.

The query and match cost 0.28 ms of CPU per second in both short trials.
Neither slipped a tick. The two snapshots each reserve two more 64-bit
timestamps per report, adding 512 KiB at capacity across both lists. The
five-minute result below belongs to the earlier collector.

#### QUIC over loopback

A Network.framework QUIC client sent 8,192 B to a local OpenSSL server
that replied with 4,096 B. A separate subscription for the client saw
kernel UDP counters grow by 8,643 B sent and 4,350 B received during the
exchange. The held second showed those exact counts on Unknown interface,
including protocol overhead. The next second showed 64 B sent at close.
An OpenSSL client also produced kernel UDP counts.

Neither client produced a separate userland UDP or QUIC report. The
[QUIC registration path](https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/bsd/net/necp_client.c#L10946-L10999)
depends on the flow. Before including that provider, find a flow that
actually emits its counters and check for overlap with UDP. Adding both
without that check risks counting the same traffic twice.

#### Web traffic missing from the trial

On 22 December 2026 on macOS 27.3, two separate URLSession clients each
downloaded 1,099 B over HTTP/3. For the first client, `nettop` showed
10,091 B received and 5,857 B sent on QUIC. A separate query of providers
2, 3, 4, 5 and 8 saw only a kernel UDP close with both counters at zero
for each client. The held cards showed zero. An HTTP/2 control also
completed, with TCP traffic in `nettop` and no matching source in the query.
The NetworkStatistics framework gave the same omissions in separate runs.

After requiring adjacent readings for zero, a repeat HTTP/3 download
showed Unavailable. In the same tick a local UDP client sent and received
1,971 B. Its card showed both counts and then zero in the next idle second.
All ten ticks reached disk without a slip. The network query and match
used 0.15 ms of CPU per second in this short run.

Under the pointer the held card warns that some web traffic can be missing.
Where even among the reported sockets some lack comparable readings, a line
of its own says so. Without any usable count it shows dashes. Complete
totals still require both web transfers under the right process identity and
interval. Adding a process total to the socket counts could count traffic
twice.

#### What every process sends and receives

The sockets above leave out most of what a browser loads, so no graph could say which App used the
network. macOS counts all of it per process and prints it in `nettop`, which needs no root. The
collector runs one for as long as it records (`collector/src/external_traffic.rs`):

    /usr/bin/nettop -P -n -x -d -L 0 -s 1 -t external -J time,bytes_in,bytes_out

*Measured* on 2027-01-01 on a MacBook Pro Mac17,8 (M5 Pro, macOS 27.3). Its reports came within
0.2 ms of the time they carry and within 3.4 ms of the same place in every second for 40 s, the
first 9 to 13 ms after its start. It held 3.3 MB and took 2.6 to 4.5 ms of CPU a second, 0.26 to
0.45% of a core, in runs of 60 to 200 s, in which the collector's own process took 2.0 to 2.6%.
A minute file grew by 3%, from 126,349 to 130,329 bytes, beside the installed app's file of the
same minute.

What the whole recorder took on the same Mac, in cycles as shares of
[one core at full speed](implementation-plan.md#recording-cpu), with the histories of files and
sockets on. The limit is 5%:

| Beside | Collector | `nettop` | History worker | Together |
|---|---|---|---|---|
| Nothing, 60 s | 1.97% | 0.22% | 0.77% | 2.96% |
| 1,000 process starts a second, 60 s | 2.94% | 0.22% | 0.62% | 3.77% |
| 60 starts a second that each send a packet, 60 s | 1.66% | 1.12% | 0.63% | 3.41% |

The cost of `nettop` follows the processes and sockets that use the network, and not those that start.
Beside 900 senders a second it took 14% of a core. It never lets go of what it knows of a process that
ended, 355 to 740 bytes each, and grew from 3.2 to 29 MB over 36,652 of them. So the collector stops
it past 2% of a core over ten seconds and starts it anew past 32 MiB.

What it says was held against transfers of a known size, each in a process of its own:

| Transfer | Body, bytes | Recorded, bytes |
|---|---|---|
| Download over HTTP/1.1 | 5,000,000 | 5,014,281 to 5,014,342 |
| Download over HTTP/2 | 1,272,972 | 1,283,138 to 1,283,362 |
| Download over HTTP/3 | 1,272,972 | 1,328,818 to 1,328,853 |
| Upload | 3,000,000 | 3,005,930 |

The rest is the headers of packets, which QUIC has more of. Of 182 downloads over HTTP/2 that took
about 60 ms each and began at any moment of a second, 181 read at least their body, and the
collector never met the process of the other.

**When the report comes decides whether it can be believed.** With the report 0.1 s before the
tick, a download that began and ended between the two read as zero, since the second had the process
and the report did not. So the report comes after the tick has drained the exits it noticed and
before the second is written: 20 to 60 ms after the tick, where the drain was seen at 10 to 29 ms and
the end of the reads at 62 to 110 ms. A tick that ends its reads sooner waits for the report, which
comes up to 10 ms later in the second than the first one did. Where a busy Mac drains later than the report, the bytes of the
processes that exited in the second are withheld. The collector moves its ticks for up to five
seconds after its start, which leaves two to seven seconds near the start without the reading.

Other ways to the same reading, and what each gives up:

| Way | What it takes | Why it was not taken |
|---|---|---|
| The sockets macOS reports | 0.15 to 0.36 ms of CPU a second | Most of HTTP/2 and HTTP/3 is missing |
| `nettop` every 10 seconds | 0.07% of a core | No second says which App, while every other graph can |
| `nettop` only while a page shows it | Nothing while the app is closed | The recording would have gaps whenever nobody looked, which is when most questions begin |
| A helper that runs as root | An administrator's password, and a part of Flightdeck that runs as root at all times | It reads the same counters |
| A network extension | The user's approval in System Settings and an entitlement from Apple | Every connection of the Mac would pass it, and its cost is not measured |
| The NetworkStatistics framework in the collector | A private framework in the recording process | It gave the same omissions as the sockets |

`nettop` is part of macOS and not an interface Apple promises to keep. The collector refuses a
report laid out another way, says so in its diagnostics and leaves the reading unknown, so a change
in macOS costs the reading and never the recording.

#### Controlled transfer and cost

Two child processes held IPv4 loopback sockets open. Starting 250 ms into
each second, one sent 16,384 bytes over TCP and received 1,024 bytes over UDP.
The other did the reverse. Both paused every third second. The parent checked
the received bytes and logged cumulative counts and completion times. Compare
successive counts against each child's recorded interval, including zeros.

All 306 ticks reached six sealed parts without a slip. After the baseline,
610 of 610 process readings matched, including 204 measured zeros. The sender
recorded 3,325,952 bytes sent on loopback and 207,872 received on an unknown
interface. The receiver recorded the reverse. The desktop gave the same
counts for tick 163 before and after sealing. At tick 3, all 31 recorded
processes with network readings matched their desktop cards, including one
partial reading. Across all processes, 295 of 9,417 readings were partial.
The host tracker estimated 262 missed starts out of 20,258. These checks
establish replay of the captured readings. They cannot establish that every
process visible to macOS was recorded.

The collector charged 0.36 ms of CPU per second to the query and process
match over ticks 2 through 306. Total collector CPU was 2.71% of one core.
An independent meter sampled cumulative user and system time, including
reaped children, every 100 ms from startup. The first 300 seconds averaged
2.70%. The five successive minutes used 2.66%, 2.51%, 2.68%, 2.83% and
2.82%. The highest rolling minute stepped by 100 ms was 2.92%. This meets
the stricter C5 check of 5% per minute on this workload.

The earlier run with the later query saw 107,623 forks against 19,418 in the
final run. Its query and match cost 0.20 ms per second, but the collector
reached 5.10% in the fifth minute and 5.92% over a rolling minute. The final
run started after the project build finished. The two runs cannot isolate
the effect of moving the query on CPU cost.

The encoder reserves 131,072 entries of 64 bytes and 32,736 owner indices
of four bytes each at startup. A tick reserves up to 32,736 readings. These
are capacity figures. The ordinary collector now opens the statistics socket
and holds two snapshots too.
The [capacity test](../recording_files/src/minute/tests/capacity.rs) filled a
part with maximum-width byte counts, sealed it and checked every reading.
Append and seal made no allocator calls in the measured section.

For the [short comparison](phase-0.md#cost-comparison), the same workload
ran alone, then with hidden and visible Overview at 1,320 × 900 points over
15 minutes. A private launcher added only the network flag to the release
collector. Each row covers nine seconds of the ten-second workload. CPU is
percent of one core. Memory is the last sampled footprint in MiB.

| Mode | Workload CPU | Desktop CPU | Collector CPU | Desktop MiB | Collector MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Alone | 0.030 | | | | |
| Hidden | 0.029 | 0.027 | 4.959 | 76.3 | 21.0 |
| Visible | 0.020 | 1.891 | 1.697 | 227.7 | 16.3 |

Both recordings contained ten comparisons per child. The hidden run took
its first baseline after the first transfer, leaving six measured exchanges.
The visible run covered all seven. A show request timed out in a separate
run that stayed hidden. Closing and showing the next test window succeeded.
Host load varied during builds. These short samples cannot establish a
slowdown or replace the five-minute check. C4 ran in memory separately.
Combined acquisition, overnight replay and attribution to flows remain open.

## Moving the data

One writer, the collector, and several readers: the live view, the persister, and any
tool you point at it.

The writer never waits for a reader. It overwrites the oldest tick, and each slot
carries a publication number, which rises by one a slot and goes on across a restart
that finds the previous ring, beside the tick number of the collector's run. A reader copies a slot and then checks
its sequence word again, as a single-writer seqlock does, so a slot overwritten during
the copy is detected and dropped instead of read torn. A reader that falls behind knows
which publications it missed from a gap in their numbers, and tells that from a tick the
collector slipped, which is a gap in tick numbers alone. A slow or stopped reader, the viewer under a debugger or a persister waiting
on disk, cannot slow collection. This is the sampling port of the aircraft systems
below.

| Option | What it costs here |
|---|---|
| Shared-memory ring with a single writer, as in the LMAX Disruptor, Aeron and Chronicle Queue | 53 µs a tick for writer and reader together with one wake a tick, measured above. Readers map it read-only and copy each slot out, so the viewer draws live data with no request. |
| Unix socket, or ZeroMQ's `ipc` transport, which is a socket | 80 µs a tick, and each reader receives its own copy. ZeroMQ's published numbers put `ipc` far below its in-process transport. |
| NATS, JetStream, Kafka, Redpanda, Iggy | A broker process between writer and readers, two socket hops and a protocol to parse per message. They earn that cost across machines. The durable replay that JetStream and Kafka offer is what the sealed files below provide. |

Recommendation: the shared-memory ring, made with `shm_open`. The object outlives the
process that wrote it: a second process read what the first wrote after the first had
exited. A reader that opens it read-only cannot make its mapping writable, since the
kernel refused the attempt. The writer wakes readers once a tick with
`os_sync_wake_by_address_all` and the `SHARED` flag, available from macOS 14.4, because
several readers may wait.
[iceoryx2](https://github.com/eclipse-iceoryx/iceoryx2) offers the same in Rust,
publish-subscribe with events over shared memory, and lists macOS at its tier 2, "a
restricted security and safety feature set". The ring is written here instead, in
`collector/src/ring`. iceoryx2 keeps a publisher's history in the publisher's own process
(`iceoryx2/src/port/publisher.rs`), and its cleanup of stale resources removes a dead
publisher's data segment (`iceoryx2/src/service/stale_resource_cleanup.rs`), both read in
its source at commit 0763bbc and not run. Its ticks would die with the collector, which
the restart below rules out. Its cleanup of dead nodes is configuration that defaults to
on (`iceoryx2/src/config.rs`), and its blackboard pattern was not surveyed. Its latency
and CPU were not compared. TASK-18 took this choice unattended, and it waits on the user's
ruling, since the Decisions above ask for that weighing. The ring here is about 3,550
lines in `collector/src/ring`, its unit tests included, and about 1,750 lines of tests in
`collector/tests/ring.rs`.

Because the ring outlives the collector, a crash leaves its retained publications
recoverable. Each start writes a new ring and registers it with its private recording.
The registry holds at most two sources, and the persister seals recoverable older
publications before newer ones. Fully drained sources retire without an eviction;
exceeding the source bound reports that the lost extent is unknown. An unreadable
source also leaves an explicit unknown extent while healthy collection continues.
If registration fails, bounded anonymous-ring cleanup retains the current ring and its
actual predecessor; those sources have no recording identity and recovery is unavailable.
Each active ring holds 120 published ticks, normally two sealing windows. Each slot has
room for the processes and coalitions allowed by its startup capacities. The
identity-event log has room for 655,360 events and reserves
`641 × 1,024 × 24 × 8 + 641 × 2 × 8 = 126,035,984` bytes, or 120 MiB, for its segments and
their table (`collector.md`, The ring). That room is above the 584,210 events the busiest 121
ticks in a row held in this M5 Pro's recording, measured on 2026-10-30
(`backlog/evidence/TASK-102/README.md`), since the log holds the events of the 120 ticks in
the ring while the writer logs the next tick's. A full native ring measured 773,931,008 bytes
of shared memory on 2026-10-30, about 738 MiB of virtual address space, and 1,025,589,248
bytes with 0.2.6's log of 120 × 16,384 records; other capacity and format combinations have
other sizes.

The writer reuses the segment of its oldest events once the persister reports them saved or
the log's room is full, and overwrites only events of ticks the ring no longer holds. A tick
logs no more events than the log has room for without overwriting an event of a tick the ring
holds, and the collector drops at admission any event past that room and counts it by kind.
At the historical 43 to 418 events a second measured on 2026-10-15, 121 ticks hold 5,203 to
50,578 events, which lie in 6 to 50 segments, so with a persister that keeps up the writer
writes one more than those, 7 to 51 segments or 1.4 to 10.0 MB, where a writer that advanced
through the whole region wrote all 120 MiB of it in about 4.2 hours to 26 minutes, as this
one does while no persister reports. The measured footprints agree with that count: at 5 and
at 100 events a tick the writer stood 2 and 13 segments, and two pages, above the same ring
logging no event (`collector.md`, The ring). That arithmetic
describes pages eventually touched, not simultaneous residency: backing can remain resident,
become compressed or be swapped. The registry can retain two rings after a restart. A kernel
panic or power loss can lose unsealed readings, as decided.

## What aerospace, automotive and robotics systems do

These systems split their data the way this recorder has to, and give each kind its
own delivery rule.

State, the latest value of something, goes through a port that keeps only the latest
value. An ARINC 653 sampling port, the channel between partitions of an avionics
computer, holds one message, each write replaces it, reads do not consume it, and the
port is configured with a refresh period. A read returns the message with a validity
flag. The exact rule that sets the flag is in ARINC 653 Part 1, which is paywalled and
was not read. DDS gets the same with a history of depth one (`KEEP_LAST`) and a
`DEADLINE`, a period by which the writer promises new data, with a missed deadline
reported to readers. Here that is the ring: overwritten, every slot stamped, so a
reader knows how old its data is and what it missed, and a gap is recorded as a gap.

Events, where every occurrence counts, go through a queue. An ARINC 653 queuing port
is first in, first out, and discards a message that arrives when it is full. DDS uses
`KEEP_ALL` history with reliable delivery, and `TRANSIENT_LOCAL` durability to fill a
reader that joins late with past samples. Here process starts and exits cannot share
the ring's overwrite rule. They go in a queue of their own with a count of what it
dropped. The ring as built does so for the ticks it holds, as the end of this section
says: its event log overwrites only events of ticks the ring no longer holds, the
collector drops and counts what would overwrite more, and a reader that fell behind
counts what it missed.

Scheduling follows one clock. NASA JPL's F´ flight software divides one clock into
rate groups, 1,000 Hz into 100, 10 and 1 Hz in its own example, and detects a slip
when a group's work overruns its period. That is the table above: one tick a second,
groups at 10 and 60 seconds, and each slip stored as data so a missing reading carries
its reason.

| System | What it is | Fit here |
|---|---|---|
| DDS: Fast DDS, Cyclone DDS, RTI Connext | The OMG publish-subscribe standard that ROS 2 robots run on: discovery, typed topics and the QoS above, across a network of nodes. Cyclone DDS reaches shared memory through iceoryx. eProsima, which sells Fast DDS, reports severe problems with Cyclone and iceoryx above 1,000 messages a second, a competitor's claim. | Its QoS vocabulary fits. Discovery, a network protocol and C or C++ libraries buy nothing for one writer on one Mac. |
| iceoryx2 | Eclipse's Rust rewrite of iceoryx: zero-copy shared memory, publish-subscribe, events, request-response and a blackboard. | The library candidate for the ring, set aside under Moving the data. |
| Zenoh | A Rust publish-subscribe and query protocol that ROS 2 can also run on. Its 1.5 release reports over 10 million 8-byte messages a second on MacBooks, and 3 million a second through shared memory. Its storages, with filesystem, RocksDB, S3 and InfluxDB backends, answer queries for stored data under the same keys as live data. | Only if the recording should also stream to another machine. Its storages are not a columnar engine, so DuckDB would still be needed. |
| Aeron, Chronicle Queue, LMAX Disruptor | Single-writer rings from trading. Chronicle Queue keeps the ring in a memory-mapped file. | The pattern measured above. |

All of them, on one machine, come down to a single-writer ring in shared memory, which
the measurement above already prices. What they add is discovery, schemas, networks and
many writers, which one collector and a few readers on one Mac do not need. iceoryx2
and Zenoh are not measured on this Mac.

Recording is where the same split shows again.

- [Yamcs](https://docs.yamcs.org/yamcs-server-manual/data-management/parameter-archive/),
  an open-source mission control system, keeps its parameter archive in segments of
  about 70 minutes. Inside a segment the values of one parameter are stored together,
  integers with delta-of-delta and floats with a published float compression, and
  each segment is a value in RocksDB. A segment can be queried only once it has been
  written. Until then the realtime filler, which holds the segment being built, and a
  cache of the latest values answer for it. That is the design recommended here: the
  ring is the cache and the open window, and the sealed windows are the segments.
- [MCAP](https://mcap.dev/spec), the robotics log format from Foxglove, is append-only,
  so a file cut off by a crash or a power loss can be recovered. Messages sit in chunks
  compressed with zstd or lz4, and an optional index at the end gives each chunk's time
  range and offset. It has a Rust crate. It would fit a raw log of ticks kept to survive
  a panic, which this design does not keep, and not analytic queries, which need
  columns.
- ASAM MDF4, the automotive measurement format, stores raw bus and sensor values with
  the rules to convert them, uses 64-bit links that lift MDF3's 4 GB limit, and has
  compression since 4.1. It is tied to automotive tools, and nothing here needs it.
- LTTng's snapshot mode, from Linux tracing, keeps per-CPU ring buffers in memory,
  overwriting the oldest data with no disk I/O, and writes them out only when a
  snapshot is asked for. A later 100 ms mode for one process tree could work the same
  way, keeping its detail in memory and writing it out only on request.

## Storing and querying

### Three shapes of data

- Samples: numbers per process or per part of the machine, each tick.
- State that changes rarely: the process table (pid, parent, start time, path,
  arguments, app), open files, sockets and listening ports. Stored as intervals, one
  row per thing with when it appeared and when it went.
- Events: process start, exec and exit, memory pressure and thermal state changes, and
  each slip of the collector itself.

Open files changed by 1,943 rows in 299 seconds, about 560,000 a day. A full snapshot
of state, the keyframe that bounds how far back a reader looks to rebuild a moment, is
7,445 rows. One a minute would be 10.7 million rows a day, nineteen times the changes,
so the keyframe interval sets the size of the state tables, not the churn.

### Compression

The 300-second sample of 201,300 rows, 18 integer columns each, in `clickhouse-local`
26.8, in bytes per stored value:

| Encoding | Sorted by process, then time | Sorted by time, then process |
|---|---|---|
| ZSTD(3) | **0.174** | 0.394 |
| Delta, ZSTD(3) | 0.181 | 0.531 |
| DoubleDelta, ZSTD(3) | 0.244 | 1.900 |
| T64, ZSTD(3) | 0.301 | 0.653 |
| Delta, LZ4 | 0.305 | 0.917 |
| LZ4 | 0.380 | 0.706 |
| Parquet from ClickHouse, zstd, default settings | 0.427 | |
| The same without the bloom filter ClickHouse writes by default | 0.316 | |
| The same with counters stored as deltas | 0.218 | |

Sorting each process's values together makes the data 1.9 to 7.8 times smaller
depending on the codec. Gorilla does not apply to integers, and ClickHouse refuses it
on them. It, or DuckDB's ALP, matters only for the machine's float readings such as
temperatures and watts. Four of the 18 columns (second, pid, parent, start time) are
nearly free, so over the 14 metric columns the best figure is 0.217 bytes. ClickHouse's
own format and VictoriaMetrics, at 0.164 bytes a sample at 10 seconds today, 0.175
counting its index, compress better than the best Parquet figure.

The window the persister seals at sets the size too, since a file sorted by process
inside a short window holds short runs:

| Sealing window | Bytes per value, ZSTD(3), all 18 columns |
|---|---|
| 10 s | 0.49 |
| 60 s | 0.24 |
| 300 s | 0.19 |

A 60-second window is half the size of a 10-second one and within a third of a
five-minute one, and it keeps the open window, the part only the ring can answer for,
to one minute.

At the best figure, per-process numbers once a second come to about 175 MB a day for
669 processes. That window had 994 processes, near the 7-day median of 953. The 7-day
maximum is 2,163 processes, and busier seconds change more counters, so the cost at
peak is not measured. Per-process GPU and network are missing from the 14 metric values
sampled, so the figure is low. Netdata's answer to the same arithmetic is tiers: native
resolution for 14 days, per-minute for 3 months, per-hour for 2 years, each rollup
keeping minimum, maximum, average and last so a spike survives.

### Where it is kept

| Option | For | Against |
|---|---|---|
| Sealed Parquet files, one per table per time window, sorted by series inside, queried with DuckDB or DataFusion | Readers never block the writer, any tool opens them, delta encoding and no bloom filter reach 0.218 above | Sealing, compaction, tiers and retention are ours to write |
| [DuckLake](https://ducklake.select/), DuckDB's catalog over Parquet files | Keeps small inserts in the catalog until flushed, merges adjacent files and expires old snapshots, which is most of the code the row above leaves to us | One more moving part, the catalog database, and young |
| Sealed DuckDB files per window, opened read-only | DuckDB's own compression, including ALP for floats | The week-query experiment below used 4.8 times Parquet's allocated space and slower week scans. The open window lives in the ring |
| tsink | Gorilla, WAL, retention and PromQL in one Rust crate | Young, changed its disk format between 0.8 and 0.9, numbers only |
| ClickHouse, or chDB embedded | Best compression measured, SQL, `ASOF JOIN` | A 360 MB server here, or experimental Rust bindings to a large library |
| VictoriaMetrics, GreptimeDB, InfluxDB 3 | Proven or built on Arrow, DataFusion and Parquet | Servers, and numbers only in VictoriaMetrics' case |
| SQLite | Many readers while one writes | Row storage, wrong for samples. Fits state and events |
| Compressed snapshots, as Meta's `below` stores them | Simplest | No query engine |
| TigerBeetle | | A financial transactions database of accounts and transfers, with no notion of a reading over time |

A file covering a time window, sorted by series inside, serves both ways of asking.
"Everything at second T" opens one window. "One process over a month" reads one run
per file across a month of windows, or the per-minute tier. Query speed for the first
three options was measured on 2026-10-15. Immutable Parquet is selected
for the recording: it used the least disk space and native write CPU in this experiment,
and needs no mutable catalog. DuckLake's slightly faster week scans do not establish a
reliable speed ranking or a new chart latency requirement.

The M5 Pro, arm64, macOS 27.0.1 build 26A434 experiment used DuckDB 1.5.6
(069cc9f9b5), DuckLake ac7595b0 and SQLite extension 5274128. Its synthetic week has
10,080 windows, 953 sampled processes a second with specified missing ticks, and 64
events a second, including event-only exiting processes. Each format held 576,317,220
samples and 38,707,200 events. Three rotated passes ran each query twice in one engine
process. These are median seconds, first query / repeat:

| Format | Everything at one second | One process, week into 1,280 buckets | Synthetic app CPU totals, day |
|---|---:|---:|---:|
| Parquet | 0.006459 / 0.003927 | 1.611054 / 0.763221 | 0.599288 / 0.300055 |
| Sealed DuckDB | 0.005047 / 0.003391 | 13.953710 / 12.456842 | 1.745486 / 1.408108 |
| DuckLake | 0.158556 / 0.085003 | 1.558944 / 0.706168 | 0.682634 / 0.362450 |

Parquet allocated 7,232,847,872 bytes, sealed DuckDB 34,470,232,064 and DuckLake
7,924,731,904 including its catalog. Their generation and encoding/writing CPU totals
were 566.30, 687.43 and 655.41 seconds respectively. These exclude the production
full-sync publication protocol. The point timings begin with selected files, so they
exclude application discovery. The production layout partitions immutable directories
by run and elapsed day, with wall-time bounds selecting candidate windows; readers
validate canonical commit markers and filter actual tick timestamps.

Peak query-process RSS was 713,785,344 bytes for Parquet, 68,108,288 for sealed DuckDB
and 315,457,536 for DuckLake. Parquet's memory cost is a tradeoff of the selection.
These query processes are separate from the production recording worker's memory
budget; the future viewer's query-process boundary and memory allowance remain unsettled.

The preserved driver commands are `benchmark --mode build --fixture baseline
--minutes 10080 --processes 953`, `benchmark_checked --mode build-lake --fixture baseline
--minutes 10080 --processes 953`, and `benchmark_queries --mode queries --fixture baseline
--minutes 10080 --processes 953`. Every
timed engine used `-no-init -batch -bail`, four threads, a 2 GB buffer limit and a 4 GB
spill limit. Parquet uses explicit selected-file lists, series order, Zstandard level 3,
16,384-row groups and no Bloom filters. Installed DuckLake writes Bloom filters and
rejects the disabling option, so the configurations differ there. All 54 outputs
matched a separate Rust oracle. A later explicit app-ranking supplement also matched
all 54 outputs; its day medians were Parquet 0.598066/0.300822, DuckDB
2.770925/1.402990 and DuckLake 0.675318/0.355611 seconds. Metadata scans interfered
with the early ranked passes. Neither family establishes cold-cache performance.

Exact source/binary families, SQL, settings, individual timings and incident records
remain in `backlog/evidence/TASK-19/storage/report.txt` and
`source_binary_sha256.txt` on this Mac. The private board is git-ignored and absent
from a clone. The optional peak-load week was omitted. The original
monitor failed during a WAL removal race while its bounded engine child continued;
sealed outputs and subsequent queries completed. A separate post-run version command
read a user init file and failed, outside the timed engines. Those limitations do not
change the returned answers, and the complete production resource checks below remain
separate from the format experiment.

The viewer copies bounded unsealed observations out of the ring into typed Polars
DataFrames and queries each frame on its own, apart from the immutable Parquet sources. The collector keeps
its fixed-record ring format and does not run the query engine. The experiment above
compared storage formats, not this viewer.

## Security

Without root the recording holds only what the user can already read, plus the totals
of root's coalitions. Command lines still often carry tokens, and the recording keeps
them for as long as its retention, so the ring and the sealed files need modes that let
only the user read them, and arguments may need redacting before they are kept.

Readers map the ring read-only, so no reader can corrupt it. While publishing, the
writer waits for no acknowledgment and wakes readers with a broadcast, so no reader
can stall it. The ring's event log overwrites only events of ticks the ring no longer
holds, and a reader that fell behind learns what it missed from the gap. Among those events
the log first overwrites the ones the persister's health record reports saved. That record
lies in the recording's control file, which only the user can write, so a process of the
same user that writes a false report there makes the log overwrite events the persister has
not saved once the ring no longer holds their ticks. It cannot make the log overwrite an
event of a tick the ring holds, and a reader that asks for an event the log overwrote learns
that it missed it. The writer holds
a startup exclusion lock file, and a process of the same user that takes that lock keeps a
new collector from starting. Public collector startup enters the recorder, whose
`recorder.lock` permits one controller. Acquisition and persistence retain their own
`collector.lock` and `persister.lock` if that controller exits. An authorized managed
collector refuses startup if registration cannot acquire its lock; it reports the original
error before publishing a reading. The collector that takes the lock removes the last holder's
`collector.announcement`, and once its run is registered writes a new one naming that run
and a compatibility fingerprint of the worker cohort's sources, so a reader asks the kernel
whether the lock is held, without taking it, and reads which run and build hold it. The
[collector guide](collector.md#stopping-and-failing) describes the current lifecycle.

Every user shares the names of shared-memory objects, so each ring's name carries 60
random bits that the collector writes nowhere but its lock file. The lock file is
`NAME.lock`, where NAME is the ring name `--ring` gives. The user's own ring keeps it in
`Library/Application Support/Flightdeck` under the home the user database gives for the
user's uid, whatever HOME says, and any other ring in the directory `--ring-directory`
names, so runs on rings of their own leave no lock files there. The collector keeps its lock
files in a directory only
once its mode lets the user alone enter it. It refuses a directory the group or others may
write, where another user could have put a lock file. It sets to that mode one of the user's
that neither the group nor others may write, as the app up to version 0.3.13 left it by saving
its preferences before any collector ran. It reads the mode alone, not an access control list.
Another
user therefore cannot know the names a writer will make, and cannot take them first to keep
the collector from starting. That follows from the code, and no run has tried it as
another user yet, since the CI test that does has not run. The writer draws the bits once
and keeps them for as long as the lock file names a ring, so the collector prints no ring
name to its log, and a process that once read the lock file knows the names of every later
ring. A lock file lost or rewritten by another program, or a deleted directory, makes the
next writer draw new bits, and the rings named under the old ones stay until the Mac
restarts, retaining their shape-dependent backing, since nothing knows
their names any more. The directory is outside both paths dirhelper's binary names. Its
launch daemon runs it daily at 03:35 with `CLEAN_FILES_OLDER_THAN_DAYS` set to 3, as
`/System/Library/LaunchDaemons/com.apple.bsd.dirhelper.plist` shows, and the only absolute
paths `strings /usr/libexec/dirhelper` prints are `/tmp/` and `/var/folders/`. That it
removes files older than three days under those two, where a collector running longer
would lose the lock file its single writer and its readers rely on, is inferred from those
two readings, and no run has watched it.

## Running as a launch agent

No launchd job runs the app. The process macOS starts from the bundle
[is the app](architecture.md#running-as-the-app-macos-opens), and What the Dock shows, below,
records what ruled the agent out.

The 2026-12-01 trial considered starting at login and again after a crash, with a clean Quit
leaving the agent stopped. It compared two ways to register the agent on this Mac,
macOS 27.2.1 (26B131), with a scratch bundle signed the way the cask's is.
The bundle held a small Swift program, with its own identifier
`dev.flightdeck.trial` and label `dev.flightdeck.trial.agent`, that logged its pid and its
launch to a file and stayed running. Its agent plist set `RunAtLoad`, `KeepAlive` with
`SuccessfulExit` false, `LimitLoadToSessionType` Aqua and `ProcessType` Interactive.

The release ships the app as the linker left it. `codesign -dv /Applications/Flightdeck.app`
on 0.3.46 prints `flags=0x20002(adhoc,linker-signed)`, `Info.plist=not bound` and
`Sealed Resources=none`, and `swiftc` gave the scratch binary the same.

### `SMAppService` with the plist in the bundle

`SMAppService.agent(plistName:)` with the plist in `Contents/Library/LaunchAgents` refuses
the bundle as the release ships it:

```text
status=notFound
register: error Error Domain=SMAppServiceErrorDomain Code=3 "Codesigning failure loading
plist: dev.flightdeck.trial.agent.plist code: -67056"
$ security error -67056
code has no resources but signature indicates they must be present
```

After `codesign --force --sign - Trial.app`, which seals the bundle's resources and binds its
`Info.plist` at no cost, `register()` returns at once with `status=enabled`. It needs no approval
in System Settings, and launchd starts the agent:

```text
register: ok, status=enabled
	state = running
	program identifier = Contents/MacOS/trial (mode: 2)
	spawn type = interactive (4)
```

`backgroundtaskmanagementd` logged "Bundle identifiers from launchd plist ignored because the
executable doesn't have a Team ID" and recorded the executable's SHA-256 with the item. Eleven
seconds later macOS posted an advisory notification, "“Trial” can run in the background. You
can manage background…", which asks for nothing.

The registration pins the build. After the bundle was replaced with a rebuilt binary, as an
upgrade replaces it, launchd refused to start it:

```text
AMFI: Launch Constraint Violation (enforcing), error info: c[5]p[1]m[1]e[0],
(Constraint not matched) launching proc ... /Trial.app/Contents/MacOS/trial
xpcproxy exited due to OS_REASON_CODESIGNING | Launch Constraint Violation
	last exit code = 78: EX_CONFIG
	job state = spawn failed
```

A second `register()` from the new bundle changed nothing. Only `unregister()` followed by
`register()` started it again. macOS posted the advisory again for the new binary, once.

### A plist the app writes to `~/Library/LaunchAgents`

The same plist, with `ProgramArguments` naming the bundle's executable by its absolute path,
written to `~/Library/LaunchAgents` and loaded with `launchctl bootstrap gui/$UID`, starts the
bundle exactly as the release ships it, with no bundle signature:

```text
bootstrap exit=0
	path = /Users/joaofnds/Library/LaunchAgents/dev.flightdeck.trial.agent.plist
	state = running
```

`backgroundtaskmanagementd` recorded it as a legacy agent, with no checksum. No notification
was posted in the 2.5 minutes the trial watched. Replacing the bundle with a rebuilt binary
needed nothing: `launchctl kickstart` started the new build, and after a `kill -9` launchd
started it again once its 10-second throttle passed.

### What both routes share

Each was checked with `launchctl print gui/$UID/dev.flightdeck.trial.agent` and the log:

- After `kill -9`, launchd started the agent again: `last terminating signal = Killed: 9`, a new
  pid. A run shorter than 10 s waits out launchd's throttle first.
- After a clean `exit(0)`, launchd left it stopped: `state = not running`,
  `last exit code = 0`. So the cask's `uninstall quit:`, a clean Quit, is not undone by launchd.
- `launchctl kickstart gui/$UID/<label>` started it again.
- `RunAtLoad` and the registration are what start an agent at login. No login or restart was
  observed in the trial.

Opening the bundle with `open`, as Finder does, behaves the same under both routes. A process
launchd starts from the bundle is registered with Launch Services under the bundle's
identifier (`lsappinfo` lists it with the bundle's path). So while the agent runs, `open`
starts no second process and the agent receives a reopen event, where the app can show its
window. When the agent is not running, `open` starts the bundle's executable, which found no
running instance through `NSRunningApplication`, ran `launchctl kickstart`, which exited 0, and
exited itself. launchd then ran the agent.

### What the cask can do

Homebrew 7.0.4's `uninstall launchctl:` (`cask/artifact/abstract_uninstall.rb`) runs, for each
label, `launchctl print` and `launchctl remove` once as the user and once through
`sudo -u root -E --`. It also deletes `~/Library/LaunchAgents/<label>.plist` and the
`/Library` ones. Homebrew runs every uninstall directive but `signal` on `brew upgrade`
as well. So that directive would ask for the user's password at every upgrade and uninstall,
and on upgrade it removes the agent the new build must have.

Homebrew runs `postflight_steps` in its sandbox, which denies the network and reading and
writing the home folder (`Sandbox#add_install_hook_rules`). A profile with those rules, run
through `sandbox-exec`, let `launchctl kickstart gui/$UID/<label>` exit 0 and start the agent.
`touch` into `~/Library/Caches` was refused. `open -g` of a bundle exited 0, and the bundle's
process, whose parent is launchd and so outside the sandbox, wrote into `~/Library/Caches` and
listed `~/Library/LaunchAgents`. Homebrew's own profile was not run, only this approximation of
its rules.

### Recommendation

The trial recommended writing the plist to `~/Library/LaunchAgents` from the app and loading
it with `launchctl bootstrap`. That location served the original login requirement.
Replacing the bundle preserved the registration because launchd starts whatever executable
the path names. It posted no notification. `SMAppService` needs a release that ad hoc signs the
bundle, posts a notification at install and at every upgrade, and stops starting the agent after every
upgrade until the new build unregisters and registers again. A cask step can do that, but a
user who replaces the app by hand meets an agent that never starts.

For the cask, the trial supports these steps:

- a `postflight_steps` step that runs the installed app's executable with an argument that makes
  it write the plist, bootstrap or kickstart the agent and exit, with `~/Library/LaunchAgents`
  declared as the step's `writable_paths`. An `open -g` of the app would leave the sandbox, but
  under `sandbox-exec`, even with a profile that allows everything, `open` passed the app it
  opened neither `--args` nor `--env`;
- `uninstall quit:` as today, whose clean exit launchd leaves alone;
- the plist in `zap trash:`.

It argues against `uninstall launchctl:`, which asks for a password and removes the agent at
every upgrade. An `uninstall script:` that runs the app's own executable fails the uninstall
where the user deleted the app, so the build removes the agent with `/bin/launchctl bootout` and
`/bin/rm` instead, and lets neither step, nor the postflight, fail the install, the upgrade or
the uninstall.

Run through `brew` 7.0.15 on 2026-12-18, the postflight step failed with `launchctl bootstrap
exit status: 5: Bootstrap failed: 5: Input/output error`, and brew still reported the install
a success. Homebrew's profile also denies `mach-lookup`, which the approximation above left out.
`sandbox-exec` with `(allow default)(deny mach-lookup)` gave the same failure for a scratch job,
whose bootstrap outside it exited 0. So the release drops the step, and the first open registers
the agent.

The trial left one entry it could not remove without root. `launchctl print gui/$UID` still
lists `"dev.flightdeck.trial.agent" => enabled` among the user's launchd overrides, kept in
the root-owned `/private/var/db/com.apple.xpc.launchd`. The Background Task Management store
may still hold the trial's two items, which `sfltool dumpbtm` would list, but it needs an
administrator. Both are inert, since nothing named by them exists.

### What the Dock shows

The trial read launchd and never the Dock. Launch Services lists the process it starts from a
bundle as the app, and the Dock bounces that app's icon until the process says that its launch is
over. The process an open started loaded the job and exited without saying so. Launch Services
keeps an app that exited for as long as a launchd job it loaded runs, so macOS listed two
Flightdecks for as long as the agent ran, one of them an icon that went on bouncing. On
macOS 27.3 (26C62), an hour and 49 minutes after an open of release 0.8.32, `lsappinfo list` still
gave both:

```text
109) "Flightdeck" ASN:0x0-0x23c84c61:
    bundleID="dev.flightdeck.desktop"
    pid = 27928 ... !cgsConnection !signalled type="Foreground" ... (exited-with-subordinates)
    loadedJobs:"dev.flightdeck.desktop"
110) "Flightdeck" ASN:0x0-0x23c85c62: (in front)
    bundleID="dev.flightdeck.desktop"
    pid = 27997 ... type="Foreground" flavor=2 ... Arch=ARM64
```

The first entry lasts as long as the job it names under `loadedJobs`. An opened process that
finished its launch before it exited might stop the bounce, which was not tried, and would by
that reading still leave two entries. So the process macOS starts now stays and is the app, and a
watcher it starts has Launch Services open it again after a crash, which lists one app.

## The recording's files measured

Measured on 2026-12-01 on a MacBook Pro Mac17,8 (M5 Pro, 48 GB, macOS 27.2.1) with
`recording_bench` (`recording_files/src/bin/recording_bench.rs`), on generated files of the format
in [recording-format.md](recording-format.md), not on a recording the collector wrote. The
installed app's collector and another session's work ran beside every run, and each batch of reads
started only once the one-minute load average was under 4; it was 2.8 to 3.0, with no build
running. Every figure is an upper bound.

**What was generated.** 1,000 processes of 333 programs, a third of them in one bundle, so 223 Apps
and 333 process groups. Each second a share of the processes changes: random CPU time, energy,
instructions, cycles, wakeups, disk bytes and a moving resident size, drawn from splitmix64, which
compresses worse than real counters do. The shares are 5%, about what `ps -A` and `top -l 2 -s 1`
showed on this Mac on 2026-12-01 (23 to 54 of about 990 processes changed in a second), 25%, the
format document's at-rest assumption, and 60%, its heavy build. The whole Mac is 18 CPUs, 42
interfaces of which 3 carry traffic, 18 cores of 20 frequency states, 10 GPU states, memory,
power, temperatures, fans and load: 767 series. One hour of 60 distinct minute files was sealed
through the open file, its hour file built from them, and a day file built from 24 copies of that
hour under each hour's name. The recording holds the current hour's 59 minute files, the current
minute's open file with its first 30 seconds, the hour files of the newest two days and the day
files of the 31 days before today, or of the 366 days before it for a year. Each older day
directory also holds an empty file under each of the 1,464 names a day of minute and hour files
takes, and yesterday's under each of the 1,440 minute names, so listing it costs what listing a
real day does.

**Sizes.** A day is 1,440 minute files, 24 hour files and a day file.

| Processes changing | Minute file | Hour file | Day file | A day |
|---|---|---|---|---|
| 5% | 323 KB | 8.8 MB | 1.08 MB | 0.68 GB |
| 25% | 664 KB | 10.1 MB | 1.09 MB | 1.20 GB |
| 60% | 1.09 MB | 10.2 MB | 1.08 MB | 1.81 GB |

A day of 60% passes the 1.5 GB budget, by its minute files alone: 1,440 of 1.09 MB are 1.56 GB. An
hour file at 25% holds 4.45 MB of ten-second process group rankings and frames, 2.99 MB of
ten-second App rankings and frames, 1.27 and 0.86 MB of the same at the minute level, and 0.44 MB
of whole-Mac summaries. Laying each
frames row and ranking out a field at a time, with each highest's elapsed time, offset and tick as
their change from the highest before it, took the hour file from 18.8 MB to 10.0 MB and the day
file from 2.79 MB to 0.72 MB with no value changed. Keeping the day's 24 hour spans beside its 144
ten-minute spans took the day file from 0.72 MB to 1.08 MB.

**Builds.** In the bench's own process, an hour build from 60 minute files took 0.53 to 0.60 s, and
a day build from 24 hour files 1.95 to 2.12 s, each once, at a load average of 4 to 13. The day
build merges its hours at both levels. Most of either is reading each input's header again for
each column it merges, which keeps the build's room bounded.

**Memory.** Peak footprint, as `/usr/bin/time -l` reports it, of release builds:
- `recording_bench seal`, which writes and seals three minutes through one open file writer, reader
  and encoder made at its start, as the recording process holds them: 18.8 MB at 1,000 processes a
  second and 48.1 MB at 28,384, the most a tick reads. Before the open file's indexes and gauges
  were made zeroed memory touched only as keys fill them, the same runs took 37.5 MB and 65.0 MB.
- `recording_build`, the builder process: at 1,000 processes, an hour from its 59 minute files took
  26.6 MB and 1.5 s and a day from 24 hour files 13.6 MB and 3.1 s. At 18,500 processes, about
  4,100 Apps and 6,200 process groups, which pass the 4,096 a file keeps, the hour took 35.2 MB and
  6.8 s and the day 21.4 MB and 64 s, nearly all of it CPU. Those were measured at a load average of
  4 to 13 while a full check ran, which moves the times and not the footprints.
- The 64 s was the merge of the App and process group columns. Sampled, nearly all of it was
  decompressing and decoding the input hours' rankings and frames: for each chunk of 512 of the
  day's owners, every input's column was read whole twice, once to check it and once to hand over
  the chunk's rows, so a day of four chunks decompressed each input's frames 16 times. Each input's
  owner columns are now checked once before any merge, and a chunk reads only its rows of each
  input, its frames in one read and the ranking up to them; a level of fewer spans merges as many
  more owners a chunk as fill the same room. A day from two hours of 2,048 tools reads 3 times the
  frames of the hours' minute level where it read 16 times. At 18,500 processes the builder process
  then took the day in 12.5 s and the hour in 2.8 s, with the same peak footprints, 21.4 MB and
  35.2 MB, and every file the same byte for byte, at a load average of 4 to 6.
- At 28,384 processes, the most a tick reads, every one changing, the builder process took 38.5 MB
  and 5.2 s for an hour, which left out 3,110 Apps and 6,009 groups past the file's bound, and
  24.2 MB and 19.0 s for a day, at a load average of 5 to 7. A day built from those hours with one
  hour's App table replaced by an incompressible column of 32 MiB, the column bound, left that hour
  out and peaked at 24.1 MB, since the reader refused the column from its entry before reading it.
  Its other buffers reach their bounds only through columns as large as the format allows, which
  no generated input reached.
- The runs above of 18,500 and 28,384 processes sealed and built minutes holding only their first
  part's seconds, about 7 and 4 of 60, since the bench then wrote a minute's first part alone. On
  minutes of every part, the builder process took 6.8 to 9.4 s and at most 42.7 MB, and the seal
  33.4 MB (The lines' summaries).

**Reads.** Each read is what an Overview needs at the app's default window, whose plots are 284
points, 568 device pixels, wide, at the level the format's rule picks for it: a day at the minute
level, a week at the ten-minute level, and 30 days and a year at the hour level.
- A day read 24 hour files, the newest of yesterday's hours partly, the current hour's 59 minute
  files' summaries and the open file. A week read 7 day files, today's 13 hour files and the same
  minute and open files, 30 days read 30 day files and the same, and a year 365 day files and the
  same.
- Each file was read as a reader does: its first 64 KiB, then its App table, the four measures'
  rankings and the 14 whole-Mac readings the Overview draws in one load, whose reads merge columns
  with up to 128 KiB between them. The open file was replayed whole. The Apps were ranked by their
  sums over every file, and then, for the top 10 of each measure, each hour or day file's four
  frames indexes were loaded together, and those Apps' rows of all four measures together, and
  decoded, each checked against its ranking.
- Each file's header was checked against its name, and a run failed unless every file it planned
  passed its checks, so no figure times a file skipped.
- Cold runs in the table opened every file with `F_NOCACHE`, which the generator also wrote them
  with. `F_NOCACHE` leaves directory listings, and files a warm run of another range had read, in
  memory, so the runs below with `/usr/sbin/purge` before each read are the cold figures. 20 runs
  each, 10 for a year.

| Range, 25% changing | Files | p50 | p95 | Target |
|---|---|---|---|---|
| A day, cold | 84 | 97.0 ms | 99.4 ms | 100 ms |
| A day, warm | 84 | 51.0 ms | 52.3 ms | 100 ms |
| A week, cold | 80 | 60.4 ms | 64.1 ms | none set |
| A week, warm | 80 | 56.3 ms | 60.7 ms | none set |
| 30 days, cold | 103 | 86.1 ms | 92.1 ms | 500 ms |
| 30 days, warm | 103 | 73.3 ms | 77.2 ms | 500 ms |
| A year, cold | 438 | 675.2 ms | 924.4 ms | none set |
| A year, warm | 438 | 471.8 ms | 622.9 ms | none set |

On the build of c7d7156c, on 2026-12-04, at a one-minute load of 2.7 to 3.0, with only cold runs and
no warm run of any range before them, so that no read found another's files cached: a day read in
96.5 ms at p50 and 98.4 ms at p95, a week in 95.9 and 97.5 ms, 30 days in 119.3 and 123.5 ms and a
year in 632.7 and 639.3 ms (TASK-223's evidence `final-runs/f26/cold-no-purge/`). The current hour
took 45 to 46 ms in every range, where 30 days in the table took 22.6 ms for it and the week its
whole read in 60.4 ms, so those two rows read the current hour partly from memory a warm run had
filled. The day and 30 days stay within their targets there.

**With the disk cache emptied.** The same build, on 2026-12-04, with `/usr/sbin/purge` run as root
before every read and a one-minute load under 4 at each start (TASK-223's evidence
`final-runs/purge/`):

| Range, 25% changing, cold | p50 | p95 | Max | Target |
|---|---|---|---|---|
| A day | 99.1 ms | 118.4 ms | 140.3 ms | 100 ms |
| A week | 96.9 ms | 125.7 ms | 128.8 ms | none set |
| 30 days | 119.4 ms | 123.3 ms | 232.6 ms | 500 ms |
| A year | 634.3 ms | 2,402 ms | 2,402 ms | none set |

On one thread a day misses its target: 9 of its 20 reads took over 100 ms, and its p95 passes the
target by 18 ms. 30 days stays within its target. The slowest read of the week, 30 days and the
year was each range's first, and the year's other nine took 630 to 658 ms. Eight threads, which
took a day to 19.7 ms at p95 through `F_NOCACHE` (below), are not yet measured with the cache
emptied.

At 5% changing a day read in 93.3 ms cold at p50 and 96.8 ms at p95, a week in 59.4 ms and 30 days
in 84.3 ms. At 60% a day read in 96.8 ms cold at p50 and 101.5 ms at p95, a week in 60.4 ms and 30
days in 88.7 ms. The share of processes changing barely moves a read, since a read decodes
summaries, whose count follows the Apps and the spans, not the processes' changes.

**Where a read's time goes**, means at 25% changing:
- a day, cold: the hour files' rankings and whole-Mac readings 32.4 ms, the current hour's 59
  minute files and the open file 46.2 ms, the drawn Apps' frames 17.6 ms;
- 30 days, cold: listing 31 day directories 20.3 ms, the day and hour files' rankings and whole-Mac
  readings 32.4 ms, the current hour 22.6 ms, the drawn Apps' frames 12.1 ms;
- a year, cold: listing 366 day directories 271 ms, the rankings 275 ms, the current hour 55 ms, the
  drawn Apps' frames 134 ms.

Against the first measurement of this format, the same day read took 863 ms cold and 30 days
4,548 ms. The difference is the levers recording-format.md names under Reading costs: reading at
the level the plot's width needs, day files with hour spans, frames behind rankings, and reads that
merge adjacent columns. The hour level took 30 days from 124 ms to 86 ms against the earlier run of
this bench, which read the day files' ten-minute spans.

**Reading a range's files on threads.** A range's files are independent, so a reader can take
them a share at a time on several threads. The bench's `--threads` does that in each phase. Days
at 1,000 processes, cold through `F_NOCACHE` on files written fresh, at a load average of 3.0 to
3.5:

| Processes changing | 1 thread p50 | 1 thread p95 | 8 threads p50 | 8 threads p95 |
|---|---|---|---|---|
| 5% | 90.6 ms | 96.7 ms | 17.5 ms | 18.8 ms |
| 25% | 92.7 ms | 94.0 ms | 18.9 ms | 19.7 ms |
| 60% | 95.6 ms | 99.8 ms | 20.7 ms | 21.4 ms |

Warm, a day took 49 to 53 ms on one thread and 10 to 11 ms on eight. At 60%, a cold day on one
thread spent 31.7 ms on the hour files' rankings in 48 reads of 12.5 MB, 45.8 ms on the current
hour's 59 minute files and open file in 180 reads of 12.8 MB, and 17.9 ms on the drawn Apps' frames
in 120 reads of 15.1 MB; on eight threads 5.1, 10.7 and 4.1 ms. About half of a cold day on one
thread is waiting for the disk, one read at a time, and the rest is decoding, so eight threads cut
both. `F_NOCACHE` reads a page another read already cached, so a cold run needs files no warm run
has read since they were written.

**What the remaining time would take.** On one thread, the day read's p95 came within 1 ms of
100 ms at 60% changing, and passed it by 1.5 ms in an earlier run, and the open file added about
7 ms to the current hour. On eight threads it took 21.4 ms. The current hour costs most of a
cold day: 59 minute files of two reads each. A first read of 128 KiB rather than 64 would take each
minute file's tables and summaries with its header, one read a file, and a summary of the current
hour so far, rewritten at each seal, would make it one file. The long ranges' listing lists 1,465
names a day to find one day file; day files kept in a directory of their own would make it one
listing, which a year's 271 ms needs most. Neither is built.

### A chart's 15-minute and 1-hour windows

A chart reads its window as retrieval, apart from the recording process, which takes no part in
it. `recording_bench read --range quarter-hour|hour [--ago-days 14]` reads the minute files of a
window ending now or 14 days back, on files `generate` wrote of 1,000 processes, 223 Apps and a
quarter of processes changing each second. Each run below ran on one thread, with
`/usr/sbin/purge` run as root before every read and a one- and five-minute load under 4 at each
start, on 2026-12-05. The reads of each App's seconds and of the ten-second summaries ran on the
build of 1f5ef510 beside the installed app's collector and a test build's collector recording,
so they may be slower than on a quiet Mac (TASK-223's evidence
`final-runs/windows/app-seconds-purge/`); the
read of every process row ran earlier the same day on minute files without each App's seconds,
whose rows are the same (`final-runs/windows/purge/`):

| Window, cold | Read | p50 | p95 | Max |
|---|---|---|---|---|
| 15 minutes, 14 days back | every process row | 783.4 ms | 916.6 ms | 916.6 ms |
| 15 minutes, now | each App's seconds | 33.1 ms | 44.2 ms | 44.6 ms |
| 15 minutes, 14 days back | each App's seconds | 26.2 ms | 32.2 ms | 35.1 ms |
| An hour, now | ten-second summaries, 284 pixels | 47.1 ms | 57.2 ms | 57.8 ms |
| An hour, 14 days back | ten-second summaries, 284 pixels | 40.8 ms | 42.7 ms | 43.2 ms |

**Every process row.** A chart that draws each second needs each App's sum in each second. Without
the columns of each App's seconds the reader decodes every process row: 15 minute files of 7.8 MB
in 11,850 reads. Eight threads took it to 71.5 ms at p95 through `F_NOCACHE`, which is not
measured with the cache emptied.

**Each App's seconds.** The seal writes, for each of the Overview's four measures, a column of each
App's seconds, its known and unknown members and its known sum's change from its last such
second, summed with `member_add` as the ten-second summaries are (docs/recording-format.md, The
minute file). A read takes the minute file's header, App table, seconds, those four columns and
the Overview's whole-Mac columns in one load, 3.5 MB in 30 reads for 15 minutes 14 days back. On
these generated files, where every process belongs to its App and no reading is withheld, its
Apps' sums equal the sums of every process row to the unit on all four measures, read both ways
from the same files. The read of the rows sums every reading, so this checks neither the known
and unknown counts nor a withheld reading, which the seal's tests check.

**What it costs to keep.** On generated files, where a quarter of processes change each second
with random values and every App has a member every second, a minute file took 791 KB against
658 KB without the columns, 133 KB more, and a day 1.38 GB against 1.19 GB.

A seal on the build of ab4a99e1 took longer than on the build before (33ea0b17), by the wall time
`recording_bench seal` times, alternated pair by pair with the one-minute load at 4.9 to 6.1. At
1,000 processes, a quarter changing, five pairs of ten-minute seals took 57 to 58 ms against 48 to
49 ms, 8 to 10 ms more. At 2,000 processes all changing, six pairs of five-minute seals took 20 to
31 ms more in five pairs, 166 to 171 ms against 140 to 150 ms, and 53 ms more in the sixth, 195 ms
against 142 ms. A seal runs on one thread, so its wall time bounds its CPU time, but a difference of
wall times does not bound the difference of CPU times. At one seal a minute the added wall time
comes to about 0.17 ms a second at 1,000 processes and 0.5 ms at 2,000, 0.9 ms in the slow pair. The
seal stages the sums in its 4 MiB value staging, not in memory of their own, and pays with passes of
the open file (docs/recording-format.md, What a seal costs).

On files the collector wrote, by `collector --files DIR --seconds 420` on the build of 1f5ef510,
optimized with assertions on, beside the installed app's collector and other work (ab4a99e1
changed only how the seal stages and which rows it checks, not what it writes, by its diff): 58
forks a second, 1,988 starts dropped from a full event list, and the one-minute load sampled at
1.9 to 7.5. Five whole minute files took 490 KB on
average, 430 to 562 KB, of which each App's seconds took 50 KB on average, 42 to 57 KB, about 10%,
so 73 MB a day. The run's sealing took 0.91 ms of CPU a second, against 0.64 and 0.96 at rest on
the build that ships, c7d7156c (On the build that ships), at other fork rates, so it does not
separate the columns' cost. The run's peak footprint was 43.8 MB, against 27.4 and 33.2 MB in
those runs; the seal allocates nothing (its tests count the allocator's calls), and of the
shorter runs below, the one that peaked as high also dropped starts, but what raised this run's
footprint is not established: it differs from them in length, build and the other work beside it
as well.

*Measured* against the build before, on 2026-12-05: `collector --files DIR --seconds 130` on the
builds of 33ea0b17 and 22878202, optimized with assertions on, alternated run by run, each run
started at a one- and five-minute load under 4 and beside the installed app's collector, so the
figures are upper bounds. At rest, three runs a build, each collector started at second 5 of a
minute, so that each sealed three minute files of 55, 60 and 15 seconds, counted in each run
(TASK-223's evidence `final-runs/app-seconds-ab-rest-aligned/`). With one `forkrate` process
forking 1,000 times a second, two runs a build, each collector started between seconds 11 and 32
of a minute, so that by the seal loop each sealed all its seconds (`final-runs/app-seconds-ab/`).
Under the benchmark rule, which takes a run only while its one- and five-minute load stays under
4, the table leaves out three runs before the columns in which other work raised the load: at
rest the first (one-minute 6.13, five-minute 4.28) and the second (one-minute 4.31 as it ended),
and at 1,000 forks a second the second (one-minute 4.24). They read 0.86, 0.87 and 1.96 ms of
sealing. By the collector's own report:

| Load | Sealing before, ms of CPU a second | Sealing with each App's seconds | Share of a core before | Share with | Peak footprint before | Peak footprint with |
|---|---|---|---|---|---|---|
| At rest | 0.92 | 1.30, 1.04, 1.24 | 2.52% | 2.21%, 1.68%, 2.42% | 34.0 MB | 43.7, 29.0, 27.9 MB |
| 1,000 forks a second | 2.02 | 2.40, 2.39 | 3.94% | 3.89%, 3.94% | 41.8 MB | 41.8, 41.3 MB |

Sealing each App's seconds took the collector about 0.3 ms of CPU a second more at rest, 0.12 to
0.38 against the one run before, the most beside the run in which other work forked 14,165 times,
and about 0.4 ms more at 1,000 forks a second, 0.37 and 0.38. That is more than the 0.17 ms of
added wall time `recording_bench seal` gave at 1,000 generated processes and 223 Apps, and less
than the 0.5 to 0.9 ms at 2,000; the collector's Apps were not counted. No run sealed once a
minute: each sealed three times in 130 s, two of them short, and how much of a seal's cost is the
same however many seconds it seals, which a seal a minute would spread wider, was not measured.
The collector's share of a core stayed under 5% with either build. At 1,000 forks a second the
peak footprints of the two builds were within 0.5 MB of each other. At rest three runs peaked at
27.9 to 34.0 MB, as did the two left out at 28.3 and 28.8 MB, and the fourth at 43.7 MB, the one
run in which other work forked 14,165 times in 130 s and the collector dropped 3,130 starts from a
full event list; the 420 s run above, at 43.8 MB, dropped 1,988. Two runs show the footprint and
the dropped starts together and do not show that one causes the other. Before the columns each
load has one run under the rule, so the comparison rests on it.

A day of heavy builds kept 1.34 GB without the columns, 0.81 GB of it minute files (Where a heavy
day's bytes go). Under a quarter hour of clean release builds each App's seconds took 10.2% of a
minute file, *measured*, which keeps that day under the 1.5 GB budget by about 0.07 GB, *estimated*
(same section, A quarter hour of heavy builds with each App's seconds).

**An hour.** Under the reader's level rule (docs/recording-format.md, Which level a chart
reads), an Overview plot of 568 device pixels reads an hour at the second level, so from 60 minute
files of each App's seconds, and one of 284 reads its ten-second summaries, the hour rows of the
table above. *Measured* on the
build of ab4a99e1 with `recording_bench read --range hour --app-seconds yes`, through `F_NOCACHE`
and without `purge`, 20 runs each, the one-minute load under 3 (TASK-223's evidence
`final-runs/windows/app-seconds-hour-nocache/`): an hour ending now took 61 files in 182 reads of
14.5 MB, 96.9 ms at p95 and 104.3 ms at most on one thread, and 15.3 ms at p95 on eight.

*Measured* again on 2026-12-05 on the build of 22878202, on a recording of 15 days that the same
build's `recording_bench generate` wrote with 1,000 processes, 223 Apps, a quarter changing, with
`/usr/sbin/purge` run as root before every read and each read through `F_NOCACHE` (`--cold
yes`), 20 runs each, the one- and five-minute load under 4 at each start (1.5 to 2.2 one-minute,
3.91 to 3.95 five-minute, 5.53 to 5.57 fifteen-minute) and the installed app's collector running
(TASK-223's evidence `final-runs/windows/app-seconds-hour-purge/`), so the figures are upper
bounds:

| An hour at the second level, cold | Threads | p50 | p95 | Max |
|---|---|---|---|---|
| Ending now | 1 | 99.5 ms | 108.8 ms | 114.2 ms |
| Ending 14 days back | 1 | 99.3 ms | 102.4 ms | 110.5 ms |
| Ending now | 8 | 17.6 ms | 22.8 ms | 22.9 ms |
| Ending 14 days back | 8 | 18.1 ms | 18.9 ms | 19.6 ms |

On one thread the hour's p95 passes the 100 ms target beside the installed app's collector, with
its p50 just under it, and whether it passes on a quiet Mac was not measured; on eight threads it
meets the target with room, as open question 4 in docs/recording-format.md recommends several
threads. Two trial reads of each case, before the runs above, through `F_NOCACHE` without `purge`
and with no wait for a calm load, took 245 and 283 ms on one thread and 16.5 and 21.4 ms on eight
for the hour ending now, and 181 and 184 ms and 14.5 and 15.7 ms for the hour ending 14 days back;
the one-minute load was 7.8 when the last case began, and the other cases' loads were recorded but
not kept. How load moves these reads was not measured further.

**The collector beside the reads.** *Measured* on 2026-12-05 on the build of 133d163a, optimized
with assertions on: `collector --files DIR --seconds 130`, each run started at second 5 of a minute
and at a one- and five-minute load under 4, beside the installed app's collector, so each figure is
an upper bound (TASK-223's evidence `final-runs/reads-beside-collector/`). The reader ran
`recording_bench read --range hour --app-seconds yes --threads 8 --cold yes` once a second,
alternating the hour ending now, 14.5 MB, and the hour ending 14 days back, 14.1 MB, on a recording
of 15 days that the same build's `generate` wrote with 1,000 processes. Only the hour was read
beside the collector, not the 15 minutes, whose 3.5 MB it exceeds. The reads went to the disk:
`generate` writes through `F_NOCACHE`, the reader reads through it, and after the runs four such
reads back to back each raised the internal disk's count of bytes read (`ioreg -c
IOBlockStorageDriver`, "Bytes (Read)") by 16.1 or 14.7 MB (`disk-probe.txt`). Each read started
three processes (`date`, `recording_bench` and `sleep`), which the collector recorded as it does any
other; a reader in the app would start none. A run of 130 s builds no hour file, so the builder
process did not run. "Sealing" and "Appending" below are CPU time on the collector's threads; how
long a seal waited on the disk behind the reads, its `F_FULLFSYNC` included, was not measured.

Three runs had no reader and two had one, alternated, 126 reads a run. A third run with the reader
is left out under the benchmark rule, since other work forked 66,075 times in it and raised the
one-minute load to 15.3; it peaked at 54.0 MB, under the 64 MiB cap, and dropped no starts. One run
on its own eleven minutes after it ended replaced it, at a five-minute load of 3.18 to 3.78 against
at most 1.53 in the other runs. By the collector's own report:

| Reader | Forks the collector saw | Share of a core | Sealing, ms of CPU a second | Appending | Power | Peak footprint |
|---|---|---|---|---|---|---|
| None | 695, 6,155, 2,528 | 2.17%, 2.35%, 2.43% | 1.14, 1.18, 1.17 | 0.62, 0.66, 0.61 | 16.7, 19.2, 18.6 mW | 28.1, 33.8, 29.4 MB |
| An hour a second, eight threads, the replacement last | 727, 4,828, 8,059 | 2.31%, 2.51%, 2.34% | 1.10, 1.17, 1.30 | 0.61, 0.62, 0.53 | 17.1, 19.1, 26.0 mW | 28.0, 32.5, 33.1 MB |

The collector's share of a core averaged 0.07 points more with the reader, and by Welch's t on three
runs a side the difference lies between -0.21 and +0.35 points at 95%, so the runs cannot rule out a
cost of up to about a seventh of the collector's share. Its appending was no higher, and its
footprint no higher than the highest run without it, though the replacement run's 33.1 MB is above
two of them. Its sealing was no higher in two runs and 0.12 ms higher in the replacement run, which
also drew the most power, 26.0 mW against at most 19.2 mW, and was preempted most, 18,357
involuntary context switches against 4,111 to 9,700 without the reader; that run had both the reader
and the raised load beside it, so it does not tell which raised them. The first run of each, at a
one-minute load under 1.5, differ by 0.14 points, 2.17% against 2.31%, while about 380 of the second
run's 727 forks were the reader's own. No tick slipped in any run, and ticks started 3.1 to 5.6 ms
late on average with the reader against 5.1 to 6.0 ms without. The reads beside the collector took
22.3 to 22.6 ms at p95, and 73.8 ms at most in the replacement run.

*Measured* again the same day, 15:00 to 15:17, the same way on the same binaries but with
`/usr/sbin/purge` run as root at second 58 before each run, so that the collector too started from
an empty cache, with the collector and the reader run as the user, alternated none, reads, reads,
none, none, reads (`final-runs/reads-beside-collector/cold/`). The purge is before each run, not
each read, since a purge each second would empty the collector's cache as well. The disk read 2.9 to
3.2 GB over each run with the reader, which read 1.8 GB, against 2.7 and 1.5 GB without it, the Mac
refilling its cache after the purge. The third run without the reader is left out under the
benchmark rule, its one-minute load having reached 4.03; it took 2.05% of a core and peaked at 43.3
MB while other work forked 15,102 times and it dropped 2,654 starts. By the collector's own report,
with 125, 125 and 124 reads in the runs with the reader:

| Reader, purge before each run | Forks the collector saw | Share of a core | Sealing, ms of CPU a second | Appending | Power | Peak footprint |
|---|---|---|---|---|---|---|
| None | 9,682, 10,660 | 2.41%, 2.47% | 1.37, 1.24 | 0.62, 0.66 | 23.1, 20.9 mW | 36.9, 36.6 MB |
| An hour a second, eight threads | 3,319, 3,029, 8,442 | 1.99%, 2.03%, 2.31% | 1.03, 1.11, 1.39 | 0.49, 0.56, 0.63 | 26.5, 20.2, 20.4 mW | 28.6, 28.6, 38.8 MB |

With the reader, the collector's share of a core was lower in each run than in either run without
it, its appending lower in two runs and 0.01 ms above in the third, its sealing within 0.02 ms of
the higher run without it, its footprint at most 1.9 MB above, and its power 3.4 mW above in one
run. Both confounders run the same way as the result: other work forked a quarter to a third as
often in two runs with the reader, net of the reader's own processes, and the one-minute load peaked
at 1.40 to 2.15 with the reader against 2.28 and 3.18 without it. So this set shows no cost of the
reads to the collector and bounds none. No tick slipped, and ticks started 3.2 to 5.6 ms late on
average with the reader against 3.4 and 5.4 ms without. The reads took 20.0 to 20.3 ms at p95 and
23.2 ms at most.

Neither set measured the collector's missed processes against the reads, since the reader's own
short-lived processes are the kind a collector misses. Both read a generated recording, not the one
the collector was writing.

### The lines' summaries

The seal summarizes each line a chart draws of the whole Mac into the minute file, and the builds
merge them into the hour and day files (docs/recording-format.md, The minute file). *Measured* on
2026-12-07 on this Mac (MacBook Pro Mac17,8, M5 Pro, 18 cores, on AC power), the build of 0fcdadfe,
which summarizes every line, against b52f398e, the build before the lines' summaries, both optimized with
assertions on, each run of the collector's files mode with every source on (TASK-224.2's evidence
`measure-2026-12-07/`).

**An hour at rest.** Both builds recorded side by side from 20:58:30 to 22:04, so each built the
wall hour 20Z whole from its own minute files. The one-minute load was 5.86 at the start, from
other work that ended in the first minutes, and 1.77 at the end. Each forked about 39,840 times.

| | b52f398e | 0fcdadfe |
|---|---|---|
| Minute file, mean | 402,760 B | 411,984 B |
| Its header | 27,139 B | 28,738 B |
| Its columns, mean | 840.7 | 890.6 |
| Hour file 20Z | 20,751,048 B | 21,004,171 B |
| Its header and columns | 11,502 B, 275 | 14,702 B, 375 |
| A day file built from that hour | 1,552,992 B | 1,568,644 B |
| Its header and columns | 9,294 B, 275 | 12,494 B, 375 |

- A minute file holds 50 line columns, 7,719 B of them stored together a minute and 11,873 B
  decompressed, and a directory 1,600 B longer, 50 entries of 32 B. That is about 9.3 KB a minute,
  13.4 MB a day.
- The hour file's line columns hold 327,530 B at the ten-second level and 68,031 B at the minute
  level, and its directory 100 more entries, 3,200 B, about 0.40 MB an hour, 9.6 MB a day. The
  other columns of the two hour files differ by about 150 KB the other way, since the two
  collectors read different processes in different ticks.
- The day file built from the one hour holds 15.7 KB more. Scaled to 24 hours, about 0.3 MB,
  *computed*.
- So the lines add about 23 MB to a day of about 1.08 GB at rest, *computed* from these files by
  scaling a minute by 1,440 and the hour by 24.

The collector's CPU, from `ps -o time=` once a minute over the 45 minutes sampled, and from
`/usr/bin/time` over the whole run, counting its builder processes:

| | b52f398e | 0fcdadfe |
|---|---|---|
| A minute, lowest and highest | 2.383 to 2.733% | 2.400 to 2.695% |
| The whole run | 2.59% | 2.60% |
| Sealing, ms of CPU a second | 1.03 | 1.07 |
| The builder processes, ms a second | 0.22 | 0.24 |
| Peak footprint | 38.1 MB | 38.6 MB |

**At 1,000 forks a second**, one process forking 1,000 times a second, the minute the format's
CPU budget of 5% of a core is gated on, 330 s a run, the two builds side by side beside one
forker and then each alone, alternated:

| Run | Load at start | A minute, lowest and highest | Whole run | Sealing, ms a second | Peak footprint |
|---|---|---|---|---|---|
| Side by side, b52f398e | 1.77 | 4.683 to 5.333% | 4.89% | 2.49 | 45.4 MB |
| Side by side, 0fcdadfe | 1.77 | 4.667 to 5.300% | 4.88% | 2.51 | 45.8 MB |
| Alone, b52f398e | 0.58 | 3.967 to 4.183% | 4.13% | 2.00 | 40.7 MB |
| Alone, 0fcdadfe | 2.12 | 3.965 to 4.183% | 4.22% | 2.43 | 41.3 MB |
| Alone, b52f398e | 3.02 | 3.875 to 4.117% | 4.12% | 2.39 | 40.6 MB |
| Alone, 0fcdadfe | 2.28 | 4.117 to 4.250% | 4.23% | 2.43 | 46.4 MB |

- The highest minutes side by side, 5.333% and 5.300%, are the minute the forker fell behind and
  caught up at up to 1,601 forks a second, so both builds passed 5% of a core in it. Alone, every
  minute of both builds stayed under 4.3%.
- The lines add about 0.04 ms of sealing a second at rest and up to 0.4 ms under forks, within the
  two base runs' own spread of 2.00 to 2.39 ms.
- The forks split minutes into more parts, seven in six minutes side by side. A part of one second,
  where a minute split late, held 47 line columns of 1,884 B and a header 1,504 B longer, about
  3.4 KB, which each part carries again.
- The first run alone, of 0fcdadfe, is left out under the benchmark rule, since other work took the
  one-minute load to 14 during it.

**Generated minutes.** `recording_bench seal` writes and seals generated minutes of a given count
of processes, a quarter changing each second, through one writer, reader and encoder made at its
start. Its minutes split into the parts the collector writes, 131,072 process rows each. Each run
once, alternated:

| Processes | Parts a minute | b52f398e | 0fcdadfe |
|---|---|---|---|
| 1,000 | 1 | 58 ms, 58 ms | 63 ms, 60 ms |
| 18,500 | 9 | 1,600 ms, 1,579 ms | 1,651 ms, 1,626 ms |

`recording_bench generate` builds an hour from those minutes and a day from 24 copies of the hour
in its own process, once a run:

| Processes | | b52f398e | 0fcdadfe |
|---|---|---|---|
| 1,000 | the hour | 520 ms, 559 ms | 584 ms, 558 ms |
| 1,000 | the day | 1,584 ms, 1,657 ms | 1,677 ms, 1,644 ms |
| 1,000 | minute, hour and day files | 790,955 B, 10,061,524 B, 1,088,837 B | 798,419 B, 10,344,063 B, 1,140,065 B |
| 18,500 | the hour | 5,442 ms, 5,741 ms | 5,541 ms, 5,829 ms |
| 18,500 | the day | 6,819 ms, 7,364 ms | 6,872 ms, 7,297 ms |
| 18,500 | minute, hour and day files | 16,654,817 B, 29,594,855 B, 6,843,626 B | 16,685,660 B, 29,667,254 B, 6,870,252 B |

At 18,500 processes a minute takes nine parts, so an hour holds about 531 and a build reads the
first 120, the hour's bound, and counts the rest left out. The figures at 18,500 and 28,384
processes under The recording's files measured came from minutes holding only their first part's
seconds, about 7 and 4 of 60, since the bench then wrote a minute's first part alone.

**The builder process** on the same generated recordings, `recording_build` as the recording
process starts it: the hour from the first 120 of its minute parts with the rest counted as left
out, and the day from yesterday's 24 hour files, each once, by `/usr/bin/time -l`, at a one-minute
load of 3.1 to 3.9:

| Processes | Build | b52f398e | 0fcdadfe |
|---|---|---|---|
| 18,500 | the hour, 120 of 531 parts | 7.04 s, 39.3 MB | 6.83 s, 39.3 MB |
| 18,500 | the day | 7.34 s, 19.4 MB | 7.73 s, 19.4 MB |
| 28,384, every one changing | the hour, 120 of 885 parts | not run | 9.39 s, 42.7 MB |
| 28,384, every one changing | the day | not run | 7.26 s, 20.6 MB |

At 18,500 processes the hour left out 1,845 App counts and 3,633 group counts past the 4,096 a
file keeps, and at 28,384 3,182 and 6,046. The slowest build, 9.4 s, is under a twelfth of the
120 s the recording process waits for a builder.

`recording_bench seal` of 28,384 processes, a quarter changing, fifteen parts a minute, took 3,445
and 3,395 ms a minute against 3,433 and 3,480 ms, and peaked at 33.3 to 33.4 MB on both builds.

### A chart's lines on a recording the collector wrote

*Measured* on 2026-12-08 on this Mac (MacBook Pro Mac17,8, M5 Pro, 18 cores), beside the
installed app's collector, at a one-minute load of 1.1 to 1.7. A collector and hour builder built
from 5993ba85 recorded this Mac into a recording of its own from 02:41 to 04:05 UTC, with a restart
at 03:00, about 576 processes a tick. So the wall hour 03Z holds 60 sealed minutes and an hour file
of 20.9 MB built from them, and 02Z holds 19 minutes and their hour file. `recording_bench lines`,
built from 47743e49, read the Overview's 18 lines of the whole Mac through the crate's reader, 20
runs a row. It split the range among the threads at the bounds of the files its level reads,
moving each equal share's start back to the bound before it. A cold run read a fresh copy of the
range's days written through `F_NOCACHE`, and a warm run read the recording itself:

| Range, plot | Level | Files | Threads | Cold, p50 | Cold, p95 | Warm, p50 |
|---|---|---|---|---|---|---|
| The hour 03Z, 568 px | Second | 61 | 1 | 67.3 ms | 68.3 ms | 20.9 ms |
| | | | 2 | 36.7 ms | 38.2 ms | |
| | | | 4 | 22.1 ms | 22.8 ms | |
| | | | 8 | 15.7 ms | 16.8 ms | 8.3 ms |
| 02:41 to 04:05, 84 px | Minute | 7 | 1 | 11.9 ms | 12.8 ms | 3.1 ms |
| | | | 2, 4 or 8 | 11.1 to 11.3 ms | 12.2 to 12.7 ms | 3.1 ms |
| | | | 64 | 10.0 ms | 11.2 ms | |

- The hour at the second level reads the hour's 60 minute files and the shorter file the first run
  sealed for 03:00 when it stopped. Eight threads read it in under a quarter of one thread's time
  cold, and in two fifths of it warm, so most of a cold read on one thread waits for the disk one
  file at a time, as on generated files (The recording's files measured).
- The longer range reads seven files: the hour files of 02Z and 03Z, and 04Z's four minute files
  and its open file. At the minute level the bounds are the hours, 03:00 and 04:00. On two to eight
  threads every share's start falls back to 03:00, so the range splits in two, 19 minutes and 65,
  and a second thread saves under a millisecond. On 64 a start passes 04:00 and the range splits in
  three, read in 10.0 ms at p50 against 11.7 ms on one thread in the same session. That row ran
  later on 2026-12-08, at a load of 1.2 to 1.6, on the bench built from cf5540ba, which changed no
  read this range makes.
- Not measured: a day or more on a recording the collector wrote, since this one holds 85 minutes,
  a cold read after `purge` rather than a copy through `F_NOCACHE`, which on generated files was
  slower on one thread (The recording's files measured), each App's seconds and the other pages'
  lines, and a read beside a heavy build.

### A minute file read cold, one column at a time or loaded

*Measured* on 2026-12-11 on this Mac, on the newest 60 minute files of a recording a collector
built from this tree wrote, which list about 6,416 processes each, 444 KB a file on average. A
probe program built on the crate before 41cfe153 decoded each file through the crate's minute
decoder, on one thread, cold from a fresh copy written through `F_NOCACHE` and warm as the best
of five:

| Read of one minute file | Reads | Bytes read | Cold | Warm |
|---|---|---|---|---|
| Every column, each read apart | 686 | 311 KB | 33 ms | 4.48 ms |
| Every column, after one load of them all | 2 | 447 KB | 4.74 ms | |
| The App table and the Overview's four App columns, loaded | 2 | | 1.46 ms | 1.15 ms |
| The process columns an App's groups sum, loaded | 2 | | 1.60 ms | 1.18 ms |

- Read apart from a copy through `F_NOCACHE`, a file waits on the disk once per column past its
  first 64 KiB: 839 of a file's 849 columns lie there. The Overview's read at the second level,
  the whole-Mac readings with their labels and the App columns, made 654 reads a file, and a
  ten-second read of every summarized reading and line made 135.7 a file over 137 columns. So an
  hour of such copies took about 2.0 s on one thread, against about 0.29 s loaded.
- That cost does not reach the app. On this Mac at about 1,100 processes, a test build with the
  loads (d56dda5c) and one with 41cfe153^..902f81bd reversed on it took turns on one recording, in
  two rounds each. Each show followed a hide during which the window opened another page, so the
  reader held no minute of the shown page's 15 minutes, and a `purge` of the file cache. The
  first frame's render started, in ms:

  | Show at 15 minutes | Reads apart | Loaded |
  |---|---|---|
  | Overview, after `purge` | 42.5 to 67.6 | 36.4 to 61.5 |
  | Overview, cache warm | 16.5 to 27.6 | 11.4 to 16.4 |
  | Apps, Brave by process, after `purge` | 40.2 to 90.0 | 43.8 to 98.7 |

  The ranges overlap, so the loads changed no show this could resolve. A show after `purge` read
  17 to 37 MB from the disk, the app's own code with the files, and cost about 30 ms more than a
  warm one. A likely reason, not tested, is that the kernel reads ahead of a file read through the
  cache, so the reads after the first find the file's bytes in memory, while `F_NOCACHE` turns
  readahead off.
- The reads load each step's columns at once all the same (recording-format.md, Reads), as the
  format meant them to. Keeping each process group's seconds in columns of their own, so the Apps
  page would decode no process rows, was ruled out: ten measures' group columns came to about
  112.6 KB a file, a quarter of it, which would take a heavy day, already 1.41 to 1.43 GB, past its
  1.5 GB budget.
- Not measured: a show after a real hide of an hour, in which macOS may also compress or swap the
  app's memory, which `purge` leaves alone.

### The recording process's footprint

*Measured* on 2026-12-02 on this Mac (Apple M5 Pro) with `/usr/bin/time -l`, whose peak memory
footprint is the kernel's lifetime peak, on the collector's files mode with every source on
(IOReport, SMC, battery, disks, interfaces, system readings, coalitions and events, as the ring
takes them), `collector --files PATH --seconds 135`, built optimized with assertions on
(`CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true`), recording into a new recording, with two seal
passes and the builder process apart:

| Run | Processes | Load average, 1 minute, every 15 s | Peak footprint | CPU |
|---|---|---|---|---|
| 1 | 1,034 to 1,039 | 2.80 to 4.32 | 46.0 MB | 0.42 s user, 2.31 s system |
| 2 | 1,029 to 1,035 | 2.41 to 3.38 | 36.5 MB | 0.36 s user, 2.01 s system |

Run 1's load passed 4 twice, so run 2 is the figure under the benchmark rule. Run 1 also forked
more: its whole minute file took 837 KB against run 2's 457 KB. Both are under the 64 MiB cap,
67.1 MB, with 21 MB to spare at the higher. The tables the fill keeps from tick to tick (each
pid's counters, creation and program, each interface, disk, core and coalition) are zeroed memory
touched only as far as the pids and instances a run reads, so the footprint grows with the
spread of pids the run meets, which fits run 1's higher figure without being measured apart.

An earlier run on 2026-12-02, before the files mode filled IOReport, SMC, battery, disk,
interface, coalition and event readings, peaked at 28 MB beside 1,030 processes.

On the build that ships, c7d7156c, the files mode peaked at 27.4 and 33.2 MB at rest beside about
590 processes and at 53.1 MB at the most, at 1,000 forks a second, 14.0 MB under the cap
(*measured* on 2026-12-04, The recording process against today's collector, On the build that
ships).

### The recording process against today's collector

**On the build that ships.** *Measured* on 2026-12-04 on this Mac (MacBook Pro Mac17,8, M5 Pro, 18
cores, macOS 27.2.1, on AC power) with one build of c7d7156c, optimized with assertions on, the
files mode and today's collector (the ring mode of the same build, which starts the recorder, the
collector and the persister as the app does) run one after the other, two runs of 130 s at each
load, under `/usr/bin/time -l`, beside the installed app's collector, recorder and persister, so
every figure is an upper bound (TASK-223's evidence `final-runs/f26/` on the board, the commands
in `runs.sh.txt`). Each run started once the one- and five-minute load averages were under 4 with
no compiler running, and the one-minute load stayed between 0.5 and 4.3. Both walk the pids past
the newest one known (How the collector finds new processes). A share is the collector's own, from
its report; whole is every process of the run by `/usr/bin/time`.

| | At rest | 100 forks a second | 1,000 | 1,744, two generators |
|---|---|---|---|---|
| Today's collector, share of a core | 2.45%, 2.19% | 3.15%, 3.17% | 3.77%, 3.51% | 5.24%, 4.93% |
| Recording process, share | 2.49%, 2.32% | 3.21%, 3.49% | 3.79%, 4.11% | 5.55%, 5.36% |
| Today's three processes, whole | 3.09%, 2.84% | 3.76%, 3.80% | 4.46%, 4.20% | 6.15%, 5.80% |
| Recording process, whole | 2.58%, 2.42% | 3.35%, 3.61% | 3.89%, 4.22% | 5.65%, 5.46% |

The gate holds: at 1,000 forks a second the recording process took 3.79% and 4.11% of a core by its
report and 3.89% and 4.22% whole, against today's three processes' 4.46% and 4.20%. The 4.11% run
met a burst of this Mac's own forks that filled a tick's event list (1,919 starts dropped), as did
today's collector's first run at rest (1,332), its first at 1,000 (4,599) and its first at 1,744
(3,413), and the recording process's second at 100 (1,471) and first at 1,744 (677).

Each source in ms of CPU a second, today's collector first and the recording process second:

| Source | At rest | 100 forks a second | 1,000 | 1,744 |
|---|---|---|---|---|
| scans | 1.86, 0.12; 0.41, 0.11 | 3.44, 2.93; 2.90, 3.68 | 5.56, 4.60; 4.73, 6.12 | 8.98, 8.09; 9.11, 7.93 |
| events | 0.67, 0.10; 0.23, 0.09 | 1.75, 1.60; 1.58, 1.81 | 7.87, 7.56; 7.56, 7.99 | 11.23, 10.77; 11.20, 10.94 |
| start reads | 0.26, 0.05; 0.10, 0.04 | 2.10, 1.78; 2.00, 1.87 | 5.31, 5.17; 5.30, 5.32 | 8.63, 8.61; 8.52, 8.47 |
| watches | 0.37, 0.02; 0.11, 0.02 | 1.06, 0.94; 0.95, 1.07 | 3.54, 3.10; 3.41, 3.31 | 5.46, 5.27; 5.45, 5.26 |
| exit reads | 1.02, 0.02; 0.32, 0.02 | 1.17, 0.75; 0.97, 1.13 | 2.01, 1.75; 1.87, 2.56 | 3.32, 3.13; 3.46, 3.08 |
| processes | 8.72, 8.73; 9.57, 8.72 | 9.54, 10.12; 9.40, 9.89 | 4.95, 4.71; 4.88, 4.73 | 5.03, 4.58; 4.87, 4.84 |
| coalitions | 2.89, 2.85; 3.20, 2.85 | 3.08, 3.14; 3.11, 3.13 | 1.56, 1.45; 1.59, 1.47 | 1.69, 1.51; 1.57, 1.65 |
| ioreport | 6.89, 7.87; 7.41, 8.00 | 7.26, 8.02; 7.37, 7.99 | 4.86, 4.80; 4.83, 4.78 | 5.33, 4.73; 4.81, 5.03 |
| disks | 0.70, 0.96; 0.85, 1.00 | 0.75, 0.97; 0.75, 0.95 | 0.30, 0.28; 0.30, 0.27 | 0.30, 0.28; 0.29, 0.29 |
| ring | 0.15, 0.16; none | 0.16, 0.16; none | 0.16, 0.15; none | 0.22, 0.22; none |
| appending | none; 0.64, 0.61 | none; 0.68, 0.74 | none; 0.68, 0.71 | none; 0.93, 0.89 |
| sealing | none; 0.96, 0.64 | none; 1.14, 1.22 | none; 1.14, 2.23 | none; 3.11, 3.01 |
| unattributed | 0.28, 0.13; 0.25, 0.21 | 0.47, 0.44; 0.48, 0.55 | 1.24, 1.19; 1.19, 1.30 | 1.84, 1.80; 1.84, 1.80 |

The walk took the scans at 1,000 forks a second from the 17 to 23 ms a second of the rescan on
93314941 (After the seal came back, below) to 4.6 to 6.1, which is why both collectors now sit
under the gate. Sealing at 1,000 and 1,744 forks a second, 1.1 to 3.1 ms a second, is the recording
process's largest cost of its own. Whole, today's three processes took more than the recording
process in seven of the eight pairs of runs, by up to 0.57 points of a core, and 0.02 points less
in the eighth, the recording process's run at 1,000 forks a second that a burst joined.

Peak footprint in MB, the recording process by `/usr/bin/time`, today's collector and persister by
their own sampled maximum:

| | At rest | 100 forks a second | 1,000 | 1,744 |
|---|---|---|---|---|
| Recording process | 33.2, 27.4 | 34.8, 44.5 | 42.2, 53.1 | 51.2, 42.3 |
| Today's collector | 73.3, 54.7 | 73.4, 60.8 | 113.6, 102.5 | 148.0, 138.4 |
| Today's persister | 94.9, 69.7 | 93.5, 81.7 | 133.8, 127.6 | 170.0, 166.2 |

The recording process stayed under the 64 MiB cap, 67.1 MB, in every run, by 14.0 MB at the
highest, a run at 1,000 forks a second that a burst of this Mac's own joined.

**Processes missed** on the same build, from pairs run side by side beside the same generators, so
that the files mode of c7d7156c, which walks, and the files mode of d7cb013b, which rescans after
every wake that carries a fork, met the same processes, each pair once the pids had room for it
(`pairs.sh.txt`, `pid_room`):

| | Walk (c7d7156c) | Rescan (d7cb013b) |
|---|---|---|
| At rest, 130 s | 11 of 3,047, 10 of 1,024 | 5 of 3,045, 8 of 1,022 |
| 100 forks a second, 130 s | 92 of 13,248, 63 of 13,471 | 87 of 13,248, 58 of 13,469 |
| 1,000 forks a second, 60 s | 226 of 60,371, 235 of 60,555 | 221 of 60,366, 233 of 60,553 |
| 1,744 forks a second, 30 s | 346 of 52,818, 406 of 52,944 | 349 of 52,827, 402 of 52,940 |

The walk missed within 6 processes of the rescan in every pair, more in seven of the eight: 0.37 to
0.39% of the processes started at 1,000 forks a second against 0.37 to 0.38%, and 0.66 to 0.77% at
1,744 against 0.66 to 0.76%, within the experiment's bound of the rescan's count times 1.1 plus 10
(How the collector finds new processes). Beside this Mac's own builds, in a pair of 180 s at a load
of 6.2 falling to 3.1, the walk missed 3,277 and the rescan 3,315 of the same 40,886 processes, most
of both dropped from ticks whose events passed the 16,384 a tick keeps (`final-runs/miss-pairs/`).

A pair's CPU is not the walk's: beside the rescan, the walk's scans took 31 to 32 ms a second at
1,000 forks a second and 43 to 50 at 1,744, against 4.7 to 9.1 alone, while beside a second walk
they took 9.1 to 10.4 at 1,744 (`final-runs/f26/region/`, runs of 30 s). A program that lists every
pid about 1,700 times a second makes each pid the walk asks about cost about five times as much,
which fits contention on the kernel's process list, though the kernel's side was not looked at.
Where the walk started in the pids just past their wrap, 7,810 and 8,183, or past 46,000, it cost
the same, 3.33 to 3.47% of a core at 1,000 forks a second.

**Earlier builds.** *Measured* on 2026-12-02 on this Mac (MacBook Pro Mac17,8, M5 Pro, 18 cores,
macOS 27.2.1, on AC power) with one build of 12de17d2, optimized with assertions on
(`CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo build --release`), since the files mode
exists only where assertions are on. Today's collector ran on a ring and a recording of its own
(`collector --ring NAME --ring-directory DIR --recording DIR --seconds N`, which starts the
recorder, the collector and the persister as the app does), and the files mode on a new
recording (`collector --files DIR --seconds N`), each under `/usr/bin/time -l`, one after the
other. Each figure of a source and of a run's share of a core is from the run's own report
(`collector::run_report`), which leaves out its first tick, and the process's whole CPU is from
`/usr/bin/time`, which counts the children it waited for. The installed app's collector, recorder
and persister ran beside every run, and every run started only once the one-minute load average
was under 4; it stayed between 0.19 and 3.71, with no build running. Every figure is an upper
bound. Both collectors rescanned the pid list after every wake that carries a fork, the default
until 038f3845.

**At rest**, two runs of five minutes each, about 700 processes:

| | Today's collector | Recording process |
|---|---|---|
| Collector's share of a core, from its report | 2.54%, 2.53% | 2.67%, 2.69% |
| Whole, with every process of the run | 3.08%, 3.08% (collector, recorder, persister) | 2.71%, 2.74% |
| processes, ms of CPU a second | 11.19, 11.22 | 11.15, 11.20 |
| ioreport | 8.07, 8.01 | 8.05, 8.04 |
| coalitions | 3.39, 3.42 | 3.40, 3.44 |
| disks | 1.00, 1.00 | 1.00, 1.00 |
| scans | 0.41, 0.37 | 0.33, 0.47 |
| interfaces | 0.37, 0.37 | 0.37, 0.38 |
| system | 0.24, 0.24 | 0.24, 0.24 |
| smc | 0.23, 0.23 | 0.23, 0.22 |
| ring | 0.12, 0.12 | none |
| appending | none | 0.64, 0.65 |
| sealing | none | 0.85, 0.84 |
| every other source and the unattributed rest | 0.38, 0.36 | 0.42, 0.45 |
| Peak footprint | collector 61.4 and 59.4 MB, persister 82.3 and 78.3 MB | 38.5 and 40.8 MB |
| Processes missed | 13 of 2,606, 7 of 1,337 | 16 of 1,415, 11 of 2,663 |

The reading itself costs the same in both, since both read every source the same way. The
recording process adds appending, 0.65 ms a second, and the seal thread's passes, 0.85 ms a
second over five minutes, and drops the ring, 0.12 ms, the recorder and the persister, so it
takes 0.34 to 0.37 points of a core less than today's three processes together. It wrote 2.33
and 2.16 MB to disk in its five minutes; no hour ended in either, so no builder ran.

**With one process forking** at a steady rate, each child living 6 ms (`forkrate RATE SECONDS 6`
started 2 s before a collector run of 60 s), two runs each:

| Forks a second | Today's collector | Recording process | Recording process, peak footprint |
|---|---|---|---|
| 100 | 3.51%, 3.86% | 3.95%, 4.01% | 39.8, 36.0 MB |
| 1,000 | 5.19%, 5.27% | 5.34%, 5.44% | 55.4, 64.5 MB |
| 1,528, the most one generator reached when asked for 1,744 | 6.79%, 6.84% | 7.03%, 7.02% | 54.7, 63.6 MB |
| 1,744, from two generators of 872 | 7.68%, 7.63% | 7.69%, 7.81% | 62.9, 58.8 MB |

The shares are each collector's own, from its report. Rescanning after every fork is most of
the growth: scans took 8 ms of CPU a second at 100 forks a second, 20 ms at 1,000 and 32 to 34
ms at 1,744, in both collectors. The whole recording process at 1,000 forks a second, by
`/usr/bin/time`, took 5.57% and 5.67% of a core, and today's three processes 5.84% and 5.91%.

**The gate failed.** The card asks for the recording process within 5% of a core at 1,000 forks a
second, and on this build it took 5.34% to 5.44% over a minute, 5.38% to 5.52% over 20 seconds, as
an upper bound beside the installed app's collector. Today's collector, measured the same way, took
5.19% to 5.27%, so the recording process inherits the overage from the rescan, not from its files:
its appending and sealing took 1.9 ms a second at 1,000 forks a second. The rescan interval this
document measured above, at most once every 5 ms, took the minute holding a 30-second burst of 1,744
forks a second from 4.87 to 5.04% of a core down to 2.74 to 2.78%, with no child missed in the
probe. The files mode, like today's collector, rescanned after every wake on this build, and the
interval at a steady 1,000 was not measured. The walk that replaced the rescan in 038f3845 brought
the recording process under the gate: 3.79% of a core at 1,000 forks a second, none of five runs
over 5% (How the collector finds new processes).

**What a rescan costs, and why the gate fails while every fork rescans.** *Measured* on
2026-12-02 on the build of 0bf59649, the seal in the builder process, beside the installed app's
collector, so each figure of the collector is an upper bound. A wake that carries a fork
rescans once, and at a steady 1,000 forks a second each fork comes in a wake of its own, so the
recording process listed every pid 988 to 1,042 times a second. The rescan's CPU is nearly all
the listing: `sample` of the files mode at 1,000 forks a second put 373 of the main thread's
850 busy samples in `proc_listallpids` and 25 in comparing the listing with the known pids. A
listing walks every process the kernel holds, about 1,070 on this Mac, and a probe that only
listed (a C program run from a scratch directory, nothing kept) took:

| Listing | Per call |
|---|---|
| back to back, nothing else running | 9.4 to 10.4 µs |
| once a millisecond, nothing else running | 43.6 µs |
| once a millisecond, beside one process forking 1,000 times a second | 19.4 µs |
| `proc_listchildpids` of one parent, back to back | 9.0 to 9.2 µs |

A listing spaced a millisecond apart pays a cache miss for most of the processes it walks, and
listing one parent's children walks them all too, so no narrower listing is cheaper. In the
collector the rescan cost 19.9 µs in slice 5's runs, 25.5 µs and 28.4 µs in two runs this evening
while this Mac was in use, and 120 µs at 100 forks a second, where the core idles between forks. At
1,000 forks a second the recording process spent 33.7 to 35.2 ms a second on everything but the
scans, of which 18 to 20 ms went on each fork's other work (its events 8.5, its start read 5.9, its
watch 3.6 and its exit read 2.6 ms a second in the run of 6.48%). The gate's 50 ms a second leaves
the scans about 15 ms, 15 µs a rescan, which only a listing back to back on a warm cache meets.
While every wake that carries a fork rescans, a steady 1,000 forks a second costs this Mac 2.0 to
3.0% of a core in listings alone, and the recording process took 5.34% to 6.48% in three runs, 6.13%
in a fourth on the build of 22291786, and 6.02% in a fifth under `sample`. Nothing else a fork costs
is large enough to make up the difference: the meter's two clock reads around each measured step
cost 115 to 137 ns each, 1.4 to 1.6 µs a fork, and the watch reads a process's creation once more
after its start read has read it, about 1 µs.

**CPU by source with the seal in the builder.** This build is history: fd19cb90 reverted it, and the
build with the seal back in the recording process is measured under After the seal came back, below.
*Measured* on 2026-12-02 with a build of 22291786, optimized with assertions on, in runs of 130
seconds under `/usr/bin/time -l`, beside the installed app's collector, so every figure is an upper
bound. Since this build the process's report leaves the seal out, since the builder process does it,
and the decision's budget is of recording and collection together, so the gate's figure is the
process's share and the builder's. Each source is in ms of CPU a second, from each run's report:

| | At rest | 1,000 forks a second | 1,000, joined by another program | 1,744 from two generators | 1,744 again |
|---|---|---|---|---|---|
| One-minute load average at start and end | 3.65, 2.22 | 3.48, 4.00 | 2.04, 18.91 | 3.72, 3.66 | 3.68, 3.75 |
| Process's share of a core | 2.51% | 6.13% | 10.33% | 8.85% | 8.52% |
| Builder processes | 0.94 | 1.40 | 2.25 | 1.69 | 1.74 |
| Process and builder together | 2.60% | 6.27% | 10.56% | 9.02% | 8.69% |
| scans | 0.23 | 27.03 | 55.95 | 42.38 | 39.28 |
| events | 0.08 | 8.12 | 9.78 | 12.14 | 12.05 |
| start reads | 0.03 | 5.58 | 8.92 | 9.24 | 9.01 |
| watches | 0.02 | 3.59 | 5.34 | 5.93 | 5.85 |
| exit reads | 0.02 | 2.18 | 5.34 | 3.14 | 3.52 |
| processes | 10.52 | 5.61 | 6.63 | 5.66 | 5.53 |
| coalitions | 3.69 | 1.84 | 2.21 | 1.88 | 1.83 |
| ioreport | 7.84 | 4.76 | 4.93 | 4.75 | 4.74 |
| appending | 0.70 | 0.65 | 0.94 | 0.86 | 0.86 |
| sealing | 0.05 | 0.03 | 0.05 | 0.04 | 0.04 |
| every other source and the unattributed rest | 1.97 | 1.90 | 3.25 | 2.49 | 2.42 |

The gate fails on this build too: at 1,000 forks a second the process took 6.13% of a core and
6.27% with the builder, a rescan costing 26 µs. In the other run at 1,000 about 50,000 forks of
another program joined, 185,958 forks against 133,772, and the load average reached 18.91, so its
10.33% measures that load rather than the gate, with a rescan costing 42 µs. At 1,744 forks a
second the process took 8.85% and 8.52%, against 7.69% and 7.81% on 12de17d2, its scans 39 to 42 ms
a second against 32 to 34, a rescan costing 22 to 24 µs.

**Memory under forking.** The recording process's peak footprint reached 64.5 MB at 1,000 forks a
second and 63.6 MB at 1,528, under the 64 MiB cap of 67.1 MB by 2.6 MB at the closest. The pid
tables are touched as far as the pids a run meets, and a run that forks a thousand times a
second meets most of the pid space in a minute, which fits the growth from 38.5 to 40.8 MB at
rest without being measured apart.

**Processes missed** count the processes started between two marker children, less those live at
the first scan, that no event reported. Forking at 1,000 a second or more wraps the pids within a
minute, when no count is given, so the misses at those rates come from runs of 20 seconds as
well:

| Forks a second | Today's collector | Recording process |
|---|---|---|
| At rest, five minutes | 13 of 2,606, 7 of 1,337 | 16 of 1,415, 11 of 2,663 |
| 100, a minute | 39 of 6,213, 44 of 6,663 | 75 of 6,160, 88 of 6,292 |
| 1,000, a minute | 203 of 61,112, and one run wrapped | 485 of 60,625, 465 of 60,620 |
| 1,000, 20 seconds | 217 of 22,064, 190 of 20,407, and one run wrapped | 233 of 20,321, 317 of 20,537, and one run wrapped |
| 1,744, 20 seconds | 498 of 39,573, 344 of 35,361, and one run wrapped | 423 of 35,426, and one run wrapped |

The acceptance's "the fork benchmark misses no more processes than today's rescan" failed on these
counts, which overstate the recording process's misses: its report took the last marker child
after the stop's seal pass, so it counted the processes started during its own stop as missed,
until d7cb013b (How the collector finds new processes). Over a
minute at 1,000 forks a second the recording process missed 485 and 465, 0.80% and 0.77% of the
processes started, against today's collector's 203, 0.33%, so 2.3 times as many, and at 100 a
second 1.2 to 1.4% against 0.6 to 0.7%, about twice. The runs of 20 seconds at 1,000 a second
overlap more, 1.15% and 1.54% against 0.98% and 0.93%, and at 1,744 they do not separate, 1.19%
against 1.26% and 0.97%. In a third
run of 20 seconds at 1,744 a second, this Mac forked 44,130 times in 19 ticks against about
33,100 from the generators, and the recording process missed 4,177 of 47,262, 3,191 of them dropped
because a tick's events passed the 16,384 the tracker keeps a tick (`EVENTS_PER_TICK_MAX`), the
same bound today's collector reads under.

**Why a collector misses processes while every fork rescans.** One thread waits for process events
and reads each tick, so the tracker hears nothing while the tick is read: a child that starts, exits
and is reaped inside that time is in no listing and sends no event. A probe that timed, in the build
of 0bf59649 beside the installed app's collector, each gap from the end of one wait for events to
the start of the next put that time at 24.0 ms a tick on average, 29.5 ms at most, in the files mode
at 100 forks a second, and at 20.3 ms, 24.7 ms at most, in today's collector; the files mode also
fills and appends the second there. A child of `forkrate` lives 6 ms and is reaped within about 10
ms, so a collector misses about the forks of the tick's gap less those 10 ms: at 100 a second, about
1.4 a second in the files mode and 1.0 in today's collector, 84 and 62 a minute against the 75 to 88
and 39 to 44 above. The files mode's longer gap is its own work. It does not explain the minute runs
above, in which the files mode missed about twice what today's collector missed: on a build of
fb36cd1f the gap differed by 0.3 to 0.5 ms a tick, a few misses a minute, and the difference came
from the files mode's report counting the processes started during its own stop, until d7cb013b (How
the collector finds new processes). One more pair, run this evening while this Mac was in use,
missed 75 of 6,429 in the files mode and 216 of 7,046 in today's collector, so conditions move the
counts too, but that one pair at 100 forks a second leaves the gap at 1,000 a second where it was.
The gap is the cause in both: a collector that kept hearing events while it read the tick, on a
thread of its own or by taking the events between the tick's reads, would miss only the children
whose whole life fell inside one read, which is not built.

**An hour of a heavy build.** The recording process recorded for an hour
(`collector --files DIR --seconds 3600`, from 17:11Z) while a clean `cargo build --release
--workspace` of this repository, under `nice -n 10`, ran back to back 31 times. The build is the
workload, so the load average ran from 1.07 to 37.09, past the benchmark rule. This Mac forked
457,323 times in the hour, 127 a second, and the recording process listed about 740 processes a
tick, 737 at its last.

- CPU: 2.71% of a core by the run's report, and 2.73% with the builder, 98.4 s of CPU in 3,600 s by
  `/usr/bin/time`. Scans took 7.26 ms a second, processes 6.63, ioreport 5.53, coalitions 2.22,
  appending 0.43, sealing 0.86, and the builder 0.21.
- Memory: a peak footprint of 77.6 MB, past the 64 MiB cap of 67.1 MB by 10.5 MB. The runs at rest
  and under one process forking stayed under it. Where it went is under the next heading.
- Bytes written: the process wrote 58.2 MB to disk in the hour by its own count, against 56.1 MB of
  minute files it sealed: 61 files, 0.92 MB on average and 2.86 MB at most, so the open file,
  deleted at each seal, added about 2 MB to what reached the disk. The builder wrote, by the size of
  what it built, the hour file of 17Z's 49 minutes, 19.0 MB.
- A day at this rate: 1,440 minute files of 0.92 MB are 1.32 GB and 24 hour files of an hour's
  worth, 23.3 MB each, 0.56 GB, so a day kept would take 1.88 GB, past the 1.5 GB budget, and the
  writes would come to 1.40 GB from the process and 0.56 GB from the builder, 1.96 GB, under the
  4 GiB budget. A day of builds every hour is the worst case, and the hour file's 19.0 MB is near
  twice the 10.2 MB the generated 60% hour took, so the stored budget holds only where most hours
  are quieter than this one.
- The hour build reported 10 columns left out (`left out: inputs 0 columns 10`), which counts
  columns of kept inputs that failed their checks. Rebuilt by hand, each of the 49 minute files
  alone built with none left out, and the 17:43Z minute with either neighbour left 10 out. That
  minute held no battery readings, readings 60 to 69, since the battery is read once a minute and
  that minute's read fell outside it, and the readers answered a reading a file holds no column of
  as a refused column. No data was lost: the neighbour's battery readings were merged. Since
  c7281434 a reading a file holds no column of reads as none, and the three minutes build with
  nothing left out.

**After the seal came back.** *Measured* on 2026-12-03 on this Mac (MacBook Pro Mac17,8, M5 Pro,
macOS 27.2.1, on AC power) with one build of 93314941, optimized with assertions on, the files mode
and today's collector run one after the other as above, under `/usr/bin/time -l`, beside the
installed app's collector, recorder and persister, so every figure is an upper bound
(`evidence/TASK-223/f10-runs/`, the commands in `runs.sh.txt`, `runs2.sh.txt` and
`runs3.sh.txt`). Each run started once the one-minute and five-minute load averages were under 4
and no compiler ran, and listed 546 to 579 processes a tick. Runs of 130 s, three a load for the
files mode and three or four for today's collector; a fourth pair replaced each files run that
another program's forking joined, whose figures are below the tables. A share is the collector's
own, from its report; whole is every process of the run by `/usr/bin/time`, today's recorder,
collector and persister, or the recording process with any builder it waited for.

| | At rest | 100 forks a second | 1,000 | 1,744, two generators |
|---|---|---|---|---|
| Today's collector, share of a core | 1.78 to 2.40% | 3.24 to 3.62% | 4.97 to 5.61% | 6.72 to 7.62% |
| Recording process, share | 2.09 to 2.35% | 3.03 to 3.89% | 4.87 to 5.23% | 6.98 to 8.65% |
| Today's three processes, whole | 2.35 to 3.03% | 3.84 to 4.24% | 5.64 to 6.35% | 7.58 to 8.37% |
| Recording process, whole | 2.19 to 2.45% | 3.16 to 4.01% | 4.98 to 5.32% | 7.09 to 8.74% |

Each source in ms of CPU a second, today's collector first and the recording process second:

| Source | At rest | 100 forks a second | 1,000 | 1,744 |
|---|---|---|---|---|
| scans | 0.45 to 1.24; 0.53 to 1.15 | 7.65 to 10.39; 7.65 to 8.98 | 18.49 to 23.05; 17.04 to 19.32 | 26.57 to 32.32; 26.96 to 38.33 |
| events | 0.14 to 0.26; 0.16 to 0.27 | 1.70 to 1.79; 1.64 to 1.81 | 8.02 to 8.72; 7.85 to 8.69 | 11.45 to 12.25; 11.11 to 12.48 |
| start reads | 0.06 to 0.10; 0.07 to 0.11 | 1.66 to 2.11; 1.50 to 2.04 | 4.77 to 5.52; 4.65 to 4.81 | 7.96 to 8.95; 7.88 to 9.22 |
| watches | 0.04 to 0.10; 0.05 to 0.12 | 0.82 to 1.01; 0.72 to 1.00 | 2.95 to 3.05; 2.53 to 2.98 | 4.71 to 5.14; 4.73 to 5.39 |
| exit reads | 0.09 to 0.44; 0.07 to 0.38 | 0.76 to 1.09; 0.91 to 0.98 | 1.92 to 2.35; 1.79 to 2.26 | 2.96 to 3.55; 2.95 to 3.75 |
| processes | 6.68 to 9.17; 7.11 to 8.64 | 7.42 to 8.82; 6.15 to 9.20 | 4.69 to 4.78; 4.44 to 4.71 | 4.68 to 5.12; 4.56 to 4.83 |
| coalitions | 2.10 to 2.93; 2.43 to 2.71 | 2.46 to 2.77; 2.05 to 2.93 | 1.47 to 1.53; 1.41 to 1.52 | 1.46 to 1.66; 1.45 to 1.64 |
| ioreport | 5.92 to 7.85; 6.50 to 7.55 | 6.50 to 7.78; 5.87 to 7.87 | 4.84 to 4.92; 4.82 to 4.97 | 4.74 to 4.89; 4.77 to 4.84 |
| disks | 0.52 to 0.98; 0.62 to 0.88 | 0.61 to 0.90; 0.51 to 0.96 | 0.29 to 0.30; 0.28 to 0.31 | 0.28 to 0.30; 0.29 to 0.30 |
| ring | 0.12 to 0.15; none | 0.14 to 0.15; none | 0.15 to 0.16; none | 0.20 to 0.21; none |
| appending | none; 0.50 to 0.59 | none; 0.46 to 0.68 | none; 0.66 to 0.69 | none; 0.87 to 0.94 |
| sealing | none; 0.59 to 0.91 | none; 0.89 to 1.16 | none; 1.13 to 2.09 | none; 2.09 to 2.94 |
| unattributed | 0.06 to 0.09; 0.12 to 0.17 | 0.36 to 0.41; 0.35 to 0.47 | 1.13 to 1.24; 1.12 to 1.16 | 1.73 to 1.79; 1.72 to 1.84 |

Interfaces, the SMC, the system's and the whole Mac's readings, the battery and the GPU's clients
took under 0.5 ms a second each in both. The recording process costs what today's collector costs
at every load, within the runs' spread: its appending and sealing, 1.1 to 1.5 ms a second at rest
and 1.8 to 2.8 at 1,000 forks a second, take the place of the ring and of the recorder's and the
persister's work, so the whole process takes less than today's three processes at 1,000 forks a
second. **The gate still failed on this build**: at 1,000 forks a second the recording process
took 5.23%, 5.14% and 4.87% of a core by its report, 5.32%, 5.23% and 4.98% whole, two of three
runs over the 5%, and the rescans were still its largest part, as under The gate failed. The walk
that replaced the rescan in 038f3845 took the scans at 1,000 forks a second from 17.59 to 4.66 ms a
second and the recording process to 3.79% of a core, none of five runs over 5% (How the collector
finds new processes, on the experiment's build of fb36cd1f).

Peak footprint in MB, the recording process by `/usr/bin/time`, today's collector and persister by
their own sampled maximum:

| | At rest | 100 forks a second | 1,000 | 1,744 |
|---|---|---|---|---|
| Recording process | 32.7, 32.7, 28.0 | 33.6, 32.4, 33.0 | 44.9, 44.7, 39.7 | 42.4, 44.8, 41.8 |
| Today's collector | 54.4 to 63.9 | 60.3 to 63.5 | 104.0 to 114.0 | 136.9 to 143.2 |
| Today's persister | 71.7 to 83.4 | 84.1 to 87.3 | 127.5 to 156.0 | 152.5 to 172.1 |

The three files runs another program joined: at rest, about 60,000 of its forks in the run, 663
starts dropped from a full event list and the load average reaching 13.4, the process took 3.86%
and peaked at 57.4 MB, the highest of every run; at 1,000 forks a second, about 45,000 more forks
and a load of 17.1, 9.62% and 53.8 MB; at 1,744, about 26,000 more and a load of 12.3, 12.31% and
50.0 MB. Fifteen minutes beside nine clean release builds of this repository run back to back,
`nice -n 10`, the load average from 3.1 to 34.8 and 141 forks a second: 2.18% of a core by the
report, 2.20% whole, a peak of 52.4 MB, appending 0.40 and sealing 0.84 ms a second. No hour ended
in any run, so no builder ran.

**Processes missed** on the same build, from runs short enough that the pids do not wrap, once a
run's start had moved the pids past their wrap where too few were left (`runs2.sh.txt`, `pid_room`):

| | Today's collector | Recording process |
|---|---|---|
| At rest, 130 s | 28 of 7,218, 28 of 5,901, 7 of 1,393, 10 of 1,942 | 18 of 5,580, 52 of 5,474, 22 of 1,626 |
| 100 forks a second, 130 s | 284 of 15,585, 54 of 18,210, 80 of 15,566 | 134 of 16,024, 184 of 20,433, 70 of 17,530 |
| 1,000 forks a second, 60 s | 186 of 60,378, 189 of 60,374, 190 of 61,104 | 316 of 63,181, 517 of 61,779, 310 of 60,443 |
| 1,744 forks a second, 40 s | 339 of 70,214, 338 of 70,203, 349 of 70,234 | 632 of 70,512, 790 of 71,615, 655 of 70,530 |

At rest and at 100 forks a second the two overlap. At 1,000 forks a second the recording process
missed 0.50 to 0.84% of the processes started against today's 0.31%, and at 1,744 0.90 to 1.10%
against 0.48 to 0.50%, so 1.6 to 2.7 times as many. Those counts are of this build's report, which
counted the processes started during the files run's own stop as missed. With the last marker taken
after the last tick (d7cb013b) the two collectors missed the same, 173 to 216 against 200 to 203 at
1,000 forks a second, and on the walk the recording process missed 180 against the rescan's 176
there (How the collector finds new processes).

### Where a heavy day's bytes go

*Measured* on 2026-12-02 on this Mac (M5 Pro, macOS 27.2.1) with `recording_sizes`
(`recording_files/src/bin/recording_sizes.rs`), which sums each file's columns by group from its
directory without reading them, beside the installed app's collector.

**Why a sealed minute was larger than its open file.** Each process reading had a column of its
absent rows' places and reasons, the places absolute. A process first read, gone or exited has every
counter absent for one reason, so a heavy minute wrote the same places eighteen times. Of the
1.70 MB 17:42Z minute of the hour above, the eighteen absences columns took 820 KB, the process
table 232 KB and the events 184 KB, the last two written a row at a time with absolute pids, unique
ids, starts and event numbers. Under one process forking 1,000 times a second nearly every row is
such a process: an open file of 2,186 KB of the files mode, captured before its seal, sealed to
4,249 KB, of which absences took 2,565 KB, the process table 761 KB and the events 515 KB.

**The change** (docs/recording-format.md, The minute file): one absences column for processes
and one for coalitions, each row with an absent reading written once, as its place's gap from the
row before, a bitmap of its absent readings and their reasons; the process table, the events and
the attributions each value as its change from the one before. The same open files, sealed by the
builder before and after:

| Open files | Before | After |
|---|---|---|
| Four minutes beside clean release builds, 3,279 KB | 3,177 KB | 2,168 KB |
| One minute at 1,000 forks a second, 2,186 KB | 4,249 KB | 654 KB |

Each value the files held is held still; a test reads every row, reason, identity and event back
(`recording_files/src/minute/tests.rs`).

**An hour of heavy builds after the change.** The files mode of f42cc4d7, optimized with assertions
on, recorded `collector --files DIR --seconds 3720` from 21:02Z while a clean `cargo build --release
--workspace` of this repository ran back to back 28 times under `nice -n 10`. This Mac forked
638,339 times, 177 a second, against the 127 of the hour above. The run's CPU, footprint and
processes listed were not recorded.
- Minute files: 62 whole minutes of 564 KB on average, 1.10 MB at most, against 0.92 MB on
  average the hour above.
- The hour file of 21Z's 58 minutes: 21.1 MB, so 21.8 MB for an hour, of which frames took
  17.6 MB, rankings 2.3 MB and whole-Mac summaries 0.95 MB.
- A day at this rate: 1,440 minute files of 564 KB, 0.81 GB, and 24 hour files of 21.8 MB,
  0.52 GB, 1.34 GB kept, under the 1.5 GB budget. The budget is for a day at 1,000 processes,
  and a heavy build here lists about 740, so no day of heavy builds at 1,000 processes was
  measured; the generated files below, of 1,000 processes, keep 0.67 to 1.80 GB a day.
- Writes: the recording process wrote 2.9 MB to disk in the hour by its own count, since an open
  file is deleted at its seal before the system writes most of it out, and the builder wrote, by the
  sizes of the files it sealed and built, 35.1 MB of minute files and the 21.1 MB hour file. A day
  at this rate writes 1.42 GB. Were every open file written out whole, as the 3,279 KB of the four
  captured minutes suggest, about 0.8 MB a minute more, a day would write 2.6 GB, under the 4 GiB
  budget.

**A quarter hour of heavy builds with each App's seconds.** *Measured* on 2026-12-05: the files
mode of 8b9a8ef7, optimized with assertions on, recorded `collector --files DIR --seconds 960` from
16:47:05Z, started once the one- and five-minute load were under 4, while a clean `cargo build
--release --workspace` of the same commit ran back to back under `nice -n 10`, eight builds of 1:44
to 1:56 and a ninth stopped with the run (TASK-223's evidence `final-runs/heavy-quarter-hour/`).
This Mac forked 101,179 times, 105 a second, and the last tick read 609 processes, so this load is
lighter than the hour above, of an earlier commit. The collector took 1.83% of a core with no
slipped tick, sealing 1.05 ms of CPU a second, dropped 269 starts and 269 exits from a full event
list, and peaked at a footprint of 46.6 MB, upper bounds beside the installed app's collector.
- Minute files: 14 whole minutes of 508 KB on average, 412 to 690 KB, of which each App's seconds
  took 51.7 KB, 10.2%, and 7.8 to 12.0% of each minute.
- The hour file of 16Z's 13 minutes, 775 s: 5.93 MB, 27.6 MB scaled to an hour. Rebuilt by the
  builder from the first or the last one to eleven of those minutes, one minute builds 1.22 MB and
  each further minute adds 309 to 475 KB as the builds' phases change, 393 KB on average from the
  second minute to the thirteenth, so straight scaling overstates an hour. That average held for
  the rest of the hour gives 24.4 MB, *estimated*, above the 21.8 MB of the heavier hour above,
  which this run does not explain. An hour file holds no column of each App's seconds, which
  `recording_sizes` confirms on this one.
- A day at this rate keeps 1,440 minute files, 0.73 GB, and 24 hour files, 0.59 GB, 1.32 GB, the
  hour files *estimated*. The hour above with the columns added keeps 1.41 to 1.43 GB, *estimated*,
  at their 51.7 KB a minute or their 10.2% of a minute, under the 1.5 GB budget by 0.07 GB. At the
  12.0% of this run's minute they took most of, it keeps 1.45 GB, and at the 20% they added to the
  generated files below, where most Apps change every second, 1.50 GB, at the budget. Neither run
  reached the budget's 1,000 processes, as the hour above says.
- Writes: the recording process seals each minute itself, and its own count of 8.38 MB is above
  the 7.74 MB of the minutes it sealed, so the count holds them, inferred from the two figures. At
  the run's rate it writes 0.75 GB a day, or 0.79 GB counting 1,440 sealed minutes and the rest of
  its writes at the same rate, and with the builder's 0.59 GB of hour files a day writes 1.34 to
  1.38 GB. Were every open file also written out whole, at the 550 KB of the one open file the stop
  left, a day would write about 0.79 GB more, 2.2 GB, under the 4 GiB budget.
- The stop's pass sealed only the run's last minute and left the minute before it open for the
  next start's recovery, as Which thread seals in docs/recording-format.md describes.

**Generated files** (`recording_bench generate`, 1,000 processes, each changing value drawn at
random): a minute file of 318 KB, 658 KB and 1.08 MB at 5, 25 and 60% changing, and a day of
0.67, 1.19 and 1.80 GB, against 323 KB, 664 KB and 1.09 MB before. The generator's processes live
the whole day, so no row is absent and the change moves them little. Its 60% day stays past the
budget, since its values are random draws that compress worse than a real build's counters; the
real heavy hour is the figure under the budget.

**What remains, not built.** An hour file names each highest by its value, elapsed time, offset,
run, part and tick, the last five properties of the second, written again for each App or group,
measure and span. The elapsed time of a second, a nanosecond count with milliseconds of jitter,
compresses least. Rebuilt from the same 58 minute files with each highest named by its offset
alone, the bytes a table of the hour's seconds and an index into it would take, the hour file took
7.06 MB against 21.1 MB, so a day would keep about 0.99 GB and the tables' few kilobytes an hour. Naming the highests of a
minute's summaries the same way, by their second's index in the minute's seconds column, took four
heavy minutes from 2,168 KB to 2,107 KB, 3%.

### Where the recording process's memory goes

*Measured* on 2026-12-02 on this Mac (M5 Pro, macOS 27.2.1) with a build of 6eeb4fd3 optimized
with assertions on, beside the installed app's collector, so every figure is an upper bound.

**It is pages, not allocations.** The process allocates 242 MiB of address space at startup. A
probe that recorded every allocation of 64 KiB or more found one after it, the seal's whole-Mac
series list fixed below, and the allocator's live bytes and block count stayed the same to the
byte across the first tick (`malloc_zone_statistics`, sampled every 5 ms) while the footprint
rose by 11.8 MB. The footprint is the pages of those buffers that
ticks and seals have touched, which stay touched, so it climbs to the sum of each buffer's
largest use so far, whichever second or minute set it. In a run of 130 seconds at 1,000 forks a
second it was 9.5 MB once started, 23 MB after the first tick, grew about 1.1 MB every 13
seconds as the pids the run met spread, and rose by 9.5 MB within 15 ms at the first seal, of a
part minute, and by 23 MB within 25 ms at the second, of a whole one.

**Reproduced on generated load.** Two runs of 130 seconds with `forkrate` forking 1,744 times a
second from two generators peaked at 68,961,024 bytes, past the cap of 67,108,864, and at
65,635,096. Fifteen minutes beside clean release builds of this repository, seven of them, peaked
at 85.9 MB with the measuring probe in the process.

**Which buffers.** Each allocation of 64 KiB or more was recorded with its call site, and
`mincore` gave its resident bytes (a probe in a scratch build, removed). At the heavy run's
largest seal:

| Part | Resident | Reserved | What fills it |
|---|---|---|---|
| The seal's decoded open file | 30 MiB, 16.6 of it process rows | 62 MiB | every row of the minute at 176 bytes, 18 readings as 64-bit values |
| The seal's minute encoder | 3.5 MiB | 89 MiB, 64 of it two column buffers of 32 MiB | the minute's largest column |
| The second's fill | 11 MiB | 25 MiB | tables of every pid, 99,999 entries each, touched as pids spread |
| The tracker | 7.7 MiB | 8.6 MiB | its tables of every pid, all touched once pids wrap |
| The appender | 8 MiB | 14 MiB | the open file's indexes |
| The second, readers, dictionary | 5 MiB | 42 MiB | one tick's readings, the run's program names |
| Not in buffers | about 12 MiB | | the runtime, stacks, the allocator's own pages |

**Why the cap failed.** A seal decoded the whole minute into 64-bit rows, about 30 MiB at a busy
minute against an open file of 1 to 4 MB, while the acquisition and the appender held about
47 MB, so the process passed the cap at the moment it sealed a busy minute. Marking the seal's
pages free between seals would have stopped one busy minute's pages staying touched, but not the
moment a busy minute was sealed.

**Fixed.** The seal listed a minute's whole-Mac series by gathering every reading of every second,
about 83,400 on this Mac, into a list sized for the 16,384 series a file names, so it allocated
at every seal past the 16,384th reading. It now merges one second at a time and refuses a file
naming more series than a file holds.

**The seal in the builder process.** Since 22291786 the builder process seals each minute, as it
builds hour and day files, so a seal's decoded file and encoder are no longer the recording
process's. *Measured* on 2026-12-02 on this Mac with a build of 22291786 optimized with assertions
on, under `/usr/bin/time -l`, beside the installed app's collector, so every figure is an upper
bound, against the runs above of 6eeb4fd3:

| Run | Before, peak footprint | After, peak footprint |
|---|---|---|
| At rest, 130 s, load 2.2 to 3.7 | 38.5 and 40.8 MB over five minutes | 21.6 MB |
| 1,000 forks a second, 130 s | 68.2 MB with the probe in the process | 32.9 MB at load 3.5 to 4.0, and 43.1 MB in a run that 50,000 forks of another program joined |
| 1,744 forks a second from two generators, 130 s | 69.0 and 65.6 MB | 37.3 and 32.0 MB |
| 15 minutes beside clean release builds of this repository, eight of them | 85.9 MB with the probe in the process | 42.0 MB, at 2.94% of a core |

The builder's seal of the busiest part of a minute at 1,744 forks a second, an open file of
2.1 MB, took 0.07 s and peaked at 34.5 MB in the builder process, whose pages go back to macOS
when it exits. The seal's 4 s deadline is about 57 times that. The builder runs while the
recording process records, so during a seal the two together can reach about 76 MB, the sum of
the highest each reached here, 42.0 and 34.5 MB, past 64 MiB. The owner ruled on 2026-12-03
that the cap binds each process alone.

**The seal back in the recording process, a chunk at a time.** Moving the seal out moved its
memory rather than removing it, and made two programs replaced apart agree on a protocol, so
fd19cb90 reverted it. Since faa097e5 the recording process seals each minute itself, reading the
open file's tables whole and its seconds in passes, through buffers taken at startup and sized by
a chunk (recording-format.md, How a seal transposes). *Measured* on 2026-12-03 on this Mac,
optimized with assertions on, under `/usr/bin/time -l`, beside the installed app's collector, so
every figure is an upper bound (`evidence/TASK-223/f7-runs/`, with the commands in `runs.sh.txt`).
The evidence names no commit: by the runs' times, the last column's build was made after 61cb3c91
and before ca806777, which changed only the run function's layout. The build of 93314941 is
measured, three runs a load, under After the seal came back:

| Run, 130 s unless named | The chunked seal, 8 MiB staged, per-pid tables | The fill's entries by the processes alive | And 4 MiB staged |
|---|---|---|---|
| At rest | 35.8 MB | 35.8 MB | 43.5 MB, with 12,572 forks of another program in the run |
| 1,000 forks a second | 58.1 and 60.1 MB | 45.4 and 44.3 MB | 40.3 and 41.7 MB |
| 1,744 forks a second from two generators | 69.4 and 71.8 MB | 56.3 and 56.0 MB | 55.2 MB, which 65,000 forks of another program joined, and 51.7 MB |
| 15 minutes beside clean release builds of this repository | not run | 60.7 MB, eight builds | 44.7 MB, nine builds |

The first column passed the cap at 1,744 forks a second. Forking walks the pids across the whole
pid space, and the second's fill kept each pid's state in tables of 100,000 pids, every page of
which was touched once the pids wrapped; 2109e57d keeps it in entries a pid's slot names, with room
for twice `kern.maxproc` and two ticks' events, freeing each tick the entries of pids the tracker
no longer lists, which took about 14 MB off at 1,000 forks a second. The seal's staged readings
filled their 8 MiB at every minute of more than about 58,000 rows, so 61cb3c91 halved them, which
leaves that build's highest peak, 55.2 MB, 11.9 MB under the cap's 67.1 MB. The first two columns'
runs were gated on a one-minute load under 4 only; the last column's on a one-minute and a
five-minute load under 4 and no compiler of another session running, though other programs still
forked during two of its runs.

Sealing, in milliseconds of CPU a second, the share of the process the seal thread took in the
last column's runs, against the builder's when it sealed: 1.08 at rest and 0.81 over the
15 minutes beside builds, 1.97 and 2.02 at 1,000 forks a second, 3.06 and 4.27 at 1,744, where the
builder took 0.94, 1.40 to 2.25 and 1.69 to 1.74. Estimated beforehand at 0.4% of a core at 1,000
forks a second, about 4 ms a second, the seal took half that. The whole process took 4.97% and
5.09% of a core at 1,000 forks a second, one run under the gate's 5% and one over it, the rescans
its largest part, as under The gate failed, before the walk replaced them. On 93314941, sealing
took 0.59 to 0.91 ms a second at rest, 1.13 to 2.09 at 1,000 forks a second and 2.09 to 2.94 at
1,744.

**What the recording process can still touch.** *Measured* on 2026-12-03 with a scratch build of
93314941 whose allocator recorded every allocation of 16 KiB or more and, at the stop's pass, asked
`mincore` for the pages of each that were resident (`evidence/TASK-223/f10-runs/probe.patch.txt`,
each buffer in `probe-buffers.txt`), at `kern.maxproc` 12,000, in two runs of 130 s beside the
installed app's collector, at rest and at 1,744 forks a second from two generators, about 550
processes a tick. The bytes each part allocates at startup bound what its pages can reach:

| Part | Reserved | Touched at rest | Touched at 1,744 forks a second | Sized by |
|---|---|---|---|---|
| The seal: the open file's reader and tables, the minute encoder, the listings | 51.1 MiB | 11.2 MiB | 19.6 MiB | a file's 131,072 rows, 16,385 Apps or groups, a minute's 491,520 whole-Mac values |
| The second's fill | 18.2 MiB | 1.3 MiB | 1.7 MiB | twice `kern.maxproc` and two ticks' events, 56,768 entries |
| The collector, 12.1 MiB of it the tracker's | 17.9 MiB | 4.8 MiB | 7.1 MiB | every pid for the tracker's known processes, a tick's 16,384 events, `kern.maxproc` for the listing |
| The program dictionary | 17.8 MiB | 0.6 MiB | 0.6 MiB | a 16 MiB arena of names, 65,536 programs |
| The appender | 14.0 MiB | 3.2 MiB | 6.5 MiB | the open file's indexes, 131,072 processes a file |
| The second | 10.3 MiB | 0.2 MiB | 1.0 MiB | one tick at the most a tick reads, 28,384 rows |
| Identities, facts, the builder's arguments | 1.9 MiB | 0.0 MiB | 0.0 MiB | |
| In all | 131.2 MiB | 21.3 MiB | 36.5 MiB | |

The probe runs peaked at 25.9 and 40.9 MiB, so what lies outside these buffers, the runtime,
stacks, libraries and allocations under 16 KiB, took about 4.5 MiB in both. Before the seal came
back into the process, its parts reserved 88.1 MiB, 24.4 MiB of it the fill's tables of every pid.

**At `kern.maxproc` processes the cap is not shown.** No run can hold 12,000 live processes as this
user, whose `kern.maxprocperuid` is 8,000, and one that tried would starve the Mac, so the footprint
there is computed. A buffer's touched pages never pass its reservation, so the footprint at any
load is at most the part outside buffers, about 4.5 MiB, plus the buffers whose use does not grow
with load as far as these runs touched them, 4.3 MiB, plus the reservations of the buffers whose
use grows with the processes, their rows or their events, 115.8 MiB, each classed by the bound it
is sized by in `probe-buffers.txt`: about 124.5 MiB. At 12,000 processes an open file reaches its
131,072 rows in 11 seconds, so the seal's, the reader's and the appender's tables by a file's rows
are touched whole, and a tick of 12,000 processes and 16,384 events touches the second, the fill's
entries and the tracker's event lists whole. The dictionary and the App summaries, 24.9 MiB, grow
with the programs and Apps a minute names rather than with the processes, and leaving them out
still leaves about 99.6 MiB. So the 64 MiB cap holds in every run measured, at 57.4 MB at the
highest, but not by computation at `kern.maxproc` processes: the buffers that grow with load are
sized by the format's bounds and by every pid, not by what `kern.maxproc` processes need within the
cap. A bound by construction at the format's bounds was given up on 2026-12-03 (TASK-223's notes):
the closest table, 65.8 MiB, needed files of a quarter the rows, which put a heavy day past
1.5 GB. Of the sizings recording-format.md names, only the fill's, by the processes alive
(2109e57d), is built; the tracker still keeps a table of every pid. The owner ruled on 2026-12-03
that the cap holds at the loads measured here, and that it is made to hold at any load with the
user's memory budget, which needs the same sizing.

## Recommended pipeline

1. A Rust collector runs under the app, which stays in the menu bar once its window closes and
   comes back after a crash (Running as a launch agent gives what ruled a launchd job out), so
   recording goes on while the window is closed. It runs one clock that ticks each second,
   with groups at 10 and 60 seconds, on absolute deadlines at the default quality of
   service, and records its own slips. It reads coalition totals independently of Apps and
   watches every process with kqueue, and after every wake that carries a fork walks the
   pids past the newest it knows, listing every pid where the walk falls short, or looks at
   most once per interval as an option. Event admission precedes
   optional payload acquisition, including final exit usage, and rejected events retain
   lifecycle bookkeeping and explicit loss counts. Everything carries one tick number.
2. It writes each tick into a shared-memory ring that only the user can read, holding
   two sealing windows. The writer never waits for a reader and wakes readers once a
   tick. The ring is written here, as Moving the data says, with process events in a
   log of their own beside the ticks.
3. A separate Rust persister seals each 60-elapsed-second window into immutable Parquet,
   sorted by series with Zstandard and no Bloom filters. It seals recoverable older
   publications before newer disk windows while collection continues. Recording, run,
   boot and publication identify readings across restarts; actual observation clocks
   preserve gaps and backward wall time. Complete table sets become visible through
   full-synced canonical no-overwrite commit markers. Empty windows produce no files,
   and stopping may seal a partial window. The retention period under Decisions is not
   built yet, and per-minute and per-hour compaction remain future work.
4. The GPUI desktop client reads live and saved observations through the Rust viewer
   adapter, combining sealed history with the ring's unsealed tail under bounded
   operation, result and cache limits.

The dated week-query experiment under Where it is kept selects step 3's storage.
The collector and separate persister implement step 3. Legacy layout-2 rings retain their
readings, with unknown observation timestamps and an all-zero unknown boot identity.
Choose UTF-8 recording roots without `*`, `?` or `[`. Creation accepts other paths, but
the query API and checker refuse them so an engine file pattern cannot expand a private
path into another recording.

Current waiting passes use sequence-protected publication timing to decide whether a
window can seal, and defer full Tick allocation and payload decoding until then. They
still admit and map each source on each pass, validate the producer, and read registry
and saved-progress metadata. Mappings are released before encoding. This removes
premature payload work, not every waiting allocation or native call. The whole-process
memory watchdog continues checking between operations; its threshold can be overshot.

The recorder, collector and persister isolate stdout/stderr delivery behind a bounded diagnostic queue and
a dedicated writer. Full queues, contention or failed destinations lose diagnostic groups
with accounting instead of stopping recording. Normal exit bounds the final diagnostic
drain; fatal watchdog exits do not wait for delivery. The [collector guide](collector.md)
describes the current contracts and the distinction between measured work reductions and
unverified whole-system CPU, memory or energy gains.

## Crates from outside the workspace

Each crate from outside the workspace that a workspace member depends on directly has its
case here, as the dependency decision above asks. A crate is from outside unless it is one
of the members the workspace manifest lists, so a crate read from a path, which Cargo.lock
gives no `source`, needs a case as a crate from a registry does. A case weighs what its
crate pulls in with it, so a crate reached only through another has no case of its own.

Each case sits under a `###` heading whose text is the crate's name as Cargo.lock writes
it, in backticks or not. It holds three entries, each a line that starts with its label and
says its part on that line: `- Used:` how much of the crate Flightdeck uses,
`- Performance:` whether code written here would match its performance, and
`- Maintenance:` what that code would cost to maintain. The tidy test finds this section by
its heading, and fails when the heading is gone, on a dependency with no case, on a case
missing an entry, and on a case whose crate no member depends on.


### zstd-sys

- Used: The recording's files (docs/recording-format.md) compress each piece of a second at level 1 and each column of a minute or hour file at level 3, and decompress them in one shot into a buffer of the length the record states. `recording_files` calls `ZSTD_compress2`, `ZSTD_decompressDCtx`, `ZSTD_getFrameContentSize` and, for contexts that never allocate after startup, `ZSTD_estimateCCtxSize_usingCParams`, `ZSTD_estimateDCtxSize`, `ZSTD_initStaticCCtx` and `ZSTD_initStaticDCtx`, which zstd declares only in its experimental section, hence the `experimental` feature. Version =2.1.2, which vendors zstd 1.5.7, is the one Cargo.lock already holds through Polars' Parquet writer. Default features are off: no `legacy` decoders and no dictionary builder. A Cargo build that also compiles Polars unifies features and turns `legacy` back on for that build, so every decoder checks the zstd1 frame magic, 0xFD2FB528, before it calls zstd, and a static decompression context refuses legacy frames in any case.
- Performance: Compression is the format's only way to keep a day of seconds under the write budget at 1,000 processes (recording-format.md, Sizes, and Compression above, where zstd at level 3 stored 0.17 to 0.22 bytes a value). An entropy coder and match finder written here to zstd's speed and ratio would be a large build of its own, the kind the dependency decision reserves a crate for. The C library is the reference implementation the Parquet files of today's recording already use.
- Maintenance: Keep the exact version and Cargo.lock. The static-context functions are experimental in zstd and may change between releases, so an upgrade rechecks their signatures, that a static context still never allocates (the crate's allocation tests), and that the estimate functions still cover the largest input the format allows. The crate builds zstd's C sources with `cc`, which the graph already compiles for Polars.

## Desktop animation dependencies

The separate desktop workspace uses these direct dependencies for the optional fan
surface and for the layers that carry the live charts. They were already present transitively through GPUI; none runs in the collector.

On 2026-10-24, experiment pfan09 compared a 30 Hz independent Metal surface with the
dashboard-driven animation from f4501b4, both on GPUI 8766c4ad and common sources from
9df54ba. On a MacBook Pro Mac17,8 (M5 Pro, 48 GB, macOS 27.0.1), two counterbalanced
observations per condition averaged 25.94 versus 113.17 ms of application CPU per
second. Each CPU interval lasted about 35 seconds. This supports the independent
surface choice; it does not measure this production integration, displayed frame
pacing or whole-machine energy. Raw results and probe sources are kept in the external
board at `backlog/evidence/TASK-90/current-pin` and doc-68, which are not included in a
repository clone. Animation remains an opt-in resource cost.

### `metal` and `foreign-types`

- Used: Metal device, texture, pipeline, command buffer and drawable ownership, plus the
  pointer bridge to the typed QuartzCore layer. Two instanced draws share one render pass.
- Performance: the independent-surface experiment above reduced application CPU against
  dashboard-driven animation. That measures the rendering design, not a binding overhead
  comparison; hand-written Objective-C calls would submit the same GPU work.
- Maintenance: these bindings already serve GPUI's renderer. Replacing their ownership and
  API declarations locally would duplicate platform bindings without an established gain.

### `raw-window-handle`

- Used: GPUI's trait implementation supplies the AppKit view that hosts the fan layer
  and the charts' layers.
- Performance: the handle is checked on ordinary paints, never obtained for each fan frame.
  A local replacement would still need GPUI's published handle contract.
- Maintenance: the crate provides that shared typed contract, avoiding guessed native pointers.

### `objc2-quartz-core` and `objc2-core-foundation`

- Used: typed layer attachment, clipping, hidden state and transactions, with CGRect/CGSize
  types for coordinates. AppKit's existing dependency supplies the Reduce Motion preference.
  Keyframe animations step each live chart's picture between readings.
- Performance: layer geometry changes only with ordinary layout; the worker handles the fans'
  animation and macOS the charts'.
  Hand-written declarations would invoke the same native methods.
- Maintenance: generated Apple bindings keep signatures and object ownership explicit instead
  of adding local Objective-C declarations for these APIs.

### `objc2-core-graphics`

- Used: the bitmap a live chart draws its curves and time labels into, with its paths, gradient
  and dashes, and in builds with the automation feature the picture of the window `capture`
  saves. AppKit's existing dependency supplies the labels' font and text drawing.
- Performance: a layer takes a Core Graphics image without a copy through another format. On a
  MacBook Pro Mac17,8, six charts gliding on such pictures took 1.6% to 2.0% of a core, against
  5.2% when the window drew each step. Hand-written declarations would call the same functions.
- Maintenance: GPUI's graph already holds this version. Its generated bindings carry the
  ownership of each context and image, which local declarations would have to restate.

## Desktop test dependencies

The desktop workspace's tests use this direct dependency. It was already present
transitively through `gpui_macos`, at the same GPUI revision, and no shipped binary links
it directly.

### `gpui_apple`

- Used: the latency tests build a GPUI test app with `AppleTextSystem`, the Core Text
  layout the app's macOS platform uses, so their figures include the app's text shaping.
  Only that type is named, with the `font-kit` feature `gpui_macos` already enables.
- Performance: GPUI's test text system lays out no text, so a test on it would leave
  shaping out of the time it reports. Shaping written here would time different code than
  the app runs.
- Maintenance: it moves with the GPUI revision `gpui` and `gpui_macos` pin, so an upgrade
  changes all three together. A test that only needs a window keeps GPUI's own text system.

## Persistence measurements

The implementation observations in this section were measured on 2026-10-15, against the
DuckDB encoder. The figures have not been recorded again for the Polars encoder, whose
capacity profile, growth bound and deliberate native leak remain encoder test gates.

The complete-schema encoder uses ten typed Parquet tables: ticks, memory, CPUs,
interfaces, GPU states, core states, fans, processes, coalitions and raw numbered events.
Child rows key back to their publication; the immutable window metadata identifies the
recording, run and boot. The files use series order, Zstandard level 3, 16,384-row groups
and disabled Bloom filters. Unread sources and unavailable exit usage produce NULL values
with explicit source/availability state. Unknown legacy observation times remain NULL.
No mutable catalog or runtime extension installation is needed.

On the same Mac, a fresh-target `cargo +1.95.0 build --locked -p persistence --lib
--target-dir /tmp/task19-cold-bundled-20261015` completed in 49.36 seconds wall,
517.01 user and 52.71 system, with 3,581,493,248-byte maximum compiler RSS. The registry
was already fetched; no target artifact existed. This includes Arrow and bundled C++
compilation. A fresh macos-26 CI run of 6e450cc took 6m 51s for the workspace
dependency build and clippy, then 7m 39s to compile the test executables. These timings
include Rust and native work, not an isolated C++ measurement. The 15-minute job limit
canceled the run after tests began, so the job's limit was raised for cold builds and
the complete suite. The completed tests reported no assertion failure before that
cutoff; recording-file privacy had not run yet. Source:
[CI run 38787804116](https://github.com/joaofnds/flightdeck/actions/runs/38787804116).

The debug encoder's full injected capacity profile has 61 populated ticks with 12,000
processes, 28,384 coalitions, 1,638 interfaces, 18 CPUs/cores, 64 states, 10 fans and
16,384 events per tick. A carried late tick and sixty scheduled observations can share
one elapsed minute. It staged 407,435,592 payload bytes in 78,092,042 ns and completed
Rust feed plus encoding in 18,248,752,167 ns, with native physical-footprint lifetime peak
761,382,136 bytes, below the 2 GiB working allowance and without a watchdog trip.
The generated source has no ring mapping; the worker's mapping closure and durable
publication are separate checks. These debug timings exclude full-sync publication and
are not the combined recording CPU acceptance observation.

An isolated process encoded 8 warmups and 64 repeated populated small windows. Completed
window physical footprint rose from 18,743,896 to 22,102,640 bytes over the observed 64;
the 8 MiB growth bound passed. A native `malloc` mutant retaining and touching 1 MiB per
window failed that same check (31,081,048 to 99,369,608 bytes). A separate child touched a
16 MiB native allocation against a limit 4 MiB above its initial lifetime peak. The
watchdog observed 21,971,520 current/peak bytes against a 9,355,840-byte limit and
terminated the child with status 74 before a successful encode. The observer polls
`proc_pid_rusage` V6 every 100 ms, checks current physical footprint and kernel lifetime
peak, and now attempts a bounded diagnostic submission before immediate process exit;
delivery is not guaranteed. This is an observed termination threshold
with possible overshoot, not an OS allocation quota. The parent integrates refusal,
reaping and continued collection separately. Another guard test reached real Parquet
writes in a pending directory, exited with status 74, and left no canonical commit.
A guarded blocked operation exits with status 75 after its deadline. Immediate native
exit avoids running C/C++ cleanup concurrently with the engine.

The DuckDB encoder configured one thread before opening each engine connection. Opening
with defaults started seventeen extra workers on this Mac before a later SQL setting
removed them. The default configuration also exceeded the growth bound once in three runs
(13,975,552 bytes); the growth checks passed in all three preconfigured comparisons.
One comparison suite also hit a temporary-directory name collision, since fixed with
an atomic ordinal. The original spike's
cause remains unsettled. A malloc cache-release probe released no bytes and was not
added. The final uninstrumented nine-test encoder suite passed with the figures above;
the growth assertion and deliberate native leak remain regression gates.

Those runs used `cargo +1.95.0 test --locked -p persistence --test encoder -- --nocapture`,
which now runs the Polars encoder's tests and so cannot reproduce these figures. The full
test used explicit capacities rather than the host's smaller live shape. Source-to-staging
byte and row bounds refused excess input before copying, and the DuckDB encoder closed its
connection after each window. Raw build and resource output is retained
in `backlog/evidence/TASK-19/build/review-fixes/encoder-verified.log` on this Mac,
alongside the failed and comparison runs. This private board evidence is git-ignored
and absent from a clone. Earlier encoder observations remain under `build/encoder`.

## Viewer query measurements

The viewer's query path was measured on the M5 Pro (48 GiB, macOS 27.0.1) on 2026-10-19,
comparing the DuckDB viewer at commit 68416989 with the Polars 2.0 viewer. Both workers
compile the same benchmark source with Rust 1.98.0, release optimization, overflow checks
and `panic = "abort"`. DuckDB runs with one thread, as the application configured it.
Polars runs under the application's startup policy, which sets its compute and async pools
to one thread each, and the Polars worker reports the compute pool size it observed.

Each operation selects one second of a frozen recording with its 15-minute context, then
reads the first page of all ten tables, through the viewer's public `Session` calls. The
two engines return identical answers, compared field by field with no normalization.
Seven independent fresh processes run per engine, alternating which engine goes first,
and each runs two warmups and five measured operations over a warm file cache. Results
are medians of the seven process medians. Peak footprint is the median of each
process's lifetime maximum. The host's one-minute load average read 4.2, 3.7 and 3.1 at
the start, middle and end of the runs, with a browser and an unrelated test run active.

| | DuckDB | Polars 2.0 |
|---|---|---|
| Wall time per operation | 460 ms | 268 ms |
| Process CPU per operation | 459 ms | 272 ms |
| Peak physical footprint | 51.4 MB | 50.6 MB |
| Footprint after seven operations | 38 to 60 MB | 28 or 51 MB |
| Opening the recording | 405 ms | 397 ms |

Polars took less time and less CPU in every one of the seven pairs, by 38% to 43%. Every
process reached about 51 MB of peak footprint by the end of its first operation, which
includes opening the recording, and the records do not separate the two. Afterwards no
Polars peak rose by more than 0.5 MB, and two DuckDB peaks rose to 60 MB. DuckDB's current
footprint grew on every operation in all seven processes, by 1.1 to 6.2 MB a step, for
example from 29 to 43 MB, while Polars grew by at most 0.3 MB a step after its first
operation. In three Polars processes the footprint fell by about 22 MB after the first or
second operation and stayed near 28 MB, while the other four stayed near 51 MB. These
records do not show what memory was released or when, and seven operations do not show
where DuckDB's growth stops.

The Polars viewer builds, once per saved file, the validated SQL that maps the file's
columns onto its table, and reuses it while the engine keeps the file registered. Against a
Polars build without that reuse, the final build took 15% less time (267 against 314 ms)
and 15% less CPU (270 against 320 ms), with per-pair reductions of 6% to 17% and peak
footprints within 3% of each other. The two builds also differ outside that reuse, so this
neither isolates nor bounds its effect. Profiling the selection attributed about a third of
the main thread's samples to re-validating each window's saved commitment once per table
read, which the DuckDB viewer also did.

These are repeated warm-cache viewer operations. They do not measure cold start from
disk, encoding, collector throughput or desktop presentation. The trials and raw
per-process records are kept under `target/polars_migration/` on this Mac
(`trials_final_duckdb`, `trials_final_v4polars`, and the Final section of
`reproduce.txt`); that directory is git-ignored and absent from a clone.

## Next measurements

1. Answered on this Mac under How the collector finds new processes: after every wake that
   carries a fork the collector walks the pids past the newest it knows and lists every
   pid where the walk falls short, which missed about as many processes as a rescan after
   every such wake and cost less CPU at 1,000 forks a second, in a pre-registered
   experiment. Still open is a benchmark that runs on CI and weighs the CPU each way costs
   against the processes each misses ("I think we should benchmark this and weigh the
   pros and cons and see what the tradeoffs are", 2026-10-13).
2. The cost of current disk, battery and machine GPU acquisition, and the cost of adding
   the open-file/socket and full-temperature readings that remain unimplemented. The
   [collector guide](collector.md#one-tick) gives current acquisition status. Process GPU
   attribution needs trustworthy ownership evidence before it can be restored.
3. Answered for Parquet, sealed DuckDB and DuckLake under Where it is kept: one process
   over a synthetic week at screen resolution, app CPU totals/ranking over a day and
   everything at one second. Peak-load storage remains measurement 4.
4. Bytes a day at peak load.
5. [C5](#c5-process-network-bytes) measured per-process bytes from the underlying
   kernel source. Verify coverage beyond the controlled TCP and UDP transfers.
6. Whether coalitions group processes the way the app's notion of an app does, and how
   many coalitions the collector never learns because their processes are gone before a
   walk or a listing finds them.
7. Taken without measuring and open for the user's ruling, under Moving the data: the
   ring is written here, since iceoryx2 loses a dead publisher's history. The ring's 53 µs
   a tick for writer and reader together, at one tick a second, is about 0.005% of a core,
   so iceoryx2 could save at most that much CPU. Not done: the latency and CPU of a tick
   through iceoryx2, how much of it Flightdeck would use, and a survey of its blackboard.
8. Parquet against Vortex, which claims much faster random access and cannot yet read
   files written by a newer version of itself.
9. For the root option: `eslogger`'s events a second and its CPU, file opens most of
   all.

## Evidence

The collector declares the kernel calls it makes instead of taking them from libc,
which added 631 lines to `collector/src` and removed 172 (72a35a7..de6cc13). Each struct
and constant covered by the retained C probes matches the macOS 27.0 SDK values those
probes checked. Compile-time assertions pin Rust sizes and field offsets.
`git log --grep 'xcrun clang'` finds the commit messages containing the probes,
including the ring's `struct passwd` and shared-memory constants. Commit 7536d79 retains
the re-runnable `sigaction` and `proc_bsdshortinfo` static assertions. The documentation
commit adding Persistence measurements also retains the probe for the recording
child's `timeval`/`rusage`, both resource observers' `rusage_info_v6`, and both
attribute-list layouts. Those static assertions compiled on 2026-10-15. These pins
alone do not compare Rust declarations with a new header or check function argument types.
`coalitions.rs` and `smc.rs` declare structures with no SDK header to check against.

A reboot on 2026-10-13 cleared `/tmp`, so the programs and output kept there are gone
and only their descriptions remain. The programs were in `/tmp/sysmon-xray`:
`xray.c` (one full pass), `sample.c` (300 seconds of processes and open files),
`lab/codecs.sh` (encodings), `lab/churn.py` (what changes per tick),
`lab/cheap.c` and `lab/tick.c` (the paced loop, its CPU, lateness and energy),
`lab/paced.c` (handing a tick over, ring against socket),
`lab/coal.c`, `lab/units.c` and `lab/exited.c` (coalitions, the unit of their CPU
time, and an exited child's CPU),
`lab/shmlife.c` (shared memory outliving its writer), `lab/track.c` and
`lab/track2.c` (kqueue process tracking against the coalitions' count). The sealing
windows were compared with `clickhouse-local` over `procs.csv`. The machine readings
were timed with a test added to a copy of the Go collector in `/tmp/sysmon-bench`.

Build the sibling binaries with `cargo build --release -p collector -p persister
--bin collector --bin recorder --bin persister`, then run `./target/release/collector --seconds 300`.
It prints each source's cost, the combined recording CPU, and separate drain cost.
The historical collector's three
five-minute runs were release builds of d8788c8, before IOReport and the SMC, 737719d
and c7bb9ba, at load averages of 5 to 14. The third ran on AC power, and the first two
did not record the power source. Their output was in `/tmp/fd-probe` as `run1.txt`,
`run2.txt` and `run3.txt`, split into windows by `windows.py` and, for the third,
`windows2.py`. The steady fork rates came from `forkrate/forkrate.c`, run by
`forkrate/rates.sh` against the same c7bb9ba build, on AC power at load averages of 2.7
to 6.3, into `forkrate/rate-*.txt`, which `windows2.py` also splits. `supercorr.py`
correlates each window's Super-core share with the sweep's CPU and energy. `minutes.py`
averages each run over every minute.

The rescan interval was measured with programs in the repository. `forkrate` forks at a
fixed rate and writes its children's pids, `followprobe` runs the tracker at a given
interval and counts those children found and missed, and `collector/scripts/burst-minute.sh`
ran both inside one minute of the collector. The `burst_minute` binary replaced that script
in b7acfb0, and `git show b7acfb0^:collector/scripts/burst-minute.sh` prints the script,
which `sweep.sh` below still calls.
The runs used release builds of 3c61963 to ee7fd68, whose tracking is the same, at intervals
of 5 to 50 ms, and a build of 52e24f0, whose collector is c7bb9ba's, before the
throttle. The probe in the rows before the throttle ran at an interval of 0. The runs
were on AC power, which the steady runs did not record, at one-minute load averages of
0.58 to 12.40. Their output is in `~/.cache/flightdeck-task10/runs` on this Mac, outside
the repository, with `sweep.sh` and `steady.sh` beside it, which made the burst and the
steady runs, and `summarize.py`, which reads them. The side-by-side and quieter
five-minute runs (`paired-0.txt`, `paired-5.txt`, `natural-2.txt`) used a release build
of 657fe1d, the first with the miss count fixed. The runs at the default interval of zero
(`default-<n>.txt`) used a release build of 336d278, run back to back for five minutes
each by `default-runs.sh` in `~/.cache/flightdeck-task10/scripts`.
`/tmp/fd-probe` also held the probes for IOReport's units and groups (`unit/unit.c`,
`unit/groups.c`), an SMC key's cost and the SoC sensors (`smc/smccost.c`, `smc/keys.c`),
`posix_spawn` against the fork watch (`spawnfork.c`), a coalition outliving its process
(`coallife/coallife.c`, output in `coallife-120s.txt`), the units of a coalition's
energy and GPU time (`idleprobe/src/bin/units.rs`, output of its later run in
`units.txt`), and `tick1s.c`, which is `lab/tick.c` paced once a second, with output of
its later runs in `tick1s-default.txt`.

The language comparison is in `~/.cache/flightdeck-lang` on this Mac, outside the
repository. `ab.zig` is the sweep in Zig with static buffers sized at compile time, and
`abrust-main.rs`, built with `abrust-Cargo.toml`, runs the same rounds through the
collector's own `list_pids`, `Sweep` and `Coalitions` at 3e39e0e. Both read `ROUNDS`
and `PACE_MS` from the environment and print the median and percentiles of each
round's CPU time with the process's user and system time a round. `results.txt` holds
every run: three of 300 rounds back to back and seven of 15 rounds at once a second for
each language, taking turns, built with `zig build-exe -OReleaseFast` on Zig 0.17.0 and
`cargo build --release` with the default release profile on Rust 1.95.0, while the Mac
listed 757 to 778 pids and refused 293 to 297 of them. `whole/run-60s.txt` is the
collector at 209b539 run for a minute under `/usr/bin/time -p`, at one-minute load
averages of 1.64 to 1.91.

The collector's malloc-family calls after startup were counted with `malloc-count.c`, a
library loaded through `DYLD_INSERT_LIBRARIES` that counts every call into the 30
malloc-family functions it interposes, frees included, and groups the calls by the
collector's frames they came through. A typed entry point such as `malloc_type_calloc`
calls an untyped one such as `calloc`, so the library counts only the outermost call on
each thread. It does not interpose `vfree`, and a call made straight through a zone's
function pointers skips the functions it interposes, so neither is counted.
`git log -1 --format=%B --grep='^BEGIN malloc-count\.c$'` prints its source between the
lines `BEGIN malloc-count.c` and `END malloc-count.c`, with how to build and run it. A
release build of 155ddc6 ran for 65 seconds twice, once on a quiet Mac and once beside
`forkrate 400 64 6`, which forks 400 children a second for 64 seconds, each sleeping
6 ms before it exits, and the collector saw 385 to 462 forks a second in its 10-second
windows. The count covered the 63 ticks from 1.5 to 64.5 seconds of each run. Both runs
made 9,009 calls, 143 a tick, 79 inside `IOReportCreateSamples` and 64 releasing the
samples it returns, all under the collector's IOReport read. docs/coding-style.md allows
these calls. The same count
of a release build of 719b976, which read IOReport's state names and energy unit on
every read, found 432 calls a tick, 251 of them under the names and the unit. The output
is in `~/code/backlog/boards/flightdeck/evidence/TASK-13.4/final-guarded` on this Mac,
outside the repository, with the counter's source and a probe that calls each of the 30
functions 100 times, for which the counter prints 100 calls each.

## Sources

- [Tmog](https://tmog.org/), [TigerBeetle](https://docs.tigerbeetle.com/)
- [DuckDB concurrency](https://duckdb.org/docs/current/connect/concurrency.html),
  [AsOf join](https://duckdb.org/docs/current/guides/sql_features/asof_join),
  [ALP](https://duckdb.org/library/alp/),
  [DuckDB Rust client](https://duckdb.org/docs/current/clients/rust/overview)
- [DuckLake data inlining](https://www.ducklake.select/2026/04/02/data-inlining-in-ducklake/),
  [merging files](https://ducklake.select/docs/stable/duckdb/maintenance/merge_adjacent_files)
- [Netdata disk requirements and retention](https://learn.netdata.cloud/docs/netdata-agent/resource-utilization/disk-%26-retention)
- [below, time-travelling resource monitor](https://developers.facebook.com/blog/post/2021/09/21/below-time-travelling-resource-monitoring-tool/)
- [tsink](https://docs.rs/tsink)
- [Vortex](https://vortex.dev), [Vortex vs Parquet benchmarks](https://dataengineeringcentral.substack.com/p/benchmarking-vortex-file-format-vs)
- [chDB Rust](https://clickhouse.com/docs/chdb/install/rust), [GreptimeDB](https://github.com/GreptimeTeam/greptimedb),
  [InfluxDB 3 FDAP architecture](https://influxdata.com/blog/flight-datafusion-arrow-parquet-fdap-architecture-influxdb)
- [Mechanical sympathy and the single-writer principle](https://martinfowler.com/articles/mechanical-sympathy-principles.html),
  [Chronicle Queue](https://rustdoc.chronicle.software/chronicle/queue/index.html),
  [iceoryx2](https://github.com/eclipse-iceoryx/iceoryx2)
- [ZeroMQ transport numbers from CZTop](https://www.rubydoc.info/gems/cztop),
  [ipc-bench](https://github.com/goldsborough/ipc-bench),
  [NATS bench](https://www.synadia.com/glossary/nats-bench),
  [Iggy benchmarking](https://iggy.apache.org/docs/server/benchmarking/)
- [os_sync_wait_on_address](https://developer.apple.com/documentation/os/os_sync_wait_on_address),
  [Seqlock](https://en.wikipedia.org/wiki/Seqlock),
  [Chromium's one-writer seqlock](https://chromium.googlesource.com/chromium/src/+/098ef3d2d/content/common/one_writer_seqlock.h)
- [Endpoint Security](https://developer.apple.com/documentation/endpointsecurity),
  [Apple forums on nettop alternatives](https://developer.apple.com/forums/thread/757294),
  [WWDC22, what's new in Endpoint Security, on the audit trail's deprecation](https://developer.apple.com/videos/play/wwdc2022/110345)
- [ARINC 653 sampling port, PTC Integrity Modeler](https://support.ptc.com/help/modeler/r9.0/en/Integrity_Modeler/arinc/ARINC_Sampling_port.html),
  [Reasoning about separation kernels with channel-based communication](https://arxiv.org/pdf/1510.05091)
- [Fast DDS standard QoS policies](https://eprosima-Fast-RTPS.readthedocs.io/en/latest/fastdds/dds_layer/core/policy/standardQosPolicies.html),
  [eProsima's zero-copy DDS comparison for ROS 2](https://discourse.ros.org/t/zero-copy-dds-performance-comparison-for-rmw-providers-in-ros-2/22696)
- [Zenoh 1.5 release](https://zenoh.io/blog/2025-07-28-zenoh-hong/),
  [ROS 2 over Zenoh with shared memory](https://learn.arm.com/learning-paths/cross-platform/ros2-zenoh-arm/enable-shared-memory/)
- [F´ cheatsheet](https://fprime.jpl.nasa.gov/cheatsheet.pdf)
- [Yamcs parameter archive](https://docs.yamcs.org/yamcs-server-manual/data-management/parameter-archive/),
  [Yamcs parameter retrieval](https://docs.yamcs.org/yamcs-server-manual/services/instance/parameter-retrieval-service/)
- [MCAP specification](https://mcap.dev/spec),
  [Introducing MCAP](https://foxglove.dev/blog/introducing-the-mcap-file-format),
  [MCAP Rust crate](https://mcap.dev/docs/rust/mcap/read/index.html)
- [ASAM MDF](https://www.asam.net/standards/detail/mdf/wiki/),
  [MF4 explained, CSS Electronics](https://www.csselectronics.com/pages/mf4-mdf4-measurement-data-format)
- [LTTng snapshot howto](https://lists.lttng.org/pipermail/lttng-dev/2013-July/020920.html),
  [LTTng 2.14 and per-CPU buffer memory](https://lttng.org/blog/2025/05/12/lttng-2.14-memory/)
