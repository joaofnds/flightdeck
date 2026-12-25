//! One file's answer from the rows of its minutes, while they are added up and once they are.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::super::{Asked, FileOwners, SummarizedFile};
use crate::apps::KeyKind;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::minute::SpanTotals;
use crate::read::biggest::{biggest, others};
use crate::read::decoder::{MinuteRows, QuestionRows};
use crate::read::open_cache::SharedBudget;
use crate::read::question::Question;
use crate::read::{Evidence, Losses, minute_seconds};
use crate::summary::AppSummary;
use crate::{ReadError, Refusal};

/// What rows answer over the spans of one file, while the threads add its minutes.
pub(super) struct FileRows {
    /// The file's place among the read's files.
    pub(super) place: usize,
    /// The minutes still to come.
    pub(super) minutes: usize,
    questions: Vec<QuestionSpans>,
    /// The bytes `questions` was charged for.
    pub(super) bytes: usize,
    /// The answer, once every minute is in.
    pub(super) kept: Vec<Arc<FileOwners>>,
    pub(super) incomplete: bool,
}

/// One question's owners over the spans of a file.
struct QuestionSpans {
    /// Each owner, numbered in the order the minutes named them.
    owners: BTreeMap<(KeyKind, Vec<u8>), u32>,
    owners_text_bytes: usize,
    /// Under each of the question's measures.
    rankings: Vec<RankingSpans>,
}

#[derive(Clone, Default)]
struct RankingSpans {
    totals: BTreeMap<u64, SpanTotals>,
    summaries: BTreeMap<(u32, u64), AppSummary>,
    /// How many ticks of each span failed their checks, one for a minute that names none.
    refused: BTreeMap<u64, u64>,
}

impl FileRows {
    pub(super) fn new(place: usize, asked: Asked<'_>, minutes: usize) -> Self {
        // A file the read takes holds a second the plan asks.
        assert!(minutes > 0);
        Self {
            place,
            minutes,
            questions: asked
                .unsaved()
                .map(|asked| QuestionSpans::new(asked))
                .collect(),
            bytes: 0,
            kept: Vec::new(),
            incomplete: false,
        }
    }

    pub(super) fn minute_add(
        &mut self,
        asked: Asked<'_>,
        minute: MinuteRows,
    ) -> Result<(), Refusal> {
        let questions = asked.unsaved().zip(&mut self.questions);
        for ((question, spans), mut rows) in questions.zip(minute.questions) {
            let owners = spans.minute_owners(question, &mut rows);
            let rankings = Question::rankings(question).zip(&mut spans.rankings);
            for ((ranking, spans), rows) in rankings.zip(rows.rankings) {
                let Some(rows) = rows else {
                    self.incomplete = true;
                    for (&span, totals) in &minute.totals {
                        spans.refuse(span, totals.seconds);
                    }
                    continue;
                };
                for (&span, totals) in &minute.totals {
                    spans.totals.entry(span).or_default().add(*totals)?;
                }
                for (owner, span, summary) in rows {
                    let key = (owners[usize_from_u32(owner)], span);
                    let held = spans.summaries.entry(key).or_default();
                    held.merge(ranking.kind(), &summary)?;
                }
            }
        }
        Ok(())
    }

    /// Counts a loss in each span of `file` that a second of `wall_minute`, whose file could not
    /// be read, may lie in.
    pub(super) fn minute_refused(&mut self, file: &SummarizedFile, wall_minute: u64) {
        self.incomplete = true;
        let minute = minute_seconds(wall_minute);
        let width = file.spans.level.span_seconds();
        let first = minute.start.strict_sub(minute.start.strict_rem(width));
        for (&span, _) in file.spans.ticks.range(first..minute.end) {
            for ranking in self
                .questions
                .iter_mut()
                .flat_map(|asked| &mut asked.rankings)
            {
                ranking.refuse(span, 1);
            }
        }
    }

    /// The bytes of the lists the minutes are added to.
    pub(super) fn adding_bytes(&self) -> usize {
        self.questions
            .iter()
            .map(QuestionSpans::bytes)
            .fold(0, usize::strict_add)
    }

    /// Packs the answer as a read keeps it and charges `left` for it.
    pub(super) fn finish(
        &mut self,
        asked: Asked<'_>,
        left: &SharedBudget,
    ) -> Result<(), ReadError> {
        for (question, mut spans) in asked.unsaved().zip(std::mem::take(&mut self.questions)) {
            let (keys, places) = spans.keys_kept(question);
            let together = question
                .ranks_biggest()
                .then(|| keys.binary_search(&others()).ok())
                .flatten();
            for (ranking, spans) in Question::rankings(question).zip(spans.rankings) {
                for (span, refused) in spans.refused {
                    let evidence = Evidence {
                        refused,
                        ..Evidence::default()
                    };
                    let losses = Losses {
                        anyone: evidence,
                        ..Losses::default()
                    };
                    self.keep(FileOwners::loss(ranking, span, None, &losses), left)?;
                }
                if spans.totals.is_empty() {
                    continue;
                }
                let summaries = (spans.summaries.into_iter())
                    .map(|((owner, span), mut summary)| {
                        let place = places[usize_from_u32(owner)];
                        if together == Some(usize_from_u32(place)) {
                            // Theirs overlaps, so the sum of it can pass what the span holds.
                            summary.withheld = 0;
                        }
                        (place, span, summary)
                    })
                    .collect();
                let owners = FileOwners::spans(ranking, keys.clone(), spans.totals, summaries)?;
                let packed = owners.packed(None, self.named())?;
                self.keep(packed.unwrap_or(owners), left)?;
            }
        }
        Ok(())
    }

    /// The last owners kept, whose names the next share.
    fn named(&self) -> Option<&FileOwners> {
        self.kept
            .iter()
            .rfind(|owners| owners.has_shared_keys())
            .map(Arc::as_ref)
    }

    fn keep(&mut self, owners: FileOwners, left: &SharedBudget) -> Result<(), ReadError> {
        let bytes = owners.kept_after(self.named());
        left.charge(bytes.strict_add(size_of::<Arc<FileOwners>>()))?;
        self.kept.push(Arc::new(owners));
        Ok(())
    }
}

impl QuestionSpans {
    fn new(question: &Question) -> Self {
        Self {
            owners: BTreeMap::new(),
            owners_text_bytes: 0,
            rankings: vec![RankingSpans::default(); question.measures().len()],
        }
    }

    /// The number of the owner each of the keys a minute's `rows` give up counts for.
    fn minute_owners(&mut self, question: &Question, rows: &mut QuestionRows) -> Vec<u32> {
        let keys = std::mem::take(&mut rows.keys);
        let mut apart = vec![true; keys.len()];
        if question.ranks_biggest() {
            let rankings = rows.rankings.iter().flatten();
            let rankings =
                rankings.map(|rows| rows.iter().map(|(owner, _, read)| (*owner, read.sum)));
            apart = biggest(keys.len(), rankings);
        }
        (keys.into_iter().zip(apart))
            .map(|(key, apart)| self.owner(if apart { key } else { others() }))
            .collect()
    }

    /// The keys the file keeps, sorted, as every list of owners keeps them, and the place among
    /// them of the one each owner's number counts for.
    fn keys_kept(&mut self, question: &Question) -> (Vec<(KeyKind, Vec<u8>)>, Vec<u32>) {
        let mut apart = vec![true; self.owners.len()];
        if question.ranks_biggest() {
            let rankings = self.rankings.iter().map(|spans| {
                let summaries = spans.summaries.iter();
                summaries.map(|(&(owner, _), read)| (owner, read.sum))
            });
            apart = biggest(self.owners.len(), rankings);
        }
        let others = apart.contains(&false).then(|| {
            let others = usize_from_u32(self.owner(others()));
            apart.resize(self.owners.len(), true);
            apart[others] = true;
            others
        });

        let mut places = vec![0; self.owners.len()];
        let mut keys = Vec::with_capacity(self.owners.len());
        for (key, owner) in std::mem::take(&mut self.owners) {
            let owner = usize_from_u32(owner);
            if apart[owner] {
                places[owner] = u32_from_usize(keys.len());
                keys.push(key);
            }
        }
        if let Some(others) = others {
            let others = places[others];
            for (place, _) in places.iter_mut().zip(apart).filter(|(_, apart)| !apart) {
                *place = others;
            }
        }
        (keys, places)
    }

    /// The number of the owner `key`.
    fn owner(&mut self, key: (KeyKind, Vec<u8>)) -> u32 {
        let next = u32_from_usize(self.owners.len());
        let bytes = key.1.len();
        let owner = *self.owners.entry(key).or_insert(next);
        if owner == next {
            self.owners_text_bytes = self.owners_text_bytes.strict_add(bytes);
        }
        owner
    }

    fn bytes(&self) -> usize {
        let owners = size_of::<((KeyKind, Vec<u8>), u32)>().strict_mul(self.owners.len());
        let summaries: usize = (self.rankings.iter())
            .map(|ranking| ranking.summaries.len())
            .sum();
        size_of::<((u32, u64), AppSummary)>()
            .strict_mul(summaries)
            .strict_add(owners)
            .strict_add(self.owners_text_bytes)
    }
}

impl RankingSpans {
    fn refuse(&mut self, span: u64, ticks: u64) {
        let refused = self.refused.entry(span).or_default();
        *refused = refused.strict_add(ticks);
    }
}
