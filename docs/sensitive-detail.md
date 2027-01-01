# What can I find out about last night's transfer?

**C6 policy approved 16 December 2026.** Keep open-file paths and network endpoints
off by default. Offer two independent choices for ongoing local recording.
The installed app offers both in Settings. The [C8 trials](#c8-controlled-privacy-checks)
cover controlled inputs. The [checks through the installed recorder](#still-to-check)
are open.

At 08:00 you want to understand a 02:00 network spike. The ordinary recording
puts device writes, interface traffic and process activity on the same timeline.
At a held second, the [process card](recording-research.md#c5-process-network-bytes)
shows sent and received bytes for reported sockets where available. Some web
traffic may be missing. To see the file a process had open
or the peer it was connected to, the corresponding choice had to be on at
02:00. Turning it on now cannot fill the gap. Even with both choices on, a file
and a connection observed together do not prove which bytes crossed that connection.

## What each choice permits

| Choice | What Flightdeck may keep | What the user can see |
| --- | --- | --- |
| Ordinary recording | Existing readings and identity, including executable name and outer App bundle path. Allow numeric counts, byte totals and coverage by process when available. | Process history, rates, missing intervals and reasons. No new document name, path, peer address or port. |
| File paths | For a verified process, the observed path, descriptor, file identity where known, observation time and validity evidence. Include local socket paths under this choice only. | Show “File hidden” until the user reveals the path in that process's detail. Hide every component, including the basename. |
| Network endpoints | For a verified process, local and remote numeric addresses and ports where present, transport, socket state, observation time and validity evidence. Include listeners and loopback. | Show “Endpoint hidden” until explicitly revealed in process detail. A listener alone supplies no remote address. |
| Always excluded from these sources | File contents, network payloads, URLs, DNS names or lookups, command arguments, environment variables, credentials and stable hashes of hidden values. | Leave these out of collection, storage and search. |

The existing [program identity](recording-format.md#identity-written-once-a-file)
can itself reveal a user or folder name. Explain that separately. The new choices
govern resources a program opens. An exact path can also contain sensitive text.
Explain this before consent, along with the local storage limit and deletion rules.

### What a socket lookup receives

The ordinary statistics query is separate from looking up descriptors. macOS
includes addresses and names in its counter messages. The collector skips
those fields and clears each message after parsing, including on error.
Numeric traffic counts do not enable either descriptor history.

**Approved 21 December 2026.** Keep the two choices independent. With both
off, skip socket inspection. With either on, macOS may briefly give Flightdeck
a local socket path or an internet address and port outside the user's choice.
Explain this before opt-in. The recorder may check the socket family to decide
which permission applies. It must skip decoding any unselected details and
clear the temporary record before inspecting another descriptor, even on a
failed read. Only the selected details may reach history or the process card.

## Consent and access

- Both choices default to off on installation or when introduced by an upgrade.
  Only the recording user can opt in. Show which sources are active. Consent continues
  across restarts only when the recorder can verify the same user, recording and
  grant. Missing or ambiguous settings mean off. Never backfill from a prior scan.
- Check the choice before asking for detail and again before committing or serving
  a result. Use only the recording user's own processes and ordinary access.
  Never request elevated access. If ownership, process lifetime or permission is
  uncertain, discard the detail. A refusal for one process leaves a gap for it.
  Loss of authorization for a whole source revokes that source.
- Turning a choice off stops acquisition, invalidates pending writes, holds,
  cached results and reveals, and triggers deletion for that choice alone.
  Re-enabling starts a fresh grant even in the same second. A result carries the
  grant that authorized its scan. Never relabel it with the current grant.
  Stopping the recorder halts new observations. Offer deletion without requiring
  capture to resume.
- Keep detail local and owner-only. Reveal only on demand for the selected process
  and hold. Conceal it on navigation, close or loss of access. Keep it out of
  summaries, ordinary recording copies, exports, automation, telemetry, diagnostics,
  filenames and error messages. Report only bounded counts and reason codes there.

## How far back can a hold reach?

Expire each observation at **12 hours or the user's retention period, whichever
is shorter**. Twelve hours covers the six-hour investigation with room
to look later that morning. Use elapsed recording time including sleep. A restart,
seal, repair or clock correction cannot renew an observation. If age or permission
cannot be established, withhold detail and resolve cleanup before accepting more.

At 08:00:00 with an unchanged clock offset, one-day retention and both choices on
since yesterday morning, the earliest eligible whole second is **20:00:01 yesterday**.
With one-hour retention it is 07:00:01 today. Show the **first actual usable
observation per source** and gaps.
Consent, permission, missed samples, capacity and a shorter prior setting can all
move that first observation forward. Never extend a snapshot across a gap, a reused
descriptor or an unverified process. Distinguish off, denied, missed, full and
expired from an observed empty list.

**Deletion is independent of ordinary summaries.** Keep detail separate from
[mixed files and read-only copies](recording-format.md#retention). At the cutoff,
on a retention cut or on revocation, immediately prevent reads and discard cached
copies. Persist the earliest allowed second for each grant before acknowledging
a cut. It can only advance. Apply it to reads and pending writes even after
lengthening retention or restarting while deletion is pending.

Remove every affected local copy, including indexes, temporary files, failed
seals and recovery inputs, within 60 seconds of the cutoff or revocation.
Downtime and sleep never reset this deadline. On resume, finish overdue cleanup
before accepting or showing detail. If a reboot leaves elapsed time uncertain,
as when the wall clock moved backwards, discard the affected detail.

If removal fails, keep the affected source closed, report pending deletion and
retry every minute while running. Never report success while copies remain. The
[4,096-file cleanup exception](implementation-plan.md#r3-cleanup-exception)
does not apply. This deadline covers Flightdeck-managed files. It cannot promise
erasure from external backups or while the Mac is off.

## Space and coverage

Reserve **at most 128 MiB for open files and 64 MiB for sockets**, 192 MiB combined.
Charge allocated storage including metadata, indexes, temporary and damaged copies before
admitting a write. Count pending deletion until space is actually released. Keep cleanup
possible at the cap. A row that cannot fit leaves an explicit gap. Drop it whole,
preserve earlier evidence and continue the other source and ordinary recording.
Resume with a fresh observation when space returns. Never interpret a missing
change as evidence that an earlier file or connection remained open.

These are ceilings inside the [overall budget](implementation-plan.md#measurement-contract),
with no guaranteed headroom. The [estimate for 1,000 processes](implementation-plan.md#r7-private-preflight)
of 1,582,078,790 bytes per day already exceeds the 1.5 GB target. Measure
allocated bytes, physical writes, CPU and omissions alone and together
[in the installed recorder](#still-to-check). Reduce coverage explicitly or revisit
the limits if they do not fit.

**Twelve hours fit in every load simulated.** On 1 January 2027 a simulated half day went through the
[minute archive](#c4-controlled-descriptor-history), one tick a second. Its file lists were made up
to match the ones a probe sized in memory on an M5 Pro on 21 December 2026, 848 processes with 8
files each whose rows pack to 67 KB a minute. That day 1 to 2 lists changed a second in ordinary
use, and 12 in the busiest minute, beside about 200 process starts a second. A full choice refuses
each new minute until an old one expires, so what it loses is the newest.

| Made-up lists | Room a minute | Room at twelve hours | Written a day |
| --- | ---: | ---: | ---: |
| Files, 2 lists changed a second | 68 KiB | 48 MiB | 115 MB |
| Files, 12 lists changed a second | 95 KiB | 67 MiB | 158 MB |
| Files, 24 lists changed a second | 124 KiB | 87 MiB | 204 MB |
| The same, over twice as many paths | 148 KiB | 105 MiB | 243 MB |
| Sockets, one process replaced a second | 20 KiB | 14 MiB | 38 MB |
| Sockets, 14 processes replaced a second | 32 KiB | 23 MiB | 58 MB |

The probe read eleven minutes of lists in all, so how those of a whole day pack is not measured.
The fourth row is there for lists that pack worse. Open files had 64 MiB until the owner raised it
that day, because the second row fills that after 11.4 hours. Each choice has a folder of its own,
so both together take the sum. The bytes written leave out what cutting an expiring minute writes
again.

**The first tick of each minute takes most of the room**, since it writes every list again so that
the minute reads back on its own. With nothing changing at all, the first row still takes 63 of its
68 KiB.

## Synthetic replay

An in-memory experiment used the recording [clock and retention period](../recording_files/src/retention.rs)
at `f007bed4`, a fabricated path and IPv6 endpoint, and a fixed wall clock in one boot.
It tested the policy rules. It did not open files named in the fixture, observe
real connections or exercise a production deletion path.

| Case | Result |
| --- | --- |
| Both off, wrong choice or permission denied | No detail admitted. The reason carried no input text. |
| Six hours later | Each authorized row was hidden until revealed. A later grant could neither read nor admit the old row. |
| Revoke and re-enable within one second | Matching by start second exposed an old row. Checking the original grant at both read and commit rejected the row and a delayed write. |
| Twelve hours or a 60-second period | The ordinary clock's inclusive cutoff kept the boundary row. Expiring at age greater than or equal to the limit removed it and kept the row one second younger. |
| Cut to 60 seconds and lengthen again | Only the 59-second-old row remained after deletion. Before deletion, checking the current period alone exposed an older row. Keeping the cut in force blocked both replay and a delayed write. |
| Exactly full, one byte over, and arithmetic overflow | An exact fit succeeded. Both excess cases refused the entire observation. |

For a capacity check, start with 7,445 rows and add 1,943 changes per 299 seconds
at a uniform rate, using the [research sample](recording-research.md#three-shapes-of-data).
Over 43,200 seconds this asks for 288,172 rows. With 64 bytes of assumed overhead
and 64 bytes of text per row, all fit in 36,886,016 bytes. With 256 bytes of text,
209,715 fit in 67,108,800 bytes. The first omission came after 8 h 38 min 46 s.
This models one source with no compression, repeated full snapshots or filesystem
overhead. It gives no guarantee of six hours of coverage on a real Mac.

## C4 controlled descriptor history

The [collector trial](../collector/src/descriptors.rs) answers “What was open
when this process was sampled?” after the process has exited. A test build can
save a controlled child's observations in two private archives, reopen them
and read the child's held process card.

The app a release ships has the same Settings controls, recorder and process
card, without the automation socket or probe commands. In it only the app's own
live recording offers the two choices. The recorder
hands confirmed samples to a helper that checks the recording directory
and resumes only existing grants. If the helper fails to start or its socket
breaks, the sender can start the helper at most three times in any thirty
seconds. Ordinary recording continues. Later samples can start the helper
again, and missed observations remain gaps.

The ten-minute trial deadline does not apply to a Settings grant. A sleep
can delay a save past that deadline. On wake the writer keeps observations
still within retention, including a list shared with an expired tick.

The controlled recorder persists two [permissions](../recording_files/src/lifecycle/sensitive/storage/permission.rs)
beside the private archives. Files and local sockets share one choice.
Internet sockets use the other. Each opt-in records a fresh grant in an
owner-only file bound to that source, user and recording directory. Reopening
also requires the archive's access record to agree and a clock that has not
gone backwards. Stopping preserves authorized history without restarting capture.

**A restart of the Mac keeps both choices**, and the first writer after it deletes what
they saved, since the continuous clock that ages an observation starts anew at a boot.
Flightdeck does not open by itself after a restart, so until the user opens it the old
observations stay on the disk, where no card shows them. Settings says so. The writer
first deletes them and then starts the access record anew under the same grant. An
interruption leaves the old record, and the next start does both again. It never writes
the permission, so a choice turned off at any moment of this stays off. The card of a
process at a second from before the restart says “No observation”.

A permission names the parent and the recording by their inodes, and an archive names
the parent. Both hold device numbers too, which only release 0.8.31 compares, since
macOS can number a volume anew at a boot. Git leaves a changed device out of its own
check by default too ([`USE_STDEV`](https://github.com/git/git/blob/master/Makefile)).
A copy of the folder gets other inodes, so it carries no choice, unless another volume
happens to give it the same ones. A copy of the whole volume keeps them, so a Mac taken
back to an earlier snapshot of its disk is also back at the choices of that time.

Withdrawal closes admission and removes the selected permission before
waiting for the writer. Once that removal is synced, an exit before the
writer acknowledges deletion leaves the source off. Reopening the source
finishes cleanup. An unavailable or damaged permission cannot authorize
a reveal. A trial writer retries failed deletion every minute and on stop
or close. A stop reports pending deletion while removal remains blocked.
The other source keeps its own history and permission.

Each successful append supplies the boot, run, part, tick and wall time.
The [selector](../collector/src/descriptors/selection.rs) takes candidates
from that tick's process rows. It excludes invalid PIDs, unknown kernel IDs
and exits identified by the final read or its watch. A replacement at the
same PID can qualify. If surviving rows repeat a PID or kernel ID, all rows
in that conflict are skipped.

The controlled trial has eight child enrollment slots. A child exiting does
not free its slot. The process row must match the enrolled PID, kernel
unique ID, image version and start time. An empty enrollment grants no access.

In an `incident-probe` build, a caller can explicitly use
[`PendingScans::eligible`](../collector/src/descriptors/trial/early.rs)
with one or both granted stores. This trial requires matching, nonzero
real and effective user IDs. Each sample can include new arrivals. The
scanner checks the original grant for each source at sample boundaries
and before reporting. Losing a grant turns off that source and requests
deletion. Restoring its permission file cannot restart the scan.

The caller runs `observe` on the fresh sample, then `confirm` with the
successful append position and the rows actually recorded. The scanner
verifies each new candidate's start time against macOS and checks ownership
and creation before and after the read. A process the last scan confirmed is
checked after the read alone. macOS gives no later process or program image the
same identity, so one still there after the read held the PID all through it.
Its owner can change meanwhile, which the check after the read finds. Rows read
before a check that fails are wiped. The scanner discards late results
once a second has elapsed since sampling began. A hold uses the exact place and identity read
back by the [incident reader](../recording_files/src/read/incident.rs).
The current report can explain a failed verification. A save can report
that gap while publishing the other processes. The archive has no observation
for a failed verification.

A process that made no Unix system call since its last scan keeps the file rows
of that scan, [at most ten seconds old](recording-research.md#open-files-without-root).
The recorder reads the count of those calls for its CPU readings and sends it with each
process of the sample, so the scan asks macOS for none. A scan's interval begins at its
sample, since files that stand do so as of that count. A sample taken before the last scan
ended, as after a late tick, or before the scanner's session began has every process's files
read and its interval begin at its own scan, since the count misses the calls made meanwhile
and no two scans in the archive overlap. A process whose count could not be read has its
files read too. Files stand across a missed tick, since the count after the gap speaks for
all of it. The missed tick itself stays a gap. The scanner reads every process's sockets at
every tick, since a peer can change them.

The scanner lists up to 8,192 descriptors per process and checks one more for
overflow. It counts unsupported kinds, missed reads and refusals separately.
It decodes file paths and device and inode numbers, bound and peer Unix socket
names, numeric TCP and UDP endpoints and TCP state. The scanner rechecks
permission after the socket call and again before accepting a result. It
wipes each file or socket record before moving to the next descriptor and
clears both buffers again at the end of the scan.

On the M5 Pro, asking `proc_pidfdinfo` for just enough bytes to read the
family failed. For both Unix and IPv4 stream sockets in the calling process,
`PROC_PIDFDSOCKETINFO` returned zero bytes with errno 12 for buffers of 188,
264 and 791 bytes. A 792-byte buffer returned the full record and the correct
family. This is why [the socket rule](#what-a-socket-lookup-receives)
permits temporary receipt.

The scanner reserves 4 MiB for rows per enabled choice. It compares fresh rows
in order with the last successful list for that choice, run and process image.
An exact match reuses the rows, even when the buffer is full. For a grant
shorter than the ten-minute trial, ticks use separate memory so each can be
erased at its own cutoff. The archive still shares identical lists. Each scan keeps
its own time and coverage. A missed scan leaves a gap. If a changed list
cannot fit, that choice loses the whole snapshot. Earlier observations and
the other choice remain readable.

The in-memory trial stops serving reads after ten minutes.
Its driver must run maintenance at least once a minute while idle and on wake
to erase withdrawn or expired rows.

### What the desktop can replay

The [one-shot check](../desktop/README.md#controlled-descriptor-replay) starts
its own child and records one tick. Only a successful ordinary append supplies
the key for the private observations. The trial binds each save to the original
source and session. The [archive](../recording_files/src/lifecycle/sensitive/descriptors.rs)
validates each complete observation before saving it and again before returning
any rows. It rejects duplicate descriptor numbers, conflicting observations,
and a scan outside the selected second.

The ordinary process card can also
read published observations while recording continues and after the writer
exits. At opt-in each permission names the private
parent and its `recording` directory (`files` for a controlled trial).
The [incident reader](../recording_files/src/read/incident.rs) checks the
same recording through the last page. A copy of `files` has no private
history. Copying its siblings too does not transfer permission. A standalone
grant made before `files` existed cannot authorize a later recording.

A read-only handle opens an existing archive without taking the writer's
lock. The writer locks its staging file from creation through publication.
While it holds that lock the reader skips the staged batch and can read
earlier batches. macOS shows the file before it locks it, so the reader leaves
an empty one alone. An abandoned batch blocks inspection until recovery.
The card never starts a scan, repairs a recording or deletes rows.

Files and internet sockets publish independently. Until a source publishes
the selected tick, its card says “No observation”. Select the tick again
after publication to read it. A held card keeps its original observation.
When the access record changes, the card checks the grant, clock, retention
cutoff and cleanup before showing the observation again. It reads the
clock after the record, and where a step of a save lands in between it
reads both again at once, three times at most, so a card stays open through
a save. A change of the retention period can still close it for a moment
or require a new selection.
Replacing the recording or withdrawing access invalidates a pending reveal. The
installed app reads what its own choices saved and excludes the controlled scans.

Each choice has a [writer](../collector/src/descriptors/trial/queue.rs) and
four queue slots. Each slot holds up to two complete ticks within 4 MiB
and 12,000 process observations combined.
The scanner tries to add a tick to the newest queued slot unless a save
already covers it. If that fails, it tries the next slot once. It never waits
or splits a tick. The queue can hold four ticks of 4 MiB each or up to eight
smaller ticks when each pair fits. The writer's observation limit below
still applies across the queue and unsaved work.

When neither slot can take the tick, the scanner reports a gap for that
choice and erases rejected rows so a later scan cannot reuse them. The
other writer can keep saving.

The enrolled trial keeps the latest verified list per child and choice.
Pending scans expose only the latest confirmed tick, including failures.
Look up earlier saved observations in the archive. The writer shares
identical lists within pending work when
the grant covers the trial. It releases each published prefix, preserving
any rows still needed by later ticks. Each writer accepts up to 12,000
processes in one tick and 69,632 pending observations. At 1,024 processes
per tick this allows a minute plus the eight ticks the queue can hold while
that minute is saved, subject to the byte limit.
Larger populations need earlier saves. An oversized offer leaves
a gap for the whole tick for that choice.
The [scale tests](../collector/src/descriptors/trial/queue/tests/scale.rs)
generate file and socket records for the selected identities in memory.

Both writers can accept a save at the same tick. The recorder has the second
source mark where its save ends at the minute's boundary and start it a tick
later, so no tick pays for the start of both. Within one trial, only
one writer at a time builds and publishes a batch and releases its saved
rows. The other keeps checking permission and expiry while it waits
and checks again before saving. A caller timeout leaves the original
request pending with its own byte budget and gap report. The scanner
never waits for a turn.

Saving a minute costs more than any other work a second can hold, so the
recorder has each save rest a second between its three steps. The first
deletes expired minutes and then rewrites and syncs the access record, since a
card refuses a record whose cutoff is past a minute still there. The second
writes out the rows in memory, and the third compresses and publishes them.
The second source rests before its first step too, so the two saves take a
little of each of six seconds, and a crash in them loses the minute that ended
with them. A save that writes a second minute or repeats a step takes no
further rest.

A rest ends early once another tick as large as the newest would find no room
in the queue or among the pending rows, since that tick would be lost, once
the oldest tick expires, and once a stop, a close or a withdrawal waits for the
save. The Mac can also sleep through a rest, so the clock and the permission are
checked after the last one, before the rows reach the staging file, and again
before it is published. A retention period under ten minutes leaves no room for
a rest, since its ticks are released as they expire, and neither does a trial
that saves more often than once a minute.

After handoff, each writer keeps the recording position, sample time and
verified interval once per tick. Each process needs at most 64 bytes for
its identity, coverage or gap, count and list location. The writer reserves
one tick per second of the ten-minute trial. Each pending tick and each
entry in the index of latest lists requires at least one observation.
When the grant is shorter than the trial, the writer releases all lists
for an expired tick before admitting the next one.

Each choice has seven 4 MiB row buffers. The scanner uses one, the queue
uses four and the writer uses two for pending rows and compaction.
The scanner uses another 4 MiB of scratch space across choices.
These row buffers reserve 32 MiB for one choice or 60 MiB for both.
Physical footprint also depends on which pages are touched,
scan metadata, compression and the archive's working memory.

The [trial](../collector/src/descriptors/trial.rs) can request a save at
a minute boundary and continue scanning. A save covers only ticks accepted
before the request. Another request for the same choice returns busy until
the caller collects the first result. Stopping waits for requested saves
and discards unsaved ticks.
The caller waits up to five seconds per writer reply. A timeout leaves the
outcome unconfirmed. Revocation closes admission immediately and only
reports success after deletion. The writer checks permission and elapsed
time again before publishing each staged file.

The [minute archive](../recording_files/src/lifecycle/sensitive/descriptors/minutes.rs)
groups up to 60 written ticks from one wall minute. At each tick the interval
starts before the first successful child's identity check and ends after the
last successful child's final check. A resource was seen somewhere in that
interval. It could have closed before the interval ended. Expiry uses the
earliest time that scan can have seen it. The path of a file a process kept
is up to ten seconds older, so a name the file no longer has can outlast the
retention period by as much.

The worker closes its archives every nine minutes and opens them again. It remembers the files it
wrote or checked, each by its grant, inode, size and change time, and on opening reads only those
that changed and those the retention period has reached. *Measured* on 1 January 2027 on an M5 Pro,
opening 716 minutes took about 30 million cycles whether they held 59 or 120 MiB, where reading
them all took 124 and 166 million. A lookup refuses a minute damaged on the disk without a write,
and the worker removes it once it is due to expire or the recorder starts again.

Within a batch the same process image can reuse an identical ordered list.
A [tick](../recording_files/src/lifecycle/sensitive/descriptors/minutes/codec.rs)
says which processes of the tick before it kept their list, counts and
coverage, and writes only the others. The first tick of a batch writes every
process, so each batch reads back on its own. The trial reports failed
scans by child at acquisition. Only verified observations go on disk.
A failed scan leaves a gap after reopening, distinct from a verified empty
list. An expired or oversized batch raises an error and the scanner still
attempts later batches. Ordinary recordings keep their existing format.

After the child exited, the held card counted five file or local socket entries
including one Unix socket, and three internet sockets including one TCP
listener. Each single-choice run reported the other source off. Both choices
together reported two unsupported descriptors, no denied or missed reads and
no truncation. No socket supplied a transfer measurement. The test removes
the private recording before returning its reply.

A separate desktop test opens a six-hour-old observation on a controlled
clock. The card initially hides the file path and the listener address.
Revealing one source hides the other. The card shows at most eight rows at
once and checks the grant again on reveal and redraw. Withdrawal hides an
already revealed path. Returning to the results clears the reveal. Command
replies contain only coverage and counts for these observations.

### What the holds showed

On an M5 Pro running macOS 27.3, two workers held files, TCP listeners,
loopback connections and local sockets. One copied 5,120 bytes while the other
renamed a file and reused its descriptor twice. After both exited, all six
process observations at three one-second ticks matched the known resources.
The rename preserved the inode. The replacement appeared 1.002 seconds after
reuse. The intermediate file opened and closed between scans was absent from
all three holds. There were zero failed descriptor reads in that run.
In a separate test the worker closed its file after the scanner listed the
numbers. The scanner reported one missed read and no path for that descriptor.
Only the workload measured the copy size. An open file supplies no byte count.

In a disposable test process, macOS denied process inspection after enrollment.
Both sources returned a denial at the next tick and revealed no rows. A separate
scan paused for 1.02 seconds returned a gap with zero retained bytes. Crossing
the trial cutoff during a reveal stopped delivery before the next row.
Run `cargo test --locked -p collector --lib descriptors::` for the repeatable
history, denial, capacity and decoding checks. The OS restriction and timing
experiments ran separately.

### Cost on two controlled processes

A disposable release collector fed two child processes 256 bytes each per
second over loopback. Each child wrote its own file. After each successful
append the collector tried files alone, network alone and both, rotating
their order. It checked the held results outside the timed calls. The times
include reading the process CPU clock and any concurrent collector work.
The project checks ran during part of the trial.

Across 300 ticks, each configuration found both children on every tick.
The scanner reported zero misses, denials or truncated lists on these
children. The combined scan calls used 9.63 ms of CPU over five minutes.
Files alone used 8.02 ms and network alone used 4.62 ms. The collector
process, including all three trials, used 1.79%, 2.12%, 3.23%, 2.25% and
2.92% of one core over successive 60-tick intervals. The ordinary reader
recovered all 300 ticks in order, including 60 still in an open part.

### Cost across eligible processes

On 21 December 2026 a disposable release collector on the M5 Pro running
macOS 27.3 scanned both sources after each successful ordinary append.
It checked the process identity and owner before and after each scan.
It encoded each selected row in memory, counted its bytes and erased it.
Only aggregate measurements left the probe. No descriptor archive was written.

In the first run, after one warm-up tick, 300 ticks included 245,004 verified process
scans and 2,184,393 listed descriptors. There were 23,100 denied descriptor
reads, two misses and no truncated lists. The probe skipped 1,699 process
rows before scanning. These numbers count repeated observations.

File rows alone took 143,707,612 bytes. At that rate, even without headers
or indexes, writing every snapshot in full would consume 64 MiB in 140
seconds. Internet socket rows took 1,172,727 bytes. The controlled archive
has room for 128 distinct lists per source, fewer than the number of
processes in a single tick.

The probe compared each process's encoded rows by source with the preceding
tick using a fresh random key per pair of ticks. About 99.65% of file bytes
and 98.03% of endpoint bytes belonged to lists that appeared unchanged.
These comparisons estimate repetition only. A matching fingerprint cannot
prove equality.

A separate [list storage experiment](../recording_files/src/lifecycle/sensitive/descriptors/lists.rs)
simulated ten minutes for one process with 32 unchanged rows per source.
It skipped second 99. Across the 599 saves per source,
each list file kept its inode and modification time. The files including
access records and observations occupied 68 KiB for paths and 40 KiB for
endpoints. After reopening, second 99 still had no rows. Shortening retention
kept the recent observations, and revoking each choice emptied its directory.
These sizes measure retained file blocks. That layout rewrites observations
on each save and scans the directory. Physical writes and CPU
cost at the full process count remain unmeasured.

The collector used the process CPU clock after each scan. Each percentage
below divides a difference 60 ticks apart by 60 scheduled seconds. Both
runs recorded all 301 ticks with no slips. The scanner time includes identity
checks, encoding, clearing buffers and estimating repeated bytes.

| Buffer wipe | Scanner CPU per tick | Collector CPU in successive minutes, % of one core | Highest rolling minute |
| --- | ---: | --- | ---: |
| Byte stores | 18.32 ms | 4.826, 4.702, 5.019, 5.122, 5.120 | 5.146% |
| 16-byte stores and a byte tail | 15.67 ms | 4.852, 4.962, 4.898, 4.770, 4.469 | 4.998% |

These were separate runs during ordinary use. Workload varied. In isolation,
wiping 6,350 synthetic 1,200-byte records took 1.70 to 1.79 ms with byte
stores and 0.23 to 0.26 ms in chunks. The repeat still left only 1.3 ms of
CPU time in its busiest minute before reaching 5%. The complete recorder with
storage, expiry and cleanup is [still to check](#still-to-check) under the
[E3 comparison](phase-0.md#cost-comparison).

## C7 six-hour transfer replay

The private replay contains four samples. The newest is six hours after the
incident. The desktop read the selected second from a sealed minute and found
five processes working at once. All counts below are bytes during that second.

| Process | Received | Sent | Disk writes | Evidence |
| --- | ---: | ---: | ---: | --- |
| Upload | 100 | 9,000 | 0 | Other interfaces |
| Download | 7,000 | 200 | 0 | Other interfaces |
| Local | 600 | 600 | 0 | Loopback |
| Copy | 0 | 0 | 8,192 | Process total across an exec |
| Brief | 11 | 22 | 0 | Partial, interface unknown |

The interface counters showed 7,900 B received and 9,800 B sent. Their scope
differs from socket payloads. Subtracting one from the other would give a
misleading remainder. Likewise, the copy's disk writes establish no link to
the upload. The next sample has two images of a new owner of PID 101. Its
CPU card remains readable with no transfer assigned. Six hours later this
owner still shows no network reading for the gap.

The recording contains no endpoints. Without a connection measurement, every
measured process byte remains unattributed to a connection. With no process
measurement the remainder is unavailable. Partial readings account only for
the sockets measured.

A separate desktop test supplied synthetic connection measurements in memory.
The reader matches the boot, run, part, tick, wall time and process identity.
It checks each interval against the sample and process lifetime. It subtracts
bytes separately for each direction and interface class. Repeated connection
identities and counts above a comparable total fail the check.

Two connections accounted for 8,000 B and 500 B sent by Upload, leaving 500 B
unattributed. The second lasted 20 ms, from 200 ms to 180 ms before the sample.
The local reveal showed the peer only for the selected detail. Automation
returned the same totals and connection count before and after the reveal.
Paging keeps every counted connection accessible and conceals peers again.

To repeat the numeric replay, build with `just desktop-automation` and use a
new `files` directory under a private temporary directory.

```sh
root=$(mktemp -d)
cargo run --locked -p recording_files --features fixtures --bin overnight -- \
  --directory "$root/files" --second 1797433681
target/debug/flightctl --recording "$root/files" \
  --command page --command 'range extended' --command 'range 1440' \
  --command 'table live-network' --command page --command 'hold-highest Send' \
  --command 'navigate apps' --command 'process find' --command page \
  --command 'process open 00000000000000000000000000000001:1001' --command page \
  --command live --command page
```

The ordinary picker stopped at one hour. With extended ranges enabled, the
day view included the incident exactly six hours before the newest sample.
The Send and Receive peaks both selected second 1797433681. Network showed
7.9 kB/s received and 9.8 kB/s sent. Apps kept that second for all five
process cards. From process detail, Live cleared the hold and returned to
1797455281 in one action.

To check PID reuse, narrow the held range with `range 15`, then use
`step forward` and `step hold` before opening process search. At 1797433682
the replacement had kernel ID 1006 and no network reading.
The fixture skips the intervening hours. It cannot establish sustained
capture cost or coverage of real short connections. No endpoint source is enabled.

## C8 controlled privacy checks

Stopping capture keeps an earlier authorized hold readable until it expires.
Withdrawing a choice also invalidates that choice's saved detail. In the
[collector tests](../collector/src/descriptors/tests.rs), revoking endpoints
inside the first callback delivered one of three rows. The earlier file hold
still worked. Stopping between a scan and its final identity check discarded
the pending observation. A callback can keep a value it already received.

The [disk fixture](../recording_files/src/lifecycle/sensitive.rs) stores
invented values or controlled child observations in separate owner-only
directories. The single-endpoint fixture admits 128 individual observations.
The minute archive allows 768 batches per choice. Each batch can hold
8 MiB decoded and 512 KiB compressed. The archive checks allocated blocks
before writing and reserves 1 MiB of each choice's allowance for cleanup.
The single-observation fixtures use test grants and clocks. The controlled
desktop restores minute archives from the saved choices.

| What the trial changed | What survived |
| --- | --- |
| Revoke and grant again at the same instant | The old request could neither write nor reveal the replacement row. The other choice stayed readable. |
| Shorten retention to one minute and lengthen it again | The 59-second-old observation survived. The 60-second-old one stayed inaccessible across two reopens. |
| Fail a seal after writing a temporary file | Both copies disappeared when reopened at twelve hours. |
| Obstruct an expired file's removal | The affected source refused even newer detail. An idle timer retried one minute later. |
| Interrupt cleanup of a grant update | Recovery removed the old grant before clearing the evidence of the interrupted update. |
| Advance continuous time through sleep, move it backwards or change boots | Sleep counted toward expiry. Uncertain age discarded old detail and could not restart stopped capture. |

In a separate run, three processes opened the same private directory in turn.
Two files contained the marker after the failed seal, one at six hours and
none at twelve hours on the controlled clock. With a one-minute period and
one timer call per second of real time, the stopped trial removed its row
60.056 seconds after the timer started. Only the access record remained.

The [desktop tests](../desktop/src/control_tests.rs) read an invented peer
from the reopened fixture six hours later. Withdrawing access or reaching
twelve hours removed the peer and its controls. An earlier Reveal click
could not expose a different page. The process still showed 9,000 B sent and
100 B received. Automation returned counts and totals even during local reveal.
The controlled markers were absent from the command replies, the ordinary
replay files and the uncaptured collector, storage and desktop test output.
The file check looked for literal bytes. It cannot detect every encoding.

Repeat the checks with diagnostic output visible.

```sh
cargo test --locked -p collector --lib descriptors:: -- --no-capture
cargo test --locked -p recording_files --lib sensitive:: -- --no-capture
cargo test --locked --manifest-path desktop/Cargo.toml --bin flightdeck -- \
  --no-capture endpoint connection descriptor
```

Settings explains the socket lookup, the room each choice may take, what a path can give away and
the deletion under each choice while it is still off.

With both choices off the helper still receives each second's processes, so a choice turned on
starts within a second or two. *Measured* on 1 January 2027 on an M5 Pro over two minutes, it took
0.12 ms of CPU a second, about 0.01% of a core, and 1.9 MiB, and the recorder beside it took no
more than one without it.

### Still to check

Verify real user grants, idle and wake scheduling, and deletion through the
installed recorder.
Repeat the E3 measurements for both choices separately and together.
The fixture establishes neither the cost of sustained recording nor coverage
of a real machine overnight.
