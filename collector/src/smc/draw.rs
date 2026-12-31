//! The Mac's draw as soon as the SMC measures it. The SMC renews its total once a second, and
//! each total is the adapter's power less the battery's as the SMC held both at the renewal
//! before, so the total stands a second behind its own parts. In 50 seconds of an M5 Pro on its
//! adapter each total matched those parts to a milliwatt.

/// The parts of the Mac's draw, in watts.
#[derive(Clone, Copy)]
pub(super) struct Parts {
    /// What the adapter gives, 0 with no adapter.
    pub adapter: f32,
    /// What the battery takes, below 0 while it gives.
    pub battery: f32,
}

/// The most a total and the parts it is made of read apart, past what rounding takes.
const APART_WATTS_MAX: f32 = 0.01;

/// The draw the parts of one renewal give. The SMC renews the battery's part between two
/// renewals of the total and counts it from the next one, so a read that comes after that finds
/// a part too new, and the part the SMC counts is the one the read before found.
#[derive(Clone, Copy)]
struct Renewal {
    adapter: f32,
    with_battery_now: f32,
    with_battery_before: f32,
}

/// What the reads so far showed of the Mac's power, from which `watts` gives the parts' draw
/// only while the total shows that this Mac's total follows them.
#[derive(Default)]
pub(super) struct Draw {
    total: Option<f32>,
    battery: Option<f32>,
    newest: Option<Renewal>,
    before: Option<Renewal>,
    /// Whether the last total that told the two apart counted the battery's part of the read
    /// before.
    counts_battery_before: bool,
}

impl Draw {
    /// The Mac's draw, from one read of the SMC's `total` and of `parts`: what the parts give
    /// where `total` is what the parts of the renewal before gave, and otherwise `total`. None
    /// where neither gives any, since a Mac that runs draws something. Between the renewals of the
    /// two parts after its adapter is pulled, the parts give nothing, and a renewal later the total
    /// does.
    pub(super) fn watts(&mut self, total: Option<f32>, parts: Option<Parts>) -> Option<f32> {
        let drawn = |watts: &f32| *watts > 0.0;
        let watts = self.watts_of_parts(total, parts);
        watts.filter(drawn).or(total).filter(drawn)
    }

    /// What the parts give, `total` where it does not follow them.
    fn watts_of_parts(&mut self, total: Option<f32>, parts: Option<Parts>) -> Option<f32> {
        let (Some(total), Some(parts)) = (total, parts) else {
            *self = Self::default();
            return total;
        };
        self.take(total, parts);

        let (Some(before), Some(newest)) = (self.before, self.newest) else {
            return Some(total);
        };
        let counts_now = follows(total, before.with_battery_now);
        let counts_before = follows(total, before.with_battery_before);
        if !counts_now && !counts_before {
            return Some(total);
        }
        if counts_now != counts_before {
            self.counts_battery_before = counts_before;
        }

        Some(if self.counts_battery_before {
            newest.with_battery_before
        } else {
            newest.with_battery_now
        })
    }

    /// Keeps what one read found, as a renewal of its own where the total or the adapter's part
    /// is new, since the SMC renews the two together.
    fn take(&mut self, total: f32, parts: Parts) {
        let battery_before = self.battery.replace(parts.battery).unwrap_or(parts.battery);
        let total_before = self.total.replace(total);

        let adapter_before = self.newest.map(|newest| newest.adapter);
        if total_before == Some(total) && adapter_before == Some(parts.adapter) {
            return;
        }
        self.before = self.newest.replace(Renewal {
            adapter: parts.adapter,
            with_battery_now: parts.adapter - parts.battery,
            with_battery_before: parts.adapter - battery_before,
        });
    }
}

fn follows(total: f32, draw: f32) -> bool {
    (total - draw).abs() <= APART_WATTS_MAX
}
