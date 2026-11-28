//! The Apps the persister's rule derives, as the store's samples take an aggregate, so a sealed
//! minute's Apps come from the rule that sealed its App parts.
use std::collections::BTreeMap;

use model::programs::Programs;

use super::{
    Aggregate, Amount, AppKey, AppTotals, IdentityUnavailable, ProcessCreation, ProcessState,
    ProcessTotals, Subtotal, Unavailable,
};

impl<'bytes> Aggregate<'bytes> {
    /// The Apps and processes `apps` last derived, whose programs `programs` indexes. The rule
    /// claims no tick's membership complete, as the frames' rule claims none without the events.
    pub(crate) fn of_rule(apps: &model::apps::Apps, programs: &'bytes Programs) -> Self {
        let mut totals = BTreeMap::new();
        for app in apps.totals() {
            let previous = totals.insert(app_key(programs.key(app.app)), app_totals(app));
            assert!(previous.is_none());
        }
        let mut processes = Vec::with_capacity(apps.processes().len());
        processes.extend(
            apps.processes()
                .iter()
                .map(|process| process_totals(process, programs)),
        );

        Self {
            apps: totals,
            processes,
            ungrouped_members: apps.ungrouped_members(),
            live_ungrouped_members: apps.live_ungrouped_members(),
            membership_complete: false,
            elapsed_ns: apps.elapsed_ns(),
        }
    }
}

fn app_key(key: model::programs::AppKey<'_>) -> AppKey<'_> {
    match key {
        model::programs::AppKey::Bundle(bytes) => AppKey::Bundle(bytes),
        model::programs::AppKey::Executable(bytes) => AppKey::Executable(bytes),
    }
}

/// The store's totals of an App the rule added up. Every field is named, so a field added to the
/// rule's totals is one this maps.
fn app_totals(totals: &model::apps::Totals) -> AppTotals {
    let model::apps::Totals {
        // The caller keys the totals by the App.
        app: _,
        members,
        live_members,
        cpu_ns,
        energy_nj,
        gpu_ns,
        disk_read_bytes,
        disk_written_bytes,
        disk_io_bytes,
        idle_wakeups,
        pageins,
        resident_bytes,
        footprint_bytes,
        threads,
    } = totals;

    AppTotals {
        members: *members,
        live_members: *live_members,
        cpu_ns: subtotal(cpu_ns),
        energy_nj: subtotal(energy_nj),
        gpu_ns: subtotal(gpu_ns),
        disk_read_bytes: subtotal(disk_read_bytes),
        disk_written_bytes: subtotal(disk_written_bytes),
        disk_io_bytes: subtotal(disk_io_bytes),
        resident_bytes: subtotal(resident_bytes),
        footprint_bytes: subtotal(footprint_bytes),
        idle_wakeups: subtotal(idle_wakeups),
        pageins: subtotal(pageins),
        threads: subtotal(threads),
        membership_complete: false,
    }
}

/// The store's subtotal of one of an App's measures. Every field is named, as in `app_totals`.
fn subtotal(subtotal: &model::apps::Subtotal) -> Subtotal {
    let model::apps::Subtotal {
        known,
        measured_members,
        unavailable_members,
        overflowed,
    } = subtotal;

    Subtotal {
        known: *known,
        measured_members: *measured_members,
        unavailable_members: *unavailable_members,
        overflowed: *overflowed,
    }
}

/// The store's totals of a process the rule took in, whose program `programs` indexes. Every
/// field is named, as in `app_totals`.
fn process_totals<'bytes>(
    process: &model::apps::ProcessTotals,
    programs: &'bytes Programs,
) -> ProcessTotals<'bytes> {
    let model::apps::ProcessTotals {
        pid,
        creation,
        program,
        deltas,
        app_attribution,
        resident_bytes_last,
        footprint_bytes_last,
        threads,
        state,
    } = *process;
    let model::apps::Deltas {
        cpu_ns,
        energy_nj,
        gpu_ns,
        disk_read_bytes,
        disk_written_bytes,
        disk_io_bytes,
        idle_wakeups,
        pageins,
    } = deltas;
    let (app, executable_name, program_unavailable) = match program {
        Ok(entry) => (
            Some(app_key(programs.key(programs.app(entry)))),
            Some(programs.program(entry).executable_name),
            None,
        ),
        Err(reason) => (None, None, Some(program_unavailable(reason))),
    };

    ProcessTotals {
        pid,
        creation: creation.map(
            |model::apps::Creation {
                 unique_id,
                 pid_version,
             }| ProcessCreation {
                unique_id,
                pid_version,
            },
        ),
        app,
        executable_name,
        program_unavailable,
        cpu_ns: amount(cpu_ns),
        energy_nj: amount(energy_nj),
        gpu_ns: amount(gpu_ns),
        disk_read_bytes: amount(disk_read_bytes),
        disk_written_bytes: amount(disk_written_bytes),
        disk_io_bytes: amount(disk_io_bytes),
        idle_wakeups: amount(idle_wakeups),
        pageins: amount(pageins),
        threads,
        app_attribution: app_attribution.map(unavailable),
        resident_bytes_last,
        footprint_bytes_last,
        state: match state {
            model::apps::ProcessState::Live => ProcessState::Live,
            model::apps::ProcessState::ExitedVerified => ProcessState::ExitedVerified,
            model::apps::ProcessState::ExitedUnverified => ProcessState::ExitedUnverified,
        },
    }
}

fn program_unavailable(reason: model::apps::ProgramUnavailable) -> IdentityUnavailable {
    match reason {
        model::apps::ProgramUnavailable::Refused => IdentityUnavailable::Refused,
        model::apps::ProgramUnavailable::Gone => IdentityUnavailable::Gone,
        model::apps::ProgramUnavailable::Unsupported => IdentityUnavailable::Unsupported,
        model::apps::ProgramUnavailable::Changed => IdentityUnavailable::Changed,
        model::apps::ProgramUnavailable::Invalid => IdentityUnavailable::Invalid,
        model::apps::ProgramUnavailable::Exhausted => IdentityUnavailable::Exhausted,
    }
}

fn amount(amount: model::apps::Amount) -> Amount {
    match amount {
        model::apps::Amount::Known(value) => Amount::Known(value),
        model::apps::Amount::Unavailable(reason) => Amount::Unavailable(unavailable(reason)),
    }
}

fn unavailable(reason: model::apps::Unavailable) -> Unavailable {
    match reason {
        model::apps::Unavailable::Refused => Unavailable::Refused,
        model::apps::Unavailable::Gone => Unavailable::Gone,
        model::apps::Unavailable::Unknown => Unavailable::Unknown,
        model::apps::Unavailable::Interval => Unavailable::Interval,
        model::apps::Unavailable::Creation => Unavailable::Creation,
        model::apps::Unavailable::Baseline => Unavailable::Baseline,
        model::apps::Unavailable::CounterReset => Unavailable::CounterReset,
        model::apps::Unavailable::Overflow => Unavailable::Overflow,
        model::apps::Unavailable::Exec => Unavailable::Exec,
        model::apps::Unavailable::Program => Unavailable::Program,
        model::apps::Unavailable::ExitUnverified => Unavailable::ExitUnverified,
    }
}
