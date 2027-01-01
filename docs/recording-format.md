# The recording's files

This is the format the recording process writes and every reader decodes. The recording process is
the `collector` binary. It appends each second to the open file, turns each minute into a minute
file, builds an hour file for each ended hour and a day file for each ended day. The app and
File > Open Recording read the same files (How the app runs the recording process).

Each choice gives its reason. A figure marked *measured* says where and when it was measured. A
figure marked *computed* is arithmetic from the fields the collector reads, and one marked
*estimated* also rests on a speed nobody has measured here. The measurements of the recording
process replace all of them.

## Terms

- **Minute file:** one run's part of one wall minute, sealed and immutable.
- **Hour file:** the summaries of one ended wall hour, across every run that read it.
- **Day file:** the summaries of one ended wall day, built from its hour files.
- **Level:** how finely the recording keeps a reading: each second, or a summary of each ten
  seconds, minute or ten minutes. A chart reads one level, under Which level a chart reads.
- **Open file:** a file the process appends seconds to, which a seal turns into a minute file.
- **Run:** one start of the recording process, named by 128 random bits.
- **Part:** a number that grows by one with every file a run opens, from 0. A run never uses a
  part twice, so no two files of a run share a name, whatever the wall clock does.
- **Retained stamp:** a file's place on the retention clock, under Retention.

## Where the files live

```
~/Library/Application Support/Flightdeck/recording/          mode 700
    lock                                                      mode 600, held with flock
    period                                                    mode 600, the retention period
    clock                                                     mode 600, the retention clock
    reserve                                                   mode 600, 1 MiB for seals and cleanup
    damaged/                                                  mode 700, only after damage
        <run>-<part>-<inode>-<stamp>.bad                      isolated original
    events/                                                   mode 700
        pending/                                              unpublished event pages
        13-05Z-<run>-7.open/                                  stable across sealing
            <tick>.<before>.<total>/                          one complete overflow
                0                                             first page, mode 600
    open/                                                     mode 700
        13-05Z-<run>-7.open                                   an open file
        .13-04Z-<run>-6-<stamp>.minute.tmp                    a seal under way
        .12Z-<stamp>.hour.tmp                                 an hour build under way
        .2026-11-30-<stamp>.day.tmp                           a day build under way
    2026-12-01/                                               mode 700, one directory a UTC day
        13-04Z-<run>-6-<stamp>.minute                         a minute file, mode 600
        12Z-<stamp>.hour                                      an hour file, mode 600
        day-<stamp>.day                                       a day file, mode 600
```

- **Names use UTC wall time.** A minute named in local time can occur twice at a daylight saving
  change. The wall time in a name places a file on charts and in directories, and never decides
  its age.
- **One directory a UTC day.** A range lists only the days it covers. At the ten-year retention
  the settings allow, one directory would hold 5.3 million files.
- **`<run>`** is 32 lowercase hexadecimal digits, **`<part>`** and **`<stamp>`** are decimal. The
  stamp is in whole seconds. An open file's name has no stamp, since it is not final.
- **Open samples and temporary seals live in `open/`.** A rename from `open/` into a day
  directory stays on one volume, so it is atomic. Event pages publish separately in `events/`.
- **Modes.** Directories are made with mode 700 and files with mode 600, with
  `O_CREAT | O_EXCL | O_NOFOLLOW`. At start the process checks that the recording directory,
  `open/` and each day directory are directories the user owns, with mode 700 and no ACL entry,
  since an entry can let another user list and read what the mode keeps private. Anything else
  stops it with the reason "the data directory is refused", and it changes and deletes nothing it
  found. A directory the process makes, the recording directory and `open/`, loses the entries it
  inherited, so a folder whose ACL shares its contents does not share the recording, and what
  the process makes inside those inherits nothing.
- **The lock.** The process opens `lock` and takes `flock(LOCK_EX | LOCK_NB)` before it touches
  anything else. A refusal stops it with the reason "another recording process holds the lock".
  The kernel drops the lock when the process exits, by a crash too, so the file is never deleted
  and never read.
- **A recording removed while it records.** After each tick the process checks that the
  recording's path still names the directory it opened, without allocating. A delete, a move to
  the Trash, or another directory or a link put in its place stops it with the reason "the
  recording was removed or moved while it recorded", since nothing it wrote would reach the app,
  which reads that path, and the process the app starts next makes a new recording there.
- **The period** is the retention period in seconds, as decimal text (`RetentionPeriod` in
  `recording_files/src/retention.rs`), between 60 seconds and ten years.
  The app writes it and the process reads it at each seal.
- **The reserve** holds 1 MiB of allocated blocks for publication and cleanup. An unlinked
  file grows in MiB steps as the open part grows, targeting twice its compressed size in total,
  up to the file limit. Extra blocks stay available across parts until spent or the process
  exits. A full disk or quota can release the reserve for a single retry. Actual expansion can
  exceed this estimate. A failed publication keeps its source. Appends pause until the base
  reserve returns and a new part fits alongside one temporary file in the open listing.
  Earlier APFS trials saw removals refused with less than 256 KiB free.

### Listing directories

Every listing has a bound, so a damaged or crafted recording cannot make a reader or the process
list without end.

| Listing | Bound |
|---|---|
| Day directories in a recording | 4,096 |
| Entries in a day directory | 65,536 |
| Entries in `open/` | 4,096 |

- The process lists with `getdirentries` into a 64 KiB buffer taken at startup, one batch at a
  time, and keeps no names beyond the batch it works on. Day names it must order are kept in a
  startup table of 4,096 dates. A listing that passes its bound is reported, and the process works
  on the entries it has read.
- A reader stops at the bound and draws the files it listed. A listing's order says nothing about
  which files it left out, so the reader draws a gap over every second they may hold: the day of a
  day directory, and for `open/` the whole range, since an open file's name gives only its minute
  of the day and a dead run's leftover may be of any day. A link, or any entry but a directory,
  where a day directory belongs is a gap over its day, as a reader opens a day only as a directory
  (`Directory::open_real_directory`).
- A name that does not parse is skipped by readers and left alone by the process: it is never
  deleted, opened or asserted on, and holds no retention back. A start counts such names in
  `open/`, Finder's `.DS_Store` among them, and reports how many it found. Of the dot names in
  `open/`, a start deletes only the temporary names a seal or a build writes. A name that is not
  UTF-8, which APFS refuses with `EILSEQ` and another file system may hold, is skipped and counted
  by the listing, so it ends no listing. Every name the process acts on is parsed and written
  back from its fields, so no listed name is used as it came.

## What one second holds

Each tick reads what the collector reads (docs/collector.md, One tick). One second holds:

- **The tick:** its tick number in the run, which counts missed ticks too, so a gap in the numbers
  is a missed tick; its wall, continuous and awake clocks; its elapsed continuous nanoseconds
  since the previous tick of its run, absent for a run's first tick and after a missed tick; and
  which sources it read (IOReport, SMC, the battery every 60 s, the disks, the system readings).
- **The whole Mac:** each CPU's clock ticks in each state, each core's and the GPU's time in each
  frequency state, the memory readings, each network interface's counters, each physical disk's
  counters, power, the GPU's energy and memory, temperatures, fans, battery, load averages, open
  files and thermal pressure, and what the recording process itself spent: its CPU time and its
  memory footprint.
- **Each process the tick read, live or exited during the tick:**
  - its index in the file's process table;
  - **its readings, each with its own presence:** CPU time (user and system), energy,
    instructions, the part of its CPU time it spent on the [fastest cores](#fastest), cycles, idle
    and interrupt wakeups, page-ins, disk bytes read and written, faults, context switches, Mach and
    Unix system calls, resident memory, memory footprint, threads, and the bytes it received and
    sent as [external traffic](#external-traffic). A bitmap says which readings are present, and
    each absent one has its reason: refused, gone, another creation under the pid, no baseline, a counter that went
    back, an overflow, an exit whose final usage is not known. Each counter is withheld on its
    own, so a process can have a known CPU change beside a wakeups counter that went back;
  - **its App attribution:** none, or the reason no App takes its changes, by the App rule's
    `derive_app_attribution`: an exec (code 1), or a program that was not read, with the read's
    reason (codes 2 to 7: refused, gone, unsupported, changed, invalid, the dictionary full), as
    the collector keeps a process's identity reason. Across an exec the rule keeps the process's own
    changes known and withholds only its App's share, so the attribution is stored apart from the
    readings. A process whose program was not read names no program, so it belongs to no App;
  - <a id="starter"></a>**the program that started it**, that of its resource coalition's founding
    process, none where the tick could not say
    ([collector.md](collector.md#what-started-a-process)).
- **Each resource coalition whose totals count for an App:** its index in the file's coalition
  table, its totals, its [memory footprint](#coalition-memory) and its
  [external traffic](#external-traffic), with presence and reasons as for processes. Its table
  entry names the program whose App the totals count for. A coalition that counts for none takes no row, since no
  page shows one and their rows took 61 MB a day. A file an older version wrote holds a row for
  each coalition the tick read, whose entry names no program where it counted for no App.
- **The tick's events:** each fork, exec and exit, with its number in the run, kind, process,
  coalition and how it was noticed, and counts by kind beyond the inline prefix. An exit can
  also carry [the watched lifetime or trial measurements](#optional-exit-evidence).
- **The counts** of processes refused and gone, and of the whole-Mac values, interfaces, disks
  and process rows left out at their bounds. The collector stages up to eleven counts
  separately. It reserves their places and one for `machine_values_left_out` before
  finishing the tick. That last count includes values displaced to make room for the
  counts themselves. The limit stays at 4,096 whole-Mac values.

How the collector fills each part (`collector/src/files/fill.rs`). The tests beside it
(`collector/src/files/tests.rs`, `tests/exits.rs` and `tests/identity.rs`) fill seconds from
generated reads and check each rule below, counters, identity, exits, the battery, the rows left
out and what the recording process spent, case by case. No test fills a live read of every
source into a second and checks it against that read:

- **Sources.** The mask uses 1 for IOReport, 2 for the SMC, 4 for a battery refresh,
  8 for a disk snapshot and 16 for system readings. Check each value for presence.
  The recorder sets 16 even when a system field is absent. A failed disk scan can set
  8, so check `disks_scan_state` and each disk's `disk_failed` before using its counters.
- **The battery** is read once a minute, and every tick holds that reading until it is a minute
  old, while only the tick that read it sets the battery's bit. A failed refresh
  clears the held reading and its age. A reader takes
  each second as it is, so a hold of any second finds the battery in that second's own file. The
  repeats are stored as read, as every whole-Mac reading is, and compression keeps them cheap:
  `recording_bench generate --days 1` on a Mac17,8 makes a minute file of 805,895 bytes with the
  battery in every second and 804,902 with it once a minute.
- **The disks** are a snapshot the tick took, whose state (complete, failed, exhausted or
  partial, 0 to 3) is a gauge, and whose disks each hold their counters, a failed flag and read
  and write errors. A disk's counter that the snapshot left unread is absent.
- **An interface's or a disk's instance** is its number among those the run met, in the order it
  met them, so a number names one interface or one disk for the whole run. An interface is its
  kernel index and name together, and its label on `interface_received_bytes` holds the index
  as its number and the name as its text. A disk is its driver's and its medium's registry ids
  together: its label on `disk_read_bytes` holds the driver's id and the disk's name, and its
  label on `disk_written_bytes` the medium's id. Past 1,024 interfaces or 256 disks in a run,
  the rest are left out and counted. Gauge 110, `interfaces_seen`, counts the interfaces
  included in the scan, even those without a usable change. The [interface scan](../collector/src/interfaces.rs)
  skips loopback. A reset on one of two
  interfaces leaves a subtotal from the other. Two resets leave a gap. A complete
  disk scan needs at least one disk with a change to measure zero I/O.
- **A core's frequency state** gets a clock label in kHz only when the core families
  match the expected order and counts and exactly one clock table fits the active
  state count. This is an inference. The GPU's states have no clock.
- **The events** take the tracker's numbers, from 1 in a run. Kind 1 is a start, 2 an exec and 3 an
  exit. An exit was noticed as it happened (1) or after the process had exited (2), and a start
  or an exec holds 0. A start's coalition is 0 where the tracker read none.
- **A coalition's program** is its oldest process's, the one of the lowest kernel unique ID, in a
  tick that read the usage of none of its processes, neither alive nor at exit. macOS refuses the
  usage of another user's process and gives its coalition's totals, so those totals are then the
  only reading of what the coalition's processes spent. A tick that read one of them names no
  program and keeps no row for the coalition, since the totals hold that process's usage too and
  would count it twice. The rest of the
  coalition then counts for no App. What a process used between its start and the tick's read of
  the coalitions counts twice where the tick did not read the process and the next one counts it
  from its start. Leaving the coalition out of the tick would lose a second of its daemon to save
  those milliseconds. macOS gives no path for pid 0, so its program is `kernel_task`. A process
  that gave no creation has no age and is not the oldest, and a coalition names no program where
  none gave one or where the oldest gave no path.
- **The sampled change at exit** stays on the process row. If the tick already has a live row
  for this creation, that row wins. Otherwise a final row after the live rows can supply changes
  against a reading of the same creation on the preceding tick, or since the process started
  where it started after that tick. A process that started and exited between two ticks
  therefore has its whole usage in the second of its exit. Its task readings (faults,
  context switches, system calls, threads) are absent as gone because an exit reads no task.
  A parent can reap a process before its final usage is read. The last of the readings the
  collector takes of a process that started lately then stands in for it
  ([collector.md](collector.md#following-processes-between-ticks)), so the row counts what the
  process had used by that reading, and never more than it used. Its memory is absent as gone,
  since the reading is from before the exit, and that tells the row from one of a final reading,
  whose footprint is zero. Where the last reading shows no CPU time past the tick before, or
  nothing read the process, what it used is absent as exit unknown, and where macOS refused the
  final read, as refused. Its memory and threads are then absent as gone too. The row still names
  the process and its program where the tick before read both and no exec was noticed since, so what
  else knows it by its pid, such as its network traffic, counts for its App. A reader takes a
  gauge absent as gone for nothing held at the tick, so the sum of its App is whole. Only a
  reading
  whose creation matches the watch can supply the row's identity and usage. A program needs a
  matching creation and PID version, with no conflicting start time. A measurement in the
  current tick takes precedence over a retained name. A missing match leaves the program
  unknown. If macOS reuses a PID within a tick, the new process's live reading cannot replace
  the old process's reading when computing the change at exit.
- **Event omissions** count starts, execs and exits left out of the sample. The
  [event journal](#event-journal) can supply those observations.
- **Per-process GPU time** stays out, as above.

**What the recording process spent** is a whole-Mac reading the collector copies from the recording
process's own row in the second, the row of the pid it runs as: `recording_cpu_ns`, the user and
system time it spent since the tick before, and `recording_footprint_bytes`, its footprint as read.
No file names that pid, so a reader
could not find the row, and as whole-Mac readings the two get the hour and day summaries every
drawn line has. A copy that is absent carries no reason, which stays on the row: a tick that
pushed no row for the process, or a row that withholds its user or system time or its footprint,
leaves the reading absent. User and system time that add up past an `i64` are left out and
counted with the whole-Mac values left out. The builders it starts run as their own processes
and are not part of it.

**Counters are stored as their change since the previous tick of the same run**, so a reading
needs no tick before it in another file. The change of a process the previous tick read is taken
since that reading. A process that started at or after the previous tick's awake clock began with
every counter at zero, so its first reading is its change. Its start comes from the same macOS
call as its counters. A process that is older than that and was not read then has no baseline, as
does one whose kernel unique ID was not read, since the next tick could not tell that this one
had counted it. `collector/src/files/fill.rs` holds these rules, and process search applies them
again to the saved clocks and starts before it gives a rate. A withheld change is stored as its
reason, never as a zero. The first tick of a run has no elapsed time, every counter is "no
baseline", and its gauges are stored as read. A run's first tick and one after a missed tick
count no new process either, since they follow no tick.

<a id="steps"></a>
**Steps.** The collector keeps some readings to a step
([steps.rs](../recording_files/src/steps.rs)), since a counter of nanoseconds, nanojoules or
instructions carries digits no page shows and no two seconds share, which compress to nothing.
*Measured* on 2026-12-27 over a day of this Mac's minute files, keeping these steps takes them from
1,058 to 808 MB with nothing else changed.

| Reading | Step |
|---|---|
| CPU time, GPU time, the time of a core's and the GPU's states | 0.1 ms |
| a disk's time | 1 µs |
| Energy | 0.1 mJ |
| Instructions and cycles | 1,000,000 |
| Memory footprint | 16 KiB, a page of memory |
| Temperature | 0.1 °C |
| Every other reading | as macOS gives it |

- A counter's change is the change between its two totals, each rounded down to a step. What one
  second leaves out so counts in the next, and any run of changes adds up to within one step of the
  counter's own, while one second alone may hold up to a step more or less than it spent. Rounding
  each change instead would lose half a step a second for as long as a process does little, and
  carrying what was left out from tick to tick would keep a second set of counters to the same end.
- A change that rounds to nothing is kept as 1, which is under every step and so names no amount. A
  counter that moved never reads as one that stood still, and a page says less than its last digit,
  such as less than 0.01 cores.
- A gauge goes to its nearest step, and to one step where it is less than half of one, since a zero
  says there is nothing there and a temperature of zero that its sensor gave nothing.
- Bytes on disk and resident memory have no step, since macOS counts them in blocks of 4 KiB and
  pages of 16 KiB.

A file an older version wrote holds the digits as they were read. Nothing marks which a file holds,
since a reader takes either as it is.

<a id="fastest"></a>
**The time on the fastest cores.** An Apple chip has two or more kinds of core, and macOS counts, in
each process's usage and in each coalition's, how much of the CPU time went by on its performance
level 0, which `sysctl hw.perflevel0.name` calls Super on an M5 Pro and Performance on chips before
it. *Measured* on 2026-12-28 on an M5 Pro with 6 super and 12 performance cores: of 18 busy threads'
24.1 s of CPU time it gave 8.9 s as spent there, which is 6 cores for 1.5 s, and of a background
process's none. The time on the other cores is the rest of the CPU time. macOS does not say which
numbered core a process ran on, so no file does. The reading takes no call of its own, since the
calls that give the CPU time give it. A process row kept the instructions it ran on those cores in
its place until 0.8.19, which no page drew.

<a id="coalition-memory"></a>
**The memory of a coalition.** macOS totals no memory for a coalition, and gives the footprint of
another user's process to root alone. Its own `top` runs as root for any user and prints every
process's footprint, so about once a minute the collector takes from its listing the
processes macOS refused (`collector/src/footprints.rs`). A coalition that keeps a row holds the sum
of its own processes' footprints as that listing gave them, in every second until the next one, so
the reading is up to a minute and a few seconds old. `top` rounds each down to a whole kilobyte,
megabyte or gigabyte with at most four digits, so a process of 12 GB can read up to one short. A
process that started since the listing adds nothing until the next. The footprint is refused in a
second no listing covers: a run's first few seconds, and after a listing that failed. A file of
0.8.20 and before holds no footprint of a coalition, and a read counts no coalition as a member
under that measure there, so it says as before that the App has no memory rather than that macOS
refused it.

<a id="external-traffic"></a>
**The external traffic of a process.** macOS gives no count of a process's network bytes without
root, so the collector runs the `nettop` macOS comes with, which reports once a second what every
process received and sent on any interface but loopback since its report before
(`collector/src/external_traffic.rs`). Each report comes some 30 ms into a tick, once the tick has
drained the exits it noticed and before the second is written, so what a process moved in the
second before it exited counts too. A process that started after the tick listed them has its first
row in the next second, which takes what the report says of it too. A tick waits up to 80 ms after
that drain for a report that is late, as on a Mac whose other readings take little time. A second
takes its bytes only from a report that came within 200 ms of its tick and 900 to 1,100 ms after the
one before. In any other second they have no baseline for anybody, as in a run's first few seconds.
*Measured* on 2027-01-01 on an M5 Pro, in known seconds every one of 181 downloads of 1,272,972
bytes, each about 60 ms long, read as that or up to 1% more, which is the headers the count includes,
and so did downloads over HTTP/1.1, HTTP/2 and HTTP/3 and uploads. A process the report does not name
moved nothing. The program names a process by its pid alone, so two processes that had one pid in a
second both withhold their bytes. A coalition that keeps a row holds the sum of what its processes
that macOS refused the collector moved, and a row of one of those, as at its exit, withholds them as
refused. A count over 64 GiB in a second is the program's error and is withheld as an overflow. The
bytes of a process in a file of 0.8.33 and before are not read.

The program's own cost has two limits. It keeps up to 740 bytes of every process that ever used the
network, so it is started anew past 32 MiB, which takes some 40,000 of them and leaves two or three
seconds unknown. Past 2% of a core over ten seconds, which takes some hundred programs a second that
each start and use the network, it is stopped and the traffic is unknown for the minute after.

**Per-process GPU time is not recorded.** The GPU driver names each client only by a process ID,
which cannot say which process created it after the ID is reused, so the collector keeps it
unavailable (`collector/src/collector.rs`, `prepare_process_gpu`). Recording it later is a new
column, under Versions.

**Reading one second.** In a minute file a hold decodes the columns of that one file that its page
shows. In the open file, gauges are stored as changes within the file, so a hold replays the file
up to its second. A hold that names a reading reads only the file of the run that took it. A hold
of a second alone reads the file of each run that read the second's minute, since it shows the
newest reading of the second. On the CPU page a hold also reads the tick before, since a busy
share runs from the tick before it, and at a minute's first second that tick lies in the minute
before.

**Never stored:** a made-up value. A failed source leaves its readings absent for that second, and
an absent reading is a gap on the chart.

### GPU driver readings

These are whole-Mac gauges from one accelerator snapshot, including on the
first tick. Code 114 identifies the provider within a boot. A missing field
leaves a gap for that field alone. Zero is a reading.

| Code | Driver field or meaning |
| --- | --- |
| 96, 97 | System memory in use and allocated, in bytes. |
| 128, 129, 130 | Device, renderer and tiler utilization, each from 0 to 100 percent. |
| 131, 132 | `recoveryCount` and `lastRecoveryTime`. The latter has no verified clock or unit. |
| 133 | `In use system memory (driver)` in bytes. Keep it separate from 96. |
| 134 | `Allocated PB Size` in the driver's own units. |
| 135, 136 | `SplitSceneCount` and `TiledSceneBytes`. |

Summary lines 100 through 108 follow gauges 128 through 136 in order. The
page takes the six driver details from the selected second. Counts show the
reported totals. Raw numbers come directly from integers at that tick, even
when the floating-point summary would round them.

### Device and sensor evidence

Whole-Mac code 111 is Foundation's thermal state, 0 nominal, 1 fair, 2 serious and 3 critical, apart
from thermal pressure, which has five levels of its own. Line 56 keeps it in the hour and day files.
A span of either, or of memory pressure, is read as its highest, since states have no mean.

The following whole-Mac codes describe a single tick. They survive sealing and stay
out of hour and day averages. An absent field means unknown.
Interpret native 64-bit identifiers and unit codes as unsigned bit patterns.

| Code | Meaning at the recorded second |
| --- | --- |
| 112 | Age of the battery observation in continuous nanoseconds including sleep. Zero marks a fresh sample. |
| 113, 114 | Registry entry IDs of the battery and GPU memory provider, respectively. Compare within a boot. |
| 115, 123 | IOReport channel ID. The label carries the driver ID and channel name. Code 115 uses the core slot. Code 123 uses 0 for GPU energy and 1 for GPU performance states. |
| 116 | Four bytes of the winning SMC temperature key in big-endian order. Instances 0, 1 and 2 mean SoC, CPU and GPU. |
| 117, 118 | Number of usable and discovered temperature sensors in each of those families. A partial maximum only covers the usable sensors. |
| 119, 120, 121 | New thermal state, thermal pressure or memory pressure when adjacent observations differ. A missing observation breaks the comparison. |
| 122 | Fan count from `FNum`. Zero means the controller reported no fans. Missing RPM leaves a gap at that fan's own index. |
| 124, 125 | Native IOReport unit codes for the core and GPU slots in 115 and 123. State times are stored in ns and GPU energy in nJ. |
| 126 | Per-core clock label confidence, 1 inferred or 0 unavailable. |
| 127 | Temperature key enumeration, 1 complete or 0 incomplete. Even a complete list can have fewer usable readings than candidates. |
| 137 | Individual SMC temperature. The instance holds the four key bytes in big-endian order. The value holds the unsigned IEEE 754 binary32 bits of °C, or −1 for an unavailable reading. |
| 138 | Age of the individual temperatures in continuous nanoseconds, including sleep. The collector reads them each second and writes zero. Flightdeck 0.6.23 and earlier read them every ten seconds and repeated them with their age in between. |
| 139 | Number of individual temperatures read before applying the tick's capacity limit. |

The CPU and GPU temperature groups are inferred from key prefixes. Each group reports
the hottest usable value in °C for that tick. A change of key can move the peak.
The individual readings cover four-byte float keys beginning with `T`. Only finite,
positive temperatures are usable. Missing age or count, or an age over ten seconds,
leaves the list unavailable. A short list or incomplete enumeration leaves surviving
keys visible with a partial list warning.

System power is what the SMC's own total, `PSTR` in watts, shows a second later, which is
the adapter's power, `PDTR` in watts, less what the battery takes, `B0AP` in milliwatts. A tick
reads all three and records the difference where the total is what the difference of the second
before was, and the total itself otherwise, so a Mac with no battery records `PSTR`. The SMC
renews the total and the adapter's power together once a second, and the battery's at another
place of the second. Measured on an M5 Pro on its adapter, a renewal gives the mean of the second
that ends with it. So a run [moves its ticks](../collector/src/files_run/alignment.rs) to just
after the renewals of the total, and a tick's power covers the same second as the work of its
processes. What span the battery's power covers, which a Mac with no adapter records, was not
measured. In a recording of Flightdeck 0.8.25 to 0.8.29 the power trails that work by up to a
second, the same through a run, and in an older one by a second more.

Fan slot N uses `FNAc` in RPM with N replaced by the decimal slot number. Zero watts and a stopped
fan are valid measurements.

### Identity, written once a file

Within a boot, the kernel's nonzero unique ID identifies a lifetime. Check the PID and
the awake clock at process start before joining readings. An exec changes the PID version
within that lifetime. Each distinct combination of PID, unique ID, PID version, start and
program gets a file entry ahead of its first row. If a later observation recovers a missing
name or start, the earlier evidence remains unchanged. Each observation with a zero unique
ID gets its own entry. A shared table index alone cannot establish continuity.

Each distinct combination of coalition and program gets an entry too, so a coalition that
counts for an App in some seconds and for none in others has two.

Each second references entries by their index. Programs (executable name and the path of
the outermost `.app` bundle), coalitions, network interfaces, physical disks and frequency
states also have tables. Machine facts (model, chip, architecture, core counts, memory
size, core clusters and the boot's wall time) appear once in the header.

### Two ticks in one wall second

A tick's wall time is when it fell due, and not when its read began. A read begins some milliseconds
late, and how many varies, so a run whose ticks fell due just before a wall second ended would name
some of them by the next second. A chart would then show a second missed that was read.

Two ticks can fall in one wall second, so only a later wall second is a set back. A file may hold
two seconds of one wall second, kept in tick order, and the tick number tells them apart. A run
opens a new file, with the next part, when the wall clock goes back to an earlier wall second than
its last second's, and at every bound under Bounds and what the writer does.

A run's tick numbers only grow, and the writer asserts it, since a reader refuses a file whose tick
numbers do not increase, so a second out of order would cost every second after it in its file.

A reading is named by its wall second, run, part and tick number, and every tie in this document
is broken in that order: earliest wall second, then the run whose 128 bits sort first, then the
lowest part, then the lowest tick number.

A held App or executable takes the members and elapsed time of that exact tick.
The ranking, the Apps list and the links between them keep the name across a
resize. A chart point that averages both ticks labels the reading “combined”.

## The open file

The process appends each second to `open/<minute>-<run>-<part>.open` as one or more records:

```
length       u32 little-endian, the bytes after these 8
crc32c       u32 little-endian, of the bytes after it
kind         u8: 1 header, 2 piece of a second
piece        u8: the piece's number in its second, and whether it is the last
raw_length   u32 little-endian, the piece's decompressed length, at most 256 KiB
payload      one zstd frame of raw_length bytes, made with ZSTD_compress2
```

- The header record comes first: magic `FDOPEN03`, format version, which is 5, run, part, wall minute, boot,
  the run's retention offset and the machine's facts. The facts are, in order, the model, the
  chip, the architecture, the CPU and GPU core counts, the memory size, the chip's two
  performance levels (each a name and a count of logical CPUs) and the boot's wall time in
  nanoseconds, each a presence byte and then its text, as a length and bytes, or its number, as a
  varint (`recording_files/src/facts.rs`), so a fact whose read failed is absent.
- **A second is one or more pieces.** The process encodes a second, its new identities first, into
  pieces of at most 256 KiB raw, and compresses each with `ZSTD_compress2` at level 1, which
  writes the content size into the frame. Each piece is a whole record, so the process writes it
  with one `write` once it is complete, and a decoder decompresses one piece at a time into a
  256 KiB buffer.
- A second whose last piece is missing is torn, and so is every second after it.
- **Integers are LEB128 varints**, signed ones zigzagged. An idle process's changes are zero, and
  fixed 8-byte fields would make most of the record zeros.
- **A process whose changes are all zero and whose gauges did not move** is its index and one state
  byte. *Measured* with `ps -A` twice a second apart on 2026-12-01: 23 of 979 processes changed
  their CPU time at `ps`'s 10 ms resolution, and 18 their resident memory. `top -l 2 -s 1` the same
  day showed 54 of 994 with idle wakeups and 43 of 994 with CPU in one second. The sizes below
  assume a quarter of processes change at rest, which these counts suggest is high.
- **Gauges** (a process's resident memory, footprint and threads) are stored as their change since
  the same process's previous second in the file, and as read where the file first names it. A
  coalition's footprint is stored as read in every second, so its row is never the index and one
  state byte alone. *Measured* on 2026-12-29 with both versions recording one Mac side by side: the
  open files of a minute took 400,917 bytes rather than 370,426, and a sealed minute file 49,657
  rather than 48,868.
- **What started a process** is item 13, the process's index and the program's, after the row that
  first says so and again only where a later second says another. So it costs a quiet second
  nothing. A second that cannot say leaves what the file said before.
- **Version 4**, which 0.8.23 to 0.8.33 wrote, holds eighteen readings of a process rather than
  twenty and eleven of a coalition rather than thirteen. A reader gives the external traffic of both
  as not recorded.
- **Version 3**, which 0.8.21 and 0.8.22 wrote, holds no item 13. A reader says of each of its
  processes that nobody is known to have started it.
- **Version 2**, which 0.8.20 wrote, holds ten readings of a coalition rather than eleven. A reader
  gives its footprint as not recorded.
- **Version 1**, which 0.8.19 and before wrote, holds a process's super-core instructions where the
  time on the fastest cores stands now, and nine totals of a coalition rather than ten. A reader
  skips the first and gives both rows' time on the fastest cores as not read.
- **A coalition's entry** is item 4 and the coalition's ID where it names no program. Where it
  names one, it is item 12, the ID and the program's index, after that program's own item.
- **Recovery** reads record by record and stops at the first that fails: a length shorter than its
  header and kind, or past the file's end, or past 257 KiB; a CRC that differs; a kind it does not
  know; a payload without the zstd frame magic; a frame whose content size is not `raw_length`;
  `raw_length` over 256 KiB; a payload that does not decompress to exactly `raw_length` bytes; or
  one that does not decode. Everything before it is whole.

### Optional process network bytes

These counts come from the sockets macOS reports to the collector, by interface, and stand beside
the [external traffic](#external-traffic) of each process, which leaves none of it out but loopback.
Ordinary recordings include counts for reported sockets when available. The
partial flag describes omissions among those reports. Even when it is clear,
macOS may have omitted other traffic. In a separate trial, `--trial-network`
requires a fresh private directory named `files` and can accompany the exit CPU trial.

Open item 11 follows the process rows. It contains eight unsigned varints. The first
is a zero-based process row within the tick, in strictly increasing order. Next
come received and sent bytes for loopback, then other interfaces, then unknown
interfaces. The final value is 1 for partial coverage or 0 otherwise. Each row
requires positive elapsed time, a positive PID and a nonzero process unique ID.
An absent row means unavailable. A row of zero counts records an observation.

The optional unsigned minute column `(8 << 56) | (4 << 16)` uses the same fields
in process order and then tick order. Its first field counts process rows skipped
from the beginning of the part or from just after the previous reported row.
The encoder checks that each pass sees the same readings. Recovery of a torn
open file replaces the corresponding readings through its last complete tick
and keeps the verified minute's suffix. No item or column is needed for a
recording without readings. See [C5](recording-research.md#c5-process-network-bytes)
for the limits of attribution.

### Optional exit evidence

An ordinary exit event identifies the executable version when both creation reads
agree with the watch, even if the exit clock is missing. Without an exit witness,
the final resource row counts what the last reading shows and the event claims no
lifetime total.
If the process has been reaped with no last reading to stand in, or the PID reused,
the watch alone can identify the lifetime. In that case the event keeps its
nonzero watched ID and the reasons the image and CPU are unavailable in item 10.
The process entry has an unknown ID. The event claims no version, parent, program,
exit time or counters. Without a verified watch the recorder cannot make this link.

Use `collector --files PATH --trial-exit-cpu` to record lifetime CPU evidence. A collector
built with `incident-probe` and given `FLIGHTDECK_INCIDENT_JOBS` also writes this
extension. Both require a fresh directory named `files` under a private
[trial](phase-0.md#reproduction).
An existing directory, another final name or an ACL on the new directory fails startup.
An ordinary collector can recover the trial and resumes ordinary recording.

An open event with item tag 9 can identify a lifetime through its process entry but
has no separate exit payload. An absent total is unavailable, even if the process
has sampled changes. Item 10 has the same number, kind (3), process index,
coalition (0) and notice, followed by one length byte and at most 94 payload bytes.
The [decoder](../recording_files/src/exit.rs) requires these fields in order and consumes
exactly that length within the same checksummed piece. A short or invalid item loses the whole
tick. Tags and flags are single bytes. Other numbers are unsigned varints except for the
zigzagged versions.

1. Flags and watched kernel ID (0 if unknown). Bit 0 adds the matching PID version. Bit 1
   adds the parent's nonzero kernel ID and original PID version. Other bits are reserved.
2. Exit clock on the awake timebase. Tag 0 precedes nanoseconds. Tags 1, 2 and 3 mean
   unread, still live and overflow. A nonzero native clock can witness exit even if its
   conversion overflowed.
3. Final usage. Tags 0 through 7 are overflow masks for cumulative user CPU, system CPU and
   awake start time, in that order from the low bit. Each clear bit contributes a value in
   nanoseconds, including measured zero. Tags 8 through 12 mean refused, gone, no exit witness,
   unverified watch and changed creation. Tag 13 adds a creation failure reason.
   Tag 14 stores an observed minimum. It carries the failure code and any creation
   reason, then two unsigned varints for cumulative user and system nanoseconds
   at the last trusted live reading. Zero is a valid observation. A minimum requires
   a nonzero watched kernel ID. An unverified watch or a conflicting creation cannot
   support it. Readers predating tag 14 can reject even a trial with otherwise
   familiar extended events.
4. Image. Tag 0 precedes the inclusive first and last ticks of observations of the program
   named by the process entry. These ticks do not date the exec. Otherwise the tag is the
   failure reason. Both reason fields use the program codes 2 through 7 for refused, gone,
   unsupported, changed, invalid and exhausted.

The enclosing file and tick identify the boot, run, part and observation time. A measured
total needs a matching watch and an exit witness. Never add it to sampled changes or use it
as a rate. The same restriction applies to an observed minimum. Subtracting sampled
changes from a minimum cannot establish the remaining lifetime CPU. When the image
at exit is unknown, the watch can connect the exit to a selected process on the same
boot by PID and kernel ID. It cannot identify the program running at exit.
A missing parent makes no claim about the parent process.

### Event journal

The tracker fills reusable blocks continuously. Each sample cuts the sequence at its last
event number. The writer follows process identities across every cut, including quiet seconds.
The first 20,736 events fit in the sample. If more arrive, the sample ends the part and the
writer saves the **whole sequence** for that tick, including the prefix. This preserves the
order across processes that the minute encoder otherwise discards. A tick without a saved
sample cannot publish event pages.

The writer syncs consecutive pages of up to 4,096 events under `events/pending/`. Each page has the
open header, a single tick and its own program and process identities. Page numbers start at zero.
The writer saves the pages of one tick in five equal parts, one at each of the five ticks after it,
so no second pays for a whole burst. A tick that follows another burst closely has five ticks of
its own all the same. The writer waits for no further tick once the run ends, or once the events
not saved yet fill half of their file, so it never falls far behind. After checking the count and
syncing the sample, its directory and the staged pages, the writer renames the entire directory
under the part's original open name. The group name gives the tick, the preceding event number and
the count in decimal. The last event is `before + total`. A restart discards unpublished pages, so
a run that is killed can lose the pages of its last six ticks. A reader never takes a pending
group, so a process search or a process card that covers a burst is incomplete until its pages are
published, five ticks later. A full disk costs a tick its whole group, and so does a burst too large
for the 64 MiB file its events wait in, but neither ends the run, since the sample still holds the
first events and counts the rest as omitted.

Process inspection checks the page set, run, boot, part, clock and event numbers. It uses the
published sequence once in place of the sample's event range. A full inline range with positive
omission counts and no publication cannot give a complete process search or process card.
The sample itself remains available for charts. One query can list 4,096 sample parts and
4,096 ordinary event pages. A larger query is refused. These are bounds on a single read,
independent of how long the collector has been running.

Detail retention removes the pages before retiring their sample. A pending publication delays
retirement. If recovery loses the final tick, it isolates that tick's pages with the damaged
input, leaving surviving ticks readable.

### When a write fails

- **A short write or a failed write** of any kind leaves a torn record. The process truncates the
  open file back to the end of its last whole second, with `ftruncate`, and places its next write
  there, before it appends again, so the next record follows the last whole one with no hole and
  nothing after the tear is lost to recovery. That second is a gap, which the process reports, and
  no failed write ends it. Where the truncate itself fails, the file takes no further second, and
  the next second opens a new part, since recovery stops at the tear.
- **A full disk** (`ENOSPC`, or `EDQUOT` for a full quota) ends no process. It stops appending, and
  its seconds are a gap. The process tells the app that the recording is paused, checks the free
  space each minute, and resumes on its own (How the app runs the recording process).

## The minute file

```
prefix      64 bytes: magic FDMINUT5, format version, header length, header CRC32C
header      run, part, wall minute, boot, retained stamp, machine facts, second count,
            the record count and interval elapsed sum of each ten-second span and of the minute,
            and the column directory
columns     each a zstd frame, or raw bytes where it is under 64 bytes
```

Each entry of the column directory is 32 bytes: the column's id (what it holds, such as every CPU's
user ticks), encoding, value count, offset, stored length, decompressed length, and the CRC32C of
its stored bytes. Entries are sorted by id, each id once, and ids put the columns one page reads
next to each other, so a reader merges them into one read.

**A minute file holds seconds and nothing made from them.** What a page draws over ten seconds or
more of a minute, a read and an hour's build make from its seconds (Summaries).

<a id="codes"></a>
**A column's codes.** Nearly every column (form 4) is a list of unsigned codes most of which are
zero, since most of what a Mac reads in a second is what it read the second before. The list is cut
into blocks of 4,096 codes, each a [sparse row](#sparse-rows), so a block of zeros takes one byte
and a reader steps over it at once.

A column of readings opens with two codes, how it keeps its values and the step it keeps them to
(`recording_files/src/minute/values.rs`):

| First code | A value is kept as | For |
|---|---|---|
| 0 | 0 for none, 1 for a change within a step, otherwise one more than its steps, and where the step is one, the value itself | counters |
| 1 | its change in steps from its owner's value before it | gauges, and the bits of a float |
| 2 | its change in tenths of a degree from its owner's value before it | temperatures kept as an f64 |
| 3 | the same of one more than its tenths, 0 for a sensor not available | temperatures kept as the bits of an f32 |

The step is the reading's own, under [Steps](#steps), where every value of the column is in it, and
one otherwise. The reader takes it from the file, so it needs no list of the steps the recorder
used, and a minute sealed from an open file of an older version, whose readings were kept to no
step, still holds every digit. A reader refuses a counter of a process below zero, since no such
count falls. A float that is no temperature, such as a load average, keeps its
bits, whose step is the power of two they all end in.

**The columns**, in the order of their ids. Where a column says its form, it holds plain varints and
bytes and no codes.

1. **The seconds**, `5 << 56`, form 1: each second's offset in the minute (0 to 59, never
   decreasing), tick number, clocks, elapsed time and sources read.
2. **The labels**, `(6 << 56) | 3`, form 2: the name of an interface or a disk and the clock of each
   frequency state. The [traffic](#optional-process-network-bytes) of processes, where some have
   any, follows at `(8 << 56) | (4 << 16)`, form 1.
3. <a id="names"></a>**The names**, `11 << 56`, form 2: each process group's App and executable, in
   the order of the Apps' keys and then of the executables' names. A group is its App's kind, then
   the App's key and, in a bundle, the executable's name, each as how many bytes it shares with the
   group's before it, how many follow, and those. Outside a bundle the key is the name. The Apps, the
   process groups and the programs of a minute all follow from this one column, since a program is a
   process group, but for the group of the processes whose program was not read. A program that ran
   nothing in the minute and [started](#starter) something in it is a group without members.
4. <a id="members"></a>**The members of a group**, `(11 << 56) | 1`: for each group, how many
   processes it had in each second and then how many coalitions, each as its change from the second
   before, then its odd members. Those are the ones that withhold a measure: how many ways they do,
   and for each way its second, as its change from the last, what it withholds, and how many more
   members of the second do the same. Each measure takes two bits of what a member withholds, with 0
   measured, 1 missing, 2 refused and 3 dropped. A combined measure counts the member once, with a
   drop taking precedence over refusal and then absence. A group's members are its processes and the
   coalitions whose program is one of its own. A coalition is a member only under the measures it has
   a reading of, which are CPU, the time on either kind of core, disk, power, idle wakeups, the
   memory footprint and the network, so resident memory, threads and page-ins count processes
   alone. It is none under the footprint in a file of 0.8.20 and before, and nobody is a member
   under the network in one of 0.8.33 and before.
5. <a id="sums"></a>**The sums of a group**, `(11 << 56) | (1 << 32)` with the measure's number, one
   column a measure: what the group's members read together in each second of the file, in the
   measure's step, 0 in a second none was read in. A member adds nothing where one of the measure's
   readings is absent from its row, and, under a counter measure, where its App takes none of its
   changes, as across an exec. A gauge's level counts there. Measure 10 is the time on the
   [fastest cores](#fastest) and 11 the time on the others, whose sum takes each member's CPU time
   less its time on the fastest, 0 where rounding puts that below 0. Measures 12 to 14 are the
   [external traffic](#external-traffic), both ways, received and sent. An App's second is the sum of its
   groups', which is exact since each member of an App is in exactly one of its groups.
6. <a id="machine"></a>**The whole Mac's columns**, `12 << 56` with the reading's code, one column a
   reading: how many instances it has, then for each the numbers it skips after the one before and a
   bitmap of the seconds it was not read in, and then each one's values. Every core's time in each
   frequency state is one column, since a page draws them together and most stand still.
7. <a id="processes"></a>**The process table**, `13 << 56`: the processes in the order of the
   kernel's unique ids, those with none first by pid, a field at a time: the unique id, the pid, the
   pid's version, the start and the program, a process group's number plus one or 0. Each is its
   change from the process before. The kernel numbers processes one after another, and its pids too,
   so a pid's change is taken less that of the unique id, and a version's less twice that, since most
   processes are started by an exec. A process seen before its start was read, and again after, has
   an entry for each.
8. <a id="rows"></a>**The rows**, `| 1`: for each process, how many seconds pass before its first
   row, then for each that has one how many come after its last, and then a bitmap of the seconds
   between them it has none in. A process that ran all minute takes one code.
9. <a id="withheld"></a>**What a row withholds**, `| 2`: one code a row, 0 for nothing. Otherwise
   it is each reading's absence and the row's attribution, three bits each, with the attribution
   after the first eighteen readings and the network's two after it, given whole after a 17
   the first time and then by its place among the last sixteen given. Every row of a process macOS
   refuses so takes one small code.
10. <a id="events"></a>**The events**, `| 3`: for each process, which of a start, an exec and an exit
    it had, in that order, and whether the exit was noticed after it happened. A process with other
    events, such as two execs, has how many instead. Then come the second of each process's first
    event, the time between its others, the coalition of each start, and the kind, notice and
    coalition of each event no code said. Last comes the number of each second's first event in the
    run. **The order of events within one second is not kept,** nor so the number of any but the
    first: a reader numbers a second's events in the order of their processes. The events of one
    process keep theirs. No page shows a number, and the events that took 25 MB of a day with them
    take 5 without.
11. **The evidence of the exits** that have some, `| 4`, form 2: each one's process, its second and
    the same [length and payload](#optional-exit-evidence) as item 10 of a second, by second and
    then by process.
12. **What started each process**, `| 5`, in a minute that says it of one: for each process, the
    process group of the [program that started it](#starter) plus one, or 0 where nobody is known
    to have. Where a minute learned two of one process it holds the later. *Measured* on 2026-12-29,
    it took 1,582 bytes of the 231,497 of two minutes of this Mac, 0.7%.
13. **The values of the rows**, `| (1 << 32)` with the reading's number, one column a reading: the
    value of each row that holds it, process by process and each process's by its seconds. The time
    on the fastest cores is number 18, since 4 names the instructions a file of 0.8.19 and before
    holds, and the bytes a process received and sent are 19 and 20. *Measured*
    in recording-research.md, Compression: data sorted by process first compressed 1.9 to 7.8 times
    better than data sorted by time first.
14. **The coalitions**, `14 << 56`: each one's id as its change from the one before, then its program
    as a process's, and then columns 8, 9 and 13 of the coalitions' rows, which have no attribution.

*Measured* on 2026-12-27 on a minute in six of a day and a half of this Mac's recording, of 18 CPUs,
sealed again from what FDMINUT4 held, with the readings in the steps the collector keeps now: 153
columns, and 262 MB a day where the same minutes took 996.

| Part | A day |
|---|---|
| The values of the rows | 128 MB |
| The process table | 40 MB |
| The sums of the groups | 33 MB |
| The whole Mac | 28 MB |
| The names | 9 MB |
| Headers | 7 MB |
| Which rows there are and what they withhold | 6 MB |
| The events | 5 MB |
| The seconds, the members and the labels | 5 MB |

**Reading one series** is one read of the first 64 KiB, which holds the prefix, a directory of
5 KB and in most minutes all a chart by App draws, a second read only where the header is longer,
then one read of the columns a page needs past it, checked against their CRC32C before they are
decompressed. A chart by App or by process over its newest sixteen minutes reads the seconds, the
names, the members and its measures' sums. A chart by App sums each App's groups, and a chart of an
App by process decodes the sums only through that App's groups, which lie together. Neither reads a
process row, so a failed process column costs neither, and a failed column of sums costs only its
measure.

**Apps are grouped in one place.** The seal groups a minute's rows into Apps and process groups for
their members and sums, and the reader of an open file groups its rows by the same function in the
format's crate, so the knowledge lives once. A coalition joins the App and the process group of its
program, and none where it names no program.

<a id="older-minutes"></a>
**The older minute file.** Flightdeck 0.8.17 and before sealed FDMINUT4, which a reader and a build
take until retention has deleted the last of them (`recording_files/src/minute/older.rs`, and
`recording_files/fixtures/minute4` for the tests). It has a column for each instance of a whole-Mac
reading, some 1,070 of them, each with a bitmap of its seconds. Its tables of Apps, process groups
and programs are three columns, its processes are in the order the file first named them, each
row's absences and attribution are two columns, and its events hold their numbers. It keeps the
status of each member of a group by itself, and each group's seconds with their counts. It also
holds the ten-second summaries of every line, App and group, 18% of the file, which nothing reads any
more.

**Encodings.** Integers are varints. A float reading (watts, fan speed, load average) is kept as its
IEEE bits. Columns are zstd frames at level 3 with the content size in the frame,
except one under 64 bytes, which is stored raw. An hour or day build makes each frame in one call,
`ZSTD_compress2`. A seal never holds a whole column, so it pledges the column's length and streams
it through `ZSTD_compressStream2` in chunks of 128 KiB. A column of one chunk is the frame one call
makes. A longer one can be another frame of the same bytes, since zstd's block splitter cuts a
128 KiB block by what it sees of it: *measured* on 2026-12-03, the CPU column of a minute of 2,000
processes, 632,750 bytes decompressed, took 462,125 bytes streamed against 462,036 in one call, and
9 MB of random small varints one byte more (`recording_files/src/compression/tests.rs`,
`recording_files/src/minute/tests.rs`).

## Which level a chart reads

The recording keeps the seconds and four levels of summaries of them, under Summaries.

| Level | Span | Kept in |
|---|---|---|
| Second | 1 s | open files and minute files |
| Ten seconds | 10 s | hour files, and made from the seconds of a minute file |
| Minute | 60 s | hour files |
| Ten minutes | 600 s | day files |
| Hour | 3,600 s | day files |

**The rule.** A chart reads the coarsest level whose span is no wider than the time one pixel of its
plot covers, its range over its width in device pixels, and each second where even a second is wider
(`recording_files::level::level_for`). A chart of `R` seconds over `P` pixels, `P` at most 8,192 as
below, so reads `R / s` points at a level of span `s`, with `s <= R / P`, so at least `P` points;
and since the next level up is at most ten times as wide, and was too wide, fewer than `10 P`
points, up to the hour level, past which nothing coarser is kept. A read takes the plot's width
rather than a level and picks the level itself (`recording_files::read::Reader::read`), and a plot
wider than 8,192 device pixels reads as one that wide (`PLOT_PIXELS_MAX`), so a read at the second
level covers fewer than 81,920 seconds, about 23 hours of minute files, whatever chart asks. A span
of a whole-Mac line keeps how many readings it has, their sum and the highest, so its mean counts
every second and a peak stays findable at every level, to a part in two million in an hour or day
file. An App's span keeps integer sums in their measure's [step](#steps) with the counts beneath
them, so a coarser span is the merge of the finer spans within it to within a step. A line's is too,
but for the last bits of its sum, which is a float.

*Measured* on 2026-12-01 with a test of the app's input harness, run once and not kept: at the
default window of 1,320 by 900 points the Overview's plots are 254.5 to 284 points wide, 509 to 568
device pixels on a Retina display. At 568 pixels each level is taken from the range where its span
reaches one pixel's time, the span times 568:

| Level | Taken from |
|---|---|
| Ten seconds | 1.6 hours |
| Minute | 9.5 hours |
| Ten minutes | 3.9 days |
| Hour | 23.7 days |

so these ranges read:

| Range | Time a pixel covers | Level | Points |
|---|---|---|---|
| 16 minutes | 1.7 s | Second | 960 |
| An hour | 6.3 s | Second | 3,600 |
| Six hours | 38 s | Ten seconds | 2,160 |
| A day | 152 s | Minute | 1,440 |
| A week | 1,065 s | Ten minutes | 1,008 |
| 30 days | 4,563 s | Hour | 720 |
| A year | 55,521 s | Hour | 8,760 |

A year is past the widest level, so it draws about fifteen points a pixel. At 284 pixels, a plot
measured in points rather than device pixels, each boundary is twice as far, so an hour reads ten
seconds and six hours read minutes, and the other ranges keep their levels.

**Runs that read a second twice.** At the second level each reading is a point, so the counts above
hold for one run. Two runs whose clocks overlap, as after the Mac's clock was set back, read the
same second twice, and an hour of them can hold more readings than the 4,096 points a chart paints
(`LIVE_SAMPLE_LIMIT`). Such a chart reads the ten-second level instead, whose span merges every run
that read it, so an hour draws at most 362 points (`read_files` in
`desktop/src/live_files_chart.rs`).

**Today.** A day file exists only for an ended day, and an hour file only for an ended hour, so a
range that reaches today reads today's ended hours from their hour files and the current hour from
its minute files and open files, and merges them into its level's spans.

**A part of an hour.** An hour file holds the Apps of its whole hour, about 5 MB for each measure on
a Mac that runs 850 Apps in it, and one read may keep 32 MiB. A read of a part of the hour keeps the
Apps of the ten minutes its range touches, so a short range near an hour's end does not take the
memory of two hours, and a held second that steps on opens the file again only where it enters
another ten minutes (`apps_kept` in `recording_files/src/read/summaries.rs`).

**What changes on a chart.** Today's glossary, under Point, draws every reading of a chart's newest
sixteen minutes and ten-second points before them. Under this rule a chart of a day draws minute
points throughout, the newest included, since sixteen minutes are seven pixels of it. The glossary
changes when the app's reader moves to these files.

## Hour and day files

```
prefix      64 bytes: magic FDHOURF4 or FDDAYFL3, format version, header length, header CRC32C
header      wall hour or wall day, retained stamp, the counts of inputs, columns, Apps and process
            groups left out, a bit for each minute of the hour or hour of the day an input
            filled, the counts of runs, Apps and process groups, the Mac's facts as the newest
            input that holds any gives them, encoded as an open file's header does, the record
            count and interval elapsed sum of each span of each level, and the column directory
columns     each a zstd frame, or raw bytes where it is under 64 bytes
```

An hour file holds an ended wall hour's summaries at two levels, its 60 minutes and its 360
ten-second spans. A day file holds an ended wall day's at two levels too, its 24 hours and its 144
ten-minute spans. Each covers the whole
Mac, its Apps and its process groups, across every run that read the period.

**Column order** keeps the columns one chart reads together.

1. The run, App and process group tables and where each App's rows are, followed by the oldest
   stamp and source ranges, the line counts shared by both levels, and the ticks.
2. Each level, the coarsest first. A chart of a day reads an hour file's minute columns,
   which lie nearest its header.
   1. the columns of each line a page reads of the whole Mac, holding its instances' summaries
      over the level's spans, since a page draws a line's instances together, such as every CPU.
      Each column holds a chunk of 256 instances, so a line of more takes a column for each
      chunk, next to each other;
   2. for each App measure, in the order CPU, memory, disk, power, then the other measures, the
      rows of the Apps that have rows of their own. Each column holds as many owners as have
      184,320 spans at the level, 512 at ten seconds, so it fits a column's bounds, and a
      measure of more takes a column for each chunk;
   3. the same for process groups.

**An App of one process group has no rows of its own**, since each member of either is a member of
the other, and most Apps have one: *measured* on 2026-12-27, 813 of 831 in an hour of this Mac.
Column `(2 << 56) | 2` gives, for each App in table order, 0 for an App with rows of its own, or how
far its group's row is past that of the last App with none. Where the period, or an hour a day is
built from, left a process group out, every App has rows of its own.

<a id="ticks"></a>
**Ticks** (`recording_files/src/period/ticks.rs`). A highest is kept as its place among the ticks of
its span, in the order of their names, since a name and an elapsed time beside every highest would
take most of an hour file.

Column `6 << 56` names the ticks. Those of one run and part that follow one another, each a second
and a number after the one before, are one stretch, and the column holds, a field at a time, each
stretch's gap in seconds from the last tick before it, its count of ticks, its run's row in the
period's run table, and its part and its first number, each as its change from what the stretch
before it leads to. *Measured* on 2026-12-27, half a day of this Mac holds 45,712 ticks in about 780
stretches, so a chart of a month reads under fifty thousand stretches and not 2.6 million ticks.

Column `(6 << 56) | 1` holds how long each tick took, which only the rate of a counter's highest
needs: a byte a tick, 0 for one with no elapsed time and otherwise 128 and one more for each quarter
of a millisecond past a second, to the nearest. 255 stands for a time no byte says, which follows
the bytes in full. The rate of a highest so comes to within a part in 8,000. *Measured* over the
same half day, a tick lies 2.6 ms from a second at the median and 29.7 at the most, where a byte
says up to 31.5.

<a id="sparse-rows"></a>
**Sparse rows.** An owner's row and a line's row hold most of their fields as codes that are mostly
zero (`recording_files/src/sparse.rs`): the count of the codes that are not, the zeros before each
of those, and then each. A field of zeros takes one byte.

**An owner's row** (`recording_files/src/period/owners.rs`) holds one App's, or process group's,
summaries of one measure over every span of the level, a field at a time, each a sparse row:

1. the observations measured, as their change from the span before;
2. those missing, refused and dropped, a field each. A span with none of the four had no member;
3. of the missing, refused and dropped, those that made no value partial, such as a counter's
   first tick;
4. the time withheld: 0 for none, 1 for the whole of the span, and otherwise the time and one.

Then, for a measure without a [step](#steps) or of a gauge, the count of zero bits that every value
of the row ends in, so bytes counted in pages or blocks take fewer digits and stay exact. Then, for
the spans that measured a member alone:

5. of a counter, the sums, then the highests of the spans whose sum does not say it. A sum of
   nothing says it, and so does one of a measure with a step that comes to less than a step. Of a
   gauge, the highests, as their change from the one before, then how far the sum is below that
   highest read in every second of the span;
6. the place of each highest among its span's ticks.

A counter with a step writes 0 for nothing, 1 for less than a step and otherwise the steps and one.

**A line's row** (`recording_files/src/period/lines.rs`) holds one instance's summaries over every
span: the instance, the count of readings of each span as its change from the span before, then for
the spans with one their means, their highests, four bytes each, and the highests' places. Four
bytes are the top half of a float, rounded, a part in two million. A page shows at most four digits.

*Measured* on 2026-12-27 on hours of this Mac of about 830 Apps and 870 process groups, built from
the same minutes: an hour file takes 0.8 to 1.6 MB where FDHOURF3 took 28, and every App's summaries
under the Overview's four measures decode in 2.8 ms at the minute level and 12.5 ms at ten seconds
where they took 8.7 and 36 ms.

### Which hours get a file

An hour file exists only for an ended hour: one whose wall hour is before the current one and that
holds no open file.
- At start, and at every seal, the process finds ended hours, within the retention period, that have
  minute files and no hour file, and has them written one at a time, each while the seals after it
  go on ([Building one](#building-one)). The start finds them by listing every day directory, newest
  first. It keeps them in a list of at most 1,024 hours, and each seal adds the hour that has just
  ended. A start that finds more takes the newest, and once each of those has had its turn a seal
  lists every day directory again for the rest. Readers read an hour still waiting from its minute
  files.
- The start takes hours that have not ended too, and each waits until it has. After a wall clock
  set back, an hour already recorded can lie ahead, and no seal of this run may fall in it.
- A minute file of an ended hour that is sealed after that hour's file exists, such as a minute
  recovered after a crash, deletes the hour file, and the hour is written again, once, from all of
  its minute files.
- A minute file sealed into the hour a builder is writing, or into any hour of the day it is
  writing, ends that build, since the builder opened its inputs before the minute was there, and the
  seal starts it again. The hour or day has lost no try. A damaged hour file deleted so that it is
  written again ends its day's build in the same way. A build whose file would hold nothing the
  retention period keeps ends too, and is not started again.
- An hour file that is all that is left of a minute it was made from, since the recording
  [let go](#letting-go) of that minute or the minute expired first, is never deleted before the
  period ends and never written again. A minute sealed in that hour later, as after the clock went
  back into it, stays beside the file, and a reader takes both. Once such a file expires, the
  minutes left of its hour get a file of their own.
- No hour file is written for the current hour. When the wall clock goes back into an hour that
  has a file, the first minute sealed there deletes it, unless a minute of it has gone, and it is
  written again once that hour has ended.
- Each pass also keeps waiting the hour the pass before it ran in, once it has ended, and its day,
  since a run may seal no minute of an hour after its start, as when the Mac sleeps from the
  hour's start to past its end.
- An open file's name gives only its minute of the day, so the file the run appends to, and a
  closed open file of the run that a seal will still try, in the same hour of any day hold an hour
  from ending, and the file the run appends to and a closed open file of the run that a seal will
  still try hold a day from ending. The appender shares a file's minute before it makes the file,
  and closes a file before it clears the minute, so every file of the run is one or the other
  whenever a pass lists it. A file that closed after the pass began holds no day, since where a
  pass still seals as each minute ends, which lasts for hours, every pass finds one. Only a wall
  clock set back meanwhile can put such a file in the ended day, and its seal then has the hour and
  the day written again.
- After three failed attempts in this run, or one in startup recovery, a deferred part stops
  delaying its hour and day builds. Successful repair invalidates affected summaries.
- A start deletes an hour file whose magic is not this version's, which no reader of this version
  takes, where the hour's newest minute is still there. That minute goes first, and its stamp is the
  hour file's, so then they all are, and the hour is written again from them. An update that changes
  what the files hold writes them all again, one at a time, so a day of them takes hours, and a
  chart reads an hour not yet written from its minute files. Where a minute has gone, the file stays
  for the version that reads it. So does its day's, and a day with such an hour and no file gets
  none.

### Which days get a file

A day file exists only for an ended day: one whose wall day is before the current one.
- At start, and at every seal after the pending hours, the process finds ended days, within the
  retention period, that have hour files and no day file and no pending hour, and has them written
  as it does the hours, from the same newest-first listing and in a list of at most 64 days.
- A day whose hour cannot get its file, because its build was dropped after three tries, is built
  without it. The header's bits name the hours the day file holds, and readers read any other hour
  of the day from its hour file or its minute files.
- An hour file written for an ended day that already has a day file, such as an hour rebuilt after
  a recovered minute, deletes the day file before it is renamed in, so a crash between them leaves
  no day file without that hour, and the next seal writes it again.
- Retention deletes a day's file before the first of its hours, and ends a build of the day under
  way, which has that hour open. A day's file would otherwise hold the hour until the whole day
  expired, and a period lengthened since would show it again, at the spans a day's file answers
  alone. No chart loses by it, since a day's file whose oldest reading has expired answers
  nothing. An hour whose day's file cannot be deleted stays with it until a later pass deletes
  both. A start has a file written of the hours that are left.
- No day file is written for the current day. When the wall clock goes back into a day that has a
  file, the first hour file written there deletes it, and it is written again once that day has
  ended.
- The build reads at most 48 hour files. Of two hour files of one hour it takes the one with the
  larger stamp, and counts the other as left out.
- It writes the day file under `open/.<date>-<stamp>.day.tmp`, then `F_FULLFSYNC`, rename into the
  day directory as `day-<stamp>.day`, and a sync of that directory, as a seal does. A rebuilt day
  file has a new stamp, so a new name, and is renamed in before the old is deleted.

### Verifying the inputs of a summary

Column `4 << 56` has the names form. Its value count is the number of consecutive ranges of
ticks. Each range records a wall minute, a 16-byte run, a part, a retained stamp, the source
minute's inode, a first tick, its wall second within the minute and a count. Integers are
unsigned varints. Both tick number and wall second advance by one within a range. A skipped
tick, repeated second or clock change starts a new range. The last second is at most 59.

An hour has room for 480 ranges shared across its 120 inputs. A day has room for 23,040
across its 48 inputs. The builder derives them from checked minute tick columns and passes
them through complete hours to the day. An empty or absent column cannot establish coverage.
The same applies when a build exceeded its range budget, an input lacked file identity or
an hour reported omissions. The faster path relies on immutable files and atomic replacement
on the recording volume. A copy that changes inodes can still be read from its minutes.

### Building one

An hour build reads at most 120 minute files of the hour, and a day build at most 48 hour files of
the day. An input that fails its checks, belongs to another period, comes past the bound, or names
runs past the run table's room, is left out and counted, so a page can say so. So is a column of a
kept input that fails its checks. A whole-Mac line an input holds no column of is not left out,
since an input holds a line's column only where it drew the line: a minute holds none where no
second of it read what the line is made of, such as a minute in which the battery held no fresh
reading, and the period merges the inputs that hold it. The recording process lists every input of
the period, keeps the first up to the bound in the order of their places, then their runs and
parts, the newer of two hour files of one hour first, and passes the builder the count it left out,
which the file's header adds to its own (`--inputs-past-bound`). So the inputs a file holds are the
same whatever order the directory lists them in, and the file's stamp is the largest of every input
listed. The builder reads back all it wrote before it succeeds
(`recording_files/src/period/read_back.rs`), since that file can come to be all that is left of its
minutes, and a file of which a table or a column does not decode fails its build while they are still
there. It leaves to the tests what a reader checks between columns, such as that the ticks a line
counts are those of its sources. That took
about 50 ms of the 1.2 s an hour of this Mac takes (*measured* on 2026-12-27). The builder prints
what it left out on one line, which the recording process reads through a pipe it made at its start
and reports; a report that does not parse fails the build. A build never stalls the list: a failed
build is retried at the next two seals, then reported, dropped from the list, and left to the files
it would have read.

**A build rests, so that it adds little to any one minute.** The recording process and its builder
share 3 s of a core at full speed in any minute
([implementation-plan.md](implementation-plan.md#recording-cpu)), and a busy minute leaves a few
tenths of a second of them, where an hour of this Mac takes the builder 1.5 s and a day 2.2 s at the
cores' highest clock (*measured* on 2026-12-30). A build that ran at once would put the minute it
fell in past the limit. The recording process therefore gives the builder a share of one core at
full speed, 0.2% (`BUILD_CPU_PPM` in `collector/src/files_run.rs`), and after each 2 ms of work at
full speed, 8.8 million cycles, the builder rests until what it used is that share of the time since
its last rest (`recording_files/src/build_process/pace.rs`). It then adds about 120 ms at full speed
to a minute. An hour's build took 17 minutes, started by launchd as the app is, and added 129 ms at
the most to a minute (*measured* on an M5 Pro on 2026-12-31). Its rests made it take 1.3 times the
cycles of the same build without them, since each step starts with cold caches, so a day's build
takes about 24 minutes (*computed*).

**The builder counts cycles, since macOS runs it on slow cores.** The app's builder ran at 1.8 GHz
on average, where full speed is 4.38 GHz, so 0.2% of a core's time gave it less than half the work
the limit leaves it, and an hour's file took 36 and 41 minutes (*measured* in the installed app on
2026-12-31). A virtual Mac counts no cycles, and there the builder counts its CPU time
(`collector/src/cost/full_speed.rs`).

The builder never stops resting, whatever its hour holds, since a busy hour leaves the least room
under the limit. An hour whose build takes more than 7.2 s at full speed then takes more than an
hour, so hours like it wait for their files for as long as the load lasts, and readers take them
from their minute files.

**Seals go on while a build runs.** Each pass asks whether the builder has exited and puts its file
in place where it has. It starts a build only once it has made its deletions, since a builder opens
its inputs after it starts and could otherwise find one gone. The recording process kills a builder
still running four hours after its start, and the build counts as a failed try. That is over twice
what the slowest build measured, an hour of 28,384 processes a second in 9.4 s of CPU without rests,
takes with them. A stop of the process kills a build under way at once and starts none, so a stop
waits for no build and the next start builds it again. A builder whose recording process is gone, as
after a kill, ends within a second once it rests, however long that rest is.

Both builds are one builder (`recording_files::period::PeriodBuilder`), which takes all its room
when it is made and allocates nothing after (coding-style.md, Memory), run in the builder process
(What the recording process allocates). It reads one input at a time
through one reader:
1. it reads each input's header, merges the inputs' runs into the run table, and adds their spans'
   totals, taking the inputs in the order of their places, then their runs and parts, so a file
   past a bound keeps the same keys whatever order its inputs come in;
2. it merges each input's Apps and process groups into bounded unions sorted by key, maps each
   input's rows onto the unions', and cuts the unions to the file's bound where they pass it;
3. it checks each App and process group column of every input whole, once, and finds the Apps of one
   process group, which need no rows of their own;
4. for each column, it reads the rows of every input that fall in it, or 256 whole-Mac instances of
   each, merges them into the period's spans, each value in its measure's steps and each kept
   reading renamed to the period, and writes the period's column.

Since the build checks a column whole before it merges any of it, a column of an input that fails
its checks adds nothing to the period, while its spans' totals stay counted. An input whose ticks do
not read adds nothing at all, since the period could not name its highests.

*Measured* on generated files, 1,000 processes (recording-research.md, The recording's files
measured): the builder process took about 1.5 s for an hour and 3.1 s for a day, which now also
merges its hours, most of it reading each input's header again for each column. That is about
0.05% of a core, against an estimate of 50 ms that left out the headers. On generated minutes of
18,500 processes, nine parts a minute, the hour took 6.8 to 7.0 s, reading the first 120 of the
hour's 531 parts, and a day 7.3 to 7.7 s, and at 28,384, every one changing, the hour 9.4 s and the
day 7.3 s (*measured* on 2026-12-07, recording-research.md, The lines' summaries). A chunk reads
only its rows of each input. While each chunk read every input's whole column again, a day took
five times as long, 64 s against 12.5 s on the same hours.

### The tables' rows are capped

An hour or day file keeps at most 4,096 Apps and 4,096 process groups. Where the period names more,
it keeps the union of the top 1,024 of each by each ranked measure: CPU by its sum, memory by its
highest, power by its sum and disk by its sum, the earlier key first where two score the same, and
counts the rest as left out. An App among the top by highest memory is never left out for low CPU.
A process group whose App the cut leaves out goes with it, so every group names an App of the file,
and the groups are cut by their own ranking where they still pass the bound.

The unions a build merges into are bounded at 32,768 Apps and 4 MiB of their names, and at 32,768
process groups and 8 MiB of their keys, each an App's key and an executable's name. A key past
either is left out, and counted once for each input that names it. The hour's worst case, 120
minute files of 16,384 Apps each, could name nearly two million keys and 480 MiB of names, which no
build within the memory cap could hold. An App running for the hour appears in every minute, so the
union passes 32,768 only where an hour starts that many distinct programs.

## Summaries

A summary covers a wall ten seconds, minute, ten minutes or hour. An hour or day file keeps those of
its levels. A minute file keeps none: the ten-second spans of its minute are made from its seconds,
by a read of the minute and by the build of its hour (`recording_files/src/minute/hour.rs`), so a
minute's summaries and its seconds cannot disagree and take no room.

**A summary is of the line a chart draws, never of a reading it draws from.** A line of one gauge is
its value. A line of one counter is its rate, its change over the second's elapsed time. A quantity
made of several counters, such as a CPU's busy share from its four tick counts, is a line too.
`recording_files/src/lines.rs`
lists every line a page reads of the whole Mac, each with a code it keeps for good, and computes
each line's value of a second in one function, `line_value`. A build summarizes each line with that
function and a page reads each second with it.
A second that holds a series twice, which only a hand or a fault writes, gives both the same value,
since a minute file's column of a reading and a read of an open file both keep the first.
A test fails on a chart key that maps to no line or App measure
(`desktop/src/live_files_projection_tests.rs`). A chart that comes to draw a reading no line has
needs a line of its own, whose summaries start with the hours built from then on.

**Integers until a read, floats where a line computes one.** A summary of a reading keeps integers
in each counter's own unit, a change and an elapsed time in nanoseconds. Two rates compare exactly
by cross-multiplying in 128 bits. Sums of integers merge to the same value in any order, across
runs and up into an hour. A line
keeps the f64 its function computes, and two of them compare by total order, so the highest of a
span of a minute and a hold of that second give the same value. An hour or day
file keeps the top half of its bits, which gives it to a part in two million. A line's sum is an f64
too, whose last bits depend on the order it was added in. A build merges its inputs in one order,
so the same inputs give the same file, and a mean over a real two hours came within 1 part in 10^15
of the one its seconds give (*measured* on 2026-12-23).

**For each whole-Mac line, including each CPU's:**
- the count of its readings, the seconds its function gives a value for. A line of a counter has no
  rate without an elapsed time, so it has no reading at a run's first tick;
- the sum of those readings, so the mean is the sum over the count;
- the highest reading, the earliest by the tie-break order above where two are equal;
- the name of the highest reading: its wall second's offset in the file's minute or hour, its
  run, part and tick number.

**Each span's denominators belong to the file.** Each file keeps, for each ten-second span and
each minute, the count of seconds it holds and the sum of their elapsed times, for the seconds that
have one. A merge adds every file's span counts and sums. So an App with no row in a file adds
nothing to its own sums but still takes that file's counts and elapsed time into its denominator,
so time without a process still affects the mean of a measured App. A denominator alone
cannot establish that the App was idle.

**For each App and each process group, and each measure** (CPU, power, disk read, disk written,
disk read and written, idle wakeups, page-ins, resident memory, memory footprint, threads, the time
on the [fastest cores](#fastest), the time on the others, and the
[external traffic](#external-traffic) both ways, received and sent):
- **a counter measure** keeps the sum of the App's changes, and the elapsed time of the span's
  seconds in which every member's change was withheld. The mean is the change sum over the span's
  elapsed sum less that withheld time. A second with no elapsed time, such as a run's first tick or
  the tick after a missed tick, is in neither sum;
- **a gauge measure** keeps the sum of the App's values, and the count of the span's seconds in
  which no member's reading was read. The mean is the value sum over the span's second count less
  that count;
- the highest per-second value, as a change and an elapsed time or as a value, and its name, by
  the same tie-break;
- the count of members whose change was unknown and the evidence below.

### Counts behind a reading

A measured contribution can be zero. A missing contribution includes a reset or a
counter without a baseline. A refusal comes from the source or a failed file check.
A drop records a capacity loss. A subtotal keeps its measured value and reports
its losses. Without a measurement, the reading stays absent. Other subtracts the
selected owners' contributions and counts. A process that vanished before the
sweep counts as missing. It and a dropped row can be any App's, so each qualifies
every subtotal and counts once in the overall loss. They do not increase an
individual App's membership.

A process macOS refused counts as refused in what all Apps add up to and in a
chart's Other, and qualifies no App, since the recording counts these processes
and names none. Where macOS gave their coalition's totals, those count for an App.
A measure with such totals then counts one member more than a measure without
them, so the threads of an App tell how many of its processes were read. Nothing
marks an App for a refused process that shares its coalition with a process that
was read.

If a column fails and its member count is unknowable, each affected tick counts
as one refusal for that measure. If a whole source disappears, the number of
lost ticks is unknown. A surviving span overlapping the gap carries one refusal
for incomplete coverage. Whole-Mac overflow applies to the tick because the
writer cannot identify which lines lost inputs.

A minute file keeps these counts for each group in each second
([The members of a group](#members)), and an hour or day file in each
[owner's row](#sparse-rows). Those of the lines are a column of an hour or day
file, `5 << 56`, in the names form. The directory counts rows. Each row begins with
line code and instance. The first pair, 0 and 0, carries losses affecting all
process totals. Each row covers 360 ten-second spans, or 144 ten-minute spans in a
day. Write the tick count for each span. A positive count is followed by measured,
missing, refused and dropped counts. The first row must agree with the file's
tick totals. A line absent on some ticks gains one missing reading per absent
tick. Network measurements count interfaces with changes.

Missing or damaged line counts force a read of finer sources. A minute whose lines
do not read counts as a failed column of the hour built from it, which keeps
independent proof of its inputs even if their counts fail.

**Across runs.** A minute file holds its own run's part, an hour file merges every file of the hour,
a day file merges the day's hour files, and a reader of the current hour merges the minute files of
one wall minute with the same merge. The highest is the highest of every run, and its name gives
run, part and tick number, so a hold reaches the exact reading, as the glossary's Peak requires.

**Keys across files.** An App is keyed by its bundle's path, or by its executable's name outside a
bundle (`AppKey`, `model/src/programs.rs`). A process group is keyed by its App's key and its
executable's name. A merge matches rows by those bytes, so one App keeps one key across runs,
minutes and boots.

## Versions

Readers check the current magic and version before decoding a file. Unknown versions
are unreadable. A new measurement gets a distinct column ID. Absent sensor readings
remain gaps, and an existing ID never names a different measurement.

A minute, hour or day file 0.8.19 and before wrote has no column for the time on the fastest cores
or on the others. A read answers those two measures there as readings nobody took, for each App and
process group in each second or span in which its CPU time says it ran, so a chart breaks its line
and never draws a core as unused. An hour built from such minutes and newer ones counts the older
seconds the same way.

A minute file 0.8.20 and before wrote has no column for the footprint of its coalitions, so an App
that only a coalition's totals count for has no memory there, and hours built from such minutes and
newer ones say so of the older seconds alone.

A minute file 0.8.22 and before wrote has no column for what started each process, and no hour or
day file holds it, since each keeps no process. A read by what started a process so answers with the
seconds the recording still keeps, and counts for nobody a process it cannot say of.

A minute, hour or day file 0.8.33 and before wrote has no column for the external traffic of its
processes. A read answers those measures there as readings nobody took, for each App and process
group that ran, so a chart names no App there and breaks its line rather than drawing a program
that sent nothing.
Whoever goes back to 0.8.33 or before loses sight of what a newer version wrote. Those versions
refuse every hour and day file that holds the line of the network both ways, and a minute file in
which a process or coalition withholds its traffic, since bits they know nothing of say so. Both read
again after the next update. An hour they build from the minutes they can read has no traffic, and
keeps none once its minutes are [gone](#letting-go).

An hour or day file 0.8.33 and before wrote has no line of what the network moved both ways
together. A read that asks for it asks for the line of each way too, and gives their sum in each
span where fewer seconds hold the line than hold each way. Where the two ways were not read in the
same seconds, the sum is that of their means over the seconds of the way read least. No file says in
which second the two together were highest, so such a span has no highest.

An hour past a day old cannot be written again, since its minutes are [gone](#letting-go). So a
version that changes the hour or day file must go on reading FDHOURF4 and FDDAYFL3, where every
version before it could delete the files of another magic and build them again.

## Which file a reader takes

- **Order of listing.** A reader lists `open/` first and the day directories after. A seal renames
  the minute file into its day directory before it deletes the open file, so a minute is in at
  least one of the two listings. It is in both while the seal verifies the minute, which takes a
  second or more where the seal rests, and every reader then takes the minute file, a process
  search and a process card included.
- **Concurrent replacement.** The reader checks the opened file against the inode listed
  with its name. If a day entry vanished or changed, it retries the listing up to three
  attempts. It commits one attempt per day, so a newly built hour cannot duplicate minutes
  taken before the retry. A vanished open file can already have a sealed copy.
- **Open files and minutes.** Exact and summary reads include earlier open parts. A usable
  sealed minute replaces only its own wall minute, run and part. A minute holds no spans, so the
  reader sums its seconds into them. A minute whose column of a measure's sums fails its check
  counts as lost for that measure. A refused file or column can still have an intact open source.
  When an open record fails its check, the reader reports the surviving prefix as incomplete.
- **Missing minutes.** Exact reads use the identities in the newest retained hour for each
  hour in range, or the day when an hour is absent. The values still come from exact rows.
  A partial hour can identify lost inputs even though it cannot stand in for its minutes.
  A missing part with no surviving record of its existence cannot be distinguished from
  time when the recorder was off. Where the hour that names the missing minute is complete, the
  spans of its seconds are still there, so the read draws its gap and says up to when it found
  such minutes (`Points::let_go_until`), and the caller reads ten-second spans in place of the
  seconds.
- **Hours and days.** Try the newest eligible day at ten-minute and hour levels, then the newest
  hour for each uncovered hour, then individual minutes. A period can replace its children only
  when it reports no omissions, every listed minute of it is one of its sources in name and inode,
  and the requested columns pass their checks. Where a source has no file any more, the period is
  all there is of that minute, so it stands even beside a minute it was not made from, and the
  read takes that minute too. So an hour that only its day's file has was lost, and the read draws
  it from that file, since retention deletes the day's file with the first of its hours (Which days
  get a file). A day's file whose oldest reading has expired stands for none of its hours, and the
  minutes it names are missing only where no hour read in its place was made from them. Verify
  the tick counts and the identity of each peak before accepting the result. A failed attempt
  contributes no values or App totals. Its children can still supply them.
- **Hours without a file.** At spans longer than a minute, the reader adds up the minutes of an hour
  that has no file as it decodes them, ten at a time, and keeps what its file would give in place of
  sixty lists of Apps (`recording_files/src/read/summaries/hours.rs`). An update that changes what
  the files hold writes them again at one a minute, so a day has none at first. On 2026-12-27, a day
  of this Mac's 1,607 Apps without an hour file took 0.8 s so under four readings, once, since the
  next read takes what this one kept, and 440 of its minutes kept apart had passed the allowance. A
  minute that fails a check, or that the retention period cuts, stays apart. Those of the range's
  last hour add up ten minutes at a time once those ten have ended, and the newest ten stay apart,
  since a minute joins them every minute. On 2026-12-31 that hour's 66 minutes, each alone, took 27
  to 29 MiB of the allowance 45 minutes in, and a page of many graphs over a day or a week was
  refused.
- **Range edges.** Include a span exactly when its start is in the requested half-open
  interval. Use that whole span for machine readings, App totals and elapsed time, even
  when a source still holds individual ticks. A tick with no measured line still counts.
- **Incomplete answers.** Mark unrecovered minute ranges as gaps on the requested lines.
  `Points::incomplete()` also reports missing evidence on an App-only read. A query has a
  separate 32 MiB allowance for retained child data during fallback, including keys,
  rankings, selection data, tick counts and gaps. Exceeding it returns a memory error
  without publishing a prefix. A further 32 MiB limits cached source identities. These are
  payload allowances. They exclude decoder workspaces, collection overhead and the final
  chart. A paused chart watches changes in the open directory and up to four day directories
  covering the displayed and held ranges. Polling compares open identities and recent day
  directory revisions when the file watch is unavailable.
- **The newest reading.** A chart whose range the clock has passed, as in a recording opened long
  after it stopped, ends its range at the recording's newest reading before the clock. A reader
  finds its minute as the newest of the minutes that start before the clock among those the open
  files' headers name and the minute files the period keeps in the newest day directory that holds
  one, and reads that minute's seconds up to the clock (`Reader::newest_second`). It reads each
  open file's header alone. A minute after the clock, as from a Mac whose clock ran ahead, names
  no newest reading, since a chart never ends after the clock. An open file that is not a regular
  file, or whose header does not recover or names another minute, run or part than its name, names
  no minute, and neither does a day directory that fails its checks. A newest minute that holds no
  reading before the clock that passes its checks, as an open file whose facts do not decode, ends
  the range at its last second before the clock, drawn as a gap. A listing that stops at its bound
  leaves the search the files it listed, so the range may end before the newest minute. The read
  of the range draws a gap over every second the files left out of `open/` or a day directory may
  hold (Listing directories), and a recording past the bound on its day directories holds more
  days than any retention period keeps.
- **Reads.** A reader reads the columns a page draws in as few reads as lie between them: a load
  reads through up to 128 KiB between two columns it wants rather than read them apart, and takes
  a column within the file's first 64 KiB from that first read (`ColumnFile::load`). Each step of
  a minute file's read loads the columns it decodes at once: the whole-Mac readings with the
  seconds, the names, the members and the sums of every measure drawn, whether it draws seconds or
  ten-second spans of them, and the rows of a question apart. A read through the cache showed the
  app no faster for reading columns together than apart, even after a `purge`
  (recording-research.md, A minute file read cold, one column at a time or loaded). An hour or day
  file still reads its columns apart. A page reads its Apps in the read of its lines, from each
  file as that read takes it, so the page opens each file once (`Points::with_apps`). A page that
  draws one App over its range reads that App alone: it decodes each groups' seconds column only
  up to the App's last group, checking each segment it decodes as every read does but not that
  the column ends where its last group's segment does, sums and keeps only that App's groups'
  seconds, and takes only its own summary rows (`Points::with_app_alone`). The column's CRC still
  covers all of it. The Apps page reads its chosen App so and lists every App apart, at the
  seconds it shows: on 2026-12-12, on 18 cores, an hour recorded on an M5 Pro of the chosen App
  and its process groups read in 10.3 to 11.3 ms alone and in 16.4 to 18.9 ms with every App. A
  file whose App columns fail their checks adds no App to the page, and its lines read as they
  would.
- **The programs of every App.** Each is the sum of the process groups that run it, so a ranking of
  the biggest under readings the files keep sums of takes those of an hour or day file, with the
  programs under a 256th of the file's whole as one. Two Apps' highest seconds of one program may
  differ, so the merged highest is the higher of the two, and only a ranking of the biggest is
  answered so. On 2026-12-25, on an M5 Pro, a day of 1,377 programs under four readings took 1.8 s
  of CPU so and 67 s from the rows.
- **Questions the files keep no sums for.** A minute, hour or day file keeps sums of fifteen readings
  for each App and process group. `Points::asking` also takes any other reading a process row
  holds, a process or an executable of every App, the App that [started](#starter) each process, each
  App apart by that one, or a filter by name, by pid or by what started it. A read answers those from
  the process and coalition rows of the minute files, decoding only the columns of the readings
  asked. Above the second level it finds those minutes through the sources the hour or
  day file lists. The answers have a 32 MiB allowance, and passing it fails the read with a memory
  error. Every process of a generated Mac with 1,000 passed it at the spans a chart of an hour, six
  hours or a day draws, and answered over longer spans. So a graph that splits everyone asks twice:
  over longer spans for who read most (`Question::biggest`), and then for the few it draws, with
  the rest as one (`Question::apart`).
- **A sealed file kept for other questions.** A reader keeps what each sealed file of its last
  read answered, and takes from it all that the next read asks too: the lines of the Mac, each
  measure of the Apps and of one App's programs, and the owners a question keeps apart. It reads
  only what the file lacks of these (`Spans::lacking`) and puts the two together
  (`summary_joined`). Every page ranks the same Apps, so a page turned to lacks its own lines, and
  a page whose leading App changed lacks that App's programs. Measured on 2026-12-30 on an M5 Pro
  under six lines and six measures of the Apps, an hour in one hour file and 50 minute files took
  149 ms on one thread and 20 ms on twelve to read whole, 5 and 4 ms for other lines, and 11 and
  4 ms for another App's programs. A file is read whole where it lost something, since only a
  whole read says what, and where the retention period cuts its minute. Of minutes it keeps added up
  the reader reads what they lack of each, and reads them whole where one stayed apart, since it can
  add up where a page asks for nothing it lost. Which programs are the biggest is decided
  under all the measures of a question together, so the ones kept answer no question of other
  measures.
  A page that names the Apps it draws changes them as Apps start and stop, and an App newly kept
  apart has its rows read only in the files where it has some. Counted the same day from twenty
  hours of one Mac's recording, a page of the last hour at ten-second spans decodes 28,386 minute
  files where each change reads the hour again, and 5,924 so. Each App goes through the columns
  again, so a file that lacks more than `JOINING_MAX` is read whole. On one thread the same hour
  takes 44 ms for two Apps, 68 ms for eight and 103 ms for sixteen, where whole it took 139 ms. A
  day in one day file, five hour files and the same minutes takes 59, 114 and 176 ms, and whole
  170 ms.
- **An open file read again.** The readers of a page keep up to two decoded open files together.
  This covers both runs during a restart. With each file they keep the owners they grouped its
  ticks into (`Grouped`), since an open file holds no sums and every reader and page ranks the
  same Apps, so a read reads only the rows of the ticks since the last one that grouped them
  alike. Those kept of one file take 32 MiB at most, and the ones used longest ago go first. Where
  the file names another starter of a process it already had, those grouped by what started a
  process are made again, since that process counted for another App until then. The reader visits
  cached runs first and reuses the least recently used decoder for another file. Eviction costs a
  full read the next time that file supplies rows. A run appends only to its newest part, so the
  reader can reuse the points of earlier parts even after it evicts their rows. Each set of open
  parts has a 32 MiB allowance for chart points, including App and process group names and
  readings under every requested measure. Exceeding it fails the whole read with a memory error.
  A matching decoder continues after the last whole second. It starts over if it stopped inside
  a second whose first pieces changed counts and gauges (`OpenFileReader::read_on`). After
  a failed write the collector can shorten a file only to the last whole second, so it cannot
  remove a second the reader kept.
- Readers use an inclusive cutoff from the saved clock and the current period. They filter
  individual ticks in open and sealed parts, including App totals and process searches. A
  continuation from a different cutoff or clock offset must start again. A held page watches
  the recording directory so a period or clock replacement can invalidate it without an append.
- Each hour or day carries column `3 << 56`, a single unsigned oldest contributing stamp,
  at most the header stamp. Zero means unknown. A missing, invalid or too-old lower bound
  sends a filtered query to the source files. A mixed minute is reduced from retained ticks.
  A cached result is reusable only while its included and excluded ticks still qualify.
- An unreadable policy or missing clock leaves all readings visible. Readers never advance
  a copied recording's clock. A file removed while a reader is planning can still leave a gap.

## Bounds and what the writer does at each

The writer, reader and sealer apply the same limits to each tick.

| Value | Bound | What the writer does |
|---|---|---|
| An open file's record, stored | 257 KiB of frame and 6 bytes of fields | A second is cut into pieces of 256 KiB raw. |
| A piece's `raw_length` | 256 KiB | As above. |
| A header | 1 MiB | Follows from the bounds below. |
| Columns in a directory | 30,000 | Follows from the bounds below, and from an older minute file's column for each whole-Mac series. |
| A column's stored or decompressed bytes | 32 MiB | Follows from the bounds below. |
| A column's value count | 4,194,304 | Follows from the bounds below, but for the members of more than 14,000 process groups over 120 seconds, whose seal fails. |
| Seconds in a file | 120 | A new part when a file holds 120. |
| Process rows in a minute file, over all its seconds | 131,072 | A new part before passing it. |
| Coalition rows in a minute file, the same | 131,072 | The same. |
| Processes or coalitions in a file's tables | 131,072 | Held by the rows' bound. |
| Process or coalition rows in a second | 32,736 each | Count the rows left out. |
| Process events inline in a second | 20,736 | Count omissions by kind and publish the tick in the event journal on overflow. |
| Pages in one event publication | 4,096 | Refuse an incomplete sequence. The capture pool and staging queue can fill sooner. |
| Process events in a minute file | 131,072 | A new part before passing it. |
| Programs in a minute file | 16,384, and 4 MiB of names | A new part before passing it.* |
| Apps and process groups in a minute file | 16,384 each | Held by the programs' bound. |
| Whole-Mac series in a minute file | 16,384 | A new part before passing it; a seal refuses an open file naming more. |
| Apps and process groups in an hour or day file | 4,096 each | The top rows kept, the rest counted. |
| Keys a build's unions hold | 32,768 Apps with 4 MiB of names, and 32,768 groups with 8 MiB | The rest counted, once an input. |
| Minute files an hour build reads | 120 | The rest counted as left-out inputs. |
| Hour files a day build reads | 48 | The rest counted as left-out inputs, and of two of one hour the older. |
| Runs in an hour or day file | 1,024 | The files of further runs counted as left-out inputs. |
| Ticks in an hour file, and in a day file | 14,400 and 691,200 | Held by the inputs' and the seconds' bounds. |
| Owners' spans in one column of an hour or day file | 184,320 | A further column for the rest. |
| CPUs and cores | 1,024 | The system has fewer. |
| Frequency states of a core or the GPU | 64 | `ACTIVE_STATES_MAX` of the IOReport reader. |
| Network interfaces a run meets | 1,024 | The interfaces past it are left out and counted. |
| Physical disks a run meets | 256 | The disks past it are left out and counted. |
| Whole-Mac values in a second | 4,096 | The counts take priority. Values displaced or past the limit are counted. |
| Fans | 10 | `FANS_MAX` of the SMC reader. |
| A name or a path | 4,095 bytes | The program path bound of `collector/src/identity.rs`. |
| A varint | 10 bytes, within its type's range | |

\* A single second that names more programs than a fresh file holds leaves its further programs
out. Their processes count as ungrouped, and their coalitions count for no App.

A tick holds at most 12,000 live processes on this Mac (`kern.maxproc`) and 20,736 events, 32,736
rows, so one second always fits a new file. On a Mac whose `kern.maxproc` is higher, a second keeps
32,736 process rows and 32,736 coalition rows, and counts the rest in `process_rows_left_out` and
`coalition_rows_left_out`. *Computed:* 1,000 processes fill 60,000 process rows a
minute, and 1,000 forks a second, each seen in one or two seconds, add about 90,000, so a minute
under that load opens a new part about every 50 seconds.

Use the collector, builder and reader from the same release. A reader from 0.6.23 refuses a
sealed tick above the earlier limits of 16,384 events or 28,384 rows of either kind. Its
recovery treats such a tick in an open file as the end of the valid prefix. Do not start it
on a recording written with the higher limits. A collector that does not know the format version of
an open file treats the file as damaged and seals none of its seconds, so one started again from an
earlier release loses the seconds the newer one had not sealed yet. The sealed files stay.

## Every read checks its bytes and bounds

A decoder trusts nothing it reads from a file. It opens each file with
`O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC`, refuses it unless `fstat` gives a regular file,
and reads with `pread` into buffers it owns, never through `mmap`, so a FIFO cannot hang it and a
file truncated or failing under it gives an error instead of SIGBUS. A day directory is opened the
same way with `O_DIRECTORY`. Every arithmetic step on a value from a file is checked.

It checks, before any value is used:
- the magic, a format version it knows, and the header's length against the prefix, the file's
  size and its bound;
- the header's CRC32C, then each column's CRC32C before it is decompressed;
- the run, part, wall minute, hour or day, and stamp in the header against the file's name and its
  day directory's, so a copy under another name is refused rather than counted twice
  (`recording_files::names`);
- an hour or day file's counts against their bounds, its bits against the period's places, and each
  coarser span's totals against the sum of the finer spans within it;
- the directory's ids in strictly increasing order, so no id appears twice;
- every column's offset and length against the header's end and the file's size, with no two
  columns overlapping;
- every decompressed length against its bound and against the value count times the widest value of
  its encoding;
- **the zstd frame's magic**, `0xFD2FB528`, before any decompression, so no other frame format
  reaches the decoder. The crate asks for zstd with `default-features = false`, which leaves zstd's
  legacy decoders out unless another crate of the build turns them on. Were one to, the static
  context would still refuse a legacy frame behind the magic check: a legacy decoder allocates a
  context of its own, which a static context cannot, so zstd returns an allocation error and
  writes nothing. A test decodes a whole v0.7 frame and checks that nothing was written;
- **decompression in one shot**, with `ZSTD_decompressDCtx` into a buffer of exactly the stated
  length, after `ZSTD_getFrameContentSize` gives that same length. It never streams, so a frame's
  window can claim no memory beyond the buffer, and a frame that would give more is refused;
- every column consumed exactly: its varints end at its decompressed length, and its value count is
  what it holds;
- **the columns against each other:** how many seconds each process has a row in against the count
  of what the rows withhold, and those that withhold a reading against that reading's count of
  values, the same for coalitions, each bitmap of seconds against the second count, and the seconds
  a process has none in against its first and its last;
- what a row withholds against the readings its kind of row has, and a way given by its place against
  those given;
- a column of codes against its count: each block's codes against its places, none of them zero, and
  the last against the end of the column;
- each process group's members and sums against the file: a list for each group of the names column,
  each second's members at most 65,472, a second's bounds of processes and coalitions together, its
  odd members at most its members, each a way they can be odd and in the order of their seconds, each
  sum within the minute's sum bound, and none in a second no member was read in;
- each second's events at most its bound, and the evidence of an exit against an exit of its process
  in its second;
- every index against its table: process, program, coalition, interface, disk, state, App, process
  group and run;
- second offsets never decreasing and under 60, and tick numbers increasing within a run;
- every kept reading's name against its span (0 to 3,599 in an hour, 0 to 86,399 in a day), the
  file's ticks and its run table;
- for a page's read, the machine facts: they decode, and each text among them, the model, the chip,
  the architecture and each performance level's name, is UTF-8, as the collector writes them, so a
  page never shows a name no Mac gave;
- every float in a summary against NaN and infinity. A build leaves such a reading out of its
  span's summaries, so a valid file holds none;
- an hour or day file's ticks: in the order of their names, within the period and its runs, and an
  elapsed time for each, given or withheld;
- an owner's row: each highest's place against its span's ticks, a span that measured no member
  without a value, and one with no member at all without a withheld time.

A failed check refuses the column, or the whole file if its header fails. The reader tries
finer sources before reporting a gap. A decoder never panics on a file's bytes, since
an assertion on another program's output turns a damaged file into a crash (coding-style.md,
Assertions).

A property test in the check feeds every decoder random bytes, every truncation of a valid file,
single-bit flips, and mutated counts, offsets, lengths, indices and kept readings of valid files,
from a fixed seed, and requires an error or a valid value, never a panic. It parses random
names and valid names with one character changed.

## Checkpoints

The collector counts a sample when collection finishes, an append when the open file accepts
the complete tick, and a durable tick after a full flush of its file and directory. Startup syncs
`open/`, the recording directory and its parent before recovery. A plain sync cannot confirm
those directories. These are operating system confirmations. Neither a process kill nor a
successful flush tests a physical power cut.

The worker starts a checkpoint when the oldest pending sample reaches 30 awake seconds or the
run stops. It swaps two preallocated batches under a lock, flushes each file and then `open/`
outside the lock, and confirms only the batch it took. Each batch holds up to 61 duplicate file
descriptors across rotation, one per part. Sampling, appending, sealing and building summaries
do not wait for that flush. The acquisition thread still writes each tick synchronously.

The healthy limit is 60 awake seconds from observation through confirmation. Sleep adds no
observations. A separate deadline thread can report a blocked append and a blocked sync even
when neither writer moves. An overdue batch, a failed deadline check, a failed flush or a
plain sync ends healthy recording. The collector counts each completed file and directory
sync immediately, even when the batch remains unconfirmed. Shutdown waits up to about one
second for the final checkpoint before the stop's seal. If the last clock read fails, the
report still gives the counts and longest measured delay and marks the current age unknown.

## Sealing

**A seal** turns an open file into a minute file:
1. write the minute file under a temporary name in `open/`;
2. `fcntl(F_FULLFSYNC)` on it;
3. rename it into its day directory, first making the day directory and syncing the recording
   directory where the day is new;
4. reread the published prefix, header, length and every column checksum against the encoder's
   output and fully sync the day directory. A plain sync is reported and fails the seal.
5. where the minute's hour has an hour file, delete it and its day's day file and sync the day
   directory, since neither holds the new minute;
6. only then delete the open file, and sync `open/`.

A crash after rename can leave both names. The next start re-encodes the source through a
checksum comparison, verifies the published contents and repeats the file and directory syncs
before invalidating summaries. A wrong replacement is rebuilt. A reader keeps no cached minute
across a read that found its open part alongside it, since recovery can replace the same name.

**When a seal step fails:** a failed write of the temporary file, a failed `F_FULLFSYNC` or a failed
rename keeps the open file, deletes the temporary file and reports the failure. A temporary file
that does not delete is reported apart, as a failed deletion, and the next start deletes it, so the
failure reported is always the step's own. A build that fails leaves its temporary file to the
seal, which deletes it the same way. An open file whose machine facts do not decode fails its seal
too and is kept, since the seal takes the performance levels its lines need from the facts, and a
chart's read refuses a file whose facts do not decode, so a minute file sealed without them would
be refused whole. Only a hand or a fault writes such facts. The open file is deleted only after
the minute file and its directory are synced. The next two passes retry a failed seal. After
three failures, or one failure at startup, the process reports the deferral. It waits two,
four, eight and then sixteen passes between attempts, even for an older run. The retry key
contains both run and part. Only startup compares entire rows when an isolated copy might
supply a missing suffix. An incomplete isolation listing defers that replacement.

**An open file no run wrote under its name** is never sealed: one whose header names another file
than its name does, such as a copy under another part's name, which would take its seconds
twice, or one whose newest second's place passes the clock's range (Retention). It holds no
minute a run failed to save, so it is left alone, as a name the process does not write is: it is
reported in diagnostics and left out of the deferred count.

**Which thread seals.** A seal thread, apart from the acquisition thread, so a seal never delays a
tick. Its passes start a minute apart, or as soon as the last ends where one takes longer. A pass
attempts at most 61 eligible closed parts, resuming after the last run and part tried. It then runs
retention, puts in place the file of a builder that has exited, and where none runs starts one for
the first pending hour or, with no hour to write, the first pending day. The checkpoint worker has
its own schedule.
- **Why 61.** A part holds at least one second, since a new file takes any second (Bounds and what
  the writer does at each), so at most 60 parts close between two passes, whatever the load: 6 a
  minute from the rows of `kern.maxproc` processes, 10 from the event table at the tracker's
  20,736 events a second, and 60 where each second fills the program table. Sealing one more than
  that keeps up at any load and drains a backlog, such as one a full disk left, by one a minute.
  A pass's work goes with the rows it seals, not the parts, so one-second parts cost what a minute
  of rows costs, and their syncs.
- **The stop's pass** seals the run's last file, the one the acquisition thread closed as the run
  ended, and no other, then runs retention as a pass does, puts in place the file of a builder that
  has exited and kills one that has not. A full part takes about 0.1 s to seal at 1,000 forks a
  second, so 61 pending full parts would take about 6 s, past the 5 s the app's quit waits; the next
  start's recovery seals the rest. A pass under way when the run ends seals no more after the seal
  it is in, so a stop waits for one seal and not a pass's backlog. The acquisition thread marks the
  run ended once it has closed its last file, and the stop's pass comes only after that mark, so the
  file it seals is always the one closed last. Passes start a minute after the run's start, not on
  the wall's minutes, so a stop that comes after a wall minute ended and before the next pass also
  leaves that minute's file open, in about half of all stops, since the passes' phase and the wall's
  are unrelated: readers read it from its open file, and the next start seals it.
- **A pass's seals rest between their reads and writes.** Sealing a minute takes 22 to 74 ms of CPU
  on an M5 Pro, and about 100 ms where the minute holds a burst of 100,000 process events. Without
  rests, another such burst in the same second would pass the 5% of a core that second may take. A
  seal therefore rests each time it has used 2 ms of CPU time, until what it used is 0.2% of the
  time since its last rest, so 22 ms take 11 s. It counts time where a build counts cycles, since a
  seal runs on a thread of the recording process and macOS documents no count of one thread's
  cycles. Seals rest only in the first 45 s of a pass's minute, and what is left
  of them then runs at once, 10 of 100 ms, so a pass ends before the next is due whatever it
  seals. A pass owes no rest for what an earlier one used. A rest ends within 200 ms once the run
  ends, since the stop's pass waits for it, and once the appends pause for want of room, which the
  deletions after a pass's seals make. The recovery at a start never rests, since the first second
  waits for it.

**How a seal transposes.** A seal never holds the minute's process and coalition readings whole.
It reads the open file's header, tables and ticks whole, then reads its seconds again in passes,
through a 1 MiB buffer that decompresses one piece at a time
(`recording_files/src/minute/encode.rs`). What it keeps across passes is bounded by the file
rather than by a chunk: every whole-Mac value, the events, and each row's second and what it
withholds, at most 131,072 rows of each kind.
1. a census counts each process's and coalition's seconds, lists the whole-Mac series, and keeps the
   events and the evidence of up to 20,736 exits. The seconds, the labels, the traffic and the names
   are then written;
2. a staging pass gathers every whole-Mac value, at most 491,520, what each row withholds, and as
   many of the groups' sums and then of the processes' and coalitions' readings as fit 524,288
   values, 4 MiB. The members, the whole Mac and the table of processes come from these;
3. further staging passes gather the sums and readings that did not fit, each as its columns are
   written;
4. where exits have evidence, it is written from what the census kept. Only a minute of more such
   exits than that, some 345 a second, is read again for them, twice, a second at a time.

Every pass reads again the bytes the read of the tables found whole, and must hand out the
tables' ticks in their order, and only rows, series and values the census counted, so an open file
that changed between two passes fails the seal as a failed read does (When a seal step fails),
never sealing a row in another's place. The read of the tables holds no row of the minute, by its
type.

Each column is measured first and then written a segment at a time, through a chunk of 128 KiB
that is compressed into the file as it fills (Encodings). A minute of the most process rows a file
holds, 131,072, stages four readings a pass, so its twenty readings take five passes.

**What a seal costs**, *measured* on 2026-12-27 on this Mac with `recording_bench seal` on generated
minutes, a quarter of the processes changing each second, beside the build that sealed FDMINUT4:

| Processes a second | Parts a minute | A minute's seals | FDMINUT4 | Peak footprint | FDMINUT4 |
|---|---|---|---|---|---|
| 1,000, about this Mac's load | 1 | 39 to 40 ms | 64 to 68 ms | 11.6 MB | 16.3 MB |
| 18,500 | 9 | 0.93 to 0.98 s | 1.87 to 2.24 s | 22.1 MB | 31.9 MB |

- A minute of this Mac's recording took 22 to 34 ms at the median and 74 ms at the most to seal
  again, without the syncs. `F_FULLFSYNC` took 3 to 4 ms of wall time (*measured* on 2026-12-01).
- An hour of 62 of this Mac's minutes took the builder 1.2 to 1.3 s, and 40 MB at its peak, where it
  took 1.1 to 1.2 s and 81 MB from FDMINUT4 to FDHOURF3. From FDMINUT4 it takes 2.9 to 3.0 s. All of
  these are without the builder's rests.
- The collector's own sealing, with FDMINUT4, took 0.6 to 1.1 ms of CPU a second at rest and up to
  3.1 ms at 1,744 forks a second (*measured* from 2026-12-03 to 2026-12-07, recording-research.md,
  On the build that ships, and The lines' summaries).

## Recovery

A start, after it takes the lock:
1. deletes each temporary file in `open/`, since no seal finished it;
2. for each open file, checks its run, part and minute, seals whole seconds and verifies any
   existing replacement as described under Sealing. A damaged header leaves only the open
   name to locate a unique replacement. An incomplete day search leaves the open file for the
   next start. A clean record boundary alone cannot prove completeness.
3. finds the ended hours and days that have no file, as under Which hours get a file and Which
   days get a file, which covers an hour or day whose last seal came before a quit or a crash, and
   writes one ended hour's file and then one ended day's, as a seal does, so a process that exits
   before its first pass still leaves them;
4. keeps, where it finds two hour files of one hour, or two day files of one day, in the days its
   search visits, the one with the larger stamp. Two such files are left only by a crash between
   a build's rename and its delete, and readers take the one with the larger stamp.

If a replacement holds more seconds than the open prefix, startup decodes that pair within
the format's row limits and drops the scratch rows before acquisition. When both are of one part and
the minute's first ticks are the open file's, the open values take precedence and the extra seconds
survive (`recording_files/src/lifecycle/seal/join.rs`). A minute keeps its processes, programs and
events in orders of its own, so each row of the extra seconds finds its process, coalition and
program among the open file's by the names of them, and a process nobody read the ids of is one of
its own. A minute that says all the open file does seals to the same bytes again and stays as it is.
A damaged column of sums can be regenerated from intact rows. Recovery checks the
combined minute both before and after the rename. If another interruption damages that minute,
startup can use a unique isolated predecessor whose identity and surviving rows agree with the
available input. Recovery records the last whole tick when known and reports unknown extent
beyond it.

Before removing a damaged original or replacing a divergent minute, recovery preserves its
inode by a hard link in the private `damaged/` directory and syncs the file and both directories.
That directory has 8,192 slots. If preservation fails, the active input remains. Readers
ignore these names. Startup checks each inode against its name before counting or expiring it.
New links made during recovery carry the maximum stamp until the listings are complete.
A failed seal elsewhere cannot reset their age on each restart. A correction to an unpublished
clock shifts isolation dates with it. An undated link can also expire after a full period in
one run. These deletions share the pass's budget.

While an open part remains, its minute's stamp cannot advance a lost clock, authorize deletion
or enter a summary. Other verified minutes can still contribute to the hour. An incomplete
open listing defers retention.

Before the first tick, the acquisition thread recovers open files, settles the retention
clock and checks the reserve. Across boots, an open file can advance the clock that sets the
new run's retention offset. Short jobs can still be missed during this work.

The seal thread starts the build of a pending hour, or of a pending day where no hour waits, while
acquisition follows processes and records the first seconds. A run shorter than that build leaves no
file of it, and the next start begins it again. A clock step can return the appender to a pending
period. If a part closes after the seal thread lists the open files, the next pass checks the parts
again before building any remaining summary.

A start does not build when `recording_build` is not beside the collector, or when the
recording's path passes the 1,024 bytes a builder is given: it stops with the reason, rather than
record with every build failing. A period that does not read at a start is reported, and the start
then takes no hour or day as expired, so it builds every ended one it finds and deletes nothing.
Each step of a pass that fails is reported with the step it was, and the pass goes on without it.

A builder is told the build of the recording process that starts it, and refuses any other with
status 78, since the process starts `recording_build` by its path for every build, so a bundle
replaced while the process runs holds a builder of another build, which may read and write the
files by another layout. That hour or day stays pending with none of its tries spent, no other
build is tried, and the run ends with the reason, so the app starts the recording process again
from the bundle as it is, whose start builds what is pending.

## Retention

Retention never compares a file's wall time with the wall clock. A retention clock counts elapsed
time (`recording_files/src/retention.rs`).

- **Within a boot**, the clock follows the continuous clock, which counts sleep, so no step of the
  wall clock changes any file's age. A boot is named by its session UUID
  (`kern.bootsessionuuid`), and a header's boot is its 128 bits, 16
  bytes big-endian. The boot's wall time, `kern.boottime`, would not do: it is kept in wall-clock
  terms, so a step of the wall clock that moved it would read as a reboot, while the session UUID
  changes only at a boot.
- **Across a reboot**, the clock adds the new boot's continuous time. A wall clock correction
  and time spent powered off can produce the same change in date. Neither ages the recording.
  Any interval after the last saved clock in the previous boot that recovery cannot establish
  also goes uncounted. A reading can therefore survive longer than one calendar day.
- **The saved clock.** The process saves `clock` after startup recovers all open parts
  and at each seal. Readers then use the recovered time even if the user shortens the
  period before the first seal. With an open part still pending, startup leaves the
  previous clock in place so the next restart can recover time from that part.
  The file holds the clock's value and the boot, continuous and wall clocks it was read at.
  A CRC32C over those bytes lets a reader detect damage and treat the clock as lost.
  Replacement precedes retention. If publication fails,
  the process reports the delay and leaves the files in place. A crash can leave a sealed
  minute newer than the saved clock.
- **Recovering the clock.** A saved clock from this boot advances directly to the current
  continuous time. After a reboot, recovery also checks for minutes newer than the last
  clock write. If the clock is missing, damaged or unreadable, every minute is eligible.
  Recovery looks across day directories because a later reading can have an earlier
  calendar date. It checks the minute header against its name before using its stamp, boot
  and offset. A summary name alone cannot date a reading. A minute with a matching open
  part must pass recovery first. A failed scan gets one retry. If the scan still fails
  and no open part can establish the clock, startup fails without publishing a cutoff.
  Only a recording with neither a known stamp nor an open part starts at wall time.
  When open parts remain but none can date the recording, the provisional clock starts
  at this boot's uptime. A tick recovered later from the same boot still has a place
  before the first new tick, even when it predates the new run by hours.
- **The stamp.** Each file's name carries its newest second's place on the clock, in seconds. A
  name whose stamp passes 9,223,372,036, the last second whose place in nanoseconds a run's
  signed offset holds (the year 2262), is not a file of the recording, so no name can set a lost
  clock's floor past what the clock can hold. A run
  records its retention offset in its open file's header: the clock's value less the continuous
  clock, as the run starts. A second's place is that offset plus its continuous clock. A recovery
  with several runs reads their headers to process earlier boots first. A run can raise
  a lost clock during recovery. Once the offset is established, that same offset places
  every open tick from the current boot, including parts that return after a repair. A prior boot's
  last tick keeps its recorded place, capped at the current clock. Earlier ticks keep their
  continuous-time distances from that tick. A verified open part can establish time since
  the last saved clock, including this boot's uptime after a restart. A delayed repair
  cannot move an established clock forward and thereby expire fresh sealed minutes.
  Parts outside the stamp range remain untouched. An hour takes its newest minute's stamp,
  and a day takes its newest hour's stamp.
- **Deleting.** Each pass shares 4,096 successful file removals among intact closed parts,
  isolated evidence and sealed files. A failed part's checked time can skip a scan. Before
  unlinking, the sealer verifies the complete source again and checks for a matching minute.
  An active part stays open. An ambiguous pair waits for repair. Every listed day is eligible,
  even after a day with a fresh stamp. A failed unlink consumes no slot. A full batch of
  refusals can require another scan, bounded by the 65,536 entries allowed per day. Incomplete
  open listings and unreadable retention policies defer cleanup and produce diagnostics.
<a id="letting-go"></a>
- **A day of seconds, then ten-second spans.** The recording keeps every second for a day
  (`RetentionPeriod::EVERY_SECOND`). Where the period is longer, each pass deletes the minute files
  of an hour once the newest of them is a day old, and keeps the hour and day files for the whole
  period (`recording_files/src/lifecycle/seal/letting_go.rs`). A week then takes about 0.5 GB and
  not 2.0 (Sizes). What goes with the minutes is each single second, each single process, and every
  reading an hour file keeps no sums of, such as page faults. Each App's and the whole Mac's mean
  and highest over ten seconds stay, and so does the second each highest was read in.
  - Only a minute the hour file names by its name and inode goes, only where the build left nothing
    out, and only once every column of the file has passed its CRC32C in that pass and the file's
    name is on the disk. An hour whose file cannot stand for its minutes keeps them until the
    period ends.
  - The newest minute goes first, or none does. Its stamp is the hour file's, so the names in the
    day's directory tell whether any of them has gone, whatever became of the file.
  - A file that fails those checks is deleted and written again while all its minutes are there.
    Where one has gone the file stays, and its day's, which may be whole, and the process reports it
    once a run.
- **How long a shortened period takes.** Cutting ten years to one day leaves about 5.36 million
  files, about 21.8 hours of seals at 4,096 each. Readers stop reading expired files at once, by
  their stamp, so the user sees the shorter period immediately. Only the disk space comes back
  over those hours. For current process recordings the [accepted exception](implementation-plan.md#r3-cleanup-exception)
  allows this delay for large cuts. It leaves the cutoff and the one-day default unchanged.
  An unreadable policy, failed unlink or ambiguous source can extend the delay further.
- **Mixed files.** Expired ticks can remain on disk until the last contributing tick expires, and
  in a day's file until the last tick of its first hour does.
  An hour that is all that is left of its minutes is read whole until its newest tick expires.
  A query that crosses the cutoff cannot use an expired peak, including on a hold. A separate
  deadline for sensitive detail must account for the physical lifetime of each file.
- **An opened recording**, through File > Open Recording, is a directory that holds `open/`, which
  the recording process makes when it first starts, and the app refuses any other
  (`recording_check`). It uses its own period and its own clock as saved, and is read-only: the
  app never deletes from it. A reader never advances the clock, since the process that holds the
  lock saves it at each seal, so a recording copied last week still shows what it kept when it was
  copied.

## How the app runs the recording process

Every launch starts `collector --files PATH --until-input-ends` as its recording process. The
user's own launch gives it the recording in the user's Flightdeck folder, and a launch with
`--files PATH` the files it names, which every timed window and every window under the control
socket names, so none of them records into the user's own. The window draws every page from the
files, the graphs of what the recording process spent included. The app refuses a path
`--files` names where it lies in the user's own Flightdeck folder once every link in it is
followed, which looks up names and opens nothing there, and gives the process the path it
checked.
Such a window keeps out of the user's preferences, so a test build never touches the user's
recording. It refuses `--files` beside a check, which would ignore it. The app finds the
collector as every program of Flightdeck finds the programs it starts (`collector::helpers`): in
the bundle's `Contents/Helpers` for a packaged app, and beside its own executable otherwise,
where a build of both workspaces puts every program of one profile. `just desktop-files FILES`
builds them in one profile and runs the window.

- **What the process tells the app.** The collector writes each line on standard output in
  one write of at most 512 bytes including its newline (`PIPE_BUF`). The stack buffer needs no
  allocation. The pipe is nonblocking. If full, the write drops the line and recording goes
  on. Only the first failed notification in a run costs a diagnostic. Both sides use
  [the same protocol](../collector/src/files/told.rs). A command-line run gets these lines.
  - `flightdeck recording process 1` comes first and names the protocol.
  - `recording` follows the first written second and each resumption.
  - `paused: <reason>` reports a failed write, a full disk, an unavailable reserve, a full
    open directory or a checkpoint problem.
  - `unsaved` when the first deferred repair appears.
  - `saved` when no deferred repair remains.
  - `stopped: <reason>`, as its last line before it exits, where the reason is "another recording
    process holds the lock", "the data directory is refused", "the disk is full" (`ENOSPC` or
    `EDQUOT`, at start too), "the recording was removed or moved while it recorded", or the
    error's own words, cut to fit the line.

  The collector logs a change once, including a write failure that costs several ticks.
  After the greeting the app ignores unknown lines.
- **Progress.** The desktop sets `FLIGHTDECK_RECORDING_PROGRESS=1`. The process also sends
  [a snapshot](../collector/src/files/told/progress.rs) before each append, after its result,
  and after the final checkpoint and seal pass. Each snapshot stands alone. The next one
  repairs a missed notification without a replay queue or a read from disk.

  ```text
  progress 1 reason sampled appended durable sealed backlog_ns lost_ticks lost_values deferred interfaces_failed
  ```

  The four positions are the highest tick sampled, appended, confirmed by a strong
  checkpoint and published in a directory-synced minute for this run. The first tick is
  one. Zero means no such tick yet. A high position says nothing about earlier gaps.
  `backlog_ns` is the larger of the oldest unconfirmed write's awake age and the oldest
  outstanding seal's age as of the last pass, advanced by continuous time since that pass.
  A seal can be pending before its first retry. A clean stop seals the last part only.

  `lost_ticks` counts skipped deadlines and sampled ticks that could not be appended.
  `lost_values` adds machine values, process and coalition rows, disk and interface entries,
  and start, exec and exit events dropped at collection limits. These totals persist for
  the run. They exclude unobserved short processes and denied reads. The two final flags are
  0 or 1. They separately report a deferred seal and an unsuccessful interface scan.

  The reason is `writing` until the append returns, then `recording`, `gap`, `disk-full`,
  `reserve` or `backlog`. A checkpoint failure gives `checkpoint`. A gap retries on the
  next tick. A failed interface scan clears just that scan's readings. The next good scan
  establishes a new network baseline. Other sources keep recording.
- **Readings.** With progress enabled, the process sends
  [the readings of each written second](../collector/src/files/told/readings.rs) right after
  that second's result, so an app that shows the newest second need not read it from the files.
  A second that was not written sends none, so the app never shows a reading the recording lacks.

  ```text
  readings 1 tick wall_second value value ...
  ```

  The values are lines of the whole Mac, computed as the charts compute them and in the order
  `told::LINES` gives. A value the second lacks is `-`, so a missing reading never looks like a
  zero. A changed order or count of values takes a new version, and an app that does not know
  the version shows no newest second.
- **Cores.** Right after the readings the process sends
  [how busy each core was](../collector/src/files/told/cores.rs) in the same second, in whole
  percent and in the order macOS numbers the cores. It tells of 64 at most.

  ```text
  cores 1 tick percent percent ...
  ```

  A core the second lacks is `-`, and a second that read none has no percent at all.
- **Apps.** After the cores the process sends
  [what the Apps did](../collector/src/files/told/apps.rs) in the same second, so an app that draws
  them need not read the files, which hold every reading of every process.

  ```text
  apps 1 tick elapsed_ns told_apart others_ns app:ns app:ns ...
  ```

  The numbers are nanoseconds of processor time, [added up](../recording_files/src/work.rs) by the
  rule a read of the files goes by. `elapsed_ns` is the continuous time since the tick before. The
  process tells apart the Apps that worked at least 10 ms, the busiest first and 66 at most.
  `told_apart` counts them, and `others_ns` is what all the others did together. A line has room for
  eleven, so a second takes as many lines as its Apps need, and one line where it tells none apart.
  A reader who heard of fewer than `told_apart` lacks a line, and takes the second from the files,
  since an App of that line would look at rest. A line names an App by the FNV-1a hash of its kind's
  code and its key, in hexadecimal, since a path would not fit, and the reader learns the keys from
  the files. A run's first second and one after a missed tick send no such line, as nobody knows what
  an App did in them.
- **Cleanup.** With progress enabled, the collector repeats the last completed retention
  pass after each append result and at shutdown. Until the first pass there is no report.

  ```text
  cleanup 1 removed remaining incomplete failed
  ```

  `removed` counts successful unlinks in that pass, at most 4,096. `remaining` counts
  known expired files left behind. If `incomplete` is 1, this count is a lower bound.
  Zero then means the number left is unknown. A `failed` value of 1 reports a failure or
  a safety check that deferred cleanup. Both flags otherwise read 0. Only a complete
  report with zero remaining and neither flag set clears the warning for that run.
  A report says nothing about free bytes or expired rows inside a mixed file.
  It cannot advance a tick position or restart the stalled-write timer.
- **Visibility.** Settings shows the latest positions, backlog age and run totals. After
  three seconds without progress the desktop distinguishes a stalled write from silence
  after a completed tick. Repeated attempts with no append and no result cannot restart
  that timer. The supervisor continues with the window closed. Reopening shows the current
  warning and recovery clears it. A transition alone cannot establish progress.
- **What the process reports of itself.** When a run ends, the process writes to its standard error
  what it cost and counted over its ticks past the first (`collector::run_report`): its share of a
  core, the CPU of each source a second, with appending each second and the seal thread's passes
  among them, the CPU of the builder
  processes it waited for, the bytes it wrote to disk, and the processes that started over the
  run and were never found. The reporting interval starts after the first tick. The child
  counter includes the entire CPU time of builders reaped in that interval. A startup builder
  reaped earlier contributes nothing to this line. Measure from process launch to include all
  startup costs. A separate line times
  all append attempts, including warmup. It gives the longest attempt, how many crossed the
  next deadline and how many began after that deadline was already due. The process reports
  these even when an unsuccessful checkpoint ends the run.
- **What the app refuses.** A first line of another protocol, from a collector of another build, a
  line past 512 bytes or not text, a failed read of the pipe, a reader thread that did not start,
  and a failed `waitid` each make the app end the process and stop the recording at once with
  that reason, since every try would be refused the same way. The app ends it as a quit does,
  below, but takes each step at a tick of the window and waits at none, so a process slow to
  seal, or one that ignores `SIGTERM`, never holds up the window. The app reads each line within
  the bound and keeps at most 64 unread, so what it holds of the process has a bound.
- **Why a pipe.** The state the app most needs to show, paused, comes exactly when the disk is
  full, so the channel must need no disk: a file in the recording could not be written then. A
  Unix socket in the recording needs no disk either, and outlives an app that restarts while the
  process runs, but macOS bounds a socket's path at 104 bytes while the recording's path may run
  to 1,024. Nor does a socket's reach past the app buy anything: launchd keeps the app running,
  and the app starts the process and is its parent for the process's whole life, which ends with
  the app's, so no app restarts while the process lives. The app holds the write end of a pipe on
  the process's standard input and never writes it, and the process, given `--until-input-ends`,
  stops itself with `SIGTERM` when its input ends. The kernel closes the app's end whether the
  app quits, crashes or is killed, so no way the app ends leaves the process recording.
- **Starts and restarts.** The app starts the process at launch, in a process group of its own,
  which every builder it starts joins. After an exit it starts it again 1 s later, the wait
  doubling with each exit in a row up to 5 minutes. A run that lasts 5 minutes starts the waits
  again at 1 s, since a process that recorded that long was not failing to start. While it waits,
  the window counts the wait down. A started process that has said nothing past its protocol for
  10 s shows that.
- **Stopped.** Three exits in a row, each within 10 s of its start, stop the recording, since a
  process that cannot start fails every start. A start that fails, such as a collector that is
  not there, is such an exit, with its reason. The window shows "Recording stopped:" with the
  reason the process wrote last, or how it exited where it wrote none, such as a kill, and a
  Retry, which starts it at once with three tries again. A pause's reason is never taken for the
  reason a process stopped. Each reason the app keeps is cut to 512 bytes at a character.
- **Paused.** The window shows the reported reason until recording resumes. After the disk,
  reserve or open directory runs out of room, the appender retries on a new wall minute.
- **Unsaved.** The window says Flightdeck will retry until the process reports that no
  deferred repairs remain. A pause takes precedence. A resume alone cannot clear this warning.
- **Quit.** The app's quit sends `SIGTERM` to the process alone. The process ends any build under
  way and starts none. If the signal interrupts a wait with process events in hand, the collector
  finishes the scheduled tick at its original deadline so those events reach the final checkpoint.
  The process seals the run's last file in the stop's pass (Which thread seals), writes its
  report and exits. The app waits up to 5 s for that exit, then sends the group `SIGKILL`, so no
  process of it, a builder included, outlives the app. The quit fails where the process did not exit
  0 by itself, a kill at 5 s included, and the app writes why to its standard error as it quits. The
  app is ending, so only its quit waits on the process. After an exit, the app kills the group and
  takes the lines the process wrote last for up to 1 s, at its ticks, before it reaps it. Every path
  out of the quit kills and reaps, an error on the way included. A seal cut short is finished by the
  next start's recovery, and a build cut short is built again then. The app finds an exit without
  reaping the process (`waitid` with `WNOWAIT`) and signals the group before it reaps, so the
  group's id names no other process. macOS answers `EPERM` rather than `ESRCH` for a group whose
  only member has exited and waits to be reaped, so the app reads both as no process left to signal.

## Sizes

**Uncompressed seconds**, *computed* at 977 processes: a process that changed takes about 49 bytes
(46 of values and 3 of presence), one that did not takes 2, and coalitions and the whole Mac take
about 4.5 KB.

| Case | A second | A day |
|---|---|---|
| At rest, a quarter of processes changing | 17.9 KB | 1.55 GB |
| A heavy build, three in five changing | 34.0 KB | 2.94 GB |
| Every process changing, an upper bound | 52.4 KB | 4.53 GB |

**Sealed files a day**, *measured* on 2026-12-27 on this Mac's own recording of that day and the one
before, of 18 CPUs and about 830 Apps an hour. The minute files are a minute in six, sealed again
with their readings in the collector's [steps](#steps), and the hour files are twelve in a row:

| Files | A day | As 0.8.17 wrote them |
|---|---|---|
| Minute files | 262 MB | 996 MB |
| Hour files | 25 MB | 690 MB |
| The day file | 1.4 MB for twelve hours | 28 MB for eleven |
| Together | 0.29 GB | 1.7 GB |

A day the recorder wrote itself takes 0.25 GB, *measured* on 2026-12-29 over the 24 hours to 07:37
UTC, with no minute missing: 210 MB of minute files, 41 of the 24 hour files of 28 December and 4
of its day file.

A period longer than a day adds only the hour and day files of each further day, 34 MB for 27
December and 45 for 28 December, so a week takes about 0.5 GB and 30 days 1.2 to 1.6 GB, *computed*
from these, where keeping every second would take 2.0 and 8.7.

A quiet hour's minutes come to 138 MB a day and a busy one's to 268. A minute takes 140 KB at the
median, 345 KB at the 90th percentile and 479 KB at the most. What the parts of a minute take is
under [The minute file](#the-minute-file).

**Where the bytes went.** Most of a day was digits no page shows and values said twice. Of the 996 MB
of minutes, 250 went with the steps, 177 were summaries a read makes from the seconds, and most of
the rest was one form for each value: zeros are now runs, a header names 153 columns in place of
1,200, and the kernel's ids say most of what a process table holds.

**Writes a day**, compressing seconds an assumed three times: 0.52 GB of seconds at rest, 0.98 GB
under a heavy build and 1.51 GB at the upper bound, and the sealed files above. These leave out
APFS's own metadata writes and the directory syncs of each seal, which only a measurement of the
disk's writes counts. *Measured* on 2026-12-01 over 120 s of this Mac's samples: fixed-width records
of 1,000 processes came to 47 KiB a second, 3.9 GiB a day, so fixed widths alone would pass the
budget of 4 GiB of writes.

## Reading costs

*Measured* on 2026-12-27 on this Mac's 18 cores, on three hours of its own recording of about 830
Apps, all in the page cache, a new reader for each read, on the threads a read takes. Each
figure is the median of fifteen reads, of the same minutes in the files 0.8.17 wrote and in these.
The hour of the last three has no hour file yet, as the current hour has none:

| What | Level | 0.8.17 | Now |
|---|---|---|---|
| A quarter hour, 8 lines | Second | 1.1 ms | 1.1 ms |
| and each App's CPU | Second | 5.5 ms | 4.4 ms |
| and each App under four measures | Second | 15.9 ms | 11.4 ms |
| An hour, 8 lines | Second | 2.3 ms | 2.1 ms |
| and each App's CPU | Second | 14.3 ms | 10.6 ms |
| and each App's page faults, from rows | Ten seconds | 33.5 ms | 28.0 ms |
| An ended hour, each App under four measures | Ten seconds | 82.4 ms | 55.0 ms |
| Two ended hours, the same | Minute | 18.8 ms | 12.4 ms |
| The hour under way, 8 lines | Ten seconds | 1.4 ms | 2.1 ms |
| and each App's CPU | Ten seconds | 12.2 ms | 14.1 ms |
| and each App under four measures | Minute | 23.8 ms | 25.9 ms |

The last three pay for a minute file that keeps no summaries, up to 2 ms for a whole hour of minutes.

*Measured* on 2026-12-27 on generated files of 1,000 processes on this Mac, cold through
`F_NOCACHE` and with a true cold run still owed (recording-research.md, The recording's files
measured), at the Overview's 568 pixels, with the current minute's open file, on twelve threads as
the app reads and on one. The files hold what a retention period longer than a day leaves, each
second for the last day and hour and day files for the rest. Each figure is of thirty reads, over
5%, 25% and 60% of processes changing each second, but for those of 0.8.17, which are over 25% of
them and of every minute it kept:

| Range | Level | Files | Twelve threads, p50 | p95 | 0.8.17, p50 | One thread, p50 | 0.8.17, p50 | Target |
|---|---|---|---|---|---|---|---|---|
| A day | Minute | 84 | 20 to 25 ms | 21 to 27 ms | 26 ms | 97 to 131 ms | 155 to 162 ms | 100 ms |
| A week | Ten minutes | 80 | 27 to 32 ms | 28 to 33 ms | 36 ms | 104 to 137 ms | 159 to 161 ms | none set |
| 30 days | Hour | 103 | 35 to 40 ms | 36 to 40 ms | 74 ms | 104 to 132 ms | 205 to 207 ms | 500 ms |

A day's cold read on one thread spends about 58 ms on the current hour's 59 minute files and its
open file and 62 on the hour files' Apps. Thirty days gain most from the minutes that have gone,
since a read lists every day it covers and 0.8.17 kept 1,440 names in each. The levers left: a
summary of the current hour so far, which would make the current hour one file, and day files kept
in a directory of their own, which would make a long range one listing.

On a recording the collector wrote, of about 576 processes on this Mac, an hour at the second
level read the Overview's 18 lines cold, from a copy written through `F_NOCACHE`, in 67.3 ms at p50
and 68.3 ms at p95 on one thread, and in 15.7 and 16.8 ms on eight. A range of 84 minutes at the
minute level, from two hour files, four minute files and an open file, read in 11.9 ms at p50 on one
thread and 10.0 ms split three ways (recording-research.md, A chart's lines on a recording the
collector wrote).

*Measured* on 2026-12-23 on this Mac's 18 cores, on a copy of a day the installed app's collector
wrote, 90 hour, minute and open files, all in the page cache and none kept by the reader, at 568
pixels and a one-minute load of about 4. Each figure is the p50 of nine reads in each of two runs,
of the reader at `b1e70859`, which decoded a file at a time and held an hour's rows unpacked, and
of the one at `7df9b4c6`, which packs the rows as it decodes them on six threads. The last column
is that reader on twelve threads, at a load of 8 to 13, where six took what they did before. An
hour decoded on six threads at `b1e70859` too:

| Range | What | Level | `b1e70859` | Six threads | Twelve |
|---|---|---|---|---|---|
| An hour | 18 lines | Second | | 5 ms | 4 ms |
| | and each App's CPU | Second | | 31 ms | 19 ms |
| | and each App under four measures | Second | | 101 to 103 ms | 56 to 57 ms |
| 6 hours | 18 lines | Ten seconds | 14 ms | 5 to 6 ms | 6 ms |
| | and each App's CPU | Minute | 70 ms | 16 to 18 ms | 15 ms |
| | and each App under four measures | Minute | 237 to 243 ms | 46 to 48 ms | 33 to 34 ms |
| A day | 18 lines | Minute | 30 to 32 ms | 15 to 16 ms | 15 ms |
| | and each App's CPU | Minute | 222 ms | 59 ms | 48 ms |
| | and each App under four measures | Ten minutes | 804 to 843 ms | 118 ms | 86 to 91 ms |

The Apps decide the cost, and a generated recording holds far fewer of them than a Mac in use, so
time a read that ranks Apps on a copy of a real day. The four measures read past the memory of one
read at the level the plot's width gives, so these rows are of the coarser level the app then
reads.

## What the recording process allocates

The recording process keeps only the open file's writer, the seal and the listing. Hour and day
builds run in a process of their own, `recording_build` (`recording_files::build_process`), which
the recording process starts for one build and which exits after it. A builder takes room for the
format's bounds, about 230 MB of address space, and its touched pages grow with the Apps a period
names, so beside the writer and the seal it would pass the cap at a crowded hour. In its own process
its pages go back to macOS when it exits, and a build that crashes on a damaged input costs that
build alone, which the seal tries again (Which hours get a file).

**The recording process.** The `collector` binary allocates only at startup (coding-style.md,
Memory). Every buffer is sized there, and is reused, never freed and allocated again. The tables
sized for a file's bounds, the open file's process, coalition, series and label indexes and each
process's gauges, are zeroed memory, which macOS gives untouched, and lists with room for every key,
so a file of a thousand processes touches the pages of a thousand. The seal holds a chunk of a
minute's readings, not the minute (How a seal transposes): 4 MiB of staged readings, a block of
4,096 codes, the evidence of the most exits one second holds, a 128 KiB chunk of a
column and a streaming context of zstd's window. What it keeps across passes is sized by the file:
the tables it reads whole, the minute's programs, processes, coalitions and labels, which seconds
each row is of and what it withholds, the events and every whole-Mac value. All are touched only as
far as the largest file it has sealed. The second's fill keeps each process's state in entries by the
processes alive, twice `kern.maxproc` and two ticks' events, never one for each pid, so forking
across the pid space touches no more of it than the processes alive at once.

The peak footprint of `recording_bench seal`, which writes and seals three minutes through one
writer, reader and encoder made at its start, with zstd's contexts, is under What a seal costs: 11.6
MB at 1,000 processes a second and 22.1 MB at 18,500.

**The builder process.** On an hour of 62 minutes of this Mac's recording, of about 830 Apps, a
build peaks at 40 MB (*measured* on 2026-12-27), and holds its pages through its rests ([Building
one](#building-one)). It takes room for the summaries of 24,000 lines, 400 of each of 60 minutes,
and makes those of a minute past them again each time a level asks for them. With the files before
FDMINUT5 it peaked, over the current hour's 59 minute files and over a day's 24 hour files, at:

| Processes a second | Apps and groups | Hour build | Day build |
|---|---|---|---|
| 1,000 | about 220 Apps, 330 groups | 26.6 MB, 1.5 s | 13.6 MB, 3.1 s |
| 18,500 | past the 4,096 a file keeps | 39.3 MB, 6.8 to 7.0 s | 19.4 MB, 7.3 to 7.7 s |
| 28,384, every one changing | past the 4,096 a file keeps | 42.7 MB, 9.4 s | 20.6 MB, 7.3 s |

The rows of 18,500 and 28,384 processes are *measured* on 2026-12-07 (recording-research.md, The
lines' summaries) on generated minutes split into the parts the collector writes, nine and fifteen
a minute, so the hour reads the first 120 of them and counts the rest left out. At 18,500 the cut
left out 1,845 App counts and 3,633 group counts, and at 28,384 3,182 and 6,046. A build at either
load takes a few seconds of a core, most of it reading each input's header again for each
column. The builder's touched pages at the
format's own bounds, columns of 32 MiB in each of its five column buffers, are not measured, and
would pass the cap. The cap binds each process alone, the recording process and the builder apart,
so while a build runs the two together may pass 64 MiB (the owner's ruling of 2026-12-03).

**Pages a spike touched.** A buffer reused every tick or seal stays touched as far as the largest
second or file it has held, so the footprint climbs to the sum of each buffer's largest use so far.
Marking a buffer's pages `madvise(MADV_FREE_REUSABLE)` after a use and `MADV_FREE_REUSE` before the
next would let a spike's pages leave the footprint instead of staying as its high-water mark. It is
not built. It would not bound the footprint either, since a load that fills every buffer at once
touches them all at once, as at `kern.maxproc` processes (The 64 MiB cap).

**The 64 MiB cap.** The [memory limits](implementation-plan.md#recorder-and-builder-memory)
apply 64 MiB to normal use and set separate limits for capacity and startup repair.
The measurements below tested earlier builds against 64 MiB at every load.

The collector's files mode, acquisition included, every source on and with no
ring, peaked at 36.5 MB beside 1,033 processes, and at 46.0 MB in a run whose load passed 4
(*measured* on 2026-12-02, recording-research.md, The recording process's footprint), against the
cap's 67.1 MB. The format's share is 18.8 MB at this Mac's load and 48.1 MB, 45.9 MiB, at the most a
tick reads. The acquisition's own buffers come on top: the pid listing, the tracker, the readers and
the program dictionary of the run, whose arena is 16 MiB (`collector/src/files.rs`) though few of
its pages are touched. *Measured* on 2026-12-01 with `footprint`, the collector of the older version
took 60 MB, 46 MB of it untagged, which by inference is mostly the shared-memory ring's pages that
this format
removes. So the cap holds at the most a tick reads only if the acquisition, without the ring, stays
under about 18 MiB. It does not: *measured* on 2026-12-02 beside clean builds of this repository,
the acquisition and the appender held about 47 MB and the seal of a busy minute about 33 MiB more
(recording-research.md, Where the recording process's memory goes), so the process as then built
passed the cap. With the seal taking a chunk of a minute and the fill's entries by the processes
alive, the build of 93314941 peaked at 28.0 to 32.7 MB at rest, 39.7 to 44.9 MB at 1,000 forks a
second, 41.8 to 44.8 MB at 1,744 and 52.4 MB over 15 minutes beside clean builds, and at 57.4 MB at
rest in a run that another program's 60,000 forks joined, 9.7 MB under the cap at the highest
(*measured* on 2026-12-03, recording-research.md, After the seal came back). On the build that
ships, c7d7156c, it peaked at 27.4 and 33.2 MB at rest, 34.8 and 44.5 MB at 100 forks a second, 42.2
and 53.1 MB at 1,000 and 51.2 and 42.3 MB at 1,744, 14.0 MB under the cap at the highest (*measured*
on 2026-12-04, recording-research.md, On the build that ships). Those runs listed about 550 to 590
processes a tick. With the lines' summaries, the build of 0fcdadfe peaked at 38.6 MB over an hour at
rest and 45.8 MB at 1,000 forks a second, each beside the build before them, b52f398e, which
peaked at 38.1 and 45.4 MB, and at 41.3 and 46.4 MB alone at 1,000 forks a second, against 40.7
and 40.6 MB of the build before them (*measured* on 2026-12-07, recording-research.md, The lines'
summaries). At `kern.maxproc`
processes, 12,000, which no run as this user can hold, the cap is not shown: the buffers that grow
with the processes, their rows and their events are sized by the format's bounds and by every pid,
and their reservations alone come to 115.8 MiB, so the footprint there is bounded at about 124.5
MiB, and at about 99.6 MiB leaving out the dictionary and the App summaries (*computed*,
recording-research.md, What the recording process can still touch). The cap
holds at the loads measured here, rest and 100, 1,000 and 1,744 forks a second and 15 minutes beside
heavy builds. An hour's end adds no build to the recording process, since the builder process
builds each hour (The builder process above). A longer run can still peak higher than 15 minutes
did, without any growth, where it meets a busier second or minute, because each
buffer keeps the pages its largest use touched (Pages a spike touched). No whole hour of heavy
builds ran on 93314941 or later, since it loads this Mac for the hour. The last, on the build of
12de17d2, which sealed in the recording process, peaked at 77.6 MB (recording-research.md, An hour
of a heavy build). Forks can fill the open file's tables even with few processes alive at once.
A short-lived process takes a row just as a long-lived one does.

After the first successful append to each new part, the run's program dictionary frees
unused entries. It keeps names read since the previous rollover, names referenced by that
first second and names still needed by live history or exits. A listed process can refuse
reads for several minutes. Its last known image must retain its dictionary slot for as long
as a later exit could use it. If the 16 MiB arena or 65,536 entries fill, new names remain
unavailable and the rows record the reason.

**zstd's contexts are static.** A context zstd makes itself frees and allocates its working space
again when an input needs more, and after 128 calls with three times what they need (zstd 1.5.7,
`zstd_compress.c` and `zstd_cwksp.h`), so warming it at startup would not stop it allocating. The
process instead sizes each context at startup with `ZSTD_estimateCCtxSize_usingCParams` and
`ZSTD_estimateDCtxSize`, for its level and its largest input, and makes it over that buffer with
`ZSTD_initStaticCCtx` and `ZSTD_initStaticDCtx`. A static context never allocates, refuses frames of
zstd's legacy formats, and fails a call whose input it cannot hold, which the seal reports. It
starts with every parameter at zero, the content size flag among them, so the process sets the
level, the content size flag and the checksum flag itself, or frames would carry no content size
and every decoder would refuse them. These
calls exist only in `zstd-sys` with its `experimental` feature, so the dependency case names
`zstd-sys` with `default-features = false` and `features = ["experimental"]`. The collector's
allocation counter (`collector/src/allocator_count.rs`) proves in a test that a tick and a seal
allocate nothing, and the crate's tests prove the same of an hour's and a day's build.

## The crate

A new workspace crate, `recording_files`, holds the format: the record and file layouts, the
encoders the collector calls, the decoders every reader calls, the summary series and their
functions, the App grouping and the merge, the directory listing, and CRC32C. The collector and the
desktop both link it.

- It depends on `model`, for the App rule and `AppKey`, and on `zstd-sys` as above, once that
  dependency case is in recording-research.md, Crates from outside the workspace.
- It computes CRC32C with the aarch64 CRC instructions (`recording_files/src/crc.rs`), and needs no
  crate for it. Its tests keep RFC 3720's known answers.
- Its encoders keep the collector's allocation rule, since the collector calls them. Its decoders
  may allocate within the bounds above.
- Its modules: `second` for what one second holds, `machine` for the whole-Mac readings and their
  codes, `facts` for the machine's facts, `open_file`, `minute`, `period` for hour and day files
  and their builder, `build_process` for the builder's own process, `column` for the
  container and its loads, `compression`, `varint`, `level` for the rule a chart reads by, `names`
  for the files' names, `directory` for the descriptors and listings, `retention` for the clock and
  the period, `lifecycle`, `summary`, `lines` for the lines a page reads of the whole Mac and the
  function that computes each, `read` for a chart's read of the files, which the desktop and
  `recording_bench` call, `steps` for what the recording rounds, `apps` and `bounds`; within the
  crate, `crc`, `sparse`, `interner` for the tables'
  keys, `read_at` for reads at an offset and `convert` for integer conversions; and for tests,
  `parts` and `full_disk`.
- It does no I/O beyond `open`, `mkdir`, `flock`, `getdirentries`, `pread`, `write`,
  `ftruncate`, `rename`, `unlink`, the syncs, and `posix_spawn` and `waitpid` of the builder
  process, on paths its caller gives, so the collector decides when to seal and the desktop
  decides what to read.
- `lifecycle` holds the process's part: an `Appender` for the acquisition thread and a `Sealer` for
  the seal thread, which take every clock reading as an argument, and `ChildBuild`, which starts the
  builder. A model-based test drives them from fixed seeds through clock steps both ways, sleeps,
  reboots, builds that go on for many passes, crashes between each step of a seal or a build and in
  the middle of a record, period changes and readers whose listings a seal falls between, and checks
  that a reader takes every second the period keeps once.

The name avoids `recording`, which names a module of the collector, `collector/src/recording`.

## Open questions

1. **Whether each second's record is compressed.** Settled: each piece of a record is one zstd frame
   at level 1. Uncompressed, the seconds of a heavy build and the sealed files would pass the 4 GiB
   budget of writes above about 1,300 processes, *computed* from Sizes, and this Mac ran 1,285 on
   2026-12-23.
2. **The sealed size under a heavy build.** Settled: with each reading kept in [steps](#steps), a
   day of this Mac with builds running for about half of it takes 0.29 GB (Sizes), against a budget
   of 1.5. The five-minute span stays unbuilt.
3. **The program dictionary against the 64 MiB cap.** Settled: the dictionary gives back at each
   new open file what the run no longer names, within a 16 MiB arena.
4. **Cold reads.** Threads settled, targets on a real day open. On generated files, under Reading
   costs, with reads at the level the plot's width needs, day files, merged reads and the current
   minute's open file, 30 days read in 35 to 40 ms cold through `F_NOCACHE` and a day in 20 to 25,
   well under 500 and 100 ms. On one thread a day takes 97 to 131 ms. In the format before, with
   `purge` before each read, one thread misses: a day took 99.1 ms at p50 and 118.4 ms at p95, and
   30 days 123 ms at p95. A reader that takes a range's files on eight threads reads the same day in
   21 ms at p95 through `F_NOCACHE`, since about half of a cold read on one thread waits for the
   disk one read at a time (recording-research.md, The recording's files measured). An hour of each
   App's seconds with `purge` before each read took 22.8 ms at p95 on eight threads (question 5). A
   recording the collector wrote reads the same way, under Reading costs. Settled for threads, by
   those measurements (`backlog/docs/doc-154 - Shape-draw-every-page-from-the-files.md`, unknown 6):
   the app's reader decodes the minute files of each day's listing in a range at the second level on
   one thread for each core macOS reports, twelve at most, each taking the next file none has taken
   rather than an equal share, since a minute of a heavy build takes longer to decode than a quiet
   one. A minute file decodes on one thread, so the slowest minute of a range bounds the read. An
   hour or a day file decodes each measure of its Apps on its own, and the hour and day files of a
   read share its threads for that, whatever minute files it holds. *Measured* on 2026-12-29 on this
   Mac, on a day the installed app recorded, one hour file's Apps under seven measures by ten
   seconds took 62 to 71 ms at the median on one thread and 13 to 15 on six to twelve. *Measured* on
   2026-12-30 on this Mac, a page of the past hour, one hour file and some fifty minute files, read
   the Apps its graphs draw in 77 ms where the minute files counted for the share and left the hour
   file one thread, and in 42 where they do not. The other threads' decoders end with the read,
   since a read of many files comes only after a long hide or a range switch, and only the reader's
   own decoder keeps the rows of the last minute it decoded, which the app's footprint counts. Eight
   threads, the bound before 2026-12-12, were measured
   against one alone. *Measured* on 2026-12-12 on this Mac's 18 cores, on an hour of minute files
   the collector wrote, all in the page cache and none kept by the reader, five runs a side: the
   Apps page's App columns and one App's process groups read in 37.8 to 38.5 ms on eight threads and
   20.8 to 21.8 on eighteen, and the App columns alone in 32.2 to 32.7 and 17.4 to 18.1 ms. Sixteen
   threads read them in 21.4 to 21.6 ms, so the efficiency cores add little past the super cores.
   *Measured* on 2026-12-10 at commit `05ed198b`, before each file's open moved onto the decoding
   threads, on an hour of 25 minute files the collector wrote on this Mac, three of them of heavy
   builds, none kept by the reader and all in the page cache: the Apps page's App columns, footprint
   and process groups read in 143 ms on one thread, 51 ms on eight threads taking equal runs of
   files and 40 ms on eight taking the next file, and the App columns alone in 29 ms on one thread
   and 5 ms on eight taking the next file. The runs and percentiles behind these were not recorded,
   so they rank the three ways and settle no target, which waits for the window measurement of a
   60-minute range. A read at a level of summaries takes a day's files the same way, and packs each
   file's rows as it decodes them. Threads gain a range of whole-Mac lines little, 2 ms of 12 over
   84 minutes, and a range that ranks Apps most of its time (Reading costs). Twelve is the bound
   because eighteen save an hour of four measures 9 ms of 57 and a day 4 of 85, take 24 MB more over
   the hour, and leave the recorder no core. *Measured* on 2026-12-23 on the same copy of a real
   day, with no window drawn, the app's peak footprint over an hour, six hours and a day of the
   Overview and of Everything was 192 MiB at most at `b1e70859` and 207 MiB on twelve threads, of
   the 416 MiB it may take. Open: whether a day and 30 days on a recording the collector wrote read
   cold within 100 and 500 ms.
5. **A per-second App summary.** Settled (owner, 2026-12-05): the seal writes each App's seconds
   under the four measures the Overview draws (The minute file). Replaced on 2026-12-11: the seal
   writes each process group's seconds under every measure in their place, and a reader sums an
   App's groups, so a chart of an App by process over an hour reads its groups' seconds rather than
   every process row of the hour, for about 31 MB a day more (Sizes; the card's comment of
   2026-12-11). The measurements below are of each App's seconds. A window of 15 minutes reads them
   in 32.2 to 44.2 ms at p95 on one thread with `purge` before each read, against 917 ms decoding
   every process row. On a recording the collector wrote they take about 10% of a minute file, 73 MB
   a day, and the collector's sealing takes about 0.3 ms of CPU a second more at rest and 0.4 ms
   more at 1,000 forks a second, its share of a core staying under 5% (*measured* on 2026-12-05
   against the build before, beside the installed app's collector, recording-research.md, A chart's
   15-minute and 1-hour windows). An hour at the second level, which a plot of 568 device pixels
   reads, with `purge` before each read took 108.8 ms at p95 on one thread ending now and 102.4 ms
   ending 14 days back, past the 100 ms target beside the installed app's collector and not measured
   on a quiet Mac, and 22.8 and 18.9 ms on eight threads (*measured* on 2026-12-05 on the build of
   22878202, on a recording `recording_bench` generated). An hour read each second on eight threads
   beside the collector, through `F_NOCACHE` from the disk, raised the collector's share of a core
   by 0.07 points on average over three runs a side, between -0.21 and +0.35 points at 95%, with its
   sealing 0.12 ms higher in one run at a raised load; with `purge` before each run its share was
   lower with the reads, while other work forked less and the load was lower beside them, so that
   set bounds nothing (*measured* on 2026-12-05 on the build of 133d163a beside the installed app's
   collector, recording-research.md, A chart's 15-minute and 1-hour windows). How long a seal waits
   on the disk behind the reads was not measured. The hour's read is open question 4's, and it stays
   open with it.
