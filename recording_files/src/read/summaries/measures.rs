//! The owners of an hour or a day file, each measure of them decoded apart from the others. The
//! measures share no column, so a read of few files takes them on the threads it has no file for: a
//! busy Mac's hour of ten-second rows takes some ten milliseconds a measure, and a page asks for
//! several.
use std::fs::File;
use std::sync::Arc;

use super::{Decoding, Spans, sources_hold};
use crate::ReadError;
use crate::level::Level;
use crate::period::{PeriodFile, Source};
use crate::read::apps::{
    FileOwners, Origin, Programs, read_apps_spans_period, read_programs_spans_period,
};
use crate::read::question::{Owners, Question, Ranking};
use crate::read::threads::decoded_on_threads;

/// A measure of the owners a question asks and, where those are programs, the file's.
type Measured<'a> = (Ranking<'a>, Owners<'a>, Option<&'a Programs>);

/// Takes the owners `spans` asks of the hour or day file `reader` last read, `file`, whose readings
/// `origin` names and whose ticks are those of `sources`, from its spans of `level` into those of
/// `spans`, and charges their rows as each measure's are packed.
pub(super) fn period_owners_take(
    reader: &mut PeriodFile,
    (file, origin, sources): (&File, &Origin, &[Source]),
    level: Level,
    (spans, decoding): (&mut Spans, Decoding<'_>),
) -> Result<(), ReadError> {
    let asked = spans.asked();
    let mut programs = Vec::new();
    for (question, asked) in asked.saved() {
        programs.push(match asked {
            Owners::Programs => Some(Programs::of_period(reader, file, question)?),
            Owners::Apps | Owners::App(_) | Owners::GroupsOf(_) => None,
        });
    }
    let measures: Vec<Measured<'_>> = (asked.saved().zip(&programs))
        .flat_map(|((question, asked), programs)| {
            Question::rankings(question).map(move |ranking| (ranking, asked, programs.as_ref()))
        })
        .collect();

    let named = |name| (origin.name_of(name)).is_some_and(|name| sources_hold(sources, name));
    let decode = |reader: &mut PeriodFile, index: usize| -> Result<FileOwners, ReadError> {
        let (ranking, asked, programs) = measures[index];
        let owners = if let Some(programs) = programs {
            let levels = (level, spans.level);
            read_programs_spans_period(reader, file, levels, (ranking, programs), named)?
        } else {
            let drawn = (level, spans.level, &spans.apps_kept);
            read_apps_spans_period(reader, file, drawn, (ranking, asked), named)?
        };
        let owners = owners.named(origin);
        decoding.rows.charge(owners.rows_bytes())?;
        Ok(owners)
    };
    let mut helpers = Vec::new();
    for _helper in 1..measures.len().min(decoding.threads) {
        helpers.push(PeriodFile::read(file, reader.period())?);
    }
    let decoded = decoded_on_threads(
        (reader, &mut helpers),
        measures.len(),
        &|| decoding.rows.check(),
        &decode,
    )?;

    let mut read = Vec::<Arc<FileOwners>>::with_capacity(decoded.len());
    for owners in decoded {
        let mut owners = owners?;
        owners.share_keys(read.last().map(Arc::as_ref));
        read.push(Arc::new(owners));
    }
    spans.owners.extend(read);
    Ok(())
}
