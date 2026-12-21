//! The process search as the control socket reads it and presses it: what the page shows of
//! the search as data, and each of its controls by name.
use gpui::{Context, Window};
use recording_files::read::incident::search::{Matches, Member};
use serde_json::{Value, json};

use super::{
    Body, Detail, Inspection, LifetimeAmount, LiveDashboard, MINIMUM_REASON, NO_READING,
    READING_COUNTERS, SEARCHING, counter_values_texts, duration, group_name, owner_name,
    placement_labels, placement_split, process_detail_identity, process_detail_title,
    process_summary_minimum, process_summary_rate, process_summary_status, process_summary_total,
    time_exact,
};

impl LiveDashboard {
    /// What the process search shows, null while the page shows none: the stretch it searches,
    /// the text and the Apps it searches for, the controls it shows by the word that presses
    /// each, then its notice, or the results it lists, or the process picked from them.
    pub(crate) fn process_report(&self) -> Value {
        let reads = self.incident.borrow();
        let Some(panel) = &reads.inspection else {
            return Value::Null;
        };

        let mut report = json!({
            "interval": panel.interval(),
            "search": panel.text,
            "searched": panel.searched(),
            "controls": panel.report_controls(),
            "notice": null,
            "caption": null,
            "results": [],
            "detail": null,
        });
        match panel.body() {
            Body::NoReading => report["notice"] = json!(NO_READING),
            Body::Failed(reason) => report["notice"] = json!(reason),
            Body::Process(member, detail) => report["detail"] = report_detail(member, detail),
            Body::Results(matches) => {
                report["caption"] = json!(panel.results_caption(matches));
                report["results"] = panel.report_results(matches);
            }
            Body::Searching => report["notice"] = json!(SEARCHING),
        }
        report
    }

    /// Does what a press on the control of the process search `press` names does, and for
    /// search leaves the field holding `text`, and for open presses the row of the result whose
    /// key reads `text`. Refuses a control the search does not show.
    pub(crate) fn process_press(
        &mut self,
        press: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(controls) = self.process_press_controls() else {
            return Err("the page shows no process search; open it with process find".into());
        };
        match press {
            "open" => {
                let Some(index) = self.process_press_listed(text) else {
                    return Err(format!("the search lists no process {text}"));
                };
                self.process_open(index, window, cx);
            }
            "search" => self.process_press_search(text, window, cx),
            _ => {
                if !controls.contains(&press) {
                    return Err(format!("the search shows no control {press}"));
                }
                self.process_press_control(press, window, cx);
            }
        }

        Ok(())
    }

    /// Presses the control `press` names, one the search shows.
    fn process_press_control(&mut self, press: &str, window: &mut Window, cx: &mut Context<Self>) {
        match press {
            "all-groups" => self.process_all_groups(window, cx),
            "apps" => self.process_back(window, cx),
            "next" | "previous" => {
                let Some(first) = self.process_press_turn(press) else {
                    unreachable!("the search shows the control only with results to turn to");
                };
                self.process_results_from(first, window, cx);
            }
            "results" => self.process_results_back(window, cx),
            "retry" => self.process_retry(cx),
            "whole-range" => self.process_whole_range(window, cx),
            _ => unreachable!("the search shows no control of another name"),
        }
    }

    /// The controls the search shows, by the word that presses each, none while the page shows
    /// no search.
    fn process_press_controls(&self) -> Option<Vec<&'static str>> {
        let reads = self.incident.borrow();

        Some(reads.inspection.as_ref()?.report_controls())
    }

    /// The index of the result the search lists under `key`, as page answers it.
    fn process_press_listed(&self, key: &str) -> Option<usize> {
        let reads = self.incident.borrow();
        let panel = reads.inspection.as_ref()?;
        let Body::Results(matches) = panel.body() else {
            return None;
        };
        let listed = panel.results_listed(matches);

        listed
            .clone()
            .zip(&matches.members[listed])
            .find(|(_, member)| report_key(member) == key)
            .map(|(index, _)| index)
    }

    /// Leaves the search field holding `text`, as typing it there does.
    fn process_press_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let field = {
            let reads = self.incident.borrow();
            reads.inspection.as_ref().map(|panel| panel.field.clone())
        };
        if let Some(field) = field {
            field.update(cx, |field, cx| field.replace(text, window, cx));
        }
    }

    /// The index the pager control `press` names lists the results from.
    fn process_press_turn(&self, press: &str) -> Option<usize> {
        let reads = self.incident.borrow();
        let panel = reads.inspection.as_ref()?;
        let Body::Results(matches) = panel.body() else {
            return None;
        };

        if press == "next" {
            panel.results_next(matches)
        } else {
            panel.results_previous()
        }
    }
}

impl Inspection {
    /// The controls the search shows, by the word that presses each.
    fn report_controls(&self) -> Vec<&'static str> {
        let body = self.body();
        let (previous, next) = match body {
            Body::Results(matches) => (self.results_previous(), self.results_next(matches)),
            _ => (None, None),
        };
        let shown = [
            ("apps", true),
            ("results", self.results_back_shown()),
            ("whole-range", self.whole_range_available()),
            ("all-groups", self.group.is_some()),
            ("retry", matches!(body, Body::Failed(_))),
            ("previous", previous.is_some()),
            ("next", next.is_some()),
        ];

        shown
            .into_iter()
            .filter_map(|(control, shown)| shown.then_some(control))
            .collect()
    }

    /// The results the page lists of `matches`, each with the key that opens it.
    fn report_results(&self, matches: &Matches) -> Value {
        let listed = &matches.members[self.results_listed(matches)];

        listed
            .iter()
            .map(|member| {
                json!({
                    "process": report_key(member),
                    "name": group_name(&member.group),
                    "context": Self::result_row_context(member),
                    "pid": member.identity.pid,
                    "id": member.identity.unique_id,
                })
            })
            .collect()
    }
}

/// The key that names a process among the results: its boot and the identity the kernel gave
/// it in that boot, since a PID names more than one process over a recording.
fn report_key(member: &Member) -> String {
    format!("{:032x}:{}", member.boot, member.identity.unique_id)
}

/// The card of the process picked from the results, line by line, or the notice that stands
/// for it until its counters are read.
fn report_detail(member: &Member, detail: Option<&Detail>) -> Value {
    let Some(detail) = detail else {
        return json!({"notice": READING_COUNTERS});
    };
    let name = group_name(&member.group);
    let owner = owner_name(&member.group);
    let total = process_summary_total(detail);
    let counters =
        [("User", &detail.cpu.user), ("System", &detail.cpu.system)].map(|(label, counter)| {
            let [lifetime, located, unplaced] = counter_values_texts(counter);
            json!({"label": label, "lifetime": lifetime, "located": located, "unplaced": unplaced})
        });

    let mut report = json!({
        "notice": null,
        "title": process_detail_title(member),
        "owner": (owner != name).then_some(owner),
        "identity": process_detail_identity(member),
        "total": total.label(duration),
        "total_exact": (total != LifetimeAmount::Unavailable).then(|| total.label(time_exact)),
        "minimum_reason": process_summary_minimum(detail).then_some(MINIMUM_REASON),
        "placement": placement_split(detail).map(placement_labels),
        "rate": process_summary_rate(detail),
        "status": process_summary_status(detail),
        "counters": counters,
        "memory": detail.held.as_ref().map(|held| {
            let [resident, footprint] = held.memory();
            json!({
                "resident": resident, "resident_bytes": held.resident_bytes,
                "footprint": footprint, "footprint_bytes": held.footprint_bytes,
            })
        }),
        "network": detail.held.as_ref().map(|held| json!({
            "status": held.network_status(),
            "rows": held.network_rows(),
        })),
    });
    if let Some(transfer) = detail.held.as_ref().and_then(|held| held.transfer.as_ref()) {
        report["transfer"] = json!(transfer.reading());
    }
    if let Some(page) = detail
        .held
        .as_ref()
        .and_then(|held| held.descriptors.as_ref())
    {
        report["descriptors"] = page.counts();
    }
    report
}
