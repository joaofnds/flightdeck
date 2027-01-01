use super::{Listed, listed_of};

/// What `lsappinfo list` wrote on macOS 27.3 of an app whose opened process loaded a launchd job
/// and exited, of the job's process, and of another app between them.
const LISTING: &str = concat!(
    r#"110) "Example" ASN:0x0-0x23c84c61: 
    bundleID="dev.example.app"
    bundle path="/Applications/Example.app"
    executable path="/Applications/Example.app/Contents/MacOS/example"
    pid = 27928 token=[sess=100020 pid=27928 uid:501,501,501 g:20,20 pV:125951718] "#,
    r#"!cgsConnection !signalled type="Foreground" flavor=[ NULL ]  Version=[ NULL ]  "#,
    r#"fileType="APPL" Arch=!!none (exited-with-subordinates) 
    coalition: 3945
    loadedJobs:"dev.example.app" 
    launch time =  2027/01/01 23:17:49 ( 9 minutes, 41.1179 seconds ago )
111) "Other" ASN:0x0-0x23c85c60: 
    bundleID="dev.example.other"
    bundle path="/Applications/Other.app"
    pid = 27990 token=[sess=100020 pid=27990 uid:501,501,501 g:20,20 pV:125951800] "#,
    r#"type="UIElement" flavor=3 Version="1" fileType="APPL" Arch=ARM64 
112) "Example" ASN:0x0-0x23c85c62: (in front) 
    bundleID="dev.example.app"
    bundle path="/Applications/Example.app"
    pid = 27997 token=[sess=100020 pid=27997 uid:501,501,501 g:20,20 pV:125951813] "#,
    r#"type="Foreground" flavor=2 Version=[ NULL ]  fileType="APPL" creator="????" Arch=ARM64 
    coalition: 3947  { 27997 27998 }
    checkin time = 2027/01/01 23:17:49 ( 9 minutes, 40.9298 seconds ago )
"#,
);

#[test]
fn each_entry_of_the_identifier_is_listed_with_whether_it_is_ready_and_whether_it_exited() {
    // Goal: the entry macOS keeps of an app that exited, which no list of running apps holds,
    // is told apart from the app that runs, so a check can refuse it.
    // Method: read a listing that holds both beside another app.
    let listed = listed_of(LISTING, "dev.example.app");

    let exited = Listed {
        pid: 27928,
        ready: false,
        exited: true,
    };
    let running = Listed {
        pid: 27997,
        ready: true,
        exited: false,
    };
    assert_eq!(listed, Ok(vec![exited, running]));
}

#[test]
fn an_identifier_no_entry_has_lists_nothing() {
    // Goal: an app that does not run reads as no entry, never as an error.
    // Method: read the listing for an identifier it does not hold.
    assert_eq!(listed_of(LISTING, "dev.example.absent"), Ok(Vec::new()));
}

#[test]
fn an_entry_whose_process_cannot_be_read_is_refused() {
    // Goal: a listing macOS writes another way is reported, never read as an app with no entry.
    // Method: read an entry whose process line names no number.
    let listing =
        "1) \"Example\" ASN:0x0-0x1: \n    bundleID=\"dev.example.app\"\n    pid = none \n";

    let refusal = listed_of(listing, "dev.example.app").unwrap_err();

    assert_eq!(refusal, "lsappinfo names no process in \"pid = none\"");
}
