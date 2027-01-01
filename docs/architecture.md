# Flightdeck architecture

Flightdeck separates collecting the Mac's readings, keeping them, and drawing them. One
recording process, the collector, records the Mac into plain files, and the app draws every page
from those files. Closing the normal live window leaves the recording running.

Start with the [glossary](../GLOSSARY.md) for domain terms and the
[contributor guide](../CONTRIBUTING.md) for building and running the app.
[Recording research](recording-research.md) covers the wider design and capabilities
still to build. [The recording's files](recording-format.md) describes the format the recording
process writes and every reader decodes.

## Processes and data flow

```mermaid
flowchart LR
    Mac[macOS counters] --> Collector[recording process: collector --files]
    App[flightdeck app] -->|starts, restarts, stops at quit| Collector
    Collector -->|state changes, tick progress and cleanup results| App
    Collector -->|appends each second| Open[open files]
    Collector -->|seals each minute| Minutes[minute files]
    Collector -->|starts one per build| Builder[recording_build]
    Builder --> Periods[hour and day files]
    Collector -->|each second's processes| Worker[history worker: recording_build]
    Worker -->|once a minute, where the user turned one on| Private[histories of open files and sockets]
    Open --> Reader[the page's reads of the files]
    Minutes --> Reader
    Periods --> Reader
    Private --> Reader
    Reader --> UI[GPUI pages and Metal rendering]
```

The app starts the recording process as `collector --files PATH --until-input-ends`
([`recording_process.rs`](../desktop/src/recording_process.rs)). The app holds the process's
standard input and never writes it, so the kernel ends the input, and with it the process,
however the app ends. A default launch records into
`~/Library/Application Support/Flightdeck/recording`, and a launch given `--files PATH` records
into the files it names, outside the user's Flightdeck folder
([`live_launch.rs`](../desktop/src/live_launch.rs)).

A default launch adds `--process-history all`, so the recording process also keeps one
`recording_build` running as the history worker. Settings offers a history of open files and one
of sockets, both off until the user turns one on. The worker then reads what each process has open
and saves it once a minute beside the recording, apart from its files
([What can I find out about last night's transfer?](sensitive-detail.md#c4-controlled-descriptor-history)).

The process reads the Mac once a second without root. Its acquisition thread appends each
second to the open file, and its seal thread, once a minute, turns the open files into minute
files, starts `recording_build` as a process of its own to build the hour file of each ended
hour and the day file of each ended day, and deletes what the retention period no longer keeps
([`files_run.rs`](../collector/src/files_run.rs),
[`lifecycle.rs`](../recording_files/src/lifecycle.rs)). A run continues the recording across
restarts: each start recovers what the run before it left unsealed. One process records a
recording at a time, through the recording's lock.

The collector sends state changes on standard output. The desktop also requests
[tick progress and the last cleanup result](recording-format.md#retention). These repeat
independently so a missed notification can recover. A failed cleanup does not imply a
failed append. The files supply every reading of a page but the ones it shows
[between two seconds](#between-two-seconds). The bundle check verifies that
`collector` and `recording_build` are the only programs in `Contents/Helpers`.

After an exit, the app waits one second before restarting the collector. The wait doubles
after each successive exit up to 300 seconds. A run of 300 seconds resets it.
Three successive exits within ten seconds of startup stop recording until the user retries.
After ten seconds without a message beyond the greeting, the window reports the delay
([`recording_process_policy.rs`](../desktop/src/recording_process_policy.rs)). A first line of
another protocol, from a process of another build, ends that process. A Quit asks the process
to stop with SIGTERM, so it seals its last file, and kills its process group if it has not
exited within five seconds.

Both the foreground app and the agent [prepare the same recording](../desktop/src/live_launch.rs).
The collector opens it under an exclusive writer lock. Its retention period governs that
directory alone. Startup never searches for other recordings to stop, import or delete.

| Part | Responsibility | Starting point |
| --- | --- | --- |
| `model` | Shared data types and the App rule | [`model/src`](../model/src) |
| `collector` | macOS acquisition, process tracking and the recording process | [Collector guide](collector.md), [`collector/src`](../collector/src) |
| `recording_files` | The recording's format: its encoders, decoders, sealing, builds, retention and reads | [Format](recording-format.md), [`recording_files/src/lib.rs`](../recording_files/src/lib.rs) |
| `desktop` | Native lifecycle, the recording process's supervision, the page's reads, presentation and rendering | [Desktop guide](../desktop/README.md), [`desktop/src/main.rs`](../desktop/src/main.rs) |
| `scratch`, `sweep`, `tidy` | Test scratch directories, build output removal and the repository's own rules | [`scratch/src`](../scratch/src), [`sweep/src`](../sweep/src), [`tidy/src/lib.rs`](../tidy/src/lib.rs) |

The root Cargo workspace contains the recording core and tools. The desktop has its
own workspace and lockfile so UI dependencies stay separate. It depends on the core
through local path dependencies. The desktop may allocate. Its memory must be bounded by
the span of readings it holds rather than process uptime, as required by
[the coding style](coding-style.md). The collector's acquisition loop follows its
stricter startup-allocation rules.

## Collection boundaries

The acquisition thread owns process watches and startup-sized buffers. Between one-second
deadlines, kqueue wakes it for process lifecycle events. A delayed observation takes the tick
number of the deadline actually reached, so the ticks it missed stay missed rather than one tick
spanning them, and the collector never fills missed deadlines with catch-up reads
([`schedule.rs`](../collector/src/schedule.rs)). A missed tick is a gap in the recording.

Each IOReport and SMC reader owns the validity of its current reading. It invalidates that
reading before acquisition and exposes it only after the whole read succeeds. A returned
read error leaves that source unavailable for the tick, while other sources continue. The
reader retains its handle and buffers for the next tick; partial updates cannot escape as
fresh readings. A native call that hangs can still block the acquisition thread.

The process sends diagnostics through a fixed-capacity queue to an output thread of its own.
The producer never waits for the destination; overload loses reports with explicit counters,
so slow diagnostics do not control the recording's progress. The lines it tells the app go to a
pipe it never waits on: a line the pipe has no room for is dropped and reported, and the
recording goes on.

Every read of the recording checks its bytes and bounds before it uses them, and a file that
fails its checks is a gap over its seconds rather than a wrong reading
([The recording's files](recording-format.md), Every read checks its bytes and bounds). New
process and App GPU time remains unavailable because the inspected native client counters
cannot establish process-creation ownership. Machine GPU measurements remain supported. The
[collector guide](collector.md) explains these boundaries in detail.

## How a page reads the files

The page reads the recording's files on a background worker
([`live_files_work.rs`](../desktop/src/live_files_work.rs)). Only the first frame after the window
shows waits for it. A watch on the files the
recording appends to signals each time one of them grows and each time the recording opens or
removes one, and its wake reads the files, so a second reaches the charts as it lands
([`live_files_watch.rs`](../desktop/src/live_files_watch.rs)). Where no watch follows them, the
page reads them at its tick, every 250 ms. Only the charts a frame drew read the files, and
before the first frame every chart of the page does
([`live_files_projection.rs`](../desktop/src/live_files_projection.rs)). A page reaches back up to
a week from its newest second, subject to retention. A dashboard reads each second of a range up to
half an hour, and past it the coarsest level the recording keeps whose span is no wider than the
time one point of its widest graph stands for, so a week costs about as many points as an hour
(`board_level` in [`live_files_chart.rs`](../desktop/src/live_files_chart.rs)). At any range, a read
between two seconds that end a point of one of the graphs takes the newest second alone, for the
numbers beside them ([`live_board_rest.rs`](../desktop/src/live_board_rest.rs)). The page keeps a
reader for each level. It keeps the files of the levels it draws and, for half a minute, of the
range it left last, so that range shown again by then decodes nothing again
([`live_files_readers.rs`](../desktop/src/live_files_readers.rs)). The reads themselves are in
[`read.rs`](../recording_files/src/read.rs), and the lines of the whole Mac each come from one
function in [`lines.rs`](../recording_files/src/lines.rs), so every reader and every summary
reads a line the same way.

A hover shows what the charts already hold, in the page's next frame: the hovered second's
readings where the points are seconds, and the means over the point under the pointer where they
are spans. The files are read once the pointer rests, for what no point holds, such as This Mac's
facts and the sensors, which say the second they were read at until then. A read the pointer has
left behind is thrown away without reading the range again. A held second keeps the charts the page showed when it was held, which
keep the window they were drawn in, and shows the held second's reading from the files over them
until the user lets go ([`live_hold.rs`](../desktop/src/live_hold.rs)). File > Open Recording
draws the window's pages from another recording's files, from its newest second.

A drag on the strip of the whole recording reads one place after another, each as soon as the read
before it ends. While the pointer moves a range of five minutes or more, a read takes the charts
alone, in spans of ten seconds at least, and leaves out the shorter spans they draw at rest, the
second the range ends at and the processes. The page keeps the readings of the second it last read,
and says which it was. It reads the range in full once the pointer has rested for 120 ms or lets go
([`live_board_glance.rs`](../desktop/src/live_board_glance.rs)).

### Between two seconds

The recorder reads the Mac once a second. Where the user asks in Settings for the present numbers to
change two or four times a second, the app reads the Mac itself at the moments between, one or three
a second, and shows what it read until the recorder's next second arrives
([`live_files_between.rs`](../desktop/src/live_files_between.rs)). The recording, the charts, the
table of Apps and the menu bar take nothing from those readings.

One thread of the app holds the sources and reads them
([`between.rs`](../collector/src/between.rs)). Each moment of the second counts from the same moment
of the second before, so its rates tell of a whole second, as the recorder's do. It leaves the
sensors, the battery and the totals macOS keeps for a coalition to the recorder, since the sensors
take 46 ms to answer and the others change slowly or need the recorder's own history. Asking macOS
for every process takes most of a reading's time, and most processes rest, so it asks only for those
of the Apps that did anything in the recorder's last second, for those that just started, and for a
sixteenth of the others in turn. A reading the moment has none of keeps what the recorder's last
second said, and so does an App that rested in it, since the moment reads only some of its
processes. The thread reads only while the window shows the present, so a held or hovered second,
Settings, a hidden window and a recording the user opened each stop it.

## Hiding and restoring a window

A window macOS hides reads nothing: its page lets go of the watch on the files, and its charts
keep the seconds the files held before the hide. The frame that shows the window again draws
the files as read at the show, so the charts hold no second older than those the files held then.

Closing the user's own window leaves the app in the menu bar and the recording going
([`live_background.rs`](../desktop/src/live_background.rs)). The app then looks at the recorder once
a second in place of every 250 ms, unless the popover is open or the recorder is starting or ending.
It keeps what the window showed: its page, range, held second and what the files drew the pages
with. The window opened again, from the menu bar item or by opening the app, draws the pages with
that before its first frame, then reads the files as any shown window does. A window that showed a
recording the user opened shows the live recording when it opens again.

The menu bar item shows what [the user chose](../desktop/src/menu_bar_choice.rs), whether a window
is open or not ([`live_menu_bar.rs`](../desktop/src/live_menu_bar.rs)). The preferences keep the
choice, which each build reads as far as it knows it.

Its bars, rings and numbers show the mean of the last five seconds, which the recorder
[tells the app](../desktop/src/menu_bar_recent.rs) as it writes each second, so they read no file.
Once nothing was told for five seconds they show that nobody reads the Mac. Each is a
[layer](../desktop/src/menu_bar_strip.rs) that changes alone, since macOS draws a menu bar button
whole wherever its picture or its text changes.

Its graphs, and the parts of the Apps in a bar, take
[the same lines](../desktop/src/live_minutes_told.rs) where the recorder tells all they draw, which
is each reading of the whole Mac and the processor by App. They are drawn when it has told the last
second of their next points, once every five seconds for a new user, and macOS moves them in between
([Decision 6](chart-research.md#decisions)). Each draw keeps the seconds held that are still in
reach and takes in those told since. The app reads the live recording's files for the first draw, and
again only where the lines fall short: after a second it did not hear all of, over seconds that a
clock set back names twice, and for a new App large enough to draw, since the recorder names an App
by a hash and the files alone have its path.

Memory, power and disk by App come from the files alone, and where the user has one of them, so does
every graph. With one graph by App, the processor's counted, they are read once every ten seconds,
and less often with more or where a point stands for more seconds, down to once every 40. Each read
takes only the seconds after those it holds
([`onward.rs`](../recording_files/src/read/onward.rs)). The menu bar and the window read one set of
App colors.

A click on the item opens a [popover](../desktop/src/live_popover.rs), a window of its own that takes
the keys without bringing the app forward. It reads the last five minutes once a second while it is
open and nothing while it is closed. It opens once its first read is done, or after 200 ms where the
disk is busy. A press on its graph opens the live window holding that second, over the range the user
follows where the range they left it on lacks the second.

The app follows the recording process whether a window is open or not, so the item bears a warning
sign once the recording lacks readings or cannot save them
([`failing`](../desktop/src/recording_process_policy.rs)): six seconds after the last one, when the
process says that it cannot write, and from its exit until the next process reads. The popover gives
the words and offers the retry that a stopped recording waits for. A reading that macOS refuses and
an old file that could not be deleted cost no second, so the popover tells of them and the item bears
no sign.

## Running as a launch agent

launchd keeps the app running, and the app keeps collection running. The app runs from the user's
open until a Quit, with its window closed too, and launchd starts it again after a crash. A Quit
stays a Quit, and the app never starts at login or after a restart, since the user wants no
recording they did not open. The route is the one
[the trial](recording-research.md#running-as-a-launch-agent) chose: the app writes its own plist
and loads it with `launchctl bootstrap`, which needs no signature and survives an upgrade. The
plist goes to `~/Library/Application Support/Flightdeck`, never to `~/Library/LaunchAgents`, whose
plists launchd loads at every login (`man launchd`). A job loaded from elsewhere lasts until the
login session ends. Every launch that acts on the agent deletes the label's plist from
`~/Library/LaunchAgents`, where an earlier release wrote it.

**Which bundle is the user's app.** A bundle's identifier is who it is to macOS: Launch Services
routes an open to a running app of the same identifier, defaults keep a domain per identifier,
and the agent's label is the identifier. Only the bundle a release ships carries the release
identifier, `dev.flightdeck.desktop`. CI's desktop job packages it with `--bundle --release`, a
test build refuses to, and the release workflow checks it with `--bundle --check --release`.
Every other bundle carries `dev.flightdeck.desktop.build`, so a build never shadows the
installed app nor takes over its agent.

**The agent's plist.** It names the bundle's executable by its absolute path with `--agent`. It
carries the bundle's `LSEnvironment` as its `EnvironmentVariables`, since launchd applies no
`LSEnvironment`. It sends the agent's output to `~/Library/Logs/<label>.log`, which the agent
empties once it has passed 1 MiB, at its start and every minute while it runs, so the log holds at
most 1 MiB and a minute's output. It sets `RunAtLoad`, `KeepAlive` with `SuccessfulExit` false,
`LimitLoadToSessionType` Aqua, `ProcessType` Interactive, and `AbandonProcessGroup`, since launchd
kills what is left of a job's process group when the job ends, which would cut short a helper
still sealing what it holds. The agent ends its helpers itself: the recording process leads a
group of its own and the app ends it at its quit. Paths in the plist are absolute, since launchd
starts the agent in `/`, and hold no control character, which XML forbids or rewrites. A
registration may name files with `--files PATH`, so an agent under a check never records into the
user's own, and in a build that takes commands also `--control SOCKET`, by which the check drives
it.

**What the bundle asks of macOS's allocator.** `Info.plist` sets `MallocSpaceEfficient` in
`LSEnvironment`, so the allocator gives the pages of freed small blocks back at once. Otherwise
macOS goes on charging the app for them, about 45 MB with its window open or closed. `malloc(3)`
does not list the variable, and
[Apple's source](https://github.com/apple-oss-distributions/libmalloc/blob/main/src/malloc.c) says
that it trades some time for space. The recorder takes it over from the app that starts it. Side by
side on an M5 Pro it held 3 to 4 MB less with it, 24 where it held 28, and used the same 2.4% to
2.6% of a core. `flightctl --start` and `just r7` set it as well, since Launch Services sets nothing
for an app started from outside a bundle, so what they measure holds for the shipped app.

**What a launch does.** A launch is decided once, from what it asks of the agent, whether it
named any argument, and whether it runs from a bundle:

- `--agent` runs as the agent, `--agent-register` registers it and exits, and
  `--agent-unregister` undoes it and exits. Each is given alone, or the first two with
  `--files PATH` and `--control SOCKET`.
- A launch that named no argument, as an open from Finder or the Dock does, hands over to the
  agent.
- Every other launch runs in place, as before there was an agent, and leaves the agent as it
  was. That covers a launch from outside a bundle and one that asks for files, a page, a range
  or a timed run, which the agent's window would not show.

**Registering.** launchd reads a plist only at bootstrap, so the plist on disk is what launchd
runs only while the file never changes under a loaded job. Registering therefore writes the
plist only while launchd holds no job of the label:

- where launchd holds the job and the plist on disk is the one wanted, it kickstarts it, which
  starts a stopped job and leaves a running one alone;
- where launchd holds the job and the plist differs, it boots the job out, writes the plist and
  bootstraps it;
- where launchd holds no job, it writes the plist where it differs and bootstraps it.

A bootout that fails leaves the old plist, so the next registration sees the difference again,
and a failure after the bootout leaves no job, which the next registration bootstraps. From any
interruption, the next registration ends with launchd running the agent asked for. The plist is
written through a file of the process's own, created anew and never through a link, renamed over
it and kept with a sync of the directory. A registration that meets another's load of the same
plist succeeds. Both folders are found in the home folder the user's account names, which is
where launchd reads the login folder, whatever `HOME` says.

**Handing over.** Opening the app while the agent runs starts no process: Launch Services sends
the agent a reopen event, which shows its window. Otherwise the opened app brings the agent up:

- The release's agent is registered at any open, so a first open after a drag install makes the
  app an agent with no installer.
- Another identity's agent is only started where it was registered on request, with `just
  agent-register` or `--agent-register`, so opening a build never leaves a job nobody asked
  for. Where none is registered, the build runs in place.
- Where the agent cannot be brought up, the launch runs in place with the reason on its standard
  error, so the user still gets a window.

The opened app then posts the distributed notification `<label>.show` every 100 ms for at most
30 s. The agent replies `<label>.shown` once its window is up, and the opened app exits. Where the
window could not open, the agent shows a system alert with the reason and replies
`<label>.failed`, and the opened app exits with the reason. Where no reply comes, the opened app
shows an alert naming the agent's log. Any process of the user can post these notifications,
which can only bring the window forward or end an open early.

**The agent.** `--agent` runs the user's own window with no Dock icon and no window, the menu bar
item standing, and records as the app always does, on a timer of its own until the first window's
takes over. It opens its window on a reopen, from the menu bar item and on
`<label>.show`. A Quit exits with status 0, which `KeepAlive` leaves stopped. SIGTERM, which
launchd sends a job it stops at a bootout or a logout, quits the agent as a Quit does. Its handler
only writes to a pipe that the main run loop reads, and a handler, unlike an ignored signal, is
reset at an exec, so the helpers the agent starts still end on SIGTERM. An agent that cannot
start shows a system alert with the reason and Quit, which exits 0 and stays stopped, or Try
Again, which exits 1 for launchd to start it again once its 10 s throttle has passed. So a failing
start never loops unseen.

**Removing it.** `--agent-unregister` boots the job out and deletes its plist, and does nothing
where neither is there. Its log stays until a `zap`.

**The switch's cask.** Homebrew runs every `uninstall` directive but `signal` on `brew upgrade`
as well as on `brew uninstall`, and a failed postflight fails the install and reverts the app.
So no step may need the app's executable, which a user may have deleted. The release writes these
steps, read against Homebrew 7.0.15's `install_steps.rb`, `cask/artifact/abstract_uninstall.rb`
and `cask/upgrade.rb`:

```ruby
postflight_steps do
  run "/usr/bin/xattr", args: ["-cr", "{{appdir}}/Flightdeck.app"]
end

uninstall early_script: {
            executable:   "/bin/rm",
            args:         [
              "-f",
              "#{Dir.home}/Library/Application Support/Flightdeck/dev.flightdeck.desktop.plist",
              "#{Dir.home}/Library/LaunchAgents/dev.flightdeck.desktop.plist",
            ],
            must_succeed: false,
          },
          quit:         "dev.flightdeck.desktop",
          script:       {
            executable:   "/bin/launchctl",
            args:         ["bootout", "gui/#{Process.uid}/dev.flightdeck.desktop"],
            must_succeed: false,
          }

zap trash: [
  "~/Library/Application Support/Flightdeck",
  "~/Library/LaunchAgents/dev.flightdeck.desktop.plist",
  "~/Library/Logs/dev.flightdeck.desktop.log",
  "~/Library/Preferences/dev.flightdeck.desktop.plist",
]
```

- An install starts no agent, and the user's first open registers it, as after a drag install.
  Homebrew runs `postflight_steps` under `sandbox-exec` with `(deny mach-lookup)` and
  `(deny lsopen)`, so a step can neither load a job, where `launchctl bootstrap` fails with
  `5: Input/output error`, nor open the app. The `postflight` block runs outside the sandbox, but
  Homebrew deprecates it in favour of `postflight_steps`.
- `quit` runs before the bootout, so it finds the agent running, and the Quit it sends exits 0,
  which `KeepAlive` leaves stopped. Homebrew reopens after an upgrade only an app its `quit` found
  running, so an upgrade opens the new version, whose open registers the agent again and shows its
  window. A bootout before `quit` would leave `quit` to find the agent only while launchd's
  SIGTERM is still ending it, so the reopen would depend on that race.
- `early_script` deletes the plist, and the one an earlier release left where launchd loads it
  at login, and `script` unloads the stopped job, so an uninstall leaves nothing for launchd to
  start.
- Both uninstall scripts run programs every Mac has, with `must_succeed: false`, so neither a
  deleted app nor a missing session fails an uninstall or an upgrade. `uninstall delete:` would
  run `rm` through `sudo`, and `uninstall trash:` would move the plist to the user's Trash at
  every upgrade.
- There is no `uninstall launchctl:`, which runs `launchctl` through `sudo` and so asks for a
  password at every upgrade.

These steps ran through `brew` on 2026-12-18, from a local tap over the 0.5.0 bundle. The install
left no job, plist or process, and the first open registered the agent with one collector. Two
upgrades, one with the window shown and one with the agent hidden, each quit the agent and
reopened the new version, with one collector and its window. The uninstall left no job, plist,
app or process, and kept the recording.

**What the tests reach.** Registration and the handover talk to launchd, the notifications and the
alerts through ports whose fakes keep the jobs launchd holds, so the check never loads a job, writes
the user's plists or shows an alert. `just agent-check`, which CI runs, holds the launchd adapter
and the handover to the real launchd with a test build's agent, through a crash, a Quit, an open and
an unregistration. The alerts, which wait for a press, are observed by hand with a test build
registered with `just agent-register`. A plist bootstrap and bootout leave no launchd override:
`launchctl print gui/$UID` lists the same disabled services before and after.

## Why the window does little work

The page reads only what it shows. A hidden window reads nothing, a chart out of view reads
nothing, and a chart reads about as many points as it has pixels to draw, from the summaries the
seal and the builds wrote once, rather than every second of its range. A second reaches the
charts when the watch wakes the page, not at a poll of the recording. The
[window-resume performance report](window-resume-performance.md) holds the protocol that
measures a show, a range switch, a navigation and a hold.

## Where to trace a change

| Question | Source and behavioral checks |
| --- | --- |
| Who starts, restarts and stops the recording process? | [`live_launch.rs`](../desktop/src/live_launch.rs), [`recording_process.rs`](../desktop/src/recording_process.rs), [`recording_process_policy.rs`](../desktop/src/recording_process_policy.rs), [`recording_process_tests.rs`](../desktop/src/recording_process_tests.rs), [`recording_process_policy_tests.rs`](../desktop/src/recording_process_policy_tests.rs) |
| What does the recording process write and tell the app? | [`files_run.rs`](../collector/src/files_run.rs), [`lifecycle.rs`](../recording_files/src/lifecycle.rs), [`files_state.rs`](../collector/tests/files_state.rs), [`files_kill.rs`](../collector/tests/files_kill.rs) |
| How does the app become launchd's agent, and hand an open window to it? | [`agent.rs`](../desktop/src/agent.rs), [`agent_tests.rs`](../desktop/src/agent_tests.rs), [`agent_handover.rs`](../desktop/src/agent_handover.rs) |
| What survives closing the window? | [`live_background.rs`](../desktop/src/live_background.rs), [`live_background_tests.rs`](../desktop/src/live_background_tests.rs) |
| When does a page read the files, and which charts read them? | [`live_files_chart.rs`](../desktop/src/live_files_chart.rs), [`live_files_watch.rs`](../desktop/src/live_files_watch.rs), [`live_files_chart_tests.rs`](../desktop/src/live_files_chart_tests.rs), [`live_files_watch_tests.rs`](../desktop/src/live_files_watch_tests.rs) |
| Which lines does a chart draw? | [`live_files_projection.rs`](../desktop/src/live_files_projection.rs), [`read.rs`](../recording_files/src/read.rs), [`lines.rs`](../recording_files/src/lines.rs), [`live_files_projection_tests.rs`](../desktop/src/live_files_projection_tests.rs) |
| What does a held second keep, and what lets it go? | [`live_hold.rs`](../desktop/src/live_hold.rs), [`live_files_hold_tests.rs`](../desktop/src/live_files_hold_tests.rs), [`live_hold_input_tests.rs`](../desktop/src/live_hold_input_tests.rs) |

For development checks use the [contributor guide’s Check section](../CONTRIBUTING.md#check).
The CI workflow runs `just agent-check` and `just check-desktop` in one job, and
`just check-root`, `just desktop-lint`, `just descriptor-check` and
`just test-recording-capacity` each in a job of its own. The
[native verification record](../desktop/LIVE.md) distinguishes automated checks
from observations that still require an interactive Mac session.
