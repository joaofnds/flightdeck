//! Sends commands to Flightdeck's pages and prints each JSON reply. A running app answers on its
//! control socket: start it with `flightdeck --control SOCKET` from a build with the
//! `automation` feature, then run `flightdeck-control --socket SOCKET --command state`. A saved
//! recording answers with no app running: `flightdeck-control --recording PATH --command page`
//! starts the `flightdeck` beside it for the run, which opens no window and ends with the run.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitCode, Stdio};

/// The commands one run may send, which bounds its work.
const COMMANDS_MAX: usize = 64;
/// The longest reply read, enough for a page's rows.
const REPLY_LIMIT: u64 = 4 << 20;

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("flightdeck-control: {error}");
            ExitCode::from(2)
        }
    }
}

/// Sends every command in order and reports whether the pages accepted all of them.
fn run() -> Result<bool, String> {
    let (source, commands) = arguments()?;
    match source {
        Source::Socket(socket) => run_socket(&socket, &commands),
        Source::Recording(recording) => run_recording(&recording, &commands),
    }
}

/// Whose pages answer a run.
enum Source {
    /// A running app's, on the control socket at this path.
    Socket(String),
    /// Those of the saved recording at this path, with no app running.
    Recording(String),
}

fn run_socket(socket: &str, commands: &[String]) -> Result<bool, String> {
    let stream = UnixStream::connect(socket).map_err(|error| format!("{socket}: {error}"))?;
    let writer = stream.try_clone().map_err(|error| error.to_string())?;

    run_ask(
        commands,
        writer,
        BufReader::new(stream),
        "the app closed the socket",
    )
}

/// Starts the `flightdeck` beside this binary on `recording`, which answers from the
/// recording's pages with no window, asks it the commands and waits for it to end.
fn run_recording(recording: &str, commands: &[String]) -> Result<bool, String> {
    let flightdeck = std::env::current_exe()
        .map_err(|error| error.to_string())?
        .with_file_name("flightdeck");
    let mut pages = Command::new(&flightdeck)
        .args(["--read", recording])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{}: {error}", flightdeck.display()))?;
    let writer = pages.stdin.take().ok_or("flightdeck takes no commands")?;
    let reader = pages.stdout.take().ok_or("flightdeck gives no replies")?;

    // The asking drops both pipes as it returns, which ends a `flightdeck` that still runs.
    let accepted = run_ask(commands, writer, BufReader::new(reader), "flightdeck ended");
    let status = pages.wait().map_err(|error| error.to_string())?;
    let accepted = accepted?;
    if !status.success() {
        return Err(format!("flightdeck ended with {status}"));
    }

    Ok(accepted)
}

/// Asks the pages behind `writer` and `reader` each command in order, prints each reply, and
/// reports whether they accepted every command. `ended` says how those pages go away, for the
/// error of a command they left unanswered.
fn run_ask(
    commands: &[String],
    mut writer: impl Write,
    mut reader: impl BufRead,
    ended: &str,
) -> Result<bool, String> {
    let mut accepted = true;
    for command in commands {
        let unanswered = || format!("{ended} before answering {command:?}");
        match writeln!(writer, "{command}") {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::BrokenPipe => return Err(unanswered()),
            Err(error) => return Err(error.to_string()),
        }
        let mut reply = String::new();
        let read = (&mut reader)
            .take(REPLY_LIMIT)
            .read_line(&mut reply)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Err(unanswered());
        }
        if !reply.ends_with('\n') {
            return Err(format!("the reply to {command:?} was cut short"));
        }
        print!("{reply}");
        if !reply.starts_with("{\"ok\":true") {
            accepted = false;
        }
    }

    Ok(accepted)
}

fn arguments() -> Result<(Source, Vec<String>), String> {
    let mut socket = None;
    let mut recording = None;
    let mut commands = Vec::new();
    let mut arguments = std::env::args().skip(1).take(2 * COMMANDS_MAX + 4);
    while let Some(flag) = arguments.next() {
        let value = arguments
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--socket" => socket = Some(value),
            "--recording" => recording = Some(value),
            "--command" => commands.push(value),
            _ => {
                return Err(format!(
                    "unknown flag {flag}; use --socket PATH or --recording PATH, then \
                     --command LINE"
                ));
            }
        }
    }
    let source = match (socket, recording) {
        (Some(socket), None) => Source::Socket(socket),
        (None, Some(recording)) => Source::Recording(recording),
        _ => return Err("give either --socket PATH or --recording PATH".into()),
    };
    if commands.is_empty() {
        return Err("give at least one --command".into());
    }
    if commands.len() > COMMANDS_MAX {
        return Err(format!("at most {COMMANDS_MAX} commands per run"));
    }

    Ok((source, commands))
}

#[cfg(test)]
mod tests {
    use std::io::{self, ErrorKind, Write};

    use super::{REPLY_LIMIT, run_ask};

    /// Pages that went away, so nothing more can be written to them.
    struct Gone;

    impl Write for Gone {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn commands(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|&line| line.to_owned()).collect()
    }

    #[test]
    fn run_ask_sends_each_command_and_reports_a_refusal() {
        // Goal: a check learns from one run whether the pages accepted every command, and the
        // pages get each command on a line of its own.
        // Method: answer two commands, first both accepted and then the second refused, and
        // read what was sent and what the asking reports.
        let mut sent = Vec::new();
        let accepted = b"{\"ok\":true,\"result\":null}\n{\"ok\":true,\"result\":1}\n";
        let refused = b"{\"ok\":true,\"result\":null}\n{\"ok\":false,\"error\":\"no\"}\n";

        let all = run_ask(
            &commands(&["live", "page"]),
            &mut sent,
            &accepted[..],
            "gone",
        );
        let one = run_ask(
            &commands(&["live", "quit"]),
            &mut sent,
            &refused[..],
            "gone",
        );

        assert_eq!(all, Ok(true));
        assert_eq!(one, Ok(false));
        assert_eq!(sent, b"live\npage\nlive\nquit\n");
    }

    #[test]
    fn run_ask_reports_pages_that_end_before_a_reply() {
        // Goal: a command the pages never answered is an error that names it, whether they
        // went away before it was sent or after.
        // Method: ask pages that take no more commands, then pages that answer the first of
        // two commands and end, and read what each asking reports.
        let unsent = run_ask(&commands(&["page"]), Gone, &b""[..], "the pages ended");
        let unanswered = run_ask(
            &commands(&["live", "page"]),
            Vec::new(),
            &b"{\"ok\":true,\"result\":null}\n"[..],
            "the pages ended",
        );

        assert_eq!(
            unsent,
            Err("the pages ended before answering \"page\"".into())
        );
        assert_eq!(unanswered, unsent);
    }

    #[test]
    fn run_ask_refuses_a_reply_cut_short() {
        // Goal: a check never reads part of a reply as the whole of it, or the rest of it as
        // the next command's reply.
        // Method: answer a command with a line longer than the longest reply read, and one
        // that ends without its line end, and read what each asking reports.
        let long = vec![b'a'; usize::try_from(REPLY_LIMIT).unwrap() + 1];
        let partial = b"{\"ok\":true,\"resu";

        let limited = run_ask(&commands(&["page"]), Vec::new(), &long[..], "gone");
        let ended = run_ask(&commands(&["page"]), Vec::new(), &partial[..], "gone");

        assert_eq!(limited, Err("the reply to \"page\" was cut short".into()));
        assert_eq!(ended, limited);
    }
}
