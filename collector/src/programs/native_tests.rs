use std::ffi::c_int;
use std::io;
use std::mem::{align_of, size_of};
use std::os::unix::ffi::OsStrExt;
use std::process::{Child, Command};

use super::native::{read_sighting, read_sighting_result};
use super::{
    Acquisition, CreationError, PathError, acquire, read_creation, read_path, split_program,
};
use crate::processes::Unreadable;

#[test]
fn acquires_this_process_with_real_numeric_data_without_allocating() {
    // Goal: actual native acquisition preserves numeric reads with zero Rust heap activity.
    // Method: warm the calls, repeat inside the existing allocator counter and inspect output.
    let pid = i32::try_from(std::process::id()).unwrap();
    let timebase = crate::clock::Timebase::read().unwrap();
    let expected_path = std::env::current_exe().unwrap().canonicalize().unwrap();
    let mut scratch = [0; 4096];
    let mut output = Acquisition::EMPTY;
    let mut numeric = None;
    acquire(pid, false, None, &mut scratch, &mut output, |_| {
        numeric = Some(crate::processes::read(timebase, pid));
    });

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        acquire(pid, false, None, &mut scratch, &mut output, |_| {
            numeric = Some(crate::processes::read(timebase, pid));
        });
    });

    assert_eq!(0, allocations);
    assert!(output.candidate);
    assert_eq!(Ok(()), output.readiness);
    assert_eq!(output.creation_before, output.creation_after);
    assert_eq!(pid, numeric.unwrap().unwrap().unwrap().pid);
    let length = output.path.unwrap().unwrap();
    assert_eq!(expected_path.as_os_str().as_bytes(), &scratch[..length]);
    let mut program = None;
    split_program(&scratch[..length], &mut program).unwrap();
    assert_eq!(Ok(()), program.unwrap().validate());
    eprintln!(
        "self pid={pid} before={:?} after={:?} path_length={length} rust_heap_calls={allocations}",
        output.creation_before, output.creation_after
    );
}

pub(crate) fn parent_of_owned_child() -> super::Parent {
    let mut creation = Err(CreationError::NotRead);
    read_creation(crate::processes::own_pid().unwrap(), false, &mut creation);
    let creation = creation.unwrap();

    super::Parent {
        unique_id: std::num::NonZeroU64::new(creation.unique_id).unwrap(),
        original_pid_version: creation.pid_version,
    }
}

#[test]
fn identifies_the_parent_of_a_live_and_unreaped_child() {
    // Compare both parent fields with an independent read of the spawning process.
    let expected = parent_of_owned_child();
    let mut child = OwnedChild {
        child: Command::new("/bin/sleep").arg("30").spawn().unwrap(),
    };
    let pid = i32::try_from(child.child.id()).unwrap();

    let mut alive = Acquisition::EMPTY;
    acquire(pid, false, None, &mut [0; 4096], &mut alive, |_| {});
    child.child.kill().unwrap();
    wait_exited_unreaped(child.child.id());
    let mut exited = super::ExitAcquisition::EMPTY;
    super::acquire_exit(pid, None, &mut exited, || Some(true));
    child.child.wait().unwrap();

    assert_eq!(Some(expected), alive.parent);
    assert_eq!(Some(expected), exited.parent);
}

#[test]
fn sees_a_process_of_another_user() {
    // Goal: a pid that a process of root's holds is held, so a walk does not count it as empty.
    // Method: look at launchd, and at a pid past the highest macOS gives.
    let launchd = read_sighting(1).unwrap().unwrap();

    assert_eq!(1, launchd.creation.unique_id);
    assert_eq!(None, launchd.parent);
    assert_eq!(Err(Unreadable::Gone), read_sighting(i32::MAX).unwrap());
}

#[test]
fn sees_a_process_that_exited_until_its_parent_reaps_it() {
    // Goal: a child that exits before a walk reaches its pid is still found.
    // Method: look at an exited child's pid before and after reaping it.
    let mut child = crate::processes::child_that_has_exited();
    let pid = child.id().cast_signed();

    let exited = read_sighting(pid).unwrap();
    child.wait().unwrap();
    let reaped = read_sighting(pid).unwrap();

    assert_eq!(Some(parent_of_owned_child()), exited.unwrap().parent);
    assert_eq!(Err(Unreadable::Gone), reaped);
}

#[test]
fn a_refused_identity_still_shows_the_pid_held() {
    // Goal: a pid whose process macOS will not identify holds one all the same.
    // Method: decode a refusal, which no process here can be made to give.
    let refused = read_sighting_result(Err(CreationError::Refused(1)), None);

    assert_eq!(Err(Unreadable::Refused), refused.unwrap());
}

#[test]
fn an_unforeseen_failure_to_identify_a_process_is_an_error() {
    // Goal: a walk never takes a pid for free on an answer it does not know.
    // Method: decode an errno that names no state of a process, and a record of another size.
    let failed = read_sighting_result(Err(CreationError::Syscall(5)), None);
    let short = read_sighting_result(Err(CreationError::Size(8)), None);

    assert_eq!(Some(5), failed.unwrap_err().raw_os_error());
    assert_eq!(io::ErrorKind::InvalidData, short.unwrap_err().kind());
}

#[test]
fn reads_owned_child_creation_alive_exited_unreaped_and_reaped() {
    // Goal: the native flavor17 nonzero argument retains a zombie's real creation only.
    // Method: own a child, kill it, wait without reaping, then explicitly reap and reread.
    let mut child = OwnedChild {
        child: Command::new("/bin/sleep").arg("30").spawn().unwrap(),
    };
    let pid = i32::try_from(child.child.id()).unwrap();
    let mut scratch = [0; 4096];
    let mut alive = Acquisition::EMPTY;
    let mut numeric_calls = 0;
    acquire(pid, false, None, &mut scratch, &mut alive, |_| {
        numeric_calls += 1;
    });
    assert!(alive.candidate);
    assert_eq!(1, numeric_calls);
    child.child.kill().unwrap();
    wait_exited_unreaped(child.child.id());

    let mut creation = Err(CreationError::NotRead);
    read_creation(pid, false, &mut creation);
    assert_eq!(Err(CreationError::Gone(3)), creation);
    read_creation(pid, true, &mut creation);
    assert_eq!(alive.creation_before, creation);
    assert_eq!(Err(PathError::Gone(3)), read_path(pid, &mut scratch));
    let mut exited = Acquisition::EMPTY;
    acquire(pid, true, None, &mut scratch, &mut exited, |_| {
        numeric_calls += 1;
    });
    assert!(!exited.candidate);
    assert_eq!(alive.creation_before, exited.creation_before);
    assert_eq!(alive.creation_before, exited.creation_after);
    assert!(exited.readiness.is_err());
    assert!(exited.path.is_none());
    assert_eq!(2, numeric_calls);
    eprintln!(
        "child pid={pid} alive={:?} zombie={creation:?} zombie_gate={:?}",
        alive.creation_before, exited.readiness
    );

    assert!(!child.child.wait().unwrap().success());
    read_creation(pid, true, &mut creation);
    assert_eq!(Err(CreationError::Gone(3)), creation);
    eprintln!("child pid={pid} reaped={creation:?}");
}

struct OwnedChild {
    child: Child,
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        match self.child.try_wait() {
            Ok(Some(_)) => {}
            Ok(None) => {
                if let Err(error) = self.child.kill() {
                    eprintln!("owned child cleanup kill: {error}");
                }
                if let Err(error) = self.child.wait() {
                    eprintln!("owned child cleanup wait: {error}");
                }
            }
            Err(error) => eprintln!("owned child cleanup status: {error}"),
        }
    }
}

fn wait_exited_unreaped(pid: u32) {
    let mut information = Siginfo([0; 13]);
    // SDK sys/wait.h: P_PID=1, WEXITED=4, WNOWAIT=32. No sleep or reaping establishes readiness.
    let returned = unsafe { waitid(1, pid, &raw mut information, 4 | 32) };
    assert_eq!(0, returned, "waitid: {}", io::Error::last_os_error());
}

// Room for SDK siginfo_t, matching the existing processes test's opaque waitid buffer.
#[repr(C)]
struct Siginfo([u64; 13]);

const _: () = {
    assert!(size_of::<Siginfo>() == 104);
    assert!(align_of::<Siginfo>() == 8);
};

unsafe extern "C" {
    fn waitid(idtype: u32, id: u32, information: *mut Siginfo, options: c_int) -> c_int;
}

#[test]
fn associates_actual_final_usage_with_owned_zombie_creation_without_allocating() {
    // Goal: final zombie usage has verified creation despite unavailable path and readiness.
    // Method: own a child, wait without reaping, and count heap calls around native bracketing.
    let timebase = crate::clock::Timebase::read().unwrap();
    let mut child = OwnedChild {
        child: Command::new("/bin/sleep").arg("30").spawn().unwrap(),
    };
    let pid = i32::try_from(child.child.id()).unwrap();
    let mut expected = Err(CreationError::NotRead);
    read_creation(pid, false, &mut expected);
    let expected = expected.unwrap();
    let mut alive = super::ExitAcquisition::EMPTY;
    super::acquire_exit(pid, None, &mut alive, || {
        let mut exited = Err(crate::processes::ExitTimeUnavailable::Unread);
        crate::processes::read_exit_usage(
            timebase,
            pid,
            &mut exited,
            &mut crate::processes::UsageOverflow::default(),
        )
        .unwrap()
        .unwrap();
        crate::processes::exit_witness(exited)
    });
    assert_eq!(Some(false), alive.exited);
    assert_eq!(
        Err(crate::identity::IdentityUnavailable::Changed),
        alive.creation()
    );
    child.child.kill().unwrap();
    wait_exited_unreaped(child.child.id());
    let mut acquired = super::ExitAcquisition::EMPTY;
    let mut numeric = None;

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        super::acquire_exit(pid, None, &mut acquired, || {
            let mut exited = Err(crate::processes::ExitTimeUnavailable::Unread);
            numeric = Some(crate::processes::read_exit_usage(
                timebase,
                pid,
                &mut exited,
                &mut crate::processes::UsageOverflow::default(),
            ));
            crate::processes::exit_witness(exited)
        });
    });

    assert_eq!(0, allocations);
    assert_eq!(Ok(expected), acquired.creation());
    let usage = numeric.unwrap().unwrap().unwrap();
    assert!(usage.awake_ns_at_start > 0);
    eprintln!("owned final pid={pid} creation={expected:?} usage={usage:?} heap={allocations}");
    assert!(!child.child.wait().unwrap().success());
}
