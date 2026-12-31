use super::{on_threads, on_threads_each};

#[test]
fn parts_worked_out_side_by_side_come_back_in_their_order() {
    // Goal: an answer put together from its parts is the one a single thread gives, however the
    // threads share them. Method: have each part give its own index, the first ones last, for no
    // part, for one and for more parts than any Mac has cores.
    for count in [0, 1, 200] {
        let parts = on_threads(count, |index| {
            let wait = 20_usize.saturating_sub(index);
            std::thread::sleep(std::time::Duration::from_micros(wait.try_into().unwrap()));
            index
        });

        assert_eq!(parts, (0..count).collect::<Vec<_>>());
    }
}

#[test]
fn parts_given_away_side_by_side_come_back_in_their_order() {
    // Goal: a part a thread takes and changes comes back in its own place, whichever thread took
    // it. Method: give away more lists than any Mac has cores, and have each grow by one item.
    let parts: Vec<Vec<usize>> = (0..200).map(|index| vec![index]).collect();

    let grown = on_threads_each(parts, |mut part| {
        part.push(part[0] + 1);
        part
    });

    let expected: Vec<_> = (0..200).map(|index| vec![index, index + 1]).collect();
    assert_eq!(grown, expected);
}
