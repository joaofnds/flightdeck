//! Compare one frozen hour of open file counts at the two widths of incident I3.
//! `incident_rollover --fixture` requires the fixtures feature and makes a private recording.
//! `incident_rollover --directory PATH --to SECOND` reads an existing recording. End is exclusive.
//! Use a ten-second boundary for that end where readings continue outside the window. Sealed
//! summaries cover whole spans, so a partial last span can include later readings.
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
            let [open, sealed] = fixture::run()?;
            open.report("open", &mut output)?;
            sealed.report("sealed", &mut output)?;
        }
        [directory, path, to, end] if directory == "--directory" && to == "--to" => {
            let second = end
                .to_str()
                .ok_or_else(usage)?
                .parse()
                .map_err(|_| usage())?;
            compare(Path::new(path), second)?.report("recording", &mut output)?;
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

const LINE: Line = Line::OpenFiles;
const EXACT_PIXELS: u32 = 600;
const SUMMARY_PIXELS: u32 = 300;
const HOUR_SECONDS: u64 = 3_600;

fn compare(path: &Path, end: u64) -> io::Result<Comparison> {
    if !(HOUR_SECONDS..=WALL_DAY_END * Period::Day.seconds()).contains(&end) {
        return Err(usage());
    }
    let mut reader = Reader::new();
    let mut points = Points::new(&[LINE]);
    let window = end - HOUR_SECONDS..end;
    reader
        .read(path, window.clone(), EXACT_PIXELS, &mut points)
        .map_err(|error| io::Error::other(format!("exact read: {error:?}")))?;
    assert_eq!(points.level(), Level::Second);
    let ticks = points.count();
    let exact_gaps = points.gaps().to_vec();
    let expected = compare_exact(&points);

    reader
        .read(path, window, SUMMARY_PIXELS, &mut points)
        .map_err(|error| io::Error::other(format!("summary read: {error:?}")))?;
    assert_eq!(points.level(), Level::TenSeconds);
    let mut observed = BTreeMap::new();
    for index in 0..points.count() {
        let span = Span {
            first: points.value(index, LINE),
            peak: points.high(index, LINE),
        };
        let previous = observed.insert(points.wall_second(index), span);
        assert!(previous.is_none());
    }
    Ok(Comparison {
        end,
        ticks,
        exact_gaps,
        expected,
        observed,
        summary_gaps: points.gaps().to_vec(),
    })
}

// Derive the reference directly from tick timestamps and values, without the summary builder.
fn compare_exact(points: &Points) -> BTreeMap<u64, Span> {
    let mut spans = BTreeMap::new();
    for index in 0..points.count() {
        let Some(value) = points.value(index, LINE) else {
            continue;
        };
        let name = points.place(index).name();
        let start = name.wall_second - name.wall_second % 10;
        let span = spans.entry(start).or_insert(Span {
            first: Some(value),
            peak: None,
        });
        if span.peak.is_none_or(|peak| value > peak.value) {
            span.peak = Some(High { value, name });
        }
    }
    spans
}

struct Comparison {
    end: u64,
    ticks: usize,
    exact_gaps: Vec<Gap>,
    expected: BTreeMap<u64, Span>,
    observed: BTreeMap<u64, Span>,
    summary_gaps: Vec<Gap>,
}

#[derive(Debug, PartialEq)]
struct Span {
    first: Option<f64>,
    peak: Option<High>,
}

impl Comparison {
    fn report(&self, stage: &str, output: &mut impl Write) -> io::Result<()> {
        writeln!(
            output,
            "{stage} line={LINE:?} window={}..{} pixels={EXACT_PIXELS}/{SUMMARY_PIXELS} \
             ticks={} expected={} observed={} exact_gaps={:?} summary_gaps={:?} \
             values=first/peak@second",
            self.end - HOUR_SECONDS,
            self.end,
            self.ticks,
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
    match (span.first, &span.peak) {
        (Some(first), Some(peak)) => format!("{first}/{}@{}", peak.value, peak.name.wall_second),
        _ => format!("{span:?}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn report_marks_a_missing_span_even_when_the_reader_reports_no_gap() {
        // Supply a known peak and an empty summary to exercise the report independently
        // of which spans the reader currently returns while the files are open.
        let span = super::Span {
            first: Some(4.0),
            peak: Some(super::High {
                value: 7.0,
                name: recording_files::read::ReadingName {
                    wall_second: 105,
                    run: [1; 16],
                    part: 0,
                    tick: 5,
                },
            }),
        };
        let comparison = super::Comparison {
            end: 3_600,
            ticks: 10,
            exact_gaps: Vec::new(),
            expected: [(100, span)].into(),
            observed: super::BTreeMap::new(),
            summary_gaps: Vec::new(),
        };
        let mut output = Vec::new();
        comparison.report("control", &mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("expected=1 observed=0 exact_gaps=[] summary_gaps=[]"));
        assert!(output.contains("100 expected=4/7@105 observed=missing equal=false"));
    }

    #[test]
    fn exact_ticks_recover_five_spans_before_and_after_sealing() {
        // Check the control against known tick values, then check the sealed read against
        // those same spans. The live summary is the observation under investigation.
        let [open, sealed] = super::fixture::run().unwrap();
        for comparison in [&open, &sealed] {
            assert_eq!(comparison.ticks, 44);
            assert!(comparison.exact_gaps.is_empty());
            let spans: Vec<_> = comparison
                .expected
                .iter()
                .map(|(start, span)| {
                    let peak = span.peak.unwrap();
                    (*start, span.first.unwrap(), peak.value, peak.name.tick)
                })
                .collect();
            assert_eq!(
                spans,
                [
                    (1_800_000_020, 1.0, 110.0, 9),
                    (1_800_000_030, 11.0, 120.0, 19),
                    (1_800_000_040, 21.0, 130.0, 29),
                    (1_800_000_050, 31.0, 140.0, 39),
                    (1_800_000_060, 41.0, 144.0, 43),
                ]
            );
        }
        assert!(sealed.summary_gaps.is_empty());
        assert_eq!(sealed.expected, sealed.observed);
    }
}
