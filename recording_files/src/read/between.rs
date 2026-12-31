//! What a page shows of the newest second of some points once the Mac was read again, before the
//! recorder reads the next second. No file holds such a reading.
use std::collections::BTreeMap;
use std::sync::Arc;

use model::programs::{AppKey, Program};

use super::apps::{FileOwners, TickSums};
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

/// The newest second some points hold, which a reading of the Mac since goes on from.
pub struct Newest<'a> {
    held: &'a Points,
    index: usize,
    place: Place,
    /// What each App did in the second under each measure the points rank Apps by.
    apps: Vec<(usize, TickSums<'a>)>,
    /// The Apps that did anything in it, sorted, by any counter the points rank Apps by, none where
    /// they rank by none.
    worked: Option<Vec<&'a Key>>,
}

impl Points {
    /// The newest second these hold, none where they hold none or let go of who ran in it.
    pub fn newest(&self) -> Result<Option<Newest<'_>>, ReadError> {
        let index = self.count().checked_sub(1);
        let goes_on = self.level == Level::Second && self.holds_owners();
        let Some(index) = index.filter(|_| goes_on) else {
            return Ok(None);
        };
        let place = self.places[index];
        let name = place.name();
        let second = self.read_in(name.wall_second..name.wall_second.strict_add(1));

        let mut apps = Vec::new();
        let questions = self.questions.iter().filter(|question| by_app(question));
        for &measure in questions.flat_map(|question| question.measures()) {
            let files = self.owners_held().iter().filter(|file| file.read(&name));
            let ranking = self.apps_ranking(measure);
            apps.push((measure, TickSums::of(ranking, files, (name.tick, &second))?));
        }

        let worked = newest_worked(&apps);
        Ok(Some(Newest {
            held: self,
            index,
            place,
            apps,
            worked,
        }))
    }
}

impl Newest<'_> {
    /// Whether the App `program` counts for did anything in the second, as every App may have where
    /// the points count nothing of what an App does.
    #[must_use]
    pub fn worked(&self, program: Program<'_>) -> bool {
        self.worked_key(key_parts(program))
    }

    fn worked_key(&self, app: (KeyKind, &[u8])) -> bool {
        let Some(worked) = &self.worked else {
            return true;
        };
        let found = worked.binary_search_by(|key| (key.0, key.1.as_slice()).cmp(&app));
        found.is_ok()
    }

    /// The second, with what `read` says since in the place of what the second says. A line
    /// `read` has no value of keeps the second's. An App goes on at the pace it had where it
    /// rested, since `read` need not hold all its processes, where `read` holds none of them, as of
    /// one macOS gives only the totals of, and where it has no change of one of them. What the
    /// points ask about anything but the Apps stays as it was.
    pub fn between(&self, read: &Second, programs: &impl Programs) -> Result<Points, ReadError> {
        let held = self.held;
        let second = self.place.name().wall_second;

        let mut between = held.file();
        between.clear(Level::Second, &(second..second.strict_add(1)));
        between.facts.clone_from(&held.facts);
        between.places.push(self.place);
        between.disk_scans.push(held.disk_scans[self.index]);
        if let (Some(kept), Some(held)) = (&mut between.temperatures, &held.temperatures) {
            kept.push(held[self.index].clone());
        }
        between.between_lines((held, self.index), read);

        let apps = AppsRead::of(read, programs);
        for question in &held.questions {
            if by_app(question) {
                for &measure in question.measures() {
                    let owners = self.between_apps(&apps, measure)?;
                    between.owners.push(Arc::new(owners));
                }
            } else {
                let owners = held.owners_held().iter();
                let owners = owners.filter(|file| file.answers(question) && file.reaches(second));
                between.owners.extend(owners.cloned());
            }
        }
        Ok(between)
    }

    /// What each App did under `measure` since the reading `apps` count from, in the place of what
    /// it did in the second.
    fn between_apps(&self, apps: &AppsRead<'_>, measure: usize) -> Result<FileOwners, ReadError> {
        let elapsed_ns = apps.second.tick.elapsed_ns.unwrap_or_default();
        let mut held = self.apps.iter().filter(|(held, _)| *held == measure);
        let Some((_, held)) = held.next() else {
            unreachable!("the second holds each measure the points rank Apps by");
        };

        let mut keys = Vec::with_capacity(apps.keys.len());
        let mut sums = Vec::with_capacity(apps.keys.len());
        let mut push = |key: &Key, sum| {
            sums.push((u32_from_usize(keys.len()), 0, sum));
            keys.push(key.clone());
        };
        let mut read = apps.sums(measure)?.into_iter().peekable();
        for &(key, sum) in &held.sums {
            while let Some((key, sum)) = read.next_if(|(read, _)| *read < key) {
                push(key, sum);
            }
            let read = read.next_if(|(read, _)| *read == key);
            let read = read.filter(|_| self.worked_key((key.0, &key.1)));
            let sum = match (read, summary::measure(measure).kind) {
                (Some((_, sum)), _) => sum,
                (None, Kind::Counter) => paced(sum, elapsed_ns, held.elapsed_ns)?,
                (None, Kind::Gauge | Kind::Float) => sum,
            };
            push(key, sum);
        }
        for (key, sum) in read {
            push(key, sum);
        }

        let tick = Tick {
            tick: self.place.tick,
            wall_ns: self.place.wall_ns,
            continuous_ns: 0,
            awake_ns: 0,
            elapsed_ns: Some(elapsed_ns),
            sources: 0,
        };
        FileOwners::told(
            self.held.apps_ranking(measure),
            keys,
            &tables(&self.place, vec![tick]),
            sums.into_iter(),
        )
    }
}

impl Points {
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
}

/// The Apps that did anything by any counter among the measures of `apps`, sorted, none where none
/// of them is a counter.
fn newest_worked<'a>(apps: &[(usize, TickSums<'a>)]) -> Option<Vec<&'a Key>> {
    let mut worked = None;
    for (measure, tick) in apps {
        if summary::measure(*measure).kind == Kind::Counter {
            let did = tick.sums.iter().filter(|(_, sum)| *sum != 0);
            let worked = worked.get_or_insert_with(Vec::new);
            worked.extend(did.map(|(key, _)| *key));
        }
    }
    let mut worked = worked?;
    worked.sort_unstable();
    worked.dedup();
    Some(worked)
}

fn by_app(question: &Question) -> bool {
    *question == Question::new(By::App, question.measures())
}

/// The kind and the bytes of the key of the App `program` counts for.
fn key_parts(program: Program<'_>) -> (KeyKind, &[u8]) {
    match program.key() {
        AppKey::Bundle(path) => (KeyKind::Bundle, path),
        AppKey::Executable(name) => (KeyKind::Executable, name),
    }
}

/// The processes of a second, with the App each counts for.
struct AppsRead<'a> {
    second: &'a Second,
    /// Sorted, each once.
    keys: Vec<Key>,
    /// The place in `keys` of each process's App, none for one whose program was not read.
    apps: Vec<Option<u32>>,
}

impl<'a> AppsRead<'a> {
    fn of(second: &'a Second, programs: &impl Programs) -> Self {
        // An App's place among those met so far, and then among the sorted ones.
        let mut places: BTreeMap<Key, u32> = BTreeMap::new();
        let mut known: BTreeMap<u32, u32> = BTreeMap::new();
        let mut place_of = |program: u32| {
            *known.entry(program).or_insert_with(|| {
                let key = programs.with_program(program, |program| {
                    let (kind, bytes) = key_parts(program);
                    (kind, bytes.to_vec())
                });
                let next = u32_from_usize(places.len());
                *places.entry(key).or_insert(next)
            })
        };
        let programs = second.processes.iter().map(|process| process.program);
        let apps = programs.map(|program| (program != PROGRAM_UNREAD).then(|| place_of(program)));
        let mut apps: Vec<_> = apps.collect();

        let mut sorted = vec![0; places.len()];
        for (place, met) in (0_u32..).zip(places.values()) {
            sorted[usize_from_u32(*met)] = place;
        }
        for app in apps.iter_mut().flatten() {
            *app = sorted[usize_from_u32(*app)];
        }
        let keys = places.into_keys().collect();
        Self { second, keys, apps }
    }

    /// What each App did under `measure`, in the order of their keys, those alone all of whose
    /// processes have a reading of it, since the rest of an App tells less than the App did.
    fn sums(&self, number: usize) -> Result<Vec<(&Key, i64)>, ReadError> {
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
        let read = read.filter(|(_, second)| second.known > 0 && second.unknown == 0);
        Ok(read.map(|(key, second)| (key, second.known_sum)).collect())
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
