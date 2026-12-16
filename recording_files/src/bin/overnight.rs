//! Write a private replay with an incident six hours before the newest sample.
use std::io;

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).take(5).collect();
    let [directory, path, second, value] = arguments.as_slice() else {
        return Err(usage());
    };
    if directory != "--directory" || second != "--second" {
        return Err(usage());
    }
    let incident = value
        .to_str()
        .and_then(|text| text.parse().ok())
        .ok_or_else(usage)?;
    recording_files::overnight::write(std::path::Path::new(path), incident)
}

fn usage() -> io::Error {
    io::Error::other("usage: overnight --directory NEW/files --second UNIX_SECOND")
}
