//! A held observation from the controlled recording. Only the local process
//! card can ask for text. Neither the command reply nor a queued click owns it.
use std::cell::RefCell;
use std::fmt::Write;
use std::sync::Arc;

use gpui::{Context, Div, IntoElement, div, prelude::*, px};
use recording_files::lifecycle::sensitive::Error;
use recording_files::lifecycle::sensitive::descriptors::minutes::{Interval, Reading};
use recording_files::lifecycle::sensitive::descriptors::{Detail, Source, Store, Witness};
use recording_files::read::Place;
use recording_files::retention::RetentionPeriod;
use recording_files::second::ProcessIdentity;
use serde_json::{Value, json};

use super::{Inspection, LiveDashboard, detail::note};
use crate::control::headless::descriptor_row;
use crate::descriptor_trial::Trial;
use crate::live_controls::control;

const PAGE: usize = 8;

#[derive(Clone, Copy)]
pub(super) struct Reveal {
    source: Source,
    first: usize,
}

pub(super) struct Page {
    files: Snapshot,
    network: Snapshot,
    offered: Arc<()>,
}

struct Snapshot {
    reading: Result<Reading, &'static str>,
    listeners: u32,
    local_sockets: u32,
    first: usize,
    witness: Option<Witness>,
    clock: fn() -> std::io::Result<recording_files::retention::ClockReading>,
    lines: RefCell<Vec<String>>,
}

impl Snapshot {
    fn read(
        trial: &Trial,
        source: Source,
        place: Place,
        identity: ProcessIdentity,
        time: u64,
        reveal: Option<Reveal>,
    ) -> Self {
        let grant = match source {
            Source::Files => trial.files,
            Source::Network => trial.network,
        };
        let mut snapshot = Self {
            reading: Err("Unavailable"),
            listeners: 0,
            local_sockets: 0,
            first: 0,
            witness: None,
            clock: trial.clock,
            lines: RefCell::default(),
        };
        let grant = match grant {
            Ok(grant) => grant,
            Err(status) => {
                snapshot.reading = Err(status);
                return snapshot;
            }
        };
        let Ok(now) = (trial.clock)() else {
            return snapshot;
        };
        let selected = reveal.filter(|choice| choice.source == source);
        let mut index = 0;
        let result =
            Store::open_minutes(&trial.root, source, grant, &now, RetentionPeriod::DEFAULT)
                .and_then(|mut store| {
                    let report =
                        store.lookup_interval(&now, place, identity, time, |number, detail| {
                            match detail {
                                Detail::Internet {
                                    transport: 6,
                                    state: Some(1),
                                    ..
                                } => snapshot.listeners += 1,
                                Detail::Local { .. } => snapshot.local_sockets += 1,
                                _ => {}
                            }
                            if let Some(choice) = selected
                                && index >= choice.first
                                && snapshot.lines.get_mut().len() < PAGE
                            {
                                snapshot.first = choice.first;
                                snapshot.lines.get_mut().push(line(number, detail));
                            }
                            index += 1;
                        })?;
                    snapshot.witness = Some(store.witness()?);
                    Ok(report)
                });
        snapshot.finish(result)
    }

    fn finish(mut self, result: Result<Reading, Error>) -> Self {
        self.reading = result.map_err(|error| {
            self.lines.get_mut().clear();
            match error {
                Error::Denied => "Denied",
                Error::Missing => "No observation",
                Error::Expired => "Expired",
                Error::Full => "Full",
                Error::PendingDeletion => "Deletion pending",
                Error::Busy | Error::Storage | Error::Damaged | Error::Stopped => "Unavailable",
            }
        });
        self
    }

    // A changed grant or a retention cut replaces the archive's access record.
    // Recheck even after a worker completed and before drawing a cached page.
    fn current(&self) -> Result<Reading, &'static str> {
        let report = self.reading?;
        let reason = if !self.witness.as_ref().is_some_and(Witness::valid) {
            "Denied"
        } else if let Ok(now) = (self.clock)() {
            if current_at(report.interval, now.continuous_ns) {
                return Ok(report);
            }
            "Expired"
        } else {
            "Unavailable"
        };
        self.lines.borrow_mut().clear();
        Err(reason)
    }

    fn counts(&self, source: Source) -> Value {
        let report = match self.current() {
            Ok(report) => report,
            Err(status) => return json!({"status": status}),
        };
        let scan = report.coverage;
        let mut counts = json!({
            "status": "Observed", "count": report.count,
            "listed": scan.listed, "missed": scan.missed, "denied": scan.denied,
            "unsupported": scan.unsupported, "truncated": scan.truncated,
        });
        match source {
            Source::Files => counts["local_sockets"] = json!(self.local_sockets),
            Source::Network => counts["listeners"] = json!(self.listeners),
        }
        counts
    }

    fn title(&self, source: Source, reading: Result<Reading, &'static str>) -> String {
        let label = match source {
            Source::Files => "Files and local sockets",
            Source::Network => "Internet sockets",
        };
        let report = match reading {
            Ok(report) => report,
            Err(status) => return format!("{label} · {status}"),
        };
        let mut title = format!("{label} · {} observed", report.count);
        if source == Source::Network {
            assert!(write!(title, " · {} TCP listening", self.listeners).is_ok());
        }
        let scan = report.coverage;
        if scan.missed + scan.denied + scan.unsupported > 0 {
            assert!(
                write!(
                    title,
                    " · Scan missed {} · Denied {} · Unsupported {}",
                    scan.missed, scan.denied, scan.unsupported
                )
                .is_ok()
            );
        }
        if scan.truncated {
            title.push_str(" · Incomplete list");
        }
        title
    }
}

// A cached reveal needs the whole scan to be in the past and its earliest
// possible observation to be younger than the private twelve-hour limit.
fn current_at(interval: Interval, now_ns: u64) -> bool {
    now_ns >= interval.last_ns
        && now_ns
            .checked_sub(interval.first_ns)
            .is_some_and(|age| age < 43_200_000_000_000)
}

fn line(number: i32, detail: Detail<'_>) -> String {
    use model::byte_display::append;
    let mut text = format!("FD {number} · ");
    match detail {
        Detail::File { path, .. } => append(&mut text, path),
        Detail::Local { bound, peer } => {
            text.push_str("Unix · ");
            if bound.is_empty() {
                text.push_str("Unnamed");
            } else {
                append(&mut text, bound);
            }
            if !peer.is_empty() {
                text.push_str(" → ");
                append(&mut text, peer);
            }
        }
        Detail::Internet {
            local,
            peer,
            transport,
            state,
        } => {
            let kind = if transport == 6 { "TCP" } else { "UDP" };
            assert!(write!(text, "{kind} {local}").is_ok());
            if let Some(address) = peer {
                assert!(write!(text, " → {address}").is_ok());
            }
            match state {
                Some(1) => text.push_str(" · Listening"),
                Some(4) => text.push_str(" · Established"),
                Some(value) => assert!(write!(text, " · TCP state {value}").is_ok()),
                None => {}
            }
        }
    }
    text
}

impl Page {
    pub(super) fn read(
        trial: &Trial,
        place: Place,
        identity: ProcessIdentity,
        time: u64,
        reveal: Option<Reveal>,
    ) -> Self {
        Self {
            files: Snapshot::read(trial, Source::Files, place, identity, time, reveal),
            network: Snapshot::read(trial, Source::Network, place, identity, time, reveal),
            offered: Arc::new(()),
        }
    }

    pub(super) fn counts(&self) -> Value {
        json!({
            "files": self.files.counts(Source::Files),
            "network": self.network.counts(Source::Network),
        })
    }

    fn button(
        &self,
        label: &'static str,
        next: Option<Reveal>,
        cx: &mut Context<LiveDashboard>,
    ) -> impl IntoElement + use<> {
        let offered = Arc::downgrade(&self.offered);
        control(label).on_click(cx.listener(move |dashboard, _, _, cx| {
            dashboard.process_change(cx, |panel| {
                if let Some(page) = panel.descriptors()
                    && offered.ptr_eq(&Arc::downgrade(&page.offered))
                {
                    // Reread on the incident worker so a reveal rechecks the grant.
                    panel.detail = None;
                    panel.reveal = next;
                }
            });
        }))
    }

    pub(super) fn view(&self, cx: &mut Context<LiveDashboard>) -> Div {
        let mut section = div().flex().flex_col().gap(px(6.0));
        for (source, snapshot, reveal, hide, hidden) in [
            (
                Source::Files,
                &self.files,
                "Reveal files",
                "Hide files",
                "File hidden",
            ),
            (
                Source::Network,
                &self.network,
                "Reveal sockets",
                "Hide sockets",
                "Endpoint hidden",
            ),
        ] {
            let reading = snapshot.current();
            let lines = snapshot.lines.borrow();
            let mut row = div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(8.0))
                .child(note(snapshot.title(source, reading)));
            if let Ok(report) = reading
                && report.count > 0
            {
                let show = |first| Some(Reveal { source, first });
                if lines.is_empty() {
                    row = row
                        .child(note(hidden))
                        .child(self.button(reveal, show(0), cx));
                } else {
                    row = row.child(self.button(hide, None, cx));
                    if snapshot.first >= PAGE {
                        row = row.child(self.button(
                            "Previous descriptors",
                            show(snapshot.first - PAGE),
                            cx,
                        ));
                    }
                    if snapshot.first + PAGE
                        < usize::try_from(report.count).unwrap_or_else(|_| unreachable!())
                    {
                        row = row.child(self.button(
                            "Next descriptors",
                            show(snapshot.first + PAGE),
                            cx,
                        ));
                    }
                }
            }
            section = section
                .child(row)
                .children(lines.iter().enumerate().map(|(index, text)| {
                    note(text.clone())
                        .debug_selector(|| descriptor_row(cx, source, snapshot.first, index, text))
                }));
        }
        section
    }
}

impl Inspection {
    fn descriptors(&self) -> Option<&Page> {
        self.detail.as_ref()?.held.as_ref()?.descriptors.as_ref()
    }
}

#[cfg(test)]
impl LiveDashboard {
    pub(crate) fn descriptor_shown(&self, expected: &str) -> bool {
        self.incident
            .borrow()
            .inspection
            .as_deref()
            .and_then(Inspection::descriptors)
            .is_some_and(|page| {
                [&page.files, &page.network].iter().any(|snapshot| {
                    snapshot.current().is_ok()
                        && snapshot.lines.borrow().iter().any(|line| line == expected)
                })
            })
    }
}

#[test]
fn a_descriptor_reveal_expires_from_the_start_of_its_scan() {
    // Check both edges with a nonzero scan duration so exchanging them fails.
    let scan = Interval {
        first_ns: 10,
        last_ns: 20,
    };

    assert!(!current_at(scan, 19));
    assert!(current_at(scan, 20));
    assert!(current_at(scan, 43_200_000_000_009));
    assert!(!current_at(scan, 43_200_000_000_010));
}
