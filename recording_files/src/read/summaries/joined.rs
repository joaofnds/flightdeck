//! What a read takes from a sealed file the last one kept, where a page now asks something else:
//! all but the lines it did not draw and the owners it let go of, which it reads of the file alone.
//! Every page ranks the same Apps, whose sums are most of a file, and draws lines of its own.
use std::sync::Arc;

use super::hours::Minutes;
use super::{
    Asked, Decoding, FileDecoder, FileOwners, Listed, Reader, Spans, SummarizedFile, SummaryRead,
};
use crate::names::FileName;
use crate::read::question::Question;

/// The most Apps a read asks a file for one by one. Each goes through the columns of its measures
/// again, so sixteen of them take as long as reading a day whole
/// (docs/recording-format.md, A sealed file kept for other questions).
const JOINING_MAX: usize = 8;

/// Files a read has no answer of yet.
pub(super) enum Unread {
    /// A file to read whole.
    Whole(FileName),
    /// Minutes to read whole and add up.
    Minutes(Minutes),
    /// A file the last read kept, or minutes it added up, and what they lack.
    Joining(Arc<SummarizedFile>, Lacking),
}

/// What a file the last read kept lacks of what a read asks.
#[derive(Debug, PartialEq)]
pub(super) struct Lacking {
    /// Whether the read draws other lines than the file was read for.
    lines: bool,
    /// The questions that give the owners it lacks.
    questions: Vec<Arc<Question>>,
}

impl Lacking {
    fn is_nothing(&self) -> bool {
        !self.lines && self.questions.is_empty()
    }
}

/// What the last read kept of a file.
pub(super) enum Taken {
    /// All that a read asks of it.
    Whole(Arc<SummarizedFile>),
    Lacking(Arc<SummarizedFile>, Lacking),
}

impl Unread {
    /// The threads each hour or day file of `unread` decodes its measures on, of the `threads` its
    /// read decodes on. Those files share them alone, since a minute file decodes on one thread and
    /// a read otherwise waits on its longest file while its other threads have none left.
    pub(super) fn threads_each(unread: &[&Self], threads: usize) -> usize {
        let files = unread
            .iter()
            .filter(|unread| unread.takes_threads())
            .count();
        threads.strict_div(files.clamp(1, threads)) // floors
    }

    /// Whether this is an hour or a day file, whose measures decode apart.
    fn takes_threads(&self) -> bool {
        let name = match self {
            Self::Whole(name) => *name,
            Self::Joining(file, _) if file.coverage.inode.is_some() => file.name,
            Self::Minutes(_) | Self::Joining(..) => return false,
        };
        matches!(name, FileName::Hour { .. } | FileName::Day { .. })
    }
}

impl Spans {
    /// The question of these whose owners under `measure` answer `question`, whomever each keeps
    /// apart, the same one where these asked it.
    fn question_held(&self, question: &Arc<Question>, measure: usize) -> Option<&Arc<Question>> {
        let same = self.questions.iter().find(|held| *held == question);
        same.or_else(|| {
            let mut held = self.questions.iter();
            held.find(|held| held.shares_sums(question) && held.measures().contains(&measure))
        })
    }

    /// The owners of these that answer `question`, whomever they keep apart.
    fn owners_held<'a>(
        &'a self,
        question: &'a Arc<Question>,
    ) -> impl Iterator<Item = &'a Arc<FileOwners>> {
        let held = question.measures().iter().filter_map(|&measure| {
            let held = self.question_held(question, measure)?;
            Question::ranking(held, measure)
        });
        held.flat_map(|ranking| {
            self.owners
                .iter()
                .filter(move |owners| owners.holds(ranking))
        })
    }

    /// What asks the file for the measures of `question` these have no owners under, none where
    /// they have them all.
    fn measures_lacked(&self, question: &Arc<Question>) -> Option<Arc<Question>> {
        let measures = question.measures().iter().copied();
        let lacked = measures.filter(|&measure| self.question_held(question, measure).is_none());
        let lacked: Vec<usize> = lacked.collect();
        (!lacked.is_empty()).then(|| Arc::new(question.under(lacked)))
    }

    /// Whether these hold what the rows of their file answer of `asked`.
    fn rows_held(&self, asked: Asked<'_>) -> bool {
        asked
            .unsaved()
            .all(|question| self.questions.contains(question))
    }

    /// What these lack of what `asked` asks of their file. None where reading the file whole costs
    /// less, or alone tells what it lost.
    fn lacking(&self, asked: Asked<'_>) -> Option<Lacking> {
        if !self.whole() || self.cut {
            return None;
        }

        let mut questions = self.apps_lacked(asked)?;
        for (question, _) in asked.saved() {
            if let Some(lacked) = self.measures_lacked(question)
                && !questions.contains(&lacked)
            {
                questions.push(lacked);
            }
        }
        // Its counts say what each of these lost, and its rows are read after it.
        if !self.rows_held(asked) {
            questions.extend(asked.unsaved().cloned());
        }
        Some(Lacking {
            lines: self.lines != asked.lines,
            questions,
        })
    }

    /// What asks the file for each App alone that `asked` keeps apart and these let go of. None
    /// where they are so many that reading the file whole costs less.
    fn apps_lacked(&self, asked: Asked<'_>) -> Option<Vec<Arc<Question>>> {
        let mut alone: Vec<Arc<Question>> = Vec::new();
        for (question, _) in asked.saved() {
            let owners = self.owners_held(question);
            for app in owners.flat_map(|owners| owners.lacking(question)) {
                let joins = question.joined_by(app)?;
                if alone.iter().any(|held| **held == joins) {
                    continue;
                }
                // A question for everyone can lack thousands, each compared with all before it.
                if alone.len() == JOINING_MAX {
                    return None;
                }
                alone.push(Arc::new(joins));
            }
        }
        Some(alone)
    }

    /// The owners that answer `asked`: these, and those of `found`, which answer what these lack.
    /// None where they lack the rows of one a question keeps apart.
    fn owners_joined(
        &self,
        asked: Asked<'_>,
        found: &[Arc<FileOwners>],
    ) -> Option<Vec<Arc<FileOwners>>> {
        let rows = if self.rows_held(asked) {
            &self.owners
        } else {
            found
        };
        let mut joined = Vec::new();
        for question in asked.questions {
            if question.asks_rows() {
                joined.extend(rows.iter().filter(|rows| rows.answers(question)).cloned());
                continue;
            }
            let lacked = self.measures_lacked(question);
            let found_alone = found.iter().filter(|owners| {
                let lacked = lacked.as_ref();
                lacked.is_some_and(|lacked| owners.answers(lacked))
            });
            for owners in self.owners_held(question).chain(found_alone) {
                joined.push(if owners.answers(question) {
                    Arc::clone(owners)
                } else {
                    Arc::new(owners.renamed(question, found)?)
                });
            }
        }
        Some(joined)
    }
}

impl SummarizedFile {
    /// This file as it answers `asked`, with what `found`, the same file read for all this lacks,
    /// answers of it. None where they do not fit together.
    fn answering(&self, asked: Asked<'_>, found: Option<&Self>) -> Option<Self> {
        let owners = found.map_or(&[][..], |found| &found.spans.owners);
        let owners = self.spans.owners_joined(asked, owners)?;
        let rows = if self.spans.rows_held(asked) {
            self.spans.rows.clone()
        } else {
            0..0
        };
        let drawn = found.filter(|_| self.spans.lines != asked.lines);
        Some(Self {
            spans: Spans {
                questions: asked.questions.to_vec(),
                owners,
                rows,
                apps_kept: found.unwrap_or(self).spans.apps_kept.clone(),
                ..drawn.unwrap_or(self).spans.clone()
            },
            ..self.clone()
        })
    }
}

impl Reader {
    /// What the last read kept of the file `name`, where it is still the one `listing` holds, has
    /// the spans of `plan` or finer ones and answers `asked`, or else what to read of it.
    pub(super) fn summary_file_kept(
        &mut self,
        (listing, plan, asked): Listed<'_>,
        name: FileName,
    ) -> Result<SummarizedFile, Unread> {
        match self.summarized_take(asked, |file| file.serves(listing, plan, name)) {
            Some(Taken::Whole(file)) => Ok(Arc::unwrap_or_clone(file)),
            Some(Taken::Lacking(file, lacking)) => Err(Unread::Joining(file, lacking)),
            None => Err(Unread::Whole(name)),
        }
    }

    /// What the last read kept of the file `stands` finds. One that asked something else stays
    /// among those kept, since the read of its rows finds there what they answered.
    pub(super) fn summarized_take(
        &mut self,
        asked: Asked<'_>,
        stands: impl Fn(&SummarizedFile) -> bool,
    ) -> Option<Taken> {
        let mut files = self.summarized.iter();
        if let Some(kept) = files.position(|file| stands(file) && file.spans.asked() == asked) {
            return Some(Taken::Whole(self.summarized.swap_remove(kept)));
        }
        let mut files = self.summarized.iter().filter(|file| stands(file));
        let (file, lacking) = files.find_map(|file| Some((file, file.spans.lacking(asked)?)))?;
        if lacking.is_nothing() {
            return (file.answering(asked, None)).map(|file| Taken::Whole(Arc::new(file)));
        }
        Some(Taken::Lacking(Arc::clone(file), lacking))
    }
}

impl FileDecoder {
    /// Reads what `kept` lacks of its file, or of the minutes it adds up, and answers with both, or
    /// reads them whole where they do not fit together, as where one of the columns no longer
    /// passes its checks, since a whole read says what that lost.
    pub(super) fn summary_joined(
        &mut self,
        (kept, lacking): (&SummarizedFile, &Lacking),
        (listing, plan, asked): Listed<'_>,
        decoding: Decoding<'_>,
    ) -> Vec<SummaryRead> {
        let mut read = |asked| {
            let listed = (listing, plan, asked);
            if kept.coverage.inode.is_none() {
                self.summary_minutes(&Minutes::of(kept), listed, decoding)
            } else {
                vec![self.summary_opened(kept.name, listed, decoding)]
            }
        };
        let mut reads = read(Asked {
            lines: if lacking.lines { asked.lines } else { &[] },
            questions: &lacking.questions,
        });
        let [SummaryRead { file, .. }] = reads.as_mut_slice() else {
            return read(asked);
        };
        let Ok(found) = file else {
            return reads;
        };
        // Both then have the same points, those of the spans this read draws.
        let mut kept = kept.clone();
        let fits = found.spans.whole() && kept.fold(plan.level()).is_ok();
        let joined = fits.then(|| kept.answering(asked, Some(found))).flatten();
        let Some(joined) = joined else {
            return read(asked);
        };
        *found = joined;
        reads
    }
}

#[cfg(test)]
#[path = "joined_tests.rs"]
mod tests;
