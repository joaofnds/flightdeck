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
- **Open and temporary files live in `open/`.** A start then finds a crash's leftovers by listing
  one directory. A rename from `open/` into a day directory stays on one volume, so it is atomic.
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
    instructions, super-core instructions, cycles, idle and interrupt wakeups, page-ins, disk bytes
    read and written, faults, context switches, Mach and Unix system calls, resident memory,
    memory footprint and threads. A bitmap says which readings are present, and each absent one
    has its reason: refused, gone, another creation under the pid, no baseline, a counter that went
    back, an overflow, an exit whose final usage is not known. Each counter is withheld on its
    own, so a process can have a known CPU change beside a wakeups counter that went back;
  - **its App attribution:** none, or the reason no App takes its changes, by the App rule's
    `derive_app_attribution`: an exec (code 1), or a program that was not read, with the read's
    reason (codes 2 to 7: refused, gone, unsupported, changed, invalid, the dictionary full), as
    the collector keeps a process's identity reason. Across an exec the rule keeps the process's own
    changes known and withholds only its App's share, so the attribution is stored apart from the
    readings. A process whose program was not read names no program, so it belongs to no App.
- **Each resource coalition whose totals count for an App:** its index in the file's coalition
  table and its totals, with presence and reasons as for processes. Its table entry names the
  program whose App the totals count for. A coalition that counts for none takes no row, since no
  page shows one and their rows took 61 MB a day. A file an older version wrote holds a row for
  each coalition the tick read, whose entry names no program where it counted for no App.
- **The tick's events:** each fork, exec and exit, with its number in the run, kind, process,
  coalition and how it was noticed, and the events the tracker dropped, by kind. A trial can
  also carry [evidence at exit](#optional-exit-evidence).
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
  Missing final usage leaves the readings absent as exit unknown or refused. Only a matching
  watch and verified final read can supply the row's identity and usage. A program needs a
  matching creation and PID version, with no conflicting start time. A measurement in the
  current tick takes precedence over a retained name. A missing match leaves the program
  unknown. If macOS reuses a PID within a tick, the new process's live reading cannot replace
  the old process's reading when computing the change at exit.
- **The tracker's dropped events** are the tick's counts, which are their own changes.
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
- A gauge goes to its nearest step, and to one step where it is less than half of one.
- Bytes on disk and resident memory have no step, since macOS counts them in blocks of 4 KiB and
  pages of 16 KiB.

A file an older version wrote holds the digits as they were read. Nothing marks which a file holds,
since a reader takes either as it is.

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

The following whole-Mac codes describe a single tick. They survive sealing and stay
out of hour and day averages. An absent field means unknown.
Interpret native 64-bit identifiers and unit codes as unsigned bit patterns.

| Code | Meaning at the recorded second |
| --- | --- |
| 111 | Foundation thermal state, 0 nominal, 1 fair, 2 serious, 3 critical. Thermal pressure has its own five levels. |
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

System power uses `PSTR` in watts and fan slot N uses `FNAc` in RPM with N replaced
by the decimal slot number. Zero watts and a stopped fan are valid measurements.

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

- The header record comes first: magic `FDOPEN03`, format version, run, part, wall minute, boot,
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
- **Gauges** (resident memory, footprint, threads) are stored as their change since the same
  process's previous second in the file, and as read where the file first names the process.
- **A coalition's entry** is item 4 and the coalition's ID where it names no program. Where it
  names one, it is item 12, the ID and the program's index, after that program's own item.
- **Recovery** reads record by record and stops at the first that fails: a length shorter than its
  header and kind, or past the file's end, or past 257 KiB; a CRC that differs; a kind it does not
  know; a payload without the zstd frame magic; a frame whose content size is not `raw_length`;
  `raw_length` over 256 KiB; a payload that does not decompress to exactly `raw_length` bytes; or
  one that does not decode. Everything before it is whole.

### Optional process network bytes

`collector --files PATH --trial-network` requires a fresh private directory named
`files`. The exit CPU trial can run alongside it.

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

Use `collector --files PATH --trial-exit-cpu` to record extended exits. A collector
built with `incident-probe` and given `FLIGHTDECK_INCIDENT_JOBS` also writes this
extension. Both require a fresh directory named `files` under a private
[trial](phase-0.md#reproduction).
An existing directory, another final name or an ACL on the new directory fails startup.
An ordinary collector can recover the trial and writes subsequent exits without evidence.

An open event with item tag 9 has no lifetime evidence. An absent total is unavailable, even
if the process has sampled changes. Item 10 has the same number, kind (3), process index,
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
prefix      64 bytes: magic FDMINUT4, format version, header length, header CRC32C
header      run, part, wall minute, boot, retained stamp, machine facts, second count,
            the record count and interval elapsed sum of each ten-second span and of the minute,
            and the column directory
columns     each a zstd frame, or raw bytes where it is under 64 bytes
```

Each entry of the column directory is 32 bytes: the column's id (what it holds and for which
instance, such as CPU 7's user ticks), encoding, value count, offset, stored length, decompressed
length, and the CRC32C of its stored bytes. Entries are sorted by id, each id once, and ids put the
columns one page reads next to each other, so a reader merges them into one read.

**The columns:**
- The seconds: each second's offset in the minute (0 to 59, never decreasing), tick number,
  clocks, elapsed time and sources read.
- One column per whole-Mac reading and instance, such as CPU 7's user ticks. A core's time in each
  frequency state is a column of its own, since the instance names both the core and the state.
- The identity tables, each a column with its own CRC: processes, programs, coalitions,
  interfaces, disks, frequency states, and the App and process group tables sorted by key. The
  process table holds each process's pid, unique id, pid version and start as its change from
  the process before it, since the table lists processes as the file first names them, most of
  them started one after another, so their changes are small where their values are not.
- **Per process:** a presence column holding, for each process in table order, a bitmap over the
  file's seconds (at most 120 bits), so each value lands at its second; then one column per
  reading, with each process's values for the minute together, sorted by process and then by
  second, a gauge as its change from the process's value before it in the column; then one
  column of the absences: each row, in that order, that has an absent reading, as its place's
  gap from the place after the row before it, a bitmap of its absent readings, and each absent
  reading's reason; then the rows whose App takes none of their changes, each as its place's gap
  and its attribution. A process first read, gone or exited has every counter absent for one
  reason, so its row's place is written once and not once for each reading. *Measured* in
  recording-research.md, Compression: data sorted by process first compressed 1.9 to 7.8 times
  better than data sorted by time first.
- The same for coalitions, without attributions. Where an entry of the coalition table names a
  program, the optional unsigned column `(6 << 56) | 4` gives each entry's program in table order,
  its index plus one, or 0 for none. A minute that names none has no such column.
- The events, each its second's index, its number and its process's table index as their change
  from the event before it, then its kind, its coalition and how it was noticed, so the events of
  a burst of forks, numbered one after another, take a few small values each. Form 0 uses
  these six signed fields alone. Form 3 permits kind 4, an exit followed after its notice
  by the same [length and payload](#optional-exit-evidence) as item 10. The reader returns
  kind 3 with evidence. The column checksum covers the payload. Its directory still counts
  six fields per event, with a bound of 155 bytes per event in form 3.
- **Each process group's seconds**, one column for each measure. A group's members are its
  processes and the coalitions whose program is one of its own. A coalition is a member only under
  the measures macOS totals, which are CPU, disk, power and idle wakeups, so memory, threads and
  page-ins count processes alone. For each group in its table's
  order, a bitmap of the file's seconds it had a member in, as two varints, low bits first, then for
  each of those seconds its known members, its unknown members, and, where any member is known, the
  sum of the known members' values as its change from the group's sum at its last such second. A
  member is unknown where one of the measure's readings is absent from its row, and, under a counter
  measure, where its App takes none of its changes, as across an exec; a gauge's level stays known
  there. A second's sum of a counter measure is the members' changes in that second, as the
  ten-second summaries add them. An App's second is the sum of its groups' seconds, their known
  sums, known members and unknown members each added, which is exact since each member of an App is
  in exactly one of its groups. A reader sums them, and the file keeps no column of each App's
  seconds.
- The six ten-second summaries, under Summaries: one column for each line a page reads of the
  whole Mac that a second of the minute held, holding every instance of it, since a page draws a
  line's instances together, such as each CPU's busy share; and one column for each App measure
  and each process group measure. A reader takes a line with no column as one the minute never
  read, not as damage.

**Column order.** The App and process group tables come first, then every App measure's summaries,
then every process group measure's and the member statuses. Next come the whole-Mac lines'
summaries and the line counts. Then come the seconds,
each process group's seconds, the identity tables, the whole-Mac
readings, the per-process and per-coalition columns and the events. A page of an hour or
more reads the current hour's minute files for their tables and summaries. It also checks
the tick column against the source ranges and uses exact readings when a summary fails.

*Measured* on 2026-12-23 with `recording_sizes` on 61 minute files of two days on this Mac, of 18
CPUs and, that day, 39 interfaces: 1,199 to 1,214 columns, up to 1,072 of them whole-Mac readings,
69 the summaries of the lines and 20 those of the App and process group measures, under a header of
38.6 to 39.1 KB.

**Reading one series** is one read of the first 64 KiB, which holds the prefix and a directory of
this size, a second read only where the header is longer, then one read of the columns a page
needs, checked against their CRC32C before they are decompressed. A chart by App or by process over
its newest sixteen minutes reads each minute's App and process group tables, the member
statuses where present and that measure's column of the process groups' seconds. A chart by App
sums each App's groups, and a chart of an App by process decodes the column only through that App's
groups, which lie together since the group table is sorted by App. Neither reads a process row, so
a failed process column costs neither, and a failed column of the groups' seconds costs only its
measure.

**Apps are grouped in one place.** The seal groups a minute's rows into Apps and process
groups for the summaries and the groups' seconds, and the reader of an open file groups its rows by
the same function in the format's crate, so the knowledge lives once. A coalition joins the App
and the process group of its program, and none where it names no program.

**Encodings.** Integers are varints. A float reading (watts, degrees, fan speed, load average) is
stored as its IEEE bits. Columns are zstd frames at level 3 with the content size in the frame,
except one under 64 bytes, which is stored raw. An hour or day build makes each frame in one call,
`ZSTD_compress2`. A seal never holds a whole column, so it pledges the column's length and streams
it through `ZSTD_compressStream2` in chunks of 128 KiB. A column of one chunk is the frame one call
makes. A longer one can be another frame of the same bytes, since zstd's block splitter cuts a
128 KiB block by what it sees of it: *measured* on 2026-12-03, the CPU column of a minute of 2,000
processes, 632,750 bytes decompressed, took 462,125 bytes streamed against 462,036 in one call, and
9 MB of random small varints one byte more (`recording_files/src/compression/tests.rs`,
`recording_files/src/minute/tests.rs`).

## Which level a chart reads

The recording keeps five levels. Each reads as the summaries of its spans, under Summaries, but for
the second, which reads as the readings themselves.

| Level | Span | Kept in |
|---|---|---|
| Second | 1 s | open files and minute files |
| Ten seconds | 10 s | minute files, and hour files |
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
every second and a peak stays exact at every level. An App's span keeps integer sums with the
counts beneath them, so a coarser span is the exact merge of the finer spans within it. A line's
is too, but for the last bits of its sum, which is a float.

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

**What changes on a chart.** Today's glossary, under Point, draws every reading of a chart's newest
sixteen minutes and ten-second points before them. Under this rule a chart of a day draws minute
points throughout, the newest included, since sixteen minutes are seven pixels of it. The glossary
changes when the app's reader moves to these files.

## Hour and day files

```
prefix      64 bytes: magic FDHOURF4 or FDDAYFL3, format version, header length, header CRC32C
header      wall hour or wall day, retained stamp, the counts of inputs, columns, Apps and process
            groups left out, a bit for each minute of the hour or hour of the day an input
            filled, the counts of runs, Apps and process groups, the record count and interval
            elapsed sum of each span of each level, and the column directory
columns     as in a minute file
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
**Ticks.** Column `6 << 56` holds every tick of the period in the order of their names: each one's
offset in the period, its run's row in the period's run table, its part, its tick number and its
elapsed time, a field at a time. A highest is kept as its place among the ticks of its span, which
gives its name and its elapsed time. The names and elapsed times each highest used to carry of its
own took most of an hour file.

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

5. of a counter, the sums, then the highests of the spans whose sum does not say it, which are those
   above one step. Of a gauge, the highests, as their change from the one before, then how far the
   sum is below that highest read in every second of the span;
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
- At start, and at every seal, the process finds ended hours, within the retention period, that
  have minute files and no hour file, and writes them, at most one a seal. The start finds them by
  listing every day directory, newest first. It keeps them in a list of at most 1,024 hours, and
  each seal adds the hour that has just ended. A start after a long stop with more pending hours
  than the list holds takes the newest, and readers read the rest from their minute files.
- A minute file of an ended hour that is sealed after that hour's file exists, such as a minute
  recovered after a crash, deletes the hour file and writes it again from all of the hour's minute
  files, once, in that seal.
- No hour file is written for the current hour. When the wall clock goes back into an hour that
  has a file, the first minute sealed there deletes it, and it is written again once that hour has
  ended.
- Each pass also keeps waiting the hour the pass before it ran in, once it has ended, and its day,
  since a run may seal no minute of an hour after its start, as when the Mac sleeps from the
  hour's start to past its end.
- An open file's name gives only its minute of the day, so the file the run appends to, and a
  closed open file of the run that a seal will still try, in the same hour of any day hold an hour
  from ending, and the file the run appends to and a closed open file of the run that a seal will
  still try hold a day from ending. The appender shares a file's minute before it makes the file,
  and closes a file before it clears the minute, so every file of the run is one or the other
  whenever a pass lists it.
- After three failed attempts in this run, or one in startup recovery, a deferred part stops
  delaying its hour and day builds. Successful repair invalidates affected summaries.
- A start deletes an hour or a day file whose magic is not this version's, which no reader of this
  version takes, so the hour is written again from its minutes. An update that changes what the
  files hold writes them all again at one a seal, and a chart reads an hour not yet written from its
  minute files.

### Which days get a file

A day file exists only for an ended day: one whose wall day is before the current one.
- At start, and at every seal after the pending hours, the process finds ended days, within the
  retention period, that have hour files and no day file and no pending hour, and writes them, at
  most one a seal, from the same newest-first listing and in a list of at most 64 days.
- A day whose hour cannot get its file, because its build was dropped after three tries, is built
  without it. The header's bits name the hours the day file holds, and readers read any other hour
  of the day from its hour file or its minute files.
- An hour file written for an ended day that already has a day file, such as an hour rebuilt after
  a recovered minute, deletes the day file before it is renamed in, so a crash between them leaves
  no day file without that hour, and the next seal writes it again.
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
since an input holds a line's column only where it drew the line: a minute holds none where
no second of it read what the line is made of, such as a minute in which the battery held no fresh
reading, and the period merges the inputs that hold it. The recording
process lists every input of the period, keeps the first up to the bound in the order of their
places, then their runs and parts, the newer of two hour files of one hour first, and passes the
builder the count it left out, which the file's header adds to its own (`--inputs-past-bound`).
So the inputs a file holds are the same whatever order the directory lists them in, and the file's
stamp is the largest of every input listed. The builder prints what it left out on one line, which
the recording process reads through a pipe it made at its start and reports; a report that does
not parse fails the build. A build never stalls the list: a failed build is retried at the next two
seals, then reported, dropped from the list, and left to the files it would have read. The
recording process waits for a builder at most 120 s, more than twelve times the slowest build
measured, an hour of 28,384 processes a second in 9.4 s, then kills it, and the build counts as a failed try,
so a builder that hangs holds no seal or retention for longer than that. A stop of the process
kills a build under way at once and starts none, so a stop waits for no build and the next start
builds it again.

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

A summary is written once, when its file is sealed. It covers a wall ten seconds or a wall minute.

**A summary is of the line a chart draws, never of a reading it draws from.** A line of one gauge is
its value. A line of one counter is its rate, its change over the second's elapsed time. A quantity
made of several counters, such as a CPU's busy share from its four tick counts, is a line too.
`recording_files/src/lines.rs`
lists every line a page reads of the whole Mac, each with a code it keeps for good, and computes
each line's value of a second in one function, `line_value`. The seal summarizes each line with that
function and a page reads each second with it, so a line's summary and its seconds cannot disagree.
A second that holds a series twice, which only a hand or a fault writes, gives both the same value,
since the series' column in a minute file, the seal's lines and a read of an open file all keep the
first.
A test fails on a chart key that maps to no line or App measure
(`desktop/src/live_files_projection_tests.rs`). Files written by 0.7.3 and before also hold a summary
of each reading, in columns this build does not know and leaves unread. A chart that comes to draw
such a reading needs a line of its own, whose summaries start with the files written from then on.

**Integers until a read, floats where a line computes one.** A summary of a reading keeps integers
in each counter's own unit, a change and an elapsed time in nanoseconds. Two rates compare exactly
by cross-multiplying in 128 bits. Sums of integers merge to the same value in any order, across
runs and up into an hour. A line
keeps the f64 its function computes, as its IEEE bits, and two of them compare by total order, so a
minute's summary's highest and a hold of the reading it kept give the same value. An hour or day
file keeps the top half of those bits, which gives it to a part in two million. A line's sum is an f64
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

A line's column holds, for each instance, the instance and then each span: the count, and where it
is not zero the sum and the highest as eight bytes each and the four parts of the name. A minute
file's has the id `(4 << 56) | (1 << 32) | (2 << 16)` with the line's code. Files written by 0.7.3
and before keep a first reading in place of the count and the sum, under ids with 1 where these have
2. A reader and a build take that first reading for each of the span's seconds.

**Each span's denominators belong to the file.** Each file keeps, for each ten-second span and
each minute, the count of seconds it holds and the sum of their elapsed times, for the seconds that
have one. A merge adds every file's span counts and sums. So an App with no row in a file adds
nothing to its own sums but still takes that file's counts and elapsed time into its denominator,
so time without a process still affects the mean of a measured App. A denominator alone
cannot establish that the App was idle.

**For each App and each process group, and each measure** (CPU, power, disk read, disk written,
disk read and written, idle wakeups, page-ins, resident memory, memory footprint, threads):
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
them, which tells how many coalitions the App's memory misses. Nothing marks an App
for a refused process that shares its coalition with a process that was read.

If a column fails and its member count is unknowable, each affected tick counts
as one refusal for that measure. If a whole source disappears, the number of
lost ticks is unknown. A surviving span overlapping the gap carries one refusal
for incomplete coverage. Whole-Mac overflow applies to the tick because the
writer cannot identify which lines lost inputs.

The following columns use the names form and unsigned varints.

- **Minute members** `(3 << 56) | (2 << 32)`. The directory counts the process rows and
  the rows of coalitions that name a program. For each process with rows, and then for each
  such coalition, write its App index, group index and row count,
  followed by a tick index and status for each row. The low three bits give the
  ten-second span. Each measure in table order takes two bits above them, with
  0 measured, 1 missing, 2 refused and 3 dropped. A combined measure counts
  the member once, with a drop taking precedence over refusal and then absence.
  Bit 23 marks a coalition, which holds 0 under the measures it is no member of.
  An hour or day file keeps the counts in each owner's row.
- **Line counts** use `(4 << 56) | (2 << 32)` in a minute and `5 << 56` in an
  hour or day. The directory counts rows. Each row begins with line code and
  instance. The first pair, 0 and 0, carries losses affecting all process totals.
  Each row covers six or 360 ten-second spans, or 144 ten-minute spans in a day.
  Write the tick count for each span. A positive count is followed by measured,
  missing, refused and dropped counts. The first row must agree with the file's
  tick totals. A line absent on some ticks gains one missing reading per absent
  tick. Network measurements count interfaces with changes.

Missing or damaged line counts force a read of finer sources. A build keeps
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

## Which file a reader takes

- **Order of listing.** A reader lists `open/` first and the day directories after. A seal renames
  the minute file into its day directory before it deletes the open file, so a minute is in at
  least one of the two listings.
- **Concurrent replacement.** The reader checks the opened file against the inode listed
  with its name. If a day entry vanished or changed, it retries the listing up to three
  attempts. It commits one attempt per day, so a newly built hour cannot duplicate minutes
  taken before the retry. A vanished open file can already have a sealed copy.
- **Open files and minutes.** Exact and summary reads include earlier open parts. A usable
  sealed minute replaces only its own wall minute, run and part. If a requested ten-second
  column fails, the reader rebuilds the result from that minute's exact rows. A refused
  file or column can still have an intact open source. When an open record fails its
  check, the reader reports the surviving prefix as incomplete.
- **Missing minutes.** Exact reads use the identities in the newest retained hour for each
  hour in range, or the day when an hour is absent. The values still come from exact rows.
  A partial hour can identify lost inputs even though it cannot stand in for its minutes.
  A missing part with no surviving record of its existence cannot be distinguished from
  time when the recorder was off.
- **Hours and days.** Try the newest eligible day at ten-minute and hour levels, then the
  newest hour for each uncovered hour, then individual minutes. A period can replace its
  children only when it reports no omissions, its listed minute generations match its
  source ranges, and the requested columns pass their checks. Verify the tick counts and
  the identity of each peak before accepting the result. A failed
  attempt contributes no values or App totals. Its children can still supply them.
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
  seconds, the App and process group tables with the groups' seconds under every measure drawn,
  and the ten-second summaries with the tick column used to check their names. The original
  grouped loads took two or three reads, where reading each column apart took about
  650 at the second level and 136 at ten seconds on minute files that list about 6,400 processes
  each. A read through the cache showed the app no faster for it, even after a `purge`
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
- **Questions the files keep no sums for.** A minute, hour or day file keeps sums of ten readings
  for each App and process group. `Points::asking` also takes any other reading a process row
  holds, a process or an executable of every App, or a filter by name or pid. A read answers those
  from the process and coalition rows of the minute files, decoding only the columns of the
  readings asked. Above the second level it finds those minutes through the sources the hour or
  day file lists. The answers have a 32 MiB allowance, and passing it fails the read with a memory
  error. Every process of a generated Mac with 1,000 passed it at the spans a chart of an hour, six
  hours or a day draws, and answered over longer spans. So a graph that splits everyone asks twice:
  over longer spans for who read most (`Question::biggest`), and then for the few it draws, with
  the rest as one (`Question::apart`).
- **An open file read again.** Each chart reader keeps up to two decoded open files. This
  covers both runs during a restart. The reader visits cached runs first and reuses the least
  recently used decoder for another file. Eviction costs a full read the next time that file
  supplies rows. A run appends only to its newest part, so the reader can reuse the points of
  earlier parts even after it evicts their rows. Each set of open parts has a 32 MiB allowance
  for chart points, including App and process group names and readings under every requested
  measure. Exceeding it fails the whole read with a memory error.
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
| Columns in a directory | 30,000 | Follows from the bounds below. |
| A column's stored or decompressed bytes | 32 MiB | Follows from the bounds below. |
| A column's value count | 2,097,152 | Follows from the bounds below. |
| Seconds in a file | 120 | A new part when a file holds 120. |
| Process rows in a minute file, over all its seconds | 131,072 | A new part before passing it. |
| Coalition rows in a minute file, the same | 131,072 | The same. |
| Processes or coalitions in a file's tables | 131,072 | Held by the rows' bound. |
| Process or coalition rows in a second | 32,736 each | Count the rows left out. |
| Process events in a second | 20,736 | Count dropped starts, execs and exits separately. |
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
on a recording written with the higher limits.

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
- **the columns against each other:** the set bits of the per-process presence column against
  every per-process reading column's value count, each process's bitmap against the second count,
  each absent row's place against the rows, its bitmap of absent readings against none and the
  readings, each reading's absences against its values, the same for coalitions, each event's
  second index against the second count and never going back, and every per-second column's
  count against the second count;
- each process group's seconds against the file: one group's segment for each group of the group
  table and the column consumed exactly where a read decodes every group, each set bit of a bitmap
  under the second count, each second's members at least one and at most 65,472, a second's
  bounds of processes and coalitions together, and each sum within the minute's sum bound;
- each coalition's member status against the measures it is a member of;
- every index against its table: process, program, coalition, interface, disk, state, App, process
  group and run;
- second offsets never decreasing and under 60, and tick numbers increasing within a run;
- every kept reading's name against its span (0 to 59 in a minute, 0 to 3,599 in an hour, 0 to
  86,399 in a day), the file's seconds and its run table. A line's first reading, which files
  written by 0.7.3 and before keep, is drawn without its name, so its name goes unchecked;
- for a page's read, the machine facts: they decode, and each text among them, the model, the chip,
  the architecture and each performance level's name, is UTF-8, as the collector writes them, so a
  page never shows a name no Mac gave;
- every float in a summary against NaN and infinity. The seal leaves such a reading out of its
  span's summaries, so a valid file holds none;
- an hour or day file's ticks: in the order of their names, within the period and its runs;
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
attempts at most 61 eligible closed parts, resuming after the last run and part tried. It starts the
builder process for at most one pending hour file, then for at most one pending day file, waiting
for each to exit, then runs retention. The checkpoint worker has its own schedule.
- **Why 61.** A part holds at least one second, since a new file takes any second (Bounds and what
  the writer does at each), so at most 60 parts close between two passes, whatever the load: 6 a
  minute from the rows of `kern.maxproc` processes, 10 from the event table at the tracker's
  20,736 events a second, and 60 where each second fills the program table. Sealing one more than
  that keeps up at any load and drains a backlog, such as one a full disk left, by one a minute.
  A pass's work goes with the rows it seals, not the parts, so one-second parts cost what a minute
  of rows costs, and their syncs.
- **The stop's pass** seals the run's last file, the one the acquisition thread closed as the run
  ended, and no other, then builds and runs retention as a pass does. A full part takes about
  0.1 s to seal at 1,000 forks a second, so 61 pending full parts would take about 6 s, past the
  5 s the app's quit waits; the next start's recovery seals the rest. A pass under way when the
  run ends seals no more after the seal it is in, so a stop waits for one seal and not a pass's
  backlog. The acquisition thread marks the run ended once it has closed its last file, and the
  stop's pass comes only after that mark, so the file it seals is always the one closed last.
  Passes start a minute after the run's start, not on the wall's minutes, so a stop that comes
  after a wall minute ended and before the next pass also leaves that minute's file open, in
  about half of all stops, since the passes' phase and the wall's are unrelated: readers read it
  from its open file, and the next start seals it.

**How a seal transposes.** A seal never holds the minute's process and coalition readings whole.
It reads the open file's header, tables and ticks whole, then reads its seconds again in passes,
through a 1 MiB buffer that decompresses one piece at a time
(`recording_files/src/minute/encode.rs`). What it keeps across passes is bounded by the file
rather than by a chunk: every whole-Mac value, and each row's presence, absences and attribution,
at most 131,072 rows of each kind.
1. a census counts each process's and coalition's seconds, lists the whole-Mac series and measures
   the events column;
2. a staging pass gathers each App and process group summary column that fits room for 16,385
   owners, every whole-Mac value, at most 491,520, and as many process and then coalition readings
   as fit 524,288 values, 4 MiB, with each row's presence, absences and attribution;
3. further staging passes gather the summary columns and readings that did not fit, each as its
   columns are written, and each process group's seconds, two values a second of each group and
   measure, in the room the staged readings leave where they all fit there and otherwise in the
   whole 4 MiB, which a pass then stages again for the readings;
4. a last pass writes the events as it reads them.

Every pass reads again the bytes the read of the tables found whole, and must hand out the
tables' ticks in their order, and only rows, series and values the census counted, so an open file
that changed between two passes fails the seal as a failed read does (When a seal step fails),
never sealing a row in another's place. The read of the tables holds no row of the minute, by its
type.

Each column is measured first and then written a segment at a time, through a chunk of 128 KiB
that is compressed into the file as it fills (Encodings). A minute of the most process rows a file
holds, 131,072, stages four readings a pass, so its eighteen readings take five passes, and
the groups' seconds at least one more.

**What a seal costs**, *estimated* on 2026-12-03 before it was measured. Decoding takes about 3 ms
for each megabyte of uncompressed seconds a pass.
- At rest, 1,000 processes, about 60,000 rows a minute: the tables, the census, the staging of
  seventeen readings, one more for the eighteenth and the coalitions', and the events take six
  passes over about 1.1 MB, about 20 ms, and compressing at level 3 and the syncs about 10 ms, about
  0.05% of a core.
- At 1,000 forks a second the open files hold about 9.8 MB a minute in 1.15 parts of up to 131,072
  rows: seven passes a part, about 210 ms, and compressing about 30 ms, about 0.4% of a core,
  against about 0.2% for a seal that decoded the whole minute in three passes, which held about
  30 MiB to do it.
- Those were estimated with 8 MiB staged. *Measured* on 2026-12-03 on the build of 93314941, with
  4 MiB staged, which takes two more passes of a busy part, three runs a load
  (recording-research.md, After the seal came back): 0.59 to 0.91 ms of CPU a second at rest and
  0.84 beside heavy builds, under 0.1% of a core, 1.13 to 2.09 ms at 1,000 forks a second, about
  0.2%, half the estimate, and 2.09 to 2.94 ms at 1,744. On the build that ships, c7d7156c, two
  runs a load: 0.64 and 0.96 ms at rest, 1.14 and 2.23 at 1,000 forks a second and 3.01 and 3.11
  at 1,744 (*measured* on 2026-12-04, recording-research.md, On the build that ships).
- Each App's seconds, which the seal wrote under the Overview's four measures before each process
  group's seconds under every measure replaced them, added 8 to 10 ms to a seal of 1,000 processes,
  a quarter changing, 48 to 49 ms before and 57 to 58 after, and 20 to 31 ms to one of 2,000 all
  changing in five of six pairs, 53 ms in the sixth, by the wall time `recording_bench seal` times
  of those generated minutes, about 0.17 and 0.5 ms a second at one seal a minute, 0.9 ms in the
  slow pair, a difference of wall times that does not bound the difference of CPU times (*measured*
  on 2026-12-05, recording-research.md, A chart's 15-minute and 1-hour windows). Alternated against
  the build before, the collector's own sealing took about 0.3 ms of CPU a second more at rest, 0.12
  to 0.38 against the one run before under the benchmark rule, and 0.4 ms more with one process
  forking 1,000 times a second, upper bounds beside the installed app's collector, in runs of 130 s
  that each sealed three times (*measured* on 2026-12-05, the same section). At 1,000 processes and
  223 Apps their seconds, about 107,000 values, do not fit the 44,000 the first staging pass leaves
  beside its 480,000 of readings, so by the code they take the whole staging in a pass of their own
  and the readings it held take one more, and those costs include both. Each staging pass holds
  about 1,090 Apps' seconds of a minute of 60 seconds, half that at 120. Past that, a column is
  measured and then written, and each run stages what the staging no longer holds, so the passes
  grow faster than the Apps: a minute of 120 seconds took 3 passes for its Apps' seconds at 1,000
  Apps, 7 at 2,000 and 13 at 3,000 (*counted* on 2026-12-05 on 0280a286 as calls of
  `AppSecondsStaging::stage`, on minutes of 1,000 processes a tick, each process an App, whose
  processes changed partway), at a cost not measured. The groups' seconds that replaced them stage
  ten measures in place of four, about 2.6 times the values where groups number about as many as
  Apps, so they take more passes of their own, at a cost not yet measured.
- The lines' summaries, alternated against the build before them, b52f398e against 0fcdadfe
  (*measured* on 2026-12-07, recording-research.md, The lines' summaries): the collector's own
  sealing took 1.03 and 1.07 ms of CPU a second over an hour at rest side by side, 2.49 and 2.51 ms
  at 1,000 forks a second side by side, and 2.00 and 2.39 ms against 2.43 and 2.43 ms alone at
  1,000 forks a second, about 0.04 ms more a second at rest and at most 0.4 ms more under forks.
  `recording_bench seal` took 58 and 58 ms against 63 and 60 ms a minute of 1,000 processes, and
  1,600 and 1,579 ms against 1,651 and 1,626 ms a minute of 18,500 processes in nine parts.
- `F_FULLFSYNC` took 3 to 4 ms of wall time (*measured* on 2026-12-01). An hour build took about
  1.5 s and a day build about 3.1 s of the builder process at 1,000 processes on generated files
  (*measured*, under What the recording process allocates).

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
the format's row limits and drops the scratch rows before acquisition. When their tick, identity
and row tables agree over the prefix, the open values take precedence and the extra seconds
survive. A damaged derived column can be regenerated from intact rows. Recovery checks the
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

The seal thread builds up to one pending hour and one pending day while acquisition follows
processes and records the first seconds. The time spent building counts toward the first
minute between passes. A clock step can return the appender to a pending period. If a part
closes after the seal thread lists the open files, the next pass checks the parts again
before building any remaining summary.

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
- **How long a shortened period takes.** Cutting ten years to one day leaves about 5.36 million
  files, about 21.8 hours of seals at 4,096 each. Readers stop reading expired files at once, by
  their stamp, so the user sees the shorter period immediately. Only the disk space comes back
  over those hours. For current process recordings the [accepted exception](implementation-plan.md#r3-cleanup-exception)
  allows this delay for large cuts. It leaves the cutoff and the one-day default unchanged.
  An unreadable policy, failed unlink or ambiguous source can extend the delay further.
- **Mixed files.** Expired ticks can remain on disk until the last contributing tick expires.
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
files, Self-monitoring included, which shows what the recording process spent over time. The app
refuses a path `--files` names where it lies in the user's own Flightdeck folder once every link
in it is followed, which looks up names and opens nothing there, and gives the process the path
it checked.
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

*Measured* on 2026-12-01 over the newest 120 sealed windows of the recording the older version kept,
at 977 processes: 490,473 bytes a minute, 0.71 GB a day. Processes take 292,760 bytes a minute,
coalitions 101,044, core states 42,867, ticks 23,947, CPUs 10,927, memory 8,979, interfaces 6,281,
GPU states 2,204 and fans 1,464. Events add 47 KB a minute, 0.068 GB a day. Those windows are
Parquet with zstd at level 3 over one minute, which recording-research.md measured at 0.24 bytes
a value for all 18 process columns, against 0.19 for five minutes and 0.49 for ten seconds.

The minute files hold the same readings over the same window, so the estimate takes those windows'
bytes for them. Counters stored as changes compressed to 0.218 bytes a value in
recording-research.md against 0.316 without, so the readings may come out smaller, which the
measurements settle.

**Uncompressed seconds**, *computed* at 977 processes: a process that changed takes about 49 bytes
(46 of values and 3 of presence), one that did not takes 2, and coalitions and the whole Mac take
about 4.5 KB.

| Case | A second | A day |
|---|---|---|
| At rest, a quarter of processes changing | 17.9 KB | 1.55 GB |
| A heavy build, three in five changing | 34.0 KB | 2.94 GB |
| Every process changing, an upper bound | 52.4 KB | 4.53 GB |

**Sealed files a day**, *computed* at 977 processes:

| Part | At rest | Heavy build | Upper bound |
|---|---|---|---|
| Process readings | 0.42 GB | 1.01 GB | 2.76 GB |
| Other readings and events, as the older version's windows | 0.36 GB | 0.36 GB | 0.36 GB |
| Identity tables, about 1,000 processes and 400 programs a file | 0.02 GB | 0.02 GB | 0.02 GB |
| Ten-second summaries in the minute files | 0.12 GB | 0.12 GB | 0.12 GB |
| Hour files | 0.14 GB | 0.14 GB | 0.14 GB |
| Total | 1.06 GB | 1.65 GB | 3.40 GB |

The table also predates 2026-12-23, when the files stopped summarizing the readings no page draws.
*Measured* over 24 hours of this Mac at about 1,285 processes, those summaries took 57 MB and their
directory entries about 5 MB, *computed*, 3% of the 2.00 GB (`recording_sizes`).

The table predates each App's seconds in the minute files. *Measured* on minute files the
collector wrote beside other work, they take about 10% of a minute file, 73 MB a day, and on
generated files of 1,000 processes, a quarter changing, 133 KB a minute, 0.19 GB a day
(recording-research.md, A chart's 15-minute and 1-hour windows). Each process group's seconds
under all ten measures replaced them. *Measured* on 2026-12-11 on a minute file of 527 KB the
collector wrote at rest on this Mac with both: the groups' seconds took 65.1 KB, 22.1 KB of it CPU
time and 20.4 KB energy, against 43.6 KB for each App's seconds under the Overview's four, about
21.5 KB a minute and 31 MB a day more, *computed* (`recording_sizes`).

The table also predates the lines' summaries. *Measured* on 2026-12-07 over an hour the collector
recorded at rest on this Mac, beside the build before them (recording-research.md, The lines'
summaries), a minute file holds 7.7 KB of line columns, the 50 together, and a header 1.6 KB
longer, about 9.3 KB a minute, 13.4 MB a day. The hour file built from that whole hour holds 0.40
MB more, 9.6 MB a day. A day file built from that one hour held 16 KB more, which scales to about
0.3 MB for a day of 24 hours, *computed*. The lines add about 23 MB a day. The measurement
predates two lines, every CPU's busy share added up and the bytes every disk read and wrote, which
add about 0.9 MB a day, two fiftieths of it, *computed*. Each part of a minute carries the lines'
columns and directory entries again, about 3.4 KB for a part of one second, so a minute split into
more parts costs more: under 1 MB a day at 1,000 forks a second, where about one minute in six took
a second part, and about 39 MB a day at 18,500 processes a second, nine parts a minute, both
*computed*.

*Measured* on 2026-12-27 on twelve hours of this Mac in a row, of about 830 Apps an hour, an hour
file takes 0.8 to 1.6 MB, 25 MB a day, against the 0.14 GB of the table and the 0.69 GB that
FDHOURF3 took of the same hours. The day file of the twelve takes 1.4 MB.

The heavy build scales the older version's process bytes by the share of processes changing, 0.6
against 0.25. The upper bound compresses the uncompressed process rows only 1.5 times. The summaries
assume about
300 Apps and 450 process groups, ten measures each, with about 50 Apps active, an active App's row
about 14 bytes compressed and an idle one's about 1.

So the 1.5 GB budget holds at rest with about a third to spare, and a day of heavy builds passes it
by this estimate. *Measured* on an hour of clean release builds run back to back, 177 forks a second
(recording-research.md, Where a heavy day's bytes go): minute files of 564 KB on average and an hour
file of 21.8 MB, a day of 1.34 GB, once each row's absences were stored once and the process table
and events as changes. Over a quarter hour of clean release builds of a later commit, 105 forks a
second, each App's seconds took 10.2% of a 508 KB minute file, *measured*, and with them that hour's
day keeps about 1.41 to 1.43 GB, *estimated* (recording-research.md, A quarter hour of heavy builds
with each App's seconds), and with the lines' 23 MB about 1.43 to 1.45 GB, *estimated*. The groups'
seconds in place of the Apps', scaled by the 1.49 times as many bytes they took at rest, add about
37 MB to that day, about 1.47 to 1.49 GB, *estimated*, under the budget by about 10 to 30 MB, which
a heavy day's measurement must confirm. Inside the format, the lever is a longer sealed span:
five-minute windows measured 0.19 bytes a value against 0.24, which would bring the heavy day's
process readings from 1.01 to about 0.80 GB and the total to about 1.44 GB. It changes the minute
file, so it is the owner's decision if the measurement calls for it.

**Writes a day**, compressing seconds an assumed three times: 0.52 GB of seconds and 1.06 GB of
sealed files at rest, 1.58 GB; 0.98 and 1.65, 2.63 GB, under a heavy build; 1.51 and 3.40, 4.91 GB,
at the upper bound, past the 4 GiB budget. These leave out APFS's own metadata writes and the
directory syncs of each seal, which only a measurement of the disk's writes counts.

**Without compressing seconds**, the open-file writes and the sealed files at rest stay under 4 GiB
a day only below about 2,400 processes at rest, 1,090 under a heavy build and 670 with every
process changing. *Measured* on 2026-12-01 over 120 s of this Mac's samples: fixed-width records of
1,000 processes came to 47 KiB a second, 3.9 GiB a day, so fixed widths alone would also miss it.

## Reading costs

*Measured* on generated files of 1,000 processes on this Mac, cold through `F_NOCACHE` and with a
true cold run still owed (recording-research.md, The recording's files measured), at the Overview's
568 pixels, with the current minute's open file:

| Range | Level | Files | Cold, p50 | Cold, p95 | Target |
|---|---|---|---|---|---|
| A day | Minute | 84 | 93 to 97 ms | 97 to 102 ms | 100 ms |
| A week | Ten minutes | 80 | 59 to 60 ms | 60 to 67 ms | none set |
| 30 days | Hour | 103 | 84 to 89 ms | 89 to 94 ms | 500 ms |
| A year | Hour | 438 | 675 ms | 924 ms | none set |

The ranges are over 5%, 25% and 60% of processes changing each second, which barely move a read,
and a year over 25% alone. A day's cold read spends about 45 ms on the current hour's 59 minute
files and its open file, 32 ms on the hour files' rankings and whole-Mac readings, and 17 ms on the
drawn Apps' frames. Its p95 passed 100 ms at 60% changing, by 1.5 ms. A year's spends 271 ms
listing 366 day directories of 1,465 names each, to find one day file in each. The levers left: a
first read of 128 KiB, which would take a minute file's tables and summaries with its header, a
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
minute's readings, not the minute (How a seal transposes): 4 MiB of staged readings, the summaries
of at most 16,385 Apps or groups, the six spans of each line a page reads, and one second's
whole-Mac values and the file's labels sorted by series to compute them from, a 128 KiB chunk of a
column and a streaming context of zstd's window. What it keeps across passes is sized by the file:
the tables it reads whole, the minute's programs, processes, coalitions and labels, each row's
presence, absences and attribution, and every whole-Mac value. All are touched only as far as the
largest file it has sealed. The second's fill keeps each process's state in entries by the
processes alive, twice `kern.maxproc` and two ticks' events, never one for each pid, so forking
across the pid space touches no more of it than the processes alive at once.

*Measured* on 2026-12-01 on generated minutes (recording-research.md, The recording's files
measured), the peak footprint of `recording_bench seal`, which writes and seals three minutes
through one writer, reader and encoder made at its start, with zstd's contexts, when a seal decoded
the whole minute:

| Processes a second | Peak footprint |
|---|---|
| 1,000, about this Mac's load | 18.8 MB |
| 28,384, the limit at measurement | 48.1 MB |

Before the indexes and gauges were left untouched the same runs took 37.5 MB and 65.0 MB. With a
seal taking a chunk of a part, sealing minutes of 28,384 processes in the parts the collector
writes, fifteen a minute, peaked at 33.3 to 33.4 MB, before and after the lines' summaries
(*measured* on 2026-12-07, recording-research.md, The lines' summaries).

**The builder process.** *Measured* the same day, the peak footprint of `recording_build` over the
current hour's 59 minute files, and over a day's 24 hour files:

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
- `lifecycle` holds the process's part: an `Appender` for the acquisition thread and a `Sealer`
  for the seal thread, which take every clock reading as an argument, and `ChildBuild`, which
  starts the builder. A model-based test drives them from fixed seeds through clock steps both
  ways, sleeps, reboots, crashes between each step of a seal or a build and in the middle of a
  record, period changes and readers whose listings a seal falls between, and checks that a
  reader takes every second the period keeps once.

The name avoids `recording`, which names a module of the collector, `collector/src/recording`.

## Open questions

1. **Whether each second's record is compressed.** Uncompressed, the writes pass the 4 GiB budget
   above about 1,090 processes under a heavy build. Recommendation: compress from the start, and
   drop it only if an hour of a heavy build at this Mac's process count measures well under the
   budget without it.
2. **The sealed size under a heavy build.** Computed under Sizes, it comes to about 1.65 GB a day
   against 1.5, and generated files of 1,000 processes, 60% of them changing, to 1.81 GB, 1.56 GB
   of it minute files, whose random values compress worse than real counters. *Measured* on an
   hour of heavy builds, a day keeps 1.34 GB before each App's seconds, and about 1.41 to 1.43 GB
   with them, *estimated* from the 10.2% of a minute they took under a quarter hour of heavy builds
   (Sizes). Neither heavy run reached 1,000 processes. Recommendation: leave the five-minute span
   unbuilt, and bring it to the owner only if a heavy day measures past the budget.
3. **The program dictionary against the 64 MiB cap.** Settled: the dictionary gives back at each
   new open file what the run no longer names, within a 16 MiB arena.
4. **Cold reads.** Threads settled, targets on a real day open. On generated files, under Reading
   costs, with reads at the level the plot's width needs, day files, frames behind rankings, merged
   reads and the current minute's open file, 30 days read in 84 to 89 ms cold through `F_NOCACHE`,
   well under 500 ms. A day read on one thread takes 91 to 96 ms at p50 and its p95 comes within 1
   ms of 100 ms at 60% of processes changing, and passed it by 1.5 ms in an earlier run. With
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
   one. A file decodes on one thread, so the slowest minute of a range bounds the read. The other
   threads' decoders end with the read, since a read of many files comes only after a long hide or a
   range switch, and only the reader's own decoder keeps the rows of the last minute it decoded,
   which the app's footprint counts. Eight threads, the bound before 2026-12-12, were measured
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
