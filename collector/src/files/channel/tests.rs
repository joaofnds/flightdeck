use std::path::Path;

use super::{SOCKET_PATH_BYTES_MAX, channel_paths, channel_paths_in};

const DIRECTORY: &str = "/var/folders/x2/qm129cv96810yzz2x358lhd40000gn/T";

#[test]
fn the_channel_lies_in_the_directory_with_its_lock_beside_it() {
    // Goal: the app and the process meet at the one socket and lock of a recording.
    // Method: name the channel of a recording in a directory.
    let paths = channel_paths_in(Path::new(DIRECTORY), Path::new("/scratch/a")).unwrap();

    assert_eq!(paths.socket.parent(), Some(Path::new(DIRECTORY)));
    assert_eq!(paths.lock.parent(), Some(Path::new(DIRECTORY)));
    assert_ne!(paths.socket, paths.lock);
}

#[test]
fn two_recordings_have_two_channels() {
    // Goal: the process of one recording never answers for another.
    // Method: name the channels of two recordings whose paths differ in one character.
    let first = channel_paths_in(Path::new(DIRECTORY), Path::new("/scratch/a")).unwrap();
    let second = channel_paths_in(Path::new(DIRECTORY), Path::new("/scratch/b")).unwrap();

    assert_ne!(first.socket, second.socket);
    assert_ne!(first.lock, second.lock);
}

#[test]
fn a_relative_recording_path_names_the_channel_of_its_absolute_path() {
    // Goal: a process started on a relative path meets the app that names the absolute one.
    // Method: name the channel of a relative path and of the same path made absolute.
    let relative = channel_paths(Path::new("scratch/recording")).unwrap();
    let absolute =
        channel_paths(&std::env::current_dir().unwrap().join("scratch/recording")).unwrap();

    assert_eq!(relative, absolute);
}

#[test]
fn a_directory_too_long_for_a_socket_is_refused() {
    // Goal: a channel is never named by a path the kernel would cut short.
    // Method: name a channel in a directory whose path leaves no room for the socket's name.
    let directory = format!("/{}", "d".repeat(SOCKET_PATH_BYTES_MAX));

    let refused = channel_paths_in(Path::new(&directory), Path::new("/scratch/a"));

    assert_eq!(
        refused.map_err(|error| error.kind()),
        Err(std::io::ErrorKind::InvalidInput)
    );
}
