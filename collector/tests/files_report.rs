//! What a run of the collector's files mode reports on its standard error when it ends: what it
//! cost by each of its sources, and the processes it missed, on the terms the ring's run reports
//! them, so the two can be measured against each other.

#[cfg(test)]
#[path = "support/scratch.rs"]
mod scratch;

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::scratch::Scratch;

    const COLLECTOR: &str = env!("CARGO_BIN_EXE_collector");

    #[test]
    fn a_run_that_ends_reports_its_cost_by_source_and_the_processes_it_missed() {
        // Goal: a files run says what it cost, by the sources it has, and how many processes it
        // missed, as the ring's run does.
        // Method: record three seconds into a new recording and read the standard error.
        let scratch = Scratch::new("files-report-ends");

        let output = Command::new(COLLECTOR)
            .arg("--files")
            .arg(scratch.path.join("recording"))
            .arg("--seconds")
            .arg("3")
            .output()
            .unwrap();

        assert!(output.status.success());
        let errors = String::from_utf8(output.stderr).unwrap();
        let report: Vec<&str> = errors
            .lines()
            .skip_while(|line| !line.starts_with("whole run, ticks "))
            .collect();
        assert_eq!(report.len(), 6, "{errors}");
        assert!(report[0].contains(": collector CPU "), "{}", report[0]);
        assert!(report[1].starts_with("  ms of CPU a second: processes "));
        assert!(report[1].contains(", appending "), "{}", report[1]);
        assert!(report[1].contains(", sealing "), "{}", report[1]);
        assert!(!report[1].contains(" ring "), "{}", report[1]);
        assert!(report[2].starts_with("  last tick read "));
        assert!(report[3].starts_with("  processes started over the run "));
        assert!(
            report[4].starts_with("  builder processes "),
            "{}",
            report[4]
        );
    }

    #[test]
    fn a_run_of_one_tick_says_it_has_no_ticks_past_the_first_to_report() {
        // Goal: a run whose only tick is its first, which warms the collector up as the ring's
        // first tick does and which no report counts, ends without a cost it never measured.
        // Method: record one second and read the standard error.
        let scratch = Scratch::new("files-report-one");

        let output = Command::new(COLLECTOR)
            .arg("--files")
            .arg(scratch.path.join("recording"))
            .arg("--seconds")
            .arg("1")
            .output()
            .unwrap();

        assert!(output.status.success());
        let errors = String::from_utf8(output.stderr).unwrap();
        assert!(
            errors
                .lines()
                .any(|line| line == "whole run: no tick past the first to report"),
            "{errors}"
        );
    }
}
