//! What a read adds to a sealed file the last one kept where a graph now keeps a few more Apps
//! apart: those Apps' rows alone. A page names the Apps that stand out, and one that ran all along
//! has rows in every file of the range, which each took a while to read whole.
use std::sync::Arc;

use super::{Asked, Decoding, FileDecoder, Listed, Reader, Spans, SummarizedFile, SummaryRead};
use crate::names::FileName;
use crate::read::question::Question;

/// The most questions a read asks of a file for the rows it lacks. Each goes through the columns of
/// its measures again, so six of them take as long as reading a busy Mac's minute file whole
/// (docs/recording-format.md, A sealed file kept for other owners).
const JOINING_MAX: usize = 4;

/// Files a read has no answer of yet.
pub(super) enum Unread {
    /// One file to read whole, or the minutes of an hour to add up.
    Whole(Vec<FileName>),
    /// A file the last read kept, and the questions that give the rows it lacks.
    Joining(Box<SummarizedFile>, Vec<Arc<Question>>),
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
            // Minutes stand together, and an hour or a day alone.
            Self::Whole(names) => names[0],
            Self::Joining(file, _) => file.name,
        };
        matches!(name, FileName::Hour { .. } | FileName::Day { .. })
    }
}

impl Spans {
    /// The questions whose answers give these the rows they let go of and `asked` wants. None where
    /// `asked` wants something else too, or so many Apps that a whole read costs less.
    fn joining(&self, asked: Asked<'_>) -> Option<Vec<Arc<Question>>> {
        let mut joining = Vec::new();
        for (owners, question) in self.owners_with_questions(asked)? {
            for app in owners.lacking(question) {
                let alone = question.joined_by(app)?;
                if joining.iter().any(|joins: &Arc<Question>| **joins == alone) {
                    continue;
                }
                if joining.len() == JOINING_MAX {
                    return None;
                }
                joining.push(Arc::new(alone));
            }
        }
        Some(joining)
    }
}

impl Reader {
    /// What to read of the file `name`: the rows of a few Apps, where the last read kept all else
    /// this one asks, or the file whole.
    pub(super) fn summary_file_unread(
        &mut self,
        (listing, plan, asked): Listed<'_>,
        name: FileName,
    ) -> Unread {
        let mut files = self.summarized.iter().enumerate();
        let kept = files.find_map(|(index, file)| {
            let serves = file.serves(listing, plan, name);
            let joining = serves.then(|| file.spans.joining(asked))?;
            Some((index, joining?))
        });
        match kept {
            Some((index, joining)) => {
                let file = self.summarized.swap_remove(index);
                Unread::Joining(Box::new(file), joining)
            }
            None => Unread::Whole(vec![name]),
        }
    }
}

impl FileDecoder {
    /// Reads what `joining` ask of the file `kept` is of, and answers with both, or reads the file
    /// whole where they do not fit together, as where one of its columns no longer passes its
    /// checks, since a whole read says what that lost.
    pub(super) fn summary_joined(
        &mut self,
        (kept, joining): (&SummarizedFile, &[Arc<Question>]),
        listed: Listed<'_>,
        decoding: Decoding<'_>,
    ) -> SummaryRead {
        let (listing, plan, asked) = listed;
        let alone = Asked {
            lines: &[],
            questions: joining,
        };
        let read = self.summary_opened(kept.name, (listing, plan, alone), decoding);
        let Ok(found) = &read.file else {
            return read;
        };
        // Both then have the same points, those of the spans this read draws.
        let mut file = kept.clone();
        let folded = file.fold(plan.level());
        let owners = file.spans.owners_renamed(asked, &found.spans.owners);
        let (Ok(()), Some(owners)) = (folded, owners) else {
            return self.summary_opened(kept.name, listed, decoding);
        };
        file.spans.rename(asked, owners);
        file.spans.apps_kept = found.spans.apps_kept.clone();
        SummaryRead {
            file: Ok(file),
            ..read
        }
    }
}

#[cfg(test)]
#[path = "joined_tests.rs"]
mod tests;
