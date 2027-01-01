use super::run;

#[test]
fn an_identity_no_bundle_has_is_refused() {
    // Goal: a slip in the identity never reads as an app that does not run.
    // Method: ask about one.
    assert_eq!(
        run("releases"),
        Err("--installed takes release or build, not \"releases\"".into())
    );
}
