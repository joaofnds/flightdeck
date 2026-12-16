# Flightdeck

A macOS system monitor with a Rust/GPUI client and a Rust recording core, meant to be
the only monitor the Mac needs. It records process and system readings once a second and
keeps them for later inspection. The aim is every reading of the machine, its processes
and apps, its devices and its events, charts that explore any of them over any range, and
a way to see which processes, apps and events changed with a spike, a lag or a power
draw. Ordinary recordings omit open files, sockets, per-process network traffic,
inventory and most events. The design research is in
[docs/recording-research.md](docs/recording-research.md). Running the collector without
the app and reading it from Grafana are weighed in
[docs/headless-collector-research.md](docs/headless-collector-research.md). What is known
about drawing dense readings readably, and the drawings already ruled out, is in
[docs/chart-research.md](docs/chart-research.md).

## Collector

`collector` is the recording process. `collector --files PATH` reads process and system
counters once a second without root and records them into the recording at `PATH`, as
[the recording's files](docs/recording-format.md) lays them out: its acquisition thread appends
each second to the open file, and a seal thread, once a minute, turns what it holds into
minute files and starts `recording_build`, a process of its own for each build, to build the
hour file of each ended hour and the day file of each ended day
(`collector/src/files_run.rs`). [How the collector works](docs/collector.md) describes its
parts. The [recording budget](docs/implementation-plan.md#recording-cpu) covers both processes
together. At rest and at 1,000 forks a second, they may use at most 5% of one core over any
five awake minutes and 6% over any awake minute.

The collector refuses to start without `recording_build` beside it, so build both:

```sh
cargo build --release -p collector --bin collector --bin recording_build
./target/release/collector --files /tmp/flightdeck-files --seconds 300
```

`--seconds N` stops after N ticks, and `--until-input-ends` stops once standard input ends,
which the app that starts the process holds open and never writes, so the process ends with
the app however the app ends. Ctrl-C and SIGTERM stop it too. Each stop seals the run's last
file. Standard output reports recording state changes. To see the same tick positions and
cleanup results the desktop receives, set `FLIGHTDECK_RECORDING_PROGRESS=1` when starting
the collector. Each [cleanup report](docs/recording-format.md#retention) describes the last
pass. Repeated counts refer to the same pass until the next one finishes. The collector
sends diagnostics to standard error through a bounded queue and a separate writer thread.
A slow destination can lose reports without interrupting collection.
When the run ends it reports what it cost and counted over its ticks past the first,
the processes it missed, counted against the pid sequence between two marker children it
starts, the CPU its builders spent and the bytes it wrote.

To inspect lifetime CPU after processes exit, start a separate recording with a
fresh directory named `files`. Only open it with this build or a compatible newer
one. An older collector can discard history when recovering an unfamiliar exit.

```sh
trial=$(mktemp -d)
printf '%s\n' "$trial/files"
./target/release/collector --files "$trial/files" --trial-exit-cpu --seconds 60
```

For per-process traffic, use `--trial-network` in place of `--trial-exit-cpu` or
combine both flags in a fresh trial. Open the recording in this build, hold a
second on Apps and use **Find process** to see bytes received and sent. The
[trial](docs/recording-research.md#c5-process-network-bytes) keeps numeric
counts only. Older collectors can also discard ticks containing these counts.

In this build, choose **File → Open Recording** and select the printed directory.
In [Apps → Find process](desktop/README.md), a verified exit gives the final CPU
time. When the last reliable reading was taken while the process was running,
the inspector shows [a minimum](docs/recording-format.md#optional-exit-evidence).
The default recording format stays compatible with earlier collectors.

After every wake that carries a fork, the collector asks each pid past the newest it knows
whether a process holds it, and lists every pid when the pids it asked up to the last new
process it found, less those of processes it already knew, are fewer than the forks since it
last looked.

Delayed observations carry the tick number of the deadline actually reached, leaving gaps
instead of inventing catch-up samples. A returned IOReport or SMC read error makes that
source unavailable for the tick while collection continues; the next tick tries again with
the same resources.

One process records a recording at a time: it takes the recording's lock before it touches
anything else, and a second start refuses it. A recording deleted or moved while it records
ends the run. Recording directories are created with owner-only access, files with mode 0600,
and the directories the process makes lose the access-control entries they inherited.

New process and App GPU time is unavailable because the driver client counters do not prove
process ownership. Machine GPU activity, energy and memory remain recorded when available.
The recording keeps its readings for a retention period, one day unless Settings says
otherwise, and deletes them after it.

## Native desktop app

`mise.toml` pins the tools the repository uses, Rust 1.98.0 as CI does and `just`. With
Xcode's command-line tools and [mise](https://mise.jdx.dev) installed, trust and install
them once, then build, package and open the GPUI application:

```sh
mise trust
mise install
just dev
```

`just bundle` builds and packages without opening, and `just --list` shows each recipe.
A bundle built here carries the identifier `dev.flightdeck.desktop.build`, so macOS never takes
it for the installed app, which carries `dev.flightdeck.desktop`. Only the bundle check builds on
`main`, which a release ships, carries the release identifier, and the release refuses any other.
The build still records the user's own recording, so quit the installed app before opening it.
Mise acts only for a contributor who trusts the file, and without it the recipes in
`justfile` run as they are under Rust 1.98.0.

The movable bundle contains the app, the helper programs it starts, and schematic artwork.
Default launch follows the last fifteen minutes of live readings and records them through the
collector, which it starts as its recording process on the recording in the user's Flightdeck
folder, as the [desktop guide](desktop/README.md) describes. Closing the window leaves the app in
the menu bar and the recording going. Quit from the menu bar asks the recording process to stop,
so it seals what it holds, and kills it if it has not exited within five seconds. File > Open
Recording opens another recording read-only.

The UI uses GPUI's Metal rendering without a browser runtime. Its separate Cargo
workspace and lockfile keep UI dependencies apart from the recording core.
[Desktop usage and architecture](desktop/README.md) describes the resource pages,
source controls, bounded queries, development checks and performance tools.
[Architecture and contributor map](docs/architecture.md) explains the processes,
data flow and window restoration, with diagrams and links to the implementation and behavioral
tests.
[Verification and remaining native checks](desktop/LIVE.md) distinguish automated
checks from interactive macOS observations. Historical framework measurements and
the current toolkit decision remain in [the evaluation](desktop/EVALUATION.md).

## Release

Before tagging a version that switches the default recording to files, require the
[recording and display preflight](docs/implementation-plan.md#switch-decision) to pass
on that candidate. The [baseline](docs/phase-0.md) identifies the failures to repeat.

Pushing a tag `<version>`, such as `0.2.0`, releases the commit it names through
`.github/workflows/release.yml`. The version is `CFBundleShortVersionString` in
`desktop/Info.plist`, three integers, and the workflow refuses a tag that names another
version. `just release` raises it by a `major`, `minor` or `patch` step from the newest tag,
`patch` when none is named, commits it and tags that commit, and pushes nothing:

```sh
just release minor
git push origin main 0.3.0
```

The workflow waits for check to pass on the tagged commit on `main`, attaches the bundle
that check built for it to the release as `Flightdeck_<version>_aarch64.zip`, so no commit is
built twice, and writes the `flightdeck@<version>` and `flightdeck` casks to
[joaofnds/homebrew-tap](https://github.com/joaofnds/homebrew-tap):

```sh
brew install --cask joaofnds/tap/flightdeck
```

Check keeps each bundle 90 days, so tag a commit within 90 days of its push. `flightdeck`
stays on the newest version the tap has seen, so a tag for an older version writes only its
pinned cask. Writing the casks takes a `HOMEBREW_TAP_TOKEN` secret that can write that
repository's contents. `gh run rerun <run-id> --failed` repeats only the jobs of a run that
failed, which is safe since gh deletes the draft of a publish that failed and writing a cask
replaces the one there. The bundle has no Developer ID signature and is not notarized, so the
cask clears the quarantine macOS sets on a download. Clear it on a copy downloaded by hand
with `xattr -cr Flightdeck.app`. The bundle is built only for Apple chips.

Installing the cask makes the app a launch agent, which starts it hidden at login, and
uninstalling it removes the agent. `brew upgrade --cask flightdeck` stops the agent, which asks
its recording to stop, replaces the bundle and registers the new version's agent, which starts
hidden and records again. Homebrew stops the app as the installed cask says, so this begins
with the upgrade after the one that installs a cask saying it. Where the old app is still in
the menu bar after an upgrade, take Quit there and open the app again.

## Recording inspection tools

To measure process tracking under a load you choose, `forkrate` forks children at a fixed
rate, `followprobe` counts the children the tracker finds and misses at a given look interval,
and `burst_minute` runs `followprobe` 15 seconds into one minute of the collector, with a
30-second burst of forks from two generators whose children live 6 ms. Its `--rescan-ms` sets
only followprobe's interval. It prints the date, the load average and the power source before
both reports.

```sh
cargo build --release
./target/release/followprobe 5 1000 30 6 1   # LOOK_MS PER_SECOND SECONDS CHILD_MS GENERATORS
./target/release/burst_minute --rescan-ms 5 --per-second 1000 -- \
  ./target/release/collector --files /tmp/burst-files
```

## Check

New and changed code here follows [docs/coding-style.md](docs/coding-style.md). The
collector's older code does not follow it yet.

GitHub Actions runs the check on every push to `main` and every pull request, under the
toolchain `.github/workflows/check.yml` names. Its check job runs
`just check-root` and its desktop job `just check-desktop`, the two recipes `just check`
runs, so a step added to either runs in CI and on your machine alike. `just check` runs the
formatting and lint recipes of both workspaces before any test. `check-root` formats,
lints and tests the root workspace through `fmt`, `clippy` and `test`. `check-desktop` does
the same for the desktop workspace through the recipes named `desktop-`, and last runs
`bundle-check`, which packages the app and compares the bundle's executables with the ones the
build made. CI also runs `just test-recording-capacity` in its capacity job, which builds the
recording's hour and day files at the format's bounds, optimized. It is separate from
`just check` and opt-in locally.

CI adds only what its runner needs. It skips the tests in modules named `this_mac`, since its
virtual Mac lacks the hardware they read. The repository installs no git hook, so nothing runs
on your machine unless you run it. A clone that set `core.hooksPath` for the hook this
repository once carried can drop it with `git config --unset core.hooksPath`. To run the main
checks under that toolchain, and optionally the additional workload CI always runs:

```sh
just check
just test-recording-capacity
```

`just coverage` reports the lines the tests run, with the cargo-llvm-cov that `mise.toml`
pins, as HTML in `target/llvm-cov/root` and `target/llvm-cov/desktop`. `just mutants --file PATH` reports the changes to that file that no test of its
package notices, with the cargo-mutants `mise.toml` pins. A change that keeps the collector
running past the tests' time limit shows as TIMEOUT rather than caught.
