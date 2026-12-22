use super::{Creation, ProgramRead, Unavailable, derive_app_attribution};

const FIRST_IMAGE: Creation = Creation {
    unique_id: 7,
    pid_version: 1,
};
const SECOND_IMAGE: Creation = Creation {
    unique_id: 7,
    pid_version: 2,
};

fn read(creation: Creation, program: Option<u32>) -> ProgramRead {
    ProgramRead {
        creation: Some(creation),
        program,
    }
}

#[test]
fn gives_an_app_what_a_process_spent_in_one_program() {
    // Goal: an App takes the usage of a process that ran one program over both ticks. Method:
    // read the same creation and program at each.
    let previous = read(FIRST_IMAGE, Some(3));

    let reason = derive_app_attribution(Some(&previous), &read(FIRST_IMAGE, Some(3)));

    assert_eq!(reason, None);
}

#[test]
fn gives_an_app_what_a_process_spent_before_its_first_tick() {
    // Goal: an App takes the usage of a process no earlier tick read. Method: give no read before
    // the selected one.
    let reason = derive_app_attribution(None, &read(FIRST_IMAGE, Some(3)));

    assert_eq!(reason, None);
}

#[test]
fn withholds_what_a_process_spent_across_two_programs() {
    // Goal: no App takes usage that two programs share. Method: change the creation's pid version
    // and the program between the ticks, as an exec does.
    let previous = read(FIRST_IMAGE, Some(3));

    let reason = derive_app_attribution(Some(&previous), &read(SECOND_IMAGE, Some(4)));

    assert_eq!(reason, Some(Unavailable::Exec));
}

#[test]
fn withholds_what_a_process_spent_across_an_exec_of_the_same_program() {
    // Goal: an exec counts even where the program's entry stays, since only the pid version tells
    // it. Method: change the pid version alone.
    let previous = read(FIRST_IMAGE, Some(3));

    let reason = derive_app_attribution(Some(&previous), &read(SECOND_IMAGE, Some(3)));

    assert_eq!(reason, Some(Unavailable::Exec));
}

#[test]
fn withholds_what_a_process_spent_where_its_program_changed_in_one_creation() {
    // Goal: a changed program counts even where the creation stays. Method: change the program
    // alone.
    let previous = read(FIRST_IMAGE, Some(3));

    let reason = derive_app_attribution(Some(&previous), &read(FIRST_IMAGE, Some(4)));

    assert_eq!(reason, Some(Unavailable::Exec));
}

#[test]
fn withholds_what_a_process_spent_since_a_tick_that_did_not_read_its_program() {
    // Goal: a program unknown at the tick before is never taken for the one read now. Method: read
    // no program at the tick before.
    let previous = read(FIRST_IMAGE, None);

    let reason = derive_app_attribution(Some(&previous), &read(FIRST_IMAGE, Some(3)));

    assert_eq!(reason, Some(Unavailable::Exec));
}

#[test]
fn withholds_what_a_process_spent_where_its_program_was_not_read() {
    // Goal: a process whose program was not read names no App, whatever the tick before read.
    // Method: read no program at the selected tick, with and without a read before it.
    let previous = read(FIRST_IMAGE, Some(3));
    let selected = read(FIRST_IMAGE, None);

    assert_eq!(
        derive_app_attribution(Some(&previous), &selected),
        Some(Unavailable::Program)
    );
    assert_eq!(
        derive_app_attribution(None, &selected),
        Some(Unavailable::Program)
    );
}
