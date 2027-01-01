use std::sync::mpsc::channel;

use super::DecodeBudget;

fn never_waits() {
    panic!("the budget had the bytes");
}

#[test]
fn minutes_that_fit_together_are_decoded_side_by_side() {
    // Goal: a read of quiet minutes keeps every thread busy.
    // Method: take a budget in two parts that come to all of it, and hold both.
    let budget = DecodeBudget::new(10);

    let held = [6, 4].map(|bytes| budget.take(bytes, never_waits));

    assert_eq!(held.len(), 2);
}

#[test]
fn a_minute_waits_until_the_others_leave_it_enough() {
    // Goal: threads that decode builds side by side take no more memory than the read may.
    // Method: hold all but 3 bytes of a budget in two parts while a thread asks for 8, and give
    // both back once it waits. It would take bytes the budget lacks if either was too few.
    let budget = DecodeBudget::new(10);
    let (waits, waiting) = channel();

    std::thread::scope(|scope| {
        let held = [1, 6].map(|bytes| budget.take(bytes, never_waits));
        let waiter = scope.spawn(|| {
            drop(budget.take(8, || waits.send(()).unwrap()));
        });
        waiting.recv().unwrap();
        for bytes in held {
            drop(bytes);
        }
        waiter.join().unwrap();
    });

    drop(budget.take(10, never_waits));
}

#[test]
fn a_minute_larger_than_the_budget_is_decoded_alone() {
    // Goal: a minute of more processes than any seen is read, and nothing beside it.
    // Method: take more than a budget has, and have a thread ask for a byte of it meanwhile.
    let budget = DecodeBudget::new(10);
    let (waits, waiting) = channel();

    std::thread::scope(|scope| {
        let alone = budget.take(11, never_waits);
        let waiter = scope.spawn(|| {
            drop(budget.take(1, || waits.send(()).unwrap()));
        });
        waiting.recv().unwrap();
        drop(alone);
        waiter.join().unwrap();
    });

    drop(budget.take(10, never_waits));
}

#[test]
fn every_minute_gets_its_turn() {
    // Goal: a day whose quiet minutes and builds alternate is read to its end, on however many
    // threads. Method: have more threads than fit take parts of several sizes again and again.
    let budget = DecodeBudget::new(10);

    std::thread::scope(|scope| {
        for thread in 0..8 {
            let budget = &budget;
            scope.spawn(move || {
                for turn in 0..1_000 {
                    drop(budget.take(1 + (thread + turn) % 12, || ()));
                }
            });
        }
    });

    drop(budget.take(10, never_waits));
}
