# Recipes for working on Flightdeck, run from anywhere in the checkout. mise.toml pins the
# tools they run. CI runs check-root, descriptor-check and check-desktop, so a step added to any
# of them runs in CI and in just check alike.

# Arguments for the root workspace's test binaries, which CI sets on the command line to skip
# the tests its runner lacks the hardware for: just test_arguments='--skip ::this_mac::' test
test_arguments := ""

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

# Only the bundle CI builds on main, which a release ships, carries the release identity, so a
# bundle built here is never taken for the installed app: identity is release or build.
# Build the app and its helpers, package them as one bundle, and check the bundle.
bundle identity="build": sweep
    [ "{{ identity }}" = release ] || [ "{{ identity }}" = build ] || \
        { echo "identity is release or build, not {{ identity }}" >&2; exit 1; }
    cargo build --locked --release -p collector --bin collector --bin recording_build
    cargo build --locked --release --manifest-path desktop/Cargo.toml --no-default-features \
        --bin flightdeck
    target/release/flightdeck --bundle {{ if identity == "release" { "--release" } else { "" } }}
    target/Flightdeck.app/Contents/MacOS/flightdeck --bundle --check {{ if identity == "release" { "--release" } else { "" } }}

# Make the app's icon file again after a change to its drawing, desktop/Flightdeck.svg.
icon:
    directory="$(mktemp -d)" && trap 'rm -rf "$directory"' EXIT && \
    icons="$directory/Flightdeck.iconset" && mkdir "$icons" && \
    for points in 16 32 128 256 512; do \
        sips --setProperty format png --resampleHeightWidthMax "$points" \
            desktop/Flightdeck.svg --out "$icons/icon_${points}x$points.png" && \
        sips --setProperty format png --resampleHeightWidthMax "$((2 * points))" \
            desktop/Flightdeck.svg --out "$icons/icon_${points}x$points@2x.png" || exit 1; \
    done && \
    iconutil --convert icns --output desktop/Flightdeck.icns "$icons"

# A test build's agent runs from target/debug/Flightdeck.app, under the build's identity, so it
# never takes over an installed Flightdeck's agent, and on files of its own, so it never records
# into the user's. Registration starts it for this login session. Use `just agent-unregister`
# to stop it and remove its plist. The bundle packages every helper, so the recipe builds them all.
# Register a test build of the app as a launch agent recording into `files`.
agent-register files: sweep
    cargo build --locked -p collector --bin collector --bin recording_build
    cargo build --locked --manifest-path desktop/Cargo.toml --bin flightdeck
    target/debug/flightdeck --bundle
    target/debug/Flightdeck.app/Contents/MacOS/flightdeck --agent-register --files "{{ files }}"

# The agent's recording process is its child, so it ends with the agent.
# Remove the test build's launch agent and its plist.
agent-unregister:
    target/debug/Flightdeck.app/Contents/MacOS/flightdeck --agent-unregister

# The comparison must also refuse a helper whose bytes changed, so it runs once more with a
# copy of the collector that has bytes added, in a directory of its own that it removes.
# Package the app and check that the bundle carries the very executables the build made.
bundle-check identity="build": (bundle identity)
    directory="$(mktemp -d)" && trap 'rm -rf "$directory"' EXIT && \
    contents=target/Flightdeck.app/Contents && \
    shasum -a 256 target/release/flightdeck target/release/collector \
        target/release/recording_build | cut -c 1-64 > "$directory/built" && \
    shasum -a 256 "$contents/MacOS/flightdeck" "$contents/Helpers/collector" \
        "$contents/Helpers/recording_build" | cut -c 1-64 > "$directory/packaged" && \
    diff -u "$directory/built" "$directory/packaged" && \
    cp "$contents/Helpers/collector" "$directory/collector" && \
    printf changed >> "$directory/collector" && \
    shasum -a 256 "$contents/MacOS/flightdeck" "$directory/collector" \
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
check: desktop-lint check-root descriptor-check check-desktop

# Check the root workspace as CI's check job does.
check-root: fmt clippy test

# The bundle-check comes last, after every other cargo run, so the bundle CI hands to a
# release is the one whose executables it compared with the build's.
# Check the desktop workspace and the bundle as CI's desktop job does.
check-desktop identity="build": desktop-lint desktop-test (bundle-check identity)

# check and check-desktop both name it, so the desktop workspace's formatting and lint recipes
# are listed once.
# Check the formatting of the desktop workspace and lint it.
desktop-lint: desktop-fmt desktop-clippy

# Check the formatting of the root workspace.
fmt:
    cargo fmt --all --check

# Lint the root workspace.
clippy: sweep
    cargo clippy --locked --workspace --all-targets -- --deny warnings
    cargo clippy --locked -p recording_files --all-targets --features capacity -- --deny warnings

# Test the root workspace. The files mode's tests start the collector, which refuses to start
# without recording_build beside it, so both are built whatever packages are tested.
test: sweep
    cargo build --locked -p collector --bin collector --bin recording_build
    cargo test --locked --workspace --no-fail-fast -- {{test_arguments}}

# Opt-in builds of the recording's hour and day files at the format's bounds, optimized.
test-recording-capacity: sweep
    cargo test --release --locked -p recording_files --features capacity --lib -- capacity

# Replay R7 in isolation. See docs/r7.md for the report and the separate release checks.
r7 $mode="smoke":
    @case "$mode" in smoke|ranked|motion|checks) ;; \
        *) echo "use smoke, ranked, motion or checks" >&2; exit 2 ;; esac
    @if [ "$mode" = checks ]; then just check && just test-recording-capacity; else \
        export CARGO_BUILD_JOBS=1; just sweep >&2 && \
        cargo build --locked --release -p collector --bin collector --bin recording_build \
            -p recording_files --bin recording_bench && \
        cargo build --locked --release --manifest-path desktop/Cargo.toml \
            --bin flightdeck --bin flightctl --bin r7 && \
        revision=$(git describe --always --dirty --abbrev=40) && \
        R7_REVISION="$revision" "${CARGO_TARGET_DIR:-target}/release/r7" "--$mode"; \
    fi

# Check the formatting of the desktop workspace.
desktop-fmt:
    cargo fmt --manifest-path desktop/Cargo.toml --check

# The control socket builds only with the automation feature, which every build has but the
# bundle's, so lint without it as well. Code under cfg(debug_assertions) differs between debug
# and release, and the shipped app and the opt-in release test cells build in release, so lint
# each feature set in both profiles.
# Lint the desktop workspace.
desktop-clippy: sweep
    cargo clippy --locked --manifest-path desktop/Cargo.toml --all-targets -- --deny warnings
    cargo clippy --locked --manifest-path desktop/Cargo.toml --all-targets \
        --no-default-features -- --deny warnings
    cargo clippy --locked --release --manifest-path desktop/Cargo.toml --all-targets \
        -- --deny warnings
    cargo clippy --locked --release --manifest-path desktop/Cargo.toml --all-targets \
        --no-default-features -- --deny warnings

# Build a test build of the app, which takes commands, with flightctl, which sends them, and the
# helpers the app starts beside it.
desktop-automation: sweep
    cargo build --locked -p collector --bin collector --bin recording_build --bin recording_play
    cargo build --locked --manifest-path desktop/Cargo.toml

# Run a test build's window, recording into FILES and charting them, built from one commit.
desktop-files files: sweep
    cargo build --locked -p collector --bin collector --bin recording_build
    cargo run --locked --manifest-path desktop/Cargo.toml -- --files {{files}}

# Measure the Settings recorder with both private histories and six controlled bursts.
descriptor-cpu: sweep
    cargo build --locked --release -p collector --features incident-probe --bin collector --bin recording_build
    cargo build --locked --release --manifest-path desktop/Cargo.toml --bin flightdeck --bin flightctl
    "${CARGO_TARGET_DIR:-target}/release/flightctl" --descriptor-trial cpu --command page

# Build the app and both helpers without automation, trial controls or fixture storage.
process-history-check: sweep
    cargo build --locked -p collector --example history_worker
    cargo clippy --locked -p collector --features process-history --bin collector --bin recording_build -- --deny warnings
    cargo test --locked -p collector --features process-history --lib -- \
        descriptors::stream::tests descriptors::trial::queue::tests::sleep
    cargo test --locked -p collector --features process-history --bin collector -- descriptor_trials process_history
    cargo test --locked -p collector --features process-history --bin recording_build -- saves:: descriptors::
    cargo build --locked -p collector --features process-history --bin collector --bin recording_build
    cargo clippy --locked --manifest-path desktop/Cargo.toml --no-default-features \
        --features process-history --bin flightdeck -- --deny warnings
    cargo build --locked --manifest-path desktop/Cargo.toml --no-default-features \
        --features process-history --bin flightdeck
    cargo test --locked --manifest-path desktop/Cargo.toml --no-default-features \
        --features process-history --bin flightdeck -- process_history_

# It leaves the probe's helpers in target/debug, which desktop-test replaces with the ordinary
# ones, so check runs it first. CI runs it in a job of its own, since it takes several minutes, half
# of them waiting for the seconds it records.
# Inspect the probe-only recording during capture and after both processes exit.
descriptor-check: process-history-check
    cargo clippy --locked -p collector --all-targets --features incident-probe -- --deny warnings
    cargo test --locked -p collector --features incident-probe --bin collector -- descriptor_trials process_history
    cargo test --locked -p collector --features incident-probe --lib descriptors::tests::selection
    cargo test --locked -p collector --features incident-probe --bin recording_build -- saves:: descriptors::
    cargo build --locked -p collector --features incident-probe --bin collector --bin recording_build
    cargo test --locked -p collector --features incident-probe --test files_state \
        the_event_trial_seals_only_samples_and_publishes_each_sweep
    cargo test --locked --manifest-path desktop/Cargo.toml --test control_recording \
        the_recorder_keeps_only_the_requested_histories_after_the_child_exits -- --ignored

# Test the desktop workspace, then check its text backend. The tests of the recording process
# start the root workspace's files-mode collector, with recording_build beside it, from the
# profile they were built in, so the recipe builds those first. The tests without the automation
# feature go first, since each run of the tests builds target/debug/flightdeck anew, and the
# build the recipe leaves there is then the one that takes commands. The second run is set in
# India's time zone, which is not CI's, so a test that expects the time of the Mac it was written
# on fails here and not first on another Mac.
desktop-test: sweep
    cargo build --locked -p collector --bin collector --bin recording_build --bin recording_play
    cargo test --locked --manifest-path desktop/Cargo.toml --no-default-features \
        --bin flightdeck --test control_recording
    TZ=Asia/Kolkata cargo test --locked --manifest-path desktop/Cargo.toml
    cargo run --locked --manifest-path desktop/Cargo.toml --bin text_backend_check -- --check

# It loads a job into launchd, shows a window for about half a minute and takes the screen for a
# moment, so no other recipe names it and CI runs it in a step of its own. It refuses to run beside
# an agent `just agent-register` registered.
# Follow a test build's launch agent through its life on this Mac, and its window to full screen.
agent-check: sweep
    cargo build --locked -p collector --bin collector --bin recording_build
    cargo build --locked --manifest-path desktop/Cargo.toml
    target/debug/flightdeck --bundle
    cargo test --locked --manifest-path desktop/Cargo.toml --test agent_app \
        --test control_app -- --ignored

# Both workspaces share one target directory, so each report has a directory of its own. The
# root workspace's run goes first, since it builds the collector the desktop tests start.
# Report the lines the tests of each workspace run, as HTML under target/llvm-cov/<workspace>.
coverage: sweep
    cargo llvm-cov --locked --workspace --html --output-dir target/llvm-cov/root
    cargo llvm-cov --locked --manifest-path desktop/Cargo.toml --html \
        --output-dir target/llvm-cov/desktop

# Report the changes to the code that no test of its package notices, into target/mutants.out.
# A whole workspace takes days, so name a file: just mutants --file recording_files/src/lines.rs
[positional-arguments]
mutants *arguments:
    cargo mutants --output target "$@"
