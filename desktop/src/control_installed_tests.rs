use std::path::{Path, PathBuf};

use super::{report_files, run};
use crate::agent::bundle::Bundle;
use crate::agent::{Agent, Label, Observed};

/// The plist of an agent registered on `files`, if any, written where the test `label` names.
fn plist(label: &str, files: Option<&str>) -> PathBuf {
    let bundle = Bundle {
        label: Label::parse("dev.example.app").unwrap(),
        release: false,
        executable: "/Example.app/Contents/MacOS/example".into(),
        environment: Vec::new(),
    };
    let observed = files.map(|files| Observed {
        files: files.into(),
        control: Some("/scratch/s".into()),
    });
    let agent = Agent::new(&bundle, observed.as_ref(), Path::new("/logs")).unwrap();
    let path = scratch::directory().join(format!("{label}.plist"));
    std::fs::write(&path, agent.plist()).unwrap();
    path
}

#[test]
fn the_files_an_agent_records_into_are_read_from_its_plist() {
    // Goal: the age of the newest second is that of the recording the agent writes, whichever
    // files its registration named.
    // Method: write the plists of an agent on files whose path XML escapes and of one on its
    // user's own, and read both and a path that holds no plist.
    let named = plist("installed-named", Some("/scratch/a & b"));
    let own = plist("installed-own", None);
    let missing = scratch::directory().join("installed-missing.plist");

    assert_eq!(report_files(&named), Ok(Some("/scratch/a & b".into())));
    assert_eq!(report_files(&own), Ok(None));
    assert_eq!(report_files(&missing), Ok(None));
}

#[test]
fn a_file_that_is_no_agent_s_plist_is_refused() {
    // Goal: a damaged plist is reported rather than read as an agent on its user's own files.
    // Method: read text that is no plist.
    let path = scratch::directory().join("installed-damaged.plist");
    std::fs::write(&path, "no plist").unwrap();

    let refusal = report_files(&path).unwrap_err();

    assert_eq!(refusal, format!("{} is no agent's plist", path.display()));
}

#[test]
fn an_identity_no_bundle_has_is_refused() {
    // Goal: a slip in the identity never reads as an app that does not run.
    // Method: ask about one.
    assert_eq!(
        run("releases"),
        Err("--installed takes release or build, not \"releases\"".into())
    );
}
