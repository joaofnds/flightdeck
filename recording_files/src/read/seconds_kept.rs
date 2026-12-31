//! What a read of seconds takes of a minute file the last one kept, where a page now asks something
//! else: the owners both ask about and the lines both draw. The file is read for the rest alone, so
//! a page that starts to ask more keeps each minute once while the page before it still shows.
use std::sync::Arc;

use super::Points;
use super::question::Question;

/// What the last read kept of a minute file.
pub(super) struct KeptMinute {
    pub(super) points: Points,
    /// What to read of the file for all that a read asks, none where `points` hold it.
    pub(super) lacking: Option<Points>,
}

impl KeptMinute {
    /// Whether `points` of a minute file hold some of what `asked` asks of it.
    pub(super) fn serves(points: &Points, asked: &Points) -> bool {
        if !points.retention_matches(asked.kept_from) {
            return false;
        }

        let holds = |question| points.questions.contains(question);
        // Only a read of the whole file says what a damaged one lost.
        asked.reads_as(points)
            || !points.incomplete && (asked.draws_as(points) || asked.questions.iter().any(holds))
    }

    /// What `points`, which serve `asked`, hold of what it asks.
    pub(super) fn of(mut points: Points, asked: &Points) -> Self {
        let questions = asked.questions.iter();
        let questions: Vec<Arc<Question>> = questions
            .filter(|question| !points.questions.contains(question))
            .cloned()
            .collect();
        // Those no graph asks about now go first, since the read counts all that is kept against
        // what it may keep.
        points
            .questions
            .retain(|question| asked.questions.contains(question));
        points.owners.retain(|owners| {
            let mut questions = points.questions.iter();
            questions.any(|question| owners.answers(question))
        });
        let draws = asked.draws_as(&points);
        if draws && questions.is_empty() {
            points.questions.clone_from(&asked.questions);
            return Self {
                points,
                lacking: None,
            };
        }

        let mut lacking = Points {
            questions,
            ..asked.file()
        };
        if draws {
            lacking.lines = Vec::new();
            lacking.temperatures = None;
        }
        Self {
            points,
            lacking: Some(lacking),
        }
    }

    /// The points of the file as `asked` asks them, where `read` are what it was read for.
    pub(super) fn joined(self, asked: &Points, mut read: Points) -> Points {
        let mut points = self.points;
        let incomplete = read.incomplete;
        let held = std::mem::take(&mut points.owners);
        let found = std::mem::take(&mut read.owners);
        let owners = asked.questions.iter().flat_map(|question| {
            let owners = held.iter().chain(&found);
            owners.filter(|owners| owners.answers(question)).cloned()
        });
        let owners = owners.collect();
        let drawn = if asked.draws_as(&points) {
            points
        } else {
            read
        };
        Points {
            questions: asked.questions.clone(),
            owners,
            incomplete,
            ..drawn
        }
    }
}
