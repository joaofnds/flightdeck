//! Startup registration shared by the collector and its separate persistence worker.

pub mod bootstrap;

pub mod child;
pub mod control;
mod delete_older;
pub mod exit_watch;
pub mod format;
mod holder;
pub mod private;
mod registry;

pub use delete_older::{delete_older, is_older};
pub use holder::{Holder, holder, lifetime_lock_held};
pub use registry::{RegisteredRun, Registry, RegistryBuffer};

/// The fingerprint of the code this collector is built from.
pub const BUILD: u64 = include!(concat!(env!("OUT_DIR"), "/build"));

/// How long a collector may take to finish once asked to stop, after which it is ended, so a
/// collector still finishing lets go of its recording within this many seconds.
pub const STOP_LIMIT_SECONDS: u32 = 150;
/// `STOP_LIMIT_SECONDS` as a duration.
pub const STOP_LIMIT: Duration = Duration::from_secs(1).saturating_mul(STOP_LIMIT_SECONDS);

/// How long a recorder asked to stop waits, from its first drain step, for its run to be saved,
/// after which it ends the workers it started and exits, so a quit ends before the app ends it.
pub const RECORDER_DRAIN_LIMIT: Duration = Duration::from_secs(115);
/// How long after the drain limit a recorder that gives up has exited: its first drain step
/// comes within a second of the stop, the step that gives up within a second of the limit, and
/// reaping the workers it ended takes the rest.
pub const RECORDER_DRAIN_EXIT_MARGIN: Duration = Duration::from_secs(4);
// A recorder that gives up has exited before a stop signal's alarm would end it alone.
const _: () = assert!(
    RECORDER_DRAIN_LIMIT.as_secs() + RECORDER_DRAIN_EXIT_MARGIN.as_secs() <= STOP_LIMIT.as_secs()
);

/// How long `child::Persister::finish` waits for a persister to seal what the collector left
/// before it ends the persister. Only tests wait so, since no collector waits for its persister.
pub const PERSISTER_FINISH_LIMIT: Duration = Duration::from_mins(2);

use std::ffi::{c_char, c_int, c_void};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::clock::{self, Timebase};
use crate::ring::{Identity, LockedPlace, ObservationTimes, Place, RunIdentity, Shape, Writer};
use private::{FileLock, create_private_dir};

unsafe extern "C" {
    fn getentropy(buffer: *mut c_void, length: usize) -> c_int;
    fn mach_absolute_time() -> u64;
    fn sysctlbyname(
        name: *const c_char,
        output: *mut c_void,
        size: *mut usize,
        input: *mut c_void,
        input_size: usize,
    ) -> c_int;
}

/// Startup-only state: neither registry serialization nor child spawning enters a tick.
pub struct Registration {
    root: PathBuf,
    identity: RunIdentity,
}

pub struct StartedRecording {
    writer: Writer,
    registered: io::Result<()>,
    /// Why a registered run went unannounced. Its readings are still saved, but no other
    /// Flightdeck attaches to it.
    announcement: Option<io::Error>,
}

/// A run's identity and its boot's, which a generator names in place of a random run identity
/// and this Mac's boot session.
#[derive(Clone, Copy, Debug)]
pub struct FixedRun {
    pub run: Identity,
    pub boot: Identity,
}

#[derive(Clone, Copy)]
enum RingLayout {
    Observed,
    Identity(crate::ring::DictionaryCapacity),
    Battery(crate::ring::DictionaryCapacity),
    Disks(crate::ring::DictionaryCapacity),
    System(crate::ring::DictionaryCapacity),
}

impl StartedRecording {
    pub fn into_parts(self) -> (Writer, io::Result<()>) {
        (self.writer, self.registered)
    }

    #[must_use]
    pub fn announcement_error(&self) -> Option<&io::Error> {
        self.announcement.as_ref()
    }
}

impl Registration {
    /// Reserves both optional sources within the existing live reader mapping bound.
    pub fn start_with_disks(
        root: &Path,
        place: &Place,
        shape: Shape,
        capacity: crate::ring::DictionaryCapacity,
        start_continuous_ns: u64,
    ) -> io::Result<StartedRecording> {
        let size_bytes = Writer::disks_size_bytes(shape, capacity)?;
        if size_bytes > 1024 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("disk ring requires {size_bytes} bytes, above the 1073741824-byte limit"),
            ));
        }

        Self::start_inner(
            root,
            place,
            shape,
            RingLayout::Disks(capacity),
            start_continuous_ns,
            None,
        )
    }

    /// Reserves the system records after every optional source, within the live reader's
    /// mapping bound.
    pub fn start_with_system(
        root: &Path,
        place: &Place,
        shape: Shape,
        capacity: crate::ring::DictionaryCapacity,
        start_continuous_ns: u64,
    ) -> io::Result<StartedRecording> {
        Self::start_with_system_named(root, place, shape, capacity, start_continuous_ns, None)
    }

    /// Starts as `start_with_system` does, naming the run and its boot `fixed_run`, for a
    /// generator whose input fixes them. A collector's runs keep a random identity and this
    /// Mac's boot session.
    pub fn start_with_system_as(
        root: &Path,
        place: &Place,
        shape: Shape,
        capacity: crate::ring::DictionaryCapacity,
        start_continuous_ns: u64,
        fixed_run: FixedRun,
    ) -> io::Result<StartedRecording> {
        Self::start_with_system_named(
            root,
            place,
            shape,
            capacity,
            start_continuous_ns,
            Some(fixed_run),
        )
    }

    fn start_with_system_named(
        root: &Path,
        place: &Place,
        shape: Shape,
        capacity: crate::ring::DictionaryCapacity,
        start_continuous_ns: u64,
        fixed_run: Option<FixedRun>,
    ) -> io::Result<StartedRecording> {
        let size_bytes = Writer::system_size_bytes(shape, capacity)?;
        if size_bytes > 1024 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("system ring requires {size_bytes} bytes, above the 1073741824-byte limit"),
            ));
        }

        Self::start_inner(
            root,
            place,
            shape,
            RingLayout::System(capacity),
            start_continuous_ns,
            fixed_run,
        )
    }

    /// Registered identity sources must fit the live reader's existing mapping bound.
    pub fn start_with_identity(
        root: &Path,
        place: &Place,
        shape: Shape,
        capacity: crate::ring::DictionaryCapacity,
        start_continuous_ns: u64,
    ) -> io::Result<StartedRecording> {
        let size_bytes = Writer::identity_size_bytes(shape, capacity)?;
        if size_bytes > 1024 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "identity ring requires {size_bytes} bytes, above the 1073741824-byte limit"
                ),
            ));
        }

        Self::start_inner(
            root,
            place,
            shape,
            RingLayout::Identity(capacity),
            start_continuous_ns,
            None,
        )
    }

    /// Battery extends the identity ring without changing its original layout or seal.
    pub fn start_with_battery(
        root: &Path,
        place: &Place,
        shape: Shape,
        capacity: crate::ring::DictionaryCapacity,
        start_continuous_ns: u64,
    ) -> io::Result<StartedRecording> {
        let size_bytes = Writer::battery_size_bytes(shape, capacity)?;
        if size_bytes > 1024 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "battery ring requires {size_bytes} bytes, above the 1073741824-byte limit"
                ),
            ));
        }

        Self::start_inner(
            root,
            place,
            shape,
            RingLayout::Battery(capacity),
            start_continuous_ns,
            None,
        )
    }

    /// Creates and registers one source in the required startup order.
    pub fn start(
        root: &Path,
        place: &Place,
        shape: Shape,
        start_continuous_ns: u64,
    ) -> io::Result<StartedRecording> {
        Self::start_inner(
            root,
            place,
            shape,
            RingLayout::Observed,
            start_continuous_ns,
            None,
        )
    }

    /// Registers a run named `fixed_run`, or at random and in this Mac's boot session where it
    /// is `None`, and starts its writer.
    fn start_inner(
        root: &Path,
        place: &Place,
        shape: Shape,
        layout: RingLayout,
        start_continuous_ns: u64,
        fixed_run: Option<FixedRun>,
    ) -> io::Result<StartedRecording> {
        let preflight = match check_writer(root) {
            Ok(()) => None,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::Unsupported
                ) =>
            {
                return Err(error);
            }
            Err(error) => Some(error),
        };
        let locked = LockedPlace::acquire(place)?;
        if let Some(error) = preflight {
            return Self::start_unregistered(locked, shape, start_continuous_ns, error, None, true);
        }

        let ownership = match Self::start_ownership(root) {
            Ok(ownership) => ownership,
            Err(error) => {
                let reclaim = error.kind() != io::ErrorKind::WouldBlock;
                return Self::start_unregistered(
                    locked,
                    shape,
                    start_continuous_ns,
                    error,
                    None,
                    reclaim,
                );
            }
        };

        let registration = match Self::prepare(root, place, fixed_run) {
            Ok(registration) => registration,
            Err(error) => {
                return Self::start_unregistered(
                    locked,
                    shape,
                    start_continuous_ns,
                    error,
                    Some(ownership),
                    true,
                );
            }
        };

        let mut writer = Self::start_inner_writer(
            locked,
            layout,
            shape,
            registration.identity(),
            start_continuous_ns,
        )?;

        writer.retain_recording_ownership(ownership);
        Ok(registration.start_registered(writer))
    }

    fn start_inner_writer(
        locked: LockedPlace<'_>,
        layout: RingLayout,
        shape: Shape,
        identity: &RunIdentity,
        start_continuous_ns: u64,
    ) -> io::Result<Writer> {
        match layout {
            RingLayout::Identity(capacity) => {
                locked.create_with_identity(shape, capacity, identity, start_continuous_ns)
            }
            RingLayout::Battery(capacity) => {
                locked.create_with_battery(shape, capacity, identity, start_continuous_ns)
            }
            RingLayout::Disks(capacity) => {
                locked.create_with_disks(shape, capacity, identity, start_continuous_ns)
            }
            RingLayout::System(capacity) => {
                locked.create_with_system(shape, capacity, identity, start_continuous_ns)
            }
            RingLayout::Observed => locked.create_recording(shape, identity, start_continuous_ns),
        }
    }

    fn start_registered(&self, writer: Writer) -> StartedRecording {
        let registered = self.register(writer.name());
        let announcement = match registered {
            Ok(()) => holder::announce(&self.root, self.identity.run).err(),
            Err(_) => None,
        };

        StartedRecording {
            writer,
            registered,
            announcement,
        }
    }

    fn start_ownership(root: &Path) -> io::Result<FileLock> {
        create_private_dir(root)?;
        let ownership = FileLock::try_lock(&root.join("collector.lock"))?;
        holder::withdraw(root)?;
        Ok(ownership)
    }

    fn start_unregistered(
        locked: LockedPlace<'_>,
        shape: Shape,
        start_continuous_ns: u64,
        error: io::Error,
        ownership: Option<FileLock>,
        reclaim: bool,
    ) -> io::Result<StartedRecording> {
        let mut writer = locked.create_unregistered(shape, start_continuous_ns)?;
        if let Some(ownership) = ownership {
            writer.retain_recording_ownership(ownership);
        }
        if reclaim {
            writer.reclaim_unregistered();
        }
        Ok(StartedRecording {
            writer,
            registered: Err(error),
            announcement: None,
        })
    }

    fn prepare(root: &Path, place: &Place, fixed_run: Option<FixedRun>) -> io::Result<Self> {
        create_private_dir(root)?;
        let lock = FileLock::wait_short(&root.join("registration.lock"))?;
        let recording = recording_identity(root, &lock)?;
        let mut registry = Registry::read(root)?;
        registry.capture_previous(root, place, recording)?;
        registry.write(root)?;
        let identity = match fixed_run {
            None => new_run_identity(recording)?,
            Some(FixedRun { run, boot }) => RunIdentity {
                recording,
                run,
                boot,
            },
        };
        let registration = Self {
            root: root.to_path_buf(),
            identity,
        };
        drop(lock);
        Ok(registration)
    }

    #[must_use]
    pub fn identity(&self) -> &RunIdentity {
        &self.identity
    }

    fn register(&self, ring_name: &str) -> io::Result<()> {
        let lock = FileLock::wait_short(&self.root.join("registration.lock"))?;
        let mut registry = Registry::read(&self.root)?;
        registry.add(
            &self.root,
            RegisteredRun {
                identity: self.identity,
                ring_name: ring_name.to_owned(),
                collector_pid: std::process::id(),
            },
        )?;
        registry.write(&self.root)?;
        drop(lock);
        Ok(())
    }
}

/// Reads a root's identity, whichever version wrote it, which says nothing of whether this version
/// can read its windows or write to it.
pub fn read_identity(root: &Path) -> io::Result<Identity> {
    format::read_identity(root)
}

/// Refuses unsupported existing roots before any writer lock, announcement or data mutation.
/// An absent root, or one no writer finished setting up, may be initialized later under the
/// registration lock.
pub fn check_writer(root: &Path) -> io::Result<()> {
    let directory = match private::PrivateDirectory::open(root) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    match bootstrap::classify_settled(&directory, &mut [0; 4097])? {
        bootstrap::Classification::Unsupported => Err(io::Error::from(io::ErrorKind::Unsupported)),
        bootstrap::Classification::Corrupt => Err(io::Error::from(io::ErrorKind::InvalidData)),
        _ => Ok(()),
    }
}

/// The recording's identity, setting the root up first where no writer finished that.
pub fn recording_identity(root: &Path, registration: &FileLock) -> io::Result<Identity> {
    let directory = private::PrivateDirectory::open(root)?;
    bootstrap::initialize(&directory, registration, &mut [0; 4097])
}

/// Sets up the root `root` as the recording `identity` rather than a random one, for a
/// generator whose input fixes the recording's identity. Refuses a root a writer already named
/// otherwise, leaving it as it was.
pub fn initialize_as(root: &Path, identity: Identity) -> io::Result<()> {
    create_private_dir(root)?;
    let lock = FileLock::wait_short(&root.join("registration.lock"))?;
    let directory = private::PrivateDirectory::open(root)?;
    let named = bootstrap::initialize_as(&directory, &lock, &mut [0; 4097], identity)?;
    if named == identity {
        Ok(())
    } else {
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    }
}

pub fn random_identity() -> io::Result<Identity> {
    let mut words = [0_u64; 2];
    if unsafe { getentropy(words.as_mut_ptr().cast(), size_of_val(&words)) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if words == [0, 0] {
        return Err(io::Error::other("empty random recording identity"));
    }

    Ok(Identity(words))
}

pub fn new_run_identity(recording: Identity) -> io::Result<RunIdentity> {
    Ok(RunIdentity {
        recording,
        run: random_identity()?,
        boot: boot_identity()?,
    })
}

pub struct IdentityText(Identity);

impl std::fmt::Display for IdentityText {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:016x}{:016x}", self.0.0[0], self.0.0[1])
    }
}

#[must_use]
pub fn identity_text(identity: Identity) -> IdentityText {
    IdentityText(identity)
}

pub fn parse_identity(text: &str) -> io::Result<Identity> {
    if text.len() != 32 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    if !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let first = u64::from_str_radix(&text[..16], 16)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    let second = u64::from_str_radix(&text[16..], 16)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    Ok(Identity([first, second]))
}

pub fn observation_times(timebase: Timebase) -> io::Result<ObservationTimes> {
    observation_times_at(timebase, SystemTime::now())
}

fn observation_times_at(timebase: Timebase, wall: SystemTime) -> io::Result<ObservationTimes> {
    let wall = wall
        .duration_since(UNIX_EPOCH)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    let wall_ns =
        u64::try_from(wall.as_nanos()).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    let continuous_ns = timebase.nanoseconds(clock::now())?;
    let awake_ns = timebase.nanoseconds(unsafe { mach_absolute_time() })?;
    Ok(ObservationTimes {
        wall_ns,
        continuous_ns,
        awake_ns,
    })
}

pub fn boot_identity() -> io::Result<Identity> {
    let mut bytes = [0_u8; 64];
    let mut length = bytes.len();
    let result = unsafe {
        sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &raw mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if length > bytes.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // The UUID's 32 hex digits, its hyphens and the NUL after it left out, gathered in place so
    // the seal thread's read at each pass allocates nothing.
    let mut digits = [0_u8; 32];
    let mut count = 0_usize;
    for &byte in bytes[..length]
        .iter()
        .filter(|&&byte| byte != b'-' && byte != 0)
    {
        if count == digits.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        digits[count] = byte;
        count += 1;
    }
    let text = std::str::from_utf8(&digits[..count])
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    parse_identity(text)
}

pub(crate) fn write_atomic(root: &Path, name: &str, text: &str) -> io::Result<()> {
    private::atomic_write(root, name, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocator_count::allocator_calls_in;

    #[test]
    fn canonical_identity_reads_and_refusals_allocate_nothing() {
        // Goal: every shared disk identity reader uses the same fixed boundary.
        // Method: count reads of the valid 33-byte form and an extra line ending.
        let root =
            scratch::directory().join(format!("flightdeck-identity-fixed-{}", std::process::id()));
        create_private_dir(&root).unwrap();
        private::atomic_write(&root, "identity", b"00000000000000010000000000000002\n").unwrap();

        let valid = allocator_calls_in(|| {
            assert_eq!(Identity([1, 2]), read_identity(&root).unwrap());
        });
        private::atomic_write(&root, "identity", b"00000000000000010000000000000002\n\n").unwrap();
        let refused = allocator_calls_in(|| {
            assert_eq!(
                io::ErrorKind::InvalidData,
                read_identity(&root).unwrap_err().kind()
            );
        });

        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(0, valid);
        assert_eq!(0, refused);
    }

    #[test]
    fn the_boot_identity_reads_without_allocating() {
        // Goal: the seal thread names its boot at every pass, which the collector's memory rule
        // lets allocate nothing.
        // Method: count the allocator calls of a second read, after a first gave the value.
        let first = boot_identity().unwrap();

        let calls = allocator_calls_in(|| {
            assert_eq!(first, boot_identity().unwrap());
        });

        assert_eq!(0, calls);
    }

    #[test]
    fn names_a_fresh_root_as_asked_and_refuses_one_named_otherwise() {
        // Goal: a generator names a fresh recording with its fixed identity, and a recording a
        // writer already named keeps that name. Method: name one fresh root, then ask to name a
        // root that a writer set up at random, and read both identities back.
        let base =
            scratch::directory().join(format!("flightdeck-identity-named-{}", std::process::id()));
        let fresh = base.join("fresh");
        let named = base.join("named");
        create_private_dir(&base).unwrap();
        let random = {
            create_private_dir(&named).unwrap();
            let lock = FileLock::wait_short(&named.join("registration.lock")).unwrap();
            recording_identity(&named, &lock).unwrap()
        };

        let outcomes = (
            initialize_as(&fresh, Identity([1, 2])).map_err(|error| error.kind()),
            initialize_as(&named, Identity([1, 2])).map_err(|error| error.kind()),
        );
        let identities = (
            read_identity(&fresh).unwrap(),
            read_identity(&named).unwrap(),
        );

        std::fs::remove_dir_all(base).unwrap();
        assert_eq!((Ok(()), Err(io::ErrorKind::AlreadyExists)), outcomes);
        assert_eq!((Identity([1, 2]), random), identities);
    }

    #[test]
    fn refuses_a_wall_clock_before_the_epoch_without_allocating() {
        // Goal: a wall clock outside the stored range remains explicitly unavailable.
        // Method: inject a pre-epoch clock and count allocations on the refused snapshot.
        let timebase = Timebase::read().unwrap();
        let wall = UNIX_EPOCH - Duration::from_secs(1);

        let calls = allocator_calls_in(|| {
            assert_eq!(
                io::ErrorKind::InvalidData,
                observation_times_at(timebase, wall).unwrap_err().kind()
            );
        });

        assert_eq!(0, calls);
    }
}

#[cfg(test)]
mod activation_tests;
