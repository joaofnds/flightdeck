# Flightdeck desktop

The Rust/GPUI desktop client draws every page from the recording's files through the
`recording_files` crate. Its visual reference is the approved web prototype v30. The UI has its own Cargo workspace
and lockfile; the recording backend is a local path dependency.
The [architecture guide](../docs/architecture.md) maps the processes and reading
paths, explains window restoration and links each responsibility to its source.

```sh
just dev
```

`just dev` builds the helpers and the app, packages them, checks the bundle and opens it,
with the tools `mise.toml` pins, as the [build instructions](../CONTRIBUTING.md#native-desktop-app)
describe. The bundle contains the app, its helpers `collector` and `recording_build`, and
artwork. Packaging fails if a helper is missing. The bundle can move outside the checkout.

Every launch records through one recording process, the collector, which the app starts as
`collector --files PATH --until-input-ends`, so the process also ends when the app does. A
default launch records into `~/Library/Application Support/Flightdeck/recording` and draws every
page from those files. Only one recording process records a recording at a time. The status
line says when the recording is starting, paused, restarting after a failure or stopped, and
offers Retry once it stops.

If cleanup is pending or failed, open Settings and look under Recording. The last pass
shows how many expired files it removed and how many it could confirm remain. An unknown
count means the pass could not check every candidate. A shorter retention period hides
expired readings on the next query. Reclaiming the space can take several minutes or
longer, since one pass removes at most 4,096 files and mixed files keep their newer ticks.

The app starts the helpers built beside it, so after `just bundle`,
which builds the app and its helpers into `target/release`, the following commands run from the
repository root:

```sh
target/release/flightdeck
target/release/flightdeck --files /tmp/flightdeck-files
```

`--files PATH` records into the files PATH names and draws from them, and refuses a path inside
the user's Flightdeck folder once every link in it is followed. Such a window is not the user's
own: it quits with its last window unless a control socket drives it, keeps no preferences, and
leaves the user's recording alone.
File > Open Recording opens another recording read-only, and the window opened again after it
closes shows the live recording.

Whoever works on the app can drive it without the screen. The `automation` feature builds
that in, and it is on by default, so every build takes commands but the bundle's, which
`just bundle` builds without default features. The app a release ships therefore answers no
control socket, and no bundle takes the release identity from a build that would. With
`--control SOCKET` the window opens hidden and answers one command
per line on that Unix socket with one JSON line. `flightctl` sends them, and waits up to
five seconds for the socket of an app that is still starting. `show` puts the window on the
screen for whoever wants to watch the commands at work.
`just desktop-automation` builds the app, `flightctl` and the helpers the app starts beside it.
`flightctl --start FOLDER` starts the app with a hidden window, recording into `FOLDER/recording`,
taking commands on `FOLDER/control.sock` and writing its output to `FOLDER/flightdeck.log`. It keeps
the page, the range, the window's place and the arranged dashboards in `FOLDER/preferences.json`, so
a second start in the same folder opens as the first was left. It answers the socket and the app's
pid, then the replies to any commands given with it, and leaves the app running, so later runs drive
it through `--socket` until `quit`. It refuses a folder whose app still takes commands, and a folder
whose socket path is longer than macOS allows. Remove the folder once the app has quit:

```sh
just desktop-automation
target/debug/flightctl --start /tmp/fd --command help
target/debug/flightctl --socket /tmp/fd/control.sock \
  --command 'navigate battery' --command state \
  --command 'screenshot /tmp/fd/battery.png' --command quit
```

Starting the binary by hand, `flightdeck --files FILES --preferences FOLDER --control SOCKET`, does
the same.

`state` reports the route, the selected and hovered seconds, the live status, recording
health and retry availability as shown in the window, the
viewport, the scroll position, Settings state and animation counters. Under `plot_axes`, each
drawn plot reports its fixed `left` and `right` edges in window points and the last painted
`limits` of each value axis as `[minimum, maximum]`. Under `incident`,
`sequence` identifies the latest selection, `active` and `pending` describe the worker and
`status` gives its display text. `replaced` counts pending selections superseded before
they ran. `discarded_pages` counts pages completed for obsolete requests.

After navigation, wait until `files_work.published` matches the requested route and
`files_work.pending` is false before reading the new page. This includes the chart check
after process group coverage arrives. Check `error` if the page fails to load.
`worker_reads` counts page jobs started and `watch_joins` counts waits for stopped
file watchers. Both counters cover the whole app process. The app checks that both
operations run off the main thread.

`show` shows and
focuses this window as a click on the menu bar icon does, so once `profile-resume` has run it
starts a measurement epoch; `minimize` minimizes it. Each answers once macOS reports the
window shown or hidden, so a `state` sent next reads `window_visible` as the command left it,
and answers an error where macOS reports nothing in five seconds. `close` closes the window as its close
button does. The app goes on recording with no window, and answers every command but `show`,
`menu-bar`, `quit` and `help` with `the window is closed; open it with show`. `show` then opens
the window again on the page, the range and the hold the closed one was left on. A controlled
app puts no item in the menu bar until `menu-bar` puts it there and answers whether it stands in
the bar and the titles of its menu. `menu-bar click` clicks the item as a left click does, and
`menu-bar pick TITLE` picks an item of its menu, such as `menu-bar pick Quit Flightdeck`. Each
reaches the app through the item's own button and menu, and one that shows the window answers
once macOS reports it shown. `rows` lists the page's rows, which
`reveal ROW_KEY` scrolls to the top. `page` answers what the page shows as data, so reading a
chart, a ranking or a card takes no screenshot: the range and the second the window shows,
then every row in the window's order, each with its `key`, its `kind` and what its view draws.
A row's `charts` give each chart's reading and each line's reading at the shown second, its
`readings` give a card's labelled readings, and its `rankings` give each ranking card's Apps
in the card's order. A row of the process group table gives the group's name, its instances,
null where macOS refuses its processes and gives only their coalition's totals,
and each column's reading. The open App picker answers its search, the line beside it and its
headings in one row, then a row for each App it lists, with the App's key under `app`. The open
Process group picker answers its `choices`. While a chart's Data table is open, `table` gives
its chart, headings and rows. A row's `cells` distinguish the selected value, sample mean and
peak. Its `detail` gives the latest reading and its age in Live, describes what a sample
represents and gives the completed time-weighted means when available. `highest_second` gives
the peak's wall second. `highest_tick` also names its `run` (16 bytes), `part` and `tick` so two
readings in the same `second` can be told apart. Both are null without an identified peak.
`chart PANEL_ID` answers every point the chart of that `id` draws across the range: the seconds
it stands for and each line's reading there, in the order of `lines`. A chart of states answers
each of its cells the same way. It refuses a chart no row of the page draws, such as one inside
a folded section.

`reduce-motion on` stops live chart motion in the driven app. `reduce-motion off` restores
the macOS preference. Neither command changes system settings. In `state`, `reduce_motion`
reports the effective preference and `motion_frames` counts plot renders that requested another
animation frame. Several plots can render in one window frame. `sliding_seconds` gives the
distance each moving line chart has left to travel in its last render, in seconds of chart
time. An early reading can carry up to one unfinished second into the next slide. A stopped
chart leaves the list. `gliding` gives the points left to travel now for each line chart a
macOS layer carries, which requests no animation frame. The window draws every step itself
while the pointer is over a chart or something lies over the page.
A named action does what a press on its control does and takes no coordinates. While Settings
or the process search stands in the page's place the window draws none of the page's rows, so
`page` lists none, `chart` refuses, and an action on the page refuses and names the command
that leaves. `picker app` and `picker process-group` open a picker of the Apps page, and refuse
on a page that shows no such picker, and `picker none` closes whichever is open. Over the open
App picker, `search-apps TEXT` leaves the search field holding the text,
`sort-apps COLUMN` presses a heading, so a second press on the column the Apps are sorted by
turns the order around, and `open-app APP_KEY` presses the row of the App with that key. On
a dashboard the three work the table of Apps the page shows, whose columns are `app`, `cpu`,
`memory`, `disk`, `power` and `processes`. There `open-app` opens the App into its programs,
or into its processes where it is one program, and closes it, `open-program PROGRAM_KEY`
does so for the row of a program whose key `page` gives under `program`, `search-apps` fills
the table's Find field, and `list apps` and `list programs` press the table's two lists.
`single-out APP_KEY` presses the App's name, so the graphs by App color it alone, a second
one on the same App or `single-out none` shows them all again, and `page` gives its key
under `singled`. On a dashboard `page` answers one row, with each chart's reading, lines and
facts under `charts`, and the table's list, order, search and rows under `apps`, where
`depth` counts the rows opened over a row and `process` gives the key of a process.
`pick-process-group GROUP_KEY` shows the histories of the group with the key its row answers
under `group`, and `pick-process-group all` shows every group again.
`open-ranked-app APP_KEY` presses the row of the App with that key in a ranking card the page
shows, which opens that App on Apps at the second the ranking read.
`process find` presses Find process on Apps, or Processes on a dashboard's table, and
`process of PROCESS_KEY` presses the table's row of a process, which opens the search at its
card. While the process search is open `page` answers under `process` the stretch it
searches, its text, the controls it shows, then its notice, the results it lists or the card
of the process picked from them. `process search TEXT` leaves the search field holding the
text, `process open PROCESS_KEY` presses the result with the key it answers under `process`,
and `process` with a word of `controls` presses that control: `apps` goes back to the page
behind, `results` to the results, `whole-range` searches past the held second, `all-groups`
past the picked group, and `retry` reads again.

With a second held, `page` reports the process card's `process.detail.memory`.
`resident` and `footprint` give the displayed readings. `resident_bytes` and
`footprint_bytes` give exact byte counts, including zero, or null for each
missing reading. Both are unavailable if the selection has no sample or more
than one at that tick. Without a hold, `memory` is null.

The held card also includes `process.detail.network`.
In a [network trial](../docs/recording-research.md#c5-process-network-bytes),
the rows show bytes received and sent in the interval ending at that tick.
Loopback, other interfaces and unknown interfaces have separate rows.
“Reported sockets only” means macOS may have omitted other traffic. “Partial”
means some of the reported sockets also lack comparable readings. “Unavailable”
has no rows. A measured zero has rows with `0 B`. Without a hold the field is null.

For a single process sample, `process.detail.transfer` reports disk writes,
the number of matched connections and measured bytes left unattributed in
each direction. Unavailable totals stay unavailable. The reply never includes
peers or connection intervals. The [six-hour replay](../docs/sensitive-detail.md#c7-six-hour-transfer-replay)
opens a day of history and holds the highest Send reading in the Network
throughput table before opening process search.

`section SECTION open|closed` unfolds or folds the section with that id, which its row answers
under `section`. `line PANEL_ID hidden|shown LINE_NAME` hides or shows a line of a chart.
`table PANEL_ID` opens a chart's Data table and `table none` closes it, and over the open table
`hold-highest ROW_NAME` holds the second the row's highest reading was read at.
`hover PANEL_ID SECOND` moves the pointer over that second of the chart. As Live advances,
the next reading to pass under the pointer becomes the hovered one. Use `hold SECOND` to
keep a particular reading. `hover none` takes the pointer out of the window. The window draws
only the charts in view, so it refuses a chart below them and names the row for `reveal`.
`hold SECOND` holds a second as a click on a chart does, and
`drag-range PANEL_ID FROM_SECOND TO_SECOND` shows the stretch between two seconds as Shift-dragging
over the chart does. Each refuses a second outside the range the charts show.
`step back|forward` moves one chart point left or right, as the arrow keys do.
On a summary chart, narrow the range to an hour or less to step by single seconds.
`page` answers the preview under `step_second`. `step hold` holds that second, as
Enter does, and `step end` leaves it, as Escape does.
`range MINUTES` shows that many minutes, `range less|more` presses a step of the picker's custom
range, and `range reset` returns to the last 15 minutes, or to fewer where the recording is
younger or keeps less. `page` answers under `range_resets` whether another range is shown, beside
the minutes shown under `range_minutes`.

Drag across a line chart with one-second readings to compare two points. The clock stops
following Live while you drag. Each visible line shows the earlier reading, the later one
and the change between them. A change in a percentage is in percentage points (pp).
Missing or incomplete readings leave the change unavailable. Drag either edge to adjust
the selection. On a focused line chart, hold Shift and use the left or right arrow
to start or extend a comparison. **Clear** or Escape resumes Live if it was following
when you started.
Choose **Zoom** for a selection of at least five seconds. Shift-drag zooms directly, as
does dragging on a summary chart, a state timeline or the CPU heatmap.

The picker offers 6 hours, 1 day and 7 days when the recording keeps that much
history. The default retention is one day. Custom ranges stop at a week or the
retention period, whichever is shorter. Choosing a range leaves retention unchanged.

For private checks, `range extended` in a controlled window or a
`flightctl --recording` session adds a 30-day choice and raises the custom limit
to 90 days, still subject to retention. This applies only to that session.

Open the picker to move half a window Earlier or Later, go back a full
Previous interval, or zoom around the selected reading. To pin an instant, enter
local time as `YYYY-MM-DD HH:MM:SS` and press Return or Go. For a repeated hour
the picker asks for the UTC offset, for example `2026-10-25 02:30:00 +0200` in
Madrid. Escape dismisses the picker. Use the latest-reading button to follow Live.

- `range menu` opens the picker or reads its current error if already open.
  `range input YYYY-MM-DD HH:MM:SS [±HHMM]` replaces and focuses the field.
  Send `key enter` to submit it.
- `range at UNIX_SECOND` pins an instant, including either occurrence of a repeated local time.
- `range previous` moves back one full interval. `range pan SIGNED_SECONDS` moves the
  interval and the pin together, stopping at either end.
- `range zoom-in` halves the duration and `range zoom-out` doubles it. Both keep the
  pinned reading. `live` follows the newest tick again at the chosen width.

On a dashboard the picker's field takes words instead: a length such as `2h` or
`past 30 minutes`, two times such as `14:00 - 15:30`, one time, `yesterday` or `all`. `range
input WORDS` types them once `range menu` has opened the list. `range back|forward` returns to the
ranges shown before, `range earlier|later` moves the range by half its length, and `range
narrower|wider` halves or doubles it, as Command-Z, Shift-Command-Z, the arrow keys, plus and
minus do. `page` answers under `range_moves` which of them lead anywhere, and the others are
refused.

The strip above the dashboard draws the processor's use over the whole recording, or over its
newest seven days where it is kept for longer, and marks the range the charts show. `strip pick
FIRST_SECOND LAST_SECOND` drags across it, `strip start|end UNIX_SECOND` drags an end of the
marked range, `strip move SIGNED_SECONDS` drags the range itself and `strip center UNIX_SECOND`
presses beside it, each with the presses a pointer would make. One that would take hold of
another part is refused. `page` answers under `strip` the seconds the strip covers, how often it is
read again and where it stands in the window.

`edit begin` edits the dashboard shown as its Edit button does, in a window at least 1000 points
wide, and `edit done` or `edit cancel` ends it. `edit add ID` adds a graph, `apps`, the table,
`flow`, where what they used went, `happened`, what stood out, `this-mac`, the Mac's facts, or
`sensors`, every temperature sensor, and `edit remove ID` takes one off. `edit drag ID COLUMN ROW`
drags a module to a place and `edit size ID COLUMNS ROWS` drags its corner, each with the presses a
pointer would make, and answers where the module came to stand, which the others can keep from where
it was dragged. `edit hold ID COLUMN ROW` drags as far and lets go only at `key escape`, which puts
it back, so a picture can show a module on its way. `edit focus ID` gives one the keyboard, whose
arrow keys then move it, with Shift size it, and Delete removes it, as `key right` and `key
shift-right` press them. `edit undo` takes the last change back and `edit reset` puts back the
arrangement Flightdeck ships. `page` answers under `modules` where each module stands, and under
`edit` which one has the keyboard and how many changes undo can take back, or null while no edit is
under way.

The Simple page shows one part of the Mac at a time, and `part NAME` picks one from its list, as
a press on it does. `page` answers under `simple` the sentence over the chart, the lines under it
and each part with its reading.

Where it went stands on the Simple page and on any dashboard given it, where `part NAME` picks what
it splits. `page` answers under `flow` that part and each App with its reading, the busiest with
its programs, or null where the page has no such module or the recording does not have the part by
App. It speaks of the range or of the second held, never of the one under the pointer.

What happened lists the stretches of the range in which something stood out, the newest first: an
App that used four cores or more, a busy disk or network, memory that grew by 4 GB within five
minutes, the fans, and forty minutes or more at rest. A minute that was mostly not read ends a
stretch. `page` answers under `happened` when each began, how long it lasted and what it was, or
null where the page has no such module. `happened N` shows the stretch in place N of that list, from
0, in every graph, as a press on it does.

This Mac names what the Mac is and gives each reading that is one number, such as the time since it
started, its swap or the battery's charge cycles, at the second the page shows. `page` answers them
under `this_mac`, or null before the first reading.

Temperature sensors lists what every sensor read at that second, the hottest first, by the four
characters macOS names it by, since those do not say where in the Mac it sits. One that could not be
read shows a dash. `page` answers them under `sensors`, or null where the page has no such module.

Use the long chart to locate an interval. Zoom to an hour or less for exact App
and process group peaks or coverage of a whole group over the interval. Pinning
a reading still gives that tick's detail on a longer chart.

`settings` opens Settings, which `navigate ROUTE` leaves, and while it is open `page` answers
under `settings` whether the fans move, whether the control that resets that shows, and the
period the recording keeps its readings for, with the line Settings draws of the last cleanup
under `cleanup` and the two it draws of the live recording of this run under `progress`.
`animate-fans on|off` leaves the switch on or off
and `animate-fans reset` presses the control that resets it. `retention less|more` presses the
control before or after the period's amount, and `retention minutes|hours|days` states the period
in that unit. A window opened with `--files` keeps what is set in it only where `--preferences
FOLDER` names a folder for it, while a period is saved to the recording the window shows.
`retry-recording` presses Retry recording, which the window shows beside the notice of a
recording that stopped. `page` answers that notice under `recording`, with whether the window
draws the retry beside it, and under `notice` the window's own notice, such as why a folder did
not open as a recording. `state` answers the recording's notice too, under `recording_status`.
`open-recording PATH` opens the recording in the folder at `PATH`, as File > Open Recording does
once the user picks that folder. `PATH` is the rest of the line, so it may hold spaces, and it
must be absolute. Where the folder does not open, the reply's error is the notice the window
then shows. An action refuses a control the page does not show, such as a heading of a closed
picker.
`hovers` reports the latest 64 chart hovers, oldest
first, each with its page, its second and `complete_ms`, the time the app measured from
handling the pointer move to the page holding that second's complete readings. It is null
for a hover that ended, or whose read failed, before then. `count` counts every hover since
launch. The socket answers at the window's own pace, so its round trip cannot time a hover.
Pointer commands take window coordinates in points. `scroll-x X Y DELTA_X` sends a
horizontal wheel delta to inspect tables wider than their viewport. A screenshot renders
GPUI's frame offscreen at its scale factor, so it leaves out the fan animation, which is a
surface of its own, and the window draws the charts itself for it. The socket screenshot waits
up to five seconds for the readings and reports in `settled` whether they arrived.
`capture PATH` saves the shown window as it stands on the screen, with the fans and the gliding
charts, at once and without waiting for readings. It refuses a hidden window. Builds without the feature refuse `--control`.

A driven window records the live Mac, whose readings differ on every run. Where a check must
name the readings it expects, write a recording that states them and open it by command.
`recording_write` writes one from a text of statements, which
[`recording_files/src/stated.rs`](../recording_files/src/stated.rs) lists: the seconds, the
whole-Mac readings of each by name, and the processes each read with what they used. The window
then shows those readings. To replay sleep in a single run, replace a `second`
line with `wake WALL_SECOND`, skipping at least one second. The awake clock
advances by one second. The first reading after wake has no rate.

```sh
cat > /tmp/stated.txt <<'TEXT'
cpus 1 1
second 1700000000
second 1700000001
reading cpu_user_ticks.0 30
reading cpu_system_ticks.0 0
reading cpu_nice_ticks.0 0
reading cpu_idle_ticks.0 70
reading cpu_user_ticks.1 60
reading cpu_system_ticks.1 0
reading cpu_nice_ticks.1 0
reading cpu_idle_ticks.1 40
process 100 alpha /Applications/Alpha Two.app
usage user_ns 500000000
TEXT
cargo run --locked -p recording_files --bin recording_write -- \
  --readings /tmp/stated.txt --output /tmp/stated-recording
target/debug/flightctl --socket /tmp/fd/control.sock \
  --command 'open-recording /tmp/stated-recording' --command 'chart live-cpu'
```

A CPU's busy share is read from its four tick readings together, and a level's from every CPU
`cpus` counts, so the chart above reads 45% for all cores, 30% for Performance and 60% for Super.
The first second of a run has no share, since a share is a change from the second before.

A check that only reads a saved recording needs no app. `flightctl --recording PATH`
asks the recording's pages with no app running, no window and no socket. It starts the
`flightdeck` beside it with `--read PATH` for the run, which answers one command per line of its
standard input with one JSON line and ends with the input, and it never writes to the recording.
The pages show the recording as a window that opened it does, as recorded and from its newest
second. They take the commands that read a page or change what it shows, which `help` lists
there, and refuse by name those that need the running app, such as `quit`, `click`, `screenshot`
and `retention`:

```sh
target/debug/flightctl --recording /tmp/stated-recording \
  --command 'navigate cpu' --command 'hold 1700000001' --command page
```

A build without the feature, as the bundle's is, refuses `--read`.

### A dashboard from a description

The Everything page draws what [src/live_board.json](src/live_board.json) describes.
[src/live_board_more.json](src/live_board_more.json) describes the graphs Flightdeck ships that the
page leaves out, which a description can place by their ids. One no module shows asks the recording
for nothing. The pages Apps, Memory, Disk and network, and Heat and power, whose routes are
`apps-dashboard`, `memory-dashboard`, `disk-dashboard` and `power-dashboard`, place those same
graphs as [src/live_board_apps.json](src/live_board_apps.json),
[src/live_board_memory.json](src/live_board_memory.json),
[src/live_board_disk.json](src/live_board_disk.json) and
[src/live_board_power.json](src/live_board_power.json) describe.
`dashboard PATH` shows another description there until the window closes, so a graph can be tried
without a build. It works in a running app and over a saved recording:

```sh
cat > /tmp/mine.json <<'TEXT'
{
  "graphs": [
    {"id": "waits", "title": "Disk waits", "lines": [
      {"reading": "storage.read_mean_ms", "name": "Read"},
      {"reading": "storage.write_mean_ms", "name": "Written"}]},
    {"id": "memory", "title": "claude memory", "reading": "footprint_bytes", "by": "process",
      "named": "claude"},
    {"id": "wrong", "title": "Page errors", "reading": "page_errors"}
  ],
  "modules": [
    {"show": "board-cpu", "column": 0, "row": 0, "columns": 7, "rows": 12},
    {"show": "apps", "column": 7, "row": 0, "columns": 5, "rows": 18},
    {"show": "waits", "column": 0, "row": 12, "columns": 4, "rows": 6},
    {"show": "memory", "column": 4, "row": 12, "columns": 3, "rows": 6},
    {"show": "wrong", "column": 0, "row": 18, "columns": 4, "rows": 6}
  ]
}
TEXT
target/debug/flightctl --recording /tmp/stated-recording \
  --command 'navigate everything' --command 'dashboard /tmp/mine.json' --command page
```

A module names what it shows, a graph's id, `apps` for the table, `flow` for where what the Apps
used went, `happened` for what stood out, `this-mac` for the Mac's facts or `sensors` for every
temperature sensor, and where it stands on a grid of 12 columns. A description may place the graphs Flightdeck ships by their ids, and gives its
own ones other ids. A graph draws one of these:

- One `reading` of the whole Mac, or up to three `lines` of one unit. `"mirrored": true` draws the
  second of two below zero. `"stacked": true` stands up to four on each other, the first lowest, for
  the parts of one whole. `"states": true` gives each of up to five its own row, filled by the
  state it was in, and takes the memory and thermal pressure, the fans and the battery's power.
- One `reading` of processes `by` `app`, `program` or `process`, stacked, with at most `apart` of
  them on layers of their own, eight where the description gives no number. The stack ends at the
  sum of what they read, or at the reading of the Mac that `whole` names. `named` keeps the
  processes whose App or program shows a name that holds its text, in any case, and takes no
  `whole`.

- `logical_cpu_percent` `by` `core`, as a row for each core that is brighter as the core was busier.

`facts` lists up to four readings of the whole Mac for the row under a graph, and `help` says what the
graph shows. The names of the whole Mac's readings are those `line_of` takes in
[src/live_files_projection.rs](src/live_files_projection.rs), where `storage.` and `battery.` start
those of the disks and the battery and a number ends those the Mac has several of, such as
`load_average.0`. Those of processes are `MEASURES` and
`ROW_MEASURES` in [summary.rs](../recording_files/src/summary.rs). A reading's unit comes with it.

A graph of processes asks the recording for itself, after the others have drawn, unless it is one
`by` `app`, not `named`, of a reading the table has a column for, which are the `TABLE_MEASURES` of
[src/live_files_board.rs](src/live_files_board.rs). `page` says `awaited` on such a graph
until then, and on one no read has drawn, as one out of view. One that waits half a second says
`Loading`.

A graph whose description is wrong says why in its place. `page` gives the words that stand in a
graph's plot as its `notice`.
A description that cannot be laid out, such as one where two modules overlap, is refused whole and
leaves the page as it was.

### Controlled descriptor replay

With `just desktop-automation`, check a single held process after it exits.

```sh
target/debug/flightctl --descriptor-trial both --command page
```

Choose `files`, `network` or `both`. Each invocation starts a private child
with a file, a Unix socket, a TCP listener and a loopback connection. It takes
one sample, stops the trial and waits for the child to exit before opening
its saved process card. It accepts only one `page` command and refuses to
retain scratch data. It takes no PID or recording path.

Read `result.process.detail.descriptors`. A file count includes local sockets.
A network count includes listeners. Coverage describes the whole scan.
An off or unavailable choice has no count. No command reveals a path,
address or port. The installed bundle excludes the trial.

To check historical readings and withdraw each permission independently,
run both commands. Each creates its own recording.

```sh
target/debug/flightctl --descriptor-trial history --command page
target/debug/flightctl --descriptor-trial history-revoke-network --command page
```

The ordinary collector detects the children and their events. Its sweep
covers the Mac. The trial keeps only the controlled processes, their
events and per-core CPU ticks. It scans descriptors only for enrolled
children and uses a shared executable name in the scratch recording.

The second child starts on tick 2. On tick 5 it exits after the ordinary
sample and before the file and socket scan. The trial checks that both
sources report the child gone. The tracker sees the exit on tick 6, before the
trial reaps the child. Check that `second_start_ticks` is `[2]` and
`second_exit_ticks` is `[6]`. Both children exit before the desktop
opens the recording.

| Hold under `result` | First child, files / listeners | Second child, files / listeners |
| --- | --- | --- |
| `before_start` | 5 / 1 | Absent |
| `first_before`, `second_before` | 6 / 2 | 12 / 8 |
| `gap` | No descriptor scan | No descriptor scan |
| `first_after`, `second_after` | 7 / 3 | 13 / 9 |
| `before_scan` | 8 / 4 | Present, No observation |
| `at_exit` | 9 / 5 | Exited, No observation |
| `after_exit` | 10 / 6 | Absent |
| `continued` | 11 / 7 | Absent |

When only the first child appears, the command also checks that the
search refuses the second child's key. `second_revisited` returns to
`second_after` and `revisited` to `first_before`.

With the first card still open, `history` revokes access to files and local
sockets. `history-revoke-network` revokes access to Internet sockets instead.
Check `withdrawn` on that card and `second_withdrawn` on the second child's
later card. The revoked source should report only `Denied`. The other source
should keep its original counts.

The trial then closes the desktop session and reloads the surviving
permission from disk. Under `reopened`, `first_before` and `second_after`
should match `withdrawn` and `second_withdrawn` respectively.

To check the exact rows on those cards, use the debug automation build.
GPUI records the locations of the reveal controls only in debug builds.

```sh
target/debug/flightctl --descriptor-trial details --command page
```

Each child reports its own open handles to the parent over a private socket.
The children only add files and listeners, so the earlier lists are prefixes
of the final ones. After both children exit, the trial presses Reveal files,
Reveal sockets and Next descriptors in the headless window. It checks the
held second, boot and kernel ID, then checks each rendered row against the
expected descriptor number, path, endpoints and TCP state. The public page
must report only counts and coverage for the descriptors and stay unchanged
during every reveal.

`first_verified_ticks` and `second_verified_ticks` list the holds that matched.
The final entries revisit ticks 2 and 4. `no_observation` lists tick 3 for both
children and ticks 5 and 6 for the second child. Those cards must offer no
reveal. The command reports a mismatch without printing either list.

### Timed windows

Timed interactive live windows accept `--seconds 1..1800`. Run
`target/release/flightdeck --files /tmp/flightdeck-files --seconds 900`
to observe a full fifteen-minute history interval in the window, or use `1800` to
observe a second interval. When its time is up a timed live window prints one JSON line of
what it saw, with the `hovers` report under that name, so a build without the `automation`
feature also shows how long the hovers made in it took. A timed window and a window under the
control socket each need `--files`, so neither records into the user's own recording.

The app reads the retention setting from its recording and defaults to one day.
It leaves other directories in Application Support untouched.

A default launch keeps running once its window closes, with no Dock icon, so collection goes on
and no reading is missed. Its item in the menu bar brings the window back, as does opening the
app again, and a right click or Control-click on the item opens a menu with Quit. Quit asks the
recording process to stop, so it seals what it holds, and kills it and the programs it started if
it has not exited within five seconds. A launch with `--files` quits with its last window, unless
a control socket drives it, since `show` then opens the window again. The Self-monitoring page
shows the CPU and memory footprint the recording process spent over time.

The app runs as a launch agent, which a release registers at any open and which never starts at
login. A test build's
agent runs only once `just agent-register /absolute/path/to/scratch-files` registers it,
recording into files of its own under the build's identity, and `just agent-unregister` removes
it.
[Running as a launch agent](../docs/architecture.md#running-as-a-launch-agent)
gives the design.

A GUI never signals a process it did not start.
Xcode and its command-line tools are required. GPUI and its macOS backend come from a
fork, https://github.com/joaofnds/zed on branch `flightdeck-gpui`, at the revision
`Cargo.toml` pins. The branch is upstream revision
`56934ec0560bce8929025497411de7f5322fb6ca` with commits that make three changes. The first
pauses a window's display link once GPUI has asked for no frame for four frames, where
upstream ticks it at every vsync while the window is visible, 120 times a second on a
ProMotion display, though a page changes once a second. The second keeps each font's
sized copy, where upstream makes a new one for every run of text it shapes. On an M5 Pro
at rest, Overview at the hour range spent 14.7 to 18.4 ms of CPU a second on upstream GPUI
and 9.0 to 12.9 with those two changes. The third writes the vertices of the paths a
frame draws straight into the frame's buffer for the GPU, where upstream builds a list of
them for every batch of paths in every frame and frees it. macOS's allocator holds on to
the freed blocks, so they stay in the `flightdeck` process's memory footprint while its
window draws. The figures for the third change are the renderer's and not the app's. On
an M5 Pro, GPUI's renderer drew four paths of 21,690 vertices each a frame, with no window
and no part of Flightdeck running, built with the optimization and overflow checks of
this crate's release profile. After 1,200 frames `footprint` read 126 MiB with the change
and 678 MiB without, and a frame took 201 to 206 µs of CPU where it took 1,000 to 1,029.
The branch is never rewritten, since the pin names a commit on it, so moving to a later
upstream revision means carrying the changes onto a new branch and pinning that. The fork
can go once upstream carries all three. The direct macOS backend includes AccessKit and
avoids resolving unused platform backends. It uses `runtime_shaders`, which compiles Metal
shaders during startup instead of requiring Xcode's separate Metal compiler component.
Startup measurements include that cost; steady-state measurements begin after warmup. No
toolchain or hooks are installed.

Live mode opens on Simple, which shows one part of the Mac at a time and says first which App was
behind most of it. Everything, beside it, is a board of charts and a table of Apps that all answer
for one moment. Apps, Memory, Disk and network, and Heat and power are boards of their own, and each
keeps its own arrangement. Point at any chart and every module reads that second. Drag across one
and all of them show that range, each reading beside a chart and each App in the table its average
over it. While a recording is younger than 15 minutes, the default range is as many whole minutes as
it needs to hold all of it. The strip under the bar holds the whole recording: drag across it to
pick a range, drag the marked range or its ends to move or resize it, and press beside it to bring
it there. An App keeps one color in every chart, legend and row, and pressing its row lists the
programs it runs under it. The table can list every program instead, and finds either by part of its
name. Other pages leads to Overview, CPU, Apps, Memory, GPU, Storage, Energy, Network, Battery,
Computer and Self-monitoring.

Click a chart to pause at a second; use the arrow keys to step between seconds,
and Go to latest reading to follow the live Mac again. Page
through App and process results, and
select an App to inspect its observed histories and process instances. Executable
rows group the loaded process page. Selecting a captured name loads its CPU,
resident memory, footprint, process power, disk, wakeup, page-in and thread histories
above the App totals. Those histories include captured members outside the loaded page.
In the files view, the picker reports how many recorded process samples supplied an
attributable CPU change and how many could not. The counts cover the displayed interval
or the exact reading under inspection. A process the collector never noticed is absent
from both counts. All process groups
is the default and shows those eight histories with the seven highest mean-CPU names
over the context plus Other. It includes captured members outside the loaded page
and clears the named selection and instance filter. Executable and process-instance
tables include wakeups per second, page-ins per second and current thread counts.
Missing or empty names retain
the filter and explain why named history is unavailable. Computer
reads current host inventory on entry and Refresh. Self-monitoring charts the CPU and memory
footprint the recording process spent. The schematic is below Overview.

In the files view, choose **Apps → Find process** to search the displayed interval by
executable name or exact PID. Selecting a named group first limits the search to that group.
Use **Every process** if the job is missing from the current table. For charts longer than
an hour, pin a time to search that reading or zoom to an hour or less to search an interval.
**Whole range** restores the plotted interval when it fits within an hour. On a dashboard,
open an App in the table into its programs and a program into its processes, each with the
readings of the table's columns, and press a process for its card. **Processes** there
searches every process, those too short for a sample too. Over a range longer than an hour
it covers the newest hour and says so. The interval stays fixed while you search. The list
shows up to 128 matches. Narrow the search to find a job beyond the limit. The boot and
kernel ID distinguish processes that reused a PID. A recorded start or executable change can
identify a short job even if it ended before the next sample.

To find which instance of a program grew, hold a second and select a result.
**Resident** shows the process's resident memory and **Footprint** shows the
physical memory macOS charged to it. Both can be read on the first sample.
Use **Back to results** to compare another instance at the same second.
To compare across seconds, check that the boot and kernel ID still match.

The card shows the CPU the process used while it ran in the interval, and in a trial
recording the evidence of its whole life. **Located** is time attributed by samples.
**Unplaced** is the remaining verified CPU time that cannot be assigned to a second or App.
The rate uses only measured changes. A job that started and exited between two ticks has the
rate of the second that holds its exit. In a [trial
recording](../CONTRIBUTING.md#collector), the final reading is the CPU that macOS reported
for the matching process at exit. Its [system time can
differ](../docs/process-discovery.md#exit-accounting) from the value the parent receives
when it collects the exit status. **At least** gives the last observed cumulative CPU when
the final reading could not be verified. The process may have run longer. This minimum can
include work outside the selected range. It never contributes to **Unplaced**, rates or App
totals. **Unavailable** means there is no trustworthy value to show. Ordinary recordings
hold no lifetime evidence, so their cards leave it out. **Back to results** reads the
interval again. **Back to** the page behind, or Escape, returns to the charts. Search and
inspection share the group reader's background worker.

Live charts keep scrolling under the pointer. The cursor stays with the pointer and the
page shows the observation passing beneath it, including
Memory quantities, CPU and App details, Storage/Battery summaries, the schematic
and Copy. Leaving the plot
restores the live or paused selection. A click on a plot, or Return on a second
the arrow keys reached, pins that reading instead: every page with a time selection
then shows it and marks it with a band on each chart. A hover still shows the hovered
second across the page, and leaving the plot returns to the pinned one rather than the
live selection, until Go to latest reading, the range's reset or another recording lets
it go. Missing readings stay unavailable. Charts retain their time range and position
during inspection. When a named group needs new CPU sample counts, the page keeps the
previous readings and marks them “Updating…” until the counts and charts agree.
“Update failed” means the previous selection is still on display.

Open recording uses the native folder picker. The page reads the new recording before
switching to its newest second. A failed open leaves the current recording, range and
pin in place with a notice explaining why. A successful open keeps a duration such as
Last 5 minutes. An interval dragged on the old recording resets to Last 15 minutes.
Closing the window and opening it again returns to the live recording.
Native menus support closing the window and quitting.

Rendering uses GPUI's Metal backend, canvas paths and a virtualized list of panel rows. A
250 ms main-thread timer ticks the page and the recording process, with an 8 ms poll while the
page settles after a hide, a show or a hover (`src/collector_lifecycle_application.rs`). The page
reads chart data on the main thread when the selection changes, when a watch wakes
or at each tick without a watch. A worker reads CPU sample counts for a named group.
The page checks the chart again when those counts arrive, since the collector may
have appended a reading in the meantime (`src/live_files_chart.rs`, `src/live_files_watch.rs`). A page reaches
back up to a week from its newest second, subject to retention. A chart prefers the coarsest
level whose span is no wider than the time one pixel covers. It moves to a coarser
level when needed to fit the chart's 4,096 points
(`../recording_files/src/level.rs`). A window macOS hides lets go of what its charts read, and the
frame that shows it again draws the files as read at the show. A held second keeps the charts'
window and shows the held second's reading from the files over them. A chart breaks its line
where a reading is missing, such as at a missed tick. On CPU active frequency and Mean I/O time,
each point averages only seconds with activity. An interval with no active reading leaves a gap
in both the line and the shading. So does a pause longer than 15 seconds. Hovering over an idle
second shows Unavailable even when nearby readings contribute to the same average.
The [architecture guide](../docs/architecture.md#hiding-and-restoring-a-window)
describes hiding and restoring a window; the
[performance report](../docs/window-resume-performance.md) records profiles, measurements and
their limits.

Storage shows physical-device throughput, operations, mean I/O time and errors,
with bounded device cards and explicit partial or unavailable scans. Mirrored
writes retain positive inspected values. Disk I/O by App plots eight leaders plus
Other over the captured fifteen-minute context, beside rankings for the selected
observation. Both use jointly measured process read and write deltas, separately
from device throughput. Byte counts remain exact; small rates use kB/s or B/s.
Battery shows charge, signed power flow,
observed charging states and the selected controller details. Resource summaries,
device cards and Copy follow graph hover, including missing observations.

The live CPU view includes selected logical-CPU intervals, 20-segment meters and
up to an hour of history for every logical CPU. The heatmap preserves actual
predecessor intervals, gaps and exact observations. Its labels identify logical
scheduler CPUs. Memory shows active, wired and compressed composition against a
dashed installed-capacity guide, all twelve selected VM/swap quantities, categorical
pressure and swap traffic. Page-ins, page-outs, compression and decompression use
captured page rates. Energy includes available SoC temperature and indexed
fan histories, preserving stopped zero readings and missing channels.
On Energy, expand **SMC temperatures at the selected time** to compare individual
keys, hottest first. The list is read each second, as the chip peaks are. A recording
made by Flightdeck 0.6.23 or earlier refreshed it every ten seconds and shows its
sample age.
In `flightctl`, use `navigate energy`, `hold SECOND` and `page`. The
`smc-temperature-summary` row reports the age in nanoseconds and whether the list
is complete. The `smc-temperatures` rows include keys that could not be measured.

Overview ranks the top ten captured Apps by CPU, resident memory, process power and
jointly measured disk I/O. Its App resource histories follow those rankings, pairing
CPU, resident memory, disk and process-power charts at viewport widths from 640 points
and stacking them below. All four retain their captured context during exact inspection;
missing intervals and individual source failures stay explicit. Per-App network and GPU
histories are not captured. Cooling and battery context follows the inspected timestamp.

Above the Overview timelines, the selected second lists memory pressure, thermal
state and thermal pressure. **Changed** marks a transition recorded at that tick.
A gap leaves the first reading after it unmarked. Thermal state is the verdict macOS
reports to apps. The separate thermal pressure timeline includes Trapping and Sleeping.
A band can show the worst pressure in a longer interval while its caption reports the
selected second. In `flightctl`, use `navigate overview`, `hold SECOND` and `page`.
The `overview-status` row lists each reading and its `changed` flag under `states`.

CPU, Memory, Energy and Storage repeat the corresponding ranking on their own pages,
beside their captured App histories. The CPU plot uses 100% for one core; process
power remains separate from system and GPU power. Energy's Process power summary
uses the same App history and inspected timestamp as its plot.
CPU and Disk App histories include independent dashed machine references. All CPU
sums the recorded logical CPUs' busy percentages; All disk I/O requires complete
whole-device read and write rates. Both follow exact observation identities and
stay outside captured App totals. Missing machine intervals remain unavailable.
Bars show each value relative to the leading App; help explains the measured quantity.
Rankings scan all captured Apps through bounded pages, retaining ten entries per
metric. Zero, partially measured totals, overflow and incomplete membership remain
explicit. Hover inspection loads rankings for the exact observation or shows its
loading/error state. Selecting a rank opens that App at the displayed observation.

App tables include measured executable subtotals with explicit unavailable
and overflow states. An App macOS gives only coalition totals for, such as `WindowServer`,
reads **Refused** under its members, instances, memory and threads, and has no memory,
thread or page-in histories. An App with other processes that macOS does give, such as
`cfprefsd`, shows its memory and threads at the shown second as subtotals, since they miss the
refused coalition, and its CPU, disk, power and wakeups unmarked, since they hold its totals.
Its memory and thread histories carry no mark. Selected named process groups and selected App
histories include CPU, resident memory, footprint, process power and disk rates. Disk charts
show Read and Write in both
the headline and accessible value, with separate measured-coverage counts;
missing observations remain gaps and small nonzero rates retain useful units.
The schematic shows the selected Battery charge and signed power independently;
missing Battery readings remain unavailable. Invalid Battery input reports its
diagnostic while preserving valid CPU, GPU, installed-memory and fan readings.
The schematic draws the shared chassis and rotor assets still by default, with
anchored callouts and an illustrative airflow tint. Settings in the sidebar, the app menu,
or Command-comma offers **Animate fans**. The choice saves immediately for normal app
windows, including saved recordings. Timed runs and automation windows keep a session-only choice.
Changed settings show a reset arrow beside their name. Its tooltip says **Reset to default**;
click it to reset and save that setting, leaving other preferences alone. Animate fans defaults to Off.
An independent Metal surface animates two full-color rotors and outgoing particles,
targeting 30 frames per second without requesting dashboard frames. Each side follows its displayed
RPM; zero or missing RPM stops that side. Motion pauses outside Overview, when clipped out,
under chart or time overlays, when the window is inactive or hidden, and with macOS Reduce
Motion enabled. A renderer failure leaves the still figure and shows an error.
The macOS text backend is enabled and checked
at startup; the earlier blank-text builds are unsuitable performance baselines.
Overview defers the schematic until its first real snapshot, avoiding artwork
initialization while the charts are still loading.

Live controls expose accessibility roles, labels, stable identifiers and chart-step
actions through the macOS adapter. VoiceOver, native input and pixel verification
still require an interactive check; API integration alone does not establish parity.
Saved queries, every diagnostic detail and exact web chart smoothing remain outside
this implementation; what is known about drawing dense readings readably, and the drawings
already ruled out, is in [docs/chart-research.md](../docs/chart-research.md). Missing sensors stay
unavailable. Live Overview uses three chart columns from 1100 points wide, two from 640, and
one below 640.
Memory starts with composition and pressure, followed by Swap and paging; that
three-card band uses the same three/two/one breakpoints, keeping equal column
widths in its incomplete row. Named-process histories also use three/two/one
columns; selected-App totals use two from 640 and one below. Incomplete Apps rows
retain their declared column widths. Other live chart rows use two columns from
640 and one below it. Header controls wrap
inside narrow content. Overview includes categorical memory-pressure history.
Captured and live pages have different panel/data workloads and must be measured separately.

## Measurement contract

Use optimized binaries with a visible foreground window. For live comparisons,
use one collector, the same recording and page, equal warmup/history length and the
same update cadence. Record actual window dimensions,
display scale, hardware, binary hashes, background activity and duration. Allow a
warmup before measuring idle. Alternate the implementation order on repeat runs.
Record Animate fans, macOS Reduce Motion, schematic visibility and observed animation
activity. Match these conditions unless animation is the variable being compared.
Ordinary windows load the saved choice; timed and automation windows start with it off.
Compare process CPU as a percentage of one core, physical footprint separately
from RSS, and wakeup deltas. Do not apply the collector's 5% budget to the UI.

Historical cross-framework
measurements remain in [EVALUATION.md](EVALUATION.md); their Swift helper and paired
runner are available only in Git history before the client retirement.

The rotor is held as two images, the left fan's and its mirror for the right one.
Their CPU pixels occupy 346,112 bytes, plus chassis pixels and GPU atlas storage.
Generation is timed on first schematic paint. This cost belongs in the
application's memory and startup results.

[First measurements and their limits](PERFORMANCE.md) include the raw process
observations, render summaries and binary hashes.
[Live verification and parity limits](LIVE.md) cover the shared backend client.
[Current evaluation](EVALUATION.md) records the font fix, repeated measurements,
implementation differences and remaining verification gaps.

A performance verdict needs repeated matched workloads, including interaction
and the shared backend. Idle results alone can establish
feasibility or expose an idle cost; they cannot prove one framework universally
faster. The existing stack research explicitly records that its Swift choice was
a product-fit/maintenance judgment, without comparative runtime measurements.

Design provenance: `backlog/evidence/TASK-20/native_dashboard_v30.html`, SHA-256
`902254bcd038294d0afeef763cdab1d07bdedbfa9a5cf22ccd35e4ca708ac97e`.
The resources in this directory are copies of the existing captured reference,
and remain fixed inputs for the captured reference.
