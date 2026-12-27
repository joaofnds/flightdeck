//! Goes on with the points of a range from what the recorder told the app of each second as it
//! wrote it, so a graph drawn all day reads its files once. Lines and layers draw the same of them
//! as of a read of the files. What a file also holds, such as how many processes an App had and
//! which of them macOS refused, is not told.
use std::sync::Arc;

use super::apps::FileOwners;
use super::{Evidence, Place, Points, Question, SECOND_NS};
use crate::ReadError;
use crate::apps::KeyKind;
use crate::convert::u64_from_usize;
use crate::level::Level;
use crate::lines::Sample;
use crate::open_file::OpenTables;
use crate::second::Tick;

/// A second as the recorder told it.
#[derive(Clone, Debug, PartialEq)]
pub struct ToldSecond {
    pub wall_second: u64,
    pub tick: u64,
    /// The continuous nanoseconds since the tick before it.
    pub elapsed_ns: u64,
    /// The value of each line the points read, in their order, none where the second holds none.
    pub values: Vec<Option<f64>>,
    /// What each owner did, in the order the owners are given in.
    pub owners: Vec<i64>,
}

impl Points {
    /// Takes in `told`, the seconds right after the newest held, and lets go of those before wall
    /// second `first`, as `read_seconds_onward` would from the files. `owners` are all who did
    /// anything in them of what the points rank.
    ///
    /// # Panics
    ///
    /// Where nothing goes on from these points, where `told` are none, are not the seconds after
    /// them or lack a value of a line or an owner, where `owners` are not sorted, each once, and
    /// where the points rank owners by more than one measure.
    pub fn take_told(
        &mut self,
        first: u64,
        owners: &[(KeyKind, Vec<u8>)],
        told: &[ToldSecond],
    ) -> Result<(), ReadError> {
        assert!(!told.is_empty());
        assert!(self.goes_on_from().is_some());
        assert!(self.states.is_none());
        assert!(self.temperatures.is_none());
        let Some(newest) = self.places.last().copied() else {
            unreachable!("a second goes on from another");
        };
        let held = newest.name();
        for (after, second) in (1..).zip(told) {
            assert_eq!(second.wall_second, held.wall_second.strict_add(after));
            assert_eq!(second.tick, held.tick.strict_add(after));
        }

        let next = held.wall_second.strict_add(1);
        let end = next.strict_add(u64_from_usize(told.len()));
        let mut later = self.onward(next..end);
        later.clear(Level::Second, &(next..end));
        later.owners = later.told_owners(&newest, owners, told)?;
        for second in told {
            later.take_told_lines(&newest, second);
        }
        self.slide(later, first.max(self.seconds.start)..end);
        Ok(())
    }

    /// What `owners` did in `told`, which the run of `newest` read after it, by the wall minute.
    fn told_owners(
        &self,
        newest: &Place,
        owners: &[(KeyKind, Vec<u8>)],
        told: &[ToldSecond],
    ) -> Result<Vec<Arc<FileOwners>>, ReadError> {
        assert!(owners.is_sorted_by(|one, next| one < next));
        let mut rankings = self.questions.iter().flat_map(Question::rankings);
        let Some(ranking) = rankings.next() else {
            return Ok(Vec::new());
        };
        assert!(rankings.next().is_none());
        let minutes = told.chunk_by(|one, next| one.wall_second / 60 == next.wall_second / 60);
        let files = minutes.map(|minute| {
            let sums = (0_u32..).zip(minute).flat_map(|(tick, second)| {
                assert_eq!(second.owners.len(), owners.len());
                let owners = (0_u32..).zip(&second.owners);
                owners.map(move |(owner, sum)| (owner, tick, *sum))
            });
            let tables = tables(newest, minute);
            FileOwners::told(ranking, owners.to_vec(), &tables, sums).map(Arc::new)
        });
        files.collect()
    }

    /// Takes in what `second`, which the run of `newest` read after it, read of each line.
    fn take_told_lines(&mut self, newest: &Place, second: &ToldSecond) {
        assert_eq!(second.values.len(), self.lines.len());
        self.places.push(Place {
            wall_ns: second.wall_second.strict_mul(SECOND_NS),
            tick: second.tick,
            ..*newest
        });
        self.disk_scans.push(None);
        for value in &second.values {
            self.values.push(value.map(Sample::Value));
            self.evidence.push(Evidence {
                measured: u64::from(value.is_some()),
                missing: u64::from(value.is_none()),
                ..Evidence::default()
            });
        }
    }
}

/// The ticks of `minute`, seconds of one wall minute that the run of `newest` read, as an open file
/// names them.
fn tables(newest: &Place, minute: &[ToldSecond]) -> OpenTables {
    let ticks = minute.iter().map(|second| Tick {
        tick: second.tick,
        wall_ns: second.wall_second.strict_mul(SECOND_NS),
        continuous_ns: 0,
        awake_ns: 0,
        elapsed_ns: Some(second.elapsed_ns),
        sources: 0,
    });
    let mut tables = OpenTables::new();
    (tables.run, tables.part) = (newest.run, newest.part);
    // Floors to the minute all of them lie in.
    tables.wall_minute = minute.first().map_or(0, |second| second.wall_second / 60);
    tables.ticks = ticks.collect();
    tables
}
