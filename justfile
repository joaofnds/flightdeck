# Recipes for working on Flightdeck, run from anywhere in the checkout. mise.toml pins the
# tools they run. CI runs check-root and check-desktop, the root's tests divided by
# test_packages among its jobs, so a step added to either runs in CI and in just check alike.

# Arguments for the root workspace's test binaries, which CI sets on the command line to skip
# the tests its runner lacks the hardware for: just test_arguments='--skip ::this_mac::' test
test_arguments := ""

# The packages the test recipe runs, which CI divides among its jobs to shorten the wait.
test_packages := "--workspace"

# List the recipes.
default:
    @just --list

# Cargo removes no unit a newer build supersedes, and a dependency update or a new toolchain
# gives every unit built on it a new hash, so without it the target directory keeps every copy.
# Every recipe that builds runs it first. CI skips it, since each job's runner is discarded.
# It builds in a directory of its own, so a release build never waits on a debug one for it.
# Remove the build output no build has read for two days.
sweep:
    [ -n "${CI:-}" ] || cargo run --locked --quiet -p sweep --target-dir target/sweep \
        --config 'build.build-dir="target/sweep"' -- --target target

# The build carries an identity of its own, so it opens beside an installed Flightdeck, but it
# records the user's own recording as that app does, so quit that first.
# Build, package and open the desktop app.
dev: bundle
    open target/Flightdeck.app

# The app's own check runs on this release build, since a debug build of the app made for the
# check alone took CI's desktop job 86 seconds. The release profile keeps every assertion.
# Only the bundle CI builds on main, which a release ships, carries the release identity, so a
# bundle built here is never taken for the installed app: identity is release or build.
# Build the app with its collector and persister helpers, check it, and package them as one bundle.
bundle identity="build": sweep
    [ "{{ identity }}" = release ] || [ "{{ identity }}" = build ] || \
        { echo "identity is release or build, not {{ identity }}" >&2; exit 1; }
    cargo build --locked --release -p collector -p persister --bin collector --bin recorder \
        --bin persister --bin recording_build
    cargo build --locked --release --manifest-path desktop/Cargo.toml --bin flightdeck
    target/release/persister --check
    target/release/flightdeck --check
    target/release/flightdeck --bundle {{ if identity == "release" { "--release" } else { "" } }}
    target/Flightdeck.app/Contents/MacOS/flightdeck --bundle --check {{ if identity == "release" { "--release" } else { "" } }}

# A test build's agent runs from target/debug/Flightdeck.app, under the build's identity, so it
# never takes over an installed Flightdeck's agent, and on a recording of its own, so it never
# records the user's. It starts now and at every login until `just agent-unregister`, given
# the same recording.
# Register a test build of the app as a launch agent recording `recording`.
agent-register recording: sweep
    cargo build --locked -p collector -p persister --bin collector --bin recorder --bin persister \
        --bin recording_build
    cargo build --locked --manifest-path desktop/Cargo.toml --bin flightdeck
    target/debug/flightdeck --bundle
    target/debug/Flightdeck.app/Contents/MacOS/flightdeck --agent-register \
        --recording "{{ recording }}" --start-collector

# Its recorder keeps a recording other than the user's after the agent quits, as any window's
# does, so the recorder is asked to stop too.
# Remove the test build's launch agent and its plist, and stop its recorder of `recording`.
agent-unregister recording:
    target/debug/Flightdeck.app/Contents/MacOS/flightdeck --agent-unregister
    [ ! -e "{{ recording }}" ] || \
        target/debug/Flightdeck.app/Contents/Helpers/recorder --recording "{{ recording }}" --stop yes

# The comparison must also refuse a helper whose bytes changed, so it runs once more with a
# copy of the collector that has bytes added, in a directory of its own that it removes.
# Package the app and check that the bundle carries the very executables the build made.
bundle-check identity="build": (bundle identity)
    directory="$(mktemp -d)" && trap 'rm -rf "$directory"' EXIT && \
    contents=target/Flightdeck.app/Contents && \
    shasum -a 256 target/release/flightdeck target/release/collector \
        target/release/recorder target/release/persister target/release/recording_build | \
        cut -c 1-64 > "$directory/built" && \
    shasum -a 256 "$contents/MacOS/flightdeck" "$contents/Helpers/collector" \
        "$contents/Helpers/recorder" "$contents/Helpers/persister" \
        "$contents/Helpers/recording_build" | cut -c 1-64 > "$directory/packaged" && \
    diff -u "$directory/built" "$directory/packaged" && \
    cp "$contents/Helpers/collector" "$directory/collector" && \
    printf changed >> "$directory/collector" && \
    shasum -a 256 "$contents/MacOS/flightdeck" "$directory/collector" \
        "$contents/Helpers/recorder" "$contents/Helpers/persister" \
        "$contents/Helpers/recording_build" | cut -c 1-64 > "$directory/tampered" && \
    ! diff -u "$directory/built" "$directory/tampered"

# The tag must name what it ships, so the tree must be clean. The next version counts from
# Info.plist's, which must be the newest tag: a run that commits and stops before the tag
# leaves Info.plist ahead of every tag, so tag that commit by hand rather than bump again.
# sed keeps the file's layout, which plutil would rewrite. The level is patch by default.
# Raise the app's version a level, commit it and tag it, for a push to release: just release minor
[positional-arguments]
release level="patch":
    test -z "$(git status --porcelain)" || { echo "Commit or stash first." >&2; exit 1; }
    case "$1" in major | minor | patch) ;; \
        *) echo "$1 is not major, minor or patch." >&2; exit 1 ;; esac
    current="$(plutil -extract CFBundleShortVersionString raw desktop/Info.plist)" && \
    newest="$(git tag --list | grep -E '^[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -n 1)" && \
    { [ "$newest" = "$current" ] || \
        { echo "Info.plist gives $current but the newest tag is $newest." >&2; exit 1; }; } && \
    major="${current%%.*}" && rest="${current#*.}" && minor="${rest%%.*}" && \
    patch="${rest#*.}" && \
    case "$1" in \
        major) next="$((major + 1)).0.0" ;; \
        minor) next="$major.$((minor + 1)).0" ;; \
        patch) next="$major.$minor.$((patch + 1))" ;; \
    esac && \
    key='<key>CFBundleShortVersionString</key><string>' && \
    sed -i '' "s|$key$current<|$key$next<|" desktop/Info.plist && \
    [ "$(plutil -extract CFBundleShortVersionString raw desktop/Info.plist)" = "$next" ] && \
    git add desktop/Info.plist && \
    git commit --quiet --message "set the app's version to $next" && \
    git tag "$next" && \
    echo "Tagged $next."

# check-desktop comes after the root workspace's tests, so desktop-lint is named ahead of it, and
# a formatting or lint failure of the desktop workspace ends the check before any test runs.
# Run the CI check on this Mac, with no test skipped for lack of hardware.
check: desktop-lint check-root check-desktop

# Check the root workspace as CI's check, persistence and store-recovery jobs do between them.
check-root: fmt clippy test

# The bundle-check comes last, after every other cargo run, so the bundle CI hands to a
# release is the one whose executables it compared with the build's.
# Check the desktop workspace and the bundle as CI's desktop job does.
check-desktop identity="build": desktop-lint desktop-test seal-bench (bundle-check identity)

# check and check-desktop both name it, so the desktop workspace's formatting and lint recipes
# are listed once.
# Check the formatting of the desktop workspace and lint it.
desktop-lint: desktop-fmt desktop-clippy

# Check the formatting of the root workspace.
fmt:
    cargo fmt --all --check
    rustfmt --edition 2024 --check persister/tests/faults/sync.rs
    rustfmt --edition 2024 --check collector/src/recording/private/sync_fault.rs
    rustfmt --edition 2024 --check collector/src/recording/bootstrap/classification_interpose.rs
    rustfmt --edition 2024 --check persistence/src/store/registration_sync_fault.rs
    rustfmt --edition 2024 --check persistence/src/worker/registered/kill_fault.rs

# Lint the root workspace.
clippy: sweep
    cargo clippy --locked --workspace --all-targets -- --deny warnings
    cargo clippy --locked -p persistence --all-targets --features kill-every-pair,long-recording -- --deny warnings
    cargo clippy --locked -p viewer --all-targets --features read-benchmark -- --deny warnings
    cargo clippy --locked -p persister --features event-capacity --test event_stream -- --deny warnings
    cargo clippy --locked -p recording_files --all-targets --features capacity -- --deny warnings

# Test the root workspace. The files mode's tests start the collector, which refuses to start
# without recording_build beside it, so both are built whatever packages are tested.
test: sweep
    cargo build --locked -p collector -p persister --bin collector --bin recorder --bin persister --bin recording_build
    cargo test --locked {{test_packages}} --no-fail-fast -- {{test_arguments}}

# Opt-in optimized maximum native event fidelity and worker resource observations.
test-event-capacity: sweep
    cargo build --release --locked -p collector -p persister --bin collector --bin recorder --bin persister
    cargo test --release --locked -p persister --features event-capacity --test event_stream -- --include-ignored --no-capture --test-threads=1

# Opt-in builds of the recording's hour and day files at the format's bounds, optimized.
test-recording-capacity: sweep
    cargo test --release --locked -p recording_files --features capacity --lib -- capacity

# Each test runs in a process of its own, since several read the lifetime peak of their
# process's footprint. A change to how the live store holds its seconds runs the recipe before
# and after, on the same recording, and compares the times, the bytes and the digests printed.
# Opt-in cost of each read of the live store on a recording: just read-benchmark <a recording>
read-benchmark recording: sweep
    for test in reads_of_the_live_span_cost \
        reads_of_a_context_that_follows_the_newest_second_cost \
        reads_of_a_context_fixed_on_an_earlier_second_cost taking_a_second_costs \
        loading_the_hour_costs launching_costs holding_an_earlier_minute_costs \
        holding_during_the_fill_costs continuing_a_load_costs returning_after_a_gap_costs \
        returning_after_an_hour_costs rows_of_the_live_span_repeat; do \
        FLIGHTDECK_REFERENCE_RECORDING="{{recording}}" cargo test --release --locked -p viewer \
            --lib --features read-benchmark -- "store::read_benchmark_tests::$test" --exact \
            --no-capture || exit 1; \
    done

# The persister exits without sealing once it holds more than the recorder gives it, and one
# started again reads back a minute it did not seal, so each run kills its persister after the
# first minute and fails where either persister outgrows that memory or a tick goes unsealed.
# 12,000 processes are the most an M5 Pro lists. 6,000 make fewer App parts than a reader takes
# and more than a seal keeps, so they fail where a seal comes to keep them. 4,096 keep theirs.
# Seal generated minutes of 12,000, 6,000 and 4,096 processes across a killed persister.
test-process-capacity: sweep
    cargo build --release --locked -p persister --bin persister
    cargo run --release --locked -p persister --bin seal_bench -- \
        --windows 3 --processes 12000 --persister target/release/persister --restart-after-windows 1
    cargo run --release --locked -p persister --bin seal_bench -- \
        --windows 6 --processes 6000 --persister target/release/persister --restart-after-windows 1
    cargo run --release --locked -p persister --bin seal_bench -- \
        --windows 10 --processes 4096 --persister target/release/persister --restart-after-windows 1

# Check the formatting of the desktop workspace.
desktop-fmt:
    cargo fmt --manifest-path desktop/Cargo.toml --check

# The control socket builds only with the automation feature, so lint with it as well. Code
# under cfg(debug_assertions) differs between debug and release, and the shipped app and the
# opt-in release test cells build in release, so lint each feature set in both profiles.
# Lint the desktop workspace.
desktop-clippy: sweep
    cargo clippy --locked --manifest-path desktop/Cargo.toml --all-targets -- --deny warnings
    cargo clippy --locked --manifest-path desktop/Cargo.toml --all-targets --features automation \
        -- --deny warnings
    cargo clippy --locked --release --manifest-path desktop/Cargo.toml --all-targets \
        -- --deny warnings
    cargo clippy --locked --release --manifest-path desktop/Cargo.toml --all-targets \
        --features automation -- --deny warnings

# Build a test build of the app with the automation feature, and the helpers it starts beside it.
desktop-automation: sweep
    cargo build --locked -p collector -p persister --bin collector \
        --bin recorder --bin persister --bin recording_build
    cargo build --locked --manifest-path desktop/Cargo.toml --features automation

# Run a test build's window, recording into FILES and charting RECORDING, built from one commit.
desktop-files files recording: sweep
    cargo build --locked -p collector --bin collector --bin recording_build
    cargo run --locked --manifest-path desktop/Cargo.toml -- --files {{files}} --recording {{recording}}

# Test the desktop workspace, then check its text backend. The tests of the recording process
# start the root workspace's files-mode collector, with recording_build beside it, from the
# profile they were built in, so the recipe builds those first.
desktop-test: sweep
    cargo build --locked -p collector --bin collector --bin recording_build
    cargo test --locked --manifest-path desktop/Cargo.toml
    cargo test --locked --manifest-path desktop/Cargo.toml --features automation --bin flightdeck
    cargo run --locked --manifest-path desktop/Cargo.toml --bin text_backend_check -- --check

# It shows what a change to sealing costs, and fails only when the run does, never on a
# number, since a shared machine's numbers vary.
# Seal six generated minutes through the persister's worker and print each window's CPU time.
seal-bench: sweep
    cargo run --locked --release -p persister --bin seal_bench -- \
        --windows 6 --processes 1050 --derive apps

# Both workspaces share one target directory, so each report has a directory of its own. The
# root workspace's run goes first, since it builds the collector the desktop tests start.
# Report the lines the tests of each workspace run, as HTML under target/llvm-cov/<workspace>.
coverage: sweep
    cargo llvm-cov --locked --workspace --html --output-dir target/llvm-cov/root
    cargo llvm-cov --locked --manifest-path desktop/Cargo.toml --html \
        --output-dir target/llvm-cov/desktop

# Report the changes to the code that no test of its package notices, into target/mutants.out.
# A whole workspace takes days, so name a file: just mutants --file viewer/src/byte_display.rs
[positional-arguments]
mutants *arguments:
    cargo mutants --output target "$@"
