//! Questions that keep only the owners a chart draws apart. The same question without them says
//! what they must read, and what everyone else adds up to.
use std::ops::Range;
use std::path::Path;

use super::super::apps::{OwnerLine, OwnerPoints, row_owners_bytes};
use super::super::{Evidence, Points};
use super::answer::{Key, asking, read};
use super::recording::sealed;
use super::{ACROSS_MIDNIGHT, By, CUT, Question, faults, from_rows, saved_measures, steady};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;

level_cases! {
    owners_kept_apart_read_the_same_seconds: apart_match at Second over ACROSS_MIDNIGHT;
    owners_kept_apart_read_the_same_ten_seconds: apart_match at TenSeconds over ACROSS_MIDNIGHT;
    owners_kept_apart_read_the_same_minutes: apart_match at Minute over ACROSS_MIDNIGHT;
    owners_kept_apart_read_the_same_hours: apart_match at Hour over ACROSS_MIDNIGHT;
    owners_kept_apart_read_the_same_seconds_of_a_cut_range: apart_match at Second over CUT;
}

/// Goal: a chart that keeps the owners it draws alone draws what it would draw of every owner, with
/// the others' line the same.
/// Method: ask for the page faults by App, program and process, once of every owner and once with
/// two of them kept apart, one of which never ran, and compare every point. The answer that keeps
/// fewer owners has to be the smaller.
fn apart_match(path: &Path, level: Level, seconds: Range<u64>) {
    for by in [By::App, By::Executable, By::Process] {
        let every = from_rows(by);
        let whole = read(path, seconds.clone(), level, asking(&every));
        let ranked = whole.ranked(&every, faults()).unwrap();
        let first = &ranked.ranked()[0];
        let drawn = [
            (first.kind, first.key.clone()),
            (KeyKind::Executable, b"never-ran".to_vec()),
        ];
        let apart = every.clone().apart(&drawn);

        let points = read(path, seconds.clone(), level, asking(&apart));

        assert_eq!(
            series(&points, &apart, &drawn),
            series(&whole, &every, &drawn),
            "{by:?}"
        );
        assert!(row_owners_bytes(&points.owners) < row_owners_bytes(&whole.owners));
    }
}

#[test]
fn everyone_reads_the_same_whoever_a_chart_draws() {
    // Goal: the whole a chart of owners ends at never moves as owners come and go from it.
    // Method: draw one App, whose readings leave the others', and then none, where the others are
    // everyone.
    let scratch = Scratch::new("rows-everyone");
    let (path, _process) = sealed(&scratch);
    let every = from_rows(By::App);
    let points = read(&path, ACROSS_MIDNIGHT, Level::Minute, asking(&every));
    let line = |drawn: &[Key], line| -> Vec<(Option<f64>, Evidence)> {
        let owners = points.owner_points(&every, faults(), drawn).unwrap();
        let read = |index| (owners.value(index, line), owners.evidence(index, line));
        (0..owners.count()).map(read).collect()
    };

    let everyone = line(&[steady()], OwnerLine::Everyone);

    assert_eq!(everyone, line(&[], OwnerLine::Everyone));
    assert_eq!(everyone, line(&[], OwnerLine::Other));
    assert_ne!(everyone, line(&[steady()], OwnerLine::Other));
}

#[test]
fn a_question_that_keeps_owners_apart_is_not_the_pages_ranking() {
    // Goal: a page that ranks its Apps, or an App's programs, beside a chart that keeps a few
    // owners apart takes its ranking from the question that keeps them all.
    // Method: ask the narrow questions first, and read which measures the page ranks under.
    let apart = |by| Question::new(by, &[faults()]).apart(&[]);
    let app = (KeyKind::Bundle, b"app".to_vec());

    let points = Points::new(&[])
        .asking(apart(By::App))
        .asking(apart(By::Executable))
        .asking(Question::new(By::App, &saved_measures()))
        .with_groups(app.clone(), &[0]);

    assert_eq!(points.app_measures(), saved_measures());
    assert_eq!(points.grouped_app(), Some(&app));
    assert_eq!(points.group_measures(), [0]);
}

/// Each point's second, then what each of `drawn`, the others and everyone read in it.
type Series = Vec<(u64, Vec<(Option<f64>, Evidence)>)>;

fn series(points: &Points, question: &Question, drawn: &[Key]) -> Series {
    let owners: OwnerPoints = points.owner_points(question, faults(), drawn).unwrap();
    let lines: Vec<OwnerLine> = (0..drawn.len())
        .map(OwnerLine::Drawn)
        .chain([OwnerLine::Other, OwnerLine::Everyone])
        .collect();
    assert!(owners.count() > 0);
    (0..owners.count())
        .map(|index| {
            let read = |&line| (owners.value(index, line), owners.evidence(index, line));
            (owners.wall_second(index), lines.iter().map(read).collect())
        })
        .collect()
}
