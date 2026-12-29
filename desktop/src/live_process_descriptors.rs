//! A held observation from the selected recording. Only the local process
//! card can ask for text. Neither the command reply nor a queued click owns it.
use std::cell::RefCell;
use std::fmt::Write;
use std::sync::Arc;

use gpui::{Context, Div, IntoElement, div, prelude::*, px};
use recording_files::lifecycle::sensitive::Error;
use recording_files::lifecycle::sensitive::descriptors::minutes::{History, Interval, Reading};
use recording_files::lifecycle::sensitive::descriptors::{Detail, Source, Witness};
use recording_files::read::Place;
use recording_files::second::ProcessIdentity;
#[cfg(feature = "automation")]
use serde_json::{Value, json};

use super::{Inspection, LiveDashboard, detail::note};
#[cfg(feature = "automation")]
use crate::control::headless::descriptor_row;
#[cfg(feature = "automation")]
use crate::descriptor_trial::Trial;
use crate::live_controls::action;

const PAGE: usize = 8;

#[derive(Clone)]
pub(super) struct Reveal {
    source: Source,
    first: usize,
    interval: Interval,
    witness: Arc<Witness>,
}

pub(super) struct Page {
    files: Snapshot,
    network: Snapshot,
    offered: Arc<()>,
}

struct Snapshot {
    reading: Result<Reading, &'static str>,
    listeners: u32,
    #[cfg(feature = "automation")]
    local_sockets: u32,
    first: usize,
    witness: Option<Arc<Witness>>,
    clock: fn() -> std::io::Result<recording_files::retention::ClockReading>,
    lines: RefCell<Vec<String>>,
}

impl Snapshot {
    fn read(
        history: &History,
        #[cfg(feature = "automation")] trial: Option<&Trial>,
        source: Source,
        place: Place,
        identity: ProcessIdentity,
        time: u64,
        reveal: Option<&Reveal>,
    ) -> Self {
        let mut snapshot = Self {
            reading: Err("Unavailable"),
            listeners: 0,
            #[cfg(feature = "automation")]
            local_sockets: 0,
            first: 0,
            witness: None,
            clock: crate::live_launch::history_clock,
            lines: RefCell::default(),
        };
        #[cfg(feature = "automation")]
        if let Some(trial) = trial {
            snapshot.clock = trial.clock;
            let capture = match source {
                Source::Files => trial.files,
                Source::Network => trial.network,
            };
            if let Err(status) = capture {
                snapshot.reading = Err(status);
                return snapshot;
            }
        }
        let Ok(now) = (snapshot.clock)() else {
            return snapshot;
        };
        // A save can replace the access record while the click waits. Follow
        // progress under the original grant only while the offered rows survive.
        let selected = reveal.filter(|choice| {
            choice.source == source && choice.witness.check(&now, choice.interval).is_ok()
        });
        let mut index = 0;
        let result = history.lookup(source, &now, place, identity, time, |number, detail| {
            snapshot.count_socket(detail);
            if let Some(choice) = selected
                && index >= choice.first
                && snapshot.lines.get_mut().len() < PAGE
            {
                snapshot.first = choice.first;
                snapshot.lines.get_mut().push(line(number, detail));
            }
            index += 1;
        });
        match result {
            Ok(Some((report, witness))) => {
                if let Some(choice) = selected
                    && (choice.interval != report.interval
                        || choice.witness.check(&now, choice.interval).is_err()
                        || !choice.witness.same_access(&witness))
                {
                    snapshot.lines.get_mut().clear();
                }
                snapshot.witness = Some(Arc::new(witness));
                snapshot.finish(Ok(report))
            }
            Ok(None) => {
                snapshot.reading = Err("Off");
                snapshot
            }
            Err(error) => snapshot.finish(Err(error)),
        }
    }

    fn count_socket(&mut self, detail: Detail<'_>) {
        if let Detail::Internet {
            transport: 6,
            state: Some(1),
            ..
        } = detail
        {
            self.listeners += 1;
        }
        #[cfg(feature = "automation")]
        if let Detail::Local { .. } = detail {
            self.local_sockets += 1;
        }
    }

    fn finish(mut self, result: Result<Reading, Error>) -> Self {
        self.reading = result.map_err(|error| {
            self.lines.get_mut().clear();
            Self::status(&error)
        });
        self
    }

    fn status(error: &Error) -> &'static str {
        match error {
            Error::Denied => "Denied",
            Error::Missing => "No observation",
            Error::Expired => "Expired",
            Error::Full => "Full",
            Error::PendingDeletion => "Deletion pending",
            Error::Busy | Error::Storage | Error::Damaged | Error::Stopped => "Unavailable",
        }
    }

    // A changed grant or a retention cut replaces the archive's access record.
    // Recheck even after a worker completed and before drawing a cached page.
    fn current(&self) -> Result<Reading, &'static str> {
        let report = self.reading?;
        let reason = match (&self.witness, (self.clock)()) {
            (Some(witness), Ok(now)) => match witness.check(&now, report.interval) {
                Ok(()) => return Ok(report),
                Err(error) => Self::status(&error),
            },
            _ => "Unavailable",
        };
        self.lines.borrow_mut().clear();
        Err(reason)
    }

    // Both choices share a scan. A failed socket lookup can hide either
    // family. Unsupported descriptors (including pipes) are counted separately.
    fn partial(report: &Reading) -> bool {
        let scan = report.coverage;
        scan.missed != 0 || scan.denied != 0 || scan.truncated
    }

    #[cfg(feature = "automation")]
    fn counts(&self, source: Source) -> Value {
        let report = match self.current() {
            Ok(report) => report,
            Err(status) => return json!({"status": status}),
        };
        let scan = report.coverage;
        let partial = Self::partial(&report);
        let status = if partial { "Partial" } else { "Observed" };
        let mut counts = json!({
            "status": status, "count": report.count,
            "listed": scan.listed, "missed": scan.missed, "denied": scan.denied,
            "unsupported": scan.unsupported, "truncated": scan.truncated,
        });
        let (key, value) = match source {
            Source::Files => ("local_sockets", self.local_sockets),
            Source::Network => ("listeners", self.listeners),
        };
        if !partial || value > 0 {
            counts[key] = value.into();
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
        let mut title = label.to_owned();
        let partial = Self::partial(&report);
        if partial {
            title.push_str(" · Partial scan");
        }
        if !partial || report.count > 0 {
            assert!(write!(title, " · {} observed", report.count).is_ok());
        }
        if source == Source::Network && (!partial || self.listeners > 0) {
            assert!(write!(title, " · {} TCP listening", self.listeners).is_ok());
        }
        let scan = report.coverage;
        for (count, reason) in [
            (scan.missed, "missed"),
            (scan.denied, "denied"),
            (scan.unsupported, "unsupported"),
        ] {
            if count > 0 {
                assert!(write!(title, " · {count} {reason}").is_ok());
            }
        }
        if scan.truncated {
            title.push_str(" · List truncated");
        }
        title
    }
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
        history: &History,
        #[cfg(feature = "automation")] trial: Option<&Trial>,
        place: Place,
        identity: ProcessIdentity,
        time: u64,
        reveal: Option<&Reveal>,
    ) -> Option<Self> {
        let [files, network] = [Source::Files, Source::Network].map(|source| {
            Snapshot::read(
                history,
                #[cfg(feature = "automation")]
                trial,
                source,
                place,
                identity,
                time,
                reveal,
            )
        });
        if files.reading == Err("Off") && network.reading == Err("Off") {
            return None;
        }
        Some(Self {
            files,
            network,
            offered: Arc::new(()),
        })
    }

    #[cfg(feature = "automation")]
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
        action(label).on_click(cx.listener(move |dashboard, _, _, cx| {
            dashboard.process_change(cx, |panel| {
                if let Some(page) = panel.descriptors()
                    && offered.ptr_eq(&Arc::downgrade(&page.offered))
                {
                    // Reread on the incident worker so a reveal rechecks the grant.
                    panel.detail = None;
                    panel.reveal.clone_from(&next);
                }
            });
        }))
    }

    pub(super) fn view(&self, cx: &mut Context<LiveDashboard>) -> Div {
        let mut section = div().flex().flex_col().gap(px(6.0));
        for (source, snapshot) in [
            (Source::Files, &self.files),
            (Source::Network, &self.network),
        ] {
            let (reveal, hide, hidden) = match source {
                Source::Files => ("Reveal files", "Hide files", "File hidden"),
                Source::Network => ("Reveal sockets", "Hide sockets", "Endpoint hidden"),
            };
            let reading = snapshot.current();
            let lines = snapshot.lines.borrow();
            let title = snapshot.title(source, reading);
            #[cfg(feature = "automation")]
            let title = note(title.clone()).debug_selector(|| title);
            #[cfg(not(feature = "automation"))]
            let title = note(title);
            let mut row = div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(8.0))
                .child(title);
            if let Ok(report) = reading
                && report.count > 0
                && let Some(witness) = &snapshot.witness
            {
                let show = |first| {
                    Some(Reveal {
                        source,
                        first,
                        interval: report.interval,
                        witness: Arc::clone(witness),
                    })
                };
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
            #[cfg(feature = "automation")]
            let rows = lines.iter().enumerate().map(|(index, text)| {
                note(text.clone())
                    .debug_selector(|| descriptor_row(cx, source, snapshot.first, index, text))
            });
            #[cfg(not(feature = "automation"))]
            let rows = lines.iter().cloned().map(note);
            section = section.child(row).children(rows);
        }
        section
    }
}

impl Inspection {
    fn descriptors(&self) -> Option<&Page> {
        self.detail.as_ref()?.held.as_ref()?.descriptors.as_ref()
    }
}

#[cfg(feature = "automation")]
impl LiveDashboard {
    // The Settings trial checks the held card's clocks without putting
    // private observations or timing data on the control socket.
    pub(crate) fn descriptor_scan(&self) -> Option<(u64, Interval)> {
        let reads = self.process_reads.borrow();
        let held = reads.inspection.as_ref()?.detail.as_ref()?.held.as_ref()?;
        let page = held.descriptors.as_ref()?;
        let files = page.files.current().ok()?;
        let network = page.network.current().ok()?;
        (files.interval == network.interval)
            .then_some((held.transfer.as_ref()?.end_ns, files.interval))
    }

    #[cfg(test)]
    pub(crate) fn descriptor_shown(&self, expected: &str) -> bool {
        self.process_reads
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
