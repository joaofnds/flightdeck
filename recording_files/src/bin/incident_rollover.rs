//! Compare exact readings and ten-second spans across a minute rollover.
//! `incident_rollover --fixture` uses private recordings of open file counts and CPU usage.
//! `incident_rollover --directory PATH --to SECOND` reads an existing recording. End is exclusive.
//! The exact control covers the whole ten-second spans that start inside the requested hour.
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;

use recording_files::level::Level;
use recording_files::lines::Line;
use recording_files::names::WALL_DAY_END;
use recording_files::period::Period;
use recording_files::read::{Gap, High, Points, Reader};

#[cfg(any(test, feature = "fixtures"))]
#[path = "incident_rollover/fixture.rs"]
mod fixture;

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).take(5).collect();
    let mut output = io::stdout().lock();
    match arguments.as_slice() {
        #[cfg(any(test, feature = "fixtures"))]
        [flag] if flag == "--fixture" => {
            for trial in [&fixture::OPEN_FILES, &fixture::CPU] {
                let [open, repeated, sealed, reopened] = trial.run()?;
                open.report("open", &mut output)?;
                repeated.report("open-warm", &mut output)?;
                sealed.report("sealed", &mut output)?;
                reopened.report("sealed-fresh", &mut output)?;
            }
        }
        [directory, path, to, end] if directory == "--directory" && to == "--to" => {
            let second = end
                .to_str()
                .ok_or_else(usage)?
                .parse()
                .map_err(|_| usage())?;
            compare(&mut Reader::new(), Path::new(path), second, OPEN_FILES)?
                .report("recording", &mut output)?;
        }
        _ => return Err(usage()),
    }
    Ok(())
}

fn usage() -> io::Error {
    io::Error::other(
        "usage: incident_rollover --directory PATH --to SECOND | --fixture (features: fixtures)",
    )
}

const HOUR_SECONDS: u64 = 3_600;

#[derive(Clone, Copy)]
struct Probe {
    line: Line,
    exact_pixels: u32,
    summary_pixels: u32,
}

const OPEN_FILES: Probe = Probe {
    line: Line::OpenFiles,
    exact_pixels: 600,
    summary_pixels: 300,
};

fn compare(reader: &mut Reader, path: &Path, end: u64, probe: Probe) -> io::Result<Comparison> {
    if !(HOUR_SECONDS..=WALL_DAY_END * Period::Day.seconds()).contains(&end) {
        return Err(usage());
    }
    let mut points = Points::new(&[probe.line]);
    let aligned = end.div_ceil(10).strict_mul(10);
    // Keep the control read from warming or invalidating the summary reader's cache.
    Reader::new()
        .read(
            path,
            aligned - HOUR_SECONDS..aligned,
            probe.exact_pixels,
            &mut points,
        )
        .map_err(|error| io::Error::other(format!("exact read: {error:?}")))?;
    assert_eq!(points.level(), Level::Second);
    let ticks = points.count();
    let exact_gaps = points.gaps().to_vec();
    let (expected, readings) = compare_exact(&points, probe.line);

    reader
        .read(
            path,
            end - HOUR_SECONDS..end,
            probe.summary_pixels,
            &mut points,
        )
        .map_err(|error| io::Error::other(format!("summary read: {error:?}")))?;
    assert_eq!(points.level(), Level::TenSeconds);
    let mut observed = BTreeMap::new();
    for index in 0..points.count() {
        let span = Span {
            ticks: points.ticks(index),
            mean: points.value(index, probe.line),
            peak: points.high(index, probe.line),
        };
        let previous = observed.insert(points.wall_second(index), span);
        assert!(previous.is_none());
    }
    Ok(Comparison {
        probe,
        end,
        ticks,
        readings,
        exact_gaps,
        expected,
        observed,
        summary_gaps: points.gaps().to_vec(),
    })
}

// Derive the reference directly from tick timestamps and values, without the summary builder.
fn compare_exact(points: &Points, line: Line) -> (BTreeMap<u64, Span>, usize) {
    let mut spans = BTreeMap::<u64, Span>::new();
    let mut values = BTreeMap::<u64, Vec<f64>>::new();
    let mut readings = 0_usize;
    for index in 0..points.count() {
        let name = points.place(index).name();
        let start = name.wall_second - name.wall_second % 10;
        let span = spans.entry(start).or_default();
        span.ticks = span.ticks.strict_add(1);
        let Some(value) = points.value(index, line) else {
            continue;
        };
        readings = readings.strict_add(1);
        values.entry(start).or_default().push(value);
        if span.peak.is_none_or(|peak| value > peak.value) {
            span.peak = Some(High { value, name });
        }
    }
    for (start, values) in values {
        let count = values.iter().fold(0.0, |count, _| count + 1.0);
        spans.entry(start).or_default().mean = Some(values.iter().sum::<f64>() / count);
    }
    (spans, readings)
}

struct Comparison {
    probe: Probe,
    end: u64,
    ticks: usize,
    readings: usize,
    exact_gaps: Vec<Gap>,
    expected: BTreeMap<u64, Span>,
    observed: BTreeMap<u64, Span>,
    summary_gaps: Vec<Gap>,
}

#[derive(Debug, Default, PartialEq)]
struct Span {
    ticks: u64,
    mean: Option<f64>,
    peak: Option<High>,
}

impl Comparison {
    fn report(&self, stage: &str, output: &mut impl Write) -> io::Result<()> {
        writeln!(
            output,
            "{stage} line={:?} window={}..{} pixels={}/{} \
             ticks={} readings={} expected={} observed={} exact_gaps={:?} summary_gaps={:?} \
             values=mean/peak@second/ticks",
            self.probe.line,
            self.end - HOUR_SECONDS,
            self.end,
            self.probe.exact_pixels,
            self.probe.summary_pixels,
            self.ticks,
            self.readings,
            self.expected.len(),
            self.observed.len(),
            self.exact_gaps,
            self.summary_gaps
        )?;
        for (start, span) in &self.expected {
            let observed = self.observed.get(start);
            writeln!(
                output,
                "{start} expected={} observed={} equal={}",
                report_value(Some(span)),
                report_value(observed),
                Some(span) == observed
            )?;
            if let Some(other) = observed
                && let (Some(left), Some(right)) = (&span.peak, &other.peak)
                && left.name != right.name
            {
                writeln!(
                    output,
                    "  peak identities {:?} vs {:?}",
                    left.name, right.name
                )?;
            }
        }
        for (start, span) in &self.observed {
            if !self.expected.contains_key(start) {
                writeln!(
                    output,
                    "{start} expected=missing observed={} equal=false",
                    report_value(Some(span))
                )?;
            }
        }
        Ok(())
    }
}

fn report_value(span: Option<&Span>) -> String {
    let Some(span) = span else {
        return "missing".to_owned();
    };
    match (span.mean, &span.peak) {
        (Some(mean), Some(peak)) => {
            format!(
                "{mean}/{}@{}/{}",
                peak.value, peak.name.wall_second, span.ticks
            )
        }
        _ => format!("{span:?}"),
    }
}

#[cfg(test)]
mod tests {
    use recording_files::read::{High, ReadingName};

    #[test]
    fn report_marks_a_missing_span_even_when_the_reader_reports_no_gap() {
        // Supply a known peak and an empty summary to exercise the report independently
        // of which spans the reader currently returns while the files are open.
        let span = super::Span {
            ticks: 10,
            mean: Some(4.0),
            peak: Some(High {
                value: 7.0,
                name: ReadingName {
                    wall_second: 105,
                    run: [1; 16],
                    part: 0,
                    tick: 5,
                },
            }),
        };
        let comparison = super::Comparison {
            probe: super::OPEN_FILES,
            end: 3_600,
            ticks: 10,
            readings: 10,
            exact_gaps: Vec::new(),
            expected: [(100, span)].into(),
            observed: super::BTreeMap::new(),
            summary_gaps: Vec::new(),
        };
        let mut output = Vec::new();
        comparison.report("control", &mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("expected=1 observed=0 exact_gaps=[] summary_gaps=[]"));
        assert!(output.contains("100 expected=4/7@105/10 observed=missing equal=false"));
    }

    #[test]
    fn exact_ticks_recover_five_spans_before_and_after_sealing() {
        // Goal: a chart cannot lose the previous minute while the sealer waits.
        // Method: compare both widths with known peaks through a warm read and a reopen.
        let answers = super::fixture::OPEN_FILES.run().unwrap();

        for comparison in answers {
            assert_eq!(comparison.readings, 44);
            assert!(comparison.summary_gaps.is_empty());
            assert_eq!(comparison.expected, comparison.observed);
            assert_eq!(comparison.ticks, 44);
            assert!(comparison.exact_gaps.is_empty());
            let spans: Vec<_> = comparison
                .expected
                .iter()
                .map(|(start, span)| {
                    let peak = span.peak.unwrap();
                    assert_eq!(peak.name.run, [1; 16]);
                    assert_eq!(peak.name.part, u32::from(peak.name.tick >= 40));
                    assert_eq!(peak.name.wall_second, 1_800_000_020 + peak.name.tick);
                    (
                        *start,
                        span.ticks,
                        span.mean.unwrap(),
                        peak.value,
                        peak.name.tick,
                    )
                })
                .collect();
            assert_eq!(
                spans,
                [
                    (1_800_000_020, 10, 55.5, 110.0, 9),
                    (1_800_000_030, 10, 65.5, 120.0, 19),
                    (1_800_000_040, 10, 75.5, 130.0, 29),
                    (1_800_000_050, 10, 85.5, 140.0, 39),
                    (1_800_000_060, 4, 92.5, 144.0, 43),
                ]
            );
        }
    }

    #[test]
    fn nine_cpu_spans_include_the_previous_minute_and_exclude_the_missing_baseline() {
        // Goal: a missing CPU baseline cannot hide the first span or introduce a zero.
        // Method: compare each span against exact ticks and a known interior peak.
        let answers = super::fixture::CPU.run().unwrap();

        for comparison in answers {
            assert_eq!(comparison.ticks, 90);
            assert_eq!(comparison.readings, 89);
            assert!(comparison.exact_gaps.is_empty());
            assert!(comparison.summary_gaps.is_empty());
            assert_eq!(comparison.expected.len(), 9);
            assert_eq!(comparison.expected, comparison.observed);
            for span in 0..9_u32 {
                let start = span * 10;
                let values = &comparison.expected[&(1_800_000_000 + u64::from(start))];
                assert_eq!(values.ticks, 10);
                // Each tick reads one more than its number, but for the peak of 100, and the first
                // tick reads nothing.
                let (sum, readings) = if span == 0 {
                    (150, 9)
                } else {
                    (9 * start + 151, 10)
                };
                assert_eq!(values.mean, Some(f64::from(sum) / f64::from(readings)));
                let tick = u64::from(start + 3);
                assert_eq!(
                    values.peak,
                    Some(High {
                        value: 100.0,
                        name: ReadingName {
                            wall_second: 1_800_000_000 + tick,
                            run: [1; 16],
                            part: start / 60,
                            tick,
                        }
                    })
                );
            }
        }
    }
}
