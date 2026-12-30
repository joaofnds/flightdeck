//! A read of everything an hour or day file holds, which its builder makes of the file it wrote.
//! Once an hour's minutes are a day old the hour file can be all that is left of them
//! (docs/recording-format.md, Retention), so a file no reader could take must fail its build,
//! while its minutes are still there to build it from.
use super::{LineCode, MEASURES, OWNER_GROUPS, PeriodFile, Source, ids};
use crate::ReadError;
use crate::build_process::{Pace, pace_keep};
use crate::lines::counts;
use crate::read_at::ReadAt;

impl PeriodFile {
    /// Decodes every table and every column of summaries of `source`, whose header this holds,
    /// and refuses the file where one fails a check a reader makes. It rests as `pace` asks.
    pub fn read_back(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        pace: Option<&Pace>,
    ) -> Result<(), ReadError> {
        // A file made without some of its minutes names none, and no minute goes on its word.
        let (named, _) = self.column(source, ids::SOURCES)?;
        if named.value_count > 0 {
            let mut sources: Vec<Source> = Vec::with_capacity(self.period().ranges_max());
            self.sources(source, &mut sources)?;
        }
        self.runs_each(source, |_| {})?;
        self.apps_each(source, |_, _| {})?;
        self.groups_each(source, |_, _| {})?;
        self.ticks_each(source, |_| {})?;
        self.oldest_stamp(source)?;
        let spans = self.period().spans(self.period().levels()[1]);
        let counts = self.column(source, ids::LINE_COUNTS)?;
        counts::each(counts, spans, |_, _, _| Ok(()))?;
        for level in self.period().levels() {
            let lines: Vec<LineCode> = self.line_codes(*level).collect();
            for line in lines {
                pace_keep(pace)?;
                self.summaries_each(source, *level, line, |_, _, _| {})?;
            }
            for groups in OWNER_GROUPS {
                let rows = 0..self.owners_kept(groups);
                for measure in 0..MEASURES.len() {
                    pace_keep(pace)?;
                    let measure = (measure, groups);
                    self.owner_summaries_rows(source, *level, measure, rows.clone(), |_, _, _| {})?;
                }
            }
        }
        Ok(())
    }
}
