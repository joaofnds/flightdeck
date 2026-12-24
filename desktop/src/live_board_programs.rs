//! The programs of the App that leads one of a board's charts, which Where it went splits that App
//! into. The charts' own read takes them, since the reader keeps each file it decoded for one
//! selection, so a read of them alone would decode every file twice.
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::read::{Points, RankedOwners, ReadingName};

use super::{Page, points_holding};
use crate::live_dashboard::LiveDashboard;
use crate::live_graphs::shipped;
use crate::live_projection::files_projection::files_whole_spans;
use crate::live_projection::{AppKeyed, BoardRanks, app_display_name, app_name, board_leader};
use crate::live_simple::flow::MAIN_PROGRAM;

/// The chart whose leading App a page splits, or the App it singles out, and the second it speaks
/// of, none for the range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProgramsAsked {
    chart: &'static str,
    app: Option<AppKeyed>,
    second: Option<(u64, Option<ReadingName>)>,
}

/// The programs of the App that leads a chart over the range, or at one second.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Programs {
    asked: ProgramsAsked,
    /// The App's key, none where no App read anything.
    pub(crate) app: Option<AppKeyed>,
    /// Each program and its part of the App's reading, the largest first.
    pub(crate) parts: Vec<(String, f32)>,
}

/// The programs a board has: those of the range stay while the page shows a second in it, so they
/// are there the moment it lets the second go.
#[derive(Clone, Default, PartialEq)]
pub(super) struct BoardPrograms {
    pub(super) range: Option<Programs>,
    pub(super) second: Option<Programs>,
}

impl ProgramsAsked {
    fn measure(&self) -> usize {
        let Some(split) = shipped().graphs.split(self.chart) else {
            unreachable!("only a chart by App is split");
        };
        split.measure
    }

    /// The same chart over the range.
    fn range(&self) -> Self {
        Self {
            second: None,
            ..self.clone()
        }
    }
}

impl Programs {
    fn of(asked: ProgramsAsked, app: AppKeyed, ranked: &RankedOwners) -> Self {
        let name = app_name(app.0, &app.1);
        let sums = ranked.ranked().iter().map(|group| {
            let Some(sum) = ranked.reading(group).sum.to_f32() else {
                unreachable!("every sum fits in a float");
            };
            let program = app_display_name(group.kind, &group.key);
            (program_name(&name, program), sum)
        });
        let mut parts: Vec<(String, f32)> = sums.filter(|(_, sum)| *sum > 0.0).collect();
        let all: f32 = parts.iter().map(|(_, sum)| sum).sum();
        for (_, part) in &mut parts {
            *part /= all;
        }
        parts.sort_by(|(_, left), (_, right)| right.total_cmp(left));
        Self {
            asked,
            app: Some(app),
            parts,
        }
    }

    /// The App's name, as a chart gives it.
    #[cfg(test)]
    pub(crate) fn app_name(&self) -> Option<String> {
        let (kind, key) = self.app.as_ref()?;
        Some(app_name(*kind, key))
    }
}

/// What to call the executable `program` beside the App `app`, whose name stands there already and
/// would leave a helper's own name no room.
fn program_name(app: &str, program: String) -> String {
    if program == app {
        return MAIN_PROGRAM.into();
    }
    let own = program.strip_prefix(app);
    match own.and_then(|own| own.strip_prefix(' ')) {
        Some(own) if !own.is_empty() => own.to_owned(),
        _ => program,
    }
}

impl LiveDashboard {
    /// What the page splits further than into Apps, none where it splits nothing.
    pub(super) fn programs_asked(&self) -> Option<ProgramsAsked> {
        let chart = self.flow_part()?.chart();
        let hold = self.hold.as_ref();
        let second = self.pinned_second().map(|second| {
            let name = hold.and_then(|hold| hold.reading.target.name());
            (second, name.filter(|name| name.wall_second == second))
        });
        Some(ProgramsAsked {
            chart,
            app: self.board_singled().cloned(),
            second,
        })
    }

    /// The programs of the App that leads the picked part's chart at the time the page speaks of,
    /// none until a read brings them.
    pub(crate) fn board_programs(&self) -> Option<&Programs> {
        let asked = self.programs_asked()?;
        let programs = &self.files_chart_shown()?.board.programs;
        let programs = if asked.second.is_some() {
            &programs.second
        } else {
            &programs.range
        };
        programs.as_ref().filter(|read| read.asked == asked)
    }
}

impl Page {
    /// The App whose programs the charts' read takes: the one singled out, or the one that led when
    /// they were last read, since only the read tells which leads now.
    pub(super) fn programs_app(&self) -> Option<AppKeyed> {
        let asked = self.programs_asked.as_ref()?;
        if asked.app.is_some() {
            return asked.app.clone();
        }
        self.board.programs.range.as_ref()?.app.clone()
    }

    /// Whether the charts last read hold the programs of the App that leads what `asked` splits.
    pub(super) fn programs_serve(&self, asked: Option<&ProgramsAsked>) -> bool {
        self.programs_asked.as_ref().map(ProgramsAsked::range) == asked.map(ProgramsAsked::range)
    }

    /// The measures the charts' read ranks the programs of the App that leads under.
    pub(super) fn programs_measures(&self) -> Vec<usize> {
        let asked = self.programs_asked.as_ref();
        asked.map(ProgramsAsked::measure).into_iter().collect()
    }

    /// The programs over wall seconds `shown` of the App that leads there as `ranks` ranks the
    /// Apps, without a part where the charts' read took another App's.
    pub(super) fn programs_over(
        &self,
        ranks: &BoardRanks,
        shown: &Range<u64>,
    ) -> Result<Option<Programs>, ReadError> {
        let Some(asked) = &self.programs_asked else {
            return Ok(None);
        };
        let measure = asked.measure();
        let app = asked.app.clone().or_else(|| ranks.leader(measure));
        let taken = self.points.grouped_app() == app.as_ref()
            && self.points.group_measures().contains(&measure);
        let Some(app) = app.clone().filter(|_| taken) else {
            return Ok(Some(Programs {
                asked: asked.range(),
                app,
                parts: Vec::new(),
            }));
        };
        let spans = files_whole_spans(&self.points, shown);
        let ranked = self.points.ranked_groups_in(measure, spans)?;
        Ok(Some(Programs::of(asked.range(), app, &ranked)))
    }

    /// The programs at the second the page speaks of, those last read where it speaks of the same
    /// one. The second is read apart from the readouts', which follow the pointer.
    pub(super) fn programs_second(&mut self) -> Result<Option<Programs>, ReadError> {
        let asked = self.programs_asked.clone();
        let Some((asked, (second, name))) = asked.and_then(|asked| {
            let second = asked.second?;
            Some((asked, second))
        }) else {
            return Ok(None);
        };
        if let Some(read) = &self.board.programs.second
            && read.asked == asked
            && read.app.is_some()
        {
            return Ok(Some(read.clone()));
        }

        let measure = asked.measure();
        let mut points = Points::with_apps(&[], &[measure]);
        self.programs_second_read((second, name), &mut points)?;
        let shown = super::shown_name(&points, Some(second), name);
        let apps = shown.map(|name| points.ranked_apps_of(measure, name));
        let leader = apps.transpose()?.and_then(|apps| board_leader(&apps));
        let app = asked.app.clone().or(leader);
        let (Some(name), Some(app)) = (shown, app) else {
            return Ok(Some(Programs {
                asked,
                app: None,
                parts: Vec::new(),
            }));
        };

        points_holding(
            &mut points,
            Points::new(&[]).with_groups(app.clone(), &[measure]),
        );
        self.programs_second_read((second, Some(name)), &mut points)?;
        let ranked = points.ranked_groups_of(measure, name)?;
        Ok(Some(Programs::of(asked, app, &ranked)))
    }

    fn programs_second_read(
        &mut self,
        (second, name): (u64, Option<ReadingName>),
        points: &mut Points,
    ) -> Result<(), ReadError> {
        let reader = self.seconds_reader.get();
        let seconds = second..second + 1;
        match name {
            Some(name) => reader.read_run_seconds(&self.recording, seconds, name.run, points),
            None => reader.read_seconds(&self.recording, seconds, points),
        }
    }
}

#[cfg(test)]
#[path = "live_board_programs_tests.rs"]
mod tests;
