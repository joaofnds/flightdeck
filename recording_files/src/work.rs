//! What each App worked in one second, added up from the rows of the second as the recorder writes
//! it. Whoever draws the busiest Apps of the seconds just written need not read the files, which
//! costs five times as much, since they hold every reading of every process.
use std::cmp::Reverse;

use model::programs::AppKey;

use crate::Refusal;
use crate::apps::KeyKind;
use crate::bounds::SECOND_MEMBERS_MAX;
use crate::minute::{coalition_add, member_add};
use crate::open_file::Programs;
use crate::second::{PROGRAM_UNREAD, Second};
use crate::summary::{AppSecond, measure};

/// The measure of `crate::summary::MEASURES` that work is, processor time in nanoseconds.
pub const WORK_MEASURE: usize = 0;
/// The least an App did to be told apart, a hundredth of a core. On a Mac of four cores that is
/// less than a twentieth of a point in the menu bar's graph.
pub const APP_NS_MIN: i64 = 10_000_000;
/// The most Apps told apart. On a Mac that built software all day, those past them did too little
/// to see even together.
pub const APPS_MAX: usize = 66;

/// Stands for an App's key where there is no room for a path. The few thousand Apps a Mac runs
/// have as good as no chance that two share one of 2^64.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct AppHash(pub u64);

impl AppHash {
    /// That of the App whose key is `key` of kind `kind`.
    #[must_use]
    pub fn of(kind: KeyKind, key: &[u8]) -> Self {
        // FNV-1a.
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for &byte in std::iter::once(&kind.code()).chain(key) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        Self(hash)
    }

    fn of_app(app: AppKey<'_>) -> Self {
        match app {
            AppKey::Bundle(path) => Self::of(KeyKind::Bundle, path),
            AppKey::Executable(name) => Self::of(KeyKind::Executable, name),
        }
    }
}

/// What the Apps of one second worked, in nanoseconds of processor time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work<'a> {
    /// The Apps that did at least `APP_NS_MIN`, the busiest first, and `APPS_MAX` at most.
    pub apps: &'a [(AppHash, i64)],
    /// What all the other Apps did together.
    pub others_ns: i64,
}

/// Adds up the work of one second after another in one list, so that no second allocates.
pub struct WorkSum {
    apps: Vec<(AppHash, i64)>,
}

impl WorkSum {
    #[must_use]
    pub fn new() -> Self {
        Self {
            apps: Vec::with_capacity(SECOND_MEMBERS_MAX),
        }
    }

    /// What each App of `second` worked, by the rows a read of the file counts for it. Refuses a
    /// second whose work passes an `i64`, as a read does an App's.
    pub fn of(&mut self, second: &Second, programs: &impl Programs) -> Result<Work<'_>, Refusal> {
        let cpu = measure(WORK_MEASURE);
        self.apps.clear();
        for row in &second.processes {
            let mut one = AppSecond::default();
            member_add(&mut one, &row.usage, row.attribution, *cpu)?;
            self.add(row.program, one, programs);
        }
        for row in &second.coalitions {
            let mut one = AppSecond::default();
            coalition_add(&mut one, &row.usage, cpu)?;
            self.add(row.program, one, programs);
        }
        self.add_up()?;
        self.busiest()
    }

    /// Takes what `one`, a process or a coalition, did for the App of `program`.
    fn add(&mut self, program: u32, one: AppSecond, programs: &impl Programs) {
        if one.known_sum == 0 || program == PROGRAM_UNREAD {
            return;
        }
        assert!(self.apps.len() < self.apps.capacity());
        let app = programs.with_program(program, |program| AppHash::of_app(program.key()));
        self.apps.push((app, one.known_sum));
    }

    /// Leaves each App in the list once.
    fn add_up(&mut self) -> Result<(), Refusal> {
        self.apps.sort_unstable_by_key(|&(app, _)| app);
        let mut count = 0_usize;
        for index in 0..self.apps.len() {
            let (app, ns) = self.apps[index];
            match count.checked_sub(1).map(|last| &mut self.apps[last]) {
                Some((last, sum)) if *last == app => *sum = sum.checked_add(ns).ok_or(Refusal)?,
                Some(_) | None => {
                    self.apps[count] = (app, ns);
                    count = count.strict_add(1);
                }
            }
        }
        self.apps.truncate(count);
        Ok(())
    }

    fn busiest(&mut self) -> Result<Work<'_>, Refusal> {
        self.apps
            .sort_unstable_by_key(|&(app, ns)| (Reverse(ns), app));
        let mut all_ns = 0_i64;
        for (_, ns) in &self.apps {
            all_ns = all_ns.checked_add(*ns).ok_or(Refusal)?;
        }
        let large = self.apps.partition_point(|(_, ns)| *ns >= APP_NS_MIN);
        let apps = &self.apps[..large.min(APPS_MAX)];
        let apart_ns = apps.iter().map(|(_, ns)| ns).sum::<i64>();
        Ok(Work {
            apps,
            others_ns: all_ns.strict_sub(apart_ns),
        })
    }
}

impl Default for WorkSum {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
