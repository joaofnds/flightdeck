//! Bounded descriptor snapshots from libproc. Layouts follow `sys/proc_info.h`.

use super::{Choices, Control, Coverage, Detail, Failure, rows};
use crate::kernel::{EINVAL, EPERM, ESRCH};
use recording_files::second::ProcessIdentity;
use std::ffi::c_void;

mod socket;
#[cfg(test)]
mod tests;

const LIMIT: usize = 8192;
const PROC_PIDLISTFDS: i32 = 1;
const PROC_PIDT_SHORTBSDINFO: i32 = 13;
const PROC_PIDT_BSDINFOWITHUNIQID: i32 = 18;
const PROX_FDTYPE_VNODE: u32 = 1;
const PROX_FDTYPE_SOCKET: u32 = 2;
const PROC_PIDFDVNODEPATHINFO: i32 = 2;
const PROC_PIDFDSOCKETINFO: i32 = 3;
const EACCES: i32 = 13;

// Only fixed, documented fields are read from these SDK records. Using bytes also
// keeps opaque handles and C union fields out of Rust's type assumptions.
type ProcBsdshortinfo = [u8; 64];
// XNU sys/proc_info_private.h combines proc_bsdinfo and proc_uniqidentifierinfo.
type ProcBsdinfowithuniqid = [u8; 136 + 56];
type VnodeFdinfowithpath = [u8; 1200];
type SocketFdinfo = [u8; 792];

unsafe extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, argument: u64, buffer: *mut c_void, size: i32) -> i32;
    fn proc_pidfdinfo(pid: i32, fd: i32, flavor: i32, buffer: *mut c_void, size: i32) -> i32;
    fn getuid() -> u32;
    fn geteuid() -> u32;
    fn __error() -> *mut i32;
}

pub(super) struct Scanner {
    entries: Vec<ProcFdinfo>,
}

// The scan also wipes both buffers on an early stop or unwinding.
struct Scratch<'a> {
    file: &'a mut VnodeFdinfowithpath,
    socket: &'a mut SocketFdinfo,
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        super::erase(self.file);
        super::erase(self.socket);
    }
}

// All bit patterns are valid, including on a short return.
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ProcFdinfo {
    proc_fd: i32,
    proc_fdtype: u32,
}

const _: () = assert!(size_of::<ProcFdinfo>() == 8);

/// The rows of an earlier scan, in the order of their numbers as a listing gives them.
struct Standing<'a>(&'a [u8]);

impl<'a> Standing<'a> {
    /// Asked in rising order. A number that held no file then has none here.
    fn file(&mut self, number: i32) -> Option<Detail<'a>> {
        while !self.0.is_empty() {
            let mut rest = self.0;
            let (held, detail) = rows::next(&mut rest)?;
            if held > number {
                return None;
            }

            self.0 = rest;
            if held == number {
                return matches!(detail, Detail::File { .. }).then_some(detail);
            }
        }

        None
    }
}

enum Reading<'a> {
    Selected(Detail<'a>),
    Omitted,
    Unsupported,
}

impl Scanner {
    pub(super) fn new() -> Self {
        // One sentinel distinguishes an exactly full snapshot from a truncated one.
        Self {
            entries: vec![ProcFdinfo::default(); LIMIT + 1],
        }
    }

    /// Reads every number the process holds, except a file `standing` still names.
    pub(super) fn scan(
        &mut self,
        pid: i32,
        control: &Control,
        standing: &[u8],
        mut take: impl FnMut(i32, Detail<'_>),
    ) -> Result<Coverage, Failure> {
        if control.acquiring() == Choices::default() {
            return Ok(Coverage::default());
        }
        let size =
            i32::try_from(size_of_val(self.entries.as_slice())).map_err(|_| Failure::Unreadable)?;
        // A zero return can mean an empty descriptor table or an error.
        // SAFETY: __error points at this thread's errno. The list is writable for size bytes.
        let (bytes, errno) = unsafe {
            *__error() = 0;
            let written = proc_pidinfo(
                pid,
                PROC_PIDLISTFDS,
                0,
                self.entries.as_mut_ptr().cast(),
                size,
            );
            (written, *__error())
        };
        let count = listed(bytes, errno)?;
        let mut coverage = Coverage {
            listed: u32::try_from(count).map_err(|_| Failure::Unreadable)?,
            truncated: count > LIMIT,
            ..Coverage::default()
        };
        let mut scratch = Scratch {
            file: &mut [0; size_of::<VnodeFdinfowithpath>()],
            socket: &mut [0; size_of::<SocketFdinfo>()],
        };
        let mut standing = Standing(standing);
        for entry in &self.entries[..count.min(LIMIT)] {
            let choices = control.acquiring();
            if choices == Choices::default() {
                break;
            }
            if entry.proc_fdtype == PROX_FDTYPE_VNODE
                && choices.files
                && let Some(file) = standing.file(entry.proc_fd)
            {
                take(entry.proc_fd, file);
                continue;
            }

            entry.read(pid, control, &mut scratch, &mut coverage, &mut take);
        }
        Ok(coverage)
    }
}

fn listed(bytes: i32, errno: i32) -> Result<usize, Failure> {
    if bytes < 0 || (bytes == 0 && errno != 0) {
        return Err(failure(errno));
    }
    let bytes = usize::try_from(bytes).map_err(|_| Failure::Unreadable)?;
    if !bytes.is_multiple_of(size_of::<ProcFdinfo>()) {
        return Err(Failure::Unreadable);
    }
    let count = bytes.div_ceil(size_of::<ProcFdinfo>());
    if count > LIMIT + 1 {
        return Err(Failure::Unreadable);
    }
    Ok(count)
}

fn failure(errno: i32) -> Failure {
    match errno {
        EPERM | EACCES => Failure::Denied,
        ESRCH => Failure::Gone,
        _ => Failure::Unreadable,
    }
}

fn complete(bytes: i32, size: i32) -> Result<(), Failure> {
    if bytes <= 0 {
        // SAFETY: __error points at this thread's errno.
        Err(failure(unsafe { *__error() }))
    } else if bytes != size {
        Err(Failure::Unreadable)
    } else {
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static VERIFIED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// The recorder does not change credentials. Read its own IDs once per batch
// and discard the batch if they changed. Always re-read both target IDs and
// the creation identity after a descriptor scan, and before it too where no
// earlier scan confirmed them.
#[derive(PartialEq, Eq)]
pub(super) struct Verifier {
    real: u32,
    effective: u32,
}

impl Verifier {
    pub(super) fn new() -> Self {
        // SAFETY: getuid and geteuid have no preconditions.
        let (real, effective) = unsafe { (getuid(), geteuid()) };
        Self { real, effective }
    }

    pub(super) fn verify(&self, identity: &ProcessIdentity) -> Result<(), Failure> {
        #[cfg(test)]
        VERIFIED.set(VERIFIED.get() + 1);
        let mut info = [0u8; size_of::<ProcBsdinfowithuniqid>()];
        let size = i32::try_from(info.len()).map_err(|_| Failure::Unreadable)?;
        // SAFETY: info is writable for size bytes. __error is thread-local.
        let (bytes, errno) = unsafe {
            *__error() = 0;
            let bytes = proc_pidinfo(
                identity.pid,
                PROC_PIDT_BSDINFOWITHUNIQID,
                0,
                info.as_mut_ptr().cast(),
                size,
            );
            (bytes, *__error())
        };
        self.check(identity, &info, bytes, errno)
    }

    fn check(
        &self,
        identity: &ProcessIdentity,
        info: &ProcBsdinfowithuniqid,
        bytes: i32,
        errno: i32,
    ) -> Result<(), Failure> {
        if bytes <= 0 {
            // Kernels without the combined flavor still require both checks.
            if errno == EINVAL {
                return self.verify_separately(identity);
            }
            return Err(failure(errno));
        }
        if usize::try_from(bytes) != Ok(info.len()) {
            return Err(Failure::Unreadable);
        }
        if word(info, 12) != identity.pid.cast_unsigned() {
            return Err(Failure::Changed);
        }
        if word(info, 28) != self.real || word(info, 20) != self.effective {
            return Err(Failure::Denied);
        }
        let live = crate::identity::ProcessCreation {
            unique_id: u64::from_ne_bytes(field(info, 136 + 16)),
            pid_version: word(info, 136 + 32).cast_signed(),
        };
        super::check_creation(identity, live)
    }

    pub(super) fn verify_separately(&self, identity: &ProcessIdentity) -> Result<(), Failure> {
        if !owned(identity.pid, self)? {
            return Err(Failure::Denied);
        }
        super::check_creation(identity, super::creation(identity.pid)?)
    }

    pub(super) fn finish(self) -> std::io::Result<()> {
        if self != Self::new() {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }
}

pub(super) fn ordinary_user() -> bool {
    let user = Verifier::new();
    user.real != 0 && user.real == user.effective
}

fn owned(pid: i32, user: &Verifier) -> Result<bool, Failure> {
    let mut info = [0; size_of::<ProcBsdshortinfo>()];
    let size = i32::try_from(info.len()).map_err(|_| Failure::Unreadable)?;
    // SAFETY: info is writable for size bytes. __error points at this thread's errno.
    let bytes = unsafe {
        *__error() = 0;
        proc_pidinfo(
            pid,
            PROC_PIDT_SHORTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    complete(bytes, size)?;
    owned_matches(&info, pid, user.real, user.effective)
}

fn owned_matches(
    info: &ProcBsdshortinfo,
    pid: i32,
    real: u32,
    effective: u32,
) -> Result<bool, Failure> {
    if word(info, 0) != pid.cast_unsigned() {
        return Err(Failure::Changed);
    }
    Ok(word(info, 44) == real && word(info, 36) == effective)
}

impl ProcFdinfo {
    fn read(
        self,
        pid: i32,
        control: &Control,
        scratch: &mut Scratch<'_>,
        coverage: &mut Coverage,
        mut take: impl FnMut(i32, Detail<'_>),
    ) {
        let choices = control.acquiring();
        if choices == Choices::default()
            || (self.proc_fdtype == PROX_FDTYPE_VNODE && !choices.files)
        {
            return;
        }

        match self.detail(pid, control, scratch.file, scratch.socket) {
            Ok(Reading::Selected(detail)) if control.acquiring().accepts(&detail) => {
                take(self.proc_fd, detail);
            }
            Ok(Reading::Selected(_) | Reading::Omitted) => (),
            Ok(Reading::Unsupported) => coverage.unsupported += 1,
            Err(Failure::Denied) => coverage.denied += 1,
            Err(_) => coverage.missed += 1,
        }

        match self.proc_fdtype {
            PROX_FDTYPE_SOCKET => super::erase(scratch.socket),
            PROX_FDTYPE_VNODE => super::erase(scratch.file),
            _ => (),
        }
    }

    fn detail<'a>(
        self,
        pid: i32,
        control: &Control,
        file: &'a mut VnodeFdinfowithpath,
        socket: &'a mut SocketFdinfo,
    ) -> Result<Reading<'a>, Failure> {
        if self.proc_fd < 0 {
            return Err(Failure::Unreadable);
        }
        match self.proc_fdtype {
            PROX_FDTYPE_VNODE => {
                self.info(pid, PROC_PIDFDVNODEPATHINFO, file)?;
                let path = std::ffi::CStr::from_bytes_until_nul(&file[176..]) // pvip.vip_path
                    .map_err(|_| Failure::Unreadable)?
                    .to_bytes();
                if path.is_empty() {
                    return Err(Failure::Unreadable);
                }
                Ok(Reading::Selected(Detail::File {
                    path,
                    device: word(file, 24),
                    inode: u64::from_ne_bytes(field(file, 32)),
                }))
            }
            PROX_FDTYPE_SOCKET => {
                // PROC_PIDLISTFDS does not distinguish Unix and Internet sockets. libproc
                // returns both through one flavor. Only the selected family leaves this stack.
                self.info(pid, PROC_PIDFDSOCKETINFO, socket)?;
                socket::detail(socket, control.acquiring())
            }
            _ => Ok(Reading::Unsupported),
        }
    }

    fn info(self, pid: i32, flavor: i32, info: &mut [u8]) -> Result<(), Failure> {
        let size = i32::try_from(info.len()).map_err(|_| Failure::Unreadable)?;
        // SAFETY: info is writable for size bytes. __error points at this thread's errno.
        let bytes = unsafe {
            *__error() = 0;
            proc_pidfdinfo(pid, self.proc_fd, flavor, info.as_mut_ptr().cast(), size)
        };
        complete(bytes, size)?;
        if word(info, 16) != self.proc_fdtype {
            // proc_fileinfo.fi_type
            return Err(Failure::Changed);
        }
        Ok(())
    }
}

// Only constant offsets into complete, fixed-size SDK records reach these reads.
fn field<const N: usize>(bytes: &[u8], offset: usize) -> [u8; N] {
    let mut value = [0; N];
    value.copy_from_slice(&bytes[offset..offset + N]);
    value
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_ne_bytes(field(bytes, offset))
}
