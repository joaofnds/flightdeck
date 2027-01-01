# Flightdeck

Flightdeck is a system monitor for Apple silicon Macs. Watch your Mac live, or
go back to the moment the fans sped up and see which apps and processes were
busy, even if they've since quit.

## Install

You'll need macOS 14.4 or later and [Homebrew](https://brew.sh/). Flightdeck
isn't signed with an Apple Developer ID or notarized. The Homebrew cask removes
the macOS quarantine flag when it installs the app.

```sh
brew install --cask joaofnds/tap/flightdeck
open -a Flightdeck
```

Open Flightdeck to start recording. Closing the window keeps it recording
in the menu bar, where a small graph shows which apps kept your processor busy
over the last minute, beside a bar for memory and one for graphics. Under
**Menu bar** in Settings you choose what it shows: bars, rings, numbers or graphs
of nine readings, in the order and the colors you want. Click it for the last five
minutes, the apps behind them, and your Mac's memory, temperature, fans, disk and
network. Click a moment there to open the window at that second. A warning sign
there means that readings are being lost, and a click says why. Right-click it and
choose **Quit Flightdeck** to stop recording. After you log in or restart
your Mac, open Flightdeck again to resume recording.

## Trace a CPU spike

Flightdeck opens on **Simple**, which shows one part of your Mac at a time and names the
app behind most of it. **Everything**, beside it, puts every graph and a table of your apps
on one page.

On **Everything**, click a spike to read the same second in every graph and in the table. To
jump straight to an app's highest reading, click the title **Processor** and pick the time
beside that app under **Read at**. Drag across a graph to zoom to that stretch.

In this sample recording with fictional apps, **45%** of the processor was in use at
**18:09:40**, **36%** by Studio alone. The super cores, the Mac's fastest, were **79%** busy,
and the performance cores **27%**.

![Everything held at the processor's peak, with each app's share in color, a table of apps, and memory, every core, both kinds of core, disk and network at the same second](docs/screenshots/overview.png)

**Apps** shows where it went at that second. Click Studio in the table to list its programs,
and a program to list its processes. Here, Studio's Renderer was using **32%**.

![Apps at 18:09:40, with Studio split into Renderer at 32% and its main program at 3.9%](docs/screenshots/processes.png)

**Memory**, **Disk and network** and **Heat and power** work the same way.

**Keeps coming back** counts how often your Mac was busy, short of memory or hot over the last day
or week, and which app was behind it each time. Click a time to see it in every graph.

**Edit** on any page but Simple moves, resizes, adds and removes what it shows.

## What stays on your Mac

Flightdeck samples once a second. It records the readings your Mac makes
available, including CPU and GPU activity, memory use, disk and network
throughput, power, temperatures, fan speeds and battery status. Gaps in the
charts mean readings were missing.

The recording includes app and process names, app paths, process IDs, starts
and exits, and readings such as CPU, memory, disk and network activity. Flightdeck can
miss short-lived processes. The **Graphics** graph shows the Mac as a whole, and so does the
**Network** graph for the time recorded by version 0.8.33 or earlier, which did not record which
app the network was for.

To check one process, click a second in **Apps**, choose **Processes** in the table, then
**Search every process by name or PID** under it. Rest the pointer on a process and open
**Details**. **Network in** and **Network out** are what the process moved over connections that
leave the Mac, and **Within this Mac** is what stayed on it. A dash means that macOS gave no count,
and **0 KB** that the process moved nothing. These counts include no addresses, ports or packet
contents.

Flightdeck can also remember which files and connections each process had open. Turn on **Files
and local sockets** or **Internet sockets** under **Settings → Recording**. Both are off until you
do, and nothing from before then can be filled in. File names and addresses can be private, so
**Details** hides them until you choose **Reveal files** or **Reveal sockets**. They stay on your
Mac, beside your recording. Flightdeck keeps them for 12 hours at most, and if you quit it,
deletes the old ones when it next opens. Turning a choice off deletes what it saved. After your
Mac restarts, both choices stay as you set them, and Flightdeck deletes what they saved when it
next opens.

Your recording stays on your Mac in
`~/Library/Application Support/Flightdeck/recording`. Flightdeck keeps **one day**
of history by default. Set the period in minutes, hours or days in
**Settings → Recording**. Time asleep counts. Time powered off does not, so
you may still find readings from before a long shutdown. If you shorten the
period, expired readings disappear from view before Flightdeck finishes
freeing the disk space.

The list of ranges changes what you see. You can also type one there, such as **yesterday**,
**3pm - 4pm** or **2h**. You can show up to a week at once if you keep that much history. To
search for a process across an interval, zoom to an hour or less and choose **Processes** in the
table.

## Update or uninstall

Update with `brew upgrade --cask flightdeck`. To remove the app and keep your
recording, run `brew uninstall --cask flightdeck`. That also leaves the files and
connections you had Flightdeck remember, so turn those choices off first to delete them.

To **also remove your recording, preferences and log**, use the command below
instead. Copy any history you want to keep outside the Flightdeck folder first.

```sh
brew uninstall --zap --cask flightdeck
```

## Report a problem

[Open a GitHub issue](https://github.com/joaofnds/flightdeck/issues/new) with
your macOS and Flightdeck versions, what you did, what you expected and what
happened. Check screenshots for private app names and paths before posting.
You can report a problem without sharing your recording.

To build, test or release Flightdeck, see the [contributor guide](CONTRIBUTING.md).
