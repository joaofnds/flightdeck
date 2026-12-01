# The recording's files

This is the format the recording process will write, and every reader will decode, once the
recording moves to plain files. That move takes away the persister, the shared-memory ring and the
Store. The recording process is the `collector` binary. It appends each second to the open minute's
file, turns each minute into a minute file, and builds an hour file for each ended hour. The app
and File > Open Recording read the same files. Until the switch, the app records as
[collector.md](collector.md) describes, and nothing reads these files.

Each choice gives its reason. A figure marked *measured* says where and when it was measured. A
figure marked *computed* is arithmetic from the fields the collector reads today, and the
measurements of the recording process replace it.

## Terms

- **Minute file:** one run's part of one wall minute, sealed and immutable. Today's glossary
  calls the saved unit a sealed minute, "a window of 60 elapsed seconds of a collector run". A
  minute file is a different unit, so the glossary entry changes at the switch, when today's
  recording goes.
- **Hour file:** the summaries of one ended wall hour, across every run that read it.
- **Open file:** the file the process appends the current minute's seconds to.
- **Run:** one start of the recording process, named by 128 random bits, as today's runs are.
- **Part:** the number of a run's file for one wall minute, from 0.
- **Retained stamp:** a file's place on the retention clock, under Retention.

## Where the files live

```
~/Library/Application Support/Flightdeck/recording/          mode 700
    lock                                                      mode 600, held with flock
    clock                                                     mode 600, the retention clock
    open/                                                     mode 700
        13-05Z-<run>-0.open                                   the open file of 13:05
        .13-04Z-<run>-0-<stamp>.minute.tmp                    a seal under way
    2026-12-01/                                               mode 700, one directory a UTC day
        13-04Z-<run>-0-<stamp>.minute                         a minute file, mode 600
        12Z-<stamp>.hour                                      an hour file, mode 600
```

- **Names use UTC wall time.** A minute named in local time can occur twice at a daylight saving
  change. The wall time in a name places a file on charts and in directories, and never decides
  its age.
- **One directory a UTC day.** A range lists only the days it covers. At the ten-year retention
  the settings allow, a single directory would hold 5.3 million files.
- **`<run>`** is 32 lowercase hexadecimal digits. **`<stamp>`** is the retained stamp in whole
  seconds, in decimal. The open file's name has no stamp, since it is not final.
- **Open and temporary files live in `open/`.** A start then finds a crash's leftovers by listing
  one directory. A rename from `open/` into a day directory stays on one volume, so it is atomic.
- **Modes.** Directories are made with mode 700 and files with mode 600, with
  `O_CREAT | O_EXCL | O_NOFOLLOW`. At start the process checks that the recording directory is a
  directory the user owns, with mode 700. Anything else stops it with the reason "the data
  directory is refused", and it changes and deletes nothing it found.
- **The lock.** The process opens `lock` and takes `flock(LOCK_EX | LOCK_NB)` before it touches
  anything else. A refusal stops it with the reason "another recording process holds the lock".
  The kernel drops the lock when the process exits, by a crash too, so the file is never deleted
  and never read.

## What one second holds

Each tick reads what today's collector reads, with its readers unchanged. One second's record
holds:

- **The tick:** its tick number in the run, which counts missed ticks too, so a gap in the numbers
  is a missed tick; its wall, continuous and awake clocks; **its elapsed continuous nanoseconds
  since the previous tick of its run**, absent for a run's first tick and after a missed tick; and
  which sources it read (IOReport, SMC, the battery every 60 s, the disks, the system readings).
- **The whole Mac:** each CPU's clock ticks in each state, each core's and the GPU's time in each
  frequency state, the memory readings, each network interface's counters, each physical disk's
  counters, power, the GPU's energy and memory, temperatures, fans, battery, load averages, open
  files and thermal pressure.
- **Each process the tick read, live or exited during the tick:**
  - its index in the file's process table;
  - **its usage state:** read, refused, gone, or the reason the rule withheld its change (another
    creation under the pid, no baseline, a counter that went back, an overflow, an exit whose
    final usage is not known);
  - **its App attribution, stored apart:** none, or the reason no App takes its change, such as an
    exec. Across an exec `derive_process` (`model/src/apps.rs`) keeps the process's own change
    known and withholds only its App's share, so one state could not carry both;
  - its readings: CPU time (user and system), energy, instructions, super-core instructions,
    cycles, idle and interrupt wakeups, page-ins, disk bytes read and written, faults, context
    switches, Mach and Unix system calls, resident memory, memory footprint and threads.
- **Each resource coalition the tick read:** its index in the file's coalition table and its
  totals.
- **The tick's events:** each fork, exec and exit, with its number in the run, kind, process,
  coalition and how it was noticed, and the events the tracker dropped, by kind.
- **The counts** of processes refused and gone.

**Counters are stored as their change since the previous tick of the same run**, so a reading
needs no tick before it in another file. The collector derives each change with the App rule of
`model/src/apps.rs`, extended to every counter, so the rules that withhold a change live in one
place. Today that rule runs in the persister and the viewer. A withheld change is stored as its
reason, never as a zero. The first tick of a run has no elapsed time and every counter is "no
baseline". Its gauges are stored as read.

**Reading one second.** In a minute file a hold decodes the columns of that one file that its page
shows. In the open file, gauges are stored as changes within the file, so a hold replays the file
up to its record. Neither reads another file.

**Never stored:** a made-up value. A failed source leaves its readings absent for that second, and
an absent reading is a gap on the chart.

### Identity, written once a file

A process's identity (pid, the kernel's unique id, pid version and program) is written once in
each file, the first time a record names the process. Each second names it by its index in the
file's table. The same holds for programs (executable name and the path of the outermost `.app`
bundle), coalitions, network interfaces, physical disks and frequency states. The machine's facts
(model, chip, architecture, core counts, memory size, the names of its core clusters and the boot's
wall time) are written once, in the header. An exec changes the pid version, so the process after
an exec is a new entry.

### Two ticks in one wall second

Today's viewer keeps both: "Two ticks can fall in one wall second, so only a later wall second is a
set back" (`viewer/src/store/cohorts.rs`, `viewer/src/store/block.rs`). The files follow the same
rule. A file may hold two records of one wall second, kept in tick order, and the tick number tells
them apart. A run opens a new part only when the wall clock goes back to an earlier wall second
than its last record's. A file holds at most 120 records, twice a minute's ticks, and a run that
reaches it opens a new part.

A reading is named by its wall second, run, part and tick number, and every tie in this document
is broken in that order: earliest wall second, then the run whose 128 bits sort first, then the
lowest part, then the lowest tick number.

## The open file

The process appends each second to `open/<minute>-<run>-<part>.open` as one record:

```
length       u32 little-endian, the bytes after these 8
crc32c       u32 little-endian, of the bytes after it
kind         u8
raw_length   u32 little-endian, the payload's decompressed length
payload      zstd frame (kinds 1 to 8) of raw_length bytes
```

| Kind | Record |
|---|---|
| 1 | Header: magic `FDOPEN01`, version, run, part, minute, boot, retention offset, machine facts |
| 2 | Program |
| 3 | Process |
| 4 | Coalition |
| 5 | Network interface |
| 6 | Physical disk |
| 7 | Frequency state |
| 8 | Second |

- The header is the first record. An identity record comes before the second that first names
  it, so every index a second uses is already in the file.
- **Integers are LEB128 varints**, signed ones zigzagged. An idle process's changes are zero, and
  fixed 8-byte fields would make most of the record zeros.
- **A process whose changes are all zero and whose gauges did not move** is its index and one state
  byte. *Measured* with `ps -A` twice a second apart on 2026-12-01: 23 of 979 processes changed
  their CPU time at `ps`'s 10 ms resolution, and 18 their resident memory. `top -l 2 -s 1` the same
  day showed 54 of 994 with idle wakeups and 43 of 994 with CPU in one second. The sizes below
  assume a quarter of processes change at rest, which these counts suggest is high.
- **Gauges** (resident memory, footprint, threads) are stored as their change since the same
  process's previous record in the file, and as read where the file first names the process.
- **The payload is compressed** with zstd at level 1, streamed in 256 KiB pieces. The process
  writes a zeroed length and CRC first, appends the compressed pieces as they come, and then
  writes the length and CRC in place. A record whose length and CRC are not yet written reads as
  torn. The computed uncompressed writes below reach the 4 GiB budget at 2,163 processes under a
  heavy build, the most processes recording-research.md saw in a week. Level 1 takes well under a
  millisecond for a second's record, by inference from its speed of hundreds of megabytes a
  second, not measured here.
- **Recovery** reads record by record and stops at the first that fails: a length past the file's
  end or past 17 MiB, a CRC that differs, a `raw_length` over 16 MiB, a payload that does not
  decompress to exactly `raw_length` bytes, or one that does not decode. Everything before it is
  whole.

### When a write fails

- **A short write or a failed write** (`ENOSPC`, `EIO`) leaves a torn record. The process
  truncates the open file back to the end of its last whole record, with `ftruncate`, before it
  appends again, so nothing after the tear is lost to recovery. That second is a gap.
- **A full disk** ends no process. It stops appending, and its seconds are a gap. The process
  reports that the recording is paused, checks the free space each minute, and resumes on its own.

## The minute file

```
prefix      64 bytes: magic FDMINUT1, format version, header length, header CRC32C
header      run, part, wall minute, boot, retained stamp, machine facts, record count,
            and the column directory
columns     each a zstd frame, or raw bytes where it is under 64 bytes
```

Each entry of the column directory is 32 bytes: the column's id (what it holds and for which
instance, such as CPU 7's user ticks), encoding, value count, offset, stored length, decompressed
length, and the CRC32C of its stored bytes. Entries are sorted by id, and ids put the columns one
chart reads next to each other, so a reader merges them into one read.

**The columns:**
- The records: each record's offset in the minute (0 to 59, never decreasing), tick number,
  clocks, elapsed time and sources read.
- One column per whole-Mac reading and instance, such as CPU 7's user ticks. A core's frequency
  states are one column for the core. *Computed:* about 400 columns on this Mac's 18 CPUs and 34
  interfaces, a directory of about 13 KB.
- The identity tables, each a column with its own CRC: processes, programs, coalitions,
  interfaces, disks, frequency states, and the App and process group tables.
- Per process: an occurrence column, which gives each process's count of records, and one column
  per reading with each process's values for the minute together, sorted by process and then by
  record. *Measured* in recording-research.md, Compression: data sorted by process first
  compressed 1.9 to 7.8 times better than data sorted by time first.
- The same for coalitions, and the minute's events.
- The six ten-second summaries, under Summaries.

**Reading one series** is one read of the first 16 KiB, which holds the prefix and a directory of
this size, a second read only where the header is longer, then one read of the column, checked
against its CRC32C before it is decompressed. A chart of an App over its newest sixteen minutes
reads, from each minute file, the program and process tables, the occurrence column and the one
reading's column, and sums each second by App.

**Readers group processes into Apps.** The file stores no per-second App totals. One function in
the format's crate groups a minute's process column, for the seal's summaries and for every reader,
so the knowledge lives once.

**Encodings.** Integers are varints. A float reading (watts, degrees, fan speed, load average) is
stored as its IEEE bits. A reading that can be absent has a presence bitmap ahead of its values.
Columns are zstd frames at level 3, except one under 64 bytes, which is stored raw.

## The hour file

```
prefix      64 bytes: magic FDHOURF1, format version, header length, header CRC32C
header      wall hour, retained stamp, record count of each span, the column directory
columns     as in a minute file
```

An hour file holds an ended wall hour's 360 ten-second and 60 minute summaries for the whole Mac,
its Apps and its process groups, across every run that read the hour. Its run table and its App and
process group tables are columns with their own CRC, like every other. The run of a kept reading is
an index into its run table. An App summary column holds one measure of one minute's six spans, so
a column stays small to build, and a reader of a measure reads the hour's 60 columns of it, which
lie next to each other, in one read.

**Which hours get a file.** An hour file exists only for an ended hour, one whose wall hour is
before the current one and that holds no open file.
- At start, and at every seal, the process finds ended hours, within the retention period, that
  have minute files and no hour file, and writes them, at most one a seal. The start finds them by
  listing day directories newest first, and stops at the first directory where every hour that has
  minute files has its hour file. It keeps them in a list of at most 1,024 hours, and each seal
  adds the hour that has just ended. A start after a long stop with more pending hours than the
  list holds takes the newest, and readers read the rest from their minute files.
- A minute file of an ended hour that is sealed after that hour's file exists, such as a minute
  recovered after a crash, deletes the hour file and writes it again from all of the hour's minute
  files, once, in that seal.
- No hour file is written for the current hour. When the wall clock goes back into an hour that
  has a file, the first minute sealed there deletes it, and it is written again once that hour has
  ended.
- A rebuilt hour file has a new retained stamp, so a new name. The new file is renamed in before
  the old is deleted, and a start that finds two files of one hour keeps the one with the larger
  stamp.

**The tables' rows are capped.** An hour keeps at most 4,096 Apps and 4,096 process groups. Where
the hour names more, it keeps the union of the top 1,024 of each by each ranked measure: CPU by
mean, memory by highest, power by mean and disk by mean. It records how many it left out, so a page
can say so. An App among the top by its highest memory is never left out for low CPU.

## Summaries

A summary is written once, when its file is sealed. It covers a wall ten seconds or a wall minute.

**A summary is of the reading a chart draws.** A gauge is its value. A counter is its rate, its
change over the record's elapsed time. A quantity made of several counters, such as a CPU's busy
share from its four tick counts, is its own summary series. The format's crate lists every summary
series beside the one function that computes it from a record.

**Integers until a read.** A summary keeps integers in each counter's own unit: a change and an
elapsed time in nanoseconds, or a numerator and denominator such as busy ticks and all ticks. Two
rates compare exactly by cross-multiplying in 128 bits. Sums of integers merge to the same value in
any order, across runs and up into an hour. A float reading (watts, degrees) is kept as the bits
it was read with. A reader makes the f64 it draws, so a summary's highest and a hold of the reading
it kept give the same value.

**For each whole-Mac series, including each CPU and each core:**
- the first reading, the earliest by the tie-break order above;
- the highest reading, the earliest by that order where two are equal;
- the name of the highest reading: its wall second's offset in the span, its run, part and tick
  number.

**For each App and each process group, and each measure** (CPU, power, disk read, disk written,
disk read and written, idle wakeups, page-ins, resident memory, memory footprint, threads):
- **A counter measure** keeps the sum of the App's changes and the sum of the elapsed times of the
  records with an interval for that App: records that have an elapsed time, where the App has no
  process (it adds zero change) or has a member whose change is known. A record with no interval,
  such as a run's first tick or the tick after a missed tick, counts in neither sum, and so does a
  record where every member's change is withheld. The mean is the change sum over the elapsed sum.
- **A gauge measure** keeps the sum of the App's values and the count of records where it was read:
  every record held, where an App with no process adds zero, and none where every member's reading
  is missing. The mean is the sum over the count.
- the highest per-record value, as a change and an elapsed time or as a value, and its name, by the
  same tie-break.
- the count of members whose change was not known, so a page can say a value is partial.

**Across runs.** A minute file holds its own run's part, an hour file merges every part of the
hour, and a reader of the current hour merges the minute files of one wall minute with the same
merge. The highest is the highest of every run, and its name gives run, part and tick number, so a
hold reaches the exact reading, as the glossary's Peak requires.

**Keys across files.** An App is keyed by its bundle's path, or by its executable's name outside a
bundle (`AppKey`, `model/src/programs.rs`). A process group is keyed by its App's key and its
executable's name. A merge matches rows by those bytes, so one App keeps one key across runs,
minutes and boots.

**Adding a series changes no version.** A new summary series or reading, such as each process's
network bytes, gets a new column id, and a file without the column reads as a gap for it. A format
version changes only when an existing column changes meaning. It costs every earlier file, which
readers then refuse as a gap, until those files age out of the retention period, since earlier
recordings need not be read (owner, 2026-11-02).

## Which file a reader takes

- A minute file replaces the open file of the same minute, run and part. Between a seal's rename
  and its deletion of the open file both exist, and the reader counts the minute file only.
- The current hour, and any ended hour that has no hour file yet, are read from minute files.
- For a range that reads summaries, an hour file replaces its hour's minute files.
- The seconds of the newest sixteen minutes are read from minute files and the open file.
- A file whose retained stamp is past the retention period is never read, though retention may not
  have deleted it yet.

## Sizes

*Measured* on 2026-12-01 over the newest 120 sealed windows of today's recording, at 977
processes: 490,473 bytes a minute, 0.71 GB a day. Processes take 292,760 bytes a minute,
coalitions 101,044, core states 42,867, ticks 23,947, CPUs 10,927, memory 8,979, interfaces 6,281,
GPU states 2,204 and fans 1,464. Events add 47 KB a minute, 0.068 GB a day. Those windows are
Parquet with zstd at level 3 over one minute, which recording-research.md measured at 0.24 bytes
a value for all 18 process columns, against 0.19 for five minutes and 0.49 for ten seconds.

The minute files hold the same readings at the same window, so the estimate takes today's bytes
for them. Counters stored as changes compressed to 0.218 bytes a value in recording-research.md
against 0.316 without, so the readings may come out smaller, which the measurements settle.

*Computed* at 977 processes:

| Part | A day at rest |
|---|---|
| Readings and events, as today's windows | 0.78 GB |
| Identity tables, about 1,000 processes and 400 programs a file | 0.02 GB |
| Ten-second summaries in the minute files | 0.12 GB |
| Hour files | 0.14 GB |
| Total | 1.06 GB |

The summaries assume about 300 Apps and 450 process groups, ten measures each, with about 50 Apps
active. An active App's row is about 14 bytes compressed and an idle one's about 1.

**A heavy build** is not measured. As an upper bound, if every process changed every second, its
uncompressed process record would be about 28 KB a second, and compressing it only 1.5 times would
make the process columns alone 1.6 GB a day. So the 1.5 GB budget holds at rest with about a third
to spare, and a day of heavy builds at that bound passes it. The measurements of the recording
process record an hour of a heavy build to settle it. None of the decision's listed levers shrinks
the files: a day file, reading costly sources less often, and appending every few seconds each
answer another target. The lever inside the format is a longer sealed span, since five-minute
windows measured 0.19 bytes a value against 0.24, about a fifth smaller. It would change the
minute file, so it is the owner's decision if the measurement calls for it.

**Writes a day.** A second's uncompressed record is about 17.5 KB at rest and 33 KB under a heavy
build (*computed*: about 46 bytes for a process that changed, 2 for one that did not, and 4.5 KB
for coalitions and the whole Mac). That is 1.5 to 2.8 GB a day uncompressed. Compressed at an
assumed three times, it is 0.5 to 0.95 GB, plus the 1.06 GB of files sealed at rest, about 1.6 to
2.9 GB a day against the 4 GiB budget. *Measured* on 2026-12-01 over 120 s of this Mac's samples:
fixed-width records of 1,000 processes came to 47 KiB a second, 3.9 GiB a day, so fixed widths
alone would miss the budget.

## Every read checks its bytes and bounds

A decoder trusts nothing it reads from a file. It opens each file with
`O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC`, refuses it unless `fstat` gives a regular file,
and reads with `pread` into buffers it owns, never through `mmap`, so a FIFO cannot hang it and a
file truncated or failing under it gives an error instead of SIGBUS. A day directory is opened the
same way with `O_DIRECTORY`. Every arithmetic step on a value from a file is checked.

**The bounds, each a constant of the format:**

| Value | Bound |
|---|---|
| An open file's record, stored | 17 MiB |
| A record's `raw_length` | 16 MiB |
| A header | 1 MiB |
| Columns in a directory | 30,000 |
| A column's stored or decompressed bytes | 32 MiB |
| A column's value count | 2,097,152 |
| Records in a file | 120 |
| Processes, and process-records, in a minute file | 262,144 |
| Coalitions in a minute file | 262,144 |
| Programs in a minute file | 16,384, and 4 MiB of names |
| Apps and process groups in a minute file | 16,384 each |
| Apps and process groups in an hour file | 4,096 each |
| Runs in an hour file | 1,024 |
| CPUs and cores | 1,024 |
| Frequency states of a core or the GPU | 64 |
| Network interfaces | 1,024 |
| Physical disks | 16 |
| Fans | 10 |
| A name or a path | 4,095 bytes, the program path bound of `collector/src/ring/identity.rs` |
| A varint | 10 bytes, within its type's range |

**The checks, before any value is used:**
- the magic, a format version it knows, and the header's length against the prefix, the file's
  size and its bound;
- the header's CRC32C, then each column's CRC32C before it is decompressed;
- the wall minute or hour and the stamp in the header against the file's name;
- every column's offset and length against the header's end and the file's size, with no two
  columns overlapping;
- every decompressed length against its bound and against the value count times the widest value of
  its encoding;
- **decompression in one shot**, with `ZSTD_decompressDCtx` into a buffer of exactly the stated
  length, after `ZSTD_getFrameContentSize` gives that same length. It never streams, so the frame's
  window can claim no memory beyond the buffer, and a frame that would give more is refused;
- every column consumed exactly: its varints end at its decompressed length, and its value count is
  what it holds;
- **the columns against each other:** the occurrence column's total against every per-process
  column's value count, each process's occurrences against the record count, a presence bitmap's
  population against its column's values, and every per-record column's count against the record
  count;
- every index against its table: process, program, coalition, interface, disk, state, App, process
  group and run;
- record offsets never decreasing and under 60, and tick numbers increasing within a run;
- every kept reading's name against its span (0 to 59 in a minute, 0 to 3,599 in an hour), the
  file's records and its run table;
- every float in a summary against NaN and infinity.

A failed check makes that column, or the whole file where the header fails, a gap. The chart draws
a gap, and a hold of a second in it shows the gap. A decoder never panics on a file's bytes, since
an assertion on another program's output turns a damaged file into a crash (coding-style.md,
Assertions).

A property test in the check feeds every decoder random bytes, every truncation of a valid file,
single-bit flips, and mutated counts, offsets, lengths, indices and kept readings of valid files,
from a fixed seed, and requires an error or a valid value, never a panic.

## Sealing

**A seal** turns an open file into a minute file:
1. write the minute file under a temporary name in `open/`;
2. `fcntl(F_FULLFSYNC)` on it;
3. rename it into its day directory, first making the day directory and syncing the recording
   directory where the day is new;
4. sync the day directory: `F_FULLFSYNC` on its descriptor where the file system takes it, and
   `fsync` where it refuses, which is reported;
5. only then delete the open file, and sync `open/`.

**When a seal step fails:** a failed write of the temporary file, a failed `F_FULLFSYNC` or a failed
rename keeps the open file, deletes the temporary file, reports the failure, and leaves the seal
for the next minute. The open file is deleted only after the minute file and its directory are
synced.

**Which thread seals.** A seal thread, apart from the acquisition thread, so a seal never delays a
tick. Once a minute it seals each open file that the acquisition thread has left, oldest first,
then writes at most one pending hour file, then runs retention. The acquisition thread only
appends.

**What a seal costs**, *computed*, for measurement: the seal reads the open file back through a
1 MiB buffer, once to count each process's records and once for each of 18 process readings, 10
coalition readings and the events, about 30 passes, with one more pass filling every whole-Mac
column, since those are a record's few hundred values. At about 1 MB a minute from the page cache,
decompressing and decoding takes about 3 ms a pass, about 100 ms a minute. Compressing about 1.5 MB
at level 3 adds about 5 ms, and `F_FULLFSYNC` 3 to 4 ms (*measured* on 2026-12-01). An hour file
reads one column of each minute file at a time, about 50 ms an hour. Together that is about 0.2% of
a core, which the measurements check against the budget of 5% with acquisition.

## Recovery

A start, after it takes the lock:
1. deletes each temporary file in `open/`, since no seal finished it;
2. for each open file, keeps the minute file and deletes the open file where both exist, and
   otherwise seals the open file up to its last whole record. An open file with no whole second is
   deleted, since an empty minute is not saved;
3. writes the hour files of ended hours, as under The hour file, which covers an hour whose last
   seal came before a quit or a crash;
4. keeps, where it finds two hour files of one hour, the one with the larger stamp.

## Retention

Retention never compares a file's wall time with the wall clock. It follows today's rule
(`persistence/src/retention.rs`): a retention clock counts elapsed time, so a wall clock that steps
or freezes changes no reading's age.

- **The clock.** Within a boot it follows the continuous clock, which counts sleep. Across a
  reboot only the wall clock can say how long the Mac was away, and a wall clock that went back
  counts as no time. The process saves the clock to `clock` at each seal: its value, and the boot,
  continuous and wall clocks it was read at. Losing that write loses nothing, since the next read
  advances the older value to the same place. A clock file that is gone or does not read starts at
  the wall clock and no lower than the largest stamp in the newest day directory's names, so a
  lost clock cannot make a file look young.
- **The stamp.** Each file's name carries its newest record's place on the clock, in seconds. A run
  records its retention offset in its open file's header: the clock's value less the continuous
  clock, as the run starts. A record's place is that offset plus its continuous clock. A recovery
  in the same boot uses the offset. A recovery in another boot can only count the open file's
  newest record as taken now, as today's rule does, so a minute recovered after a reboot outlives
  the period by the time the Mac was off at most. An hour file's stamp is the largest of its
  minutes' stamps.
- **Deleting.** At each seal the process deletes each minute and hour file whose stamp is older than
  the retention period, reading no file to decide, and each day directory left empty. It lists day
  directories oldest name first and stops at the first that keeps a file, or after 4,096
  deletions, so each seal stays bounded. A wall clock that went back can leave a younger file in an
  older day directory. Stopping there only keeps files longer, which errs on the side of the user's
  readings.
- **How long a shortened period takes.** Cutting ten years to one day leaves about 5.36 million
  files, about 21.8 hours of seals at 4,096 each. Readers stop reading expired files at once, by
  their stamp, so the user sees the shorter period immediately. Only the disk space comes back
  over those hours.
- **An hour outlives its minutes** by up to 59 minutes, since its stamp is its newest minute's. A
  hold of an hour summary's highest whose minute has expired shows the summary's value and a gap
  for the second's other readings.

## What the recording process allocates

The `collector` binary allocates only at startup (coding-style.md, Memory). Every buffer is sized
there, and is reused, never freed and allocated again. The bounds come from the system's limits:
12,000 processes on this Mac (`kern.maxproc`), 16,384 events a tick, a coalition for each process
and event, and the format's bounds above.

**Keeping touched pages from growing.** A buffer reused every tick stays touched, which the table
counts. The open file's tables are cleared at each seal, and after each seal and each hour build
the seal thread marks its buffers `madvise(MADV_FREE_REUSABLE)`, and `MADV_FREE_REUSE` before it
uses them again, so a spike's pages leave the memory footprint instead of staying as its high-water
mark. Day seven's footprint then follows the processes running, as day one's does.

| Buffer | Worst case touched |
|---|---|
| Two ticks' process readings, for the changes | 8.5 MB |
| A record's pieces in flight | 0.5 MB |
| The open file's identity index | 8.4 MB |
| The open file's program table | 4.5 MB |
| The seal and the hour build, which run one after the other and share one region | 22.4 MB |
| The seal's read buffer | 1.0 MB |
| zstd's three static contexts | about 4.5 MB, *estimated* |
| Total | about 50 MB, 47.5 MiB |

Where each figure comes from:
- the process readings: 2 ticks × 28,384 processes (12,000 live and 16,384 events) × about 150
  bytes;
- a record's pieces: 256 KiB going into zstd and 256 KiB coming out;
- the identity index: 262,144 processes × 32 bytes;
- the program table: 16,384 entries and 4 MiB of names;
- the seal's share: the staging of one reading (262,144 × 8 bytes), its per-process offsets
  (262,144 × 4), one column's varints and its compressed bytes (2.6 MB each), and the sums of one
  measure's spans (16,384 Apps and 16,384 groups × 40 bytes), 9.7 MB in all;
- the hour build's share, which sets the region: the union of the hour's keys (65,536 keys, 8 MiB
  of names and a 1 MiB index), the four ranking values of each key (4 MiB), one minute file's App
  column decoded and stored (3.9 MB each) and the hour's output column (0.5 MB each), 22.4 MB in
  all;
- zstd: a streaming context at level 1, a context at level 3 and a decompression context, sized by
  zstd's estimates for their largest inputs, not yet measured.

The hour build never decodes all of an hour at once. It reads one column of one minute file at a
time and merges it into the hour's rows.

**The 64 MiB cap.** These buffers come to about 47.5 MiB at their worst. The acquisition's own
buffers come on top: the pid listing, the tracker, the readers and the program dictionary of the
run, whose arena today is 64 MiB (`collector/src/ring/mod.rs`, `DictionaryCapacity`) though few
of its pages are touched. *Measured* on 2026-12-01 with `footprint`, today's collector takes 60 MB,
46 MB of it untagged, which by inference is mostly the shared-memory ring's pages that this format
removes. So the cap holds only if the acquisition, without the ring, stays under about 16.5 MiB
at its worst, and that is not measured. The bound that breaks it, if any, is the run's program
dictionary: its arena is sized for 65,536 programs of the longest path, and a long run that names
many paths, such as test binaries with hashed names, touches up to its 64 MiB. The measurements
take the acquisition's footprint first, and where the dictionary breaks the cap, it is cleared with
each minute, as the open file's program table is.

**zstd's contexts are static.** A context zstd makes itself frees and allocates its working space
again when an input needs more, and after 128 calls with three times what they need (zstd 1.5.7,
`zstd_compress.c` and `zstd_cwksp.h`), so warming it at startup would not stop it allocating. The
process instead sizes each context at startup with `ZSTD_estimateCStreamSize_usingCParams`,
`ZSTD_estimateCCtxSize_usingCParams` and `ZSTD_estimateDCtxSize`, for its level and its largest
input, and makes it over that buffer with `ZSTD_initStaticCStream`, `ZSTD_initStaticCCtx` and
`ZSTD_initStaticDCtx`. A static context never allocates, and an input it cannot hold fails the call,
which the seal reports. These calls exist only in `zstd-sys` with its `experimental` feature, so the
dependency case names `zstd-sys` with that feature. The collector's allocation counter
(`collector/src/allocator_count.rs`) proves in a test that a tick, a seal and an hour's build
allocate nothing.

## Reading costs

*Estimated*, cold, for measurement:
- **A day's chart** reads 24 hour files, up to 59 minute files of the current hour and the newest
  sixteen minute files: about 100 files, each a 16 KiB first read, a second read for an hour file's
  longer directory, and one or two column reads, about 250 reads and 6 MB. At about 0.1 to 0.2 ms
  a cold read one at a time, that is 25 to 50 ms.
- **A 30-day chart** reads 720 hour files, about 2,000 reads and 40 MB, 200 to 400 ms by the same
  figure, inside the 500 ms target but near it. Where it passes, a day file of hour summaries
  takes it to about 30 files.

## The crate

A new workspace crate, `recording_files`, holds the format: the record and file layouts, the
encoders the collector calls, the decoders every reader calls, the summary series and their
functions, the App grouping and the merge, and CRC32C. The collector and the desktop both link it.

- It depends on `model`, for the App rule and `AppKey`, and on `zstd-sys` with its `experimental`
  feature, once that dependency case is in recording-research.md, Crates from outside the
  workspace.
- CRC32C moves into it from `persistence/src/engine/file_crc.rs`, which computes it with the
  aarch64 CRC instructions and needs no crate. The persistence crate goes at the switch.
- Its encoders keep the collector's allocation rule, since the collector calls them. Its decoders
  may allocate within the bounds above.
- It does no I/O beyond `open`, `pread`, `write`, `ftruncate`, `rename` and the syncs on paths its
  caller gives, so the collector decides when to seal and the desktop decides what to read.

The name avoids `recording`, which names the collector's module for today's registry and recorder
control, `collector/src/recording`, until the switch deletes that module.

## Open questions

1. **Whether each second's record is compressed.** The uncompressed writes reach the 4 GiB budget
   at 2,163 processes under a heavy build. Recommendation: compress from the start, and drop it
   only if an hour of a heavy build fits the budget without it at that count.
2. **The sealed size under a heavy build.** At its computed upper bound it passes 1.5 GB a day.
   Recommendation: measure an hour of a heavy build first, and bring the five-minute span to the
   owner only if that hour is on track past the budget.
3. **The program dictionary against the 64 MiB cap.** Recommendation: measure the acquisition's
   footprint without the ring first, and clear the dictionary each minute if it breaks the cap.
4. **A 30-day chart from a cold disk.** Recommendation: measure it on generated files, and add a
   day file of hour summaries where it passes 500 ms.
