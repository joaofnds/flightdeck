# Flightdeck desktop

The Rust/GPUI desktop client draws every page from the recording's files through the
`recording_files` crate. The UI has its own Cargo workspace
and lockfile; the recording backend is a local path dependency.
The [architecture guide](../docs/architecture.md) maps the processes and reading
paths, explains window restoration and links each responsibility to its source.

```sh
just dev
```

`just dev` builds the helpers and the app, packages them, checks the bundle and opens it,
with the tools `mise.toml` pins, as the [build instructions](../CONTRIBUTING.md#native-desktop-app)
describe. The bundle contains the app, its icon and its helpers `collector` and
`recording_build`. Packaging fails if a helper is missing. The bundle can move outside the checkout.
The icon is drawn in `Flightdeck.svg`, and `just icon` makes the file macOS reads from it.

Every launch records through one recording process, the collector, which the app starts as
`collector --files PATH --until-input-ends`, so the process also ends when the app does. A
default launch records into `~/Library/Application Support/Flightdeck/recording` and draws every
page from those files. Only one recording process records a recording at a time. A notice over
the page's lower edge says when the recording is slow to start, has read nothing for six seconds,
is paused, restarts after a failure or stopped, and offers Retry once it stops.

To see how far a cleanup came, open Settings and look under Recording. The last pass
shows how many expired files it removed and how many it could confirm remain. An unknown
count means the pass could not check every candidate. Settings asks before it saves a
retention period that leaves out readings the recording holds. Such a period hides them on the
next query. Reclaiming the space can take several minutes or longer, since one pass removes at
most 4,096 files and mixed files keep their newer ticks.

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
the page, the range, the window's place, the arranged dashboards and each App's color in
`FOLDER/preferences.json`, so a second start in the same folder opens as the first was left. It answers the socket and the app's
pid, then the replies to any commands given with it, and leaves the app running, so later runs drive
it through `--socket` until `quit`. It refuses a folder whose app still takes commands, and a folder
whose socket path is longer than macOS allows. A run that ends in `quit` returns once the app has
exited, so the folder can go, or hold another start, as soon as it does:

```sh
just desktop-automation
target/debug/flightctl --start /tmp/fd --command help
target/debug/flightctl --socket /tmp/fd/control.sock \
  --command 'navigate power-dashboard' --command state \
  --command 'screenshot /tmp/fd/power.png' --command quit
```

Starting the binary by hand, `flightdeck --files FILES --preferences FOLDER --control SOCKET`, does
the same.

`state` reports the route, the selected and hovered seconds, the live status, recording
health and retry availability as shown in the window, the
viewport, the scroll position, Settings state and how many frames the page drew under `renders`.
`plots` says how the page's charts stand. Charts whose points stand for as many seconds share their
edges, and `edges` gives those by that many seconds: the wall second at the `left` and the `right`
edge, whether they glide under `glides`, how far they trail the clock, and the `end` of the
readings such a chart draws. Where `right` lies past `end`, the seconds between are blank.
`surface` is `layers` while macOS moves the charts, `window` while the window draws them itself and
`both` while one hands them to the other. `drawings` counts the times a chart was drawn, which a
scroll over charts already seen does not raise. Under `charts`, each drawn plot gives the seconds a
point stands for under `point_seconds`, the `limits` of its value axis as `[minimum, maximum]`, the
seconds it was `drawn` for, the second the screen shows at
its right edge now under `on_screen`, under `redrawn_seconds` how many seconds in view have
changed their look since the chart was first drawn, which stays 0 while none does, and under
`built` how often its curves were built, which a chart that rests does not raise.

`wait` answers once the page has read what its files hold, or the process search has listed what it
found, and has drawn it, and an error after five seconds, so send it between a command that changes the page and the one that reads it. A new recording
holds nothing at first, so ask `state` until its `status` is `Live` where a check needs readings.
Check `error` in `state` if the page fails to load.
`worker_reads` counts page jobs started and `watch_joins` counts waits for stopped
file watchers. Both counters cover the whole app process. The app checks that both
operations run off the main thread.

`show` shows and
focuses this window as Open Flightdeck does in the menu bar, so once `profile-resume` has run it
starts a measurement epoch; `minimize` minimizes it. Each answers once macOS reports the
window shown or hidden, so a `state` sent next reads `window_visible` as the command left it,
and answers an error where macOS reports nothing in five seconds. `close` closes the window as its close
button does. The app goes on recording with no window, and answers every command but `show`,
`menu-bar`, `quit` and `help` with `the window is closed; open it with show`. `show` then opens
the window again on the page, the range and the hold the closed one was left on. A controlled
app puts no item in the menu bar until `menu-bar` puts it there and answers whether it stands in
the bar, the titles of its menu, its `width` in points, under `says` what it tells a pointer that
rests on it, which begins with what is wrong while it bears its warning sign, and under `shows` what
it shows. That is each of its `readings`, with how full its bar is, how busy each core is where it
shows them, its number and its words, what each App has of those it shows `by_app`, and its `graphs`. A graph stands as `plots` says of the
page's charts, with every layer from the lowest up under `layers`, each with its color and its
newest reading. `menu-bar choice` answers what the user chose for it to show, and `menu-bar choose
JSON` has it show what such an answer says. What the JSON leaves out is as Flightdeck ships it, but
a reading left out of the `readings` it gives shows nothing.
`menu-bar color #RRGGBB` picks a color in macOS's color panel once a click on Other… in Settings
opened it, which stays off the screen in a controlled app. `menu-bar capture PATH` saves a picture
of the item, drawn from the layers the app hands macOS, since macOS draws the menu bar in a process
of its own. `menu-bar capture dark PATH` and `light` picture it as it looks over a dark wallpaper or
a light one. `menu-bar click` clicks the item as a left click does, and `menu-bar pick TITLE` picks
an item of its menu, such as `menu-bar pick Quit Flightdeck`. Each reaches the app through the
item's own button and menu, and one that shows the window answers once macOS reports it shown.

A click on the item opens the popover, or closes the open one. `menu-bar click` answers what the
popover then shows, null once it is closed: where it stands on its screen, `notice`, what it says is
wrong with the recording, `said`, which is every other word in it, the second the pointer is at
under `pointed`, and `plots`, as the page's. `menu-bar popover` answers the same of the open one.
`menu-bar popover move X Y`, `click X Y`, `exit X Y` and `key KEYSTROKE` act in it as the commands
of the same names do in the window, and `menu-bar popover capture PATH` saves the picture macOS
shows of it. The popover of a controlled app opens past the edge of the screen and takes no keys, as
`show aside` stands the window, so whoever sits there keeps working. No command presses the real
item or takes the keys from the popover.

`show aside` shows the window past the right edge of the rightmost screen, without the focus and out
of the pointer's reach, so that whoever sits there keeps working. One point of it stays on the
screen, which is enough for macOS to count it as shown, so it draws, glides and reads as it does
under a reader. `capture` and `film` see all of it. A plain `show` brings it back.

`main-menu` lists the items of the menus at the top of the screen, with each one's key and whether
macOS offers it, and `main-menu pick TITLE` picks one as a click does, window or no window. macOS
turns Close Window, Minimize and Zoom off while the window is hidden. File > Open Recording puts
macOS's Open panel on the screen. `open-panel` answers what the panel offers, null where there is
none, and `open-panel cancel` leaves it. Its Open button runs in a process of macOS's that no app
may press, so `open-recording` does what the app does after it. `reopen` tells the app what macOS
does when a person clicks its icon or opens it again, and answers once the window shows.
`full-screen on|off` takes the shown window there and back, and `zoom` does what a double click on
its bar does.
`show`, `reopen`, `full-screen`, the Open panel and the menu's About and Hide Others change the
screen of whoever sits there, so leave them out of a check that does not need them.

`page` answers what the page shows as data, so reading a graph, the table or a card takes no
screenshot: the range and the second the window shows, then the dashboard under `board`. Its
`modules` say where each module stands, its `charts` give each graph's reading, lines, their
`colors` in the same order and facts at the shown second, and its `apps` the table of Apps, with the
row of each App, program and process the table lists. The other modules answer under names of their
own, which the sections on them below give, each null where the page has no such module. While a
graph's Data table is open, `table` gives its chart, headings and rows, and under `unit` the unit
its readings leave out, null where each says its own. A row's `highest_second`
gives the wall second of the line's highest reading, and `partial_readings` counts the readings some
of its processes gave nothing for. `highest_tick` also names its `run` (16 bytes),
`part` and `tick` so two readings in the same `second` can be told apart. Both are null without an
identified highest reading. `notes` holds what the table says over its rows, such as how many
readings miss a process.
`chart PANEL_ID` answers every point the graph of that `id` draws across the range: the seconds
it stands for and each line's reading there, in the order of `lines`. Those are the readings the
graph picks from, so where `condense` is not `average` they can be several to a point it draws. A
graph of states answers each of its cells the same way. It refuses a graph the page does not place.

`reduce-motion on` stops live chart motion in the driven app. `reduce-motion off` restores
the macOS preference. Neither command changes system settings. In `state`, `reduce_motion`
reports the effective preference. Without motion the charts stand at the newest second read.
`hours 12|24|mac` writes the times of day in twelve hours, in twenty-four or as the Mac does,
which a launched app does by itself and a recording read by command does not, so a check of one
reads the same on every Mac. `state` answers the ones in use under `hours`, and the times under
each graph under its `times`.
`motion start` watches every chart about 200 times a second, and `motion stop` answers what it saw
of each chart and the `worst` of them all: under `stood_ms` the longest a chart stood still, the
largest `leap_pixels` it made at once, how far it went `back_pixels`, how far it was `off_pixels`
the place the clock gives it, how many `bare_looks` found a part of its plot without a picture,
and the `redrawn_seconds` of the watch. A chart that moves as it should leaps one pixel over a
minute, and every other number but the first stays near 0 whatever is done to the page meanwhile.
`stood_ms` grows with the range, since a chart moves by whole pixels. `spare_ms` under `worst` is
the least time any chart had left before its right end reached a reading that was yet to come.
Below 0 that reading was late, and its seconds were blank for as long.
`screen_buffers` gives how many buffers the window draws into in turn, or why it cannot tell.
A named action does what a press on its control does and takes no coordinates. While Settings
or the process search stands in the page's place the window draws none of the page, so `chart`
refuses, and an action on the page refuses and names the command that leaves. The table of Apps
takes `sort-apps COLUMN`, which presses a heading, so a second press on the column the Apps are
sorted by turns the order around. The columns are `app`, `cpu`, `memory`, `disk`, `power` and
`processes`, or `pid` in the list of processes. `open-app APP_KEY` opens the App with that key into its programs, or into its
processes where it is one program, and closes it, `open-program PROGRAM_KEY` does so for the row of
a program whose key `page` gives under `program`, `search-apps TEXT` leaves the table's Find field
holding the text, and `list apps`, `list programs` and `list processes` press the table's lists.
`single-out APP_KEY` presses the App's name, so the graphs by App draw it alone, and
`single-out PROCESS_KEY` does so for the row of a process, whose graphs then split processes.
A second one on the same key or `single-out none` shows them all again, and `page` gives the key
under `singled`, and says `whole_mac` on each graph that still draws the whole Mac. In the
table's report `depth` counts the rows opened over a row and `process`
gives the key of a process.
`process find` opens the process search, as the last row of the list of processes does, and
`process details` presses Details beside the process singled out, which opens the search at its
card. While the search is open `page` answers under `process` the stretch it searches, its text,
the controls it shows, then its notice, the results it lists, the busiest first with the CPU time,
the most memory and, under `color`, the color of the bar of each, null where the graphs give its
App none, and the card of the process picked from them, which stands beside them. `process search
TEXT` leaves the search field holding the text. `process follow PROCESS_KEY` presses the row of the
result with the key it answers under `process`, which goes back to a page of graphs with that
process alone in them and the table on Processes. Where it ran for less than an eighth of the range
and ended in it, the graphs show the seconds around it, and `range back` leads back. `process open
PROCESS_KEY` presses the row's Details, which opens the card. `process` with a word of `controls`
presses that control: `apps` goes back to the page behind, `results` closes the card, `graphs` goes
from the card to the graphs, `whole-range` searches past the held second, and `retry` reads again.

The card's `power`, `disk_read` and `disk_written` give the power the process drew on average while
it ran and the bytes it moved, each null where no reading gave it.
With a second held, `page` reports the process card's `process.detail.memory`.
`resident` and `footprint` give the displayed readings. `resident_bytes` and
`footprint_bytes` give exact byte counts, including zero, or null for each
missing reading. Both are a dash if the selection has no sample or more than
one at that tick, and if macOS gave its memory only after it had exited.
Without a hold, `memory` is null.

`process.detail.network` is what the card says of the process's network, null over a stretch of
seconds in which nobody read it. `received` and `sent` give the card's words, with since when they
count where the process ran before Flightdeck recorded its network, and a dash where a held second
has none. They come from `external`, the exact bytes received and then sent over connections that
leave the Mac in [every process's reports](../docs/recording-format.md#external-traffic). A held
second also has `sockets`, what macOS counted at
[the connections it lists](../docs/recording-research.md#c5-process-network-bytes), on `loopback`, on
`other` interfaces and where macOS named none under `unknown`, each received and then sent. `within`
says what of those stayed within the Mac. In a second of a recording that holds no `external`, the
card adds up the `sockets` instead, `counted` says which of the two the words count, and `partial`
that some of those connections lack comparable readings.

For a single process sample, `process.detail.transfer` reports disk writes,
the number of matched connections and measured bytes left unattributed in
each direction. Unavailable totals stay unavailable. The reply never includes
peers or connection intervals. The [six-hour replay](../docs/sensitive-detail.md#c7-six-hour-transfer-replay)
opens a day of history and holds the highest reading of what the Mac sent in the Network graph's
Data table before opening the process search.

`table PANEL_ID` opens a graph's Data table, as a press on the graph's title does, and `table none`
closes it. Over the open table `hold-highest ROW_NAME` holds the second the row's highest reading
was read at.
`move X Y` moves the pointer to a point of the window. Half a second after it came to rest on the
name of an App or a program, `page` answers the card that shows there under `explained`, the `name`
and the lines the card `says` of it: what it is, where this app can describe it, where an App is
that is outside the folder of Apps, and what started it. The name of a reading that not everyone
knows, such as `Swap` under a graph, has one too, and so has a button of the bar, which `says` the
key that does the same. It is null while no such card shows, as in a
window that is hidden, over an App of that folder the user opened that this app cannot describe,
and over a name pressed since the pointer came to it.
`hover PANEL_ID SECOND [HEIGHT_PERCENT]` moves the pointer over that second of the chart, that far
up its plot or halfway. `page` answers the rows of the hover card under `hover_card`, from the top
down, and the first is what the pointer lies on, or the one row a card of many has where none was
read, as in a gap of the recording, under `hover_card_when` the time they were read at,
or the stretch they are averages over where the range is so long that each point is one, under
`hover_card_unit` what the card says once over them, null where it says nothing, under
`hover_averages` the mean the chart draws there for each of those rows with the title over them,
null where the chart draws no means, and under `hover_highest` the line that names the highest
reading of a point of many seconds, after the stretch the point draws where that is its busiest.
As Live advances, the next reading to pass under the pointer becomes the hovered one. Use `hold SECOND` to keep a particular reading. `hover none` takes the
pointer out of the window. The window draws only the charts in view, so it refuses a chart below
them, which `scroll X Y DELTA_Y` brings up.
`hold SECOND` holds a second as a click on a chart does, and
`drag-range PANEL_ID FROM_SECOND TO_SECOND` shows the stretch between two seconds as dragging
over the chart does. Each refuses a second outside the range the charts show. While a drag is held,
`page` answers under `selecting` what the card at the pointer says of the stretch.
`step back|forward` holds the chart point left or right of the one shown, as the arrow keys do on
a chart, and `page` answers it under `held_second`. On a summary chart, narrow the range to an hour
or less to step by single seconds.
`range MINUTES` shows that many minutes, and `page` answers them under `range_minutes`.
`condense average|busiest|highest` has every graph show that of the seconds each of its points
stands for, as the list beside the strip does. Over more than three hours `highest` shows the
busiest minute, as `busiest` does. `page` answers the one in use under `condense`, and
what a graph's points show under its `points`, such as `busiest minute in 10 min`, null for a graph
whose heading does not say.

Drag across a line chart, or a chart of states, to zoom to the stretch dragged over. A week is the
longest range, and the recording's retention period where that is shorter. The default retention is
one day. Choosing a range leaves retention unchanged.

`range menu` opens the list of ranges, whose field takes words: a length such as `2h` or
`past 30 minutes`, two times such as `14:00 - 15:30`, two days such as `monday - tuesday`, one time
such as `3pm yesterday`, `yesterday` or `all`. `range input WORDS` types them once `range menu` has
opened the list, and `key enter` submits them.
While the list is open, `range menu` answers its rows under `choices`, each a name and what stands
beside it, the place of the one Return takes under `chosen`, and under `hint` why the words name
none. The arrow keys move `chosen`.
`range back|forward` returns to the ranges shown before, `range earlier|later` moves the range by
half its length, and `range narrower|wider` halves or doubles it, as Command-Z, Shift-Command-Z,
the arrow keys, plus and minus do. `page` answers under `range_moves` which of them lead anywhere,
and the others are refused. `live` follows the newest tick again at the chosen width.

The strip above the dashboard draws the processor's use over the whole recording, or over its
newest seven days where it is kept for longer, and marks the range the charts show. `strip pick
FIRST_SECOND LAST_SECOND` drags across it, `strip start|end UNIX_SECOND` drags an end of the
marked range, `strip move SIGNED_SECONDS` drags the range itself and `strip center UNIX_SECOND`
presses beside it, each with the presses a pointer would make. One that would take hold of
another part is refused. `page` answers under `strip` the seconds the strip covers, how often it is
read again and where it stands in the window.

`edit begin` edits the dashboard shown as its Edit button does, in a window at least 1000 points
wide, and `edit done` or `edit cancel` ends it. `edit add ID` adds a graph, `apps`, the table,
`flow`, where what they used went, `happened`, what stood out, `repeats`, what keeps coming back,
`this-mac`, the Mac's facts, or `sensors`, every temperature sensor, and `edit remove ID` takes one
off. `edit drag ID COLUMN ROW`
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
it splits, and `flow program` or `flow starter` whose work each band holds: the App's own, or that of
everything it started. `page` answers under `flow` that part and that choice, each App with its
reading, the largest with its programs or with the Apps it started, and what the module says instead
of its bands, or null where the page has no such module or the recording does not have the part by
App. It speaks of the range or of the second held, never of the one under the pointer.

What happened lists the stretches of the range in which something stood out, the newest first: an
App that used a fifth of the processor or more, a processor over half busy where such Apps did less
than half of its work, graphics over half busy, a busy disk or network, memory that grew by 4 GB
within five minutes, fans that spun up to 2,500 rpm or more, a memory or heat pressure macOS put
over its calm level, and forty minutes or more at rest. A minute that was mostly not read ends a
stretch. `page` answers under `happened` when each began, how long it lasted and what it was, or
null where the page has no such module. `happened N` shows the stretch in place N of that list, from
0, in every graph, as a press on it does. Where the graphs average more than a minute it reads the
minutes the page Keeps coming back reads, so a longer range leaves nothing out.

Over that list it tells what is still going, while the charts follow the newest second: an App that
kept four fifths of a core or more busy for six recorded hours or longer with no pause over five
minutes, and one whose memory grew by 4 GB or more, and by an eighth or more of what the Mac has,
over as long. Memory grows for as long as the least an App holds in each three recorded hours is more
than in the three before. It looks for them in the minutes of the last week. `page` answers under
`still_going` when each began and what it is, `controls Still going` lists them where the module is
in view, and `press` with such a name shows all of it in every graph. Where the program whose memory
grows holds more than all others together, the Simple page says so over its graph of memory, marks
Memory in its list, and opens on memory unless the user picked a part.

Keeps coming back counts how often each of eight things happened over the last day or the last week:
the processor or the graphics over half busy, memory that grew, a busy disk or network, fans that
spun up, and the two pressures. It counts the minutes of the recording whatever range the graphs
show, by the rules of What happened, though a busy processor counts here whoever kept it so, and
each time has the color of the App that did most in it. `repeats day` and `repeats week` pick how
far back it counts, `repeats kinds` and `repeats apps` whether by what happened or by App. `repeats
open KIND` lists the times of one kind, or closes the list, `repeats apart APP_NAME` makes the times
an App led stand out, `repeats point KIND UNIX_SECOND` rests the pointer on a time and `repeats
point none` takes it away, and `repeats show KIND N` shows the time in place N of the list, from 0,
in every graph, as a press on it does. The kinds are `processor`, `graphics`, `memory`, `disk`,
`network`, `fans`, `memory-pressure` and `heat-pressure`. `page` answers under `repeats` the stretch
counted, the parts of it somebody recorded, and each kind and each App with its times, or null where
the page has no such module. `wait` waits until it is counted.

This Mac names what the Mac is and gives each reading that is one number, such as the time since it
started, its swap or the battery's charge cycles, at the second the page shows. `page` answers them
under `this_mac`, or null before the first reading.

Temperature sensors lists what every sensor read at that second, the hottest first, by the four
characters macOS names it by, since those do not say where in the Mac it sits. One that could not be
read shows a dash. `page` answers them under `sensors`, or null where the page has no such module.

Use the long chart to locate an interval, and zoom to an hour or less for a process's exact peak.
Holding a second still gives that tick's readings on a longer chart. Under a retention period longer
than a day, an hour older than a day keeps only the averages and peaks of ten seconds, so a second
held there gives the averages of its ten, no single process and no single sensor, and `page` says so.

`settings` opens Settings, which `navigate ROUTE` or `key escape` leaves, and while it is open
`page` answers under `settings` the period the recording keeps its readings for, with what stands
under the setting's name as `says`, the line Settings draws of the last cleanup under `cleanup`, the
room the recording takes under `space`, the version under `version`, and under `progress` what this
run recorded and lost, with how far each stage of the recording got, which Settings leaves out. Over
a recording the user opened, `cleanup` and `progress` are null, since this run writes no such
recording.
`retention less|more` presses the control before or after the period's amount, and `retention
minutes|hours|days` states the period in that unit. Where a shorter period would delete readings,
Settings asks first, which `page` answers under `question`, and `retention delete|keep` answers it.
A window opened with `--files` keeps what is set in it only where `--preferences FOLDER` names a
folder for it, while a period is saved to the recording the window shows.
`updates 1|2|4` has the window's present numbers change that many times a second, as the choice under
Window in Settings does. `page` answers under `updates` the rate as `per_second`, how many readings
between the recorder's seconds the page has shown since it began to take them as `between_seconds`,
and when the one it shows was read as `read_wall_ns`, null while it shows the recorder's.
`retry-recording` presses Retry recording, which the window shows beside the notice of a
recording that stopped. `page` answers that notice under `recording`, with whether the window
draws the retry beside it, and under `notice` the window's own notice, such as why a folder did
not open as a recording, which `press Close` ends. `state` answers the recording's notice too, under `recording_status`.
`open-recording PATH` opens the recording in the folder at `PATH`, as File > Open Recording does
once the user picks that folder. `PATH` is the rest of the line, so it may hold spaces, and it
must be absolute. Where the folder does not open, the reply's error is the notice the window
then shows. An action refuses a control the page does not show.
`controls [TEXT]` lists what the window shows as a screen reader meets it, or only what has TEXT in
its name: each one's `place` in the list, name, role, value, whether it has the keyboard, whether it
can be pressed, and its edges in window points. `press NAME` clicks the control of that name in its
middle, so the press goes the way the user's does and reaches whatever lies over it. It refuses a
name the window shows twice, which `press #PLACE` tells apart, and a control outside the window.
Both read the accessibility tree the app gives macOS, so no command needs a list of controls, and a
control `controls` leaves out or gives no name is one VoiceOver cannot reach either.
`tests/control_app.rs` walks every page this way and fails over a control with no name.
`hovers` reports the latest 64 chart hovers, oldest
first, each with its page, its second and `complete_ms`, the time the app measured from
handling the pointer move to the page holding that second's complete readings. It is null
for a hover that ended, or whose read failed, before then. `count` counts every hover since
launch. The socket answers at the window's own pace, so its round trip cannot time a hover.
Pointer commands take window coordinates in points, `double-click X Y` among them. `drag` with
`hold` after its points leaves the button down, `drag-on X Y` moves it on and `release X Y` lets it
go, so a drag half done, or a button while it is pressed, can be captured. Each command waits for
the frame it changed, so a drag made of them cannot time one. `drag-on X Y over MILLISECONDS` moves
the pointer of a drag that is held there as a hand does, every 8 ms and waiting for no frame, over up
to 20 seconds. It answers with the `moves` it made, the `frames` the page drew, how many times its
`graphs` changed and `graphs_ms_max`, the longest they stood still. Send `show aside` first, since a
hidden window draws no frame. `key KEYSTROKE` presses one key and lets it go, such as `key cmd-z`, and
`type TEXT` types the rest of the line into whatever has the keyboard, which `press` gives a field,
and refuses a key that nothing takes. `scroll-x X Y DELTA_X` sends a horizontal wheel delta to
inspect tables wider than their viewport. A screenshot renders GPUI's frame offscreen at its scale
factor, and the window draws the charts itself for it, since macOS moves gliding charts on layers of
their own. The socket screenshot waits up to five seconds for the readings and reports in `settled`
whether they arrived. With `at-once` after the path it waits for nothing, so it shows what a reader
sees between a press and its result, and `settled` says whether the page had its readings by then.
`capture PATH` saves the shown window as it stands on the screen, with the charts as the layers show
them, at once and without waiting for readings. It names under `blank` each chart that has a curve
and shows one color all over, as a chart does under something the window draws. `film start FOLDER`
saves a picture there, half the window's size, each time the screen changes, for 20 seconds or until
`film stop`, which answers how many it took. Its files are numbered and named by the milliseconds
since it began, so a flash of one frame between a press and its result is a picture to look at. Both
refuse a hidden window. Builds without the feature refuse `--control`.

A live window whose readings are known beforehand is one that plays a text.
`flightctl --start FOLDER --play READINGS` starts the app on `recording_play`, which stands in for
its recorder and writes the seconds the text states as they pass. The text's statements are those of
a stated recording, below, and its wall seconds only say how far apart its seconds stand. `now`
marks the second that the play begins at, and the seconds before it are written at once.
`miss WALL_SECOND` is the first reading after missed ticks, `pause REASON` has the recorder say that
it paused, and `stop [REASON]` has it exit, which the app answers by starting it again. The last
second repeats until `quit`. `state` gives the recorder's process under `recorder_pid`, null while
none runs, so a check can end the real recorder too. `chart PANEL_ID` then gives each second the
window draws:

```sh
target/debug/flightctl --start /tmp/fd --play /tmp/spike.txt --command 'navigate everything'
target/debug/flightctl --socket /tmp/fd/control.sock --command state --command 'chart board-cpu'
```

The app a release ships takes no commands, so `flightctl --installed release` asks this Mac about it
instead, and starts and changes nothing. Its reply names each copy that runs under `apps`, with its
process, its version and the size of each window on the desktop that shows now, an empty list where
none runs. `listed` names each entry Launch Services keeps of it, which is what the Dock shows an
icon for: its process, whether it told macOS its launch is over under `ready`, until which its icon
bounces, and under `exited` whether the process is gone while macOS keeps the entry for a launchd
job it loaded. `launchd_holds` says whether launchd has the job an earlier release kept its app
running by, and `recording` gives the age of the newest second in what the app records: the files
the `--files` of the copy that runs names, or the user's own for the app a release ships.
`--installed build` answers the same of a bundle a build made.

`just launch-check` opens a test build's bundle as a click on its icon does and follows the app
macOS then lists: it is one app whose launch is over, with its window where the open named no
argument, it records with no window when started closed, shows its window when opened again,
comes back after a crash, stays quit after a Quit and after a SIGTERM, writes its log, and
removes a job as an earlier release wrote it. It also takes a window to full screen and back. No
other recipe runs it, since it takes the screen, and CI does. To
drive such an app by hand, open the bundle with
`open -n target/debug/Flightdeck.app --args --files PATH --control SOCKET --closed`, which a build
with the feature accepts.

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
  --command 'open-recording /tmp/stated-recording' --command 'chart board-cores'
```

A CPU's busy share is read from its four tick readings together, and a level's from every CPU
`cpus` counts, so the chart above reads 30% for the Performance core and 60% for the Super one.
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
  --command 'navigate everything' --command 'hold 1700000001' --command page
```

A build without the feature, as the bundle's is, refuses `--read`.

Read the original for a range over five hours. A copy of a recording has files of new identities,
so its hour and day summaries are refused
([recording-format.md](../docs/recording-format.md)), and each minute is read instead. On a busy
day that took more memory than a read may, and the page said to try a shorter range.

### A dashboard from a description

The Everything page draws what [src/live_board.json](src/live_board.json) describes.
[src/live_board_more.json](src/live_board_more.json) describes the graphs Flightdeck ships that the
page leaves out, which a description can place by their ids. One no module shows asks the recording
for nothing. The pages Apps, Memory, Disk and network, Heat and power, and Keeps coming back, whose
routes are `apps-dashboard`, `memory-dashboard`, `disk-dashboard`, `power-dashboard` and
`repeats-dashboard`, place those same graphs and lists as [src/live_board_apps.json](src/live_board_apps.json),
[src/live_board_memory.json](src/live_board_memory.json),
[src/live_board_disk.json](src/live_board_disk.json),
[src/live_board_power.json](src/live_board_power.json) and
[src/live_board_repeats.json](src/live_board_repeats.json) describe.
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
used went, `happened` for what stood out, `repeats` for what keeps coming back, `this-mac` for the
Mac's facts or `sensors` for every
temperature sensor, and where it stands on a grid of 12 columns. A description may place the graphs Flightdeck ships by their ids, and gives its
own ones other ids. A graph draws one of these:

- One `reading` of the whole Mac, or up to three `lines` of one unit. `"mirrored": true` draws the
  second of two below zero. `"stacked": true` stands up to four on each other, the first lowest, for
  the parts of one whole. `"states": true` gives each of up to five its own row, filled by the
  state it was in, and takes the memory and thermal pressure, the fans and the battery's power.
- One `reading` of processes `by` `app`, `program` or `process`, stacked. Its key names at most
  `apart` of them and sums the others, eight where the description gives no number, and each one
  high enough to be seen has a layer of its own whether named or not. The stack ends at the
  sum of what they read, or at the reading of the Mac that `whole` names. `named` keeps the
  processes whose App or program shows a name that holds its text, in any case, and takes no
  `whole`.

- `logical_cpu_percent` `by` `core`, as a row for each core that goes from green to red as the
  core was busier.

`facts` lists up to four readings of the whole Mac for the row under a graph, and `help` says what the
graph shows. `{fastest}` and `{slower}` in a `title` or a `help` stand for what the Mac that recorded
calls its two kinds of core, such as Super and Performance. The names of the whole Mac's readings are those `line_of` takes in
[src/live_files_projection.rs](src/live_files_projection.rs), where `storage.` and `battery.` start
those of the disks and the battery and a number ends those the Mac has several of, such as
`load_average.0`. Those of processes are `MEASURES` and
`ROW_MEASURES` in [summary.rs](../recording_files/src/summary.rs). A reading's unit comes with it.

A graph of processes asks the recording for itself, after the others have drawn, unless it is one
`by` `app`, not `named`, of a reading the table's own read takes. Those are the `TABLE_MEASURES` of
[src/live_files_board_table.rs](src/live_files_board_table.rs), which the table has columns for, and
the time on each kind of core, which that read takes where a graph draws it. `page` says `awaited` on such a graph
until then, and on one no read has drawn, as one out of view. One that waits half a second says
`Loading`.

A graph whose description is wrong says why in its place. `page` gives the words that stand in a
graph's plot as its `notice`, and under `kept` what stands beside its title where the recording
keeps what it splits for part of the range alone, or holds none of it.
A description that cannot be laid out, such as one where two modules overlap, is refused whole and
leaves the page as it was.

### Process history in Settings

The bundle offers the histories of open files and of sockets in Settings. Both
permissions start off. Numeric traffic counts do not enable either history.

`just desktop-test` tests the app with the bundle's features, and starts its
recorder as the ordinary app does, in a temporary home. In this build only the app's own
live recording offers the Settings switches. The recorder can resume a
previous choice but cannot grant access. A named recording or playback
does not start private collection. The app has no automation socket and
the helpers reject trial controls.

Run the controlled checks from the repository root to exercise the switches
and process cards without collecting private data from other apps.

```sh
just descriptor-check
target/debug/flightctl --descriptor-trial settings --command page
```

The check opens a live dashboard on the test platform and enables both sources
in Settings. It waits for the ordinary minute save, so allow up to two minutes.
Each pair in the reply lists the changing child first and the steady child second.
In `live` the children have one and five listeners. In `during` the first
child has added one file and one listener. In `later` it has replaced both
on the same descriptor numbers. The counts stay the same. Debug builds
compare each revealed path and endpoint with the children's own handles.

A third child starts and exits between those holds, before the minute saves.
After the save, `short_lived` shows its seven file entries and five network
sockets, including three listeners. The check looks up its exact identity
at both surrounding seconds and requires both searches to finish without
listing it. For each populated card, the sample and the shared file and
socket scan interval must fall within the time the children held those
handles open.

A fourth child opens the same number of handles and exits between two
consecutive sweeps. The trial starts it after the first sample is written
and reaps it before the next sample starts. The steady child's card gives
the second sample's clock. An exit can appear in search, but
`between_sweeps` must report `no observation`. After recorder restart the
trial repeats the searches and checks the saved entries and scan times again.

After restarting the recorder, `reopened` must match `live`. The check cancels
one deletion, then confirms deletion of file history. After the other two children exit,
`prior` and `continued` show only socket history, from before and after deletion.
The reply contains states and counts only. The check removes its recording.

Run `target/debug/flightctl --descriptor-trial withdraw-network --command page`
with the same helpers to turn off internet socket history during recording.
The trial waits for both sources to save, then confirms deletion during
the next unsaved minute. The open card must lose access to socket details.
After restart and process exit, the trial checks each second around
confirmation for uninterrupted file history. The file lists grow from five
entries to six before withdrawal and seven afterward. They still include
the local Unix socket path. Internet endpoints and listeners stay unavailable.

Run `target/debug/flightctl --descriptor-trial renew-network --command page`
to turn socket history back on during recording. The card left open across
deletion must still say `Denied`. Reopening an old second under the new
permission must give `No observation` for sockets. This includes the last
tick before renewal and a child that ran only while socket history was off.
File history still identifies that child. A listener that stays open can
appear in a fresh observation. The trial checks the new lists again after
recorder restart and process exit.

Run `target/debug/flightctl --descriptor-trial renew-files --command page`
to repeat the check with file history off and then back on. The open card
must hide file paths, including the local Unix socket path. Earlier seconds
must stay empty for files even after the recorder restarts. The child that
runs only while files are off still has five internet sockets, three of them
listeners. In both renewal trials, debug builds compare the steady child's
other list with its open handles every second across both changes.

Run `target/debug/flightctl --descriptor-trial eligibility --command page`
with the debug binaries built by `just descriptor-check`. The ordinary
selector and encoder process the full sample. Before the scanner receives
it, the trial keeps only the controller's children and excludes the
recorder. The native scanner reads real handles. This checks coverage
within that controlled population only.

Two children stay alive. Two more join and exit while recording continues.
They have equal counts but different paths and endpoints. The trial takes
two consecutive samples before, during and after their overlap. It checks
each child's PID and kernel identity in the ordinary recording and matches
the identities, times and counts in both archives.

After restarting the recorder, the live dashboard opens all four cards
at the same earlier second. The two steady children must also have fresh
observations from the new run. After every child exits, the trial checks
all six samples in the saved recording. Expect 16 observed cards, 12 cards
with no private details for the controller and recorder, and eight searches
outside the two arrivals' lifetimes. Each observed card must show the exact
files, Unix sockets, connections and listeners the child reported. The
command returns counts and statuses and keeps paths and endpoints private.

The trial reports a seventh tick separately under `exit_before_scan`.
The helper pauses after receiving all four identities. The desktop
reaps one of the new children before releasing the scan.
The ordinary sample must still contain that child. Both archives must
contain only its three neighbors. On the historical card, `departed` must
say `No observation` for both sources with no reveal controls. The three
`neighbors` must retain their exact lists. This tests an exit during
handoff. A process that lives entirely between samples can still escape
observation.

Run `target/debug/flightctl --descriptor-trial overflow --command page`
to send 7,094 synthetic start, exec and exit triples through the tracker
in one second after granting both permissions in Settings. No processes
are spawned for the triples. The two controlled children hold real files
and sockets. After the recorder restarts and the children exit, the check
reads the event sequence back and opens both process cards at the burst
and again in a distinct run.

The sample can hold 20,736 events. `sample_omissions` counts starts, execs
and exits beyond that prefix, including concurrent native activity. The
same counts must appear in `journal_suffix`. `missing` counts absent replay
events and `lost_readings` measures the increase in Settings during replay.
Both must be zero. `inline` counts the events physically present in the
sample. The check and the CPU benchmark use ordinary event capture and
publication under `history-trial/recording`. Only the controlled children
can contribute private lists. The ordinary recorder keeps short sequences
inline and publishes complete [event journals](../docs/recording-format.md#event-journal)
for overflowing ticks, independently of either permission.

#### Combined recorder CPU

Run `just descriptor-cpu` from the repository root on an awake Mac. Allow
about six minutes after the release build. Avoid competing builds, and save
the JSON with the revision and the Mac's workload. To repeat with the same
binaries, run `target/release/flightctl --descriptor-trial cpu --command page`.
The short `cpu-smoke` variant runs in `just descriptor-check`, reaches
300,000 events at tick 9 and always reports `verdict: smoke`.

The trial runs as a job of launchd labeled `dev.flightdeck.trial`, since macOS
runs a program started from a shell on other cores. The command waits for the
job, prints its reply and removes it. It needs you logged in on the Mac's own
screen, and an M5 Pro, whose clocks the limits count by. It refuses to start
beside the job of another run. A run stopped early leaves its job measuring, and in launchd after that, until
`launchctl bootout gui/$(id -u)/dev.flightdeck.trial` removes it. The smoke
variant runs in place.

The headless window enables both histories in Settings in a fresh recording.
Two children hold distinct lists for inspection after exit. A third holds
13 file entries and two connected sockets. Each tick the helper repeats the
native scan against that child for 915 modeled process identities, replacing
14 each tick. Half of them call the kernel between any two ticks, as at least half
of the file readings on a Mac under a compile load belong to processes that do not.
This measures scanning and saving shared handles. It leaves out
the discovery and scheduling cost of 915 real processes and the storage cost
of more diverse paths. The ordinary recorder still sees native activity.

At ticks 68, 97, 129, 155, 178 and 213, the tracker fills the current interval
to 100k, 200k, 300k, 300k, 200k and 100k events, respectively. Starts, execs
and exits already seen count toward each target. The remaining events use
synthetic identities, without spawning processes. The driver waits for
330 ticks, checks both archives from tick 5, restarts the recorder and reads
the event journal and both process cards. An incomplete history, skipped tick,
full-stream drop or discrepancy between the inline omissions and journal
fails the command. This cannot detect a process the tracker never saw.

Both private histories are saved in the six seconds after each wall minute,
files first and one step a second, so a burst there costs more than the same
burst elsewhere. The first burst meets them when the command starts 55 seconds
into a minute, and the last when it starts 30 seconds in. Start one run at each
before calling the 100k bursts passed. The recorder seals its own minutes from
ticks 60, 120 and 180 on for up to 45 seconds, at a fifth of a percent of one
core, longest where the minute held a burst, so all bursts but the one at tick
97 can share their seconds with a seal. No burst meets a memory listing, which
`top` makes about every 62 seconds. One takes 65 to 100 ms, and at the highest
clock that alone is more than any second of a 100k burst may take in all. In
use, about one burst in nine meets one.

A successful command means the measurement completed. Check `result.verdict`
for the [CPU budget](../docs/implementation-plan.md#recording-cpu). It judges
`full_speed_ppm`, the share of the cycles one Performance core turns at its top
clock, where 50,000 means 5%. `cpu_ppm` beside it is the share of a core's time,
which Activity Monitor shows. Each burst is judged in seven
seconds, each between consecutive tracker cuts, and takes the worst of their
verdicts. Its events all arrive just before a cut, so `arrival` is the second
that ends there. `saving` is the six after it, in which the recorder saves
the tick's sample and then [the rest of its
events](../docs/recording-format.md#event-journal). The driver polls the
recorder and descriptor helper about every 20 ms. Paired reads under the
tracker lock bracket the cuts. The report bounds every rolling awake minute
between cuts, the first minute after the last burst and the final minute. The
worst lower and upper bounds can occur at different times. `cycles_min` and
`cycles_max` cover just the recorder and descriptor helper over those intervals.
macOS gives only the CPU time of the other children, so `cycles` adds that time
at the lowest clock of any core to a lower bound and at the highest to an upper.

Each CPU bound includes `other_children_ns` for the recorder's other
children. At each cut with no footprint listing running, the recorder
reads the CPU of children it has waited for (`child_cuts`). One listing
program stays alive for the whole run and runs as root, so macOS refuses
its exact CPU until the recorder reaps it. At a cut while it lives
(`live_child_cuts`) the recorder names it and adds its own TIME column,
rounded down to a hundredth of a second, to the total reaped before it.
Once a tick the driver also reads the listing through `/bin/ps`, which
rounds to the nearest hundredth. A reading between two cuts that name the
same listing bounds its CPU at that moment from 6 ms below to 5 ms above,
since `ps` also counts up to half a millisecond that the process's own
counters leave out. A second between two equal readings can therefore hide
at most 11 ms of a listing. The listing sleeps from the end of one list until the next is due.
A cut names it at rest until about four seconds before that, and a second
between two such cuts, neither of them the first, holds none of its CPU. A
copy of the listing started by `launchctl submit` had used exactly 0 ns more in its
resource coalition at each of 169 reads between lists. The driver ignores a
child that has ended, since `ps` gives it a time of zero.

The upper bound counts all the work that could fall in the window. The
lower counts only work that must fall inside it. `listings` gives each
listing's last reading beside `final_ns`, the CPU its wait returned. A
reading that contradicts a cut or that total invalidates the trial, and
so does a failed wait or a listing still outstanding at shutdown.

The reaped CPU total bounds windows extending into startup or shutdown.
An upper bound reaching the limit leaves the result inconclusive unless a
lower bound proves failure. An additional hour or day builder also prevents
a pass because its lifetime total cannot locate its work within the run.
The command therefore refuses to start where it would still record as the hour ends.

The ordinary recorder also queries per-process traffic counters every tick,
independently of permission to save socket details. `workload.network_queries`
counts completed queries, including those that returned no sockets.
`missing_network_queries` counts ticks without a completed query, including
the retry delay after a failure. Any missing query prevents a pass because
the run omitted part of the ordinary workload. A measured overrun still fails.

#### Retention

To check retention separately, run `target/debug/flightctl --descriptor-trial retention --command page`
with the same helpers. Allow about 90 seconds. The trial shortens retention
from two minutes to one in Settings. It checks that both lists on the older
card change from `Observed` to `Expired` and that the recorder removes their
saved batches. Restoring the two-minute period must leave those lists expired.
The newer card must still show the same files and sockets after both children exit.

An automation build with matching `incident-probe` helpers accepts
`--process-history` only with a live `--files PATH/recording` outside the
installed recording. Use a dedicated private folder. In that mode, turning a
source on authorizes recording for **all accessible processes**. Files includes
local socket paths. Internet sockets includes endpoints and listening ports.
Each permission starts off and persists separately across restarts of the recorder and
of the Mac. The first recorder after a restart of the Mac deletes what both saved.
History lasts at most 12 hours on the same boot, subject to the recording's
shorter retention period. Turning a source off asks before deleting its history.

With Settings open on that live recording, `page` reports
`result.settings.process_history`, and what the page says under each choice as
`result.settings.process_history_says`. The control command is
`process-history files|network on|off|keep|delete|retry`. Use `keep` to cancel
or `delete` to confirm. A pending deletion offers another `delete` attempt.
Saved recordings never offer these controls.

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

A scan counts only when it ends within a second of its tick's reading. When this
Mac is too busy for that, the trial fails and says so, and it can be run again.

Read `result.process.detail.descriptors`. A file count includes local sockets.
A network count includes listeners. Coverage describes the whole scan.
An off or unavailable choice has no count. No command reveals a path,
address or port. The installed bundle excludes the trial.

For a check through the collector executable, run the following from the
repository root.

```sh
just descriptor-check
target/debug/flightctl --descriptor-trial recorder --command page
target/debug/flightctl --descriptor-trial recorder-live --command page
```

The first command after the build records three ticks of ordinary system activity. Only the controlled
child can contribute private file and socket lists. After the recorder and
child exit, the desktop opens the recording, searches by PID and requires the
child's boot and kernel identity. The debug check compares the revealed rows
with the child's own list. The command returns only counts under `result`
and removes the recording. Expect five file entries including a local socket,
and three Internet sockets including one listener. Use `recorder-files` or
`recorder-network` to check one permission with the other off. The two-source
check uses the independent event journal. The single-source checks use inline events.

The `recorder-live` check records seven ticks. It asks for publication every
two ticks, waits for both archives to publish and opens one more file and
listener in the child. The first tick on the live process card must still
show the original lists. After shutdown the last tick must show six files
and four Internet sockets including two listeners. Debug builds verify
the individual entries. Only counts appear in `result.live` and
`result.stopped`.

To follow two lifetimes in one continuous recording, run

```sh
target/debug/flightctl --descriptor-trial recorder-children --command page
```

The trial records ten ticks and requests publication after each tick. It checks both
sources on the first child's card at every tick (`result.verified_ticks`). The second
child starts after both sources publish and exits while recording continues. In `result`,
`before` shows the first child alone with five files and one listener. During the overlap,
`live.first` shows six files and two listeners and `live.second` shows nine files and five
listeners. The trial reopens the recording after shutdown. It checks that the second child
is absent before its start and at the final tick, and that the recorder and controller
have no private observations at the shared second. Check that `continued` matches
`live.first` and that `reopened` matches `live`. Debug builds also compare the individual
rows with each child's handles.

Build both `collector` and `recording_build` with `incident-probe`. The collector accepts
`--trial-descriptors files|network|both all|KERNEL_ID|children:KERNEL_ID` only with
`--seconds 1` through `--seconds 599`. The last argument is a nonzero kernel
lifetime ID on this boot. With `children:`, only direct children of that lifetime
are eligible, excluding the collector. Each sweep must confirm the parent and the
child's identity and PID version. The explicit alternative `all` requests every
eligible process of the recording user. `--files` must name `files` under a
parent the collector can create exclusively.

After each successful ordinary append the collector hands the helper
the selected process identities through four reusable buffers. The helper
checks process creation and ownership around the scan. Each source saves
independently at the next minute boundary or after 60 ticks. Use
`--trial-flush-ticks N` (1 through 60) for shorter batches. Live inspection
can read published batches. The final partial batch is saved at clean
shutdown. An interrupted trial can lose unpublished observations. A full
handoff queue leaves a gap and reports the missed tick on standard error.
A failed startup withdraws its grants. Once the scanner starts, a failed
save leaves earlier publications intact and the other source keeps running.
A manual collector run leaves private paths or endpoints beside the recording.
Remove the entire trial parent when finished. The installed collector and
ordinary recordings leave this option disabled.

To inspect a recording with the ordinary appender and both private writers
still open, run the two-sample check.

```sh
target/debug/flightctl --descriptor-trial during --command page
```

Under `result`, `first` and `held` should both show five file entries and one
TCP listener. The child opens another file and listener before the next
sample. In `partial`, only files have been saved for that sample. Expect six
file entries and “No observation” for network. In `second`, expect six
entries and two listeners. In `withdrawn`, the first card should say
“Denied” for files and still show one listener.

In the debug build this command also reveals files and sockets on the
second card and then on the first, while the child and both writers are
still running. It matches every displayed entry to the child's own handles
and checks that revealing them leaves the public reply unchanged.

To distinguish a verified empty list from an incomplete scan, run
`target/debug/flightctl --descriptor-trial coverage --command page`.
This debug trial pairs a controlled child's file history with four
synthetic socket observations. It checks the rendered titles after exit,
reveals the one known listener locally and returns to the first hold.
The public reply carries counts and coverage only.

A denied or missed lookup, or a truncated descriptor list, marks the shared
scan as `Partial`. The two histories may have different gaps. Each shows
the handles it actually observed. A partial scan omits a zero listener or
local socket count because unread descriptors could change the answer.
Unsupported descriptor types such as pipes have their own count.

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

A default launch keeps running once its window closes, with no Dock icon, so collection goes on and
no reading is missed. Its item in the menu bar shows what the user chose under Menu bar in Settings,
and until they do what the processor did over the last minute, each App in the color the window
gives it, beside a bar for memory and one for graphics. A click on it opens the popover, which
brings the window back, as does opening the app again, and a right click or Control-click opens a
menu that brings it back too and has Quit. Quit asks the recording process to stop, so it seals what
it holds, and kills it and the programs it started if it has not exited within five seconds. A
launch with `--files` quits with its last window, unless a control socket drives it, since `show`
then opens the window again.

The process macOS starts from the bundle is the app, which comes back with its window closed after
a crash and never starts at login. No launchd job runs it, and a start removes the job an earlier
release left. A test build's bundle carries the build's own identity, so opening it never reaches
the installed app.
[Running as the app macOS opens](../docs/architecture.md#running-as-the-app-macos-opens)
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
for one moment. Apps, Memory, Disk and network, Heat and power, and Keeps coming back are boards of
their own, and each keeps its own arrangement. Point at any chart and every module reads that second. Drag across one
and all of them show that range, each reading beside a chart and each App in the table its average
over it. While a recording is younger than the range the window opened with, or went on after a pause
longer than it, the charts show only as much as holds what was recorded since, and leave room for what
comes, so that they grow seldom. A range picked since then keeps its length. The strip under the bar
holds the whole recording: drag across it to pick a range, drag the marked range or its ends to move
or resize it, and press beside it to bring it there. An App keeps one color in every chart, legend and row, and its layer in a chart keeps its
place while the range moves on. The key under a chart names the Apps that read most, and pointing at
any layer names it. Pressing an App's row lists the programs it runs under it. The table can
list every program or every process instead, and finds a row by part of its name. A press on a graph's title opens
its Data table, which gives each line's mean and highest over the range, the App with the highest
mean first. What adds several Apps up, such as Other apps, has a highest over a range of an hour or
less, for one day.

Click a chart to pause at a second, use the arrow keys to step between seconds,
and Go to latest reading, or Escape, to follow the live Mac again. Space pauses and goes on. Rest
the pointer on Settings, Edit or a button beside the range to read what it does and which key does
the same.

Open an App in the table into its programs and a program into its processes, each with the
readings of the table's columns, and press a process for its card. **Processes** lists the
processes that read most under any column, their means over the range or their readings at a
second you hold, and keeps the others together in one row. It is read over spans of up to an hour
apart from the graphs, so its heading names the stretch it covers.

The last row of that list searches every process by executable name or exact PID, those too short
for a sample too, and says when each was seen. Over a range longer
than an hour it covers the newest hour and says so. With a second held it covers that second, and
**Whole range** goes back to the range. The interval stays fixed while you search. The list
shows up to 128 matches, the ones that used most CPU, with a bar for when each ran. Narrow the search
to find a job beyond the limit. Press a match to follow that process alone through every graph, or
its **Details** to open its card beside the list, where **Show in graphs** does the same. On the card the
boot and kernel ID distinguish processes that reused a PID. A recorded start or executable change can
identify a short job even if it ended before the next sample.

To find which instance of a program grew, hold a second and open a result's **Details**.
**Resident memory** shows the memory it had in RAM and **Memory footprint** the
memory macOS charged to it. Both can be read on the first sample.
Open another result's **Details** to compare another instance at the same second.
To compare across seconds, check that the boot and kernel ID still match.

The card shows when the process ran in the interval, the CPU it used while it ran, how much of that
time the Mac's fastest cores ran and its most memory, and in a trial recording the evidence of its whole life. **Located** is time attributed by samples.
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
hold no lifetime evidence, so their cards leave it out. Escape closes the card, and then, as
**Back to** the page behind does, returns to the charts. Search and inspection share one
background worker.

Live charts keep scrolling under the pointer. The cursor stays with the pointer and every module
shows the reading passing beneath it. The card beside the pointer starts with the layer or line
the pointer lies on. Leaving the plot restores the live or paused selection. A
click on a plot, or a step with an arrow key, holds that reading instead: every
page then shows it and marks it on each chart. A hover still shows the hovered second across the
page, and leaving the plot returns to the held one, until Go to latest reading or another
recording lets it go. Missing readings stay unavailable. Charts retain their time range and
position during inspection.

Open recording uses the native folder picker. The page reads the new recording before
switching to its newest second. A failed open leaves the current recording, range and
pin in place with a notice explaining why. A successful open keeps a duration such as
Last 5 minutes. An interval dragged on the old recording resets to Last 15 minutes.
Closing the window and opening it again returns to the live recording.
The menus at the top of the screen hold what every Mac app has there, such as hiding the app and
minimizing its window, with the usual keys. View lists the pages in the order of their tabs, and
Command with a tab's place turns to its page.

Rendering uses GPUI's Metal backend, canvas paths and a virtualized list of panel rows. A
250 ms main-thread timer ticks the page and the recording process, with an 8 ms poll while the
page settles after a hide, a show or a hover (`src/collector_lifecycle_application.rs`). The page
reads chart data when the selection changes, when a watch wakes or at each tick without a watch
(`src/live_files_chart.rs`, `src/live_files_watch.rs`). A page reaches
back up to a week from its newest second, subject to retention. A dashboard reads each
second up to half an hour. Past that it reads the coarsest level whose span is no wider than the
time one point of its widest graph covers, and a coarser one where a read would pass its memory
(`../recording_files/src/level.rs`). A window macOS hides lets go of what its charts read, and the
frame that shows it again draws the files as read at the show. A held second keeps the charts'
window and shows the held second's reading from the files over them. A chart breaks its line
where a reading is missing, such as at a missed tick. On Frequency and Disk response,
each point averages only seconds with activity. An interval with no active reading leaves a gap in
the line. So does a pause longer than 15 seconds.
The [architecture guide](../docs/architecture.md#hiding-and-restoring-a-window)
describes hiding and restoring a window; the
[performance report](../docs/window-resume-performance.md) records profiles, measurements and
their limits.

An App macOS gives only coalition totals for, such as `WindowServer`, has CPU, disk
and power from those totals, and its memory as `top` listed it at most about a minute before. It
has no memory in a recording made by 0.8.20 or before. The table shows a dash where nothing was
read and a zero where zero was. The recording has no GPU readings by App, and no network ones from
before 0.8.34, which the table, the Network graph and the pages say.

The macOS text backend is enabled and checked
at startup; the earlier blank-text builds are unsuitable performance baselines.

Live controls expose accessibility roles, labels, stable identifiers and chart-step
actions through the macOS adapter. VoiceOver, native input and pixel verification
still require an interactive check; API integration alone does not establish parity.
What is known about drawing dense readings readably, and the drawings already ruled out, is in
[docs/chart-research.md](../docs/chart-research.md). What the app should look like, and the looks
already rejected, are in [docs/design-direction.md](../docs/design-direction.md).

## Measurement contract

Use optimized binaries with a visible foreground window. For live comparisons,
use one collector, the same recording and page, equal warmup/history length and the
same update cadence. Record actual window dimensions,
display scale, hardware, binary hashes, background activity and duration. Allow a
warmup before measuring idle. Alternate the implementation order on repeat runs.
Record macOS Reduce Motion and whether charts glided. Match both unless motion is the
variable being compared.
Compare process CPU as a percentage of one core, physical footprint separately
from RSS, and wakeup deltas. Do not apply the collector's 5% budget to the UI.

Historical cross-framework
measurements remain in [EVALUATION.md](EVALUATION.md); their Swift helper and paired
runner are available only in Git history before the client retirement.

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
