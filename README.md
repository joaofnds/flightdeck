# Flightdeck

A macOS system monitor with a Rust/GPUI client and a Rust recording core, meant to be
the only monitor the Mac needs. It records process and system readings once a second and
keeps them for later inspection. The aim is every reading of the machine, its processes
and apps, its devices and its events, charts that explore any of them over any range, and
a way to see which processes, apps and events changed with a spike, a lag or a power
draw. Open files, sockets, per-process network, devices, inventory and most events are
not recorded yet, and neither exploration nor that view exists. The design research is in
[docs/recording-research.md](docs/recording-research.md). Running the collector without
the app and reading it from Grafana are weighed in
[docs/headless-collector-research.md](docs/headless-collector-research.md). What is known
about drawing dense readings readably, and the drawings already ruled out, is in
[docs/chart-research.md](docs/chart-research.md).

## Collector

`collector` starts a recorder that owns separate acquisition and persistence workers.
Acquisition reads process and system counters once a second without root. [How the collector works](docs/collector.md) describes its parts, one tick, and why
each part is built the way it is. Each `recording minute` reports `combined_percent` of one
core over 60 awake seconds for the recorder, collection and persistence together; compare it with the 5% budget. The source-cost
report's budget share and power in mW describe the collector alone. Build all three sibling
executables:

```sh
cargo build --release -p collector -p persister --bin collector --bin recorder --bin persister
./target/release/collector --seconds 300
```

It reports every 10 seconds and every minute, and with `--seconds` over the whole run,
ending with the processes it missed, counted against the pid sequence. It gives no count
when the pids may have wrapped, when it found more processes than the pids say started,
or when a marker child it starts for the count fails. By default, after every wake that
carries a fork, it asks each pid past the newest it knows whether a process holds it, and
lists every pid when the pids it asked up to the last new process it found, less those of
processes it already knew, are fewer than the forks since it last looked. `--rescan-ms N`
looks at most once every N ms instead, which costs less in bursts of forks and misses more
of the processes that start and exit between two looks.

Reports use a bounded diagnostic queue and a separate writer thread. A slow or broken
stdout/stderr destination can lose reports, with explicit loss accounting, while collection
continues. The 5% figure is a target; the collector does not enforce a CPU cap.

Delayed observations carry the tick number of the deadline actually reached, leaving gaps
instead of inventing catch-up samples. A returned IOReport or SMC read error makes that
source unavailable for the tick while collection continues; the next tick tries again with
the same resources. See [timing](docs/collector.md#one-tick) and
[failure handling](docs/collector.md#stopping-and-failing) for the recovery rules and limits.

It hands each tick to a shared-memory ring that only its user can read. `--ring NAME`
(default `flightdeck`) names the lock file that holds the ring's name, `NAME.lock`, and the
collector exits with an error while another collector holds that lock. The user's own ring,
`flightdeck`, keeps its lock file in `~/Library/Application Support/Flightdeck`, with the home
directory resolved from the user's uid. Any other ring names the directory of its lock file
with `--ring-directory PATH`, so a run on a ring of its own leaves nothing in Application
Support. The default private recording is beside that lock at `NAME.recording`;
`--recording PATH` selects an isolated recording destination independently of `--ring`.
One recorder controls that recording at a time. A competing start refuses the held
controller lock. Acquisition and persistence retain their own lifetime locks, so a
controller exit cannot grant another process permission to replace a live writer.
Choose a UTF-8 recording path containing none of `*`, `?` or `[`. Creation accepts other
paths, but the query API and checker refuse them because the engine interprets them as
file patterns. The persister keeps immutable Parquet windows of 60 elapsed seconds,
with shorter final windows and
explicit availability and gaps. Stopping and restarting continues the recording.

The ring stays after the collector exits, with a virtual size determined by its capacities
and format. The recording registry retains at most the active and one earlier ring.
Disk recordings survive the
rings' removal or a reboot; unsealed data may be lost. A missing, refused or failed
persister leaves acquisition running into the bounded ring. The recorder retries operating
failures with delays of 1, 2, 4, then 5 seconds, starting over once a worker has stayed up
for a minute. A fixed private control mapping reports
acquisition and durable recording separately; durable progress advances only after a
canonical seal commits. Finite runs, Ctrl-C and SIGTERM ask acquisition to stop and drain
the saved tail. Quitting the app's default launch asks its recording to stop the same way and
does not wait for it, while closing the window leaves the recording running.

If the recorder dies, healthy workers continue. Automatic recovery then needs a recorder
start, which the app's next launch makes on its default recording; no installed service
restarts it. A new recorder adopts workers only when their native creation identity, authority
and build protocol match. Deleting or moving a recording while it records ends its recorder
and workers and removes the readings not yet saved, as no later start could save them. To
request shutdown from another terminal, run `recorder --recording PATH --stop yes` with the
build that started it. A stop requested after a recorder process started stops the cohort it
starts, however far that start has got, while a stop from before it, or a stale mapped request,
cannot target that later cohort.
The recorder measures all three processes; a
final CPU total for an adopted worker it cannot reap is reported as unavailable. Recording directories are created with
owner-only access; files use mode 0600 and inherited access-control entries are removed.

New process and App GPU time is unavailable because the driver client counters do not prove
process ownership. Machine GPU activity, energy and memory remain recorded when available,
and older recordings retain their values. The recording keeps its readings for a retention
period, one day unless Settings says otherwise, and deletes them after it. See the
[collector guide](docs/collector.md#the-ring) for the ring's memory costs and the
[current limits](docs/collector.md#limits).

The diagnostic query API is `persistence::query::processes_at_second`. The native viewer
uses `viewer::Session` for complete saved-tick inspection. `recording_check` compares a live
source with the saved recording across all ten tables. Build it with
`cargo build --release -p persistence --bin recording_check`.
Start `./target/release/recording_check capture --lock-path PATH --reference FILE --seconds N`
before the collector, using a fresh reference file and
a duration longer than the collection run. Once both finish, run
`./target/release/recording_check verify --recording PATH --reference FILE`.
The reference contains private readings too.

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

The movable bundle contains four executables, the app and its recorder, collector and
persister, and schematic artwork.
Default launch follows the last fifteen minutes of live readings, attaching to an
existing recording or starting a recorder when none is running, and it deletes a recording an
older version wrote to start a new one, as the
[desktop guide](desktop/README.md) describes. Closing the window leaves the
app in the menu bar and the recorder and its workers running. Quit from the menu bar asks them
to stop, and they save what they hold and exit on their own, until the app's next launch starts
them again. A recorder that has not saved everything within about two minutes ends the workers it
started and exits anyway. The next launch saves what was left before it records again, so a
launch whose persister cannot start records nothing, and a restart of the Mac before then loses
those readings. A default launch that finds a recorder another build started asks it to stop the same
way, waits up to 150 seconds for its workers to finish, then starts its own. Replacing Flightdeck
while it runs stops its recording, with a message to quit Flightdeck and open it again. To stop them
without quitting, run `Flightdeck.app/Contents/Helpers/recorder --recording PATH --stop yes`,
using the recording's path. `--recording PATH` on the app opens a
recording read-only; `--reference` opens captured prototype data.

The UI uses GPUI's Metal rendering without a browser runtime. Its separate Cargo
workspace and lockfile keep UI dependencies apart from the recording core.
[Desktop usage and architecture](desktop/README.md) describes the resource pages,
source controls, bounded queries, development checks and performance tools.
[Architecture and contributor map](docs/architecture.md) explains the processes,
data flow, reader ownership and live or pinned window restoration, with diagrams
and links to the implementation and behavioral tests.
[Verification and remaining native checks](desktop/LIVE.md) distinguish automated
checks from interactive macOS observations. Historical framework measurements and
the current toolkit decision remain in [the evaluation](desktop/EVALUATION.md).

## Release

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

`brew upgrade --cask flightdeck` quits the app, which asks its recording to stop, replaces the
bundle and opens the new version, which starts recording again. Homebrew quits the app as the
installed cask says, so this begins with the upgrade after the one that installs a cask saying
it. Where the old app is still in the menu bar after an upgrade, take Quit there and open the
app again.

## Recording inspection tools

`ring_reader` prints each tick it reads, the events, and what it missed, until it has read
the publications asked for. It finds the ring through `--ring NAME`, or through
`--lock PATH` for a lock file elsewhere:

```sh
cargo build --release -p collector
./target/release/ring_reader --ring flightdeck --publications 60
```

To measure process tracking under a load you choose, `forkrate` forks children at a
fixed rate, `followprobe` counts the children the tracker finds and misses at a given
look interval, and `burst_minute` runs `followprobe` 15 seconds into one minute of the
collector, with a 30-second burst of forks from two generators whose children live 6 ms.
Its `--rescan-ms` sets only followprobe's interval, so give the collector its own after
`--`. It prints the date, the load average and the power source before both reports.

```sh
cargo build --release
./target/release/followprobe 5 1000 30 6 1   # LOOK_MS PER_SECOND SECONDS CHILD_MS GENERATORS
./target/release/burst_minute --rescan-ms 5 --per-second 1000 -- \
  ./target/release/collector --rescan-ms 5
```

## Check

New and changed code here follows [docs/coding-style.md](docs/coding-style.md). The
collector's older code does not follow it yet.

GitHub Actions runs the check on every push to `main` and every pull request, under the
toolchain `.github/workflows/check.yml` names. Its check job runs
`just check-root` and its desktop job `just check-desktop`, the two recipes `just check`
runs, so a step added to either runs in CI and on your machine alike. `just check` runs the
formatting and lint recipes of both workspaces before any test. The persistence
package's tests, the slowest of the root workspace, run in persistence and store-recovery jobs
of their own through `test_packages` and `test_arguments`, so `check-root` in CI tests every
other package. `check-root` formats,
lints and tests the root workspace through `fmt`, `clippy` and `test`. `check-desktop` does
the same for the desktop workspace through the recipes named `desktop-`, then runs
`seal-bench`, which prints what sealing a minute costs, and last `bundle-check`, which
packages the app and compares the bundle's executables with the ones the build made.
CI also runs `just test-event-capacity` in its capacity job: feature-enabled lint and
optimized maximum event fidelity checks. The same job runs `just test-process-capacity`, which
seals generated minutes of up to 12,000 processes in a persister of its own, killed and started
again, and fails where it holds more than the recorder gives it. This workload is separate from
`just check` and is opt-in locally.

CI adds only what its runner needs. It skips the tests in modules named `this_mac`, since
its virtual Mac lacks the hardware they read, and runs the ignored tests that need a second
user, which its sudo gives without a password. After each job it refuses a ring lock file
left in Application Support, which on your Mac a running Flightdeck holds. The repository
installs no git hook, so nothing runs on your machine unless you run it. A clone that set
`core.hooksPath` for the hook this repository once carried can drop it with
`git config --unset core.hooksPath`. To run the main checks under that toolchain, and
optionally the additional workload CI always runs:

```sh
just check
just test-event-capacity
just test-process-capacity
```

`just coverage` reports the lines the tests run, with the cargo-llvm-cov that `mise.toml`
pins, as HTML in `target/llvm-cov/root` and `target/llvm-cov/desktop`. `just mutants --file PATH` reports the changes to that file that no test of its
package notices, with the cargo-mutants `mise.toml` pins. The collector's process tests sit
in the persister package, beside the persister they start, so for a file of the collector
add `--cargo-test-arg=--package=persister`, which runs both packages' tests on the
unchanged code and on each change and about doubles each change's test time. A change that
keeps the collector running past the tests' time limit shows as TIMEOUT rather than caught.

`just read-benchmark RECORDING` prints what the app's live store costs on a copy of a
recording: the time of each read the pages make, of taking a second, of each load and of
decoding the Apps a launch owes the charts of the hour, the memory footprint once loaded
and at that decoding's highest, and the bytes its rows take. Each read comes with a digest of
what it returned. Run it before and after a change to how the store holds its seconds, on
the same copy, and compare. No check runs it, since it needs a recording and takes about a
minute.
