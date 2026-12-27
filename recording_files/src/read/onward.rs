//! Reads on over a range that slides, as the minute a graph draws all day does. The readings held
//! of it stay, and only those after them come from the files, which then cost no more over a
//! longer range.
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use super::apps::FileOwners;
use super::{Points, Question, Reader, ReadingName};
use crate::ReadError;
use crate::level::Level;

impl Reader {
    /// Reads into `points` what `read_seconds` does. Where `points` hold the first of `seconds`
    /// from the last read, it takes only the seconds after those from the files. Each read adds a
    /// list of owners that every ranking goes through, so a caller that reads each second of a
    /// long range is better off with `read_seconds`.
    ///
    /// # Panics
    ///
    /// Where `seconds` ends before it starts, or covers more than an hour.
    pub fn read_seconds_onward(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        if let Some(first) = points.onward_from(&seconds) {
            let mut later = points.onward(first..seconds.end);
            self.read_seconds(recording, first..seconds.end, &mut later)?;
            if points.goes_on_in(&later) {
                points.slide(later, seconds);
                return Ok(());
            }
        }

        self.read_seconds(recording, seconds, points)
    }
}

impl Points {
    /// The first of wall seconds `seconds` after those held, none where a read has to take them
    /// all, as where the range did not slide on from the one held.
    fn onward_from(&self, seconds: &Range<u64>) -> Option<u64> {
        let first = self.goes_on_from()?.wall_second.strict_add(1);
        let slides =
            self.seconds.start <= seconds.start && seconds.start < first && first < seconds.end;
        slides.then_some(first)
    }

    /// The newest reading held, which what comes after it can join. None where these hold none,
    /// and where the last read lost something, which the next may find.
    #[must_use]
    pub fn goes_on_from(&self) -> Option<ReadingName> {
        let newest = self.places.last()?.name();
        let whole = self.level == Level::Second
            && self.holds_owners()
            && !self.incomplete()
            && !self.different_facts;
        let every_second = self
            .questions
            .iter()
            .all(|asked| asked.takes_every_second());
        (whole && every_second).then_some(newest)
    }

    /// Points that ask what these do of wall seconds `seconds` alone.
    pub(super) fn onward(&self, seconds: Range<u64>) -> Self {
        let questions = self.questions.iter();
        let within = |asked: &Arc<Question>| {
            let asked = Question::clone(asked);
            Arc::new(asked.within(seconds.clone()))
        };
        Self {
            questions: questions.map(within).collect(),
            ..self.file()
        }
    }

    /// Whether `later` hold the ticks right after the newest of these, and the retention period
    /// has not passed the first held. A clock set back, or a run that started again, can read more
    /// ticks in the newest second.
    fn goes_on_in(&self, later: &Self) -> bool {
        let (Some(newest), Some(next)) = (self.places.last(), later.places.first()) else {
            return false;
        };
        (next.run, next.tick) == (newest.run, newest.tick.strict_add(1))
            && later.kept_from <= self.first_stamp
    }

    /// Lets go of what comes before wall seconds `seconds` and takes in `later`, which `onward`
    /// asked of the seconds after those held.
    pub(super) fn slide(&mut self, mut later: Self, seconds: Range<u64>) {
        let before = self
            .places
            .partition_point(|place| place.name().wall_second < seconds.start);
        self.places.drain(..before);
        self.disk_scans.drain(..before);
        if let Some(states) = &mut self.states {
            states.drain(..before);
        }
        if let Some(surveys) = &mut self.temperatures {
            surveys.drain(..before);
        }
        let values_before = before.strict_mul(self.lines.len());
        self.values.drain(..values_before);
        self.evidence.drain(..values_before);
        self.owners.retain(|file| file.reaches(seconds.start));

        assert_eq!(self.disk_scans.len(), self.places.len());
        assert_eq!(self.evidence.len(), self.values.len());

        later.owners = self.onward_answers(&later);
        later.questions.clone_from(&self.questions);
        self.kept_from = later.kept_from;
        self.extend(&later, &seconds);
        self.seconds = seconds;
    }

    /// The owners of `later`, which `onward` asked, as answers to the questions of these points.
    fn onward_answers(&self, later: &Self) -> Vec<Arc<FileOwners>> {
        let asked = || later.questions.iter().zip(&self.questions);
        let answers = later.owners.iter().filter_map(|file| {
            let (_, question) = asked().find(|(within, _)| file.answers(within))?;
            file.within(question, &later.seconds).map(Arc::new)
        });
        answers.collect()
    }
}
