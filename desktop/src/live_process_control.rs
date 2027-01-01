//! The process search as the control socket reads it and presses it: what the page shows of
//! the search as data, and each of its controls by name.
use gpui::{Context, Window};
use recording_files::read::incident::search::{Matches, Member};
use serde_json::{Value, json};

use super::{
    Body, Card, Detail, Inspection, LifetimeAmount, LiveDashboard, MINIMUM_REASON, SEARCHING,
    Traffic, counter_values_texts, duration, group_name, owner_name, placement_labels,
    placement_split, process_memory, process_summary_disk, process_summary_minimum,
    process_summary_on_fastest, process_summary_power, process_summary_rate, process_summary_seen,
    process_summary_status, process_summary_time, process_summary_total,
    results::{result_color, result_row_context, result_row_use},
    time_exact,
};
use crate::chart_axes::TimeWindow;
use crate::live_projection::files_projection::AppColors;

impl LiveDashboard {
    /// What the process search shows, null while the page shows none: the stretch it searches,
    /// the text it searches for, the controls it shows by the word that presses
    /// each, then its notice, or the results it lists, or the process picked from them.
    pub(crate) fn process_report(&self) -> Value {
        let reads = self.process_reads.borrow();
        let Some(panel) = &reads.inspection else {
            return Value::Null;
        };

        let mut report = json!({
            "interval": panel.interval(),
            "newest_hour_alone": panel.newest_alone(),
            "search": panel.text,
            "controls": panel.report_controls(),
            "notice": null,
            "caption": null,
            "results": [],
            "detail": null,
        });
        match panel.body() {
            Body::NoReading(notice) => report["notice"] = json!(notice),
            Body::Failed(reason) => report["notice"] = json!(reason),
            Body::Results(listed) => {
                report["caption"] = json!(panel.results_caption(listed));
                report["results"] = report_results(
                    &listed.matches,
                    panel.searched(),
                    self.files_app_colors_own(),
                );
            }
            Body::Searching => report["notice"] = json!(panel.long.then_some(SEARCHING)),
        }
        report["detail"] = match panel.card() {
            None => Value::Null,
            Some(Card::Failed(_, reason)) => json!({"notice": reason}),
            Some(Card::Reading(_, notice)) => json!({"notice": notice}),
            Some(Card::Read(member, detail)) => report_detail(member, detail, self.files_cores()),
        };
        report
    }

    /// Does what a press on the control of the process search `press` names does, and for
    /// search leaves the field holding `text`, and for the result whose key reads `text`, for
    /// follow presses its row and for open its Details. Refuses a control the search does not show.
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
            "follow" | "open" => {
                let index = self.process_press_listed(text)?;
                if press == "follow" {
                    self.process_follow(index, window, cx);
                } else {
                    self.process_open(index, window, cx);
                }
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
            "apps" => self.process_back(window, cx),
            "graphs" => self.process_follow_shown(window, cx),
            "results" => self.process_results_back(window, cx),
            "retry" => self.process_retry(cx),
            "whole-range" => self.process_whole_range(window, cx),
            _ => unreachable!("the search shows no control of another name"),
        }
    }

    /// The controls the search shows, by the word that presses each, none while the page shows
    /// no search.
    fn process_press_controls(&self) -> Option<Vec<&'static str>> {
        let reads = self.process_reads.borrow();

        Some(reads.inspection.as_ref()?.report_controls())
    }

    /// The index of the result the search lists under `key`, as page answers it, or why it lists
    /// none.
    fn process_press_listed(&self, key: &str) -> Result<usize, String> {
        let absent = || format!("the search lists no process {key}");
        let reads = self.process_reads.borrow();
        let panel = reads.inspection.as_ref().ok_or_else(absent)?;
        let listed = match panel.body() {
            Body::Results(listed) => listed,
            Body::Failed(reason) => return Err(format!("the search failed: {reason}")),
            Body::NoReading(_) | Body::Searching => return Err(absent()),
        };
        let mut members = listed.matches.members.iter();
        members
            .position(|member| report_key(member) == key)
            .ok_or_else(absent)
    }

    /// Leaves the search field holding `text`, as typing it there does.
    fn process_press_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let field = {
            let reads = self.process_reads.borrow();
            reads.inspection.as_ref().map(|panel| panel.field.clone())
        };
        if let Some(field) = field {
            field.update(cx, |field, cx| field.replace(text, window, cx));
        }
    }
}

impl Inspection {
    /// The controls the search shows, by the word that presses each.
    fn report_controls(&self) -> Vec<&'static str> {
        let body = self.body();
        let shown = [
            ("apps", true),
            (
                "graphs",
                matches!(self.card(), Some(Card::Reading(..) | Card::Read(..))),
            ),
            ("results", self.selected.is_some()),
            ("whole-range", self.whole_range_available()),
            ("retry", matches!(body, Body::Failed(_))),
        ];

        shown
            .into_iter()
            .filter_map(|(control, shown)| shown.then_some(control))
            .collect()
    }
}

/// The results the page lists, each with the key that opens it.
fn report_results(matches: &Matches, searched: TimeWindow, colors: Option<&AppColors>) -> Value {
    let members = matches.members.iter();
    members
        .map(|member| {
            let [app, seen] = result_row_context(member, searched);
            let [cpu_time, memory_highest] = result_row_use(member);
            json!({
                "process": report_key(member),
                "name": group_name(&member.group),
                "context": app,
                "cpu_time": cpu_time,
                "memory_highest": memory_highest,
                "seen": seen,
                "color": result_color(member, colors),
                "pid": member.identity.pid,
                "id": member.identity.unique_id,
            })
        })
        .collect()
}

/// The key that names a process among the results: its boot and the identity the kernel gave
/// it in that boot, since a PID names more than one process over a recording.
fn report_key(member: &Member) -> String {
    format!("{:032x}:{}", member.boot, member.identity.unique_id)
}

/// The card of the process picked from the results, line by line.
fn report_detail(member: &Member, detail: &Detail, cores: Option<u64>) -> Value {
    let name = group_name(&member.group);
    let owner = owner_name(&member.group);
    let total = process_summary_total(detail);
    let [disk_read, disk_written] = process_summary_disk(detail);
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
        "rate": process_summary_rate(detail, cores),
        "started_by": detail.started,
        "seen": process_summary_seen(detail),
        "cpu_time": process_summary_time(detail),
        "on_fastest": process_summary_on_fastest(detail),
        "memory_highest": detail.observed.memory_highest.map(|bytes| process_memory(Some(bytes))),
        "power": process_summary_power(detail),
        "disk_read": disk_read,
        "disk_written": disk_written,
        "status": process_summary_status(detail),
        "counters": counters,
        "memory": detail.held.as_ref().map(|held| {
            let [resident, footprint] = held.memory();
            json!({
                "resident": resident, "resident_bytes": held.resident_bytes,
                "footprint": footprint, "footprint_bytes": held.footprint_bytes,
            })
        }),
        "network": report_network(detail),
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

/// The traffic the card gives, beside the bytes macOS counted past this Mac as `external` and at
/// the process's connections as `sockets`, each received and then sent.
fn report_network(detail: &Detail) -> Option<Value> {
    let traffic = Traffic::of(detail)?;
    let [received, sent] = &traffic.ways;
    let external = detail.observed.network_bytes;
    let held = detail.held.as_ref();
    let sockets = held.and_then(|held| held.network.as_ref()).map(|bytes| {
        json!({
            "loopback": [bytes.loopback_rx, bytes.loopback_tx],
            "other": [bytes.other_rx, bytes.other_tx],
            "unknown": [bytes.unknown_rx, bytes.unknown_tx],
        })
    });
    Some(json!({
        "received": received, "sent": sent, "within": traffic.within,
        "counted": traffic.counted, "partial": traffic.partial,
        "external": (external != [None; 2]).then_some(external),
        "sockets": sockets,
    }))
}

/// The process's executable and PID, as one line.
fn process_detail_title(member: &Member) -> String {
    let name = group_name(&member.group);

    format!("{name} · PID {}", member.identity.pid)
}

/// The identity the kernel gave the process and the boot it ran in.
fn process_detail_identity(member: &Member) -> String {
    format!(
        "Kernel ID {} · Boot {:032x}",
        member.identity.unique_id, member.boot
    )
}
