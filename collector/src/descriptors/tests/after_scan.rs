use super::{Control, History, Place, place_of, sample, verify};

pub(super) fn after_scan(history: &mut History, tick: u64, change: impl Fn(&Control)) -> Place {
    let control = history.control();
    let identity = history.enrollment()[0].unwrap();
    let (position, second) = sample(history, tick);
    let place = place_of(position, &second).unwrap();
    let mut checks = 0;

    history.capture(place, identity, second.tick.continuous_ns, |observed| {
        checks += 1;
        if checks == 2 {
            change(&control);
        }

        verify(observed)
    });
    assert_eq!(checks, 2);

    place
}
