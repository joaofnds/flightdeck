use std::collections::BTreeMap;

use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;
use recording_files::read::incident::comparison::{Comparison, Sample};

use crate::live_projection::{app_display_name, app_name};

/// Rank by absolute change in CPU, footprint and writes, in that order.
/// Equal changes keep the ordered maps' App key or lifetime order.
pub(super) fn rank(comparison: &Comparison) -> Rankings {
    let mut ranked = Rankings::default();
    let mut apps = BTreeMap::new();
    let mut processes = BTreeMap::new();

    for (index, samples) in [&comparison.before, &comparison.after]
        .into_iter()
        .enumerate()
    {
        for sample in samples {
            let member = &sample.member;
            if member.identity.unique_id == 0 {
                ranked.incomplete = true;
                continue;
            }

            let lifetime = (member.boot, member.identity.unique_id);
            let pair = processes.entry(lifetime).or_insert([None; 2]);
            if pair[index].replace(sample).is_some() {
                ranked.incomplete = true;
                return ranked;
            }
        }
    }

    for pair in processes.into_values() {
        let [Some(before), Some(after)] = pair else {
            ranked.incomplete = true;
            continue;
        };

        let member = &after.member;
        if member.group.kind == KeyKind::Ungrouped || before.member != *member {
            ranked.incomplete = true;
            continue;
        }

        // The same lifetime must supply both readings. Otherwise a lost
        // process could look like a drop in its App's footprint.
        let key = (member.group.kind, member.group.app.as_slice());
        let totals = apps.entry(key).or_insert([[Some(0.0); 3]; 2]);
        rank_add_member(&mut totals[0], before);
        rank_add_member(&mut totals[1], after);
        ranked.incomplete |= rank_pair(
            &mut ranked.processes,
            &[readings(before), readings(after)],
            || {
                let name = app_display_name(KeyKind::Executable, &member.group.executable);
                format!("{name} · PID {}", member.identity.pid)
            },
        );
    }

    rank_apps(&mut ranked, &apps);

    ranked
}

fn rank_apps(ranked: &mut Rankings, apps: &BTreeMap<(KeyKind, &[u8]), [Readings; 2]>) {
    let mut names = BTreeMap::new();
    for &(kind, key) in apps.keys() {
        let count = names.entry(app_name(kind, key)).or_insert(0);
        *count += 1;
    }
    for (&(kind, key), pair) in apps {
        ranked.incomplete |= rank_pair(&mut ranked.apps, pair, || {
            let name = app_name(kind, key);
            if names[&name] == 1 {
                return name;
            }
            let mut path = String::new();
            model::byte_display::append(&mut path, key);
            format!("{name} · {path}")
        });
    }
}

#[derive(Default)]
pub(super) struct Rankings {
    pub apps: [Vec<Row>; 3],
    pub processes: [Vec<Row>; 3],
    pub incomplete: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct Row {
    pub name: String,
    pub before: f64,
    pub after: f64,
}

type Readings = [Option<f64>; 3];
const ROWS_MAX: usize = 8;

fn readings(sample: &Sample) -> Readings {
    [
        sample.cpu,
        sample.footprint.and_then(|bytes| bytes.to_f64()),
        sample.writes,
    ]
}

fn rank_add_member(total: &mut Readings, sample: &Sample) {
    for (sum, value) in total.iter_mut().zip(readings(sample)) {
        *sum = sum.zip(value).map(|(sum, value)| sum + value);
    }
}

fn rank_pair(
    rows: &mut [Vec<Row>; 3],
    [before, after]: &[Readings; 2],
    name: impl Fn() -> String,
) -> bool {
    let mut incomplete = false;
    for (index, rows) in rows.iter_mut().enumerate() {
        let Some((before, after)) = before[index].zip(after[index]) else {
            incomplete = true;
            continue;
        };

        let magnitude = (after - before).abs();
        // Sums of per-process rates can differ by roundoff alone.
        if magnitude > 1e-11 * before.abs().max(after.abs()) {
            let position = rows.partition_point(|row| (row.after - row.before).abs() >= magnitude);
            if position < ROWS_MAX {
                rows.insert(
                    position,
                    Row {
                        name: name(),
                        before,
                        after,
                    },
                );
                rows.truncate(ROWS_MAX);
            }
        }
    }

    incomplete
}

#[cfg(test)]
mod tests {
    use super::*;
    use recording_files::read::Place;
    use recording_files::read::incident::search::{Group, Member};
    use recording_files::second::ProcessIdentity;

    #[test]
    fn ranks_app_totals_and_process_changes_in_both_directions() {
        // Two helpers trade CPU and writes, while only one changes footprint.
        let comparison = Comparison {
            before: vec![sample(7, 90, 12, 0), sample(8, 0, 9, 5)],
            after: vec![sample(8, 50, 9, 0), sample(7, 10, 21, 5)],
            ..comparison()
        };

        let ranked = rank(&comparison);

        assert_eq!(ranked.apps[0], [row("Editor", 90, 60)]);
        assert_eq!(ranked.apps[1], [row("Editor", 21, 30)]);
        assert!(ranked.apps[2].is_empty());
        assert_eq!(
            ranked.processes[0],
            [row("Worker · PID 7", 90, 10), row("Worker · PID 8", 0, 50)]
        );
        assert_eq!(ranked.processes[1], [row("Worker · PID 7", 12, 21)]);
        assert_eq!(
            ranked.processes[2],
            [row("Worker · PID 7", 0, 5), row("Worker · PID 8", 5, 0)]
        );
        assert!(!ranked.incomplete);
    }

    #[test]
    fn losing_a_helper_does_not_invent_a_drop_in_memory() {
        // A second helper disappears from the listing. The survivor is unchanged.
        let comparison = Comparison {
            before: vec![sample(7, 0, 100, 0), sample(8, 0, 100, 0)],
            after: vec![sample(7, 0, 100, 0)],
            ..comparison()
        };

        let ranked = rank(&comparison);

        assert!(ranked.apps[1].is_empty());
        assert!(ranked.incomplete);
    }

    #[test]
    fn splitting_the_same_rate_differently_does_not_rank_a_change() {
        // Summing 0.1 and 0.2 does not exactly reproduce 0.3 in binary.
        let mut comparison = Comparison {
            before: vec![sample(7, 0, 0, 0), sample(8, 0, 0, 0)],
            after: vec![sample(7, 0, 0, 0), sample(8, 0, 0, 0)],
            ..comparison()
        };
        comparison.before[0].cpu = Some(0.1);
        comparison.before[1].cpu = Some(0.2);
        comparison.after[0].cpu = Some(0.3);

        let ranked = rank(&comparison);

        assert!(ranked.apps[0].is_empty());
        assert_eq!(ranked.processes[0].len(), 2);
    }

    #[test]
    fn keeps_only_the_eight_largest_changes() {
        // Send the largest change last, past the eight places already filled.
        let comparison = Comparison {
            before: (1..=9).map(|pid| sample(pid, 0, 0, 0)).collect(),
            after: (1..=9).map(|pid| sample(pid, pid, 0, 0)).collect(),
            ..comparison()
        };

        let ranked = rank(&comparison);

        assert_eq!(ranked.processes[0].len(), 8);
        assert_eq!(ranked.processes[0][0], row("Worker · PID 9", 0, 9));
        assert_eq!(ranked.processes[0][7], row("Worker · PID 2", 0, 2));
        assert!(!ranked.incomplete);
    }

    #[test]
    fn unmatched_processes_cannot_change_an_app_comparison() {
        // Change an executable, reuse a PID, replace an image and lose one identity.
        let mut comparison = Comparison {
            before: (1..=4).map(|pid| sample(pid, 0, 0, 0)).collect(),
            after: (1..=4).map(|pid| sample(pid, 0, 1, 0)).collect(),
            ..comparison()
        };
        comparison.after[0].member.group.executable = b"Helper".to_vec();
        comparison.after[1].member.identity.unique_id = 20;
        comparison.after[2].member.identity.pid_version = 2;
        comparison.before[3].member.identity.unique_id = 0;
        comparison.after[3].member.identity.unique_id = 0;

        let ranked = rank(&comparison);

        assert!(ranked.processes[1].is_empty());
        assert!(ranked.apps[1].is_empty());
        assert!(ranked.incomplete);
    }

    #[test]
    fn withholds_only_the_app_measure_missing_a_member_reading() {
        // Only one helper has a measured CPU rate, but both have footprints.
        let mut comparison = Comparison {
            before: vec![sample(7, 9, 0, 0), sample(8, 1, 0, 0)],
            after: vec![sample(7, 0, 3, 0), sample(8, 2, 4, 0)],
            ..comparison()
        };
        comparison.after[0].cpu = None;

        let ranked = rank(&comparison);

        assert!(ranked.apps[0].is_empty());
        assert_eq!(ranked.apps[1], [row("Editor", 0, 7)]);
        assert_eq!(ranked.processes[0], [row("Worker · PID 8", 1, 2)]);
        assert!(ranked.incomplete);
    }

    #[test]
    fn two_ranked_apps_of_the_same_name_keep_their_paths() {
        // Both bundle names are Editor. Each process stays in its own bundle.
        let mut comparison = Comparison {
            before: vec![sample(7, 0, 0, 0), sample(8, 0, 0, 0)],
            after: vec![sample(7, 2, 0, 0), sample(8, 1, 0, 0)],
            ..comparison()
        };
        for samples in [&mut comparison.before, &mut comparison.after] {
            samples[1].member.group.app = b"/Other/Editor.app".to_vec();
        }

        let ranked = rank(&comparison);

        assert_eq!(ranked.apps[0][0].name, "Editor · /Apps/Editor.app");
        assert_eq!(ranked.apps[0][1].name, "Editor · /Other/Editor.app");
    }

    #[test]
    fn keeps_apps_with_the_same_name_but_different_paths_separate() {
        // A different bundle replaces the first. Neither has a pair of totals.
        let mut comparison = Comparison {
            before: vec![sample(7, 0, 0, 0)],
            after: vec![sample(8, 1, 0, 0)],
            ..comparison()
        };
        comparison.after[0].member.group.app = b"/Other/Editor.app".to_vec();

        let ranked = rank(&comparison);

        assert!(ranked.apps[0].is_empty());
        assert!(ranked.incomplete);
    }

    #[test]
    fn compares_only_matched_members_even_when_an_owner_is_unknown() {
        // An unknown owner should never invalidate the same measured group at both ends.
        let mut unknown = sample(8, 0, 1, 0);
        unknown.member.group = Group {
            kind: KeyKind::Ungrouped,
            app: Vec::new(),
            executable: Vec::new(),
        };
        let comparison = Comparison {
            before: vec![sample(7, 0, 1, 0), unknown.clone()],
            after: vec![sample(7, 0, 2, 0), unknown],
            ..comparison()
        };

        let ranked = rank(&comparison);

        assert_eq!(ranked.apps[1], [row("Editor", 1, 2)]);
        assert_eq!(ranked.processes[1], [row("Worker · PID 7", 1, 2)]);
        assert!(ranked.incomplete);
    }

    #[test]
    fn refuses_ambiguous_totals_when_one_tick_repeats_a_process() {
        // Two readings name the same lifetime at the first tick.
        let comparison = Comparison {
            before: vec![sample(7, 0, 3, 0), sample(7, 0, 2, 0)],
            after: vec![sample(7, 0, 1, 0)],
            ..comparison()
        };

        let ranked = rank(&comparison);

        assert!(ranked.apps[1].is_empty());
        assert!(ranked.processes[1].is_empty());
        assert!(ranked.incomplete);
    }

    fn comparison() -> Comparison {
        let first = Place {
            wall_ns: 0,
            boot: 1,
            run: [1; 16],
            part: 0,
            tick: 0,
        };
        Comparison {
            first,
            last: Place {
                wall_ns: 1_000_000_000,
                tick: 1,
                ..first
            },
            before: Vec::new(),
            after: Vec::new(),
            starts: Vec::new(),
            exits: Vec::new(),
            incomplete: false,
        }
    }

    fn sample(pid: u16, cpu: u16, footprint: u64, writes: u16) -> Sample {
        Sample {
            member: Member {
                group: Group {
                    kind: KeyKind::Bundle,
                    app: b"/Apps/Editor.app".to_vec(),
                    executable: b"Worker".to_vec(),
                },
                boot: 1,
                identity: ProcessIdentity {
                    pid: i32::from(pid),
                    unique_id: u64::from(pid),
                    pid_version: 1,
                    start_awake_ns: 0,
                },
            },
            cpu: Some(f64::from(cpu)),
            footprint: Some(footprint),
            writes: Some(f64::from(writes)),
        }
    }

    fn row(name: &str, before: u16, after: u16) -> Row {
        Row {
            name: name.into(),
            before: before.into(),
            after: after.into(),
        }
    }
}
