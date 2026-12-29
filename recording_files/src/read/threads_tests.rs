use super::on_threads;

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
