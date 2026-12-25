use super::{KEY_COLUMN_GAP, KeyText, key_columns, key_fit, key_fit_counted, key_folded};

/// What a swatch and the gap after a line take beside its name.
const BESIDE: f32 = 20.0;

#[test]
fn a_row_too_narrow_for_every_reading_drops_the_last_ones_first() {
    // Goal: every line keeps its name, and as many as have the room, from the first, a reading.
    // Method: narrow a row of three lines until no reading fits, and then no third name.
    let names = [30.0, 30.0, 40.0];
    let readings = [25.0, 25.0, 25.0];
    let fit = |room| {
        let (shown, _, read) = key_fit(&names, &readings, (BESIDE, room));
        (shown, read)
    };

    assert_eq!(fit(235.0), (3, 3));
    assert_eq!(fit(234.0), (3, 2));
    assert_eq!(fit(185.0), (3, 1));
    assert_eq!(fit(184.0), (3, 0));
    assert_eq!(fit(159.0), (2, 0));
}

#[test]
fn a_row_too_narrow_for_every_name_keeps_room_to_count_the_rest() {
    // Goal: a layer without a name is never taken for one of those named beside it.
    // Method: narrow a row of three lines past the last name, and past the second only once the
    // count of the two others no longer stands beside it.
    let fit = |room| key_fit_counted(&[30.0, 30.0, 40.0], &[], (BESIDE, room)).0;

    assert_eq!(fit(160.0), 3);
    assert_eq!(fit(159.0), 2);
    assert_eq!(fit(125.0), 2);
    assert_eq!(fit(120.0), 1);
}

/// A stack's key with an owner for each of `owners`, the others and what no owner accounts for.
fn stack(owners: &[&str]) -> Vec<KeyText> {
    let key = |name: &&str, remains| KeyText {
        name: (*name).into(),
        color: 0,
        sums: false,
        remains,
        reading: "1.0".into(),
        app: None,
    };
    let remaining = ["Other apps", "Rest of the Mac"];
    let owners = owners.iter().map(|name| key(name, false));
    owners
        .chain(remaining.iter().map(|name| key(name, true)))
        .collect()
}

#[test]
fn a_stack_names_as_many_owners_as_its_row_has_room_for() {
    // Goal: a row neither stands half empty nor leaves a color of the plot without a name.
    // Method: narrow a stack's key of three owners a point at a time to no room at all, and read
    // what it names each time their number changes.
    let keys = stack(&["node", "rustc", "OrbStack"]);
    let mut rows: Vec<Vec<String>> = Vec::new();
    for room in (0_u16..600).rev() {
        let folded = key_folded(&keys, (BESIDE, f32::from(room)));
        let row: Vec<String> = folded.into_iter().map(|key| key.name).collect();
        if rows.last() != Some(&row) {
            rows.push(row);
        }
    }

    let remaining = ["Other apps", "Rest of the Mac"];
    assert_eq!(
        rows[..5],
        [
            [&["node", "rustc", "OrbStack"][..], &remaining].concat(),
            [&["node", "rustc"][..], &remaining].concat(),
            [&["node"][..], &remaining].concat(),
            // An owner says more than the whole name of the rest does.
            vec!["node", "Other apps", "Rest"],
            vec!["Other apps", "Rest"],
        ]
    );
}

#[test]
fn owners_a_row_leaves_out_count_among_the_others() {
    // Goal: the line for the others never passes for one gray layer while it stands for colors,
    // nor gives a reading that leaves them out.
    // Method: fold a key whose others are one gray layer into a row with room for one owner.
    let keys = stack(&["node", "rustc", "OrbStack"]);

    let folded = key_folded(&keys, (BESIDE, 280.0));

    let others = &folded[folded.len() - 2];
    assert_eq!(others.name, "Other apps");
    assert!(others.sums);
    assert_eq!(others.reading, "");
}

#[test]
fn a_row_of_names_alone_gives_no_reading() {
    // Goal: a short chart by App names its Apps and nothing more. Method: ask with no reading.
    let (shown, _, read) = key_fit(&[30.0, 40.0], &[], (BESIDE, 400.0));

    assert_eq!((shown, read), (2, 0));
}

#[test]
fn a_column_with_a_long_name_takes_the_room_the_others_leave() {
    // Goal: a name is never cut while a column beside it has room to spare, and the key fills its
    // row to the end.
    // Method: lay five names in three columns, one of them long, and compare the columns.
    let room = 600.0;
    let widths = key_columns(&[40.0, 190.0, 40.0, 60.0, 30.0], 3, room);

    let filled: f32 = widths.iter().sum::<f32>() + 2.0 * KEY_COLUMN_GAP;
    assert!((filled - room).abs() < 0.01, "{filled}");
    // The first column holds its longer name, the fourth of the five.
    assert!((widths[0] - widths[2] - 20.0).abs() < 0.01, "{widths:?}");
    assert!((widths[1] - widths[2] - 150.0).abs() < 0.01, "{widths:?}");
}

#[test]
fn a_key_with_too_little_room_cuts_its_longest_name_alone() {
    // Goal: the short names stay whole where the long one can't. Method: lay two names in a room
    // too narrow for both.
    let wide = key_columns(&[40.0, 190.0], 2, 500.0);
    let narrow = key_columns(&[40.0, 190.0], 2, 300.0);

    let filled = narrow.iter().sum::<f32>() + KEY_COLUMN_GAP;
    assert!((filled - 300.0).abs() < 0.01, "{narrow:?}");
    let short = |widths: &[f32]| widths[0];
    assert!(short(&narrow) >= 40.0 && short(&narrow) <= short(&wide));
    assert!(narrow[1] < wide[1]);
}
