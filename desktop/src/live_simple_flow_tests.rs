use super::{
    Band, FlowBy, Inner, NOT_RECORDED, REST, Share, bands, beside, busiest, inner, shares,
    shares_started, unrecorded,
};
use crate::charts::facts::LineFacts;
use crate::live_board::ink;
use crate::live_simple::Heard;

const TOLERANCE: f32 = 0.01;

fn heard(name: &str, value: f32) -> Heard {
    Heard {
        name: name.into(),
        color: 0x005b_9bff,
        value: Some(value),
        facts: LineFacts::default(),
    }
}

/// A chart by App of `apps`, the other Apps and no App, over their sum.
fn chart(apps: &[(&str, f32)], other: f32, no_app: f32) -> Vec<Heard> {
    let sum: f32 = apps.iter().map(|(_, value)| value).sum();
    let mut lines: Vec<_> = apps
        .iter()
        .map(|(name, value)| heard(name, *value))
        .collect();
    lines.push(heard("Other apps", other));
    lines.push(heard("Rest of the Mac", no_app));
    lines.push(heard("Whole Mac", sum + other + no_app));
    lines
}

fn named(shares: &[Share]) -> Vec<(&str, f32)> {
    shares
        .iter()
        .map(|share| (share.name.as_str(), share.value))
        .collect()
}

fn height(end: &std::ops::Range<f32>) -> f32 {
    end.end - end.start
}

fn drawn(values: &[f32], room: f32, calm: f32) -> Vec<Band> {
    let shares = values.iter().map(|value| Share {
        name: format!("{value}"),
        color: 0,
        value: *value,
    });
    bands(shares.collect(), &Inner::default(), (room, calm))
}

#[test]
fn the_module_lists_the_app_of_most_first() {
    // Goal: the list reads as a ranking, and starts with the App the headline names.
    // Method: split a chart whose lowest layer used least, as it can once its range has slid on.
    let lines = chart(&[("link", 1.0), ("node", 2.0), ("rustc", 3.0)], 4.0, 0.5);

    let shares = shares(&lines, 300.0);

    let listed: Vec<_> = shares.iter().map(|share| share.name.as_str()).collect();
    let rest = ["Other apps", "Rest of the Mac"];
    assert_eq!(listed, [&["rustc", "node", "link"][..], &rest].concat());
}

#[test]
fn the_module_leaves_out_an_app_that_used_nothing() {
    // Goal: every band is tall enough to see.
    // Method: split a chart in which one App used nothing.
    let lines = chart(&[("node", 2.0), ("idle", 0.0), ("rustc", 3.0)], 1.0, 0.5);

    let shares = shares(&lines, 300.0);

    assert_eq!(
        named(&shares),
        [
            ("rustc", 3.0),
            ("node", 2.0),
            ("Other apps", 1.0),
            ("Rest of the Mac", 0.5)
        ]
    );
}

#[test]
fn apps_a_chart_draws_too_small_for_a_band_count_among_the_others() {
    // Goal: the bands add up to what the Mac used, however many small Apps the chart draws.
    // Method: split a chart of one App at work and sixty that used a sliver each.
    let small: Vec<_> = (0..60).map(|place| format!("small {place}")).collect();
    let small = small.iter().map(|name| (name.as_str(), 0.01));
    let apps: Vec<_> = [("rustc", 7.0)].into_iter().chain(small).collect();

    let shares = shares(&chart(&apps, 1.4, 1.0), 300.0);

    let read = named(&shares).into_iter();
    let read: Vec<_> = read
        .map(|(name, value)| (name, (value * 100.0).round()))
        .collect();
    assert_eq!(
        read,
        [
            ("rustc", 700.0),
            ("All other apps", 200.0),
            ("Rest of the Mac", 100.0)
        ]
    );
}

#[test]
fn an_app_singled_out_takes_the_module_to_itself() {
    // Goal: what a small App used can be told apart by its programs. Method: split a chart that
    // draws one App alone, which used less than a mean Mac at work.
    let lines = [heard("Flightdeck", 0.08)];
    let programs = [
        ("collector".to_owned(), 0.6),
        ("flightdeck".to_owned(), 0.4),
    ];

    let shares = shares(&lines, 300.0);
    assert!(busiest(&shares, &lines).is_some());
    let inner = inner(&shares, (FlowBy::Program, &programs), (300.0, 0.0));
    let bands = bands(shares, &inner, (300.0, 0.0));

    assert_eq!(bands.len(), 1);
    assert!(height(&bands[0].leaves) > 200.0);
    assert_eq!(bands[0].inner.len(), 2);
}

#[test]
fn a_short_module_adds_the_smallest_apps_to_the_others() {
    // Goal: every name has room, and nothing used goes unsaid. Method: split five Apps in a
    // module with room for five names.
    let apps = [("a", 5.0), ("b", 1.0), ("c", 4.0), ("d", 2.0), ("e", 3.0)];

    let shares = shares(&chart(&apps, 1.0, 1.0), 150.0);

    assert_eq!(
        named(&shares),
        [
            ("a", 5.0),
            ("c", 4.0),
            ("e", 3.0),
            ("All other apps", 4.0),
            ("Rest of the Mac", 1.0)
        ]
    );
}

#[test]
fn a_time_without_a_reading_has_no_share() {
    // Goal: nothing is split where nothing was read. Method: take every reading away.
    let mut lines = chart(&[("node", 2.0)], 1.0, 0.5);
    for line in &mut lines {
        line.value = None;
    }

    assert_eq!(shares(&lines, 300.0), []);
    assert_eq!(bands(Vec::new(), &Inner::default(), (300.0, 0.0)), []);
}

#[test]
fn a_band_is_as_tall_as_its_share_at_both_ends() {
    // Goal: the eye can compare the bands, wherever along one it looks. Method: draw three, and
    // read each height against the first, and that they leave without a gap.
    let bands = drawn(&[6.0, 3.0, 1.0], 300.0, 0.0);

    let first = height(&bands[0].leaves);
    for (band, share) in bands.iter().zip([1.0, 0.5, 1.0 / 6.0]) {
        assert!((height(&band.leaves) - first * share).abs() < TOLERANCE);
        assert!((height(&band.arrives) - first * share).abs() < TOLERANCE);
    }
    assert!((bands[0].leaves.end - bands[1].leaves.start).abs() < TOLERANCE);
    assert!((bands[1].leaves.end - bands[2].leaves.start).abs() < TOLERANCE);
}

#[test]
fn every_band_ends_where_its_name_has_room_and_in_the_module() {
    // Goal: no name covers another or leaves the module. Method: draw one large band among small
    // ones in the shortest module, and read the middles.
    let bands = drawn(&[0.1, 20.0, 0.1, 0.1, 0.1, 0.1], 148.0, 0.0);

    let middles: Vec<f32> = bands
        .iter()
        .map(|band| f32::midpoint(band.arrives.start, band.arrives.end))
        .collect();
    assert!(
        middles
            .windows(2)
            .all(|pair| pair[1] - pair[0] >= 21.0 - TOLERANCE)
    );
    assert!(middles[0] >= 9.5 - TOLERANCE);
    assert!(middles[5] <= 148.0 - 9.5 + TOLERANCE);
}

#[test]
fn a_quiet_mac_draws_thin_bands() {
    // Goal: a Mac that did next to nothing doesn't look as full as one at work. Method: draw the
    // same split at the least a busy Mac uses, and at a tenth of that.
    let busy = drawn(&[1.0, 0.5], 300.0, 1.5);
    let quiet = drawn(&[0.1, 0.05], 300.0, 1.5);

    let share = height(&quiet[0].leaves) / height(&busy[0].leaves);
    assert!((share - 0.1).abs() < TOLERANCE, "{share}");
}

#[test]
fn a_tall_module_keeps_bands_and_no_blocks() {
    // Goal: a full-screen window shows bands that turn, not slabs. Method: draw in a room far
    // taller than they need.
    let bands = drawn(&[6.0, 3.0], 900.0, 0.0);

    let together = height(&bands[0].leaves) + height(&bands[1].leaves);
    assert!((together - 340.0).abs() < TOLERANCE);
    assert!((bands[0].leaves.start - 280.0).abs() < TOLERANCE);
}

#[test]
fn the_bands_fan_out_over_the_room_they_have() {
    // Goal: the split fills its module instead of floating in it, and never falls apart in a tall
    // one. Method: read the gap between two bands and the room over the first in a room a little
    // taller than they need, then in one far taller.
    let gap = |room| {
        let bands = drawn(&[6.0, 3.0], room, 0.0);
        (
            bands[1].arrives.start - bands[0].arrives.end,
            bands[0].arrives.start,
        )
    };

    let (filled, over) = gap(240.0);
    assert!((filled - 10.0).abs() < TOLERANCE, "{filled}");
    assert!(over.abs() < TOLERANCE, "{over}");
    let (tall, over) = gap(900.0);
    assert!((tall - 24.0).abs() < TOLERANCE, "{tall}");
    assert!(over > 200.0);
}

/// Two Apps, the first of which used six of the ten, and its programs' parts of that.
fn split(parts: &[f32], room: f32) -> (Vec<Share>, Inner) {
    let shares = shares(&chart(&[("App", 6.0), ("Beside", 3.0)], 1.0, 0.0), room);
    let parts: Vec<_> = parts
        .iter()
        .enumerate()
        .map(|(index, part)| (format!("program {index}"), *part))
        .collect();
    let inner = inner(&shares, (FlowBy::Program, &parts), (room, 0.0));
    (shares, inner)
}

#[test]
fn the_app_that_used_most_is_the_one_split() {
    // Goal: the programs shown are those of the App the sentence names. Method: let the App on the
    // second layer use more, and the other Apps more than either.
    let lines = chart(&[("first", 2.0), ("second", 3.0)], 9.0, 1.0);
    let shares = shares(&lines, 300.0);

    let split = busiest(&shares, &lines).unwrap();

    assert_eq!(split.name, "second");
}

#[test]
fn a_part_no_app_used_much_of_splits_nobody() {
    // Goal: what several Apps used together never reads as the programs of one.
    // Method: split a chart whose one App used too little for a band.
    let lines = chart(&[("idle", 0.001)], 9.0, 1.0);

    let shares = shares(&lines, 300.0);

    assert_eq!(busiest(&shares, &lines), None);
}

#[test]
fn the_programs_together_are_as_tall_as_their_app() {
    // Goal: the split reads as one, so what the programs used adds up to what the App did.
    // Method: split an App in three, and read where the bands leave it.
    let (shares, inner) = split(&[0.5, 0.3, 0.2], 300.0);
    assert_eq!(
        named(inner.of(0)),
        [
            ("program 0", 3.0),
            ("program 1", 0.3 * 6.0),
            ("program 2", 0.2 * 6.0)
        ]
    );

    let bands = bands(shares, &inner, (300.0, 0.0));

    let app = &bands[0];
    let programs = &app.inner;
    assert!((programs[0].leaves.start - app.arrives.start).abs() < TOLERANCE);
    assert!((programs[2].leaves.end - app.arrives.end).abs() < TOLERANCE);
    assert_eq!(bands[1].inner, []);
}

#[test]
fn programs_past_the_room_and_too_small_to_see_add_up_in_one() {
    // Goal: nothing the App used goes unsaid. Method: split an App in twelve in a module with room
    // for six, and in three of which the last two are under what a row is worth.
    let (_, many) = split(&[1.0 / 12.0; 12], 190.0);
    let (_, small) = split(&[0.99, 0.006, 0.004], 300.0);

    let last = |inner: &Inner| {
        let share = inner.of(0).last().unwrap();
        (inner.of(0).len(), share.name.clone(), share.value)
    };
    let (count, name, value) = last(&many);
    assert_eq!((count, name.as_str()), (7, "Other programs"));
    assert!((value - 3.0).abs() < TOLERANCE, "{value}");
    let (count, name, value) = last(&small);
    assert_eq!((count, name.as_str()), (2, "Other programs"));
    assert!((value - 0.06).abs() < TOLERANCE, "{value}");
}

#[test]
fn the_names_of_the_programs_have_room_and_push_the_next_app_down() {
    // Goal: no name covers another in either column. Method: split an App in many small programs,
    // and read the middles down the second column and across to the next App.
    let (shares, inner) = split(&[0.93, 0.01, 0.01, 0.01, 0.01, 0.01, 0.02], 300.0);

    let bands = bands(shares, &inner, (300.0, 0.0));

    let middle = |band: &Band| f32::midpoint(band.arrives.start, band.arrives.end);
    let programs = &bands[0].inner;
    for pair in programs.windows(2) {
        assert!(middle(&pair[1]) - middle(&pair[0]) >= 21.0 - TOLERANCE);
    }
    assert!(bands[1].arrives.start > programs.last().unwrap().arrives.end);
    assert!(bands.last().unwrap().arrives.end <= 300.0 + TOLERANCE);
}

#[test]
fn an_app_of_one_program_or_on_a_quiet_mac_is_not_split() {
    // Goal: the split never says a name twice, nor takes apart what was next to nothing.
    // Method: split an App of one program, and one that used a hundredth of what a Mac at work
    // does.
    let (shares, alone) = split(&[1.0], 300.0);
    let parts = [("a".to_owned(), 0.5), ("b".to_owned(), 0.5)];

    let quiet = inner(&shares, (FlowBy::Program, &parts), (300.0, 600.0));

    let (_, nearly_alone) = split(&[0.999, 0.001], 300.0);
    assert_eq!(alone, Inner::default());
    assert_eq!(nearly_alone, Inner::default());
    assert_eq!(quiet, Inner::default());
}

/// The Apps that started what ran, each with all of it.
fn starters(apps: &[(&str, f32)]) -> Vec<Share> {
    let share = |(name, value): &(&str, f32)| Share {
        name: (*name).into(),
        color: 0x005b_9bff,
        value: *value,
    };
    apps.iter().map(share).collect()
}

#[test]
fn what_nobody_is_said_to_have_started_stands_apart() {
    // Goal: a recording that does not say who started a program never has it count for another.
    // Method: split nine of the Mac's ten, of which two Apps started six.
    let shares = shares_started(
        starters(&[("Terminal", 2.0), ("Zed", 4.0)]),
        (9.0, 10.0),
        300.0,
    );

    assert_eq!(
        named(&shares),
        [
            ("Zed", 4.0),
            ("Terminal", 2.0),
            (NOT_RECORDED, 3.0),
            ("Rest of the Mac", 1.0)
        ]
    );
}

#[test]
fn what_no_app_is_recorded_for_is_not_the_rest_of_the_mac() {
    // Goal: over a time that has its Apps for a part only, what they did before is not put down to
    // macOS. Method: split such a time by App, and by who started them, which knows a part less.
    let mut shares = shares(&chart(&[("Safari", 4.0)], 1.0, 5.0), 300.0);
    unrecorded(&mut shares);
    assert_eq!(
        named(&shares),
        [("Safari", 4.0), ("Other apps", 1.0), (NOT_RECORDED, 5.0)]
    );

    let mut started = shares_started(starters(&[("Zed", 4.0)]), (6.0, 10.0), 300.0);
    unrecorded(&mut started);
    assert_eq!(named(&started), [("Zed", 4.0), (NOT_RECORDED, 6.0)]);
}

#[test]
fn the_apps_that_started_little_count_as_one_and_apart_from_the_unknown() {
    // Goal: the module names nobody it has no room for, and says of all it leaves unnamed whether
    // the recording has it. Method: split among six Apps in a module with room for five rows.
    let many = [
        ("a", 6.0),
        ("b", 5.0),
        ("c", 4.0),
        ("d", 3.0),
        ("e", 2.0),
        ("f", 1.0),
    ];

    let shares = shares_started(starters(&many), (23.0, 23.0), 150.0);

    assert_eq!(
        named(&shares),
        [
            ("a", 6.0),
            ("b", 5.0),
            ("c", 4.0),
            (REST, 6.0),
            (NOT_RECORDED, 2.0)
        ]
    );
}

#[test]
fn a_row_nothing_needs_names_one_more_app() {
    // Goal: a short module names as many Apps as it has room for. Method: split among four Apps in
    // a module with room for four rows, where the recording says who started everything.
    let shares = shares_started(
        starters(&[("a", 6.0), ("b", 5.0), ("c", 4.0), ("d", 3.0)]),
        (18.0, 20.0),
        120.0,
    );

    assert_eq!(
        named(&shares),
        [
            ("a", 6.0),
            ("b", 5.0),
            (REST, 7.0),
            ("Rest of the Mac", 2.0)
        ]
    );
}

#[test]
fn hundreds_of_apps_too_small_for_a_band_still_count() {
    // Goal: the bands add up to what the Mac used, since a Mac runs some five hundred services that
    // each hold a little memory. Method: split sixteen among one App and five hundred others.
    let mut many = vec![("Zed".to_owned(), 6.0)];
    many.extend((0..500).map(|index| (format!("service {index}"), 0.02)));
    let many: Vec<_> = many
        .iter()
        .map(|(name, value)| (name.as_str(), *value))
        .collect();

    let shares = shares_started(starters(&many), (16.0, 16.0), 300.0);

    assert_eq!(shares.len(), 2);
    assert_eq!(shares[1].name, REST);
    assert!((shares[1].value - 10.0).abs() < TOLERANCE);
}

#[test]
fn an_app_opens_into_what_it_started_though_that_is_one() {
    // Goal: a terminal that did nothing itself says what it started, and an App that started only
    // itself does not say its name twice. Method: split each, and one whose own work is too little
    // for a row.
    let shares = starters(&[("Terminal", 4.0), ("Zed", 2.0)]);
    let opened = |parts: &[(&str, f32)]| {
        let parts = parts.iter();
        let parts: Vec<_> = parts
            .map(|(name, part)| ((*name).to_owned(), *part))
            .collect();
        let inner = inner(&shares, (FlowBy::Starter, &parts), (300.0, 0.0));
        let named = inner.of(0).iter();
        named.map(|share| share.name.clone()).collect::<Vec<_>>()
    };

    assert_eq!(opened(&[("node", 1.0)]), ["node"]);
    assert_eq!(opened(&[("node", 0.9999), ("Terminal", 0.0001)]), ["node"]);
    assert_eq!(opened(&[("Terminal", 1.0)]), [""; 0]);
}

#[test]
fn what_an_app_started_that_was_not_told_apart_keeps_its_place() {
    // Goal: over a long range the files name only the larger Apps, and the band still holds all.
    // Method: name three quarters of what an App started.
    let shares = starters(&[("Zed", 4.0)]);
    let parts = [("rustc".to_owned(), 0.5), ("Zed".to_owned(), 0.25)];

    let inner = inner(&shares, (FlowBy::Starter, &parts), (300.0, 0.0));

    assert_eq!(
        named(inner.of(0)),
        [("rustc", 2.0), ("Zed", 1.0), ("Other apps", 1.0)]
    );
}

#[test]
fn a_share_alone_is_set_beside_the_biggest_of_the_others() {
    // Goal: an App singled out shows how much of the Mac's work it did, and what did the rest.
    // Method: set one App beside eight others, one of them too small for a band.
    let alone = shares(&[heard("rustc", 1.0)], 300.0);
    let others = [3.0, 9.0, 2.0, 8.0, 7.0, 6.0, 5.0, 0.01];
    let others = others.map(|value| (format!("app {value}"), value)).to_vec();

    let beside = beside(&alone, (others, REST), None);

    let read: Vec<(&str, f32)> = beside
        .iter()
        .map(|share| (share.name.as_str(), share.value))
        .collect();
    let named = [9.0, 8.0, 7.0, 6.0, 5.0, 3.0].map(|value| (format!("app {value}"), value));
    let (last, first) = read.split_last().unwrap();
    assert!(
        first
            .iter()
            .copied()
            .eq(named.iter().map(|(name, value)| (name.as_str(), *value)))
    );
    assert_eq!(last.0, REST);
    assert!((last.1 - 2.01).abs() < TOLERANCE);
    assert!(beside.iter().all(|share| share.color == ink::OTHER_APPS));
}

#[test]
fn a_share_that_is_all_of_it_or_one_of_several_has_none_beside_it() {
    // Goal: the module names no others where there are none to name.
    // Method: set an App beside nothing, beside the rounding two reads of the same seconds may
    // differ by, and then a split that names several beside more.
    let alone = shares(&[heard("rustc", 0.75)], 300.0);
    let several = shares(&chart(&[("node", 2.0), ("rustc", 3.0)], 1.0, 0.5), 300.0);

    let nothing = beside(&alone, (Vec::new(), REST), Some(0.75));
    let rounding = beside(&alone, (vec![("node".into(), 0.0001)], REST), Some(0.7502));
    let named = beside(&several, (vec![("git".into(), 1.0)], REST), Some(9.0));

    assert!(nothing.is_empty());
    assert!(rounding.is_empty());
    assert!(named.is_empty());
}

#[test]
fn what_no_app_accounts_for_stands_beside_the_one_singled_out() {
    // Goal: the bands add up to what the whole Mac used, so an App never looks like more of it
    // than it was.
    // Method: set an App beside another on a Mac that used twice what both did, and on one whose
    // reading the two pass, as memory macOS moved to disk lets them.
    let alone = shares(&[heard("node", 2.0)], 300.0);
    let others = || (vec![("rustc".to_owned(), 1.0)], REST);

    let large = beside(&alone, others(), Some(6.0));
    let passed = beside(&alone, others(), Some(2.5));

    let [rustc, no_app] = &large[..] else {
        panic!("{large:?}");
    };
    assert_eq!((rustc.name.as_str(), rustc.value), ("rustc", 1.0));
    assert_eq!(
        (no_app.name.as_str(), no_app.value),
        ("Rest of the Mac", 3.0)
    );
    assert_eq!(no_app.color, ink::REST_OF_MAC);
    assert_eq!(passed.len(), 1);
}
