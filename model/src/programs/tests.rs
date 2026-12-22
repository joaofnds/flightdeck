use super::AppKey;

#[test]
fn names_a_bundle_s_app_by_its_bundle_s_file_name() {
    // Goal: a bundle's App shows as the name of its bundle, not the path the key holds. Method:
    // name the App of a bundle in /Applications.
    let key = AppKey::Bundle(b"/Applications/Brave Browser.app");
    assert_eq!(key.name(), b"Brave Browser.app");
}

#[test]
fn names_an_executable_s_app_by_its_executable_s_name() {
    // Goal: an App of processes outside any bundle shows as the executable's name that groups
    // them. Method: name the App of git.
    assert_eq!(AppKey::Executable(b"git").name(), b"git");
}
