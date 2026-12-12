//! A caller of the worker's real mailbox, which the source tests drive through its stages.
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::live_source::tests::native_measurements::payloads;
use crate::live_source::{Request, Snapshot, Update, Worker};

const WAIT_STEPS_MAX: u32 = 1200;
const WAIT_INTERVAL: Duration = Duration::from_millis(250);

struct Caller {
    worker: Worker,
    deadline: Instant,
}

fn overview_request() -> Request {
    Request {
        route: "overview".to_owned(),
        second: None,
        identity: None,
        cpu_offset: 0,
        load_resident_history: true,
        load_app_attribution_history: true,
        load_process_history: true,
        earlier: crate::live_source::Earlier::Skip,
        executable: None,
        app: None,
        apps_offset: 0,
        members_offset: 0,
    }
}

pub(crate) fn read_recorded(root: &std::path::Path, step: &Value) -> Box<Snapshot> {
    let mut caller = Caller {
        worker: Worker::start_recorded(root.to_owned()).unwrap(),
        deadline: Instant::now() + Duration::from_secs(10),
    };
    let generation = caller.worker.request(overview_request()).unwrap();
    let snapshot = wait(&mut caller, generation, "overview", step);
    let mut thread = caller.worker.retire();
    join_observed(&mut thread, Instant::now() + Duration::from_secs(10)).unwrap();
    snapshot
}

fn cancel_running(worker: &mut Worker, request: Request) -> u64 {
    let hold = worker.hold_measurement_stage(crate::live_source::measurement::Stage::Reading);
    let predecessor = worker.request(request.clone()).unwrap();
    assert_eq!(hold.entered(), predecessor);
    let replacement = worker.request(request).unwrap();
    hold.release();
    assert!(
        hold.observed_interruption(),
        "predecessor did not observe interruption"
    );
    replacement
}

fn wait(caller: &mut Caller, generation: u64, route: &str, step: &Value) -> Box<Snapshot> {
    let mut last_mismatch = String::new();
    for _attempt in 0..WAIT_STEPS_MAX {
        assert!(Instant::now() < caller.deadline, "{last_mismatch}");
        match caller.worker.take().unwrap() {
            Some(Update::Ready(snapshot)) => {
                assert_eq!(snapshot.generation, generation);
                match completed(&caller.worker, &snapshot, route, step) {
                    Ok(()) => return snapshot,
                    Err(error) => last_mismatch = error,
                }
            }
            Some(Update::Failed { message, .. }) => panic!("{message}"),
            None => std::thread::sleep(WAIT_INTERVAL),
        }
    }
    panic!("matched completion bound reached: {last_mismatch}");
}

fn completed(
    worker: &Worker,
    snapshot: &Snapshot,
    route: &str,
    step: &Value,
) -> Result<(), String> {
    if !worker.last_output_complete() {
        return Err("reader generation remains pending".into());
    }

    payloads::validate(snapshot, route, step)?;
    if snapshot.histories_pending {
        return Err("histories still pending".into());
    }

    Ok(())
}

pub(crate) fn checks_pending_completion(root: &std::path::Path, step: &Value) {
    let mut caller = Caller {
        worker: Worker::start_recorded(root.to_owned()).unwrap(),
        deadline: Instant::now() + Duration::from_secs(10),
    };
    let hold = caller
        .worker
        .hold_measurement_stage(crate::live_source::measurement::Stage::Pending);
    let generation = caller.worker.request(overview_request()).unwrap();
    assert_eq!(hold.entered(), generation);
    let Some(Update::Ready(snapshot)) = caller.worker.take().unwrap() else {
        panic!("missing early snapshot");
    };
    payloads::validate(&snapshot, "overview", step).unwrap();
    assert!(!snapshot.histories_pending);
    assert!(!caller.worker.last_output_complete());
    assert!(completed(&caller.worker, &snapshot, "overview", step).is_err());
    hold.release();
    drop(hold);
    let snapshot = wait(&mut caller, generation, "overview", step);
    assert!(caller.worker.last_output_complete());
    assert!(!snapshot.histories_pending);
}

pub(crate) fn checks_interrupted_read(root: &std::path::Path, step: &Value) {
    let mut caller = Caller {
        worker: Worker::start(root.to_owned()).unwrap(),
        deadline: Instant::now() + Duration::from_secs(10),
    };
    let generation = cancel_running(&mut caller.worker, overview_request());
    let snapshot = wait(&mut caller, generation, "overview", step);
    assert_eq!(snapshot.generation, generation);
    assert!(caller.worker.last_output_complete());
    let mut thread = caller.worker.retire();
    join_observed(&mut thread, Instant::now() + Duration::from_secs(10)).unwrap();
}

pub(crate) fn checks_held_teardown(root: &std::path::Path) {
    let mut worker = Worker::start(root.to_owned()).unwrap();
    let hold = worker.hold_measurement_stage(crate::live_source::measurement::Stage::Reading);
    let generation = worker.request(overview_request()).unwrap();
    assert_eq!(hold.entered(), generation);
    let mut thread = worker.retire();

    assert!(join_observed(&mut thread, Instant::now()).is_err());
    assert!(!thread.as_ref().unwrap().is_finished());
    hold.release();
    join_observed(&mut thread, Instant::now() + Duration::from_secs(10)).unwrap();
    assert!(thread.is_none());
}

pub(crate) fn join_observed(
    slot: &mut Option<std::thread::JoinHandle<()>>,
    deadline: Instant,
) -> Result<(), String> {
    for _attempt in 0..WAIT_STEPS_MAX {
        if slot.as_ref().ok_or("missing retired worker")?.is_finished() {
            return slot
                .take()
                .unwrap()
                .join()
                .map_err(|_| "worker thread panicked".into());
        }

        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("worker termination deadline elapsed")?;
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
    Err("worker termination attempt bound".into())
}
