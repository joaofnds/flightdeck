use std::path::PathBuf;

#[test]
fn the_account_s_home_is_the_one_the_user_logs_in_to() {
    // Goal: the user's folders are found where macOS and launchd read them.
    // Method: compare the account's home with the HOME this test runs under, which is the
    // account's own.
    let home = super::home().unwrap();

    assert_eq!(home, PathBuf::from(std::env::var_os("HOME").unwrap()));
}
