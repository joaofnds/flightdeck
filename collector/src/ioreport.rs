use std::ffi::{CStr, c_char, c_ulong, c_void};
use std::io;
use std::ptr;

use crate::clock::Timebase;
use crate::push_without_growing;

pub struct IOReport {
    valid: bool,
    subscription: Subscription,
    reader: Reader,
}

pub struct IOReportReadings<'a> {
    pub(crate) energy_channel: ChannelIdentity,
    pub(crate) gpu_channel: ChannelIdentity,
    pub gpu_energy_nj: Option<u64>,
    pub gpu_active_ns: &'a [u64],
    pub cores: &'a [States],
}

/// Returned sample and decoding failures contain only bounded numeric context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    NullSample,
    MissingChannels,
    InvalidChannels,
    InvalidChannelName,
    DuplicateChannel,
    ChannelIdentityChanged,
    StateIdentityChanged(usize),
    ChannelCount(isize),
    ChannelLimit(isize),
    CoreLimit(usize),
    ChannelsChanged {
        found: [usize; 3],
        expected: [usize; 3],
    },
    StatesChanged {
        found: i32,
        expected: i32,
    },
    NegativeResidency(i64),
    NanosecondsOverflow(u64),
    NegativeEnergy(i64),
    EnergyOverflow {
        units: u64,
        nj_per_unit: u64,
    },
}

const _: () = assert!(size_of::<ReadError>() <= 56);

impl ReadError {
    fn kind(&self) -> io::ErrorKind {
        match self {
            Self::NullSample => io::ErrorKind::Other,
            Self::ChannelLimit(_) | Self::CoreLimit(_) => io::ErrorKind::QuotaExceeded,
            _ => io::ErrorKind::InvalidData,
        }
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "IOReport read failed: {self:?}")
    }
}

impl std::error::Error for ReadError {}

// Only startup and fixture export convert a read error to an allocating terminal error.
impl From<ReadError> for io::Error {
    fn from(error: ReadError) -> Self {
        Self::new(error.kind(), error)
    }
}

/// What open learned of the channels a read takes, and what the last read found in them,
/// apart from the subscription that samples them, so a test reads a sample an M5 Pro gave.
struct Reader {
    timebase: Timebase,
    channels_key: ChannelsKey,
    raw_elements_key: Owned,
    gpu_energy_nj: Option<u64>,
    /// The nanojoules in one unit of the GPU's energy, learned at open.
    gpu_nj_per_unit: Option<u64>,
    energy_channel: ChannelIdentity,
    gpu: States,
    /// One for each CPU the machine runs, of which the first `counts.core_states` hold the
    /// cores open found.
    cores: Vec<States>,
    /// The channels of each kind open found, which every read finds again.
    counts: ChannelCounts,
}

#[derive(Debug, Clone)]
pub struct States {
    channel_name: Box<[u8]>,
    pub(crate) channel: ChannelIdentity,
    seen: bool,
    active_ns: Vec<u64>,
    /// The index of each state the channel counts as active, learned once at open from the
    /// state names, since `IOReport` allocates for each name it gives.
    active_indices: Vec<i32>,
    /// The most active states learned, which both lists have room for.
    active_states_max: usize,
    /// State names are encoded as 64-bit IDs, available without allocating a name per read.
    state_ids: Vec<u64>,
}

/// The most active performance states read from one channel, three times the 20 a core of
/// the M5 Pro reports.
pub const ACTIVE_STATES_MAX: usize = 64;

impl States {
    /// States that hold `active_ns` as a read would, for a test of what carries them, in this
    /// crate or in one that reads what the collector publishes.
    #[must_use]
    pub fn with_active_ns(active_ns: &[u64]) -> Self {
        let mut states = Self::new(ACTIVE_STATES_MAX);
        states.active_ns.extend_from_slice(active_ns);
        states.active_indices.extend((0..).take(active_ns.len()));
        states
    }

    fn new(active_states_max: usize) -> Self {
        assert!(active_states_max > 0);

        Self {
            channel_name: Box::default(),
            channel: ChannelIdentity::default(),
            seen: false,
            active_ns: Vec::with_capacity(active_states_max),
            active_indices: Vec::with_capacity(active_states_max),
            active_states_max,
            state_ids: Vec::new(),
        }
    }

    /// The channel learned at open, even when the last sample omitted it.
    #[must_use]
    pub fn channel_name(&self) -> &[u8] {
        &self.channel_name
    }

    /// The time spent in each active state, in nanoseconds, at the last read.
    #[must_use]
    pub fn active_ns(&self) -> &[u64] {
        assert!(self.active_ns.len() <= self.active_states_max);
        // A read pushes one time for each active state open learned, and none before it.
        assert!(self.active_ns.len() <= self.active_indices.len());

        &self.active_ns
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChannelIdentity {
    pub(crate) driver_id: u64,
    pub(crate) channel_id: u64,
    pub(crate) unit: u64,
}

impl ChannelIdentity {
    fn of(channel: CFTypeRef) -> Self {
        Self {
            driver_id: unsafe { IOReportChannelGetDriverID(channel) },
            channel_id: unsafe { IOReportChannelGetChannelID(channel) },
            unit: unsafe { IOReportChannelGetUnit(channel) },
        }
    }

    fn check(
        &self,
        channel: CFTypeRef,
        raw_key: &Owned,
        state_ids: &[u64],
    ) -> Result<(), ReadError> {
        // A legend can still name the right core while its payload belongs to another.
        // IOReportTypes.h lays out each IOReportElement as 64 bytes, starting with the
        // provider and channel IDs. IOStateReportValues starts with the state ID at byte 32.
        const ELEMENT_SIZE: usize = 64;

        if *self != Self::of(channel) {
            return Err(ReadError::ChannelIdentityChanged);
        }

        let raw = unsafe { CFDictionaryGetValue(channel, raw_key.0) };
        if raw.is_null() || unsafe { CFGetTypeID(raw) } != unsafe { CFDataGetTypeID() } {
            return Err(ReadError::InvalidChannels);
        }

        let size = state_ids.len().max(1) * ELEMENT_SIZE;
        let bytes = unsafe { CFDataGetBytePtr(raw) };
        if bytes.is_null() || unsafe { CFDataGetLength(raw) } != size.cast_signed() {
            return Err(ReadError::InvalidChannels);
        }

        let elements = unsafe { std::slice::from_raw_parts(bytes, size) };
        for (index, element) in elements.as_chunks::<ELEMENT_SIZE>().0.iter().enumerate() {
            if element[..8] != self.driver_id.to_ne_bytes()
                || element[8..16] != self.channel_id.to_ne_bytes()
            {
                return Err(ReadError::ChannelIdentityChanged);
            }

            if let Some(id) = state_ids.get(index) {
                if element[32..40] != id.to_ne_bytes() {
                    return Err(ReadError::StateIdentityChanged(index));
                }
            }
        }

        Ok(())
    }
}

/// The count of channels of each kind one sample held.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ChannelCounts {
    gpu_energy: usize,
    gpu_states: usize,
    core_states: usize,
}

impl ChannelCounts {
    /// Accept partial subscriptions, but never combine two GPU channels under one name.
    fn learn_check(&self) -> io::Result<()> {
        if self.gpu_energy > 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "IOReport gave {} channels of the GPU's energy",
                    self.gpu_energy
                ),
            ));
        }
        if self.gpu_states > 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "IOReport gave {} channels of the GPU's states",
                    self.gpu_states
                ),
            ));
        }
        if *self == Self::default() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IOReport gave no usable channels",
            ));
        }

        Ok(())
    }

    /// An omitted channel needs a diagnostic even though it yielded no value to decode.
    fn read_check(&self, at_open: &ChannelCounts) -> Result<(), ReadError> {
        if self != at_open {
            return Err(ReadError::ChannelsChanged {
                found: [self.gpu_energy, self.gpu_states, self.core_states],
                expected: [at_open.gpu_energy, at_open.gpu_states, at_open.core_states],
            });
        }

        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    GPUEnergy,
    GPUStates,
    CoreStates,
}

impl Kind {
    fn of(channel: CFTypeRef) -> Option<Kind> {
        let name = unsafe { IOReportChannelGetChannelName(channel) };

        if ENERGY_MODEL.holds(channel) {
            if is(name, c"GPU Energy") {
                return Some(Kind::GPUEnergy);
            }
        }
        if GPU_PERFORMANCE_STATES.holds(channel) {
            if is(name, c"GPUPH") {
                return Some(Kind::GPUStates);
            }
        }
        if CPU_CORE_PERFORMANCE_STATES.holds(channel) {
            return Some(Kind::CoreStates);
        }

        None
    }
}

/// A group of `IOReport`'s channels, and the subgroup within it where only one is wanted.
struct Group {
    name: &'static CStr,
    subgroup: Option<&'static CStr>,
}

const ENERGY_MODEL: Group = Group {
    name: c"Energy Model",
    subgroup: None,
};
const GPU_PERFORMANCE_STATES: Group = Group {
    name: c"GPU Stats",
    subgroup: Some(c"GPU Performance States"),
};
const CPU_CORE_PERFORMANCE_STATES: Group = Group {
    name: c"CPU Stats",
    subgroup: Some(c"CPU Core Performance States"),
};

impl Group {
    /// Whether `channel` is in this group, and in its subgroup where it has one.
    fn holds(&self, channel: CFTypeRef) -> bool {
        assert!(!self.name.is_empty());

        if !is(unsafe { IOReportChannelGetGroup(channel) }, self.name) {
            return false;
        }
        let Some(subgroup) = self.subgroup else {
            return true;
        };
        assert!(!subgroup.is_empty());

        is(unsafe { IOReportChannelGetSubGroup(channel) }, subgroup)
    }
}

/// `IOReport`'s subscription to the channels a read takes, and the channels it subscribed to.
enum Subscription {
    Native {
        handle: Owned,
        channels: Owned,
    },
    #[cfg(test)]
    Fixture(tests::read_tests::Samples),
}

impl Subscription {
    fn new(wanted: &Owned) -> io::Result<Self> {
        assert!(!wanted.0.is_null());

        let mut channels = ptr::null();
        let handle = unsafe {
            IOReportCreateSubscription(ptr::null(), wanted.0, &raw mut channels, 0, ptr::null())
        };
        let handle = Owned::new(handle, "subscribing to IOReport's channels");
        let channels = Owned::new(channels, "listing the channels IOReport subscribed to");

        Ok(Self::Native {
            handle: handle?,
            channels: channels?,
        })
    }

    /// Takes a sample of every channel the subscription holds.
    fn sample(&self) -> Result<Owned, ReadError> {
        let samples = match self {
            Self::Native { handle, channels } => {
                assert!(!handle.0.is_null());
                assert!(!channels.0.is_null());
                unsafe { IOReportCreateSamples(handle.0, channels.0, ptr::null()) }
            }
            #[cfg(test)]
            Self::Fixture(samples) => samples.sample(),
        };
        if samples.is_null() {
            return Err(ReadError::NullSample);
        }
        Ok(Owned(samples))
    }
}

/// The key under which `IOReport`'s dictionaries hold their list of channels.
struct ChannelsKey(Owned);

impl ChannelsKey {
    fn new() -> io::Result<Self> {
        Ok(Self(string(c"IOReportChannels")?))
    }

    fn channels_of(&self, dictionary: &Owned) -> Result<CFTypeRef, ReadError> {
        assert!(!self.0.0.is_null());
        assert!(!dictionary.0.is_null());

        let channels = unsafe { CFDictionaryGetValue(dictionary.0, self.0.0) };
        if channels.is_null() {
            return Err(ReadError::MissingChannels);
        }
        if unsafe { CFGetTypeID(channels) } != unsafe { CFArrayGetTypeID() } {
            return Err(ReadError::InvalidChannels);
        }

        Ok(channels)
    }
}

/// A CoreFoundation object a create or copy call returned, which is never null and which only
/// this owner releases.
struct Owned(CFTypeRef);

impl Owned {
    /// Owns `object`, which the call `call` names returned, or reports the call where it
    /// returned null.
    fn new(object: CFTypeRef, call: &str) -> io::Result<Self> {
        assert!(!call.is_empty());

        if object.is_null() {
            return Err(io::Error::other(format!("{call} returned null")));
        }

        Ok(Self(object))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        assert!(!self.0.is_null());

        unsafe { CFRelease(self.0) };
    }
}

type CFTypeRef = *const c_void;

/// The callbacks an array runs on its values, as CoreFoundation declares them.
#[repr(C)]
struct CFArrayCallBacks {
    version: isize,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
}

const _: () = assert!(size_of::<CFArrayCallBacks>() == 40);
const _: () = assert!(align_of::<CFArrayCallBacks>() == 8);

const UTF8: u32 = 0x0800_0100;
/// `kCFPropertyListBinaryFormat_v1_0`.
const BINARY_FORMAT_V1_0: isize = 200;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: CFArrayCallBacks;
    fn CFRelease(object: CFTypeRef);
    fn CFGetTypeID(object: CFTypeRef) -> c_ulong;
    fn CFArrayGetTypeID() -> c_ulong;
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFArrayCreateMutable(
        allocator: CFTypeRef,
        capacity: isize,
        callbacks: *const CFArrayCallBacks,
    ) -> CFTypeRef;
    fn CFArrayAppendValue(array: CFTypeRef, value: CFTypeRef);
    fn CFDictionaryGetValue(dictionary: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFDictionarySetValue(dictionary: CFTypeRef, key: CFTypeRef, value: CFTypeRef);
    fn CFStringCreateWithCString(
        allocator: CFTypeRef,
        text: *const c_char,
        encoding: u32,
    ) -> CFTypeRef;
    fn CFStringGetCString(text: CFTypeRef, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFStringGetLength(text: CFTypeRef) -> isize;
    fn CFPropertyListCreateData(
        allocator: CFTypeRef,
        property_list: CFTypeRef,
        format: isize,
        options: c_ulong,
        error: *mut CFTypeRef,
    ) -> CFTypeRef;
    fn CFDataGetLength(data: CFTypeRef) -> isize;
    fn CFDataGetTypeID() -> c_ulong;
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
}

// Apple documents none of IOReport, so the meaning of the last three arguments of
// IOReportCopyChannelsInGroup is unknown, and the collector passes 0 for each.
#[link(name = "IOReport")]
unsafe extern "C" {
    fn IOReportCopyChannelsInGroup(
        group: CFTypeRef,
        subgroup: CFTypeRef,
        unknown_1: u64,
        unknown_2: u64,
        unknown_3: u64,
    ) -> CFTypeRef;
    fn IOReportMergeChannels(into: CFTypeRef, from: CFTypeRef, unused: CFTypeRef);
    fn IOReportCreateSubscription(
        unused: CFTypeRef,
        desired: CFTypeRef,
        subscribed: *mut CFTypeRef,
        channel_id: u64,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn IOReportCreateSamples(
        subscription: CFTypeRef,
        subscribed: CFTypeRef,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn IOReportChannelGetGroup(channel: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetSubGroup(channel: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetChannelName(channel: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetUnitLabel(channel: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetChannelID(channel: CFTypeRef) -> u64;
    fn IOReportChannelGetDriverID(channel: CFTypeRef) -> u64;
    fn IOReportChannelGetUnit(channel: CFTypeRef) -> u64;
    fn IOReportSimpleGetIntegerValue(channel: CFTypeRef, index: i32) -> i64;
    fn IOReportStateGetCount(channel: CFTypeRef) -> i32;
    fn IOReportStateGetIDForIndex(channel: CFTypeRef, index: i32) -> u64;
    fn IOReportStateGetNameForIndex(channel: CFTypeRef, index: i32) -> CFTypeRef;
    fn IOReportStateGetResidency(channel: CFTypeRef, index: i32) -> i64;
}

impl IOReport {
    pub fn open(timebase: Timebase, cpu_limit: usize) -> io::Result<Self> {
        assert!(cpu_limit > 0);

        let mut reader = Reader::new(timebase, cpu_limit)?;

        let wanted = open_groups(channels_in_group)?;
        open_keep_read_channels(&wanted, &reader.channels_key)?;

        let subscription = Subscription::new(&wanted)?;

        reader.learn(&subscription.sample()?)?;
        reader.check_timebase()?;

        Ok(Self {
            valid: false,
            subscription,
            reader,
        })
    }

    pub fn read(&mut self) -> Result<(), ReadError> {
        self.valid = false;
        let samples = self.subscription.sample()?;
        let result = self.reader.read(&samples);
        self.valid = self.reader.gpu_energy_nj.is_some()
            || !self.gpu().active_ns().is_empty()
            || self.cores().iter().any(|core| !core.active_ns().is_empty());

        result
    }

    /// Only channels decoded in full on the latest attempt, even if a sibling failed.
    /// Missing state channels have empty times, preserving each core's original slot.
    #[must_use]
    pub fn reading(&self) -> Option<IOReportReadings<'_>> {
        self.valid.then(|| IOReportReadings {
            energy_channel: self.reader.energy_channel,
            gpu_channel: self.gpu().channel,
            gpu_energy_nj: self.gpu_energy_nj(),
            gpu_active_ns: self.gpu().active_ns(),
            cores: self.cores(),
        })
    }

    /// The energy the GPU had spent at the last read, in nanojoules.
    #[must_use]
    fn gpu_energy_nj(&self) -> Option<u64> {
        self.reader.gpu_energy_nj()
    }

    /// The GPU's performance states.
    #[must_use]
    fn gpu(&self) -> &States {
        self.reader.gpu()
    }

    /// The performance states of each core open found.
    #[must_use]
    fn cores(&self) -> &[States] {
        self.reader.cores()
    }
}

impl Reader {
    /// A reader with room for a core on each of `cpu_limit` CPUs, which has learned nothing.
    fn new(timebase: Timebase, cpu_limit: usize) -> io::Result<Self> {
        assert!(cpu_limit > 0);

        Ok(Self {
            timebase,
            channels_key: ChannelsKey::new()?,
            raw_elements_key: string(c"RawElements")?,
            gpu_energy_nj: None,
            gpu_nj_per_unit: None,
            energy_channel: ChannelIdentity::default(),
            gpu: States::new(ACTIVE_STATES_MAX),
            cores: (0..cpu_limit)
                .map(|_| States::new(ACTIVE_STATES_MAX))
                .collect(),
            counts: ChannelCounts::default(),
        })
    }

    /// Learns from one sample the GPU's energy unit and which states of the GPU and of every
    /// core are active, so a read finds each active state by its index and asks `IOReport` for
    /// no state's name.
    fn learn(&mut self, samples: &Owned) -> io::Result<()> {
        assert_eq!(ChannelCounts::default(), self.counts);

        let channels = self.channels_key.channels_of(samples)?;

        let mut counts = ChannelCounts::default();
        for channel in each(channels)? {
            match Kind::of(channel) {
                Some(Kind::GPUEnergy) => {
                    match learn_nj_per_unit(channel) {
                        Ok(unit) => self.gpu_nj_per_unit = Some(unit),
                        Err(error) => crate::diagnostics::error(format_args!(
                            "collector: omitting GPU energy: {error}"
                        )),
                    }
                    self.energy_channel = ChannelIdentity::of(channel);
                    counts.gpu_energy += 1;
                }
                Some(Kind::GPUStates) => {
                    learn_active_states(channel, &mut self.gpu)?;
                    counts.gpu_states += 1;
                }
                Some(Kind::CoreStates) => {
                    learn_active_states(channel, core_at(&mut self.cores, counts.core_states)?)?;
                    counts.core_states += 1;
                }
                None => {}
            }
        }
        counts.learn_check()?;
        let cores = &mut self.cores[..counts.core_states];
        cores.sort_unstable_by(|left, right| left.channel_name().cmp(right.channel_name()));
        if cores
            .windows(2)
            .any(|pair| pair[0].channel_name() == pair[1].channel_name())
        {
            return Err(ReadError::DuplicateChannel.into());
        }

        self.counts = counts;

        assert!(self.counts.core_states <= self.cores.len());
        Ok(())
    }

    fn check_timebase(&mut self) -> io::Result<()> {
        let ticks_24_mhz = self.timebase.checked_nanoseconds(24_000_000) == Some(1_000_000_000);
        let gpu = (self.counts.gpu_states == 1).then_some(&mut self.gpu);
        let mut usable = self.gpu_nj_per_unit.is_some();
        for states in self.cores[..self.counts.core_states].iter_mut().chain(gpu) {
            match states.channel.unit {
                MACH_TICKS => {}
                TICKS_24_MHZ if ticks_24_mhz => {}
                _ => {
                    crate::diagnostics::error(format_args!(
                        "collector: IOReport state unit incompatible with Mach ticks: {:?}",
                        states.channel
                    ));
                    states.active_indices.clear();
                }
            }
            usable |= !states.active_indices.is_empty();
        }

        if !usable {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IOReport gave no channels with usable units",
            ));
        }

        Ok(())
    }

    fn read(&mut self, samples: &Owned) -> Result<(), ReadError> {
        assert_ne!(self.counts, ChannelCounts::default());
        assert!(self.counts.core_states <= self.cores.len());

        self.gpu_energy_nj = None;
        self.gpu.active_ns.clear();
        for core in &mut self.cores[..self.counts.core_states] {
            core.active_ns.clear();
            core.seen = false;
        }

        let channels = self.channels_key.channels_of(samples)?;
        let mut first_error = None;
        let mut counts = ChannelCounts::default();
        for channel in each(channels)? {
            let result = match Kind::of(channel) {
                Some(Kind::GPUEnergy) => {
                    counts.gpu_energy += 1;
                    self.read_energy(channel, counts.gpu_energy)
                }
                Some(Kind::GPUStates) => {
                    counts.gpu_states += 1;
                    if self.counts.gpu_states == 0 {
                        continue;
                    }

                    if counts.gpu_states > 1 {
                        self.gpu.active_ns.clear();
                        Err(ReadError::DuplicateChannel)
                    } else {
                        read_active_states(
                            self.timebase,
                            channel,
                            &self.raw_elements_key,
                            &mut self.gpu,
                        )
                    }
                }
                Some(Kind::CoreStates) => {
                    counts.core_states += 1;
                    read_core(
                        self.timebase,
                        channel,
                        &self.raw_elements_key,
                        &mut self.cores[..self.counts.core_states],
                    )
                }
                None => continue,
            };
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }

        if counts.core_states > self.counts.core_states {
            return Err(ReadError::CoreLimit(self.counts.core_states));
        }

        counts.read_check(&self.counts)?;
        first_error.map_or(Ok(()), Err)
    }

    fn read_energy(&mut self, channel: CFTypeRef, count: usize) -> Result<(), ReadError> {
        let Some(nj_per_unit) = self.gpu_nj_per_unit else {
            return Ok(());
        };

        if count > 1 {
            self.gpu_energy_nj = None;
            return Err(ReadError::DuplicateChannel);
        }

        self.energy_channel
            .check(channel, &self.raw_elements_key, &[])?;
        self.gpu_energy_nj = Some(read_energy_nj(channel, nj_per_unit)?);

        Ok(())
    }

    fn gpu_energy_nj(&self) -> Option<u64> {
        // A read counts whole units of the energy, and none before it.
        if let Some(energy) = self.gpu_energy_nj {
            assert!(
                self.gpu_nj_per_unit
                    .is_some_and(|unit| energy.is_multiple_of(unit))
            );
        }

        self.gpu_energy_nj
    }

    fn gpu(&self) -> &States {
        assert!(self.gpu.active_ns.len() <= self.gpu.active_indices.len());

        &self.gpu
    }

    fn cores(&self) -> &[States] {
        assert!(self.counts.core_states <= self.cores.len());

        &self.cores[..self.counts.core_states]
    }
}

/// Where `fixture` writes the channels of the groups a read takes on this Mac, and one sample
/// of those a read keeps, each a binary property list, which a test reads as a Mac gave them.
pub struct Fixture<W: io::Write> {
    pub groups: W,
    pub sample: W,
}

/// Writes the channels of the groups a read takes, and a sample of those it keeps, as open and
/// a read take them.
pub fn fixture(into: &mut Fixture<impl io::Write>) -> io::Result<()> {
    let channels_key = ChannelsKey::new()?;

    let wanted = open_groups(channels_in_group)?;
    fixture_write(&wanted, &mut into.groups)?;
    open_keep_read_channels(&wanted, &channels_key)?;

    let subscription = Subscription::new(&wanted)?;
    fixture_write(&subscription.sample()?, &mut into.sample)
}

/// Writes `object` into `into` as a binary property list.
fn fixture_write(object: &Owned, into: &mut impl io::Write) -> io::Result<()> {
    assert!(!object.0.is_null());

    let data = unsafe {
        CFPropertyListCreateData(
            ptr::null(),
            object.0,
            BINARY_FORMAT_V1_0,
            0,
            ptr::null_mut(),
        )
    };
    let data = Owned::new(data, "writing a property list")?;

    let size = usize::try_from(unsafe { CFDataGetLength(data.0) })
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let bytes = unsafe { CFDataGetBytePtr(data.0) };
    if bytes.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "CoreFoundation wrote a property list with no bytes",
        ));
    }

    into.write_all(unsafe { std::slice::from_raw_parts(bytes, size) })
}

/// The channels of every group a read takes from, more than a read keeps.
fn open_groups(copy: impl Fn(&Group) -> io::Result<Owned>) -> io::Result<Owned> {
    let mut wanted = None;
    for group in [
        &ENERGY_MODEL,
        &GPU_PERFORMANCE_STATES,
        &CPU_CORE_PERFORMANCE_STATES,
    ] {
        match copy(group) {
            Ok(channels) => {
                if let Some(first) = &wanted {
                    open_merge_group(first, &channels);
                } else {
                    wanted = Some(channels);
                }
            }
            Err(error) => crate::diagnostics::error(format_args!(
                "collector: omitting IOReport group {:?}: {error}",
                group.name
            )),
        }
    }

    wanted.ok_or_else(|| io::Error::other("no IOReport group opened"))
}

fn channels_in_group(group: &Group) -> io::Result<Owned> {
    assert!(!group.name.is_empty());
    if let Some(subgroup) = group.subgroup {
        assert!(!subgroup.is_empty());
    }

    let name = string(group.name)?;
    let subgroup = group.subgroup.map(string).transpose()?;

    let channels = unsafe {
        IOReportCopyChannelsInGroup(
            name.0,
            subgroup.as_ref().map_or(ptr::null(), |subgroup| subgroup.0),
            0,
            0,
            0,
        )
    };
    Owned::new(channels, "copying IOReport's channels in a group")
}

fn open_merge_group(into: &Owned, more: &Owned) {
    assert!(!into.0.is_null());
    assert!(!more.0.is_null());

    unsafe { IOReportMergeChannels(into.0, more.0, ptr::null()) };
}

/// Keeps in `channels` only those a read takes, so each sample copies the 20 channels an M5 Pro
/// reads rather than the 383 the groups hold.
fn open_keep_read_channels(channels: &Owned, key: &ChannelsKey) -> io::Result<()> {
    assert!(!channels.0.is_null());

    let all = key.channels_of(channels)?;

    let kept = unsafe { CFArrayCreateMutable(ptr::null(), 0, &raw const kCFTypeArrayCallBacks) };
    let kept = Owned::new(kept, "creating an array")?;

    for channel in each(all)? {
        if Kind::of(channel).is_some() {
            unsafe { CFArrayAppendValue(kept.0, channel) };
        }
    }
    unsafe { CFDictionarySetValue(channels.0, key.0.0, kept.0) };

    Ok(())
}

/// The most channels walked in one list, past ten times the 383 the groups the collector reads
/// hold on an M5 Pro.
const CHANNELS_MAX: isize = 4096;

/// Each channel in `array`, or an error where its count is not a count within the bound on
/// walking one.
fn each(array: CFTypeRef) -> Result<impl Iterator<Item = CFTypeRef>, ReadError> {
    assert!(!array.is_null());

    let channel_count = unsafe { CFArrayGetCount(array) };
    each_channel_count_check(channel_count)?;

    Ok((0..channel_count).map(move |index| unsafe { CFArrayGetValueAtIndex(array, index) }))
}

/// Checks that a list's count of channels is a count, and within the bound on walking one.
fn each_channel_count_check(channel_count: isize) -> Result<(), ReadError> {
    if channel_count < 0 {
        return Err(ReadError::ChannelCount(channel_count));
    }
    if channel_count > CHANNELS_MAX {
        return Err(ReadError::ChannelLimit(channel_count));
    }

    Ok(())
}

/// The next slot at open, bounded by the machine's CPU limit.
fn core_at(cores: &mut [States], index: usize) -> Result<&mut States, ReadError> {
    let count = cores.len();
    assert!(count > 0);
    assert!(index <= count);

    cores.get_mut(index).ok_or(ReadError::CoreLimit(count))
}

/// IOReportTypes.h encodes time in the high byte. The Mach tick scale is cardinal 1.
/// A 24 MHz tick is 1/24 of a microsecond, with the exponent -6 offset by 127.
const MACH_TICKS: u64 = 0x0101_0000_0000_0000;
const TICKS_24_MHZ: u64 = 0x0100_0079_8000_0018;

/// Learns which of `channel`'s states count as active into `into`, whose room it does not
/// grow, so a channel with more active states than that is an error.
fn learn_active_states(channel: CFTypeRef, into: &mut States) -> io::Result<()> {
    assert!(into.active_states_max <= into.active_indices.capacity());

    let state_count = unsafe { IOReportStateGetCount(channel) };
    learn_active_states_count_check(state_count)?;

    into.channel_name = channel_name(channel, &mut [0; 64])?.into();
    into.channel = ChannelIdentity::of(channel);
    into.state_ids = (0..state_count)
        .map(|index| unsafe { IOReportStateGetIDForIndex(channel, index) })
        .collect();
    into.active_indices.clear();
    for index in 0..state_count {
        let name = unsafe { IOReportStateGetNameForIndex(channel, index) };
        if !learn_active_states_is_active(name)? {
            continue;
        }

        if into.active_indices.len() == into.active_states_max {
            return Err(io::Error::new(
                io::ErrorKind::QuotaExceeded,
                format!(
                    "an IOReport channel reported active states past {}",
                    into.active_states_max
                ),
            ));
        }

        push_without_growing(&mut into.active_indices, index);
    }
    Ok(())
}

/// Whether the state `name` names counts as active, or an error where `IOReport` gave the state
/// no name.
fn learn_active_states_is_active(name: CFTypeRef) -> io::Result<bool> {
    if name.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IOReport gave a state no name",
        ));
    }

    for inactive in [c"OFF", c"IDLE", c"DOWN"] {
        if is(name, inactive) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The most states learned from one channel, past ten times the 22 a core of the M5 Pro
/// reports.
const STATES_MAX: i32 = 256;

/// Checks that a channel's count of states is a count, and within the bound on learning them.
fn learn_active_states_count_check(state_count: i32) -> io::Result<()> {
    if state_count < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("an IOReport channel reported {state_count} states"),
        ));
    }
    if state_count > STATES_MAX {
        return Err(io::Error::new(
            io::ErrorKind::QuotaExceeded,
            format!("an IOReport channel reported {state_count} states, past {STATES_MAX}"),
        ));
    }

    Ok(())
}

fn read_core(
    timebase: Timebase,
    channel: CFTypeRef,
    raw_key: &Owned,
    cores: &mut [States],
) -> Result<(), ReadError> {
    let mut buffer = [0; 64];
    let name = channel_name(channel, &mut buffer)?;
    let index = cores
        .binary_search_by_key(&name, States::channel_name)
        .map_err(|_| ReadError::InvalidChannelName)?;
    let core = &mut cores[index];
    if core.seen {
        core.active_ns.clear();
        return Err(ReadError::DuplicateChannel);
    }

    core.seen = true;
    read_active_states(timebase, channel, raw_key, core)
}

/// Reads the time `channel` spent in each state `into` learned as active. A channel whose
/// states changed since then is an error, since the learned indices name other states.
fn read_active_states(
    timebase: Timebase,
    channel: CFTypeRef,
    raw_key: &Owned,
    into: &mut States,
) -> Result<(), ReadError> {
    let state_count = unsafe { IOReportStateGetCount(channel) };
    let expected = i32::try_from(into.state_ids.len()).map_err(|_| ReadError::InvalidChannels)?;
    if state_count != expected {
        return Err(ReadError::StatesChanged {
            found: state_count,
            expected,
        });
    }

    // Learning bounded the states and the active ones among them.
    assert!(state_count <= STATES_MAX);
    into.channel.check(channel, raw_key, &into.state_ids)?;

    assert!(into.active_indices.len() <= into.active_states_max);
    assert!(into.active_states_max <= ACTIVE_STATES_MAX);
    let mut times = [0; ACTIVE_STATES_MAX];
    for (time, &index) in times.iter_mut().zip(&into.active_indices) {
        assert!(index < state_count);
        let residency = unsafe { IOReportStateGetResidency(channel, index) };
        let ticks = read_active_states_residency(residency)?;
        let nanoseconds = timebase
            .checked_nanoseconds(ticks)
            .ok_or(ReadError::NanosecondsOverflow(ticks))?;
        *time = nanoseconds;
    }

    into.active_ns.clear();
    into.active_ns
        .extend_from_slice(&times[..into.active_indices.len()]);

    Ok(())
}

/// The ticks of the time in a state `IOReport` gave as `residency`, or an error where it is
/// negative.
fn read_active_states_residency(residency: i64) -> Result<u64, ReadError> {
    u64::try_from(residency).map_err(|_| ReadError::NegativeResidency(residency))
}

/// The units `IOReport` can give an energy in, each with the nanojoules in one of it.
const ENERGY_UNITS: [(&CStr, u64); 3] = [(c"nJ", 1), (c"uJ", 1_000), (c"mJ", 1_000_000)];

const _: () = assert!(ENERGY_UNITS[0].1 == 1);
const _: () = assert!(ENERGY_UNITS[1].1 == ENERGY_UNITS[0].1 * 1_000);
const _: () = assert!(ENERGY_UNITS[2].1 == ENERGY_UNITS[1].1 * 1_000);

/// The nanojoules in one unit of the energy `channel` gives.
fn learn_nj_per_unit(channel: CFTypeRef) -> io::Result<u64> {
    let nj_per_unit = learn_nj_per_unit_of(unsafe { IOReportChannelGetUnitLabel(channel) })?;

    assert!(nj_per_unit >= ENERGY_UNITS[0].1);
    assert!(nj_per_unit <= ENERGY_UNITS[2].1);
    Ok(nj_per_unit)
}

/// The nanojoules in one of the unit `unit` labels, or an error where it labels no unit of
/// `ENERGY_UNITS`.
fn learn_nj_per_unit_of(unit: CFTypeRef) -> io::Result<u64> {
    for (label, nj_per_unit) in ENERGY_UNITS {
        if is(unit, label) {
            return Ok(nj_per_unit);
        }
    }

    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "IOReport gave the GPU's energy in an unknown unit",
    ))
}

/// Reads the energy `channel` gives in units of `nj_per_unit` nanojoules, which open learned.
fn read_energy_nj(channel: CFTypeRef, nj_per_unit: u64) -> Result<u64, ReadError> {
    assert!(nj_per_unit > 0);

    let value = unsafe { IOReportSimpleGetIntegerValue(channel, 0) };
    let energy_nj = read_energy_nj_of(value, nj_per_unit)?;

    assert!(energy_nj.is_multiple_of(nj_per_unit));
    Ok(energy_nj)
}

/// The nanojoules in `value` units of `nj_per_unit` nanojoules each, or an error where the value
/// is negative or its nanojoules pass what a u64 counts.
fn read_energy_nj_of(value: i64, nj_per_unit: u64) -> Result<u64, ReadError> {
    assert!(
        ENERGY_UNITS
            .iter()
            .any(|&(_, nj_per_unit_listed)| nj_per_unit_listed == nj_per_unit)
    );

    let units = u64::try_from(value).map_err(|_| ReadError::NegativeEnergy(value))?;
    let energy_nj = units
        .checked_mul(nj_per_unit)
        .ok_or(ReadError::EnergyOverflow { units, nj_per_unit })?;

    Ok(energy_nj)
}

fn string(text: &CStr) -> io::Result<Owned> {
    assert!(!text.is_empty());

    let created = unsafe { CFStringCreateWithCString(ptr::null(), text.as_ptr(), UTF8) };
    Owned::new(created, "creating a string")
}

fn channel_name(channel: CFTypeRef, buffer: &mut [u8; 64]) -> Result<&[u8], ReadError> {
    let text = unsafe { IOReportChannelGetChannelName(channel) };
    if text.is_null() {
        return Err(ReadError::InvalidChannelName);
    }

    let size = buffer.len().cast_signed();
    let converted = unsafe { CFStringGetCString(text, buffer.as_mut_ptr().cast(), size, UTF8) };
    if converted == 0 {
        return Err(ReadError::InvalidChannelName);
    }

    let name = CStr::from_bytes_until_nul(buffer).map_err(|_| ReadError::InvalidChannelName)?;
    let length = unsafe { CFStringGetLength(text) };
    if name.is_empty() || !name.to_bytes().is_ascii() || name.count_bytes().cast_signed() != length
    {
        return Err(ReadError::InvalidChannelName);
    }

    Ok(name.to_bytes())
}

/// Whether `text` is a string that holds `want`. A string the buffer cannot hold is longer than
/// `want`, which fits it, so it is not `want`.
fn is(text: CFTypeRef, want: &CStr) -> bool {
    let mut buffer = [0_u8; 64];
    assert!(!want.is_empty());
    assert!(want.count_bytes() < buffer.len());

    if text.is_null() {
        return false;
    }

    let size = buffer.len().cast_signed();
    let converted = unsafe { CFStringGetCString(text, buffer.as_mut_ptr().cast(), size, UTF8) };
    if converted == 0 {
        return false;
    }

    CStr::from_bytes_until_nul(&buffer).is_ok_and(|copied| copied == want)
}

#[cfg(test)]
#[path = "ioreport"]
pub(crate) mod tests {
    use super::*;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRetain(object: CFTypeRef) -> CFTypeRef;
        fn CFGetRetainCount(object: CFTypeRef) -> isize;
        fn CFDictionaryCreateMutable(
            allocator: CFTypeRef,
            capacity: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFTypeRef;
        fn CFDataCreate(allocator: CFTypeRef, bytes: *const u8, size: isize) -> CFTypeRef;
        fn CFArrayRemoveValueAtIndex(array: CFTypeRef, index: isize);
        fn CFArrayExchangeValuesAtIndices(array: CFTypeRef, first: isize, second: isize);
        fn CFNumberCreate(allocator: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
        fn CFPropertyListCreateWithData(
            allocator: CFTypeRef,
            data: CFTypeRef,
            options: c_ulong,
            format: *mut isize,
            error: *mut CFTypeRef,
        ) -> CFTypeRef;
    }

    /// `kCFPropertyListMutableContainersAndLeaves`.
    const MUTABLE_CONTAINERS_AND_LEAVES: c_ulong = 2;
    /// `kCFNumberSInt64Type`.
    const SINT64_TYPE: isize = 4;
    /// `kIOReportUnit_uJ`, energy at a scale of 10^-6, which IOReportTypes.h makes from
    /// `kIOReportQuantityEnergy`, 3, in the top byte and the exponent -6 offset by 127 in the
    /// byte below the low 32 bits.
    const UNIT_UJ: i64 = 0x0300_0079_0000_0000;

    /// The object the binary property list `bytes` holds, every container and leaf of it
    /// mutable, as `IOReport` gives its dictionaries.
    fn property_list(bytes: &[u8]) -> Owned {
        let size = isize::try_from(bytes.len()).unwrap();
        let data = unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), size) };
        let data = Owned::new(data, "creating data").unwrap();

        let object = unsafe {
            CFPropertyListCreateWithData(
                ptr::null(),
                data.0,
                MUTABLE_CONTAINERS_AND_LEAVES,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        Owned::new(object, "reading a property list").unwrap()
    }

    #[path = "read_tests.rs"]
    pub(crate) mod read_tests;

    pub(crate) fn one_core() -> IOReport {
        read_tests::fixture(Some(read_tests::Failure::NullSample))
    }

    pub(crate) fn fail_read(ioreport: &mut IOReport) {
        read_tests::set_read(ioreport, 1);
    }

    /// The channels of the groups a read takes from, 383 of them, as an M5 Pro gave them to
    /// `ioreport_fixture`.
    fn m5_pro_groups() -> Owned {
        property_list(include_bytes!("../fixtures/ioreport/m5_pro_groups.plist"))
    }

    /// One sample of the 20 channels a read takes, the GPU's energy, its states and 18 cores,
    /// as an M5 Pro gave it to `ioreport_fixture`.
    fn m5_pro_sample() -> Owned {
        property_list(include_bytes!("../fixtures/ioreport/m5_pro_sample.plist"))
    }

    /// A reader with room for the cores of `cpu_limit` CPUs that learned from the M5 Pro's
    /// sample, and reads its ticks as nanoseconds.
    fn learned_from_m5_pro(cpu_limit: usize) -> Reader {
        let mut reader = Reader::new(Timebase::NANOSECOND_TICKS, cpu_limit).unwrap();
        reader.learn(&m5_pro_sample()).unwrap();
        reader
    }

    /// Makes `channel` give its values in `unit`, as `IOReport` encodes a unit.
    fn with_unit(channel: CFTypeRef, unit: i64) {
        let info_key = string(c"IOReportChannelInfo").unwrap();
        let unit_key = string(c"IOReportChannelUnit").unwrap();
        let info = unsafe { CFDictionaryGetValue(channel, info_key.0) };
        assert!(!info.is_null());

        let number = unsafe { CFNumberCreate(ptr::null(), SINT64_TYPE, (&raw const unit).cast()) };
        let number = Owned::new(number, "creating a number").unwrap();

        unsafe { CFDictionarySetValue(info, unit_key.0, number.0) };
    }

    /// The first channel of `kind` among the channels `samples` holds.
    fn first_channel(samples: &Owned, kind: Kind) -> CFTypeRef {
        let channels_key = ChannelsKey::new().unwrap();
        each(channels_key.channels_of(samples).unwrap())
            .unwrap()
            .find(|&channel| Kind::of(channel) == Some(kind))
            .unwrap()
    }

    /// A new, empty dictionary, which with no callbacks compares its keys as pointers and
    /// holds its values without retaining them.
    fn empty_dictionary() -> Owned {
        let dictionary =
            unsafe { CFDictionaryCreateMutable(ptr::null(), 0, ptr::null(), ptr::null()) };
        Owned::new(dictionary, "creating a dictionary").unwrap()
    }

    #[test]
    fn refuses_to_own_null() {
        // Goal: a CoreFoundation call that returned null is an error, never an object a drop
        // would release.
        // Method: own a null pointer, as a create or copy call that failed returns.
        let owned = Owned::new(ptr::null(), "creating an object");

        assert_eq!(
            Some(io::ErrorKind::Other),
            owned.err().map(|error| error.kind())
        );
    }

    #[test]
    fn releases_the_object_it_owns() {
        // Goal: dropping an owner releases its object once, so no object leaks.
        // Method: take a second reference to a new array, drop its owner, and count the
        // references left.
        let array =
            unsafe { CFArrayCreateMutable(ptr::null(), 0, &raw const kCFTypeArrayCallBacks) };
        let owned = Owned::new(array, "creating an array").unwrap();
        unsafe { CFRetain(array) };

        drop(owned);

        let references = unsafe { CFGetRetainCount(array) };
        unsafe { CFRelease(array) };
        assert_eq!(1, references);
    }

    #[test]
    fn takes_an_energy_in_millijoules() {
        // Goal: an energy IOReport gives in millijoules reads as a million nanojoules a unit.
        // Method: ask for the nanojoules in the unit IOReport labels "mJ".
        let nj_per_unit = learn_nj_per_unit_of(string(c"mJ").unwrap().0);

        assert_eq!(1_000_000, nj_per_unit.unwrap());
    }

    #[test]
    fn refuses_an_energy_in_an_unknown_unit() {
        // Goal: an energy in a unit the collector does not know is an error, never a reading
        // in another unit.
        // Method: ask for the nanojoules in a unit labelled "kJ".
        let nj_per_unit = learn_nj_per_unit_of(string(c"kJ").unwrap().0);

        assert_eq!(io::ErrorKind::InvalidData, nj_per_unit.unwrap_err().kind());
    }

    #[test]
    fn refuses_an_energy_with_no_unit() {
        // Goal: an energy IOReport gives no unit for is an error.
        // Method: ask for the nanojoules in a null unit.
        let nj_per_unit = learn_nj_per_unit_of(ptr::null());

        assert_eq!(io::ErrorKind::InvalidData, nj_per_unit.unwrap_err().kind());
    }

    #[test]
    fn converts_the_gpus_energy_into_nanojoules() {
        // Goal: an energy IOReport gives in some unit reads as that many of the unit's
        // nanojoules.
        // Method: convert 2,500 units of a microjoule.
        let energy_nj = read_energy_nj_of(2_500, 1_000);

        assert_eq!(2_500_000, energy_nj.unwrap());
    }

    #[test]
    fn refuses_a_negative_gpu_energy() {
        // Goal: a negative energy is an error, never a reading of 0.
        // Method: convert i64::MIN, which IOReport of an M5 Pro gave for the value of a channel
        // of states.
        let energy_nj = read_energy_nj_of(i64::MIN, 1);

        assert_eq!(io::ErrorKind::InvalidData, energy_nj.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_gpu_energy_past_what_its_nanojoules_can_count() {
        // Goal: an energy whose nanojoules pass a u64 is an error, never a wrapped reading.
        // Method: convert i64::MAX units of a millijoule.
        let energy_nj = read_energy_nj_of(i64::MAX, 1_000_000);

        assert_eq!(io::ErrorKind::InvalidData, energy_nj.unwrap_err().kind());
    }

    #[test]
    fn takes_a_residency_of_no_time() {
        // Goal: a state the channel never entered reads as no time in it.
        // Method: convert a residency of 0.
        let residency = read_active_states_residency(0);

        assert_eq!(0, residency.unwrap());
    }

    #[test]
    fn refuses_a_negative_residency() {
        // Goal: a negative time in a state is an error, never a reading of 0.
        // Method: convert i64::MIN, which IOReport of an M5 Pro gave for the residency of the
        // GPU's energy channel.
        let residency = read_active_states_residency(i64::MIN);

        assert_eq!(io::ErrorKind::InvalidData, residency.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_state_with_no_name() {
        // Goal: a state IOReport gives no name is an error, never a state counted as active.
        // Method: ask the filter about null, the name IOReport of an M5 Pro gave for the index
        // one past a channel's last state.
        let is_active = learn_active_states_is_active(ptr::null());

        assert_eq!(io::ErrorKind::InvalidData, is_active.unwrap_err().kind());
    }

    #[test]
    fn takes_as_many_states_as_its_bound() {
        // Goal: a channel with as many states as the bound passes the check.
        // Method: check a count equal to the bound.
        let checked = learn_active_states_count_check(STATES_MAX);

        assert!(checked.is_ok());
    }

    #[test]
    fn takes_a_channel_with_no_states() {
        // Goal: a channel with no states passes the check, and has no active state to learn.
        // Method: check a count of 0.
        let checked = learn_active_states_count_check(0);

        assert!(checked.is_ok());
    }

    #[test]
    fn refuses_more_states_than_its_bound() {
        // Goal: a channel with more states than the bound is an error, so learning a channel's
        // states has a bound.
        // Method: check a count one past the bound.
        let checked = learn_active_states_count_check(STATES_MAX + 1);

        assert_eq!(io::ErrorKind::QuotaExceeded, checked.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_negative_state_count() {
        // Goal: a negative count of states is an error, never a channel with no states.
        // Method: check -1, the count IOReport of an M5 Pro gave for the GPU's energy channel.
        let checked = learn_active_states_count_check(-1);

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_dictionary_with_no_list_of_channels() {
        // Goal: a dictionary IOReport gives without a list of channels is an error, never an
        // empty list.
        // Method: look for the list in an empty dictionary.
        let key = ChannelsKey::new().unwrap();
        let dictionary = empty_dictionary();

        let channels = key.channels_of(&dictionary);

        assert_eq!(io::ErrorKind::InvalidData, channels.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_list_of_channels_that_is_not_an_array() {
        // Goal: a list of channels of another type than an array is an error, never walked as
        // an array.
        // Method: put a string where the list goes in a dictionary.
        let key = ChannelsKey::new().unwrap();
        let dictionary = empty_dictionary();
        let text = string(c"not an array").unwrap();
        unsafe { CFDictionarySetValue(dictionary.0, key.0.0, text.0) };

        let channels = key.channels_of(&dictionary);

        assert_eq!(io::ErrorKind::InvalidData, channels.unwrap_err().kind());
    }

    #[test]
    fn takes_as_many_channels_as_its_bound() {
        // Goal: a list with as many channels as the bound passes the check.
        // Method: check a count equal to the bound.
        let checked = each_channel_count_check(CHANNELS_MAX);

        assert!(checked.is_ok());
    }

    #[test]
    fn takes_a_list_of_no_channels() {
        // Goal: an empty list of channels passes the check, which leaves to open whether the
        // channels it found are enough.
        // Method: check a count of 0.
        let checked = each_channel_count_check(0);

        assert!(checked.is_ok());
    }

    #[test]
    fn refuses_more_channels_than_its_bound() {
        // Goal: a list with more channels than the bound is an error, so walking a list of
        // channels has a bound.
        // Method: check a count one past the bound.
        let checked = each_channel_count_check(CHANNELS_MAX + 1);

        assert_eq!(io::ErrorKind::QuotaExceeded, checked.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_negative_channel_count() {
        // Goal: a negative count of channels is an error, never a list with no channels.
        // Method: check a count of -1.
        let checked = each_channel_count_check(-1);

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    /// What a sample of an M5 Pro holds, one channel of the GPU's energy, one of its states,
    /// and 18 cores.
    fn counts_on_an_m5_pro() -> ChannelCounts {
        ChannelCounts {
            gpu_energy: 1,
            gpu_states: 1,
            core_states: 18,
        }
    }

    #[test]
    fn learns_from_a_sample_with_the_gpus_energy_its_states_and_a_core() {
        // Goal: a sample with one channel of the GPU's energy, one of its states, and at least
        // one core gives open what a read needs.
        // Method: check what a sample of an M5 Pro holds.
        let checked = counts_on_an_m5_pro().learn_check();

        assert!(checked.is_ok());
    }

    #[test]
    fn learns_state_channels_without_the_gpus_energy() {
        // Goal: the loss of energy at open keeps the CPU and GPU states readable.
        // Method: remove the energy channel from the M5 Pro sample before learning.
        let sample = m5_pro_sample();
        let mut reader = Reader::new(Timebase::NANOSECOND_TICKS, 18).unwrap();
        let channels = reader.channels_key.channels_of(&sample).unwrap();
        unsafe { CFArrayRemoveValueAtIndex(channels, 0) };

        reader.learn(&sample).unwrap();
        reader.read(&sample).unwrap();

        assert_eq!(reader.gpu_energy_nj(), None);
        assert_eq!(reader.gpu().active_ns().len(), 15);
        assert_eq!(reader.cores()[0].active_ns().len(), 15);
    }

    #[test]
    fn refuses_to_learn_from_a_sample_with_two_channels_of_the_gpus_energy() {
        // Goal: two channels of the GPU's energy are an error, never one read over the other.
        // Method: check a sample with two.
        let counts = ChannelCounts {
            gpu_energy: 2,
            ..counts_on_an_m5_pro()
        };

        let checked = counts.learn_check();

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn keeps_energy_and_cores_without_the_gpus_states() {
        // Goal: preserve the learned channels without adopting new ones mid-run.
        // Method: restore the GPU states only after opening a sample without them.
        let sample = m5_pro_sample();
        let mut reader = Reader::new(Timebase::NANOSECOND_TICKS, 18).unwrap();
        let channels = reader.channels_key.channels_of(&sample).unwrap();
        unsafe { CFArrayRemoveValueAtIndex(channels, 1) };
        reader.learn(&sample).unwrap();

        let result = reader.read(&m5_pro_sample());

        assert!(matches!(result, Err(ReadError::ChannelsChanged { .. })));
        assert!(reader.gpu().active_ns().is_empty());
        assert_eq!(reader.gpu_energy_nj(), Some(54_424_081_490_739));
        assert_eq!(reader.cores()[0].active_ns().len(), 15);
    }

    #[test]
    fn refuses_to_learn_from_a_sample_with_two_channels_of_the_gpus_states() {
        // Goal: two channels of the GPU's states are an error, never one read over the other.
        // Method: check a sample with two.
        let counts = ChannelCounts {
            gpu_states: 2,
            ..counts_on_an_m5_pro()
        };

        let checked = counts.learn_check();

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn keeps_the_gpu_without_a_core() {
        // Goal: the GPU alone suffices at open.
        // Method: remove the M5 Pro's cores before learning and reading its sample.
        let sample = m5_pro_sample();
        let mut reader = Reader::new(Timebase::NANOSECOND_TICKS, 18).unwrap();
        let channels = reader.channels_key.channels_of(&sample).unwrap();
        for index in (2..20).rev() {
            unsafe { CFArrayRemoveValueAtIndex(channels, index) };
        }

        reader.learn(&sample).unwrap();
        reader.read(&sample).unwrap();

        assert!(reader.cores().is_empty());
        assert_eq!(reader.gpu().active_ns().len(), 15);
        assert_eq!(reader.gpu_energy_nj(), Some(54_424_081_490_739));
    }

    #[test]
    fn reads_a_sample_with_the_channels_open_found() {
        // Goal: a read that finds the channels open found passes the check.
        // Method: check a sample of an M5 Pro against the same at open.
        let checked = counts_on_an_m5_pro().read_check(&counts_on_an_m5_pro());

        assert!(checked.is_ok());
    }

    #[test]
    fn refuses_to_read_a_sample_with_fewer_cores_than_open_found() {
        // Goal: a read missing a core open found is an error, never a core that read no time.
        // Method: check a sample with one core fewer than at open.
        let counts = ChannelCounts {
            core_states: 17,
            ..counts_on_an_m5_pro()
        };

        let checked = counts.read_check(&counts_on_an_m5_pro());

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn refuses_to_read_a_sample_without_the_gpus_energy_open_found() {
        // Goal: a read missing the GPU's energy is an error, never the energy of the read
        // before.
        // Method: check a sample with no channel of the GPU's energy against one at open.
        let counts = ChannelCounts {
            gpu_energy: 0,
            ..counts_on_an_m5_pro()
        };

        let checked = counts.read_check(&counts_on_an_m5_pro());

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn refuses_to_learn_a_channel_with_a_negative_state_count() {
        // Goal: a channel whose count of states is negative, as IOReport gives for a channel
        // that is not one of states, is an error, never a channel with no active state.
        // Method: learn the GPU's energy channel of the M5 Pro's sample, whose state count
        // IOReport gives as -1.
        let samples = m5_pro_sample();
        let energy = first_channel(&samples, Kind::GPUEnergy);
        let mut states = States::new(ACTIVE_STATES_MAX);

        let learned = learn_active_states(energy, &mut states);

        assert_eq!(io::ErrorKind::InvalidData, learned.unwrap_err().kind());
    }

    #[test]
    fn keeps_each_cores_reading_when_channels_change_order() {
        // Goal: a change in sample order must preserve each named core's time.
        // Method: exchange the first two 17-state cores in the sample after open.
        let mut reader = learned_from_m5_pro(18);
        let sample = m5_pro_sample();
        let channels = reader.channels_key.channels_of(&sample).unwrap();
        unsafe { CFArrayExchangeValuesAtIndices(channels, 2, 3) };

        reader.read(&sample).unwrap();

        assert_eq!(reader.cores()[0].active_ns()[0], 1_475_210_549_364);
        assert_eq!(reader.cores()[0].channel_name(), b"MCPU00");
    }

    #[test]
    fn reads_every_core_of_a_sample() {
        // Goal: a read gives the cores a sample holds and no others, so no core's active time
        // is missing and no empty room reads as a core.
        // Method: learn and read the M5 Pro's sample, which holds 18 cores, with room for 19.
        let mut reader = learned_from_m5_pro(19);

        reader.read(&m5_pro_sample()).unwrap();

        assert_eq!(18, reader.cores().len());
    }

    #[test]
    fn reads_the_time_a_core_spent_in_each_active_state() {
        // Goal: a read gives a core's time in each of its active states, in their order, so
        // no state's time is lost, doubled or moved to another state.
        // Method: read the M5 Pro's sample at a nanosecond a tick, against the residencies of
        // V0P14 to V14P0 of its first core, MCPU00, taken from the sample's raw elements, which
        // hold each state's residency at byte 48 of 64.
        let mut reader = learned_from_m5_pro(19);

        reader.read(&m5_pro_sample()).unwrap();

        assert_eq!(
            [
                1_475_210_549_364,
                132_779_418_912,
                173_362_134_999,
                356_950_280_747,
                341_196_600_269,
                18_468_589_318,
                15_367_637_543,
                8_273_765_744,
                7_462_822_156,
                9_460_302_383,
                25_167_498_965,
                40_604_695_282,
                8_344_624_230,
                5_485_358_085,
                1_199_295_139_660,
            ],
            reader.cores()[0].active_ns()
        );
    }

    #[test]
    fn reads_the_time_the_gpu_spent_in_each_active_state() {
        // Goal: a read gives the GPU's time in each of its active states, in their order, so
        // no state's time is lost, doubled or moved to another state.
        // Method: read the M5 Pro's sample at a nanosecond a tick, against the residencies of
        // P1 to P15 of its GPUPH channel, taken from the sample's raw elements, which hold each
        // state's residency at byte 48 of 64.
        let mut reader = learned_from_m5_pro(19);

        reader.read(&m5_pro_sample()).unwrap();

        assert_eq!(
            [
                1_212_802_493_168,
                8_264_299_210,
                7_881_146_874,
                19_990_909_782,
                15_855_742_388,
                9_638_549_531,
                5_642_325_312,
                3_024_479_153,
                2_080_422_434,
                1_992_407_495,
                1_414_072_157,
                1_000_112_797,
                14_388_103_914,
                0,
                0,
            ],
            reader.gpu().active_ns()
        );
    }

    #[test]
    fn reads_the_gpus_energy_a_sample_holds() {
        // Goal: a read takes the GPU's energy as its channel counts it, in nanojoules.
        // Method: learn and read the M5 Pro's sample, whose channel of the GPU's energy holds
        // 54424081490739 units of a nanojoule.
        let mut reader = learned_from_m5_pro(18);

        reader.read(&m5_pro_sample()).unwrap();

        assert_eq!(Some(54_424_081_490_739), reader.gpu_energy_nj());
    }

    #[test]
    fn reads_the_gpus_energy_in_the_unit_its_channel_gives() {
        // Goal: a read scales the GPU's energy by the unit open learned from its channel, so a
        // chip that counts microjoules reads a thousand times the nanojoules of one that counts
        // nanojoules.
        // Method: give the GPU's energy channel of the M5 Pro's sample, 54424081490739 nJ, the
        // unit uJ, then learn and read it.
        let samples = m5_pro_sample();
        with_unit(first_channel(&samples, Kind::GPUEnergy), UNIT_UJ);
        let mut reader = Reader::new(Timebase::NANOSECOND_TICKS, 19).unwrap();
        reader.learn(&samples).unwrap();

        reader.read(&samples).unwrap();

        assert_eq!(Some(54_424_081_490_739_000), reader.gpu_energy_nj());
    }

    #[test]
    fn keeps_only_the_channels_a_read_takes() {
        // Goal: the subscription holds only the channels a read takes, so a sample copies no
        // channel the read throws away.
        // Method: keep the channels a read takes among the 383 of the M5 Pro's groups.
        let groups = m5_pro_groups();
        let channels_key = ChannelsKey::new().unwrap();

        open_keep_read_channels(&groups, &channels_key).unwrap();

        let kept: Vec<CFTypeRef> = each(channels_key.channels_of(&groups).unwrap())
            .unwrap()
            .collect();
        assert_eq!(20, kept.len());
        assert!(kept.iter().all(|&channel| Kind::of(channel).is_some()));
    }

    #[test]
    fn refuses_more_cores_than_its_cpu_limit() {
        // Goal: IOReport reporting more cores than the CPU limit is an error.
        // Method: learn the M5 Pro's sample, which holds 18 cores, with a limit of one CPU.
        let mut reader = Reader::new(Timebase::read().unwrap(), 1).unwrap();

        let learned = reader.learn(&m5_pro_sample());

        assert_eq!(io::ErrorKind::QuotaExceeded, learned.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_channel_with_more_active_states_than_its_room() {
        // Goal: a channel with more active states than the room taken for them is an error, and
        // the list keeps that room.
        // Method: learn a core's channel of the M5 Pro's sample, which has many states, into
        // room for one.
        let samples = m5_pro_sample();
        let core = first_channel(&samples, Kind::CoreStates);
        let mut states = States::new(1);
        let capacity = states.active_indices.capacity();

        let learned = learn_active_states(core, &mut states);

        assert_eq!(io::ErrorKind::QuotaExceeded, learned.unwrap_err().kind());
        assert_eq!(capacity, states.active_indices.capacity());
    }

    #[test]
    fn learns_only_the_active_states_of_a_core() {
        // Goal: the states learned as active are a core's performance states, so a read adds no
        // idle time and leaves out no active time.
        // Method: learn the first core's channel of the M5 Pro's sample, MCPU00, whose 17
        // states are DOWN, IDLE, then V0P14 to V14P0 at indices 2 to 16.
        let samples = m5_pro_sample();
        let core = first_channel(&samples, Kind::CoreStates);
        let mut states = States::new(ACTIVE_STATES_MAX);

        learn_active_states(core, &mut states).unwrap();

        assert_eq!(
            [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
            states.active_indices[..]
        );
    }

    #[test]
    fn refuses_a_channel_whose_states_changed_since_open() {
        // Goal: a channel that reports another number of states than it did at open is an
        // error, since the active states learned at open no longer name its states.
        // Method: learn the GPU's channel of the M5 Pro's sample, 16 states, and read
        // its first core's channel, 17 states, with what was learned.
        let samples = m5_pro_sample();
        let gpu = first_channel(&samples, Kind::GPUStates);
        let core = first_channel(&samples, Kind::CoreStates);
        let mut states = States::new(ACTIVE_STATES_MAX);
        learn_active_states(gpu, &mut states).unwrap();

        let raw_key = string(c"RawElements").unwrap();
        let read = read_active_states(Timebase::read().unwrap(), core, &raw_key, &mut states);

        assert_eq!(io::ErrorKind::InvalidData, read.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_read_that_finds_other_channels_than_open() {
        // Goal: a read that finds another count of channels than open found is an error, so a
        // channel missing from a sample never leaves the read before standing.
        // Method: learn the M5 Pro's sample, then read it with its last channel, a core's,
        // taken out.
        let mut reader = learned_from_m5_pro(19);
        let samples = m5_pro_sample();
        let channels = ChannelsKey::new().unwrap().channels_of(&samples).unwrap();
        let last_index = unsafe { CFArrayGetCount(channels) } - 1;
        unsafe { CFArrayRemoveValueAtIndex(channels, last_index) };

        let read = reader.read(&samples);

        assert_eq!(io::ErrorKind::InvalidData, read.unwrap_err().kind());
    }

    #[test]
    fn refuses_the_energy_unit_of_a_channel_that_gives_no_energy() {
        // Goal: a channel whose unit is not one of energy is an error where open learns the
        // GPU's energy unit, never a unit of nanojoules.
        // Method: learn the unit of the GPU's states channel of the M5 Pro's sample, 24Mticks.
        let samples = m5_pro_sample();
        let gpu = first_channel(&samples, Kind::GPUStates);

        let nj_per_unit = learn_nj_per_unit(gpu);

        assert_eq!(io::ErrorKind::InvalidData, nj_per_unit.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_negative_energy_read_from_a_channel() {
        // Goal: a channel's value below zero is an error where a read takes it as energy, never
        // 0 nJ.
        // Method: read the GPU's states channel of the M5 Pro's sample as energy in
        // nanojoules, whose value is the least an i64 holds.
        let samples = m5_pro_sample();
        let gpu = first_channel(&samples, Kind::GPUStates);

        let energy = read_energy_nj(gpu, 1);

        assert_eq!(io::ErrorKind::InvalidData, energy.unwrap_err().kind());
    }

    #[test]
    fn leaves_the_idle_state_out_of_active_time() {
        // Goal: counting IDLE as active would read every core and the GPU as busy for the
        // whole of each second.
        // Method: ask the filter about the name IDLE, as this Mac names the state.
        assert!(!learn_active_states_is_active(string(c"IDLE").unwrap().0).unwrap());
    }

    #[test]
    fn leaves_the_down_state_out_of_active_time() {
        // Goal: counting DOWN as active would read every core and the GPU as busy for the
        // whole of each second.
        // Method: ask the filter about the name DOWN, as this Mac names the state.
        assert!(!learn_active_states_is_active(string(c"DOWN").unwrap().0).unwrap());
    }

    #[test]
    fn leaves_the_off_state_out_of_active_time() {
        // Goal: counting OFF as active would read every core and the GPU as busy for the
        // whole of each second.
        // Method: ask the filter about the name OFF, as this Mac names the state.
        assert!(!learn_active_states_is_active(string(c"OFF").unwrap().0).unwrap());
    }

    #[test]
    fn counts_a_performance_state_of_a_core_as_active() {
        // Goal: a core's performance state left out would hide the time spent in it.
        // Method: ask the filter about V0P14, as this Mac names a core's state.
        assert!(learn_active_states_is_active(string(c"V0P14").unwrap().0).unwrap());
    }

    #[test]
    fn counts_a_performance_state_of_the_gpu_as_active() {
        // Goal: a GPU performance state left out would hide the time spent in it.
        // Method: ask the filter about P1, as this Mac names a GPU state.
        assert!(learn_active_states_is_active(string(c"P1").unwrap().0).unwrap());
    }

    /// The tests whose subject is what this Mac's `IOReport` gives, which only a Mac with these
    /// channels runs. CI's virtual Mac has none of them, so its check skips this module.
    mod this_mac {
        use std::time::{Duration, Instant};

        use super::*;
        use crate::cost::spin_on_this_thread_for;
        use crate::machine;

        fn logical_cpus() -> u32 {
            u32::from_ne_bytes(crate::kernel::sysctl_bytes(c"hw.logicalcpu"))
        }

        fn open() -> IOReport {
            IOReport::open(Timebase::read().unwrap(), machine::cpu_limit().unwrap()).unwrap()
        }

        fn active_time_of_every_core(ioreport: &IOReport) -> Duration {
            Duration::from_nanos(ioreport.cores().iter().flat_map(States::active_ns).sum())
        }

        #[test]
        fn reads_the_performance_states_of_every_logical_cpu() {
            // Goal: every logical CPU has its performance states read, so no CPU's active time is
            // missing.
            // Method: read IOReport once on this Mac, and count the cores read against its
            // logical CPUs.
            let mut ioreport = open();

            ioreport.read().unwrap();

            assert_eq!(
                usize::try_from(logical_cpus()).unwrap(),
                ioreport.cores().len()
            );
        }

        #[test]
        fn subscribes_only_to_the_channels_a_read_takes() {
            // Goal: the subscription holds only the channels a read takes, so a sample copies no
            // channel the read throws away.
            // Method: open IOReport on this Mac, and count the channels it subscribed to against
            // those open found.
            let ioreport = open();

            let Subscription::Native { channels, .. } = &ioreport.subscription else {
                panic!("expected native subscription");
            };
            let subscribed = each(ioreport.reader.channels_key.channels_of(channels).unwrap())
                .unwrap()
                .count();

            let counts = ioreport.reader.counts;
            assert_eq!(
                counts.gpu_energy + counts.gpu_states + counts.core_states,
                subscribed
            );
        }

        #[test]
        fn counts_a_busy_cpu_in_its_cores_active_time() {
            // Goal: time a CPU spends running shows in the cores' active time, and never more of it
            // than every CPU could spend in that time.
            // Method: spin this thread for 200 ms between two reads, and bound the active time the
            // cores gained below by the spin and above by the time passed on every logical CPU.
            let mut ioreport = open();
            let busy = Duration::from_millis(200);
            let start = Instant::now();
            ioreport.read().unwrap();
            let before = active_time_of_every_core(&ioreport);

            spin_on_this_thread_for(busy);

            ioreport.read().unwrap();
            let elapsed = start.elapsed();
            let active = active_time_of_every_core(&ioreport)
                .checked_sub(before)
                .expect("the cores' active time only grows");
            assert!(
                active >= busy,
                "{active:?} active across the cores in {elapsed:?}"
            );
            assert!(
                active <= elapsed * logical_cpus(),
                "{active:?} active across the cores in {elapsed:?}"
            );
        }

        #[test]
        fn finds_a_state_left_out_of_active_time_in_every_core_and_the_gpu() {
            // Goal: a macOS that renamed the idle states would read every core as busy all the
            // time, while the tests above on the state names still passed.
            // Method: sample IOReport and look for a state the filter leaves out in each
            // channel of core or GPU states.
            let ioreport = open();
            let samples = ioreport.subscription.sample().unwrap();
            let channels = ioreport.reader.channels_key.channels_of(&samples).unwrap();

            let states: Vec<CFTypeRef> = each(channels)
                .unwrap()
                .filter(|&channel| {
                    matches!(Kind::of(channel), Some(Kind::CoreStates | Kind::GPUStates))
                })
                .collect();
            let without_idle = states
                .iter()
                .filter(|&&channel| {
                    (0..unsafe { IOReportStateGetCount(channel) }).all(|index| {
                        learn_active_states_is_active(unsafe {
                            IOReportStateGetNameForIndex(channel, index)
                        })
                        .unwrap()
                    })
                })
                .count();

            assert_eq!(usize::try_from(logical_cpus()).unwrap() + 1, states.len());
            assert_eq!(0, without_idle);
        }

        #[test]
        fn counts_time_the_gpu_spends_in_active_states() {
            // Goal: the GPU's time in its active states reads as more than none.
            // Method: read IOReport once on this Mac, whose GPU has run since it started.
            let mut ioreport = open();

            ioreport.read().unwrap();

            assert!(ioreport.gpu().active_ns().iter().sum::<u64>() > 0);
        }

        #[test]
        fn reads_the_gpus_energy_as_its_counter_holds_it() {
            // Goal: each read takes the GPU's energy from its counter, which only grows.
            // Method: sample the GPU's energy channel on its own between two reads, and hold what
            // it gave between what the reads gave.
            let mut ioreport = open();

            ioreport.read().unwrap();
            let before = ioreport.gpu_energy_nj().unwrap();
            let samples = ioreport.subscription.sample().unwrap();
            let energy = first_channel(&samples, Kind::GPUEnergy);
            let units = u64::try_from(unsafe { IOReportSimpleGetIntegerValue(energy, 0) }).unwrap();
            ioreport.read().unwrap();
            let after = ioreport.gpu_energy_nj().unwrap();

            let between = units * ioreport.reader.gpu_nj_per_unit.unwrap();
            assert!(before <= between, "{before} nJ, then {between} nJ");
            assert!(between <= after, "{between} nJ, then {after} nJ");
        }

        #[test]
        fn counts_the_energy_the_gpu_spends() {
            // Goal: the GPU's energy reads as more than none.
            // Method: read IOReport once on this Mac, whose GPU has run since it started.
            let mut ioreport = open();

            ioreport.read().unwrap();

            assert!(ioreport.gpu_energy_nj().unwrap() > 0);
        }
    }
}
