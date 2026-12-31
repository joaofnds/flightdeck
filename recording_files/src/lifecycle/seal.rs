//! The seal thread's part (docs/recording-format.md, Sealing, Recovery, Which hours get a file,
//! Which days get a file and Retention): once a minute it seals at most 61 open files the
//! appender has left, oldest first, or at a stop only the run's last, has the builder write the
//! pending hour and day files one at a time, over as many passes as each takes, deletes what the
//! retention period no longer keeps, and saves the clock. A start first recovers what a crash or
//! a quit left.
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::Arc;

use super::{
    Build, BuildRequest, Crash, DAY_DIRECTORIES_MAX, DAY_ENTRIES_MAX, DELETIONS_PER_PASS_MAX,
    OPEN_ENTRIES_MAX, PENDING_DAYS_MAX, PENDING_HOURS_MAX, Recording, Run, SEALS_PER_PASS_MAX,
    Shared, Step, Steps, TRIES_MAX, child,
};
use crate::convert::{u64_from_usize, usize_from_u64};
use crate::directory::{Directory, ENOTEMPTY, Listed, Listing, Synced, file_sync};
use crate::minute::MinuteEncoder;
use crate::names::{
    FileName, Name, date_name, day_of_date, minute_name, minute_temp_name, name_parse, period_name,
    period_temp_name, temporary_parse,
};
use crate::open_file::{OpenFileReader, OpenTables};
use crate::period::{HourSources, LeftOut, Period, PeriodName};
use crate::retention::{
    Clock, ClockReading, NANOSECONDS_PER_SECOND, RetentionPeriod, STAMP_MAX, stamp_of,
};

mod damage;
mod event_expiry;
mod expiry;
mod join;
mod letting_go;
#[cfg(test)]
mod letting_go_tests;
mod pending;
#[cfg(test)]
mod pending_tests;
mod rests;
mod retry;
mod space;
mod verify;

use crate::build_process::Pace;
use crate::open_file::DecodedFile;
use pending::Pending;
use rests::Rests;
use verify::{Expected, MinuteCopy, Output, Verification};

#[derive(Clone, Copy)]
enum Input<'file> {
    Open(&'file File),
    Joined(&'file DecodedFile),
}

enum Recovery {
    Ready(u64),
    Replace,
    Join(Box<DecodedFile>),
}

impl Recovery {
    fn ready(tables: &OpenTables) -> io::Result<Self> {
        let last = tables.ticks.last().ok_or(io::ErrorKind::InvalidData)?;
        Ok(Self::Ready(last.tick))
    }
}

const MINUTES_PER_DAY: u64 = 1_440;
const SECONDS_PER_HOUR: u64 = 3_600;
const HOURS_PER_DAY: u64 = 24;
/// The most notices a sealer keeps until its caller reads them.
const NOTICES_MAX: usize = 64;
/// What a pass met that its caller reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// A seal of the open file of `part` of this run, or of another run's at a start, failed,
    /// and is tried again at the next two passes.
    SealFailed {
        part: u32,
        error: io::ErrorKind,
    },
    /// Age of the oldest closed part, using the first failure where its time is unknown.
    SealBacklog {
        count: usize,
        oldest_seconds: u64,
    },
    /// The initial attempts failed. Later passes retry with backoff.
    SealDropped {
        part: u32,
    },
    /// An open file's header names another file than its name does, so it is left alone.
    OpenFileMisnamed,
    IsolatedFiles {
        count: usize,
    },
    /// The open file failed a check. No count can be inferred past the last whole tick.
    DamageExtentUnknown {
        run: [u8; 16],
        part: u32,
        last_whole_tick: Option<u64>,
    },
    /// A matching name held a different minute, so the open file supplied a replacement.
    MinuteRebuilt {
        run: [u8; 16],
        part: u32,
    },
    BuildFailed {
        period: Period,
        start: u64,
        error: io::ErrorKind,
    },
    /// A build failed three times, so its period is read from the files it would have read.
    BuildDropped {
        period: Period,
        start: u64,
    },
    /// A build left out what its file records, so a page says so.
    BuildLeftOut {
        period: Period,
        start: u64,
        left_out: LeftOut,
    },
    /// The retention period did not read, so the pass deleted nothing.
    PeriodUnread(io::ErrorKind),
    /// Cleanup reached the deletion limit. A later pass checks for more work.
    DeletionLimit,
    /// A directory took `fsync` where it refused `F_FULLFSYNC`.
    PlainSync,
    /// A listing passed its bound, and the pass worked on the entries it read.
    ListingPastBound,
    /// A start found names in the recording that the process does not write, such as
    /// Finder's `.DS_Store` or a name that is not UTF-8, and left them alone.
    ForeignNames(usize),
    /// A step of a pass other than a seal or a build failed, and the pass went on without it.
    Failed {
        step: PassStep,
        error: io::ErrorKind,
    },
    /// More notices came than a sealer keeps until they are read.
    NoticesDropped,
}

/// A step of a pass that a `Notice::Failed` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassStep {
    /// macOS refused spare pages. The next pass offers them again.
    ReturnMemory,
    /// An hour file did not read back whole, so the hour is written again from its minutes.
    HourRead,
    /// A read to date the oldest waiting part failed. The pass tries once more.
    BacklogRead,
    /// The retention clock did not read. Recovery must establish the age from the recording.
    ClockRead,
    /// The retention clock was not saved, so the next read advances the older one.
    ClockWrite,
    /// A directory did not list, so the pass worked without its names.
    Listing,
    /// A day's directory did not open, so the pass went on without it.
    DayOpen,
    /// A file was not deleted, so a later pass deletes it.
    Delete,
    /// An emptied day's directory was not deleted.
    DayDelete,
    /// The reserve was not made again, so a later pass makes it.
    Reserve,
}

struct ListedEntries<Entry> {
    entries: Vec<Entry>,
    complete: bool,
}

impl<Entry> ListedEntries<Entry> {
    fn new(bound: usize) -> Self {
        Self {
            entries: Vec::with_capacity(bound),
            complete: false,
        }
    }

    fn finish(&mut self, listed: &io::Result<Listed>) {
        self.complete = listed.as_ref().is_ok_and(|listing| !listing.past_bound);
    }
}

/// An open file in `open/`.
#[derive(Clone, Copy)]
struct OpenListed {
    name: Name,
    run: [u8; 16],
    part: u32,
    minute_of_day: u64,
}

/// Until recovery retires the open part, a replacement's stamp cannot set the clock or
/// authorize deletion. It may be the only copy of readings missing from the open file.
fn retention_stamp(name: &FileName, opens: &[OpenListed]) -> Option<u64> {
    match *name {
        FileName::Minute {
            run, part, stamp, ..
        } => opens
            .binary_search_by_key(&(run, part), |open| (open.run, open.part))
            .is_err()
            .then_some(stamp),
        FileName::Hour { stamp, .. } | FileName::Day { stamp, .. } => Some(stamp),
        FileName::Open { .. } => None,
    }
}

/// The order a build takes its inputs in: by their places, then their runs and parts, then
/// their stamps, a minute file's oldest first and an hour file's newest first
/// (docs/recording-format.md, Building one), so the inputs past the bound are the same whatever
/// order the directory lists them in.
type InputKey = (u64, [u8; 16], u32, u64);

/// How a seal of an open file ended where nothing failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SealEnd {
    /// The minute file is in its day's directory and the open file is gone, or the open file
    /// held no whole second and is gone.
    Done,
    /// The open file is not one a run of the process wrote under its name, so it holds no
    /// minute a run failed to save, and is left alone, as a name the process does not write is.
    LeftAlone,
}

/// A step that did not finish: a failure of the system, or a test's crash, which ends the pass.
#[derive(Debug)]
pub enum Failure {
    Io(io::Error),
    Crash,
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<Crash> for Failure {
    fn from(_: Crash) -> Self {
        Self::Crash
    }
}

/// Physical cleanup in the last retention pass, independent of the logical cutoff.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cleanup {
    /// Expired files successfully unlinked.
    pub removed: u64,
    /// Known expired files left in place, a lower bound when incomplete.
    pub remaining: u64,
    /// Some candidates could not be assessed within this pass.
    pub incomplete: bool,
    /// A cleanup operation failed or had to be deferred for safety.
    pub failed: bool,
}

enum Removal {
    Removed,
    Absent,
    Kept,
}

impl Cleanup {
    fn full(&self) -> bool {
        self.removed == u64_from_usize(DELETIONS_PER_PASS_MAX)
    }

    fn deferred(&mut self) {
        self.failed = true;
        self.incomplete = true;
    }

    /// Keep a refused name in the count even when the notice buffer filled.
    fn unlink(
        &mut self,
        root: &Directory,
        shared: &Shared,
        directory: &Directory,
        name: &Name,
        notices: &mut Vec<Notice>,
    ) -> Removal {
        if !self.full() {
            match remove_noted(root, shared, directory, name, notices) {
                Removal::Removed => {
                    self.removed = self.removed.strict_add(1);
                    return Removal::Removed;
                }
                Removal::Absent => return Removal::Absent,
                Removal::Kept => self.failed = true,
            }
        }
        self.remaining = self.remaining.strict_add(1);
        Removal::Kept
    }
}

/// Seals a recording's open files and keeps its hour and day files and retention, through
/// buffers and lists taken at its start.
pub struct Sealer<Builder: Build> {
    root: Directory,
    day_sync_pending: bool,
    saved: usize,
    isolation_complete: bool,
    /// The boot and offset established by the saved clock or a verified minute.
    /// Keep both across a reboot so that a late part uses its boot's offset.
    origin: Option<(u128, i64)>,
    saved_inodes: Vec<crate::names::Isolated>,
    /// End of startup on the settled retention clock, absent while recovering.
    recovered_at: Option<u64>,
    open: Directory,
    path: PathBuf,
    run: [u8; 16],
    boot: u128,
    shared: Arc<Shared>,
    clock: Clock,
    builder: Builder,
    listing: Listing,
    reader: OpenFileReader,
    /// The header, tables and ticks of the open file under seal, which holds none of its rows.
    tables: OpenTables,
    encoder: MinuteEncoder,
    verification: Verification,
    rests: Rests,
    /// What the hour file read last was made from.
    sources: HourSources,
    /// The hours of the day retention listed last.
    hours_listed: [letting_go::HourListed; 24],
    /// The hours whose file cannot stand for their minutes.
    hours_kept: Vec<u64>,
    opens: ListedEntries<OpenListed>,
    /// A part closed since this listing may belong to a period about to be built.
    closed_at_listing: u32,
    /// The parts below it had closed as the last pass began, or as the builds before the first
    /// one did, so that pass seals them.
    closed_at_pass: u32,
    days: ListedEntries<u64>,
    inputs: Vec<Name>,
    /// The inputs a listing keeps, in their order, before they go into `inputs`.
    inputs_kept: Vec<(InputKey, Name)>,
    deletions: Vec<Name>,
    pending_hours: Pending,
    pending_days: Pending,
    /// The file the builder writes while passes go on. Its hour or day stays pending until the
    /// file is in place.
    building: Option<(Period, PeriodName)>,
    seal_tries: Vec<retry::Retry>,
    /// Newest checked tick from this attempt, even if publication then fails.
    attempt_stamp: Option<u64>,
    sealed_tick: u64,
    cleanup: Option<Cleanup>,
    backlog_age_seconds: Option<u64>,
    backlog_count_pending: usize,
    pass_number: u64,
    last_attempt: Option<([u8; 16], u32)>,
    notices: Vec<Notice>,
    /// The wall hour of the last pass or the start, so a pass in a later hour keeps that hour
    /// waiting for its file once it has ended.
    hour_last: u64,
    /// The names the process does not write that its listings met, which a start reports.
    foreign: usize,
    /// Whether a builder of another build refused a build, after which no build is tried, since
    /// none of this run can succeed.
    builder_of_another_build: bool,
    /// The seals deferred since the start, including those since repaired,
    /// counted apart from the notices, whose list has a bound, so the app always hears of one.
    seals_dropped: u64,
}

impl<Builder: Build> Sealer<Builder> {
    /// Recover and build the first summaries before returning. A caller with a separate
    /// seal thread can instead call [`Self::prepare`] and hand off [`Self::build_at_start`].
    pub fn start(
        recording: &Recording,
        run: Run,
        builder: Builder,
        now: &ClockReading,
        steps: Steps<'_>,
    ) -> Result<Self, Failure> {
        let mut sealer = Self::prepare(recording, run, builder, now, steps)?;
        sealer.build_at_start(now, steps)?;
        Ok(sealer)
    }

    /// Takes a recording after a start of the process at `now` in boot `boot`: deletes each
    /// temporary file in `open/`, seals or deletes each open file a crash or a quit left, keeps
    /// the newer of two hour or day files of one period, and finds the ended hours and days that
    /// have no file yet. The appender can now use the settled retention clock and reserve.
    pub fn prepare(
        recording: &Recording,
        run: Run,
        builder: Builder,
        now: &ClockReading,
        steps: Steps<'_>,
    ) -> Result<Self, Failure> {
        if recording.startup_sync() == Synced::Plain {
            return Err(io::Error::from(io::ErrorKind::Unsupported).into());
        }
        let mut sealer = Self::new(recording, run, builder, now)?;
        sealer.recover(now, steps)?;
        sealer.release_scratch();
        sealer.recovered_at = Some(sealer.clock.stamp());
        Ok(sealer)
    }

    /// Rests the seals of each pass at `pace` for the first three quarters of the pass's minute.
    /// Give one after [`Self::prepare`], so that a start waits for no rest.
    #[must_use]
    pub fn paced(mut self, pace: Pace) -> Self {
        self.rests = Rests::at(pace);
        self
    }

    /// Starts the first build of an ended hour, or of an ended day where no hour waits, so that a
    /// run's builds need not wait a minute for its first pass. Call once after [`Self::prepare`],
    /// before the first pass, with the clocks at handoff.
    pub fn build_at_start(&mut self, now: &ClockReading, steps: Steps<'_>) -> Result<(), Crash> {
        assert_eq!(self.pass_number, 0);
        if self.pending_hours.is_empty() && self.pending_days.is_empty() {
            return Ok(());
        }
        // A clock step can have brought the appender back into a pending hour. Take in
        // parts it already closed, as a regular pass does before building.
        if self.shared.closed_below() > 0 {
            self.opens_list();
            self.closed_at_pass = self.closed_at_listing;
        }
        self.build_pending(Period::Hour, now, steps)?;
        self.build_pending(Period::Day, now, steps)?;
        // Removing a failed build's temporary file on a full disk can spend the reserve.
        self.reserve_keep();
        Ok(())
    }

    fn new(
        recording: &Recording,
        run: Run,
        builder: Builder,
        now: &ClockReading,
    ) -> io::Result<Self> {
        let Run {
            identity: run,
            boot,
            shared,
        } = run;
        let root = recording.root().duplicate()?;
        let mut sealer = Self {
            run,
            open: recording.open_directory().duplicate()?,
            path: recording.path().to_path_buf(),
            boot,
            shared,
            clock: Clock::started_at(now),
            builder,
            listing: Listing::new(),
            reader: OpenFileReader::for_sealing()?,
            tables: OpenTables::for_sealing()?,
            encoder: MinuteEncoder::for_sealing()?,
            verification: Verification::new(),
            rests: Rests::default(),
            sources: HourSources::new(),
            hours_listed: [letting_go::HourListed::default(); 24],
            hours_kept: Vec::with_capacity(PENDING_HOURS_MAX),
            opens: ListedEntries::new(OPEN_ENTRIES_MAX),
            closed_at_listing: 0,
            closed_at_pass: 0,
            days: ListedEntries::new(DAY_DIRECTORIES_MAX),
            inputs: Vec::with_capacity(Period::Hour.inputs_max()),
            inputs_kept: Vec::with_capacity(Period::Hour.inputs_max()),
            deletions: Vec::with_capacity(DELETIONS_PER_PASS_MAX),
            pending_hours: Pending::new(PENDING_HOURS_MAX),
            pending_days: Pending::new(PENDING_DAYS_MAX),
            building: None,
            pass_number: 0,
            last_attempt: None,
            seal_tries: Vec::with_capacity(OPEN_ENTRIES_MAX),
            attempt_stamp: None,
            sealed_tick: 0,
            cleanup: None,
            backlog_age_seconds: None,
            backlog_count_pending: 0,
            notices: Vec::with_capacity(NOTICES_MAX),
            hour_last: wall_hour(now),
            foreign: 0,
            builder_of_another_build: false,
            seals_dropped: 0,
            root,
            day_sync_pending: false,
            saved: 0,
            isolation_complete: false,
            origin: None,
            saved_inodes: Vec::with_capacity(damage::SAVED_MAX),
            recovered_at: None,
        };
        sealer.temporaries_delete();
        sealer.opens_list();
        sealer.days_list();
        Ok(sealer)
    }

    fn resume_clock(&mut self, now: &ClockReading) -> io::Result<()> {
        let saved_stamp = match Clock::saved(&self.root) {
            Ok(Some(saved)) => {
                self.origin = Some((saved.boot(), saved.offset_ns()));
                self.clock = saved.advanced_to(now);
                if saved.boot() == self.boot {
                    return Ok(());
                }
                Some(saved.stamp())
            }
            Ok(None) => None,
            Err(error) => {
                self.notice(Notice::Failed {
                    step: PassStep::ClockRead,
                    error: error.kind(),
                });
                None
            }
        };
        // A failed listing cannot establish that the recording is new. Retry once
        // before reporting failure, leaving its clock and history untouched.
        let newest = self.newest_stamp(saved_stamp).or_else(|_| {
            self.opens_list();
            self.days_list();
            self.newest_stamp(saved_stamp)
        })?;
        self.clock = match newest {
            Some(stamp) if stamp > STAMP_MAX => return Err(io::ErrorKind::InvalidData.into()),
            Some(stamp) if saved_stamp.is_some() => self.clock.raised_to(stamp),
            Some(stamp) => Clock::lost(now, stamp),
            None if saved_stamp.is_some() => self.clock,
            None if self.opens.entries.is_empty() => Clock::started_at(now),
            None => Clock::since_boot(now),
        };
        Ok(())
    }

    /// The retention clock as the last pass left it.
    #[must_use]
    pub fn clock(&self) -> Clock {
        self.clock
    }

    /// Whether a builder of another build than the recording process refused a build, as when
    /// Flightdeck is replaced while the process runs. Its hour or day stays pending, with none of
    /// its tries spent, for the next start, so the run ends rather than go on with no builds.
    #[must_use]
    pub fn builder_of_another_build(&self) -> bool {
        self.builder_of_another_build
    }

    /// Highest tick sealed in this run, zero before the first seal. Older parts
    /// may still await a retry.
    #[must_use]
    pub fn sealed_tick(&self) -> u64 {
        self.sealed_tick
    }

    /// The last completed retention pass, absent until the first one finishes.
    #[must_use]
    pub fn cleanup(&self) -> Option<Cleanup> {
        self.cleanup
    }

    /// Age of the oldest part awaiting a seal at the end of the last pass,
    /// or none when the backlog is empty.
    #[must_use]
    pub fn backlog_age_seconds(&self) -> Option<u64> {
        self.backlog_age_seconds
    }

    /// The seals deferred since the start, including those since repaired.
    #[must_use]
    pub fn seals_dropped(&self) -> u64 {
        self.seals_dropped
    }

    /// Hands `report` each notice since the last call.
    pub fn notices(&mut self, mut report: impl FnMut(Notice)) {
        for notice in self.notices.drain(..) {
            report(notice);
        }
        let count = std::mem::take(&mut self.backlog_count_pending);
        if count > 0 {
            let Some(oldest_seconds) = self.backlog_age_seconds else {
                unreachable!("every backlog has an age");
            };
            report(Notice::SealBacklog {
                count,
                oldest_seconds,
            });
        }
    }

    /// Whether a build is under way, which a later pass puts in place.
    #[must_use]
    pub fn building(&self) -> bool {
        self.building.is_some()
    }

    /// Whether the run has ended, after which the stop's pass is the one left to take.
    #[must_use]
    pub fn run_ended(&self) -> bool {
        self.shared.ended()
    }

    /// One pass of the seal thread at `now`. Once the run ends it seals no more, so the stop
    /// waits for one seal, not a pass's backlog.
    pub fn pass(&mut self, now: &ClockReading, steps: Steps<'_>) -> Result<(), Crash> {
        self.pass_begin(now);
        self.seal_closed(steps)?;
        self.opens_list();
        // A builder opens its inputs once it runs, so one started before the deletions could find
        // an input gone. Started after them, it has all open well before the next pass's.
        self.expire(steps)?;
        self.build_look(steps)?;
        self.build_pending(Period::Hour, now, steps)?;
        self.build_pending(Period::Day, now, steps)?;
        self.discover_dropped(now);
        self.pass_end();
        Ok(())
    }

    /// The pass of a stop at `now`, once the run has ended: it seals the run's last file, the
    /// one the appender closed as the run ended, and no other, so it ends within the app's quit
    /// deadline however many closed files wait, which the next start's recovery seals. It puts in
    /// place the hour or day file of a build that has ended, ends one still under way, whose file
    /// the next start has written again, and runs retention as a pass does.
    pub fn pass_last(&mut self, now: &ClockReading, steps: Steps<'_>) -> Result<(), Crash> {
        assert!(
            self.shared.ended(),
            "the stop's pass comes after the run ends"
        );
        self.pass_begin(now);
        let last = self.shared.closed_below().checked_sub(1);
        let listed = self
            .opens
            .entries
            .iter()
            .copied()
            .find(|open| open.run == self.run && Some(open.part) == last);
        if let Some(listed) = listed
            && self.due(listed)
        {
            self.seal_listed(listed, steps)?;
        }
        self.opens_list();
        self.expire(steps)?;
        self.build_look(steps)?;
        self.build_cancel();
        self.pass_end();
        Ok(())
    }

    /// Advances the clock to `now`, takes the hour of the last pass as pending where it has
    /// ended, and lists `open/`.
    fn pass_begin(&mut self, now: &ClockReading) {
        self.rests.begin();
        self.pass_number = self.pass_number.strict_add(1);
        self.clock = self.clock.advanced_to(now);
        let now_hour = wall_hour(now);
        if self.hour_last < now_hour {
            // The hour of the last pass has ended, though no minute of it may be sealed after.
            self.pending_hours.push(self.hour_last);
            self.pending_days.push(self.hour_last / HOURS_PER_DAY);
        }
        self.hour_last = now_hour;
        self.opens_list();
        self.closed_at_pass = self.closed_at_listing;
    }

    /// Publishes the cutoff, deletes what expired before it, and reports what waits.
    fn expire(&mut self, steps: Steps<'_>) -> Result<(), Crash> {
        let mut cleanup = Cleanup::default();
        if self.publish_cutoff() {
            self.retention(&mut cleanup, steps)?;
        } else {
            cleanup.deferred();
        }
        self.cleanup = Some(cleanup);
        self.backlog_report();
        Ok(())
    }

    /// Makes the reserve again, which the deletions leave room for and a build that fails to start
    /// can spend, and gives back the pages the pass used.
    fn pass_end(&mut self) {
        self.reserve_keep();
        self.release_scratch();
    }

    /// Retention can read closed parts again after the last encode.
    fn release_scratch(&mut self) {
        let tables = self.tables.release().into_iter();
        let results = tables.chain(self.encoder.release());
        for result in results.chain([self.reader.release()]) {
            if let Err(error) = result {
                self.notice(Notice::Failed {
                    step: PassStep::ReturnMemory,
                    error: error.kind(),
                });
            }
        }
    }

    /// A retry from an earlier boot can raise the clock after a failed start has
    /// already recorded new samples. Settle that floor before dating this boot's parts.
    /// The normal single-run startup needs no extra header reads.
    fn earlier_boot_first(&mut self) {
        let entries = &mut self.opens.entries;
        if entries.first().map(|e| e.run) == entries.last().map(|e| e.run) {
            return;
        }
        let mut earlier = 0;
        for index in 0..entries.len() {
            let current = self
                .open
                .open_regular(&entries[index].name)
                .is_ok_and(|file| {
                    self.reader.read_header(&file, &mut self.tables) == Ok(true)
                        && self.tables.boot == self.boot
                });
            if !current {
                entries.swap(index, earlier);
                earlier = earlier.strict_add(1);
            }
        }
        // Recovery lists the survivors again in run order before any binary search.
    }

    fn recover(&mut self, now: &ClockReading, steps: Steps<'_>) -> Result<(), Failure> {
        // Even when a directory cannot be listed a checked open part can
        // establish the clock. Never substitute wall time for a failed scan.
        let scan = self.resume_clock(now);
        if scan.is_err() && self.origin.is_none() {
            self.clock = Clock::lost(now, 0);
        }
        self.damaged_list(None);
        self.earlier_boot_first();
        let resumed = self.clock;
        for index in 0..self.opens.entries.len() {
            let listed = self.opens.entries[index];
            self.seal_listed(listed, steps)?;
        }
        if self.clock == resumed {
            scan?;
        }
        if self.opens.complete && self.days.complete && self.isolation_complete {
            self.isolation_dates_finish();
        }
        self.opens_list();
        self.backlog_report();
        self.discover();
        // Settings can shorten the period before the first pass. Publish the
        // recovered time, unless a pending part could still correct it on restart.
        if self.opens.complete && self.opens.entries.is_empty() {
            self.publish_cutoff();
        }
        self.reserve_keep();
        if self.foreign > 0 {
            self.notice(Notice::ForeignNames(self.foreign));
        }
        Ok(())
    }

    /// Deletes each temporary file of a seal or a build in `open/`, since none finished it, and
    /// counts the names there the process does not write.
    fn temporaries_delete(&mut self) {
        self.deletions.clear();
        let deletions = &mut self.deletions;
        let mut foreign = 0_usize;
        let listed = self.listing.list(&self.open, OPEN_ENTRIES_MAX, |name| {
            if let Ok(temporary) = temporary_parse(name) {
                if deletions.len() < deletions.capacity() {
                    deletions.push(temporary);
                }
            } else if name_parse("open", name).is_err() {
                foreign = foreign.strict_add(1);
            }
        });
        self.foreign = self.foreign.strict_add(foreign);
        self.listed(listed);
        for index in 0..self.deletions.len() {
            let name = self.deletions[index];
            remove_noted(
                &self.root,
                &self.shared,
                &self.open,
                &name,
                &mut self.notices,
            );
        }
    }

    /// Lists the open files in `open/`, in the order of their runs and parts.
    fn opens_list(&mut self) {
        self.closed_at_listing = self.shared.closed_below();
        self.opens.entries.clear();
        let opens = &mut self.opens.entries;
        let listed = self.listing.list(&self.open, OPEN_ENTRIES_MAX, |name| {
            if let Ok(
                parsed @ FileName::Open {
                    minute_of_day,
                    run,
                    part,
                },
            ) = name_parse("open", name)
            {
                if opens.len() < opens.capacity() {
                    opens.push(OpenListed {
                        name: parsed.name(),
                        run,
                        part,
                        minute_of_day,
                    });
                }
            }
        });
        self.opens.finish(&listed);
        self.listed(listed);
        self.opens
            .entries
            .sort_unstable_by_key(|open| (open.run, open.part));
    }

    /// A minute already sealed in this boot fixes the clock just as a successful
    /// clock write does. A later correction could expire that minute.
    fn clock_settled(&self) -> bool {
        self.recovered_at.is_some() || self.origin.is_some_and(|(boot, _)| boot == self.boot)
    }

    /// Prefer the origin used for other minutes from this boot, even when the
    /// recorded offset is higher. An unresolved part may predate a lost clock.
    fn part_offset_ns(&self, tables: &OpenTables) -> i64 {
        if tables.boot == self.boot {
            if self.clock_settled() {
                return self.clock.offset_ns();
            }
            return self.clock.offset_ns().max(tables.retention_offset_ns);
        }
        match self.origin {
            Some((boot, offset)) if boot == tables.boot => offset,
            _ => tables.retention_offset_ns,
        }
    }

    fn newest_place(&self, tables: &OpenTables) -> io::Result<u64> {
        let tick = tables.ticks.last().ok_or(io::ErrorKind::InvalidData)?;
        let recorded = stamp_of(tables.retention_offset_ns, tick.continuous_ns);
        let aligned = stamp_of(self.part_offset_ns(tables), tick.continuous_ns);
        // A correction must never make an out-of-range open header look valid.
        if recorded > STAMP_MAX || aligned > STAMP_MAX {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(aligned)
    }

    /// Keep a recovered tick's place. If a delayed part from an earlier boot
    /// runs ahead of an already established clock, it cannot move that clock.
    fn seal_stamp(&mut self, place: u64) -> io::Result<u64> {
        assert!(place <= STAMP_MAX);
        self.correct_clock(place)?;
        if self.tables.boot == self.boot {
            return Ok(place);
        }
        Ok(place.min(self.clock.stamp()))
    }

    /// A damaged part can still hold a usable prefix. Preserve the original before publishing
    /// that prefix, and never index a second copy of the same observations.
    fn seal_once(&mut self, name: &Name, steps: Steps<'_>) -> Result<SealEnd, Failure> {
        let file = self.open.open_regular(name)?;
        let recovered = self
            .reader
            .read_tables(&self.rests.before(&file), &mut self.tables);
        if let Some(kind) = recovered.unreadable {
            return Err(Failure::Io(kind.into()));
        }
        let damaged = !recovered.header || recovered.whole_length != file.metadata()?.len();
        if damaged {
            self.damage(name)?;
        }
        if !recovered.header {
            self.orphan(name, steps)?;
            self.retire(name)?;
            return Ok(SealEnd::Done);
        }
        let named = name_parse("open", name.as_str()).and_then(|parsed| {
            parsed.open_check(&self.tables)?;
            Ok(parsed)
        });
        let place = if self.tables.ticks.is_empty() {
            Ok(0)
        } else {
            self.newest_place(&self.tables)
        };
        let (Ok(_), Ok(place)) = (named, place) else {
            self.notice(Notice::OpenFileMisnamed);
            return Ok(SealEnd::LeftAlone);
        };
        self.attempt_stamp = (!damaged && !self.tables.ticks.is_empty()).then_some(place);
        let (wall_minute, run, part) = (self.tables.wall_minute, self.tables.run, self.tables.part);
        let day = self.day_directory(wall_minute / MINUTES_PER_DAY)?;
        let previous = self.minute_stamp(&day, wall_minute, run, part)?;
        let recovery = self.recover_part(&day, name, &file, previous, damaged)?;
        if !matches!(recovery, Recovery::Ready(_)) {
            let input = match &recovery {
                Recovery::Join(full) => Input::Joined(full),
                _ if self.tables.ticks.is_empty() => {
                    if let Some(stamp) = previous {
                        day.remove(&minute_name(wall_minute, run, part, stamp))?;
                        sync_noted(&day, &mut self.notices)?;
                        self.minute_sealed(&day, wall_minute / 60)?;
                    }
                    self.isolate_events(name)?;
                    self.retire(name)?;
                    return Ok(SealEnd::Done);
                }
                _ => Input::Open(&file),
            };
            self.replace(input, &day, previous, place, steps)?;
            if previous.is_some() {
                self.notice(Notice::MinuteRebuilt { run, part });
            }
        }
        self.seal_sync(&day)?;
        steps(Step::MinuteDirectorySynced)?;
        self.minute_sealed(&day, wall_minute / 60)?;
        self.retire(name)?;
        steps(Step::OpenDeleted)?;
        Ok(SealEnd::Done)
    }

    fn recover_part(
        &mut self,
        day: &Directory,
        name: &Name,
        file: &File,
        previous: Option<u64>,
        damaged: bool,
    ) -> io::Result<Recovery> {
        let (wall_minute, run, part) = (self.tables.wall_minute, self.tables.run, self.tables.part);
        let recovery = if let Some(stamp) = previous {
            let target = FileName::Minute {
                wall_minute,
                run,
                part,
                stamp,
            };
            self.resume(day, &target, name, file, damaged, stamp)?
        } else {
            Recovery::Replace
        };
        if damaged || self.recovered_at.is_none() {
            let last = match &recovery {
                Recovery::Join(full) => full.tables.ticks.last().map(|tick| tick.tick),
                Recovery::Ready(tick) => Some(*tick),
                Recovery::Replace => self.tables.ticks.last().map(|tick| tick.tick),
            };
            if let Some(tick) = last {
                self.check_event_owner(name, tick)?;
            }
        }
        Ok(recovery)
    }

    /// Once the directory entry is durable, a later cleanup failure cannot
    /// undo the seal. A retry of an older part must not move progress back.
    fn seal_sync(&mut self, day: &Directory) -> io::Result<()> {
        sync_noted(day, &mut self.notices)?;
        // A crash can leave only open files, with no saved clock or minute.
        // The first one sealed fixes the offset for others from that boot.
        if self.recovered_at.is_none() && (self.origin.is_none() || self.tables.boot == self.boot) {
            self.origin = Some((self.tables.boot, self.part_offset_ns(&self.tables)));
        }
        if self.tables.run == self.run
            && let Some(last) = self.tables.ticks.last()
        {
            self.sealed_tick = self.sealed_tick.max(last.tick);
        }
        Ok(())
    }

    fn replace(
        &mut self,
        input: Input<'_>,
        day: &Directory,
        previous: Option<u64>,
        place: u64,
        steps: Steps<'_>,
    ) -> Result<(), Failure> {
        let (wall_minute, run, part) = (self.tables.wall_minute, self.tables.run, self.tables.part);
        let stamp = match input {
            Input::Open(_) => self.seal_stamp(place)?,
            // The longer copy's checked header supplied the stamp. Keep that name so a
            // crash before the atomic replacement still leaves the suffix accessible.
            Input::Joined(full) => {
                let prior = previous.ok_or(io::Error::from(io::ErrorKind::InvalidData))?;
                let newest = self.newest_place(&full.tables)?;
                if self.plausible(prior, newest)? {
                    prior
                } else {
                    self.seal_stamp(newest)?
                }
            }
        };
        let target = FileName::Minute {
            wall_minute,
            run,
            part,
            stamp,
        };
        if let Some(old) = previous
            && old != stamp
        {
            // The old inode is isolated and synced. Remove its untrusted name before
            // publishing the new one so a crash cannot leave two indexed copies.
            // Keep the old contents reachable through a crash during the rewrite. The
            // replacement may be the only copy of the suffix beyond the open prefix.
            day.rename(
                &minute_name(wall_minute, run, part, old),
                day,
                &target.name(),
            )?;
            sync_noted(day, &mut self.notices)?;
        }
        self.publish(input, day, &target, stamp, steps)
    }

    /// Only a checked copy can finish an interrupted publication. Keep the two original files
    /// when both have damage, so rebuilding from a prefix cannot erase the remaining evidence.
    fn resume(
        &mut self,
        day: &Directory,
        target: &FileName,
        name: &Name,
        source: &File,
        damaged: bool,
        stamp: u64,
    ) -> io::Result<Recovery> {
        let existing = day.open_regular(&target.name())?;
        let expected = if self.tables.ticks.is_empty() {
            None
        } else {
            Some(self.encode(Input::Open(source), stamp, None)?)
        };
        let copy = self
            .verification
            .check(&existing, target, &self.tables, expected.as_ref())?;
        if copy == MinuteCopy::Matches && self.plausible(stamp, self.newest_place(&self.tables)?)? {
            self.sync_file(&existing)?;
            return Recovery::ready(&self.tables);
        }
        if !damaged && copy == MinuteCopy::Longer {
            self.damage(name)?;
        }
        let mut recovery = Recovery::Replace;
        if copy == MinuteCopy::Longer {
            if self.recovered_at.is_some() {
                // Whole-row reconciliation is a startup operation only.
                return Err(io::ErrorKind::InvalidData.into());
            }
            if let Some(full) =
                Verification::joined(source, &existing, &mut self.reader, &self.tables)?
            {
                let merged = self.encode(Input::Joined(&full), stamp, None)?;
                if self
                    .verification
                    .check(&existing, target, &self.tables, Some(&merged))?
                    == MinuteCopy::Matches
                    && self.plausible(stamp, self.newest_place(&full.tables)?)?
                {
                    self.sync_file(&existing)?;
                    return Recovery::ready(&full.tables);
                }
                recovery = Recovery::Join(full);
            }
        }
        if matches!(recovery, Recovery::Replace)
            && let Some(full) = self.isolated_minute(target, Some(source))?
        {
            recovery = Recovery::Join(full);
        }
        if !damaged && copy == MinuteCopy::Different {
            self.notice(Notice::DamageExtentUnknown {
                run: self.tables.run,
                part: self.tables.part,
                last_whole_tick: self.tables.ticks.last().map(|tick| tick.tick),
            });
        }
        self.keep(day, &target.name(), self.tables.run, self.tables.part)?;
        Ok(recovery)
    }

    fn plausible(&mut self, stamp: u64, newest: u64) -> io::Result<bool> {
        self.correct_clock(newest)?;
        if self.tables.boot == self.boot {
            Ok(stamp == newest)
        } else {
            Ok(stamp >= newest && stamp <= self.clock.stamp())
        }
    }

    fn retire(&mut self, name: &Name) -> io::Result<()> {
        self.open.remove(name)?;
        sync_noted(&self.open, &mut self.notices)
    }

    fn sync_file(&mut self, file: &File) -> io::Result<()> {
        if file_sync(file)? == Synced::Plain {
            self.notice(Notice::PlainSync);
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(())
    }

    fn publish(
        &mut self,
        file: Input<'_>,
        day: &Directory,
        target: &FileName,
        stamp: u64,
        steps: Steps<'_>,
    ) -> Result<(), Failure> {
        let temporary = minute_temp_name(
            self.tables.wall_minute,
            self.tables.run,
            self.tables.part,
            stamp,
        );
        self.remove_quietly(&temporary)?;
        let expected = match self.seal_write(file, &temporary, target, stamp, steps) {
            Ok(expected) => expected,
            Err(failure) => {
                if let Failure::Io(_) = failure {
                    self.temporary_delete(&temporary);
                }
                return Err(failure);
            }
        };
        let name = target.name();
        if let Err(error) = self.open.rename(&temporary, day, &name) {
            self.temporary_delete(&temporary);
            return Err(Failure::Io(error));
        }
        steps(Step::MinuteRenamed)?;
        self.verify_minute(&day.open_regular(&name)?, target, &expected)?;
        Ok(())
    }

    fn verify_minute(
        &mut self,
        file: &File,
        target: &FileName,
        expected: &Expected,
    ) -> io::Result<()> {
        if self.verification.check(
            &self.rests.before(file),
            target,
            &self.tables,
            Some(expected),
        )? != MinuteCopy::Matches
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn seal_write(
        &mut self,
        source: Input<'_>,
        temporary: &Name,
        target: &FileName,
        stamp: u64,
        steps: Steps<'_>,
    ) -> Result<Expected, Failure> {
        let mut out = self.open.create_file(temporary)?;
        let expected = self.encode(source, stamp, Some(&mut out))?;
        steps(Step::MinuteWritten)?;
        self.sync_file(&out)?;
        // A joined repair will replace the only indexed copy of the suffix.
        if matches!(source, Input::Joined(_)) {
            self.verify_minute(&self.open.open_regular(temporary)?, target, &expected)?;
        }
        Ok(expected)
    }

    fn encode(
        &mut self,
        source: Input<'_>,
        stamp: u64,
        destination: Option<&mut File>,
    ) -> io::Result<Expected> {
        let mut out = self.rests.before(Output::new(destination));
        let length = match source {
            Input::Open(file) => self.encoder.encode_open(
                &self.tables,
                &mut self.reader,
                &self.rests.before(file),
                stamp,
                &mut out,
            )?,
            Input::Joined(full) => self.encoder.encode(full, stamp, &mut out)?,
        };
        Ok(out.into_inner().expected(length))
    }

    /// An incomplete listing or two possible stamps cannot establish a unique destination.
    fn minute_stamp(
        &mut self,
        day: &Directory,
        wall_minute: u64,
        run: [u8; 16],
        part: u32,
    ) -> io::Result<Option<u64>> {
        let date = date_name(wall_minute / MINUTES_PER_DAY);
        let mut found = None;
        let mut duplicate = false;
        let listed = self.listing.list(day, DAY_ENTRIES_MAX, |name| {
            if let Ok(FileName::Minute {
                wall_minute: minute,
                run: file_run,
                part: file_part,
                stamp,
            }) = name_parse(date.as_str(), name)
                && minute == wall_minute
                && file_run == run
                && file_part == part
            {
                duplicate |= found.replace(stamp).is_some();
            }
        })?;
        let incomplete = listed.past_bound;
        self.listed(Ok(listed));
        if incomplete || duplicate {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(found)
    }

    /// After a minute of `hour` is sealed: deletes the hour's file and its day's, since they no
    /// longer hold every minute, and keeps the hour waiting for its file, so an ended hour is
    /// written again in this pass and the current one once it ends. An hour whose file is all that
    /// is left of a minute keeps it, and the minute sealed stays beside it.
    fn minute_sealed(&mut self, day: &Directory, hour: u64) -> io::Result<()> {
        if self.hour_alone(day, hour)? {
            return Ok(());
        }
        self.hour_rewrite(day, hour)
    }

    /// Has the file of `hour` in `day` written, again where the hour has one.
    fn hour_rewrite(&mut self, day: &Directory, hour: u64) -> io::Result<()> {
        // A build under way of the hour or of its day opened its inputs as they were before.
        let building = self.building.map(|(period, name)| (period, name.start));
        if building == Some((Period::Hour, hour))
            || building == Some((Period::Day, hour / HOURS_PER_DAY))
        {
            self.build_cancel();
        }
        if self.hour_file_delete(day, hour)? {
            // The hour had its file, so it is written again in this pass.
            self.pending_hours.first(hour);
        } else {
            self.pending_hours.push(hour);
        }
        Ok(())
    }

    /// Deletes the file of `hour` in `day` and its day's, and gives whether the hour had one.
    fn hour_file_delete(&mut self, day: &Directory, hour: u64) -> io::Result<bool> {
        let mut stamps = [0_u64; 8];
        let count = self.period_stamps(day, Period::Hour, hour, &mut stamps)?;
        if count > 0 {
            let mut days = [0_u64; 8];
            let wall_day = hour / HOURS_PER_DAY;
            let days_count = self.period_stamps(day, Period::Day, wall_day, &mut days)?;
            for &stamp in &days[..days_count] {
                let name = PeriodName {
                    start: wall_day,
                    stamp,
                };
                day.remove(&period_name(Period::Day, name))?;
            }
            for &stamp in &stamps[..count] {
                let name = PeriodName { start: hour, stamp };
                day.remove(&period_name(Period::Hour, name))?;
            }
            sync_noted(day, &mut self.notices)?;
        }
        Ok(count > 0)
    }

    /// The stamps of the files of `period` starting at `start` in `day`, at most `stamps.len()`.
    fn period_stamps(
        &mut self,
        day: &Directory,
        period: Period,
        start: u64,
        stamps: &mut [u64],
    ) -> io::Result<usize> {
        let date = date_name(period_day(period, start));
        let mut count = 0_usize;
        let listed = self.listing.list(day, DAY_ENTRIES_MAX, |name| {
            let stamp = match (name_parse(date.as_str(), name), period) {
                (Ok(FileName::Hour { wall_hour, stamp }), Period::Hour) if wall_hour == start => {
                    stamp
                }
                (Ok(FileName::Day { stamp, .. }), Period::Day) => stamp,
                _ => return,
            };
            if count < stamps.len() {
                stamps[count] = stamp;
                count = count.strict_add(1);
            }
        })?;
        self.listed(Ok(listed));
        Ok(count)
    }

    /// Starts the build of the first pending file of `period` whose time has ended, where none is
    /// under way.
    fn build_pending(
        &mut self,
        period: Period,
        now: &ClockReading,
        steps: Steps<'_>,
    ) -> Result<(), Crash> {
        if self.builder_of_another_build || self.building.is_some() {
            return Ok(());
        }
        let now_hour = wall_hour(now);
        let next = match period {
            Period::Hour => self
                .pending_hours
                .starts()
                .find(|&hour| self.hour_ended(hour, now_hour)),
            Period::Day => self
                .pending_days
                .starts()
                .find(|&day| self.day_ended(day, now_hour / HOURS_PER_DAY)),
        };
        let Some(start) = next else {
            return Ok(());
        };

        match self.build(period, start, steps).transpose() {
            Some(built) => self.build_outcome(period, start, built),
            None => Ok(()),
        }
    }

    /// Puts the file of the build under way in place once the build has ended.
    fn build_look(&mut self, steps: Steps<'_>) -> Result<(), Crash> {
        let Some((period, name)) = self.building else {
            return Ok(());
        };
        let Some(ended) = self.builder.ended() else {
            return Ok(());
        };
        self.building = None;

        let built = self.build_ended(period, name, ended, steps);
        self.build_outcome(period, name.start, built)
    }

    /// Ends the build under way, whose hour or day stays pending.
    fn build_cancel(&mut self) {
        if let Some((period, name)) = self.building.take() {
            self.builder.cancel();
            self.temporary_delete(&period_temp_name(period, name));
        }
    }

    /// Ends the build under way where the hour or day it is of has expired whole, since its file
    /// would bring that back. Nothing is left to build of it, even where one of its files cannot be
    /// deleted.
    fn build_expire(&mut self, retention: RetentionPeriod) {
        let Some((period, name)) = self.building else {
            return;
        };
        if self.clock.expired(name.stamp, retention) {
            self.build_cancel();
            match period {
                Period::Hour => self.pending_hours.remove(name.start),
                Period::Day => self.pending_days.remove(name.start),
            }
        }
    }

    /// Takes the hour or day of `period` starting at `start` as written, or counts its failed
    /// build.
    fn build_outcome(
        &mut self,
        period: Period,
        start: u64,
        built: Result<LeftOut, Failure>,
    ) -> Result<(), Crash> {
        let pending = match period {
            Period::Hour => &mut self.pending_hours,
            Period::Day => &mut self.pending_days,
        };
        let done = match built {
            Ok(left_out) => {
                pending.remove(start);
                if period == Period::Hour {
                    self.hours_kept.retain(|&kept| kept != start);
                }
                self.left_out_noted(period, start, left_out);
                true
            }
            Err(Failure::Crash) => return Err(Crash),
            Err(Failure::Io(error)) if child::of_another_build(&error) => {
                self.builder_of_another_build = true;
                false
            }
            Err(Failure::Io(error)) => {
                let dropped = pending.failed(start);
                self.notice(Notice::BuildFailed {
                    period,
                    start,
                    error: error.kind(),
                });
                if dropped {
                    self.notice(Notice::BuildDropped { period, start });
                }
                dropped
            }
        };
        // A day waits for each of its hours to have its file or to have none coming.
        if done && period == Period::Hour {
            self.pending_days.push(start / HOURS_PER_DAY);
        }
        Ok(())
    }

    /// Whether `hour` has ended: it is before the current hour, the appender's current minute
    /// is not of it, and no closed open file of the run that a seal will still try may be of
    /// it. An open file's name gives only its minute of the day, so a file of the same hour of
    /// any day counts. A file whose seal was dropped holds nothing, and neither does another
    /// run's, which the start has tried, so the hour is built without it, as a day is built
    /// without an hour whose build was dropped. The appender shares a file's minute before it
    /// makes the file, and closes a file before it clears the minute, so every file of the run
    /// is current or closed whenever a listing finds it. Check the closed count after
    /// reading the current minute. If a part closed since this listing, defer the
    /// decision until the next pass. The same rule covers the day after a slow hour.
    fn hour_ended(&self, hour: u64, now_hour: u64) -> bool {
        let current = self
            .shared
            .current_minute()
            .is_some_and(|minute| minute / 60 == hour);
        let held =
            self.opens.entries.iter().any(|open| {
                self.seal_coming(open) && open.minute_of_day / 60 == hour % HOURS_PER_DAY
            });
        hour < now_hour && !current && !held && self.closed_at_listing == self.shared.closed_below()
    }

    /// Whether a seal of `open` is still to come: it is a closed file of the run whose seal has
    /// not been dropped.
    fn seal_coming(&self, open: &OpenListed) -> bool {
        let closed = open.part < self.shared.closed_below();
        open.run == self.run && closed && !self.deferred(*open)
    }

    /// Whether `day` has ended with every hour of it built or dropped. A part that closed since
    /// the pass began is of its minute or a later one, and passes whose seals rest as each minute
    /// ends always find one, so it holds no day. Where the wall clock went back into the day
    /// meanwhile, the hour that part's seal rebuilds has the day built again.
    fn day_ended(&self, day: u64, now_day: u64) -> bool {
        let current = self
            .shared
            .current_minute()
            .is_some_and(|minute| minute / MINUTES_PER_DAY == day);
        let hour_pending = self
            .pending_hours
            .starts()
            .any(|hour| hour / HOURS_PER_DAY == day);
        let held = self
            .opens
            .entries
            .iter()
            .any(|open| open.part < self.closed_at_pass && self.seal_coming(open));
        day < now_day
            && !current
            && !hour_pending
            && !held
            && self.closed_at_listing == self.shared.closed_below()
    }

    /// Starts the build of the file of `period` starting at `start` from the files of its day's
    /// directory, and gives what it left out where it is done, or `None` where it runs on.
    fn build(
        &mut self,
        period: Period,
        start: u64,
        steps: Steps<'_>,
    ) -> Result<Option<LeftOut>, Failure> {
        let day_number = period_day(period, start);
        let date = date_name(day_number);
        let day = match self.root.open_directory(&date) {
            Ok(day) => day,
            // A day with no directory has no input left, so there is nothing to build.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Some(LeftOut::default()));
            }
            Err(error) => return Err(Failure::Io(error)),
        };
        let (stamp, inputs_past_bound) = self.inputs_list(&day, period, start)?;
        if self.inputs.is_empty() {
            return Ok(Some(LeftOut::default()));
        }
        // The minutes left of such an hour, read after the clock went back into it, stay beside
        // its file.
        if period == Period::Hour && self.hour_alone(&day, start)? {
            return Ok(Some(LeftOut::default()));
        }
        let name = PeriodName { start, stamp };
        let temporary = period_temp_name(period, name);
        self.remove_quietly(&temporary)?;
        // A slow builder must not keep the preceding seal's pages charged.
        self.release_scratch();
        let request = BuildRequest {
            period,
            name,
            date: &date,
            inputs: &self.inputs,
            inputs_past_bound,
            output: &temporary,
        };
        if let Some(ended) = self.builder.build(&self.path, &request).transpose() {
            return self.build_ended(period, name, ended, steps).map(Some);
        }
        self.building = Some((period, name));
        Ok(None)
    }

    /// Puts the file `name` of `period` in place where its build ended well, and otherwise, or
    /// where that fails, deletes what is left of it in `open/`.
    fn build_ended(
        &mut self,
        period: Period,
        name: PeriodName,
        ended: io::Result<LeftOut>,
        steps: Steps<'_>,
    ) -> Result<LeftOut, Failure> {
        let built = ended
            .map_err(Failure::Io)
            .and_then(|left_out| self.build_publish(period, name, steps).map(|()| left_out));
        if let Err(Failure::Io(_)) = built {
            self.temporary_delete(&period_temp_name(period, name));
        }
        built
    }

    /// Renames the file `name` of `period` that a build wrote into its day's directory, and
    /// deletes the files it replaces.
    fn build_publish(
        &mut self,
        period: Period,
        name: PeriodName,
        steps: Steps<'_>,
    ) -> Result<(), Failure> {
        let PeriodName { start, stamp } = name;
        let day_number = period_day(period, start);
        let day = self.root.open_directory(&date_name(day_number))?;
        let mut replaced = [0_u64; 8];
        let replaced_count = self.period_stamps(&day, period, start, &mut replaced)?;
        steps(Step::PeriodWritten(period))?;
        if period == Period::Hour {
            // An hour file written for a day that has a day file deletes it first, so the day
            // is written again from every hour, and a crash after the rename leaves no day file
            // that lacks this hour.
            let mut days = [0_u64; 8];
            let count = self.period_stamps(&day, Period::Day, day_number, &mut days)?;
            for &old in &days[..count] {
                let old_name = PeriodName {
                    start: day_number,
                    stamp: old,
                };
                day.remove(&period_name(Period::Day, old_name))?;
            }
        }
        self.open.rename(
            &period_temp_name(period, name),
            &day,
            &period_name(period, name),
        )?;
        steps(Step::PeriodRenamed(period))?;
        sync_noted(&day, &mut self.notices)?;
        for &old in &replaced[..replaced_count] {
            if old != stamp {
                let old_name = PeriodName { start, stamp: old };
                day.remove(&period_name(period, old_name))?;
            }
        }
        steps(Step::PeriodReplacedDeleted(period))?;
        Ok(())
    }

    /// Lists the inputs of the file of `period` starting at `start` in `day` into `inputs`, the
    /// first of them in the build's order up to its bound, and gives the largest stamp of all
    /// of them and how many it left out past the bound.
    fn inputs_list(
        &mut self,
        day: &Directory,
        period: Period,
        start: u64,
    ) -> io::Result<(u64, u64)> {
        if !self.opens.complete {
            return Err(io::ErrorKind::InvalidData.into());
        }

        let date = date_name(period_day(period, start));
        self.inputs_kept.clear();
        let kept = &mut self.inputs_kept;
        let room = period.inputs_max();
        let mut stamp_max = 0;
        let mut past_bound = 0_u64;
        let listed = self.listing.list(day, DAY_ENTRIES_MAX, |name| {
            let Ok(parsed) = name_parse(date.as_str(), name) else {
                return;
            };
            let (key, stamp) = match (parsed, period) {
                (
                    FileName::Minute {
                        wall_minute,
                        run,
                        part,
                        stamp,
                    },
                    Period::Hour,
                ) if wall_minute / 60 == start => ((wall_minute, run, part, stamp), stamp),
                // Of two hour files of one hour, the newer comes first, as the build takes it.
                (FileName::Hour { wall_hour, stamp }, Period::Day) => {
                    ((wall_hour, [0; 16], 0, u64::MAX.strict_sub(stamp)), stamp)
                }
                _ => return,
            };
            if retention_stamp(&parsed, &self.opens.entries).is_none() {
                return;
            }
            stamp_max = stamp_max.max(stamp);
            if inputs_keep(kept, room, (key, parsed.name())) {
                past_bound = past_bound.strict_add(1);
            }
        })?;
        self.listed(Ok(listed));
        self.inputs_kept.sort_unstable_by_key(|&(key, _)| key);
        self.inputs.clear();
        self.inputs
            .extend(self.inputs_kept.iter().map(|&(_, name)| name));
        Ok((stamp_max, past_bound))
    }

    /// A step back on the wall clock can put fresh minutes in an earlier day.
    /// Check every day under one deletion budget, regardless of the order of its dates.
    fn retention(&mut self, cleanup: &mut Cleanup, steps: Steps<'_>) -> Result<(), Crash> {
        if !self.opens.complete {
            cleanup.deferred();
            return Ok(());
        }

        let period = match RetentionPeriod::read(&self.root) {
            Ok(period) => period,
            Err(error) => {
                cleanup.deferred();
                self.notice(Notice::PeriodUnread(error.kind()));
                return Ok(());
            }
        };
        self.build_expire(period);
        self.expire_closed(period, cleanup, steps)?;
        if !self.opens.complete {
            cleanup.deferred();
            return Ok(());
        }
        self.damaged_list(Some((period, cleanup)));
        self.days_list();
        if !self.isolation_complete || !self.days.complete {
            cleanup.deferred();
        }
        self.days.entries.sort_unstable();
        for index in 0..self.days.entries.len() {
            let day_number = self.days.entries[index];
            let date = date_name(day_number);
            let day = match self.root.open_directory(&date) {
                Ok(day) => day,
                // A day deleted since the listing holds nothing to delete.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    cleanup.deferred();
                    self.notice(Notice::Failed {
                        step: PassStep::DayOpen,
                        error: error.kind(),
                    });
                    continue;
                }
            };
            let kept = self.expire_day(&day, &date, period, cleanup, steps)?;
            if kept && period.seconds() > RetentionPeriod::EVERY_SECOND.seconds() {
                self.minutes_let_go(&day, day_number, cleanup, steps)?;
            }
            if cleanup.full() {
                cleanup.incomplete |= index.strict_add(1) < self.days.entries.len();
                self.notice(Notice::DeletionLimit);
                return Ok(());
            }
            if kept {
                continue;
            }
            match self.root.remove_directory(&date) {
                Ok(()) => {}
                // A name the process does not write is left, or a file came in after the
                // listing, so the day keeps it and the next day may hold expired files.
                Err(error) if error.raw_os_error() == Some(ENOTEMPTY) => {}
                Err(error) => {
                    cleanup.failed = true;
                    self.notice(Notice::Failed {
                        step: PassStep::DayDelete,
                        error: error.kind(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Reuse the deletion buffer even when a full batch of unlinks fails.
    /// A new listing omits successes, so skip just the failures already tried.
    fn expire_day(
        &mut self,
        day: &Directory,
        date: &Name,
        period: RetentionPeriod,
        cleanup: &mut Cleanup,
        steps: Steps<'_>,
    ) -> Result<bool, Crash> {
        let mut failed = 0_usize;
        let mut previously_seen = 0_u64;
        for _ in 0..DAY_ENTRIES_MAX.div_ceil(DELETIONS_PER_PASS_MAX) {
            let (kept, overflow, readable) =
                self.retention_listed(day, date, period, failed, cleanup);
            for index in 0..self.deletions.len() {
                let name = self.deletions[index];
                match self.unlink_day_entry(day, date, &name, cleanup) {
                    Removal::Removed => {
                        if let Ok(expired) = name_parse(date.as_str(), name.as_str())
                            && let Some(hour) =
                                letting_go::hour_outlived(&self.hours_listed, &expired)
                        {
                            self.pending_hours.push(hour);
                        }
                        steps(Step::RetentionDeleted)?;
                    }
                    Removal::Absent => {}
                    Removal::Kept => failed = failed.strict_add(1),
                }
            }
            if !readable {
                // A failed re-list cannot disprove the previous batch's overflow.
                let unseen = previously_seen.saturating_sub(u64_from_usize(self.deletions.len()));
                cleanup.remaining = cleanup.remaining.strict_add(overflow.max(unseen));
                return Ok(true);
            }
            if overflow == 0 || cleanup.full() {
                cleanup.remaining = cleanup.remaining.strict_add(overflow);
                return Ok(kept || failed > 0);
            }
            previously_seen = overflow;
        }
        cleanup.remaining = cleanup.remaining.strict_add(previously_seen);
        cleanup.incomplete = true;
        Ok(true)
    }

    /// Return whether fresh files remain, the expired overflow and whether the read succeeded.
    fn retention_listed(
        &mut self,
        day: &Directory,
        date: &Name,
        period: RetentionPeriod,
        mut skip: usize,
        cleanup: &mut Cleanup,
    ) -> (bool, u64, bool) {
        self.deletions.clear();
        self.hours_listed = [letting_go::HourListed::default(); 24];
        let (deletions, hours_listed) = (&mut self.deletions, &mut self.hours_listed);
        let clock = self.clock;
        let mut kept = false;
        let mut overflow = 0_u64;
        let listed = self.listing.list(day, DAY_ENTRIES_MAX, |name| {
            let Ok(parsed) = name_parse(date.as_str(), name) else {
                return;
            };
            let Some(stamp) = retention_stamp(&parsed, &self.opens.entries) else {
                cleanup.deferred();
                return;
            };
            if !clock.expired(stamp, period) {
                kept = true;
                letting_go::hour_listed(hours_listed, &parsed);
            } else if skip > 0 {
                skip = skip.strict_sub(1);
            } else if deletions.len() < DELETIONS_PER_PASS_MAX {
                deletions.push(parsed.name());
            } else {
                overflow = overflow.strict_add(1);
            }
        });
        let readable = listed.is_ok();
        if !listed.as_ref().is_ok_and(|listing| !listing.past_bound) {
            cleanup.deferred();
        }
        self.listed(listed);
        (kept, overflow, readable)
    }

    /// Lists the day directories of the recording into `days`.
    fn days_list(&mut self) {
        self.days.entries.clear();
        let days = &mut self.days.entries;
        let listed = self.listing.list(&self.root, DAY_DIRECTORIES_MAX, |name| {
            if let Ok(day) = day_of_date(name) {
                if days.len() < days.capacity() {
                    days.push(day);
                }
            }
        });
        self.days.finish(&listed);
        self.listed(listed);
    }

    /// A crash may have left a sealed minute past the last clock write. Check
    /// the minute itself wherever the wall clock put it. Summaries carry no boot.
    fn newest_stamp(&mut self, mut latest: Option<u64>) -> io::Result<Option<u64>> {
        if !self.opens.complete || !self.days.complete {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut newest = None;
        let mut origin = None;
        for &number in &self.days.entries {
            let date = date_name(number);
            let day = match self.root.open_directory(&date) {
                Ok(day) => day,
                Err(error) if error.kind() == io::ErrorKind::NotADirectory => continue,
                Err(error) => return Err(error),
            };
            let mut checked = Ok(());
            let listed = self.listing.list(&day, DAY_ENTRIES_MAX, |name| {
                if checked.is_err() {
                    return;
                }
                let Ok(parsed @ FileName::Minute { stamp, .. }) = name_parse(date.as_str(), name)
                else {
                    return;
                };
                if Some(stamp) <= latest || retention_stamp(&parsed, &self.opens.entries).is_none()
                {
                    return;
                }
                match self.verification.dated_minute(&day, &parsed) {
                    Ok(Some(header)) => {
                        latest = Some(stamp);
                        origin = Some((header.boot, header.retention_offset_ns));
                        let recovered = self.clock.recovered_stamp(
                            header.boot,
                            header.retention_offset_ns,
                            stamp,
                        );
                        newest = Some(stamp.max(recovered));
                    }
                    Ok(None) => {}
                    Err(error) => checked = Err(error),
                }
            })?;
            checked?;
            if listed.past_bound {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        if let Some((boot, offset)) = origin
            && self.origin.is_none_or(|(saved, _)| saved != boot)
        {
            self.origin = Some((boot, offset));
        }
        Ok(newest)
    }

    /// Finds, newest day first, the hours with minute files and no hour file and the days with
    /// hour files and no day file, within the retention period, and keeps the newer of two files
    /// of one hour or day. It looks at every day, since a start that rebuilt the hours another
    /// version wrote may have stopped with older ones still to build. It takes an hour that has
    /// not ended too, which waits until it has, since one ahead of a clock set back is neither the
    /// hour a pass runs in nor one a minute is sealed in, so nothing else would find it.
    fn discover(&mut self) {
        self.pending_hours.search_begins();
        self.pending_days.search_begins();
        // A period that does not read is reported, and no hour or day is then taken as expired,
        // so the start builds every ended one it finds and retention deletes nothing.
        let period = match RetentionPeriod::read(&self.root) {
            Ok(period) => Some(period),
            Err(error) => {
                self.notice(Notice::PeriodUnread(error.kind()));
                None
            }
        };
        let clock = self.clock;
        let kept = |stamp: u64| period.is_none_or(|period| !clock.expired(stamp, period));
        self.days_list();
        self.days
            .entries
            .sort_unstable_by(|left, right| right.cmp(left));
        for index in 0..self.days.entries.len() {
            let day_number = self.days.entries[index];
            let found = match self.day_found(day_number) {
                Ok(found) => found,
                Err(error) => {
                    self.notice(Notice::Failed {
                        step: PassStep::DayOpen,
                        error: error.kind(),
                    });
                    continue;
                }
            };
            for hour_of_day in 0..24_u64 {
                let hour = day_number.strict_mul(24).strict_add(hour_of_day);
                let minutes = found.minute_stamps[usize_from_u64(hour_of_day)];
                let has_file = found.hour_files[usize_from_u64(hour_of_day)];
                if minutes == 0 || has_file {
                    continue;
                }
                if kept(minutes) {
                    self.pending_hours.push(hour);
                }
            }
            if !found.day_file && found.hour_stamp_max > 0 && kept(found.hour_stamp_max) {
                self.pending_days.push(day_number);
            }
        }
        // The newest pending hours come first, so the oldest are dropped where the list is
        // full, and builds start with the newest.
        self.pending_hours.newest_first();
    }

    /// Searches the recording again once every hour and day waiting has its file, where the lists
    /// had no room for all a search found, as after an update that writes every hour again.
    fn discover_dropped(&mut self, now: &ClockReading) {
        if !self.pending_hours.dropped() && !self.pending_days.dropped() {
            return;
        }
        let now_hour = wall_hour(now);
        let now_day = now_hour / HOURS_PER_DAY;
        let hour_next = self
            .pending_hours
            .starts()
            .any(|hour| self.hour_ended(hour, now_hour));
        let day_next = self
            .pending_days
            .starts()
            .any(|day| self.day_ended(day, now_day));
        if !hour_next && !day_next {
            self.discover();
        }
    }

    /// What `day`'s directory holds: each hour's newest minute stamp, zero where the hour has
    /// no minute file, and whether each hour and the day has its file. It deletes the older of two
    /// such files, and one another version of Flightdeck wrote whose minutes are all there, since
    /// no reader of this one takes it and the hour is built again from them.
    fn day_found(&mut self, day_number: u64) -> io::Result<DayFound> {
        let date = date_name(day_number);
        let day = self.root.open_directory(&date)?;
        let mut found = DayFound {
            minute_stamps: [0; 24],
            hour_files: [false; 24],
            hour_stamp_max: 0,
            day_file: false,
        };
        let mut hour_stamps = [0_u64; 24];
        let mut day_stamp = None;
        self.deletions.clear();
        let deletions = &mut self.deletions;
        let listed = self.listing.list(&day, DAY_ENTRIES_MAX, |name| {
            match name_parse(date.as_str(), name) {
                Ok(FileName::Minute {
                    wall_minute, stamp, ..
                }) => {
                    let hour = usize_from_u64((wall_minute / 60) % 24);
                    found.minute_stamps[hour] = found.minute_stamps[hour].max(stamp.max(1));
                }
                Ok(FileName::Hour { wall_hour, stamp }) => {
                    let hour = usize_from_u64(wall_hour % 24);
                    if found.hour_files[hour] && deletions.len() < deletions.capacity() {
                        let older = hour_stamps[hour].min(stamp);
                        let name = PeriodName {
                            start: wall_hour,
                            stamp: older,
                        };
                        deletions.push(period_name(Period::Hour, name));
                    }
                    found.hour_files[hour] = true;
                    hour_stamps[hour] = hour_stamps[hour].max(stamp);
                }
                Ok(FileName::Day { stamp, .. }) => {
                    if let Some(other) = day_stamp
                        && deletions.len() < deletions.capacity()
                    {
                        let name = PeriodName {
                            start: day_number,
                            stamp: stamp.min(other),
                        };
                        deletions.push(period_name(Period::Day, name));
                    }
                    found.day_file = true;
                    day_stamp = Some(day_stamp.map_or(stamp, |other: u64| other.max(stamp)));
                }
                Ok(FileName::Open { .. }) | Err(_) => {}
            }
        })?;
        self.listed(Ok(listed));
        for index in 0..self.deletions.len() {
            let name = self.deletions[index];
            remove_noted(&self.root, &self.shared, &day, &name, &mut self.notices);
        }
        self.day_found_check(&day, (day_number, hour_stamps, day_stamp), &mut found)?;
        Ok(found)
    }

    /// Notes in `found` which hours of `day`, and whether the day, need a file, where their files
    /// are stamped `hour_stamps` and `day_stamp`. A file another version wrote is deleted where
    /// what it was made from is all there. One that is all that is left stays, for the version that
    /// reads it, and so does its day's.
    fn day_found_check(
        &mut self,
        day: &Directory,
        (day_number, hour_stamps, day_stamp): (u64, [u64; 24], Option<u64>),
        found: &mut DayFound,
    ) -> io::Result<()> {
        let mut others = [None; 24];
        for (place, stamp) in hour_stamps.into_iter().enumerate() {
            if !found.hour_files[place] {
                continue;
            }
            let name = day_hour_name(day_number, place, stamp);
            if period_ours(day, Period::Hour, name) {
                found.hour_stamp_max = found.hour_stamp_max.max(stamp.max(1));
            } else {
                others[place] = Some(stamp);
            }
        }
        let mut others_left = false;
        if others.iter().any(Option::is_some) {
            let whole = self.hours_whole(day, day_number, &others)?;
            for (place, stamp) in others.into_iter().enumerate() {
                let Some(stamp) = stamp else {
                    continue;
                };
                if whole[place] {
                    let name = day_hour_name(day_number, place, stamp);
                    self.period_remove(day, Period::Hour, name);
                    found.hour_files[place] = false;
                } else {
                    others_left = true;
                }
            }
        }
        if let Some(stamp) = day_stamp {
            let name = PeriodName {
                start: day_number,
                stamp,
            };
            if !others_left && !period_ours(day, Period::Day, name) {
                self.period_remove(day, Period::Day, name);
                found.day_file = false;
            }
        }
        // A day built without the hours this version cannot read would hide them from the next.
        found.day_file |= others_left;
        Ok(())
    }

    /// Deletes the file `name` of `period` in `day`, and reports a deletion that fails.
    fn period_remove(&mut self, day: &Directory, period: Period, name: PeriodName) {
        let name = period_name(period, name);
        remove_noted(&self.root, &self.shared, day, &name, &mut self.notices);
    }

    /// The directory of `day`, made, and the recording's directory synced, where it is new.
    fn day_directory(&mut self, day: u64) -> io::Result<Directory> {
        let date = date_name(day);
        match self.root.make_directory(&date) {
            Ok(()) => self.day_sync_pending = true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        // A retry can find the directory even if the previous sync failed.
        if self.day_sync_pending {
            sync_noted(&self.root, &mut self.notices)?;
            self.day_sync_pending = false;
        }
        self.root.open_directory(&date)
    }

    /// Deletes the temporary file `name` of a seal or a build that failed, and reports a
    /// deletion that fails, which the next start's deletes again, so the failure the seal or
    /// build reports is its own.
    fn temporary_delete(&mut self, name: &Name) {
        remove_noted(
            &self.root,
            &self.shared,
            &self.open,
            name,
            &mut self.notices,
        );
    }

    /// Deletes `name` from `open/` where it is there.
    fn remove_quietly(&self, name: &Name) -> io::Result<()> {
        match self.open.remove(name) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn listed(&mut self, listed: io::Result<Listed>) {
        match listed {
            Ok(listed) => {
                if listed.past_bound {
                    self.notice(Notice::ListingPastBound);
                }
                self.foreign = self.foreign.strict_add(listed.not_text);
            }
            Err(error) => self.notice(Notice::Failed {
                step: PassStep::Listing,
                error: error.kind(),
            }),
        }
    }

    fn notice(&mut self, notice: Notice) {
        notice_push(&mut self.notices, notice);
    }

    /// Reports what a build of `period` starting at `start` left out, where it left out any.
    fn left_out_noted(&mut self, period: Period, start: u64, left_out: LeftOut) {
        if left_out != LeftOut::default() {
            self.notice(Notice::BuildLeftOut {
                period,
                start,
                left_out,
            });
        }
    }
}

fn notice_push(notices: &mut Vec<Notice>, notice: Notice) {
    if notices.len() < NOTICES_MAX.strict_sub(1) {
        notices.push(notice);
    } else if notices.last() != Some(&Notice::NoticesDropped) {
        notices.push(Notice::NoticesDropped);
    }
}

fn sync_noted(directory: &Directory, notices: &mut Vec<Notice>) -> io::Result<()> {
    if directory.sync()? == Synced::Plain {
        notice_push(notices, Notice::PlainSync);
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(())
}

/// Deletes `name` from `directory`, and where the disk is too full to, deletes the reserve of
/// `root` and tries once more. A failure is reported.
fn remove_noted(
    root: &Directory,
    shared: &Shared,
    directory: &Directory,
    name: &Name,
    notices: &mut Vec<Notice>,
) -> Removal {
    let removed = space::remove_with_reserve(root, shared, || directory.remove(name));
    if let Err(error) = removed {
        if error.kind() == io::ErrorKind::NotFound {
            return Removal::Absent;
        }
        notice_push(
            notices,
            Notice::Failed {
                step: PassStep::Delete,
                error: error.kind(),
            },
        );
        return Removal::Kept;
    }
    Removal::Removed
}

/// What a day's directory holds, for the search of a start.
struct DayFound {
    minute_stamps: [u64; 24],
    hour_files: [bool; 24],
    /// The largest stamp of the day's hour files, zero where it has none.
    hour_stamp_max: u64,
    day_file: bool,
}

/// Keeps `input` among the first `room` inputs in the build's order that `kept` holds, giving
/// whether an input was left out past the bound: `input` itself, or the last of `kept`, which it
/// replaces.
fn inputs_keep(kept: &mut Vec<(InputKey, Name)>, room: usize, input: (InputKey, Name)) -> bool {
    assert!(room <= kept.capacity());
    if kept.len() < room {
        kept.push(input);
        return false;
    }
    let last = kept
        .iter()
        .enumerate()
        .max_by_key(|&(_, &(key, _))| key)
        .map(|(index, _)| index);
    if let Some(last) = last
        && input.0 < kept[last].0
    {
        kept[last] = input;
    }
    true
}

/// The wall hour of `now`, in hours since the epoch, UTC.
fn wall_hour(now: &ClockReading) -> u64 {
    now.wall_ns / NANOSECONDS_PER_SECOND / SECONDS_PER_HOUR
}

/// What names the hour file stamped `stamp` of the hour `place` of day `day_number`.
fn day_hour_name(day_number: u64, place: usize, stamp: u64) -> PeriodName {
    PeriodName {
        start: day_number
            .strict_mul(HOURS_PER_DAY)
            .strict_add(u64_from_usize(place)),
        stamp,
    }
}

/// Whether the file `name` of `period` in `day` is of this version of the format. So is one that
/// does not open or read now, since that says nothing of it.
fn period_ours(day: &Directory, period: Period, name: PeriodName) -> bool {
    let mut magic = [0_u8; 8];
    let read = day
        .open_regular(&period_name(period, name))
        .and_then(|file| file.read_exact_at(&mut magic, 0));
    match read {
        Ok(()) => magic == period.magic(),
        Err(error) => error.kind() != io::ErrorKind::UnexpectedEof,
    }
}

/// The wall day of the hour or day file of `period` starting at `start`.
fn period_day(period: Period, start: u64) -> u64 {
    match period {
        Period::Hour => start / HOURS_PER_DAY,
        Period::Day => start,
    }
}
