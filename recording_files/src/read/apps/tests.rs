use super::{Owners, owners_asked};
use crate::ReadError;
use crate::apps::KeyKind;

#[test]
fn the_ungrouped_app_s_one_process_group_takes_the_ungrouped_key() {
    // Goal: a read asks the ungrouped App's one process group under the ungrouped key, which names
    // no executable. Method: ask for the process groups of the ungrouped App of a file whose group
    // table gives it one, as every file the recording writes does.
    let ungrouped = (KeyKind::Ungrouped, Vec::new());

    let asked = owners_asked(
        vec![ungrouped.clone()],
        Owners::GroupsOf(&ungrouped),
        |_| Ok(vec![(0, Vec::new())]),
    );

    assert_eq!(asked.map(|asked| asked.keys), Ok(vec![ungrouped]));
}

#[test]
fn a_file_that_gives_the_ungrouped_app_two_process_groups_is_refused() {
    // Goal: a read refuses a file that gives the ungrouped App more than its one process group,
    // which only a hand or a fault writes, since each group would take the one ungrouped key and
    // a chart would draw one of them and count the others in its Other line. Method: ask for the
    // process groups of the ungrouped App of a file whose group table gives it two.
    let ungrouped = (KeyKind::Ungrouped, Vec::new());

    let asked = owners_asked(
        vec![ungrouped.clone()],
        Owners::GroupsOf(&ungrouped),
        |_| Ok(vec![(0, Vec::new()), (0, b"helper".to_vec())]),
    );

    assert_eq!(asked.err(), Some(ReadError::Refused));
}
