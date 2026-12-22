//! Reconcile one creation. Observation clocks bracket the lifetime.
//! A wall clock alone cannot prove containment across sleep or a clock adjustment.
use std::num::NonZeroU64;

use super::{Observation, Place, ProcessIdentity, Record, Refusal};
use crate::exit::{ExitCPU, ExitEvidence};
use crate::second::{Absence, Attribution, PROCESS_READINGS, SYSTEM_NS, Tick, USER_NS, Usage};

/// Lifetime counters belong to the process. Even a verified remainder cannot be
/// assigned to an individual second, executable or App.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LifetimeCPU {
    /// An exit for this creation, including one after it changed programs and one only
    /// its watch names after the identity read at exit failed.
    pub exited: bool,
    pub start_awake_ns: Option<u64>,
    pub exit_awake_ns: Option<u64>,
    pub user: Counter,
    pub system: Counter,
    pub partial: bool,
    pub conflict: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counter {
    /// The one final reading, even if the selection cuts the lifetime.
    pub lifetime_ns: Option<u64>,
    /// What an earlier read saw when the final read failed. The paired user and system
    /// readings give a lower bound for this process alone. Neither contributes to rates,
    /// unplaced CPU or App totals.
    pub minimum_ns: Option<u64>,
    /// Changes with both ends and ownership established inside the selection.
    pub located_ns: Option<u64>,
    /// Only when the recording brackets the lifetime and changes do not overlap.
    pub unplaced_ns: Option<u64>,
    pub measured: u64,
    pub unavailable: u64,
    pub conflict: bool,
}

pub(super) struct Focus {
    boot: u128,
    identity: ProcessIdentity,
    work: LifetimeCPU,
    matched: bool,
    exit_tick: Option<u64>,
    verified: bool,
    first_sample: Option<u64>,
    latest_sample: Option<u64>,
    latest_change_start: Option<u64>,
    first_run: Option<[u8; 16]>,
    intervals: Vec<([u8; 16], u64, u64)>,
    current: Option<([u8; 16], Tick)>,
    /// The tick just before the current one, where the selection holds both.
    before: Option<Tick>,
    span_start: u64,
    last_sample: Option<([u8; 16], Tick)>,
}

impl Focus {
    pub(super) fn new(boot: u128, identity: &ProcessIdentity) -> Self {
        Self {
            boot,
            identity: *identity,
            work: LifetimeCPU::default(),
            matched: false,
            exit_tick: None,
            verified: false,
            first_sample: None,
            latest_sample: None,
            latest_change_start: None,
            first_run: None,
            intervals: Vec::new(),
            current: None,
            before: None,
            span_start: 0,
            last_sample: None,
        }
    }

    /// A row without a kernel ID belongs to the creation only through the exit's watch,
    /// which the file accepts only beside an identity it could not read.
    pub(super) fn takes(
        &self,
        place: &Place,
        identity: &ProcessIdentity,
        watched: Option<NonZeroU64>,
    ) -> bool {
        if self.boot != place.boot {
            return false;
        }

        if identity.unique_id == 0 {
            watched.is_some_and(|watched| watched.get() == self.identity.unique_id)
        } else {
            self.identity.unique_id == identity.unique_id
        }
    }

    pub(super) fn tick(&mut self, place: &Place, tick: &Tick) {
        if place.boot != self.boot {
            return;
        }

        self.before = self
            .current
            .replace((place.run, *tick))
            .filter(|(run, prior)| *run == place.run && adjacent(prior, tick))
            .map(|(_, prior)| prior);
        if self.before.is_none() {
            self.span_start = tick.awake_ns;
        }
    }

    /// A named start or exec shows which program the creation ran, so it can select the
    /// lifetime. It is neither a row nor a sample and leaves every counter alone.
    pub(super) fn image_start(&mut self, identity: &ProcessIdentity, matched: bool) {
        let start = (identity.start_awake_ns != 0).then_some(identity.start_awake_ns);
        if self.agrees(identity, start) {
            self.matched |= matched;
        }
    }

    /// Whether evidence agrees with the selected creation. Evidence that contradicts it is a
    /// conflict and selects nothing.
    fn agrees(&mut self, identity: &ProcessIdentity, start: Option<u64>) -> bool {
        let work = &mut self.work;
        // A watch names a creation. Its PID must still agree with the one selected.
        if identity.pid != self.identity.pid
            || identity.unique_id == 0 && identity.pid <= 0
            || start.is_some_and(|start| {
                self.identity.start_awake_ns != 0 && self.identity.start_awake_ns != start
                    || work.start_awake_ns.is_some_and(|known| known != start)
            })
        {
            work.conflict = true;
            return false;
        }

        if let Some(start) = start {
            work.start_awake_ns = Some(start);
        }
        true
    }

    pub(super) fn observe(&mut self, row: &Observation, matched: bool) -> Result<bool, Refusal> {
        // A contradicting row still selects, so its conflict reaches the user.
        self.matched |= matched;
        let identity = row.identity;
        let start = match &row.record {
            Record::Exit {
                evidence: Some(exit),
                ..
            } => match exit.cpu {
                ExitCPU::Verified(cpu) => cpu.start_awake_ns,
                ExitCPU::Minimum { .. } | ExitCPU::Unavailable(_) => None,
            },
            _ => None,
        }
        .or_else(|| (identity.start_awake_ns != 0).then_some(identity.start_awake_ns));
        if !self.agrees(&identity, start) {
            return Ok(false);
        }

        let work = &mut self.work;
        let run = *self.first_run.get_or_insert(row.place.run);
        if run != row.place.run || identity.pid_version != self.identity.pid_version || !matched {
            work.partial = true;
        }

        match &row.record {
            Record::Exit { evidence, .. } => {
                if self.exit_tick.replace(row.continuous_ns).is_some() {
                    work.conflict = true;
                }
                if let Some(exit) = evidence {
                    work.exit(exit, self.span_start, row.awake_ns, self.verified);
                    self.verified |= matches!(exit.cpu, ExitCPU::Verified(_));
                }
            }
            Record::Sample {
                usage,
                attribution,
                invalid_cpu,
            } => {
                let owned = matched && *attribution == Attribution::App;
                self.sample(usage, owned, *invalid_cpu)?;
            }
        }

        Ok(true)
    }

    fn sample(
        &mut self,
        usage: &Usage<PROCESS_READINGS>,
        owned: bool,
        invalid: [bool; 2],
    ) -> Result<(), Refusal> {
        let Some((run, tick)) = self.current else {
            unreachable!("a process row belongs to the tick being read");
        };
        self.first_sample = Some(
            self.first_sample
                .map_or(tick.awake_ns, |first| first.min(tick.awake_ns)),
        );
        self.latest_sample = Some(
            self.latest_sample
                .map_or(tick.continuous_ns, |last| last.max(tick.continuous_ns)),
        );
        let previous = self.last_sample.replace((run, tick));
        // A first sample can only change since the tick before it, and is invalid unless the
        // process started after that tick.
        let since = match previous {
            Some((prior_run, prior)) => {
                (run == prior_run && adjacent(&prior, &tick)).then_some(prior)
            }
            None => self.before,
        };
        let follows = since.is_some();
        let measured = usage.has(USER_NS) || usage.has(SYSTEM_NS);
        if measured && let Some(prior) = since {
            self.sample_interval(run, &prior, &tick);
        }
        let work = &mut self.work;
        if measured
            && let Some((prior_run, prior)) = previous
            && run == prior_run
            && (tick.tick <= prior.tick
                || tick
                    .continuous_ns
                    .checked_sub(prior.continuous_ns)
                    .is_none_or(|duration| duration < tick.elapsed_ns.unwrap_or_default()))
        {
            work.conflict = true;
        }
        if !owned || previous.is_some() && !follows {
            work.partial = true;
        }

        for (field, counter) in [(USER_NS, &mut work.user), (SYSTEM_NS, &mut work.system)] {
            counter.sample(
                usage,
                field,
                previous.is_none(),
                follows && owned && !invalid[field],
            )?;
        }

        Ok(())
    }

    /// Keeps the span from `prior` to `tick` of `run`, over which a sample gave a change.
    fn sample_interval(&mut self, run: [u8; 16], prior: &Tick, tick: &Tick) {
        // The collector holds the recording lock across each run, so intervals
        // from distinct runs on one boot can never intersect.
        if let Some((last, _, end)) = self.intervals.last_mut()
            && *last == run
        {
            *end = tick.continuous_ns;
        } else {
            self.intervals
                .push((run, prior.continuous_ns, tick.continuous_ns));
        }
        self.latest_change_start = Some(
            self.latest_change_start
                .map_or(prior.awake_ns, |latest| latest.max(prior.awake_ns)),
        );
    }

    pub(super) fn finish(mut self, sampled: &mut super::SampledCPU) -> Option<LifetimeCPU> {
        if !self.matched {
            return None;
        }

        let work = &mut self.work;
        work.exited = self.exit_tick.is_some();
        self.intervals.sort_unstable_by_key(|&(_, start, _)| start);
        if self.intervals.windows(2).any(|pair| pair[0].2 > pair[1].1) {
            work.conflict = true;
            work.discard_placement(sampled);
        }
        if self
            .latest_sample
            .zip(self.exit_tick)
            .is_some_and(|(latest, exit)| latest > exit)
        {
            work.conflict = true;
        }
        if let Some(exit) = work.exit_awake_ns
            && (self.latest_change_start.is_some_and(|start| start > exit)
                || work.start_awake_ns.is_some_and(|start| start > exit))
        {
            work.conflict = true;
            work.discard_placement(sampled);
        }
        // The batch clock precedes the sweep. A birth just after that clock is possible.
        if self
            .first_sample
            .zip(work.start_awake_ns)
            .is_some_and(|(first, start)| first < start)
        {
            work.partial = true;
        }

        let bracketed = !work.partial && !work.conflict;
        for counter in [&mut work.user, &mut work.system] {
            counter.finish(bracketed);
            work.conflict |= counter.conflict;
            work.partial |= counter.unplaced_ns.is_none();
        }
        // Any second exit, such as a verified one beside a minimum, is a conflict. Never
        // show a minimum from conflicting evidence, nor one counter's minimum without its pair.
        if work.conflict {
            work.user.minimum_ns = None;
            work.system.minimum_ns = None;
        }

        Some(self.work)
    }
}

pub(super) fn adjacent(prior: &Tick, tick: &Tick) -> bool {
    prior.tick.checked_add(1) == Some(tick.tick)
        && prior.awake_ns <= tick.awake_ns
        && tick.elapsed_ns.is_some_and(|elapsed| {
            elapsed > 0 && prior.continuous_ns.checked_add(elapsed) == Some(tick.continuous_ns)
        })
}

impl LifetimeCPU {
    fn discard_placement(&mut self, sampled: &mut super::SampledCPU) {
        for counter in [&mut self.user, &mut self.system] {
            counter.unavailable = counter.unavailable.strict_add(counter.measured);
            counter.measured = 0;
            counter.located_ns = None;
        }

        *sampled = super::SampledCPU {
            unavailable: sampled.unavailable.strict_add(sampled.measured),
            ..super::SampledCPU::default()
        };
    }

    fn exit(&mut self, evidence: &ExitEvidence, span_start: u64, observed: u64, verified: bool) {
        if let Ok(exit) = evidence.exit_awake_ns {
            self.exit_awake_ns = Some(exit);
        }
        match evidence.cpu {
            ExitCPU::Verified(cpu) => {
                // A second reading cannot fill in a counter that overflowed in the first.
                // Keep the pair only if the two readings agree, including missing counters.
                if verified {
                    if (self.user.lifetime_ns, self.system.lifetime_ns)
                        != (cpu.user_ns, cpu.system_ns)
                    {
                        self.user.lifetime_ns = None;
                        self.system.lifetime_ns = None;
                    }
                } else {
                    self.user.lifetime_ns = cpu.user_ns;
                    self.system.lifetime_ns = cpu.system_ns;
                }
            }
            ExitCPU::Minimum {
                user_ns, system_ns, ..
            } => {
                self.user.minimum(user_ns);
                self.system.minimum(system_ns);
            }
            ExitCPU::Unavailable(_) => {}
        }

        if self.start_awake_ns.is_none_or(|start| start < span_start)
            || self.exit_awake_ns.is_none_or(|exit| exit > observed)
        {
            self.partial = true;
        }
    }
}

impl Counter {
    /// Two different minimums for one creation conflict.
    fn minimum(&mut self, value: u64) {
        self.conflict |= self.minimum_ns.is_some_and(|known| known != value);
        self.minimum_ns = Some(value);
    }

    fn sample(
        &mut self,
        usage: &Usage<PROCESS_READINGS>,
        field: usize,
        first: bool,
        located: bool,
    ) -> Result<(), Refusal> {
        if !usage.has(field) {
            let absence = usage.absences[field];
            self.conflict |= matches!(absence, Some(Absence::WentBack | Absence::OtherCreation));
            if !first || absence != Some(Absence::NoBaseline) {
                self.unavailable = self.unavailable.strict_add(1);
            }
        } else if located {
            let value = u64::try_from(usage.values[field]).map_err(|_| Refusal)?;
            self.located_ns = Some(
                self.located_ns
                    .unwrap_or_default()
                    .checked_add(value)
                    .ok_or(Refusal)?,
            );
            self.measured = self.measured.strict_add(1);
        } else {
            self.unavailable = self.unavailable.strict_add(1);
        }

        Ok(())
    }

    fn finish(&mut self, bracketed: bool) {
        if let (Some(total), Some(minimum)) = (self.lifetime_ns, self.minimum_ns) {
            self.conflict |= minimum > total;
        }
        // The last reading includes every change located before it.
        if let (Some(located), Some(minimum)) = (self.located_ns, self.minimum_ns) {
            self.conflict |= located > minimum;
        }
        if let Some(total) = self.lifetime_ns {
            let remainder = total.checked_sub(self.located_ns.unwrap_or_default());
            self.conflict |= remainder.is_none();
            if bracketed && !self.conflict && self.unavailable == 0 {
                self.unplaced_ns = remainder;
            }
        }
    }
}
