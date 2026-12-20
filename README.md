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
in the menu bar. Click the menu bar icon to reopen the window, or right-click
it and choose **Quit Flightdeck** to stop recording. After you log in or
restart your Mac, open Flightdeck again to resume recording.

## Trace a CPU spike

Click a spike on **Overview** to inspect the same second across all the charts.
To jump straight to the highest reading in view, click **Data** on **CPU activity**
and select the **Peak time** for **All cores**.

In this sample recording with fictional apps, CPU usage peaked at **71.5%**
at **18:09:43**. Power draw reached **42.9 W** at that second, while GPU
activity had already started falling.

![Overview with a shared cursor at the CPU peak across CPU, GPU, memory, power, disk and network charts](docs/screenshots/overview.png)

Scroll down to **Top apps at the selected time** and click the app at the top
of the CPU ranking. **Apps** opens at the same second. Here, Studio's Renderer
was using about five and a half cores. Overview measures CPU across the whole
Mac. On Apps, **100% means one core**, so Renderer reads **546.8%**.

![Studio at 18:09:43 with Renderer using 546.8% CPU and the main Studio process using 70.1%](docs/screenshots/processes.png)

## What stays on your Mac

Flightdeck samples once a second. It records the readings your Mac makes
available, including CPU and GPU activity, memory use, disk and network
throughput, power, temperatures, fan speeds and battery status. Gaps in the
charts mean readings were missing.

The recording includes app and process names, app paths, process IDs, starts
and exits, and readings such as CPU, memory and disk activity. Flightdeck can
miss short-lived processes. It records network traffic and GPU activity for
the Mac as a whole, without assigning them to individual apps.

Your recording stays on your Mac in
`~/Library/Application Support/Flightdeck/recording`. Flightdeck keeps **one day**
of history by default. Set the period in minutes, hours or days in
**Settings → Recording**. Time asleep counts. Time powered off does not, so
you may still find readings from before a long shutdown. If you shorten the
period, expired readings disappear from view before Flightdeck finishes
freeing the disk space.

The time picker changes what you see. You can show up to a week at once if
you keep that much history. Pin a second to inspect it in **Apps**. To search
for a process across an interval, zoom to an hour or less.

## Update or uninstall

Update with `brew upgrade --cask flightdeck`. To remove the app and keep your
recording, run `brew uninstall --cask flightdeck`.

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
