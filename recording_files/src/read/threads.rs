//! The parts of one answer worked out side by side, since a window waits on it.
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Mutex, PoisonError};

/// Each thread fills a room of its own with a file. On an 18-core Mac, twelve open an hour of Apps
/// in little over half the time six take, for some 30 MB more while the read lasts. All eighteen
/// save another 9 ms and leave the recorder no core (docs/recording-format.md, open question 4).
const READ_THREADS_MAX: usize = 12;

/// What `work` makes of each of `count` parts by its index, in their order, on up to a thread for
/// each core. The parts are independent.
pub fn on_threads<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let mut helpers = vec![(); count.min(read_threads()).saturating_sub(1)];
    let check = || Ok::<_, Infallible>(());
    let work = |(): &mut (), index| work(index);
    let Ok(parts) = decoded_on_threads((&mut (), &mut helpers), count, &check, &work);
    parts
}

/// What `work` makes of each of `parts`, which it takes, in their order, as `on_threads` does.
pub fn on_threads_each<T: Send, U: Send>(parts: Vec<T>, work: impl Fn(T) -> U + Sync) -> Vec<U> {
    let parts: Vec<_> = parts
        .into_iter()
        .map(|part| Mutex::new(Some(part)))
        .collect();
    on_threads(parts.len(), |index| {
        let mut part = parts[index].lock().unwrap_or_else(PoisonError::into_inner);
        let Some(part) = part.take() else {
            unreachable!("each part is worked out once");
        };
        work(part)
    })
}

/// The threads a read decodes a range's sealed files on at most: one for each core macOS reports
/// up to the maximum, since the files decode apart and a window waits on the read
/// (docs/recording-format.md, open question 4). Where macOS reports no count, the read decodes on
/// its own thread, which reads the same points, only more slowly.
pub(super) fn read_threads() -> usize {
    match std::thread::available_parallelism() {
        Ok(cores) => cores.get().min(READ_THREADS_MAX),
        Err(_) => 1,
    }
}

/// What `decode` makes of each of `count` parts of a read by its index, in their order: a range's
/// files, or the measures of one file. The parts are independent and about half of a cold read of
/// files on one thread waits for the disk, one read at a time, so this thread through `decoder`,
/// and a thread through each of `helpers`, each take the next part none has taken, which keeps them
/// busy though a minute of many processes takes longer than a quiet one (docs/recording-format.md,
/// open question 4). Each holds one file open at a time, so a read holds no more files open than it
/// has threads, however many the range holds. A thread macOS refuses leaves its parts to the
/// others, and an error of `check`, which each asks before a part, ends the read.
pub(super) fn decoded_on_threads<D: Send, T: Send, E: Send>(
    (decoder, helpers): (&mut D, &mut [D]),
    count: usize,
    check: &(impl Fn() -> Result<(), E> + Sync),
    decode: &(impl Fn(&mut D, usize) -> T + Sync),
) -> Result<Vec<T>, E> {
    let next = AtomicUsize::new(0);
    let decode_next = |decoder: &mut D| {
        let mut parts = Vec::new();
        for _part in 0..count {
            check()?;
            let index = next.fetch_add(1, AtomicOrdering::Relaxed);
            if index >= count {
                break;
            }
            parts.push((index, decode(decoder, index)));
        }
        Ok::<_, E>(parts)
    };
    let mut slots: Vec<Option<T>> = (0..count).map(|_| None).collect();
    let mut place = |parts: Vec<(usize, T)>| {
        for (index, part) in parts {
            assert!(slots[index].is_none());
            slots[index] = Some(part);
        }
    };
    std::thread::scope(|scope| {
        let decode_next = &decode_next;
        let mut others = Vec::new();
        for helper in helpers {
            check()?;
            match std::thread::Builder::new().spawn_scoped(scope, move || decode_next(helper)) {
                Ok(other) => others.push(other),
                // A thread macOS refused leaves its parts to the threads that started.
                Err(_) => break,
            }
        }
        place(decode_next(decoder)?);
        for other in others {
            place(
                other
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?,
            );
        }
        check()
    })?;

    let parts = slots
        .into_iter()
        .map(|slot| {
            let Some(part) = slot else {
                unreachable!("each part is decoded once");
            };
            part
        })
        .collect();
    Ok(parts)
}

#[cfg(test)]
#[path = "threads_tests.rs"]
mod tests;
