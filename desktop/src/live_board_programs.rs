//! The programs of the App that leads one of a board's charts, which Where it went splits that App
//! into. The charts' own read takes them, since the reader keeps each file it decoded for one
//! selection, so a read of them alone would decode every file twice.
use std::collections::BTreeMap;
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::level::Level;
use recording_files::read::{Points, RankedOwners, ReadingName};

use super::{Page, point_seconds, points_holding, read_second_or_span, shown_of};
use crate::live_dashboard::LiveDashboard;
use crate::live_graphs::shipped;
use crate::live_projection::files_projection::files_whole_spans;
use crate::live_projection::{AppKeyed, BoardRanks, app_name, board_leader};
use crate::live_simple::Part;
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
    /// The key of each program by the name it has in `parts`.
    keys: BTreeMap<String, AppKeyed>,
}

/// The programs a board has: those of the range stay while the page shows a second in it, so they
/// are there the moment it lets the second go.
#[derive(Clone, Default, PartialEq)]
pub(super) struct BoardPrograms {
    pub(super) range: Option<Programs>,
    pub(super) second: Option<Programs>,
}

/// What stands for the second a page speaks of.
enum Moment {
    /// A reading of it.
    Reading(ReadingName),
    /// The wall seconds of the span around it, where the recording has let go of the second itself.
    Span(Range<u64>),
}

impl Moment {
    /// What stands in `points` for wall second `second`, its reading `name` names where that names
    /// one. None where they hold nothing of it.
    fn of(points: &Points, (second, name): (u64, Option<ReadingName>)) -> Option<Self> {
        let shown = shown_of(points, Some(second), name)?;
        Some(if points.level() == Level::Second {
            Self::Reading(points.place(shown).name())
        } else {
            Self::Span(point_seconds(points, shown))
        })
    }

    /// The Apps `points` hold of it, ranked under `measure`.
    fn apps(&self, points: &Points, measure: usize) -> Result<RankedOwners, ReadError> {
        match self {
            Self::Reading(name) => points.ranked_apps_of(measure, *name),
            Self::Span(span) => points.ranked_apps_in(measure, span.clone()),
        }
    }

    /// The programs `points` hold of it, ranked under `measure`.
    fn programs(&self, points: &Points, measure: usize) -> Result<RankedOwners, ReadError> {
        match self {
            Self::Reading(name) => points.ranked_groups_of(measure, *name),
            Self::Span(span) => points.ranked_groups_in(measure, span.clone()),
        }
    }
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
        let mut keys = BTreeMap::new();
        let sums = ranked.ranked().iter().map(|group| {
            let Some(sum) = ranked.reading(group).sum.to_f32() else {
                unreachable!("every sum fits in a float");
            };
            let program = program_name(&name, app_name(group.kind, &group.key));
            keys.insert(program.clone(), (group.kind, group.key.clone()));
            (program, sum)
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
            keys,
        }
    }

    /// The key of the program `parts` calls `name`, none of the rest of them.
    pub(crate) fn key(&self, name: &str) -> Option<&AppKeyed> {
        self.keys.get(name)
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
            app: self.board_singled_app().cloned(),
            second,
        })
    }

    /// The programs of the App that leads the picked part's chart at the time the page speaks of,
    /// none until a read brings them.
    pub(crate) fn board_programs(&self) -> Option<&Programs> {
        self.programs_read(&self.programs_asked()?)
    }

    /// The same of the chart of `part`, which the page may still hold after it split another.
    pub(crate) fn programs_of(&self, part: Part) -> Option<&Programs> {
        self.programs_read(&ProgramsAsked {
            chart: part.chart(),
            ..self.programs_asked()?
        })
    }

    fn programs_read(&self, asked: &ProgramsAsked) -> Option<&Programs> {
        let programs = &self.files_chart_shown()?.board.programs;
        let programs = if asked.second.is_some() {
            &programs.second
        } else {
            &programs.range
        };
        programs.as_ref().filter(|read| read.asked == *asked)
    }

    /// The part whose split the page draws while it is to split `picked`: the one before it until
    /// the files are read for the picked one, unless the user already waits for them. Everything
    /// else the Simple page says is of the part picked, so its split is too.
    pub(crate) fn programs_part_drawn(&self, picked: Part) -> Part {
        let waits =
            !self.simple_shown() && self.files_work_brief() && self.programs_of(picked).is_none();
        let mut parts = Part::ALL.into_iter().filter(|_| waits);
        let before =
            parts.find(|part| part.column().is_some() && self.programs_of(*part).is_some());
        before.unwrap_or(picked)
    }

    /// Has the page show the programs of a second it just turned to where its charts hold them, as
    /// they mostly do, so its frame waits for no read. An App split into its programs lies
    /// otherwise than a whole one, so a frame without them would flash another layout.
    pub(super) fn programs_ready(&mut self) {
        let Some(asked) = self.programs_asked() else {
            return;
        };
        if self.files_chart_shown().is_none() || self.board_programs().is_some() {
            return;
        }
        let Some(chart) = &mut self.files_chart else {
            unreachable!("a page shows the charts it has");
        };
        // The read that follows gives the error of points that cannot be ranked.
        if let Ok(Some(programs)) = chart.programs_drawn(&asked) {
            chart.board.programs.second = Some(programs);
        }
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
                keys: BTreeMap::new(),
            }));
        };
        let spans = files_whole_spans(&self.points, shown);
        let ranked = self.points.ranked_groups_in(measure, spans)?;
        Ok(Some(Programs::of(asked.range(), app, &ranked)))
    }

    /// The programs `asked` asks for at one second as the charts' own points hold them, none where
    /// they hold no reading of it, or the programs of an App other than the one that led it.
    fn programs_drawn(&self, asked: &ProgramsAsked) -> Result<Option<Programs>, ReadError> {
        let measure = asked.measure();
        let Some((name, app)) = self.programs_led(asked)? else {
            return Ok(None);
        };
        if self.points.grouped_app() != Some(&app)
            || !self.points.group_measures().contains(&measure)
        {
            return Ok(None);
        }
        let ranked = self.points.ranked_groups_of(measure, name)?;
        Ok(Some(Programs::of(asked.clone(), app, &ranked)))
    }

    /// The reading `asked` is of and the App to split there, by the charts' own points, none where
    /// those stand for more than a second each, hold no reading of it, or rank nobody since a read
    /// of others began.
    fn programs_led(
        &self,
        asked: &ProgramsAsked,
    ) -> Result<Option<(ReadingName, AppKeyed)>, ReadError> {
        let measure = asked.measure();
        let Some((second, name)) = asked.second.filter(|_| {
            self.points.level() == Level::Second
                && self.points.holds_owners()
                && self.points.app_measures().contains(&measure)
        }) else {
            return Ok(None);
        };
        let Some(name) = super::shown_name(&self.points, Some(second), name) else {
            return Ok(None);
        };
        let app = match &asked.app {
            Some(app) => Some(app.clone()),
            None => board_leader(&self.points.ranked_apps_of(measure, name)?),
        };
        Ok(app.map(|app| (name, app)))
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
        if let Some(drawn) = self.programs_drawn(&asked)? {
            return Ok(Some(drawn));
        }

        let measure = asked.measure();
        let mut points = Points::with_apps(&[], &[measure]);
        let led = match self.programs_led(&asked)? {
            Some((name, app)) => Some((Some(name), app)),
            None => self.programs_led_read(&asked, (second, name), &mut points)?,
        };
        let Some((name, app)) = led else {
            return Ok(Some(Programs {
                asked,
                app: None,
                parts: Vec::new(),
                keys: BTreeMap::new(),
            }));
        };

        points_holding(
            &mut points,
            Points::new(&[]).with_groups(app.clone(), &[measure]),
        );
        self.programs_second_read((second, name), &mut points)?;
        let Some(moment) = Moment::of(&points, (second, name)) else {
            // The files that held it are gone since the read of its Apps.
            return Ok(Some(Programs {
                asked,
                app: Some(app),
                parts: Vec::new(),
                keys: BTreeMap::new(),
            }));
        };
        let ranked = moment.programs(&points, measure)?;
        Ok(Some(Programs::of(asked, app, &ranked)))
    }

    /// What `programs_led` answers, by the files, whose Apps at `second` it reads into `points`.
    /// The App has no reading to name where those are of a span.
    fn programs_led_read(
        &mut self,
        asked: &ProgramsAsked,
        named: (u64, Option<ReadingName>),
        points: &mut Points,
    ) -> Result<Option<(Option<ReadingName>, AppKeyed)>, ReadError> {
        self.programs_second_read(named, points)?;
        let Some(moment) = Moment::of(points, named) else {
            return Ok(None);
        };
        let app = match &asked.app {
            Some(app) => Some(app.clone()),
            None => board_leader(&moment.apps(points, asked.measure())?),
        };
        let name = match moment {
            Moment::Reading(name) => Some(name),
            Moment::Span(_) => None,
        };
        Ok(app.map(|app| (name, app)))
    }

    fn programs_second_read(
        &mut self,
        named: (u64, Option<ReadingName>),
        points: &mut Points,
    ) -> Result<(), ReadError> {
        read_second_or_span(self.readers.seconds.get(), &self.recording, named, points)
    }
}

#[cfg(test)]
#[path = "live_board_programs_tests.rs"]
mod tests;
