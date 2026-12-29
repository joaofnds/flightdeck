use super::{NonZeroU64, Start};

const HISTORY: Start = Start {
    device: 1,
    inode: 2,
    boot: 3,
    run: [4; 16],
    files: 0,
    network: 0,
    only: None,
    model_holder: None,
    flush_ticks: 60,
};

#[test]
fn history_worker_accepts_an_ordinary_start() {
    // Send an ordinary request with neither a grant nor a trial control.
    let mut bytes = Vec::new();
    HISTORY.send(&mut bytes).unwrap();

    assert!(Start::read(&mut bytes.as_slice()).is_ok());
}

#[test]
fn synthetic_processes_require_the_probe_even_on_the_private_socket() {
    // Bypass the collector's flag parser by sending a model holder directly.
    let start = Start {
        model_holder: NonZeroU64::new(8),
        ..HISTORY
    };
    let mut bytes = Vec::new();
    start.send(&mut bytes).unwrap();

    assert_eq!(
        Start::read(&mut bytes.as_slice()).is_ok(),
        cfg!(feature = "incident-probe")
    );
}

#[test]
fn early_flushes_require_the_probe_even_on_the_private_socket() {
    // Send a one-tick flush interval directly to the worker.
    let start = Start {
        flush_ticks: 1,
        ..HISTORY
    };
    let mut bytes = Vec::new();
    start.send(&mut bytes).unwrap();

    assert_eq!(
        Start::read(&mut bytes.as_slice()).is_ok(),
        cfg!(feature = "incident-probe")
    );
}
