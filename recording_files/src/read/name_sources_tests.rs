use super::{NameSources, PackedName, SOURCES_SOUGHT_MAX};
use crate::read::ReadingName;

const NAME: ReadingName = ReadingName {
    wall_second: 1_800_000_000,
    run: [1; 16],
    part: 2,
    tick: 40,
};

/// Each of `names` as it reads back once all of them were packed together.
fn read_back(names: &[ReadingName]) -> Vec<Option<ReadingName>> {
    let mut sources = NameSources::default();
    let packed: Vec<_> = names.iter().map(|name| sources.pack(name)).collect();
    packed
        .into_iter()
        .map(|name| sources.name_of(name))
        .collect()
}

#[test]
fn each_reading_keeps_its_own_name() {
    // Goal: a hold finds the second of a peak however many runs the range holds, and whichever
    // order their files came in. Method: pack the readings of more runs than a name is looked for
    // in, each run's twice and the later first, and read every name back.
    let runs = u8::try_from(SOURCES_SOUGHT_MAX).unwrap() + 3;
    let names: Vec<_> = [(NAME.wall_second + 9, 49), (NAME.wall_second, 40)]
        .into_iter()
        .flat_map(|(wall_second, tick)| {
            (0..runs).map(move |run| ReadingName {
                wall_second,
                run: [run; 16],
                part: u32::from(run) * 3,
                tick,
            })
        })
        .collect();

    let read = read_back(&names);

    assert_eq!(read, names.into_iter().map(Some).collect::<Vec<_>>());
}

#[test]
fn readings_too_far_apart_to_count_from_one_another_keep_their_names() {
    // Goal: no second or tick a file can hold changes a name. Method: pack the first and the last
    // reading a file of one run can name beside one of today.
    let at = |wall_second, tick| ReadingName {
        wall_second,
        tick,
        ..NAME
    };
    let names = [
        at(0, u64::MAX),
        NAME,
        at(u64::MAX, 0),
        at(u64::MAX, u64::MAX),
        at(0, 0),
    ];

    let read = read_back(&names);

    assert_eq!(read, names.map(Some));
}

#[test]
fn the_readings_of_one_run_count_from_one_place() {
    // Goal: the names of a chart of a day take little beside their 16 bytes. Method: pack the names
    // of a day of one run, whose every minute is another part, from its last second to its first.
    let mut sources = NameSources::default();
    let one = {
        let mut sources = NameSources::default();
        sources.pack(&NAME);
        sources.kept_bytes()
    };

    for second in (0..86_400).rev() {
        sources.pack(&ReadingName {
            wall_second: NAME.wall_second + second,
            tick: NAME.tick + second,
            part: u32::try_from(second / 60).unwrap(),
            ..NAME
        });
    }

    assert_eq!(sources.kept_bytes(), one);
}

#[test]
fn no_reading_has_no_name() {
    // Goal: a span nobody read names no reading. Method: read back the name of none.
    assert_eq!(NameSources::default().name_of(PackedName::NONE), None);
}
