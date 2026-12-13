use std::collections::BTreeMap;

use super::{CONTEXT_SECONDS, CPUHistoryWire, CPUObservation, CPUS_MAX, CPUSample, NS, PAGE_CPUS};

impl CPUHistoryWire {
    /// Holds the history to itself: its window, its page, its observations and their order,
    /// the selected one among them, its intervals and its rows. Both the reader's history and
    /// the View's go through it.
    pub(super) fn validate(&mut self) -> Result<(), String> {
        self.observation.validate()?;
        self.validate_window()?;
        self.validate_page()?;
        self.validate_observations()?;
        self.validate_intervals()?;
        self.validate_rows()?;
        if let Some(message) = &self.restoration_error {
            if message.is_empty() {
                return Err("CPU history restoration diagnostic is empty".into());
            }

            if message.chars().count() > 512 {
                return Err("CPU history restoration diagnostic exceeds 512 characters".into());
            }
        }

        Ok(())
    }

    /// Holds the window to the 900 seconds of a context, which `CPUHistory::fraction` divides
    /// by.
    fn validate_window(&self) -> Result<(), String> {
        if self.context_seconds != CONTEXT_SECONDS {
            return Err("CPU history context must contain 900 seconds".into());
        }

        if self.first_ns >= self.end_ns {
            return Err("CPU history context ends before it starts".into());
        }

        if self.end_ns - self.first_ns > CONTEXT_SECONDS * NS {
            return Err("CPU history context exceeds 900 seconds".into());
        }

        Ok(())
    }

    fn validate_page(&self) -> Result<(), String> {
        if self.total > CPUS_MAX {
            return Err("CPU history domain exceeds 1024".into());
        }

        if !self.offset.is_multiple_of(PAGE_CPUS) {
            return Err("CPU history page is not aligned to 32 CPUs".into());
        }

        if self.total == 0 {
            if self.offset != 0 {
                return Err("Empty CPU history has a nonzero page".into());
            }

            if !self.cpus.is_empty() {
                return Err("Empty CPU history contains rows".into());
            }
        } else {
            if self.offset >= self.total {
                return Err("CPU history page lies beyond its domain".into());
            }

            let count = usize::try_from(PAGE_CPUS.min(self.total - self.offset))
                .map_err(|error| error.to_string())?;
            if self.cpus.len() != count {
                return Err("CPU history page has a different row count".into());
            }
        }

        Ok(())
    }

    fn validate_observations(&mut self) -> Result<(), String> {
        if self.observations.is_empty() {
            return Err("CPU history context is empty".into());
        }

        let mut previous = None;
        let mut positions = BTreeMap::new();
        let mut selected = None;
        for (index, sample) in self.observations.iter().enumerate() {
            let point = &sample.observation;
            point.validate()?;
            if !(self.first_ns..self.end_ns).contains(&point.wall_ns) {
                return Err("CPU history observation lies outside the context".into());
            }

            if positions.insert(point.identity(), index).is_some() {
                return Err("CPU history contains duplicate identities".into());
            }

            if previous.is_some_and(|previous| previous >= point.order()) {
                return Err("CPU history observations are not ordered".into());
            }

            previous = Some(point.order());
            if sample.cpu_count > CPUS_MAX {
                return Err("CPU history observation domain exceeds 1024".into());
            }

            if point.identity() == self.observation.identity() {
                if *point != self.observation {
                    return Err("Selected CPU history observation has changed metadata".into());
                }

                if sample.cpu_count != self.total {
                    return Err("Selected CPU history domain differs from the page".into());
                }

                selected = Some(index);
            }
        }
        self.selected_index = selected.ok_or("Selected CPU observation is missing from history")?;

        Ok(())
    }

    fn validate_intervals(&self) -> Result<(), String> {
        let positions = self
            .observations
            .iter()
            .map(|sample| (sample.observation.identity(), sample))
            .collect::<BTreeMap<_, _>>();
        for sample in &self.observations {
            if let Some(previous) = &sample.previous_observation {
                previous.validate()?;
            }
            if sample.interval_available {
                sample.validate_interval()?;
                let previous = sample
                    .previous_observation
                    .as_ref()
                    .ok_or("Available CPU history interval lacks a predecessor")?;
                if let Some(known) = positions.get(&previous.identity()) {
                    if known.cpu_count != sample.cpu_count {
                        return Err("CPU history interval crosses different CPU domains".into());
                    }

                    if known.observation != *previous {
                        return Err("CPU history interval has a changed predecessor".into());
                    }
                }
            }
        }

        Ok(())
    }

    fn validate_rows(&self) -> Result<(), String> {
        for (index, row) in self.cpus.iter().enumerate() {
            let index = u32::try_from(index).map_err(|error| error.to_string())?;
            if row.cpu != self.offset + index {
                return Err("CPU history rows differ from the requested CPU indices".into());
            }

            for (value, sample) in row.busy_percent.iter().zip(&self.observations) {
                if let Some(value) = value {
                    if !value.is_finite() {
                        return Err("CPU history percentage is non-finite".into());
                    }

                    if !(0.0..=100.0).contains(value) {
                        return Err("CPU history percentage lies outside zero to 100".into());
                    }

                    if !sample.interval_available {
                        return Err(
                            "Unavailable CPU history interval contains a measurement".into()
                        );
                    }

                    if row.cpu >= sample.cpu_count {
                        return Err(
                            "CPU history measurement lies outside its observation domain".into(),
                        );
                    }
                }
            }
        }

        Ok(())
    }
}

/// What names a reading within its run and boot: the old recording's publication, or the tick
/// of a reading of the files, which have no publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ReadingNumber {
    Publication(u64),
    Tick(u64),
}

impl CPUObservation {
    fn validate(&self) -> Result<(), String> {
        for text in [&self.run, &self.boot] {
            if text.len() != 32 {
                return Err("CPU history identity has an invalid length".into());
            }

            if !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("CPU history identity is not hexadecimal".into());
            }
        }

        Ok(())
    }

    fn identity(&self) -> (&str, &str, ReadingNumber) {
        let numbered = match self.publication {
            Some(publication) => ReadingNumber::Publication(publication),
            None => ReadingNumber::Tick(self.run_tick),
        };
        (&self.run, &self.boot, numbered)
    }

    fn order(&self) -> (u64, (&str, &str, ReadingNumber)) {
        (self.wall_ns, self.identity())
    }
}

impl CPUSample {
    pub(super) fn validate_interval(&self) -> Result<(), String> {
        if self.cpu_count == 0 {
            return Err("Available CPU history interval has no CPUs".into());
        }

        let before = self
            .previous_observation
            .as_ref()
            .ok_or("Available CPU history interval lacks a predecessor")?;
        let after = &self.observation;
        if before.run != after.run {
            return Err("CPU history interval crosses runs".into());
        }

        if before.boot != after.boot {
            return Err("CPU history interval crosses boots".into());
        }

        match (before.publication, after.publication) {
            (Some(before), Some(after)) => {
                if before.checked_add(1) != Some(after) {
                    return Err("CPU history interval has nonconsecutive publications".into());
                }
            }
            (None, None) => {}
            _ => return Err("CPU history interval crosses recordings".into()),
        }

        if before.run_tick.checked_add(1) != Some(after.run_tick) {
            return Err("CPU history interval has nonconsecutive ticks".into());
        }

        if before.wall_ns >= after.wall_ns {
            return Err("CPU history interval clock does not advance".into());
        }

        if after.wall_ns / NS > (before.wall_ns / NS).saturating_add(1) {
            return Err("CPU history interval crosses an unavailable second".into());
        }

        Ok(())
    }
}
