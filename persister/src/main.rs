use std::ffi::c_int;
use std::path::PathBuf;

#[global_allocator]
static ALLOCATOR: persistence::aligned_pages::AlignedPages =
    persistence::aligned_pages::AlignedPages;

fn main() {
    let initialized = persistence::engine::initialize_process();
    collector::diagnostics::install(collector::diagnostics::Role::Persister);
    let status = match initialized {
        Ok(()) => run(),
        Err(error) => {
            collector::diagnostics::error(format_args!("persister startup: {error}"));
            1
        }
    };
    collector::diagnostics::exit(status);
}

fn run() -> i32 {
    // Every file the persister creates, recording windows included, is private to its user.
    unsafe {
        umask(0o077);
    }
    // At logout and shutdown macOS terminates every process, this one too, while it seals the
    // minute its collector left. The recorder stops acquisition first; this worker exits
    // after committing the remaining tail, so it never needs the signal to stop.
    if unsafe { signal(SIGTERM, SIG_IGN) } == SIG_ERR {
        collector::diagnostics::error(format_args!(
            "persister startup: {}",
            std::io::Error::last_os_error()
        ));
        return 1;
    }
    let options = collector::arguments("persister").and_then(|words| options(&words));
    let derive = persistence::sealed_apps::SealedApps::default();
    match options {
        Ok(Invocation::Check) => check_shared_zeros(),
        Ok(Invocation::Persist {
            root,
            memory,
            authority,
        }) => match persistence::worker::run_managed(&root, memory, &derive, authority) {
            Ok(persistence::worker::Outcome::Complete) => 0,
            Ok(persistence::worker::Outcome::Owned) => {
                collector::diagnostics::error(format_args!(
                    "recording owned by surviving persister; CPU not measured"
                ));
                i32::from(collector::recording::child::OWNERSHIP_EXIT_STATUS)
            }
            Err(error) => {
                collector::diagnostics::error(format_args!(
                    "persister failed; unsealed history is at risk: {error}"
                ));
                failure_status(&error)
            }
        },
        Err(error) => {
            collector::diagnostics::error(format_args!("{error}"));
            2
        }
    }
}

fn failure_status(error: &persistence::Error) -> i32 {
    match error {
        persistence::Error::Io(error) if error.kind() == std::io::ErrorKind::OutOfMemory => 74,
        persistence::Error::Io(error) if collector::recording::control::is_other_build(error) => {
            i32::from(collector::recording::child::OTHER_BUILD_EXIT_STATUS)
        }
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn memory_reservation_failure_reports_the_watchdog_resource_exit() {
        // Goal: reservation refusal has the same controller meaning as native pressure.
        // Method: use the production exit mapping for memory, ordinary I/O and format failures.
        assert_eq!(
            super::failure_status(&std::io::Error::from(std::io::ErrorKind::OutOfMemory).into()),
            74
        );
        assert_eq!(
            super::failure_status(
                &std::io::Error::from(std::io::ErrorKind::PermissionDenied).into()
            ),
            1
        );
        assert_eq!(
            super::failure_status(&persistence::Error::Bound("input")),
            1
        );
    }

    #[test]
    fn a_control_file_of_another_build_exits_with_the_other_build_status() {
        // Goal: a persister that a recorder of another build started ends with the status that
        // tells its recorder not to start it again.
        // Method: the production exit mapping for the error a worker's open gives on another
        // build.
        let other = collector::recording::control::OtherBuild { written: 1 };

        let status = super::failure_status(&std::io::Error::from(other).into());

        assert_eq!(
            status,
            i32::from(collector::recording::child::OTHER_BUILD_EXIT_STATUS)
        );
    }

    #[test]
    fn check_alone_selects_the_release_check() {
        // Goal: `--check` runs the release check rather than a recording. Method: the
        // production parser given `--check` and nothing else.
        let words = ["--check"].map(str::to_owned);

        let invocation = super::options(&words);

        assert!(matches!(invocation, Ok(super::Invocation::Check)));
    }

    #[test]
    fn check_with_a_recording_is_refused() {
        // Goal: `--check` never runs beside a recording, so a check cannot seal one. Method:
        // the production parser given `--check` before a recording's flags.
        let words = ["--check", "--recording", "/recording"].map(str::to_owned);

        let invocation = super::options(&words);

        assert!(invocation.is_err());
    }
}

const SIGTERM: c_int = 15;
const SIG_IGN: usize = 1;
const SIG_ERR: usize = usize::MAX;

unsafe extern "C" {
    fn signal(signal: c_int, handler: usize) -> usize;
    fn umask(mask: u16) -> u16;
}

/// What the command line asks the persister to do.
enum Invocation {
    /// The release build's own check, which `just bundle` runs: whether polars' shared block
    /// of zeros still comes from mapped pages.
    Check,
    Persist {
        root: PathBuf,
        memory: u64,
        authority: Option<collector::ring::Identity>,
    },
}

/// Fails where polars' process-wide block of zeros takes resident pages before it is read,
/// which shows the release build no longer serves that block from mapped pages, so the
/// persister's footprint carries 8 MiB of zeros again.
fn check_shared_zeros() -> i32 {
    match persistence::aligned_pages::shared_zeros_resident_page_count() {
        Ok(0) => 0,
        Ok(resident_page_count) => {
            collector::diagnostics::error(format_args!(
                "persister check: polars' shared block of zeros has {resident_page_count} \
                 resident pages before it is read, so the global allocator no longer serves it \
                 from mapped pages"
            ));
            1
        }
        Err(error) => {
            collector::diagnostics::error(format_args!("persister check: {error}"));
            1
        }
    }
}

fn options(words: &[String]) -> Result<Invocation, String> {
    let usage = || "usage: persister --recording PATH [--memory-bytes N] | --check".to_owned();
    if words == ["--check"] {
        return Ok(Invocation::Check);
    }
    let mut root = None;
    let mut authority = None;
    let mut memory = persistence::worker::default_memory_limit();
    for pair in words.chunks(2) {
        match pair {
            [flag, value] if flag == "--recording" => root = Some(PathBuf::from(value)),
            [flag, value] if flag == "--recorder-authority" => {
                authority = Some(collector::recording::parse_identity(value).map_err(|_| usage())?);
            }
            [flag, value] if flag == "--memory-bytes" => {
                memory = value.parse().map_err(|_| usage())?;
            }
            _ => return Err(usage()),
        }
    }
    Ok(Invocation::Persist {
        root: root.ok_or_else(usage)?,
        memory,
        authority,
    })
}
