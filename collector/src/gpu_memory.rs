//! The GPU driver's unified memory and other statistics from the same accelerator snapshot.

use std::io;

use crate::registry::{Entry, Key};

/// The current driver and the property names kept across reconnects.
pub struct GpuMemory {
    accelerator: Option<Accelerator>,
    skip_ticks: u8,
    statistics: Key,
    names: [Key; STATISTICS],
}

struct Accelerator {
    entry: Entry,
    registry_id: u64,
}

// A Mac without an Apple GPU driver needs at most one lookup per minute.
const RETRY_TICKS: u8 = 60;
const _: () = assert!(RETRY_TICKS > 1);
const STATISTICS: usize = 11;

/// Each field is independent. A driver may publish only part of the dictionary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuMemoryReading {
    /// The accelerator's I/O Registry identity during this boot.
    pub registry_id: u64,
    pub in_use_bytes: Option<u64>,
    pub allocated_bytes: Option<u64>,
    pub device_percent: Option<u64>,
    pub renderer_percent: Option<u64>,
    pub tiler_percent: Option<u64>,
    pub recovery_count: Option<u64>,
    /// The driver's raw time. Its clock and unit are unknown.
    pub last_recovery_time: Option<u64>,
    pub driver_in_use_bytes: Option<u64>,
    /// Allocated PB Size in the driver's native units.
    pub allocated_pb_size: Option<u64>,
    pub split_scene_count: Option<u64>,
    pub tiled_scene_bytes: Option<u64>,
}

impl GpuMemoryReading {
    pub(crate) fn from_counts(registry_id: u64, counts: &[Option<u64>; STATISTICS]) -> Self {
        let [
            in_use_bytes,
            allocated_bytes,
            device_percent,
            renderer_percent,
            tiler_percent,
            recovery_count,
            last_recovery_time,
            driver_in_use_bytes,
            allocated_pb_size,
            split_scene_count,
            tiled_scene_bytes,
        ] = *counts;

        Self {
            registry_id,
            in_use_bytes,
            allocated_bytes,
            device_percent: device_percent.filter(|&value| value <= 100),
            renderer_percent: renderer_percent.filter(|&value| value <= 100),
            tiler_percent: tiler_percent.filter(|&value| value <= 100),
            recovery_count,
            last_recovery_time,
            driver_in_use_bytes,
            allocated_pb_size,
            split_scene_count,
            tiled_scene_bytes,
        }
    }
}

/// Keep the driver's keys in the order consumed by `GpuMemoryReading::from_counts`.
pub(crate) fn statistic_keys<T>(
    key: impl Fn(&str) -> io::Result<T>,
) -> io::Result<[T; STATISTICS]> {
    Ok([
        key("In use system memory")?,
        key("Alloc system memory")?,
        key("Device Utilization %")?,
        key("Renderer Utilization %")?,
        key("Tiler Utilization %")?,
        key("recoveryCount")?,
        key("lastRecoveryTime")?,
        key("In use system memory (driver)")?,
        key("Allocated PB Size")?,
        key("SplitSceneCount")?,
        key("TiledSceneBytes")?,
    ])
}

impl GpuMemory {
    /// Cache keys at startup even if the driver is absent on the first tick.
    pub fn open() -> io::Result<Self> {
        Ok(Self {
            accelerator: None,
            skip_ticks: 0,
            statistics: Key::new("PerformanceStatistics")?,
            names: statistic_keys(Key::new)?,
        })
    }

    /// The driver's statistics now, or none where it publishes no dictionary. Each
    /// reading allocates the statistics dictionary, which the I/O Registry gives only as a
    /// CoreFoundation property, so a caller reads it at most once a second.
    #[must_use]
    pub fn read(&mut self) -> Option<GpuMemoryReading> {
        if self.skip_ticks > 0 {
            assert!(self.accelerator.is_none());
            self.skip_ticks -= 1;
            return None;
        }

        match self.read_now() {
            Ok(reading) => Some(reading),
            Err(error) => {
                self.accelerator = None;
                self.skip_ticks = RETRY_TICKS - 1;
                crate::diagnostics::error(format_args!(
                    "collector: GPU statistics read failed: {:?}, retry in {RETRY_TICKS} ticks",
                    error.kind()
                ));
                None
            }
        }
    }

    fn read_now(&mut self) -> io::Result<GpuMemoryReading> {
        let accelerator = if let Some(driver) = &self.accelerator {
            driver
        } else {
            let entry = Entry::find_class(c"AGXAccelerator")?;
            self.accelerator.insert(Accelerator {
                registry_id: entry.registry_id()?,
                entry,
            })
        };
        let counts = accelerator
            .entry
            .dictionary_counts(&self.statistics, &self.names)
            .ok_or(io::ErrorKind::InvalidData)?;
        if !accelerator.entry.attached() {
            return Err(io::ErrorKind::NotConnected.into());
        }

        Ok(GpuMemoryReading::from_counts(
            accelerator.registry_id,
            &counts,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocator_count::allocator_calls_in;

    #[test]
    fn a_missing_accelerator_costs_no_rust_allocation() {
        // Check the retry path by asking for an absent class under the counting allocator.
        let calls = allocator_calls_in(|| {
            let result = Entry::find_class(c"FlightdeckMissingAccelerator");

            assert_eq!(result.err().unwrap().kind(), io::ErrorKind::NotFound);
        });

        assert_eq!(calls, 0);
    }

    /// The tests whose subject is what this Mac's GPU driver gives, which only an Apple silicon
    /// Mac runs. CI's virtual Mac has no Apple GPU driver, so its check skips this module.
    mod this_mac {
        use super::*;

        #[test]
        fn unavailable_statistics_leave_a_gap_until_the_next_lookup() {
            // Withhold the property for one tick and restore it. The next lookup must
            // wait one minute and recover without allocating Rust memory.
            let mut memory = GpuMemory::open().unwrap();
            let original = memory.read().unwrap();
            let missing = Key::new("MissingStatistics").unwrap();
            let statistics = std::mem::replace(&mut memory.statistics, missing);

            assert_eq!(memory.read(), None);
            memory.statistics = statistics;
            let gap = std::array::from_fn::<_, 59, _>(|_| memory.read());

            assert_eq!(gap, [None; 59]);
            let calls = allocator_calls_in(|| {
                let recovered = memory.read().unwrap();
                assert_eq!(recovered.registry_id, original.registry_id);
                assert!(recovered.in_use_bytes.is_some());
            });
            assert_eq!(calls, 0);
        }

        #[test]
        fn reads_the_gpu_memory_of_this_mac() {
            // Goal: the GPU driver of an Apple silicon Mac reports both quantities, and the memory
            // in use fits within what the driver allocated.
            // Method: compare the ID on this Mac's driver statistics to another lookup.
            let mut memory = GpuMemory::open().unwrap();

            let reading = memory.read().unwrap();

            let driver = Entry::of_class(c"AGXAccelerator", "GPU accelerator").unwrap();
            assert_ne!(reading.registry_id, 0);
            assert_eq!(reading.registry_id, driver.registry_id().unwrap());
            let in_use = reading.in_use_bytes.unwrap();
            let allocated = reading.allocated_bytes.unwrap();
            assert!(in_use > 0);
            assert!(in_use <= allocated);
        }
    }
}
