# The recording's files

This is the format the recording process writes and every reader decodes once the recording moves
to plain files. It follows the architecture decision of 2026-12-01, which takes away the persister,
the shared-memory ring and the Store. The recording process is the `collector` binary. It appends
each second to the open minute's file, seals each minute, and builds each hour's file from that
hour's minutes. The app and File > Open Recording read the same files.

Each choice below gives its reason. A figure marked *measured* names where it was measured. A
figure marked *computed* is arithmetic from the fields the collector reads today, and the
measurements of the recording process (its CPU, memory, bytes written and cold reads) replace it.

## Where the files live

```
~/Library/Application Support/Flightdeck/recording/        mode 700
    lock                                                    mode 600, held with flock
    open/                                                   mode 700
        2026-12-01T13-05Z-<run>-0.open                      the open minute
        .2026-12-01T13-04Z-<run>-0.minute.tmp               a seal in progress
    2026-12-01/                                             mode 700, one directory a UTC day
        13-04Z-<run>-0.minute                               a sealed minute, mode 600
        12Z.hour                                            a sealed hour, mode 600
```

- **Times are UTC wall time.** A local day changes length at a daylight saving change, and a
  minute named in local time can occur twice. UTC names each wall minute once.
- **One directory a day.** A range lists only the days it covers. A flat directory would hold
  5.3 million files at the ten-year retention the settings allow (1,464 a day), and every range
  would list all of them.
- **A run** is one start of the recording process. It is named by 128 random bits, written as 32
  lowercase hexadecimal digits, as today's runs are. Two runs that read the same wall minute leave
  two files for it, so a restart in mid-minute keeps both.
- **A part** numbers the files of one run for one wall minute, from 0. A run opens a new part
  when the wall clock goes back to a second it already recorded, so within one file each record's
  wall second is later than the one before. This keeps every file's seconds in order and at most
  60, and keeps the run's rates, since a rate needs only two ticks in a row of one run (glossary,
  Rate).
- **Open files and temporary files live in `open/`.** A start then finds a crash's leftovers by
  listing one directory, never every day of the retention period. A rename from `open/` into a day
  directory stays on one volume, so it is atomic.
- **Modes.** The recording names every process the user ran, so the directories are created with
  mode 700 and the files with mode 600, with `O_CREAT | O_EXCL | O_NOFOLLOW`. At start the process
  checks that the recording directory is a directory, owned by the user, with mode 700. Anything
  else stops it with the reason "the data directory is refused", and it never changes or deletes
  what it found.
- **The lock.** The process opens `lock` and takes `flock(LOCK_EX | LOCK_NB)` before it touches
  anything else. A refusal stops it with the reason "another recording process holds the lock".
  The kernel drops the lock when the process exits, even by a crash, so the file is never deleted
  and never read for its contents.

## What one second holds

Each tick reads what today's collector reads, with its readers unchanged. A second's
record holds:

- **The tick:** its number in the run (counting missed ticks, so a gap in the numbers is a missed
  tick), its wall, continuous and awake clocks, and which sources it read: IOReport, SMC, the
  battery (read every 60 s), the disks, the system readings.
- **The whole Mac:** each CPU's clock ticks in each state, each core's and the GPU's time in each
  frequency state, the memory readings, each network interface's counters, each physical disk's
  counters, power, the GPU's energy and memory, temperatures, fans, battery, load averages, open
  files and thermal pressure.
- **Each process the tick read, live or exited during the tick:** its index in the file's process
  table, how its usage was read (read, refused, gone, or which rule withheld its change), and its
  readings: CPU time (user and system), energy, instructions, super-core instructions, cycles, idle
  and interrupt wakeups, page-ins, disk bytes read and written, faults, context switches, Mach and
  Unix system calls, resident memory, memory footprint and threads.
- **Each resource coalition the tick read:** its index in the file's coalition table and its
  totals.
- **The tick's events:** each fork, exec and exit, with its number in the run, its kind, its
  process, its coalition and how it was noticed, and the events the tracker dropped, by kind.
- **The counts** of processes refused and gone.

**Counters are stored as their change since the previous tick of the same run**, so
any one second can be read alone, and a hold reads one record. The collector derives each change
with the App rule of `model/src/apps.rs` extended to every counter, so the rules that withhold a
change (another creation under the pid, an exec, a counter that went back, an exit whose final
usage is not known) live in one place. The rule today runs in the persister and the viewer. A
change it withholds is stored as the reason, never as a zero.

**The first tick of a run has no changes.** Every counter of its record is stored as "no
baseline", and its gauges (memory, threads, temperatures, fans, load) are stored as read.

**What is never stored:** a made-up value. A source that failed leaves its readings absent for
that second, and a reading absent is a gap on the chart.

### Identity, written once a file

A process's identity (pid, the kernel's unique id, pid version, executable name and the path of
the outermost `.app` bundle) is written once in each file, the first time a record names the
process. Each second names the process by its index in the file's table. The same holds for
programs (executable name and bundle path), coalitions, network interfaces (index and name),
physical disks (driver and media ids and name) and frequency states (core, state and frequency).
The machine's facts (model, chip, architecture, core counts, memory size, the names of its two core
clusters and the boot's wall time) are written once in the file's header.

An exec changes the pid version, so the process after an exec is a new entry. Its App may change
with its program.

## The open minute's file

The process appends each second to `open/<minute>-<run>-<part>.open` as one record:

```
length        u32 little-endian, the bytes after the CRC
crc32c        u32 little-endian, of the bytes after it
kind          u8: header, program, process, coalition, interface, disk, state, second
raw_length    u32 little-endian, the payload's length once decompressed
payload       zstd frame of raw_length bytes, or the bytes themselves where kind says so
```

- The first record is the header: magic `FDOPEN01`, the format version, the run, the part, the
  wall minute and the machine's facts.
- An identity record precedes the second that first names it, so every index a second uses is
  already in the file.
- **Integers are LEB128 varints**, signed ones zigzagged. A change is usually small: an idle
  process's changes are zero, and a busy one's CPU change fits in 4 bytes. Fixed 8-byte fields
  would make most of the record zeros.
- **A process whose changes are all zero and whose gauges did not move** is written as its index
  and one state byte. *Measured:* in one second at rest, 23 of 979 processes changed their CPU
  time by `ps`'s 10 ms resolution, and 18 changed their resident memory (`ps -A` twice, a second
  apart, 2026-12-01). By inference, more processes change at nanosecond resolution, and the
  measurements settle how many.
- **Gauges** (resident memory, footprint, threads) are stored as their change since the same
  process's previous record in the file, and as read in the record that first names it, so an
  unmoved gauge is one byte.
- **Each second's payload is compressed** with zstd at level 1, through a context the process
  makes at startup. The computed record below puts the uncompressed writes at 1.5 to 2.8 GB a day
  at 1,000 processes, within the 4 GiB budget, but 2,163 processes, the most seen in a week
  (recording-research.md), take a heavy second past it. Compression costs about 0.05 ms a second
  for 20 KB, inferred from zstd's level-1 speed of hundreds of megabytes a second and not measured
  here. The measurements check the figure, and if the uncompressed record fits the budget at
  2,163 processes, the record drops compression.
- **Recovery reads the file record by record** and stops at the first record that fails: a length
  past the file's end or past the record bound, a CRC that differs, a payload that does not
  decompress to `raw_length` bytes, or one that does not decode. Everything before it is whole, so
  the seal keeps every second up to the last whole record.

## The sealed minute file

A sealed minute holds one run's part of one wall minute: its seconds, its six ten-second summaries,
and its identity tables, as one column per series.

```
prefix        64 bytes: magic FDMINUT1, format version, header length, header CRC32C
header        run, part, wall minute, boot, machine facts, seconds held (a 60-bit mask),
              the record count, and the column directory
columns       each a zstd frame, or raw bytes where compression does not pay
```

Each entry of the column directory is 32 bytes: the column's id (what it holds and which instance,
such as CPU 7's user ticks), its encoding, its value count, its offset and length in the file, its
decompressed length, and the CRC32C of its stored bytes. The directory is sorted by column id, and
the ids put the columns one chart reads next to each other, so a reader merges them into one read.

**The columns:**
- The seconds: each record's offset in the minute (0 to 59), tick number, clocks and sources read.
- One column per whole-Mac reading and instance, such as CPU 7's user ticks or interface 3's bytes
  received. A core's frequency states are one column for the core. *Computed:* about 400 columns
  on this Mac's 18 CPUs and 34 interfaces, so the directory is about 13 KB.
- The process table, the program table, the coalition table and the other identity tables.
- Per process: an occurrence column (which seconds each process has a record in) and one column
  per reading, holding each process's values for the minute together, sorted by process and then
  by second. *Measured* in recording-research.md, Compression: a sample sorted by process and then
  time compressed 1.9 to 7.8 times better than one sorted by time first.
- The same for coalitions, and the minute's events.
- The six ten-second summaries, as described under Summaries.

**Reading one series of one minute** is two reads: the 64-byte prefix with as much of the header
as one 64 KiB read holds, a second read only where the header is longer, then one read of the
column, checked against its CRC32C before it is decompressed. A chart of an App over its newest
sixteen minutes reads, from each minute file, the program and process tables, the occurrence
column and the one reading's column, and sums each second by App.

**Readers group processes into Apps and process groups.** The minute stores no per-second App
totals. Grouping one minute's column is a sum over about 60,000 values, and storing the totals as
well would add a second copy of the same knowledge and about 85 MB a day (computed: 300 Apps, 11
measures, 0.3 bytes a value). One function in the format's crate does the grouping, for the seal's
summaries and for every reader.

**Encodings.** Integers are varints in the columns as in the records. A float reading (watts,
degrees, fan speed, load average) is stored as its IEEE bits. Every column is a zstd frame at level
3, except one under 64 bytes, which is stored raw, since a frame header would outweigh it. A
reading that can be absent has a presence bitmap ahead of its values.

## The sealed hour file

An hour file holds one wall hour across every run that read it: 360 ten-second and 60 minute
summaries, for the whole Mac, every App and every process group, as one column per series and
resolution. Its header carries the hour, the table of runs that contributed (the run of each kept
second is an index into it), and the App and process group tables.

- The process writes it at the first seal after the hour ends, from all of the hour's minute files.
- A minute of an hour sealed after its hour file exists, as when the wall clock steps back or a
  crash's minute is recovered later, makes the process build that hour file again from all of the
  hour's minute files. The rename replaces the old one whole.
- A start writes the hour file of every hour a recovered minute belongs to.
- Ten-second summaries live in both kinds of file. A day's chart reads them from 24 hour files
  rather than from 1,440 minute files, and the open minute reads its own from the seconds
 .

## Summaries

A summary is written once, when its file is sealed. It covers a wall ten seconds or a
wall minute.

**A summary is of the reading a chart draws.** For a gauge that is the value read. For a counter it
is the rate, the change times 10⁹ divided by the tick's elapsed continuous nanoseconds, as an f64.
A chart that draws a quantity made of several counters, such as a CPU's busy share from its four
tick counts, has that quantity as its own summary series. The format's crate lists every summary
series and the one function that computes it from a record. The seal's summary and a hold of the
second it kept therefore give the same f64. A new chart quantity adds a series and changes the
format version.

**For each whole-Mac series, including each CPU and each core:**
- the first reading, which is the reading of the earliest wall second in the span, and of the run
  that sorts first where two runs read that second;
- the highest reading;
- the second of the highest, as its offset in the span, the index of its run and its tick number.

**For each App and each process group, and each measure** (CPU, power, disk read, disk written,
disk read and written, idle wakeups, page-ins, resident memory, memory footprint, threads):
- the sum of the App's per-second values and, once per span, the count of records held, so the
  mean is the sum over the count. An App with no process in a record adds zero to the sum, since
  the mean is over every second held. The sum and count, rather than the mean, merge
  exactly across runs and up into an hour.
- the highest per-second value, with its second, run and tick number.
- An App's per-second value is the App rule's subtotal of its members whose change is known. The
  count of members whose change is not known travels with it, so a page can say the value is
  partial.

**Across runs.** A summary covers every run that read its wall ten seconds or minute. The minute
file holds its own run's part, the hour file merges every part of the hour, and a reader of the
current hour merges the minute files of one wall minute with the same merge. The highest is the
highest of every run, and its second names its run and tick, so a hold reaches the exact reading,
as the glossary's Peak requires.

**Keys across files.** An App is keyed by its bundle's path, or by its executable's name outside a
bundle (`model/src/programs.rs`, `AppKey`). A process group is keyed by its App's key and its
executable's name. Each file has its own App and process group tables of those bytes, and its
summaries name rows of them. A merge, into an hour or for a reader, matches rows by their bytes, so
one App keeps one key across runs, minutes and boots.

## Sizes

*Computed* at 1,000 processes, with the per-process readings above, a quarter of the processes
changing anything in a second at rest and three in five under a heavy build:

| Part | At rest | Heavy |
|---|---|---|
| A process record that changed | about 46 bytes | about 46 bytes |
| A process record that did not | 2 bytes | 2 bytes |
| Processes in one second | 13 KB | 28 KB |
| Coalitions, about 200 a second, and the whole Mac | 4.5 KB | 5 KB |
| One second's record, uncompressed | 17.5 KB | 33 KB |
| Open-minute writes a day, uncompressed | 1.5 GB | 2.8 GB |

*Measured* figures that bound the rest:
- Raw fixed-width records of 1,000 processes came to 47 KiB a second, about 3.9 GiB a day of
  writes, and zstd brought a minute of them to 1.6 KiB a second, about 134 MiB a day
  (measured on 2026-12-01 over 120 s of this Mac's samples, fairly idle). Fixed-width records
  alone would miss the 4 GiB write budget.
- Sorted by process and then time, zstd at level 3 stored 0.174 to 0.217 bytes a value
  (recording-research.md, Compression).
- Today's recording takes about 0.85 MB a minute, 1.2 GB a day (491 MB for 576 windows,
  2026-12-01).

*Computed* sealed sizes at 1,000 processes: about 21,500 values a second at 0.22 bytes a value is
4.7 KB a second of seconds, 0.41 GB a day. The ten-second summaries of about 300 Apps and 450
process groups, 10 measures each, add about 0.1 GB a day, and the hour files about 0.12 GB a day.
That is about 0.63 GB a day at rest, against the budget of 1.5 GB.

So compression is needed. Without it the sealed minutes alone come to the size of the open-minute
writes, 1.5 to 2.8 GB a day. zstd is the compressor: it is battle-tested, it reached the measured
figures above, and today's recording already depends on it through Polars. A dependency case for
the `zstd` crate goes into recording-research.md, Crates from outside the workspace, before the
dependency is added. The measurements of the recording process measure it.

**Writes a day** at 1,000 processes, compressed open-minute records included, come to the records
(about a third of their uncompressed size, to be measured) plus the sealed files: about 0.5 to
1.0 GB plus 0.63 GB.

## Every read checks its bytes and bounds

A decoder trusts nothing it reads from a file. It reads with `pread` into buffers the
reader owns, never through `mmap`, so a file truncated or failing under the reader returns an error
instead of raising SIGBUS. Every arithmetic step on a value from a file is a checked operation.

It checks, before it uses them:
- the magic, a format version it knows, and the header's length against the prefix, the file's
  size and the header bound (1 MiB);
- the header's CRC32C, then each column's CRC32C before decompressing it;
- the wall minute or hour in the header against the file's name;
- the record count against 60, and the seconds-held mask against the count and the offsets;
- every column's offset and length against the header's end and the file's size, with no two
  columns overlapping;
- every decompressed length against the value count times the widest value of its encoding and
  against the column bound, decompressing into a buffer of exactly that length, so zstd stops at
  the bound and a frame that would give more is refused;
- every varint against its 10-byte limit and its type's range, and every column against its value
  count, consuming exactly its decompressed bytes;
- every index against its table: process, program, coalition, interface, disk, state, App, process
  group and run;
- every name against 4,095 bytes, the program path bound of `collector/src/ring/identity.rs`;
- every kept second against the span (0 to 59 in a minute, 0 to 3,599 in an hour) and against the
  seconds held, and every tick number against the run's records in the minute;
- every float in a summary against NaN and infinity.

A failed check makes that column, or that file where the header fails, a gap. The chart draws a
gap, and a hold of a second in it shows the gap. A decoder never panics on a file's bytes, since an
assertion on another program's output turns a damaged file into a crash (coding-style.md,
Assertions).

A property test in the check feeds every decoder random bytes, every truncation of a valid file,
single-bit flips, and mutated counts, offsets, lengths, indices and kept seconds of valid files,
from a fixed seed, and requires an error or a valid value, never a panic.

## Sealing, recovery and retention

**A seal**:
1. write the sealed file under a temporary name in `open/`;
2. `fcntl(F_FULLFSYNC)` on it;
3. rename it into its day directory;
4. `fsync` the day directory;
5. delete the open-minute file, then `fsync` `open/`.

*Measured* on this Mac on 2026-12-01: `F_FULLFSYNC` took 3 to 4 ms of wall time, so a seal once
a minute costs no tick.

**A start**, after it takes the lock:
1. deletes each temporary file in `open/`, since no seal finished it;
2. for each open-minute file, keeps the sealed file and deletes the open one where both exist, and
   otherwise seals the open file up to its last whole record;
3. writes the hour file of each hour a sealed minute was recovered into.

A minute that recovery finds empty, with no whole second, is deleted, since an empty window is not
saved (glossary, Sealed minute).

**Retention.** Every file's name gives its newest second's bound: a minute's last second, or an
hour's. At each seal the process deletes each minute and hour file whose last second is older than
the retention period, and each day directory left empty. It reads no file to decide. It deletes at
most 4,096 files a seal, so each step stays bounded, and a retention shortened from 30 days to 1
clears in about ten minutes.

**A full disk** ends no process. A write that fails with `ENOSPC` stops appending, the
seconds until the next append are a gap, and the process reports that the recording is paused. It
checks the free space each minute and resumes on its own.

## What the recording process allocates at startup

The `collector` binary allocates only at startup (coding-style.md, Memory). Every buffer below is
sized there from the bounds the collector already reads: `kern.maxproc` processes (12,000 on this
Mac), 16,384 events a tick, a coalition for each process and each event, the logical CPUs, 64
frequency states, 10 fans, 16 disks and 65,536 programs a run. The address space is reserved for the
bound, and only the pages a minute uses are touched, so the memory footprint follows the processes
actually running.

| Buffer | Bound | Touched at 1,000 processes |
|---|---|---|
| Two ticks' process readings, for the changes | 8.5 MB | 0.3 MB |
| One record, before and after compression | 8.6 MB each | 20 KB each |
| The open minute's identity index and tables | 32 MB | 32 KB |
| The seal's staging of one reading | 13.6 MB | 0.5 MB |
| The seal's read buffer for the open file | 1 MiB | 1 MiB |
| The sums of one ten-second span | 42 MB | 0.25 MB |
| zstd's contexts at levels 1 and 3, and for decompression | measured at startup | the same |

The bounds come from:
- the two ticks' readings: 2 × 28,384 processes (12,000 live and 16,384 events) × about 150 bytes;
- the record: 28,384 processes × 182 bytes, 28,384 coalitions × 101 bytes and 16,384 events × 32
  bytes;
- the identity index: 12,000 + 60 × 16,384 processes a minute × 32 bytes;
- the staging: 60 seconds × 28,384 processes × 8 bytes;
- the sums: Apps and process groups, 65,536 each, × 10 measures × 32 bytes.

The seal streams: it reads the open file back through the 1 MiB buffer once to count each process's
seconds, then once for each reading, filling the staging in process order and compressing it into
the temporary file through zstd's output buffer. It holds one reading's values at a time, never the
minute. Reading the file back costs about 18 passes over about 1 MB from the page cache a minute.

zstd's contexts allocate their working space on their first use, so the process compresses an input
of the bound once at startup with each. The collector's allocation counter
(`collector/src/allocator_count.rs`) then proves in a test that a tick, a seal and an hour's build
allocate nothing.

## The crate

A new workspace crate, `recording_files`, holds the format: the record and file layouts, the
encoders the collector calls, the decoders every reader calls, the summary series and their
functions, the App grouping and the merge, and CRC32C. Both the collector and the desktop link it.

- It depends on `model`, for the App rule and `AppKey`, and on `zstd`, once its case is recorded.
- CRC32C moves into it from `persistence/src/engine/file_crc.rs`, which computes it with the
  aarch64 CRC instructions and needs no crate. The persistence crate goes at the switch.
- Its encoders follow the collector's allocation rule, since the collector calls them. Its decoders
  may allocate, within the bounds above.
- It does no I/O of its own beyond `pread`, `write`, `rename` and `fsync` on paths its caller
  gives, so the collector decides when to seal and the desktop decides what to read.

The name avoids `recording`, which today names the collector's module for its registry and
recorder control, `collector/src/recording`, until the switch deletes that module.

## Open questions

1. **Whether each second's record is compressed.** The computed writes reach the 4 GiB budget at
   2,163 processes under a heavy build. Recommendation: compress with zstd level 1 from the start,
   as above, and drop it only if an hour of a heavy build shows the uncompressed record within the
   budget at that count.
2. **The App and process group tables of an hour across many runs.** One run's program dictionary
   holds at most 65,536 programs, and an hour of many runs could name more Apps. Recommendation:
   bound the hour's tables at 65,536 rows each, and where a merge would pass the bound, keep the
   Apps with the highest CPU and count the rest in the header, so the page can say that some Apps
   were left out of that hour.
3. **How the deadlines sit in the wall second.** Two ticks of one run in one wall second force a
   new part. Ticks scheduled at the middle of each wall second would make that rare. Recommendation:
   leave the schedule as it is, since a part is cheap and the case is rare, and count new parts in
   the measurements.
4. **The list of summary series.** It ties the format to what the pages draw. Recommendation: keep
   it in `recording_files` beside the functions that compute each series, and change the format
   version when a chart adds a quantity, since earlier recordings need not be read (owner,
   2026-11-02).
5. **A 30-day chart from a cold disk.** It reads 720 hour files, about 1,440 reads of a few
   kilobytes each. Recommendation: measure it on generated files, and where it passes 500 ms, add
   a day file of hour summaries.
