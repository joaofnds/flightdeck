//! An opt-in witness immediately before conversion to a recording second.
//! Report only the workload's PIDs, once its parent has finished writing the manifest.
use std::io::{self, Read, Write};
use std::path::PathBuf;

use recording_files::directory::Directory;
use recording_files::names::Name;

use collector::collector::Collector;
use collector::processes::Unreadable;
use collector::ring::{IdentityUnavailable, ProcessCreation};
use collector::tracker::{Event, EventCreation, EventIdentity};

const ROW_LIMIT: usize = 32_768;

struct Sample {
    live: bool,
    tick: u64,
    pid: i32,
    identity: Result<ProcessCreation, IdentityUnavailable>,
    counters: Result<[u64; 3], Unreadable>,
}

pub(super) struct Probe {
    manifest: PathBuf,
    rows: Vec<Sample>,
    failure: Option<&'static str>,
}

impl Probe {
    pub(super) fn configured() -> Option<Self> {
        std::env::var_os("FLIGHTDECK_INCIDENT_JOBS").map(|path| Self::new(path.into()))
    }

    fn new(manifest: PathBuf) -> Self {
        Self {
            manifest,
            rows: Vec::with_capacity(ROW_LIMIT),
            failure: None,
        }
    }

    pub(super) fn observe(&mut self, tick: u64, collector: &Collector) {
        self.exits(tick, collector.events(), collector.event_identities());
        if self.failure.is_some() {
            return;
        }
        let identities = collector.identities.observations();
        for process in &collector.processes.readings {
            let pid = process.pid;
            let Ok(index) = identities.binary_search_by_key(&pid, |observation| observation.pid)
            else {
                continue;
            };
            let Some(&id) = identities[index].creation() else {
                continue;
            };
            if self.rows.len() == ROW_LIMIT {
                self.failure = Some("full incident sample buffer");
                return;
            }
            let usage = process.usage;
            self.rows.push(Sample {
                live: true,
                tick,
                pid,
                identity: Ok(id),
                counters: Ok([usage.user_ns, usage.system_ns, usage.disk_written_bytes]),
            });
        }
    }

    fn exits(&mut self, tick: u64, events: &[Event], identities: &[EventIdentity]) {
        // Even a failed experiment must allow the recording to finish normally.
        if self.failure.is_some() {
            return;
        }
        if events.len() != identities.len() {
            self.failure = Some("missing incident identities");
            return;
        }
        for (event, witness) in events.iter().zip(identities) {
            let Event::Exit { pid, last, .. } = event else {
                continue;
            };
            let EventCreation::Exit(identity) = witness.creation else {
                self.failure = Some("missing exit witness");
                return;
            };
            if witness.pid != *pid {
                self.failure = Some("incident PID mismatch");
                return;
            }
            if self.rows.len() == ROW_LIMIT {
                self.failure = Some("full incident sample buffer");
                return;
            }
            self.rows.push(Sample {
                live: false,
                tick,
                pid: *pid,
                identity,
                counters: last.map(|u| [u.user_ns, u.system_ns, u.disk_written_bytes]),
            });
        }
    }

    pub(super) fn report(&self) -> io::Result<()> {
        if let Some(reason) = self.failure {
            return Err(io::Error::other(reason));
        }
        let path = &self.manifest;
        if !path.is_absolute() || !path.ends_with("jobs.tsv") {
            return Err(io::Error::other(
                "expected an absolute path ending in jobs.tsv",
            ));
        }
        let directory = Directory::open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let mut jobs = String::new();
        directory
            .open_regular(&Name::text("jobs.tsv"))?
            .take(8193)
            .read_to_string(&mut jobs)?;
        self.write(&jobs, &mut io::stdout().lock())
    }

    fn write(&self, jobs: &str, out: &mut impl Write) -> io::Result<()> {
        let children = workload_children(jobs)?;
        let mut ended = [false; 16];
        for row in &self.rows {
            let Some(index) = children.iter().position(|(pid, _)| *pid == row.pid) else {
                continue;
            };
            if row.identity.is_ok_and(|id| id != children[index].1) || ended[index] && !row.live {
                return Err(io::Error::other("ambiguous incident PID"));
            }
            ended[index] |= !row.live;
        }
        for row in &self.rows {
            if !children.iter().any(|(pid, _)| *pid == row.pid) {
                continue;
            }
            let kind = if row.live { "live" } else { "exit" };
            write!(out, "{kind}\t{}\t{}\t", row.tick, row.pid)?;
            match row.identity {
                Ok(id) => write!(out, "{}\t{}\tverified\t", id.unique_id, id.pid_version)?,
                Err(reason) => write!(out, "-\t-\t{reason:?}\t")?,
            }
            match row.counters {
                Ok(_) if row.identity.is_err() => writeln!(out, "unverified\t-\t-")?,
                Ok([user, system, bytes]) => writeln!(out, "{user}\t{system}\t{bytes}")?,
                Err(reason) => writeln!(out, "{reason:?}\t-\t-")?,
            }
        }
        Ok(())
    }
}

fn workload_children(jobs: &str) -> io::Result<Vec<(i32, ProcessCreation)>> {
    const HEADER: &str = concat!(
        "pid\tname\tcohort\tbirth_ns\twork_start_ns\twork_end_ns",
        "\texit_ns\treap_ns\tuser_us\tsystem_us\tunique_id\tpid_version\n"
    );
    let invalid = || io::Error::other("invalid or incomplete incident manifest");
    if jobs.len() > 8192 || !jobs.ends_with('\n') {
        return Err(invalid());
    }
    let mut children = Vec::with_capacity(16);
    let mut counts = [0; 6];
    for line in jobs.strip_prefix(HEADER).ok_or_else(invalid)?.lines() {
        let mut fields = line.split('\t');
        let pid = fields
            .next()
            .and_then(|v| v.parse::<i32>().ok())
            .ok_or_else(invalid)?;
        if pid <= 0 || children.len() == 16 || children.iter().any(|(other, _)| *other == pid) {
            return Err(invalid());
        }
        let lane = match (fields.next(), fields.next()) {
            (Some("fd_probe_pair"), Some("heavy")) => 0,
            (Some("fd_probe_pair"), Some("light")) => 1,
            (Some("fd_probe_a"), Some("early")) => 2,
            (Some("fd_probe_b"), Some("late")) => 3,
            (Some("fd_probe_b"), Some("early")) => 4,
            (Some("fd_probe_a"), Some("late")) => 5,
            _ => return Err(invalid()),
        };
        counts[lane] += 1;
        let pid_version = fields
            .next_back()
            .and_then(|v| v.parse().ok())
            .ok_or_else(invalid)?;
        let unique_id = fields
            .next_back()
            .and_then(|v| v.parse().ok())
            .ok_or_else(invalid)?;
        children.push((
            pid,
            ProcessCreation {
                unique_id,
                pid_version,
            },
        ));
        if fields.clone().count() != 7 || fields.any(|v| v.parse::<u64>().is_err()) {
            return Err(invalid());
        }
    }
    match counts {
        [1, 1, 0, 0, 0, 0] | [0, 0, 8, 8, 0, 0] | [0, 0, 0, 0, 8, 8] => Ok(children),
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use collector::tracker::Noticed;

    const PAIR: &str = concat!(
        "pid\tname\tcohort\tbirth_ns\twork_start_ns\twork_end_ns",
        "\texit_ns\treap_ns\tuser_us\tsystem_us\tunique_id\tpid_version\n",
        "12\tfd_probe_pair\theavy\t1\t2\t3\t4\t5\t6\t7\t123\t1\n",
        "13\tfd_probe_pair\tlight\t1\t2\t3\t4\t5\t6\t7\t124\t1\n",
    );

    #[test]
    fn report_filters_other_exits_and_keeps_unavailable_separate_from_zero() {
        // Goal: a refused final read must never become a measurement.
        // Method: observe two refusals and request just the one in the manifest.
        let mut exits = Probe::new(PathBuf::new());
        for pid in [11, 12] {
            let event = Event::Exit {
                pid,
                last: Err(Unreadable::Refused),
                noticed: Noticed::OnExit,
            };
            let identity = EventIdentity {
                pid,
                creation: EventCreation::Exit(Err(IdentityUnavailable::Refused)),
            };
            exits.exits(7, &[event], &[identity]);
        }
        let mut output = Vec::new();
        exits.write(PAIR, &mut output).unwrap();
        assert_eq!(output, b"exit\t7\t12\t-\t-\tRefused\tRefused\t-\t-\n");
    }

    #[test]
    fn overflow_invalidates_only_the_probe_report() {
        // Goal: a busy host must not cut off the recorder or produce a partial report.
        // Method: feed one more exit than the buffer holds and check the shutdown error.
        let mut exits = Probe::new(PathBuf::new());
        let event = [Event::Exit {
            pid: 12,
            last: Err(Unreadable::Gone),
            noticed: Noticed::OnExit,
        }];
        let identity = [EventIdentity {
            pid: 12,
            creation: EventCreation::Exit(Err(IdentityUnavailable::Gone)),
        }];
        for _ in 0..=ROW_LIMIT {
            exits.exits(1, &event, &identity);
        }
        assert_eq!(exits.rows.len(), ROW_LIMIT);
        assert_eq!(
            exits.report().unwrap_err().to_string(),
            "full incident sample buffer"
        );
    }

    #[test]
    fn one_exit_of_the_wrong_creation_is_not_the_child() {
        // Goal: a PID match cannot attach another process's CPU to a missed child.
        // Method: supply a verified exit with the same PID and a different unique ID.
        let mut probe = Probe::new(PathBuf::new());
        probe.rows.push(Sample {
            live: false,
            tick: 1,
            pid: 12,
            identity: Ok(ProcessCreation {
                unique_id: 456,
                pid_version: 1,
            }),
            counters: Ok([1, 2, 3]),
        });
        let mut output = Vec::new();
        assert!(probe.write(PAIR, &mut output).is_err());
        assert!(output.is_empty());
    }

    #[test]
    fn a_reused_pid_stops_the_report_before_any_rows() {
        // Goal: a PID used twice cannot locate the workload's exit.
        // Method: request a pair after observing two exits under one of its PIDs.
        let mut exits = Probe::new(PathBuf::new());
        for tick in [1, 2] {
            exits.rows.push(Sample {
                live: false,
                tick,
                pid: 12,
                identity: Err(IdentityUnavailable::Gone),
                counters: Err(Unreadable::Gone),
            });
        }
        let mut output = Vec::new();
        assert!(exits.write(PAIR, &mut output).is_err());
        assert!(output.is_empty());
    }

    #[test]
    fn a_partial_short_run_cannot_pass_as_a_pair() {
        // Goal: reject incomplete and ambiguous PID filters before printing any rows.
        // Method: truncate the schedule to one pair or duplicate a PID.
        let exits = Probe::new(PathBuf::new());
        for jobs in [
            PAIR.replace("13", "12"),
            PAIR.replace("pair\theavy", "a\tearly")
                .replace("pair\tlight", "b\tlate"),
            PAIR.trim_end().to_owned(),
        ] {
            assert!(exits.write(&jobs, &mut Vec::new()).is_err());
        }
    }
}
