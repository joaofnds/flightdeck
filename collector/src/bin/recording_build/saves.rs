//! Cut both sources before the first tick of the next minute. Each writer
//! acknowledges independently and already splits a delayed batch by minute.
//! The second source starts a tick after its cut, so no second pays for both.

use collector::descriptors::{Gap, PendingScans, SaveError, Source};
use recording_files::retention::ClockReading;
use recording_files::second::Tick;
use std::io;

const SECOND_NS: u64 = 1_000_000_000;
const MINUTE_NS: u64 = 60 * SECOND_NS;

pub(super) struct Saves<const N: usize> {
    streams: [Stream; N],
    minute: Batch,
    flush_ticks: usize,
    incomplete: bool,
}

impl<const N: usize> Saves<N> {
    pub(super) fn new(sources: [Source; N], flush_ticks: usize) -> Self {
        assert!((1..=60).contains(&flush_ticks));
        // Where every tick ends a batch, no tick is free of a save, and a source that waited for
        // one would publish only every second batch.
        let free = flush_ticks > 1;
        Self {
            streams: std::array::from_fn(|index| Stream::new(sources[index], free && index > 0)),
            minute: Batch::default(),
            flush_ticks,
            incomplete: false,
        }
    }

    pub(super) fn before(&mut self, scans: &mut PendingScans<N>, now: &ClockReading, tick: &Tick) {
        let boundary = self.minute.before(tick, self.flush_ticks);
        for stream in &mut self.streams {
            let source = stream.source;
            let turn = match stream.request(boundary, || scans.poll_save(source)) {
                Ok(Turn::Cut | Turn::Start) if !scans.confirmed().pending(source) => {
                    stream.saving = Saving::No;
                    Ok(())
                }
                Ok(Turn::Cut) => scans.cut_save(source),
                Ok(Turn::Start) => scans.start_save(now, source),
                Ok(Turn::Wait) => Ok(()),
                Err(_) => {
                    self.incomplete = true;
                    Ok(())
                }
            };
            if let Err(error) = turn {
                self.incomplete |= stream.acknowledge(Err(error)).is_err();
            }
        }
    }

    // Both workers must stop, even if a pending write or the final partial
    // minute fails. Only shutdown can wait for an outstanding save.
    pub(super) fn finish(self, scans: PendingScans<N>, now: &ClockReading) -> io::Result<()> {
        let mut trial = scans.finish();
        let mut incomplete = self.incomplete;
        for mut stream in self.streams {
            let saved = match stream.saving {
                Saving::No => Ok(()),
                Saving::Cut => trial.save(now, stream.source),
                Saving::Started => trial.finish_save(stream.source),
            };
            incomplete |= stream.acknowledge(saved).is_err();
            if stream.enabled && trial.pending(stream.source) {
                incomplete |= stream.acknowledge(trial.save(now, stream.source)).is_err();
            }
        }
        trial
            .stop(now)
            .map_err(|error| io::Error::other(format!("descriptor stop: {error:?}")))?;
        if incomplete {
            return Err(io::Error::other("descriptor recording incomplete"));
        }
        Ok(())
    }
}

struct Stream {
    source: Source,
    /// Whether it starts a tick after its cut.
    follows: bool,
    enabled: bool,
    saving: Saving,
    due: bool,
}

/// How far a stream's save is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Saving {
    No,
    Cut,
    Started,
}

/// What a stream does before a tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    Wait,
    Cut,
    Start,
}

impl Stream {
    fn new(source: Source, follows: bool) -> Self {
        Self {
            source,
            follows,
            enabled: true,
            saving: Saving::No,
            due: false,
        }
    }

    // One deferred request covers every tick since the outstanding cut.
    // Poll even between boundaries so a late reply releases it immediately.
    fn request(
        &mut self,
        boundary: bool,
        poll: impl FnOnce() -> Result<bool, SaveError>,
    ) -> io::Result<Turn> {
        self.due |= boundary;
        match self.saving {
            Saving::No => {}
            Saving::Cut => {
                self.saving = Saving::Started;
                return Ok(Turn::Start);
            }
            Saving::Started => match poll() {
                Ok(false) => return Ok(Turn::Wait),
                reply => self.acknowledge(reply.map(|_| ()))?,
            },
        }
        if !self.enabled || !self.due {
            return Ok(Turn::Wait);
        }

        self.due = false;
        if self.follows {
            self.saving = Saving::Cut;
            Ok(Turn::Cut)
        } else {
            self.saving = Saving::Started;
            Ok(Turn::Start)
        }
    }

    fn acknowledge(&mut self, result: Result<(), SaveError>) -> io::Result<()> {
        self.saving = Saving::No;
        let Err(error) = result else { return Ok(()) };
        if is_ordinary(&error) {
            return Ok(());
        }

        eprintln!(
            "recording_build: {:?} descriptor save: {error:?}",
            self.source
        );
        if error == SaveError::Gap(Gap::Off) {
            self.enabled = false;
            return Ok(());
        }
        Err(io::Error::other("descriptor recording incomplete"))
    }
}

/// No offers, or a refusal among otherwise saved observations. Some process refuses to be read in
/// almost every minute, so reporting it would push everything else out of the log.
fn is_ordinary(error: &SaveError) -> bool {
    matches!(error, SaveError::Gap(Gap::Missed | Gap::Failed(_)))
}

#[derive(Default)]
struct Batch {
    wall_minute: u64,
    first_ns: u64,
    ticks: usize,
}

impl Batch {
    fn before(&mut self, tick: &Tick, flush_ticks: usize) -> bool {
        // Floor the wall time to a minute number even if the clock stepped back.
        let wall_minute = tick.wall_ns / MINUTE_NS;
        let boundary = self.ticks > 0
            && (self.ticks == flush_ticks
                || wall_minute != self.wall_minute
                || tick.continuous_ns.saturating_sub(self.first_ns) >= MINUTE_NS);
        if self.ticks == 0 || boundary {
            self.wall_minute = wall_minute;
            self.first_ns = tick.continuous_ns;
            self.ticks = 0;
        }
        self.ticks += 1;
        boundary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick(wall: u64, continuous: u64) -> Tick {
        Tick {
            tick: continuous,
            wall_ns: wall * SECOND_NS,
            continuous_ns: continuous * SECOND_NS,
            awake_ns: continuous * SECOND_NS,
            elapsed_ns: None,
            sources: 0,
        }
    }

    #[test]
    fn a_tick_before_the_first_eligible_process_never_submits_an_empty_save() {
        // A permission change may start the scanner after the appender sampled
        // its candidates. The next cut must not report a missing observation.
        use collector::clock::Timebase;
        use collector::recording::retention_reading;
        use recording_files::lifecycle::{AppendPosition, sensitive::descriptors::Store};
        use std::os::unix::fs::DirBuilderExt;
        let parent = scratch::directory().join("no-offers");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&parent)
            .unwrap();
        let now = retention_reading(Timebase::read().unwrap()).unwrap();
        let store = Store::allow_minutes(&parent, Source::Files, &now).unwrap();
        let position = AppendPosition {
            run: [3; 16],
            boot: now.boot,
            tick: 0,
            part: None,
        };
        let mut scans = PendingScans::eligible([store], position, 1).unwrap();
        let mut saves = Saves::new([Source::Files], 1);
        saves.before(&mut scans, &now, &tick(5, 5));
        saves.before(&mut scans, &now, &tick(6, 6));
        assert_eq!(saves.streams[0].saving, Saving::No);
        saves.finish(scans, &now).unwrap();
    }

    #[test]
    fn the_first_sample_after_a_minute_closes_the_previous_batch() {
        // Cross a wall boundary, set the clock back and hold it within that minute.
        // Elapsed time must close the last batch even while the wall clock lags.
        let mut minute = Batch::default();
        assert!(!minute.before(&tick(58, 1), 60));
        assert!(!minute.before(&tick(59, 2), 60));
        assert!(minute.before(&tick(60, 3), 60));
        assert!(minute.before(&tick(59, 4), 60));
        assert!(!minute.before(&tick(59, 63), 60));
        assert!(minute.before(&tick(59, 64), 60));
    }

    #[test]
    fn a_short_interval_counts_the_first_sample_after_every_cut() {
        // Start near the wall boundary and force the next save after two samples.
        let mut minute = Batch::default();
        let cuts = [59, 60, 61, 62, 63, 64].map(|second| minute.before(&tick(second, second), 2));
        assert_eq!(cuts, [false, true, false, true, false, true]);
    }

    #[test]
    fn a_late_reply_releases_one_deferred_save_without_delaying_the_other_source() {
        // Let two boundaries pass while only files are busy. The first free
        // turn must request the entire deferred prefix, even between boundaries.
        let mut files = Stream::new(Source::Files, false);
        let mut network = Stream::new(Source::Network, false);
        for stream in [&mut files, &mut network] {
            assert_eq!(
                stream.request(true, || unreachable!()).unwrap(),
                Turn::Start
            );
        }
        for _ in 0..2 {
            assert_eq!(files.request(true, || Ok(false)).unwrap(), Turn::Wait);
            assert_eq!(network.request(true, || Ok(true)).unwrap(), Turn::Start);
        }

        assert_eq!(files.request(false, || Ok(true)).unwrap(), Turn::Start);
        assert_eq!(files.request(false, || Ok(true)).unwrap(), Turn::Wait);
    }

    #[test]
    fn the_second_source_starts_a_tick_after_its_cut() {
        use Turn::{Cut, Start, Wait};
        // Goal: no second pays for both saves, and a boundary that passes meanwhile still gets
        // its own. Method: cut a following source, cross another boundary at its start, and
        // reply to both saves.
        let mut network = Stream::new(Source::Network, true);

        let turns = [
            network.request(true, || unreachable!()).unwrap(),
            network.request(true, || unreachable!()).unwrap(),
            network.request(false, || Ok(false)).unwrap(),
            network.request(false, || Ok(true)).unwrap(),
            network.request(false, || unreachable!()).unwrap(),
            network.request(false, || Ok(true)).unwrap(),
        ];

        assert_eq!(turns, [Cut, Start, Wait, Cut, Start, Wait]);
    }

    #[test]
    fn a_boundary_cuts_both_sources_and_starts_only_the_first() {
        // Goal: no tick pays for the start of both saves. Method: end a batch of two ticks.
        let sources = [Source::Files, Source::Network];

        let turns = Saves::new(sources, 2)
            .streams
            .map(|mut stream| stream.request(true, || unreachable!()).unwrap());

        assert_eq!(turns, [Turn::Start, Turn::Cut]);
    }

    #[test]
    fn a_save_at_every_tick_starts_both_sources_at_once() {
        // Goal: a short trial publishes a batch of each source for every tick. Method: end a batch
        // at two ticks in a row, with every save answered by the next.
        let sources = [Source::Files, Source::Network];

        let turns = Saves::new(sources, 1)
            .streams
            .map(|mut stream| [(); 2].map(|()| stream.request(true, || Ok(true)).unwrap()));

        assert_eq!(turns, [[Turn::Start; 2]; 2]);
    }

    #[test]
    fn empty_offers_and_refusals_leave_the_next_save_enabled() {
        // A missing process can return. Its empty save cannot disable the grant.
        for gap in [
            Gap::Missed,
            Gap::Failed(collector::descriptors::Failure::Gone),
        ] {
            let mut stream = Stream::new(Source::Files, false);
            assert_eq!(
                stream.request(true, || unreachable!()).unwrap(),
                Turn::Start
            );
            assert_eq!(
                stream.request(true, || Err(SaveError::Gap(gap))).unwrap(),
                Turn::Start
            );
        }
    }

    #[test]
    fn a_refused_process_is_ordinary_and_a_lost_save_is_not() {
        // Goal: the log keeps what stopped a save, and not a line for every minute in which a
        // process refused to be read.
        // Method: ask of one error of each kind a save ends with.
        use collector::descriptors::Failure;
        use recording_files::lifecycle::sensitive::Error;

        let refused = [Gap::Missed, Gap::Failed(Failure::Denied)].map(SaveError::Gap);
        let stopped = [Gap::Off, Gap::Full, Gap::Expired].map(SaveError::Gap);

        assert_eq!(refused.each_ref().map(is_ordinary), [true; 2]);
        assert_eq!(stopped.each_ref().map(is_ordinary), [false; 3]);
        assert!(!is_ordinary(&SaveError::Storage(Error::Storage)));
    }

    #[test]
    fn a_revocation_stops_its_source_and_a_full_source_can_retry() {
        // Deliver revocation and overflow as the replies to two outstanding saves.
        let mut files = Stream::new(Source::Files, false);
        let mut network = Stream::new(Source::Network, false);
        assert_eq!(files.request(true, || unreachable!()).unwrap(), Turn::Start);
        assert_eq!(
            network.request(true, || unreachable!()).unwrap(),
            Turn::Start
        );

        assert_eq!(
            files
                .request(true, || Err(SaveError::Gap(Gap::Off)))
                .unwrap(),
            Turn::Wait
        );
        assert_eq!(files.request(true, || unreachable!()).unwrap(), Turn::Wait);
        assert!(
            network
                .request(false, || Err(SaveError::Gap(Gap::Full)))
                .is_err()
        );
        assert_eq!(
            network.request(true, || unreachable!()).unwrap(),
            Turn::Start
        );
        assert_eq!(files.request(true, || unreachable!()).unwrap(), Turn::Wait);
    }
}
