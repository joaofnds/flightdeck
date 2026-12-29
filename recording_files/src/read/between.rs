//! What a page shows of the newest second of some points once the Mac was read again, before the
//! recorder reads the next second. No file holds such a reading.
use std::collections::BTreeMap;
use std::sync::Arc;

use model::programs::AppKey;

use super::apps::FileOwners;
use super::told::tables;
use super::{By, Evidence, Place, Points, Question};
use crate::apps::KeyKind;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::level::Level;
use crate::lines::{SecondReadings, line_sample};
use crate::machine::Kind;
use crate::minute::member_add;
use crate::open_file::Programs;
use crate::second::{PROGRAM_UNREAD, Second, Tick};
use crate::summary::{self, AppSecond};
use crate::{ReadError, Refusal};

type Key = (KeyKind, Vec<u8>);

impl Points {
    /// The newest second these hold, with what `read` says since in the place of what that second
    /// says. A line `read` has no value of keeps the second's, and so does an App none of whose
    /// processes it holds, such as one macOS gives only the totals of, which works on at the pace
    /// it had. What the points ask about anything but the Apps stays as it was. None where these
    /// hold no second.
    pub fn between(
        &self,
        read: &Second,
        programs: &impl Programs,
    ) -> Result<Option<Self>, ReadError> {
        let newest = self.count().checked_sub(1);
        let Some(newest) = newest.filter(|_| self.level == Level::Second) else {
            return Ok(None);
        };
        let place = self.places[newest];
        let second = place.name().wall_second;
        let seconds = second..second.strict_add(1);

        let mut between = self.file();
        between.clear(Level::Second, &seconds);
        between.facts.clone_from(&self.facts);
        between.places.push(place);
        between.disk_scans.push(self.disk_scans[newest]);
        if let (Some(kept), Some(held)) = (&mut between.temperatures, &self.temperatures) {
            kept.push(held[newest].clone());
        }
        between.between_lines((self, newest), read);

        let elapsed_ns = read.tick.elapsed_ns.unwrap_or_default();
        let apps = AppsRead::of(read, programs);
        for question in &self.questions {
            if *question.as_ref() == Question::new(By::App, question.measures()) {
                for &measure in question.measures() {
                    let owners = self.between_apps((&apps, elapsed_ns), measure, &place)?;
                    between.owners.push(Arc::new(owners));
                }
            } else {
                let held = self.owners_held().iter();
                let held = held.filter(|file| file.answers(question) && file.reaches(second));
                between.owners.extend(held.cloned());
            }
        }
        Ok(Some(between))
    }

    /// Takes each line's value from `read`, or from point `newest` of `held` where that has none.
    fn between_lines(&mut self, (held, newest): (&Self, usize), read: &Second) {
        let facts = self.facts.as_ref();
        let levels = facts.and_then(|(_, facts)| facts.levels.as_ref());
        let levels = levels.map(|levels| levels.each_ref().map(|level| level.logical_cpus));
        let readings = SecondReadings::new(&read.tick, &read.machine, levels, &read.labels);
        let first = newest.strict_mul(self.lines.len());
        for (place, &line) in self.lines.iter().enumerate() {
            let sample = line_sample(line, &readings);
            let measured = Evidence {
                measured: 1,
                ..Evidence::default()
            };
            let evidence = sample.map(|_| measured);
            let held_at = first.strict_add(place);
            self.values.push(sample.or(held.values[held_at]));
            self.evidence
                .push(evidence.unwrap_or(held.evidence[held_at]));
        }
    }

    /// What each App did under `measure` over the last `elapsed_ns`, in the place of the second at
    /// `place`.
    fn between_apps(
        &self,
        (apps, elapsed_ns): (&AppsRead<'_>, u64),
        measure: usize,
        place: &Place,
    ) -> Result<FileOwners, ReadError> {
        let mut sums = apps.sums(measure)?;
        let held = self.ranked_apps_of(measure, place.name())?;
        for app in held.ranked() {
            let sum = held.reading(app).sum;
            let sum = match summary::measure(measure).kind {
                Kind::Counter => paced(sum, elapsed_ns, held.elapsed_ns())?,
                Kind::Gauge | Kind::Float => sum,
            };
            sums.entry((app.kind, app.key.clone())).or_insert(sum);
        }

        let (keys, sums): (Vec<_>, Vec<_>) = sums.into_iter().unzip();
        let sums = sums.into_iter().enumerate();
        let sums = sums.map(|(owner, sum)| (u32_from_usize(owner), 0, sum));
        let tick = Tick {
            tick: place.tick,
            wall_ns: place.wall_ns,
            continuous_ns: 0,
            awake_ns: 0,
            elapsed_ns: Some(elapsed_ns),
            sources: 0,
        };
        FileOwners::told(
            self.apps_ranking(measure),
            keys,
            &tables(place, vec![tick]),
            sums,
        )
    }
}

/// The processes of a second, with the App each counts for.
struct AppsRead<'a> {
    second: &'a Second,
    keys: Vec<Key>,
    /// The place in `keys` of each process's App, none for one whose program was not read.
    apps: Vec<Option<u32>>,
}

impl<'a> AppsRead<'a> {
    fn of(second: &'a Second, programs: &impl Programs) -> Self {
        let mut keys = Vec::new();
        let mut places: BTreeMap<Key, u32> = BTreeMap::new();
        let mut known: BTreeMap<u32, u32> = BTreeMap::new();
        let mut place_of = |program: u32| {
            *known.entry(program).or_insert_with(|| {
                let key = programs.with_program(program, |program| match program.key() {
                    AppKey::Bundle(path) => (KeyKind::Bundle, path.to_vec()),
                    AppKey::Executable(name) => (KeyKind::Executable, name.to_vec()),
                });
                *places.entry(key).or_insert_with_key(|key| {
                    keys.push(key.clone());
                    u32_from_usize(keys.len().strict_sub(1))
                })
            })
        };
        let programs = second.processes.iter().map(|process| process.program);
        let apps = programs.map(|program| (program != PROGRAM_UNREAD).then(|| place_of(program)));
        let apps = apps.collect();
        Self { second, keys, apps }
    }

    /// What each App did under `measure`, those alone some process of which has a reading of it.
    fn sums(&self, number: usize) -> Result<BTreeMap<Key, i64>, ReadError> {
        let mut seconds = vec![AppSecond::default(); self.keys.len()];
        for (row, app) in self.second.processes.iter().zip(&self.apps) {
            if let Some(app) = app {
                let second = &mut seconds[usize_from_u32(*app)];
                member_add(
                    second,
                    &row.usage,
                    row.attribution,
                    *summary::measure(number),
                )?;
            }
        }
        let read = self.keys.iter().zip(seconds);
        let read = read.filter(|(_, second)| second.known > 0);
        Ok(read
            .map(|(key, second)| (key.clone(), second.known_sum))
            .collect())
    }
}

/// What a counter that grew by `sum` over `whole_ns` grows by over `elapsed_ns` at that pace, none
/// where the second it grew in has no length.
fn paced(sum: i64, elapsed_ns: u64, whole_ns: u64) -> Result<i64, Refusal> {
    if whole_ns == 0 {
        return Ok(0);
    }
    let grown = i128::from(sum).checked_mul(i128::from(elapsed_ns));
    let grown = grown.ok_or(Refusal)?.strict_div(i128::from(whole_ns)); // floors
    i64::try_from(grown).map_err(|_| Refusal)
}
