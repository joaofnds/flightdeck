use std::fmt;
use std::io;
use std::time::Duration;

use collector::clock::Timebase;
use collector::collector::ReadTimes;
use collector::cost::thread_cpu_ns;

use super::TickRecorded;

/// Keep raw clock readings until a tick slips. One line then takes one queue
/// slot even if several deadlines passed during the same read.
pub(super) struct Timing<Now> {
    pub now: Now,
    pub start: u64,
    pub end: u64,
    cpu_start_ns: io::Result<u64>,
    pub read_end: u64,
    pub fill_start: u64,
    pub fill_end: u64,
    pub append_start: u64,
    pub append_end: u64,
    pub submit: Option<u64>,
}

impl<Now: FnMut() -> u64> Timing<Now> {
    pub(super) fn start(mut now: Now) -> Self {
        Self {
            start: now(),
            now,
            end: 0,
            cpu_start_ns: thread_cpu_ns(),
            read_end: 0,
            fill_start: 0,
            fill_end: 0,
            append_start: 0,
            append_end: 0,
            submit: None,
        }
    }

    pub(super) fn report(
        &self,
        timebase: Timebase,
        requested: u64,
        recorded: &TickRecorded,
        late: Duration,
        read: &ReadTimes,
        emit: impl FnOnce(fmt::Arguments<'_>),
    ) -> io::Result<()> {
        let TickRecorded { tick, following } = *recorded;
        if following == requested + 1 {
            return Ok(());
        }

        let nanoseconds = |ticks| {
            timebase
                .checked_nanoseconds(ticks)
                .ok_or(io::ErrorKind::InvalidData)
        };
        let cpu_end_ns = thread_cpu_ns();
        let cpu = fmt::from_fn(|out| match (&self.cpu_start_ns, &cpu_end_ns) {
            (Ok(start), Ok(end)) if end >= start => write!(out, "{}", end - start),
            _ => out.write_str("unavailable"),
        });
        let submit = optional_time(self.submit.map(nanoseconds).transpose()?);
        let timer = optional_time(read.timer_late.map(nanoseconds).transpose()?);
        let poll = optional_time(
            read.timer_late
                .map(|_| nanoseconds(read.poll_wait))
                .transpose()?,
        );

        emit(format_args!(
            "collector: missed deadline requested={requested} tick={tick} following={following} \
             missed_before={} missed_after={} late_ns={} active_ns={} cpu_ns={cpu} \
             timer_late_ns={timer} poll_wait_ns={poll} read_ns={} \
             sweep_ns={} events_ns={} coalitions_ns={} smc_ns={} tracker_wait_ns={} \
             prepare_ns={} fill_ns={} reporting_ns={} append_ns={} \
             after_append_ns={} submit_ns={submit}",
            tick - requested,
            following - tick - 1,
            late.as_nanos(),
            nanoseconds(self.end - self.start)?,
            nanoseconds(self.read_end - self.start)?,
            nanoseconds(read.sweep)?,
            nanoseconds(read.events)?,
            nanoseconds(read.coalitions)?,
            nanoseconds(read.smc)?,
            nanoseconds(read.tracker_wait)?,
            nanoseconds(self.fill_start - self.read_end)?,
            nanoseconds(self.fill_end - self.fill_start)?,
            nanoseconds(self.append_start - self.fill_end)?,
            nanoseconds(self.append_end - self.append_start)?,
            nanoseconds(self.end - self.append_end)?,
        ));

        Ok(())
    }
}

fn optional_time(ns: Option<u64>) -> impl fmt::Display {
    fmt::from_fn(move |out| match ns {
        Some(ns) => write!(out, "{ns}"),
        None => out.write_str("none"),
    })
}

#[cfg(test)]
mod tests;
