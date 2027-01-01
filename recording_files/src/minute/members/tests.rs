use super::{
    GroupMembers, MemberRows, MembersRoom, Observed, members_codes, sums_codes, sums_layout,
    sums_read,
};
use crate::Refusal;
use crate::bounds::{MINUTE_SUM_MAX, SECOND_MEMBERS_MAX};
use crate::minute::status::RowStatus;
use crate::minute::values::ValuesWriter;
use crate::second::{
    Absence, Attribution, COALITION_CPU_NS, COALITION_READINGS, PROCESS_READINGS, USER_NS, Usage,
};
use crate::summary::{AppSecond, MEASURES};
use crate::test_files::{codes_pushed, codes_read};
use crate::varint::zigzag;

/// The CPU time and the resident memory, as indexes into `MEASURES`.
const CPU: usize = 0;
const RESIDENT: usize = 1;

fn process_status(readings: &[(usize, Absence)], attribution: Attribution) -> RowStatus {
    let mut usage = Usage::<PROCESS_READINGS>::read([0; PROCESS_READINGS]);
    for &(reading, absence) in readings {
        usage.withhold(reading, absence);
    }
    RowStatus::of(&usage, attribution).unwrap()
}

fn observed(known_sum: i64, known: u32, [missing, refused, dropped]: [u32; 3]) -> Observed {
    Observed {
        second: AppSecond {
            known_sum,
            known,
            unknown: missing + refused + dropped,
        },
        refused,
        dropped,
    }
}

const SECONDS: usize = 3;

/// The members of two groups over three seconds. The first group is a process there throughout,
/// one there for the first two seconds whose user time macOS refused in the second of them, and a
/// coalition there in the last whose CPU time overflowed. The other is a process there in the first
/// second alone, across an exec, whose App takes none of its changes.
fn members_written() -> Vec<u64> {
    let whole = RowStatus::default();
    let refused = process_status(&[(USER_NS, Absence::Refused)], Attribution::App);
    let across_exec = process_status(&[], Attribution::WithheldAcrossExec);
    let mut usage = Usage::<COALITION_READINGS>::read([0; COALITION_READINGS]);
    usage.withhold(COALITION_CPU_NS, Absence::Overflow);
    let rows = [
        MemberRows {
            presence: &[0b111, 0b011, 0b001],
            statuses: &[whole, whole, whole, whole, refused, across_exec],
            coalition: false,
        },
        MemberRows {
            presence: &[0b100],
            statuses: &[RowStatus::of_coalition(&usage).unwrap()],
            coalition: true,
        },
    ];
    // Each member's group, its bitmap's place and where its rows start.
    let mut room = MembersRoom {
        processes: vec![(0, 0, 0), (0, 1, 3), (1, 2, 5)],
        coalitions: vec![(0, 0, 0)],
        odd: Vec::new(),
    };
    codes_pushed(|push| members_codes(2, rows, SECONDS, &mut room, push)).unwrap()
}

/// The codes of the sums `sums` of measure `measure`, a list for each group.
fn sums_written(measure: usize, sums: [[i64; SECONDS]; 2]) -> Vec<u64> {
    codes_pushed(|push| {
        let mut writer = ValuesWriter::new(sums_layout(measure), push)?;
        for sums in sums {
            sums_codes(measure, &sums, &mut writer, push)?;
        }
        Ok(())
    })
    .unwrap()
}

/// What each group read in each second under measure `measure`, from the codes of the members and
/// of the sums.
fn read(
    members: &[u64],
    measure: usize,
    sums: &[u64],
) -> Result<Vec<(usize, usize, Observed)>, Refusal> {
    let mut held = GroupMembers::default();
    codes_read(members, |codes| held.read(codes, 2, SECONDS))?;
    let mut seconds = Vec::new();
    codes_read(sums, |codes| {
        sums_read(
            codes,
            &held,
            (measure, 0..2),
            |_| true,
            |group, second, one| {
                seconds.push((group, second, *one));
                Ok(())
            },
        )
    })?;
    Ok(seconds)
}

const CPU_SUMS: [[i64; SECONDS]; 2] = [[30_000_000, 20_000_000, 10_000_000], [0; SECONDS]];

#[test]
fn a_second_says_what_was_read_and_what_was_not_and_why() {
    // Goal: a chart says a second is partial, and why, where a member's change was not read.
    // Method: read the CPU time of both groups.
    let read = read(&members_written(), CPU, &sums_written(CPU, CPU_SUMS));

    assert_eq!(
        read,
        Ok(vec![
            (0, 0, observed(30_000_000, 2, [0; 3])),
            (0, 1, observed(20_000_000, 1, [0, 1, 0])),
            (0, 2, observed(10_000_000, 1, [0, 0, 1])),
            (1, 0, observed(0, 0, [1, 0, 0])),
        ])
    );
}

#[test]
fn a_coalition_is_no_member_under_a_measure_macos_does_not_total() {
    // Goal: a coalition's row neither counts for its App's memory nor makes it partial, since
    // macOS totals none for one, and a process whose CPU time was refused still counts for it.
    // Method: read the resident memory of both groups.
    let sums = [[300 << 20, 200 << 20, 100 << 20], [7 << 20, 0, 0]];

    let read = read(&members_written(), RESIDENT, &sums_written(RESIDENT, sums));

    assert_eq!(
        read,
        Ok(vec![
            (0, 0, observed(300 << 20, 2, [0; 3])),
            (0, 1, observed(200 << 20, 2, [0; 3])),
            (0, 2, observed(100 << 20, 1, [0; 3])),
            (1, 0, observed(7 << 20, 1, [0; 3])),
        ])
    );
}

#[test]
fn a_group_nobody_asks_for_moves_none_of_the_others() {
    // Goal: a build that takes only some groups of a column reads theirs, whatever those it steps
    // past hold.
    // Method: read the CPU time of the second group alone and compare it with a read of both.
    let (members, sums) = (members_written(), sums_written(CPU, CPU_SUMS));
    let mut held = GroupMembers::default();
    codes_read(&members, |codes| held.read(codes, 2, SECONDS)).unwrap();
    let mut seconds = Vec::new();

    codes_read(&sums, |codes| {
        let second_alone = |group| group == 1;
        sums_read(
            codes,
            &held,
            (CPU, 0..2),
            second_alone,
            |group, second, one| {
                seconds.push((group, second, *one));
                Ok(())
            },
        )
    })
    .unwrap();

    let mut both = read(&members, CPU, &sums).unwrap();
    both.retain(|&(group, ..)| group == 1);
    assert_eq!(seconds, both);
}

/// What a member withholds whose CPU time macOS refused, and one whose CPU time overflowed: that
/// and the time on the slower cores, the last of the measures.
const CPU_REFUSED: u64 = 2 | 2 << 22;
const CPU_DROPPED: u64 = 3 | 3 << 22;

macro_rules! refused_members_cases {
    ($($name:ident: $edit:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a damaged column gives a group no member it did not have.
            // Method: change the codes of the members and read the CPU time of both groups.
            let mut codes = members_written();
            // How many processes, how many coalitions, and how many ways members are odd in,
            // each a second, what it withholds and how many more do the same.
            assert_eq!(codes[..3], [zigzag(2), zigzag(0), zigzag(-1)]);
            assert_eq!(codes[3..6], [zigzag(0), zigzag(0), zigzag(1)]);
            assert_eq!(codes[6..10], [2, zigzag(1), CPU_REFUSED, 0]);
            assert_eq!(codes[10..13], [zigzag(1), CPU_DROPPED, 0]);
            let edit: fn(&mut Vec<u64>) = $edit;

            edit(&mut codes);

            assert_eq!(read(&codes, CPU, &sums_written(CPU, CPU_SUMS)), Err(Refusal));
        }
    )*};
}

/// A withheld state of the measure past the last one, at two bits a measure.
const PAST_MEASURES: u64 = 1 << (2 * MEASURES.len());

fn past_a_second() -> u64 {
    zigzag(i64::try_from(SECOND_MEMBERS_MAX + 1).unwrap())
}

refused_members_cases! {
    refuses_more_members_than_a_second_holds: |codes| codes[0] = past_a_second();
    refuses_fewer_members_than_none: |codes| codes[0] = zigzag(-1);
    refuses_more_odd_members_than_a_file_holds_rows: |codes| codes[6] = u64::MAX;
    refuses_an_odd_member_past_the_file: |codes| codes[7] = zigzag(3);
    refuses_an_odd_member_that_withholds_nothing: |codes| codes[8] = 0;
    refuses_an_odd_member_that_withholds_a_measure_there_is_not: |codes| codes[8] = PAST_MEASURES;
    refuses_more_alike_than_a_u32: |codes| codes[9] = u64::from(u32::MAX);
    refuses_more_odd_members_than_the_group_has: |codes| codes[9] = 2;
    refuses_odd_members_out_of_order: |codes| (codes[10], codes[11]) = (0, 1);
    refuses_one_way_twice: |codes| (codes[10], codes[11]) = (0, CPU_REFUSED);
    refuses_members_that_end_early: |codes| assert!(codes.pop().is_some());
    refuses_members_of_another_group: |codes| codes.push(0);
}

#[test]
fn a_sum_of_as_much_as_a_minute_holds_reads() {
    // Goal: the bound on a sum refuses only what no seal writes.
    // Method: read a second that sums to the bound.
    let most = i64::try_from(MINUTE_SUM_MAX).unwrap();
    let sums = [[most, 0, 0], [0; SECONDS]];

    let read = read(&members_written(), RESIDENT, &sums_written(RESIDENT, sums)).unwrap();

    assert_eq!(read[0].2.second.known_sum, most);
}

#[test]
fn a_sum_past_what_a_minute_holds_is_refused() {
    // Goal: an hour adds a minute's sums without passing its own type.
    // Method: read a second that sums to one past the bound, which no seal writes.
    let past = i64::try_from(MINUTE_SUM_MAX + 1).unwrap();
    let mut sums = sums_written(RESIDENT, [[0; SECONDS]; 2]);
    sums[2] = zigzag(past);

    assert_eq!(read(&members_written(), RESIDENT, &sums), Err(Refusal));
}

#[test]
fn a_sum_nobody_read_is_refused() {
    // Goal: a chart draws no value in a second none of the group's members was read in.
    // Method: give the group whose only member is across an exec a CPU time.
    let sums = [CPU_SUMS[0], [10_000_000, 0, 0]];

    let read = read(&members_written(), CPU, &sums_written(CPU, sums));

    assert_eq!(read, Err(Refusal));
}
