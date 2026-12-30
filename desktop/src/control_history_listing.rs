//! The runs of the footprint listing that the tracker cuts name, with what `ps` read of each.
use super::Sample;
use collector::benchmark::{Children, ListingRead};
use serde_json::{Value, json};

pub(super) struct Listing {
    pid: i32,
    /// The CPU of the children reaped before it, which stands until it is reaped.
    pub reaped_ns: u64,
    /// The first and the last cut that name it.
    from_ns: u64,
    to_ns: u64,
    /// Its CPU as the recorder's wait gave it, none where no later cut shows it.
    final_ns: Option<u64>,
    reads: Vec<ListingRead>,
}

impl Listing {
    pub fn all(samples: &[Sample], reads: &[ListingRead]) -> Result<Vec<Self>, String> {
        let mut listings: Vec<Self> = Vec::new();
        for sample in samples {
            let (reaped_ns, named) = match sample.children {
                Children::Pending => continue,
                Children::Reaped(reaped) => (reaped, None),
                Children::Live { pid, reaped, .. } => (reaped, Some(pid)),
            };
            if let Some(last) = listings.last_mut() {
                if named == Some(last.pid) && reaped_ns == last.reaped_ns {
                    last.to_ns = sample.end_ns;
                    continue;
                }
                let used = reaped_ns
                    .checked_sub(last.reaped_ns)
                    .ok_or("reaped child CPU decreased")?;
                last.final_ns.get_or_insert(used);
            }
            if let Some(pid) = named {
                listings.push(Self {
                    pid,
                    reaped_ns,
                    from_ns: sample.end_ns,
                    to_ns: sample.end_ns,
                    final_ns: None,
                    reads: Vec::new(),
                });
            }
        }
        for listing in &mut listings {
            listing.reads = reads
                .iter()
                .filter(|read| listing.holds(read))
                .copied()
                .collect();
        }
        Ok(listings)
    }

    /// Outside its cuts the recorder could have reaped it, or started it, beside the read.
    fn holds(&self, read: &ListingRead) -> bool {
        read.pid == self.pid && self.from_ns <= read.start && read.end <= self.to_ns
    }

    pub fn reads(&self) -> &[ListingRead] {
        &self.reads
    }

    pub fn report(&self) -> Value {
        let last = self.reads.last();
        json!({
            "pid": self.pid, "from_ns": self.from_ns, "to_ns": self.to_ns,
            "reads": self.reads.len(),
            "last_read_ns": last.map(|read| [read.start, read.end]),
            "last_cpu_ns": last.map(|read| [read.cpu_min, read.cpu_max]),
            "final_ns": self.final_ns,
        })
    }
}
