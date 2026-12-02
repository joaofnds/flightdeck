# Flightdeck architecture

Flightdeck separates collecting the Mac's readings, saving them, interpreting them,
and drawing them. Closing the normal live window leaves collection running. The
window's readers can stop doing work without stopping the recording.

Start with the [glossary](../GLOSSARY.md) for domain terms and the
[root README](../README.md) for building and running the app.
[Recording research](recording-research.md) covers the wider design and capabilities
still to build. [The recording's files](recording-format.md) describes the format that replaces
the ring, the persister and its windows when the recording moves to plain files.

## Processes and data flow

```mermaid
flowchart LR
    Mac[macOS counters] --> Collector[collector process]
    Collector --> Ring[Bounded shared-memory ring]
    Recorder[recorder process] -->|starts or adopts| Collector
    Recorder -->|starts or adopts| Persister[persister process]
    Ring --> Persister
    Persister --> Saved[Immutable sealed minutes on disk]
    Ring --> Readers[viewer readers inside the desktop process]
    Saved --> Readers
    Readers --> UI[GPUI dashboard and Metal rendering]
```

The collector samples once a second without root and publishes into a bounded ring.
The separate persister reads it and writes immutable Parquet windows, normally one
minute each. The ring covers recent publications; the recording supplies older
history and recovery after a reader falls behind. A recording continues across
collector runs. Run, boot and publication identities distinguish observations,
including observations that share a wall-clock second.

The desktop attaches to an existing compatible recording or starts its recorder when needed.
Closing the GUI leaves the recording going. A Quit of the user's own window on the default
recording asks that recording to stop, and a Quit of any other window detaches, so acquisition
and saving continue. A launch of the user's own window that finds another build's recording
asks it to stop through its control file and sends no signal to processes it did not start.
Opening a saved recording with `--recording` is read-only unless collection is explicitly
requested. Collector ownership and window visibility are separate lifecycles.

| Part | Responsibility | Starting point |
| --- | --- | --- |
| `model` | Shared data types | [`model/src`](../model/src) |
| `collector` | macOS acquisition, process tracking, ring publication and recording registration | [Collector guide](collector.md), [`collector/src`](../collector/src) |
| `recorder` | Worker lifecycle, bounded retries, adoption, explicit stop and combined cost reporting | [`collector/src/bin/recorder.rs`](../collector/src/bin/recorder.rs) |
| `persister` | Separate executable that saves collected readings | [`persister/src/main.rs`](../persister/src/main.rs) |
| `persistence` | Saved layout, bounded admission, Parquet encoding and query execution | [`persistence/src/lib.rs`](../persistence/src/lib.rs) |
| `viewer` | Recording interpretation, identities, rates, App histories and live Store | [`viewer/src/lib.rs`](../viewer/src/lib.rs) |
| `desktop` | Native lifecycle, selection, reader orchestration, presentation and rendering | [Desktop guide](../desktop/README.md), [`desktop/src/main.rs`](../desktop/src/main.rs) |

The root Cargo workspace contains the recording core and tools. The desktop has its
own workspace and lockfile so UI dependencies stay separate. It depends on the core
through local path dependencies. The desktop and viewer may allocate. Their memory must
be bounded by the span of readings they retain rather than process uptime, as required
by [the coding style](coding-style.md). The collector's acquisition loop follows its
stricter startup-allocation rules.

## Collection and persistence boundaries

The acquisition thread owns process watches, startup-sized buffers and ring publication.
Between one-second deadlines, kqueue wakes it for process lifecycle events. A full event
buffer rejects optional payload work before acquisition while retaining watch maintenance
and loss counts. PID scans fill existing capacity without clearing unused storage.

Tick numbers describe the one-second schedule; publication numbers count actual writes to
the ring. A delayed observation skips the missed tick numbers and retains its acquisition
timestamps. Consumers can distinguish collection gaps from overwritten publications and
withhold rates across a gap. The collector never fills missed deadlines with catch-up reads.

Each IOReport and SMC reader owns the validity of its current reading. It invalidates that
reading before acquisition and exposes it only after the whole read succeeds. A returned
read error leaves that source unavailable for the tick, while other sources continue. The
reader retains its handle and buffers for the next tick; partial updates cannot escape as
fresh readings. A native call that hangs can still block the acquisition thread.

Each recorder, collector or persister process sends diagnostics through a fixed-capacity queue to
its own output thread. The producer never waits for the destination; overload loses reports
with explicit counters. Slow diagnostics therefore do not control the recording's progress.

The recorder holds only the controller lock. Workers hold their own acquisition and commit
locks and publish separate fixed-size health records with native process creation identity.
The private mapping also binds the recording, cohort authority and source compatibility
fingerprint. Durable health advances after canonical commit synchronization. The persister's
record also names the end of the run's events it has saved. The collector reads that end each
tick, and its event log keeps every event the record has not reported saved while it has room
([`collector.md`](collector.md), The ring). Recorder loss
leaves healthy workers running; a relaunch verifies survivors before adopting them.
A persister operating failure receives bounded retries while acquisition continues.

The persister first reads timing and completion information to decide whether a window is
ready. Only then does it allocate payload buffers, copy the readings and encode them. It
still admits and maps the source on each pass, and releases that mapping before encoding.
Its memory watchdog stays active between operations, including while the main worker waits.

Recording roots declare separate reader and writer protocol requirements. Readers and writers
refuse a root of an older format rather than convert it in place, and the app's default launch
deletes an older recording that no process holds to make a new one. Within one sealed window, Events is one logical table backed by bounded physical
parts and an index under the same canonical commit. Readers bind each opened part to the
captured file identity before decoding, then validate row identity and provenance before
exposing a budgeted frame. The seal records a CRC32C of each table, the event index and each event
batch in the window's metadata, and every read of a sealed window checks a file's bytes against it
before any parser sees them. A file that differs refuses the reads that take it, and a changed
event index refuses the whole window. Two reads decode bytes other than the ones checked. The
persister's streaming read of one table reads the file again, and compares the file's identity
around each read, which shows a write through the file system but not a page the disk returns
with other bytes. The app's cached scan decodes a table from the mapping it checked at
registration. Measured on macOS 27, a later write to the file changes none of the mapping's pages,
but a page the kernel drops is read back from disk.

Recovery also preserves events whose observations have left the ring. Such rows retain
their native identity and event number, with an explicitly unavailable publication. They
remain visible to raw queries and do not become App frames. A completed source with no
recoverable observations commits an event-only object, discoverable through the terminal
discovery and paging APIs. The ordinary saved-recording Session does not yet expose those
objects as a selectable inspection source.

New process and App GPU time remains unavailable because the inspected native client
counters cannot establish process-creation ownership. Machine GPU measurements remain
supported, and the pages draw no GPU time by App, from older recordings either. The [collector guide](collector.md) explains these
boundaries, recovery, diagnostic delivery and remaining resource limits in detail.

## Two reading paths inside the desktop

`viewer::store::Store` retains the live Mac's machine and App readings and publishes
immutable `View`s. The Store owns its ingestion thread and bounded buffers. The live
pages that `store_panels_machine` (`desktop/src/live_source.rs`) names project a View into
their machine charts and readouts, and Overview and the Memory, CPU, Energy, Storage and GPU
pages draw their charts by App from one, without querying the recording on the UI thread.

The page worker wraps `viewer::LiveSession`. It handles initial snapshots, exact
inspection, saved recordings, every other reading of the other live pages, and details
not retained in a View. Its request and result mailboxes each have capacity one.
Cancellation generations prevent an old answer replacing a newer selection.

```mermaid
flowchart TD
    Saved[Saved recording] --> Store[Store ingestion thread]
    Ring[Live ring] --> Store
    Saved --> Worker[Page query worker]
    Store --> View[Immutable View]
    View --> Machine[Machine charts and readouts of the live pages that store_panels_machine names]
    View --> AppCharts[Charts by App of Overview and the Memory, CPU, Energy, Storage and GPU pages]
    Worker --> Pages[Bootstrap, inspection and the other readings of other pages]
    Machine -->|detail absent from View| Worker
```

Once a page `store_panels_machine` names has complete initial histories and follows a Store
View, its page worker rests, and any chart by App it shows comes from that View as well. The
CPU page rests it only once it has built the logical CPUs of the View it shows. A hover
retained in the View reads there; a missing detail can request the worker. The Store continues
ingesting while another page follows the live Mac. A chart by App drawn from the View draws
from the newest View, since the worker's App histories stop 960 s back and the View holds every
App's ten-second sums for the loaded hour. A View older than a reading that brought the chart
by App draws nothing, so the chart never holds less than the worker read. Every reading of the
remaining pages comes from the worker. A hidden window parks the Store, and so does a saved
recording shown in a live window, while a selected or held second leaves it taking in the live
Mac. Bootstrap, incomplete histories and unavailable Store data retain the page-worker path.

A held second is a second of the live Mac that the page holds after a click on a chart,
Return on a second reached with the arrow keys, Enter on the CPU heatmap, Pause, or a
range dragged on a chart. The page keeps the last second of the window it showed then, so
the charts keep their window, and the newest View it took, so a range picked while held
redraws the charts by App from that View without reading the recording. Each read it asks
of the worker meanwhile is the page whose context ends at that last second, or the held
second's own reading. Letting go drops the View, which frees its buffers, and the page shows
what it drew from the View until the Store's next View.

The native timer normally takes completed work every 250 ms. While a restoration
or another reply is pending, the live window's scheduling also polls promptly for
that answer. Rendering consumes accepted data; it does not replay a queue of hidden
updates to animate the chart forward.

## Hiding and restoring a window

Visibility and the selected time are independent. A live selection means “follow
the latest reading with this range.” A pin means “keep this exact observation and
this range.” A held second means “keep this second and the seconds the charts showed
when it was held.” Hiding the window preserves that choice and parks its readers.
Closing the normal live window retains the request, chart range, pin or held second,
snapshot and handed-over worker for reopening while the app keeps running in the
background. A held second also keeps its View through a hide and a close, so the charts
drawn again show the seconds they showed when it was held.

| State before hiding or closing | Restore behavior |
| --- | --- |
| A live page that `store_panels_machine` names, five minutes selected | Keep five minutes selected, reconcile to the newest endpoint and continue live |
| A live page that `store_panels_machine` names, another range selected | Preserve that range and follow the newest endpoint |
| Held second whose reading is complete over the page's readings | Keep the held second, its window and its View without a read |
| Held second whose reading is still being read, or whose page has no readings yet | Read the page whose context ends at the held window's last second, then the held second's own reading |
| Complete pinned snapshot | Keep the exact observation and range without a live read |
| Pin with incomplete histories and a running reader, or with no retained snapshot | Restore that selected observation through the page worker without ingesting new live arrivals |
| Pin with a retained snapshot whose reader stopped | Keep the snapshot and range without a new request; canceled histories are no longer pending |
| Another page, or one of those with incomplete initial histories | Restore through the existing page-worker path |

```mermaid
flowchart TD
    Show[Window becomes visible] --> Held{Held second?}
    Held -->|complete over the page's readings| Keep
    Held -->|still being read| HeldRead[Read the page ending at the held window's last second, then the held second]
    Held -->|no| Pin{Complete pin?}
    Pin -->|yes| Keep[Keep snapshot and range; readers stay parked]
    Pin -->|no| Eligible{A live page that store_panels_machine names, with complete initial histories and Store?}
    Eligible -->|no| Worker[Restore through page worker]
    Eligible -->|yes| Covered{Loaded hour held and unread publications retained?}
    Covered -->|yes| Delta[Keep cached history and predecessors; read bounded ring delta]
    Covered -->|no| LeftOut{Held hour leaves a minute out?}
    LeftOut -->|yes| Hour
    LeftOut -->|no| Reload[Read minutes sealed since the newest whole held minute and reconcile ring]
    Delta --> Lost{Publication overwritten during read?}
    Lost -->|yes| Hour[Read the loaded hour's sealed minutes again and reconcile ring]
    Lost -->|no| Complete[Publish complete replacement View]
    Reload --> Complete
    Hour --> Complete
    Complete --> Live[Draw current selected range and continue live]
```

Checkpoint reuse requires the same recording and registered ring identity, a
contiguous unread cursor still inside ring retention, and every saved second of the loaded
hour, the newest 3,600 s of readings, held, apart from the seconds of a minute that refused
to load, which a reused checkpoint does not read again. The Store holds that hour whatever range is
selected, so a range switch leaves its readings as they are. An expired checkpoint reads
the newest sealed minute the Store holds whole, to seed rates, and every minute the
recording sealed after it. Where the Store holds no whole sealed minute of that run, as
after an hour hidden, it loads the hour in place of the seconds it holds. Both loads decode
up to six neighbouring minutes at once. One that runs short of memory that way is retried
at once, one minute at a time, which needs the memory of one minute. During restoration the
Store withholds partial Views until it reaches the current endpoint, or reports a failure.
Missing or refused readings remain explicit gaps in the replacement. While the held hour
leaves a minute out, each restoration the checkpoint does not cover retries the hour one
minute at a time, so a minute that becomes readable fills it then.

Coverage is checked again through consumption. If the writer overwrites an unread
publication after checkpoint admission, the Store withholds the incomplete View,
invalidates coverage and reads the loaded hour's sealed minutes again, since the seconds it
took after the overwritten one would otherwise stand past a gap. Checking coverage
only before reading would silently omit a reading still recoverable from disk.

The page waits for that replacement instead of submitting a duplicate full-period
page query. The Store's pending state keeps restoration scheduled until its answer
arrives.

## Running from login as a launch agent

Only test builds have the agent until the switch to the recording process's files, since until
then today's app gets only fixes for what its user meets (decision.md, Order of work, on the
board). The switch's one release turns it on for release builds and adds its cask steps.

launchd keeps the app running, and the app keeps collection running. The app starts at
login with no window, launchd starts it again after a crash, and a Quit stays a Quit. The
route is the one [the trial](recording-research.md#running-as-a-launch-agent) chose: the app
writes its own plist to `~/Library/LaunchAgents` and loads it with `launchctl bootstrap`,
which needs no signature and survives an upgrade.

**The agent's plist.** Its label is the bundle's identifier, so a bundle under another
identifier, a test build or a scratch copy, is another agent with another plist and can never
replace the user's. It names the bundle's executable by its absolute path with `--agent`, and
the recording the opening launch named with `--recording` and `--start-collector`, if any. It
carries the bundle's `LSEnvironment` as its `EnvironmentVariables`, since launchd applies no
`LSEnvironment` and the agent must run as a launch from Finder runs. It sets `RunAtLoad`,
`KeepAlive` with `SuccessfulExit` false, `LimitLoadToSessionType` Aqua and `ProcessType`
Interactive.

**Who registers it.** Every launch of a bundled app that opens the user's own window and is
not the agent registers the agent and then hands over to it. Registering writes the plist
where its text differs from the one there, and then:

- where launchd holds no job of the label, bootstraps the plist, whose `RunAtLoad` starts it;
- where launchd holds the job and the plist changed, boots the job out and bootstraps it again,
  since launchd reads a plist only at bootstrap;
- where launchd holds the job unchanged, kickstarts it, which starts a job that is not running
  and leaves a running one alone.

So a first open after a drag install makes the app an agent with no installer, and an open after
a Quit starts the agent again. The plist goes to `Library/LaunchAgents` in the home folder the
user's account names, which is where launchd reads it, whatever `HOME` says.

`--agent-register` registers and exits without a window, for the cask's postflight. Homebrew
runs the postflight in a sandbox that denies the home folder and sets `HOME` to a temporary
directory, and inside a sandbox `open` passes the app it opens neither `--args` nor `--env`. So the
postflight runs the app's executable itself, and its step declares `~/Library/LaunchAgents` as
the one place it writes. launchd starts the agent outside the sandbox.

**How the opened app hands over.** Launch Services finds a running agent by the bundle's
identifier, so opening the app while the agent runs starts no process and sends the agent a
reopen event, which shows its window. When the agent is not running, the opened app registers
it and asks it to show its window by posting the distributed notification `<label>.show`. It
posts again every 100 ms until the agent answers with `<label>.shown` once its window is up,
for at most 30 s, and then exits. The agent is not shown otherwise, so a start at login, a
restart after a crash and the postflight's start all stay hidden. A notification names the
label, so no other build's agent hears it. An agent that never answers leaves the opened app
reporting so as it exits. A registration that fails leaves the opened app running in place, as
before this design, with the reason on its standard error, so the user still gets a window.

**The agent.** `--agent` runs the user's own window with no Dock icon and no window, the
menu bar item standing, and records as the app always does. It opens its window on a reopen,
on a click of the menu bar item and on `<label>.show`. A Quit exits with status 0, which
`KeepAlive` leaves stopped. SIGTERM, which launchd sends a job it stops at a bootout or a logout,
quits the agent as a Quit does. Its handler only writes to a pipe that the main run loop reads,
and a handler, unlike an ignored signal, is reset at an exec, so the helpers the agent starts
still end on SIGTERM.

**Removing it.** `--agent-unregister` boots the job out and deletes its plist, and does nothing
where neither is there. The cask runs it as an `uninstall script:`, which Homebrew runs after
`uninstall quit:` has quit the agent cleanly and outside any sandbox, on upgrade as well as
uninstall. An upgrade therefore quits the agent, unloads it, replaces the bundle and registers
it again in the postflight. The cask's `zap` also trashes the plist. The cask has no `uninstall
launchctl:`, which runs `sudo` at every upgrade.

**What the tests reach.** Registration talks to launchd through a port whose fake keeps the
jobs it holds, so the check never loads a job, writes `~/Library/LaunchAgents` or adds an item
to Background Task Management. The real `launchctl` adapter and the handover are observed by
hand with a scratch bundle under a scratch identifier and label. A plist bootstrap and bootout
leave no launchd override: `launchctl print gui/$UID` lists the same disabled services before
and after.

## Why this reduces work

A covered resume keeps already interpreted history and the raw predecessors used
to calculate rates. It reads only the unread ring delta. A gap beyond ring retention
reads the minutes sealed during it rather than every intermediate publication. Its cost
grows with the gap, up to what loading the hour in place of the held seconds costs, as the
[measurements](window-resume-performance.md) show.
The independent page worker stays idle when the Store supplies the page.

Catching up still needs predecessor data to derive correct first-successor rates, so
the load decodes the newest sealed minute the Store holds whole along with the minutes
after it, and takes in only the seconds it does not hold. Starting at the first new
minute would change which of its rates are valid.

The [window-resume performance report](window-resume-performance.md) contains the
profiles, before/after measurements, memory tradeoff and reproduction protocol.
Its warm-cache CPU-frame bounds exclude GPU display latency and do not establish
cold-storage performance or a percentile latency target.

## Where to trace a change

| Question | Source and behavioral checks |
| --- | --- |
| Who starts, attaches to or stops collection? | [`live_launch.rs`](../desktop/src/live_launch.rs), [`live_launch_tests.rs`](../desktop/src/live_launch_tests.rs) |
| How does the app become launchd's agent, and hand an open window to it? | [`agent.rs`](../desktop/src/agent.rs), [`agent_tests.rs`](../desktop/src/agent_tests.rs), [`agent_handover.rs`](../desktop/src/agent_handover.rs) |
| What survives closing the window? | [`live_background.rs`](../desktop/src/live_background.rs), [`live_background_tests.rs`](../desktop/src/live_background_tests.rs) |
| When do readers park, resume or hand over? | [`live_dashboard.rs`](../desktop/src/live_dashboard.rs), [`live_source_visibility_tests.rs`](../desktop/src/live_source_visibility_tests.rs) |
| Which View can a page accept, draw and inspect? | [`live_store_view.rs`](../desktop/src/live_store_view.rs), [`live_store_view_tests.rs`](../desktop/src/live_store_view_tests.rs) |
| What does a held second keep, and what lets it go? | [`live_hold.rs`](../desktop/src/live_hold.rs), [`live_hold_input_tests.rs`](../desktop/src/live_hold_input_tests.rs) |
| When can a checkpoint be reused or reloaded? | [`store.rs`](../viewer/src/store.rs), [`store/ring.rs`](../viewer/src/store/ring.rs), [`store/resume_tests.rs`](../viewer/src/store/resume_tests.rs) |
| How do saved ticks seed valid rates? | [`store/recording.rs`](../viewer/src/store/recording.rs), [`recording/processes.rs`](../viewer/src/recording/processes.rs), [`store/recording_payload_tests.rs`](../viewer/src/store/recording_payload_tests.rs) |
| How are requests cancelled and exact identities preserved? | [`live_source.rs`](../desktop/src/live_source.rs), [`live_source_tests.rs`](../desktop/src/live_source_tests.rs) |

For development checks use the [root README's Check section](../README.md#check).
The CI workflow runs `just check-root` and `just check-desktop`, with the persistence
package's tests in two jobs of their own and `just test-event-capacity` and
`just test-process-capacity` in another. The
[native verification record](../desktop/LIVE.md) distinguishes automated checks
from observations that still require an interactive Mac session.
