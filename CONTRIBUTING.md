# Contributing to Flightdeck

Flightdeck has a Rust recording core and a native Rust desktop app built with GPUI.
See the [user guide](README.md) to install a release and explore a recording.

## Native desktop app

`mise.toml` pins the tools the repository uses, Rust 1.98.0 as CI does and `just`. With
Xcode's command-line tools and [mise](https://mise.jdx.dev) installed, run the following
commands from the repository root to install the tools and open a development build.

**Quit the installed app first.** Both builds write to the same recording.

```sh
mise trust
mise install
just dev
```

`just bundle` builds and packages without opening, and `just --list` shows each recipe.
Local builds use the bundle identifier `dev.flightdeck.desktop.build`. The release
workflow accepts only the bundle built by the check on `main` with the release identifier
`dev.flightdeck.desktop`. The recipes also work without mise under Rust 1.98.0.

The bundle includes the app and its helpers. On launch the app
starts the collector and shows the last fifteen minutes of live readings. Quitting
from the menu bar asks the collector to seal its last file and stop. The app kills
the collector if it hasn't exited within five seconds. **File → Open Recording**
opens another recording read-only.

The UI uses GPUI's Metal rendering without a browser runtime. Its separate Cargo
workspace and lockfile keep UI dependencies apart from the recording core.
[Desktop usage and architecture](desktop/README.md) describes the dashboards,
the commands that drive them, development checks and performance tools.
[Architecture and contributor map](docs/architecture.md) explains the processes,
data flow and window restoration, with diagrams and links to the implementation and behavioral
tests.
[Verification and remaining native checks](desktop/LIVE.md) distinguish automated
checks from interactive macOS observations. Historical framework measurements and
the current toolkit decision remain in [the evaluation](desktop/EVALUATION.md).

## Check

New and changed code here follows [docs/coding-style.md](docs/coding-style.md). The
collector's older code does not follow it yet.

GitHub Actions runs the check on every push to `main` and every pull request, under the
toolchain `.github/workflows/check.yml` names. Its check job runs `just check-root`, its
desktop-lint job `just desktop-lint`, its desktop job `just check-desktop` and its descriptors
job `just descriptor-check`, the four recipes `just check` runs, so a step added to any runs in
CI and on your machine alike. `check-root` formats, lints and tests the root workspace through
`fmt`, `clippy` and `test`. `desktop-lint` formats and lints the desktop workspace, and `just
check` runs it first. `check-desktop` tests that workspace through `desktop-test`, and last runs
`bundle-check`, which packages the app and compares the bundle's executables with the ones the
build made. `descriptor-check` runs the trials of open file and socket histories. CI also runs
`just test-recording-capacity` in its capacity job, which builds the recording's hour and day
files at the format's bounds, optimized. It is separate from `just check` and opt-in locally.
So is `just agent-check`, which CI's desktop job runs, since it loads a test build's launch
agent into launchd and shows its window, once in full screen.

On `main`, CI aims to finish in under ten minutes. When all five jobs restore their exact
Rust cache keys, the check fails if more than 15 minutes elapse from the start of the run
to the verdict. A missing or partial cache can require a full rebuild, so those runs keep
the longer job limits. A partial rerun counts from the earliest attempt whose results
it still uses. Choose **Re-run all jobs** for a fresh measurement.

CI adds only what its runner needs. It skips the tests in modules named `this_mac`, since its
virtual Mac lacks the hardware they read. The repository installs no git hook, so nothing runs
on your machine unless you run it. A clone that set `core.hooksPath` for the hook this
repository once carried can drop it with `git config --unset core.hooksPath`. To run the main
checks under that toolchain, run `just check`. The second command runs the optional capacity tests.

```sh
just check
just test-recording-capacity
```

`just coverage` reports the lines the tests run, with the cargo-llvm-cov that `mise.toml`
pins, as HTML in `target/llvm-cov/root` and `target/llvm-cov/desktop`. `just mutants --file PATH` reports the changes to that file that no test of its
package notices, with the cargo-mutants `mise.toml` pins. A change that keeps the collector
running past the tests' time limit shows as TIMEOUT rather than caught.

## Collector

`collector --files PATH` records process and system counters once a second without
root privileges. The acquisition thread appends each second to the open file at
`PATH`. Once a minute the seal thread writes [minute files](docs/recording-format.md).
It starts a separate `recording_build` process for each completed hour or day
that needs a summary (`collector/src/files_run.rs`).

[How the collector works](docs/collector.md) describes its
parts. The [recording budget](docs/implementation-plan.md#recording-cpu) covers both processes
together. They must use under 5% of one core at full speed in every rolling minute of awake
time, including minutes that contain bursts. Measure each burst separately as well.

The collector refuses to start without `recording_build` beside it, so build both.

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
fresh directory named `files`.

```sh
trial=$(mktemp -d)
printf '%s\n' "$trial/files"
./target/release/collector --files "$trial/files" --trial-exit-cpu --seconds 60
```

Ordinary recordings include [numeric traffic counts](docs/recording-research.md#c5-process-network-bytes)
for reported sockets. To include them in the exit CPU trial too, add
`--trial-network`. Hold a second on Apps and open a process's **Details** in the
[process search](desktop/README.md) to see the bytes it received and sent.

In this build, choose **File → Open Recording** and select the printed directory.
On the card that **Details** opens, a verified exit gives the final CPU
time. When the last reliable reading was taken while the process was running,
the inspector shows [a minimum](docs/recording-format.md#optional-exit-evidence).
Ordinary recordings omit the final CPU counters at exit.

After every wake that carries a fork, the collector asks each pid past the newest it knows
whether a process holds it, and lists every pid when the pids it asked up to the last new
process it found, less those of processes it already knew, are fewer than the forks since it
last looked.

Delayed observations carry the tick number of the deadline actually reached, leaving gaps
instead of inventing catch-up samples. A returned IOReport or SMC read error makes that
source unavailable for the tick while collection continues. The next tick tries again
with the same resources.

Only one collector can write to a recording at a time. It takes the recording's lock
before it touches anything else. A second collector refuses to start. Moving or
deleting the recording ends the run. The collector creates directories with
owner-only access, removes their inherited access-control entries and creates
files with mode 0600.

The GPU driver counters don't establish which process owns each client. The
collector records machine GPU activity, energy and memory when available.
See [retention](docs/recording-format.md#retention) for how it expires readings.

## Recording inspection tools

To compare the recorder on identical process activity, run the replay alone.
It uses temporary recordings and synthetic inputs. It never needs permission
to inspect other processes.

```sh
cargo test --release --locked -p collector --lib recording_pipeline -- --ignored --nocapture --test-threads=1
```

The replay runs six combinations in both orders. Each gets 62 simulated
seconds with 915 live processes per tick, PID reuse and consecutive bursts
of 100,000, 200,000 and 300,000 events. Compare `Off`, `Observe` (select
processes and encode synthetic files and listeners) and `Save` (also write
both histories), each with the event journal disabled and enabled.
The smaller replay runs in `just check-root`.

`cpu_ns` counts process CPU from the first input through worker shutdown,
including input generation, queue barriers and polling for publication.
`prefix_omissions` counts events beyond the ordinary list's capacity.
With the journal enabled, the replay requires every event on disk, including
those beyond that limit. It reports the verified count as `persisted`.

Outside the timed interval, the replay checks each event, seals the recording
on restart and inspects a reused PID on both sides of the minute boundary.
It checks the file and listener through the same historical lookup as the
desktop. The replay advances time after each publication and excludes native
discovery, descriptor system calls and the hourly builder. Keep the live
rolling-minute CPU check separate.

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

## Release

Flightdeck records to files by default. Use the [recording and display checklist](docs/r7.md#release-checklist)
to verify a candidate against the [R7 requirements](docs/implementation-plan.md#switch-decision).
Record missing observations separately. A published version alone cannot establish
that these checks passed.

Pushing a tag `<version>`, such as `0.2.0`, releases the commit it names through
`.github/workflows/release.yml`. The version is `CFBundleShortVersionString` in
`desktop/Info.plist`, three integers, and the workflow refuses a tag that names another
version. `just release` raises it by a `major`, `minor` or `patch` step from the newest tag,
`patch` when none is named, commits it and tags that commit, and leaves the push to you.

```sh
just release minor
git push origin main 0.3.0
```

The release waits up to 30 minutes for the tagged commit's check on `main` to appear
and up to 355 minutes in total for it to pass, including time in the queue. A failed
or cancelled check stops the release. Once the check passes, the workflow attaches
the bundle it built as `Flightdeck_<version>_aarch64.zip` and writes the
`flightdeck@<version>` and `flightdeck` casks to
[joaofnds/homebrew-tap](https://github.com/joaofnds/homebrew-tap).
See the [installation instructions](README.md#install).

Check keeps each bundle 90 days, so tag a commit within 90 days of its push. `flightdeck`
stays on the newest version the tap has seen, so a tag for an older version writes only its
pinned cask. Writing the casks takes a `HOMEBREW_TAP_TOKEN` secret that can write that
repository's contents. `gh run rerun <run-id> --failed` repeats only the jobs of a run that
failed, which is safe since gh deletes the draft of a publish that failed and writing a cask
replaces the one there. The bundle has no Developer ID signature and is not notarized, so the
cask clears the quarantine macOS sets on a download. Clear it on a copy downloaded by hand
with `xattr -cr Flightdeck.app`. The bundle is built only for Apple chips.

Opening the app makes it a launch agent, which keeps it recording with its window closed and
starts it again after a crash. It stops at Quit and never starts by itself at login.
Uninstalling the cask removes the agent. `brew upgrade --cask flightdeck` quits the running app,
which asks its recording to stop, replaces the bundle and opens the new version, which records
again.

## Design research

- [Recording design and coverage](docs/recording-research.md)
- [Running the collector without the app and reading it from Grafana](docs/headless-collector-research.md)
- [Drawing dense charts and the alternatives already tried](docs/chart-research.md)
