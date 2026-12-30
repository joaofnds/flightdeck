//! Fail twice before running the real history helper in the desktop startup test.
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

fn main() -> io::Result<ExitCode> {
    let path = std::env::current_exe()?;
    let home = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut helper = Command::new(home.join("real"));
    helper.args(std::env::args_os().skip(1));
    if std::env::args_os().nth(3).as_deref() != Some("--process-history-worker".as_ref()) {
        return Err(helper.exec());
    }

    if !home.join("started").try_exists()? {
        std::fs::write(home.join("started"), [])?;
        return Ok(ExitCode::FAILURE);
    }
    if !home.join("ready").try_exists()? {
        std::fs::write(home.join("ready"), [])?;
        io::stdout().write_all(b"R")?;
        io::stdout().flush()?;
        return Ok(ExitCode::FAILURE);
    }

    std::fs::write(home.join("resumed"), [])?;
    if !helper.status()?.success() {
        return Ok(ExitCode::FAILURE);
    }
    std::fs::write(home.join("finished"), [])?;
    Ok(ExitCode::SUCCESS)
}
