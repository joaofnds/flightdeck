//! One TSV header for the workload parent and the opt-in recording probe.

pub(super) const HEADER: &str = concat!(
    "pid\tname\tcohort\tbirth_ns\twork_start_ns\twork_end_ns",
    "\texit_ns\treap_ns\tuser_us\tsystem_us\tunique_id\tpid_version\n"
);
