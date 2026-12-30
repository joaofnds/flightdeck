//! Keep the CPU readings made under the tracker lock in memory until shutdown.
use collector::benchmark::{Children, Cut, Meter, REPORT, Workload};
use collector::collector::Collector;
use collector::network::Network;
use recording_files::directory::Directory;
use recording_files::names::Name;
use std::fs::File;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

// ChildBuild checks for a stop before each spawn. A builder can run
// entirely between meter polls, so record even a short attempt.
static BUILDER: AtomicBool = AtomicBool::new(false);

pub(super) fn builder_stopped() -> bool {
    let stopped = crate::stop::Stop::requested();
    if !stopped {
        BUILDER.store(true, Ordering::Relaxed);
    }
    stopped
}

pub(super) struct Trial {
    pub workload: Workload,
    output: io::BufWriter<File>,
    ticks: Vec<Tick>,
}

struct Tick {
    number: u64,
    wall: u64,
    total: u64,
    injected: u64,
    drops: u64,
    network_query: bool,
    cut: Cut,
}

impl Trial {
    pub(super) fn start(
        collector: &mut Collector,
        root: &Directory,
        workload: Workload,
        helper: u32,
    ) -> io::Result<Self> {
        let recorder = std::process::id();
        let meter = Meter::new(
            i32::try_from(recorder).map_err(io::Error::other)?,
            i32::try_from(helper).map_err(io::Error::other)?,
        )?;
        collector.measure_history(meter);
        let mut output = root.create_file(&Name::text(REPORT))?;
        writeln!(output, "{recorder} {helper}")?;
        Ok(Self {
            workload,
            output: io::BufWriter::new(output),
            ticks: Vec::with_capacity(collector::benchmark::TICKS_MAX),
        })
    }

    pub(super) fn submitted(
        &mut self,
        collector: &mut Collector,
        tick: u64,
        wall_ns: u64,
        network: Option<&Network>,
    ) -> io::Result<()> {
        let cut = collector
            .take_history_cut()
            .ok_or(io::ErrorKind::InvalidData)?;
        let stream = collector
            .event_interval()
            .ok_or(io::ErrorKind::InvalidData)?;
        if self.ticks.len() >= collector::benchmark::TICKS_MAX {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.ticks.push(Tick {
            number: tick,
            wall: wall_ns / 1_000_000_000,
            total: stream.through - stream.before,
            injected: collector.history_injected(),
            drops: stream.dropped_starts + stream.dropped_execs + stream.dropped_exits,
            network_query: Network::completed_at(network, tick),
            cut,
        });
        Ok(())
    }

    pub(super) fn finish(self, collector: &Collector) -> io::Result<()> {
        // A final listing can start after the last cut. Drop's bounded wait
        // does not guarantee its CPU will reach the parent's lifetime total.
        if !matches!(
            collector::benchmark::children_at_cut(collector.footprints.as_ref())?,
            Children::Reaped(_)
        ) {
            return Err(io::Error::other(
                "footprint listing still pending at shutdown",
            ));
        }
        let mut output = self.output;
        writeln!(output, "builder {}", BUILDER.load(Ordering::Relaxed))?;
        for tick in self.ticks {
            write!(
                output,
                "{} {} {} {} {} {}",
                tick.number,
                tick.wall,
                tick.total,
                tick.injected,
                tick.drops,
                u8::from(tick.network_query)
            )?;
            for sample in [tick.cut.before, tick.cut.after] {
                write!(
                    output,
                    " {} {} {} {} {}",
                    sample.start, sample.end, sample.recorder, sample.helper, sample.cycles
                )?;
            }
            write!(output, " ")?;
            match tick.cut.children {
                Children::Reaped(cpu) => writeln!(output, "{cpu}")?,
                Children::Live {
                    pid,
                    reaped,
                    listed,
                    resting,
                } => writeln!(output, "live {pid} {reaped} {listed} {}", u8::from(resting))?,
                Children::Pending => writeln!(output, "pending")?,
            }
        }
        output.flush()
    }
}
