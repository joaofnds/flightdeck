//! Sends commands to Flightdeck's pages and prints each JSON reply. `flightctl --start FOLDER`
//! starts the `flightdeck` beside it with a hidden window, recording into the folder, and
//! leaves it running for `flightctl --socket FOLDER/control.sock --command state` and the
//! commands after it, until `quit`. `--play READINGS` beside `--start` has that app show the
//! seconds a text states, as they pass, in place of this Mac's. A saved recording answers with no
//! app running: `flightctl --recording PATH --command page` starts the `flightdeck` beside it for
//! the run, which opens no window and ends with the run. `flightctl --installed release` says
//! whether the app a release installed runs, which takes no commands, and `--installed build` says
//! it of a build's own bundle.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::Duration;

#[path = "../bundle_environment.rs"]
mod bundle_environment;
use bundle_environment::BUNDLE_ENVIRONMENT;

/// The commands one run may send, which bounds its work.
const COMMANDS_MAX: usize = 64;
/// The longest reply read, enough for a page's rows.
const REPLY_LIMIT: u64 = 4 << 20;
/// The times a run tries the control socket before it gives up, which with the pause between
/// two tries waits five seconds for an app that is starting. A debug build answered its first
/// command under half a second after its launch.
const CONNECT_ATTEMPTS_MAX: u32 = 50;
/// How long a run waits between two tries of the control socket.
const CONNECT_PAUSE: Duration = Duration::from_millis(100);
/// How long an app may take to exit once it has answered `quit`, past the five seconds it gives
/// its recorder to end.
const QUIT_TIMEOUT: Duration = Duration::from_secs(10);

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("flightctl: {error}");
            ExitCode::from(2)
        }
    }
}

/// Sends every command in order and reports whether the pages accepted all of them.
fn run() -> Result<bool, String> {
    let (source, commands) = arguments()?;
    match source {
        Source::Socket(socket) => run_socket(&socket, &commands),
        Source::Recording(recording) => run_headless(["--read", &recording], &commands),
        Source::Trial(mode) => run_headless(["--descriptor-trial", &mode], &commands),
        Source::Installed(identity) => run_installed(&identity),
        Source::Start { folder, play } => run_start(&folder, play.as_deref(), &commands),
    }
}

/// Whose pages answer a run.
enum Source {
    /// A running app's, on the control socket at this path.
    Socket(String),
    /// Those of the saved recording at this path, with no app running.
    Recording(String),
    Trial(String),
    /// None: macOS answers for the app of this identity, `release` or `build`.
    Installed(String),
    /// Those of an app this run starts in `folder` and leaves running, which shows this Mac, or the
    /// seconds the text at `play` states.
    Start {
        folder: String,
        play: Option<String>,
    },
}

fn run_socket(socket: &str, commands: &[String]) -> Result<bool, String> {
    let stream = run_socket_connect(socket, || {
        std::thread::sleep(CONNECT_PAUSE);
        Ok(())
    })?;
    run_socket_ask(&stream, commands)
}

/// Asks the app on `stream` each command in order, and after a last `quit` waits until the app has
/// exited, so whoever sent it may remove the app's folder or start another there.
fn run_socket_ask(stream: &UnixStream, commands: &[String]) -> Result<bool, String> {
    let accepted = run_ask(
        commands,
        stream,
        BufReader::new(stream),
        "the app closed the socket",
    )?;
    if accepted && commands.last().is_some_and(|command| command == "quit") {
        run_socket_ask_exited(stream, QUIT_TIMEOUT)?;
    }
    Ok(accepted)
}

/// Waits until the app closes `stream`, which it holds open for as long as it runs. The app sends
/// nothing unasked, so the one read ends with the app or at `timeout`.
fn run_socket_ask_exited(mut stream: &UnixStream, timeout: Duration) -> Result<(), String> {
    let limited = stream.set_read_timeout(Some(timeout));
    limited.map_err(|error| error.to_string())?;
    match stream.read(&mut [0]) {
        Ok(0) => Ok(()),
        Ok(_) => Err("the app answered more than it was asked".into()),
        Err(error) => Err(format!(
            "the app still ran {timeout:?} after it took quit: {error}"
        )),
    }
}

/// Connects to the control socket an app listens on. An app started a moment ago has not made
/// its socket yet, and may still have the socket an earlier run left at its path, so a socket
/// that is missing or refuses is tried again after each `pause`, up to the bound, and a `pause`
/// that fails ends the trying with its error.
fn run_socket_connect(
    socket: &str,
    mut pause: impl FnMut() -> Result<(), String>,
) -> Result<UnixStream, String> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        match UnixStream::connect(socket) {
            Ok(stream) => return Ok(stream),
            Err(error) if !run_socket_connect_starting(&error) => {
                return Err(format!("{socket}: {error}"));
            }
            Err(error) if attempts == CONNECT_ATTEMPTS_MAX => {
                return Err(format!("{socket}: {error}; no app took commands there"));
            }
            Err(_) => pause()?,
        }
    }
}

/// Whether a failed connection is what the socket of an app that is still starting gives.
fn run_socket_connect_starting(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::ConnectionRefused
    )
}

/// Starts the `flightdeck` beside this binary in `folder`, asks it the commands, and leaves it
/// running.
fn run_start(folder: &str, play: Option<&str>, commands: &[String]) -> Result<bool, String> {
    run_start_with(&beside("flightdeck")?, folder, play, commands)
}

/// Starts `flightdeck` with a hidden window that records into `folder/recording`, keeps what is
/// set in it in `folder/preferences.json`, takes commands on `folder/control.sock` and writes its
/// output to `folder/flightdeck.log`, waits until it takes commands, prints the socket, then asks
/// it the commands. The app runs in a process group of its own, so it outlives this run and the
/// shell that started it.
fn run_start_with(
    flightdeck: &Path,
    folder: &str,
    play: Option<&str>,
    commands: &[String],
) -> Result<bool, String> {
    let folder = Path::new(folder);
    let socket = folder.join("control.sock");
    let socket_text = socket.to_str().ok_or("the folder's path is not text")?;
    match UnixStream::connect(&socket) {
        Ok(_) => {
            return Err(format!(
                "an app already takes commands at {socket_text}; send it quit or pick another \
                 folder"
            ));
        }
        Err(error) if run_socket_connect_starting(&error) => {}
        Err(error) => return Err(format!("{socket_text}: {error}")),
    }
    std::fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let log_path = folder.join("flightdeck.log");
    let log = std::fs::File::create(&log_path)
        .map_err(|error| format!("{}: {error}", log_path.display()))?;
    let output = log.try_clone().map_err(|error| error.to_string())?;
    let mut app = Command::new(flightdeck)
        .arg("--files")
        .arg(folder.join("recording"))
        .arg("--preferences")
        .arg(folder)
        .arg("--control")
        .arg(&socket)
        .args(play.iter().flat_map(|readings| ["--play", readings]))
        .env(BUNDLE_ENVIRONMENT.0, BUNDLE_ENVIRONMENT.1)
        .stdin(Stdio::null())
        .stdout(output)
        .stderr(log)
        .process_group(0)
        .spawn()
        .map_err(|error| format!("{}: {error}", flightdeck.display()))?;

    let stream = run_socket_connect(socket_text, || run_start_running(&mut app, &log_path))?;
    run_start_answering(&stream)?;
    let started =
        serde_json::json!({"ok": true, "result": {"socket": socket_text, "pid": app.id()}});
    write_reply(std::io::stdout(), &started.to_string())?;
    run_socket_ask(&stream, commands)
}

/// Asks the app on `stream` for its commands and says where it did not answer, since an app
/// whose window never opened, as on a Mac with no window server, still takes connections.
fn run_start_answering(mut stream: &UnixStream) -> Result<(), String> {
    writeln!(stream, "help").map_err(|error| error.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream)
        .take(REPLY_LIMIT)
        .read_line(&mut reply)
        .map_err(|error| error.to_string())?;
    if reply.starts_with("{\"ok\":true") {
        return Ok(());
    }

    Err(format!("the app took no commands: {}", reply.trim_end()))
}

/// Waits the pause between two tries of the socket, and says where the app ended before it
/// took commands, since its socket will then never answer.
fn run_start_running(app: &mut Child, log: &Path) -> Result<(), String> {
    std::thread::sleep(CONNECT_PAUSE);
    match app.try_wait() {
        Ok(None) => Ok(()),
        Ok(Some(status)) => Err(format!(
            "flightdeck ended with {status} before it took commands; its output is in {}",
            log.display()
        )),
        Err(error) => Err(error.to_string()),
    }
}

/// The binary named `name` beside this one.
fn beside(name: &str) -> Result<std::path::PathBuf, String> {
    Ok(std::env::current_exe()
        .map_err(|error| error.to_string())?
        .with_file_name(name))
}

/// Prints what this Mac says of the app of `identity`, which the `flightdeck` beside this binary
/// asks macOS and launchd.
fn run_installed(identity: &str) -> Result<bool, String> {
    let flightdeck = beside("flightdeck")?;
    let output = Command::new(&flightdeck)
        .args(["--installed", identity])
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("{}: {error}", flightdeck.display()))?;
    if !output.status.success() {
        return Err(format!("flightdeck ended with {}", output.status));
    }

    let reply = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
    write_reply(std::io::stdout(), reply.trim_end())?;
    Ok(reply.starts_with("{\"ok\":true"))
}

/// Ask the sibling binary for the pages of a saved recording or a private trial.
fn run_headless(arguments: [&str; 2], commands: &[String]) -> Result<bool, String> {
    let flightdeck = beside("flightdeck")?;
    let mut pages = Command::new(&flightdeck)
        .args(arguments)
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
        let Some(reply) = reply.strip_suffix('\n') else {
            return Err(format!("the reply to {command:?} was cut short"));
        };
        write_reply(std::io::stdout(), reply)?;
        if !reply.starts_with("{\"ok\":true") {
            accepted = false;
        }
    }

    Ok(accepted)
}

fn write_reply(mut output: impl Write, reply: &str) -> Result<(), String> {
    writeln!(output, "{reply}").map_err(|error| format!("writing a reply: {error}"))
}

const SOURCES: &str = "--socket PATH, --recording PATH, --descriptor-trial MODE, --start FOLDER \
                       or --installed IDENTITY";

fn arguments() -> Result<(Source, Vec<String>), String> {
    let mut socket = None;
    let mut recording = None;
    let mut trial = None;
    let mut start = None;
    let mut play = None;
    let mut installed = None;
    let mut commands = Vec::new();
    let mut arguments = std::env::args().skip(1).take(2 * COMMANDS_MAX + 6);
    while let Some(flag) = arguments.next() {
        let value = arguments
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--socket" => socket = Some(value),
            "--recording" => recording = Some(value),
            "--descriptor-trial" => trial = Some(value),
            "--start" => start = Some(value),
            "--play" => play = Some(value),
            "--installed" => installed = Some(value),
            "--command" => commands.push(value),
            _ => {
                return Err(format!(
                    "unknown flag {flag}. Use {SOURCES}, then --command LINE"
                ));
            }
        }
    }
    let source = match (socket, recording, start, trial, installed) {
        (Some(socket), None, None, None, None) => Source::Socket(socket),
        (None, Some(recording), None, None, None) => Source::Recording(recording),
        (None, None, None, Some(mode), None) => Source::Trial(mode),
        (None, None, None, None, Some(identity)) => Source::Installed(identity),
        (None, None, Some(folder), None, None) => Source::Start {
            folder,
            play: play.take(),
        },
        _ => {
            return Err(format!("give one of {SOURCES}"));
        }
    };
    if play.is_some() {
        return Err("--play goes with --start".into());
    }
    if matches!(source, Source::Trial(_)) && commands != ["page"] {
        return Err("a descriptor trial takes one --command page".into());
    }
    if matches!(source, Source::Installed(_)) {
        if commands.is_empty() {
            return Ok((source, commands));
        }
        return Err("--installed takes no --command, since that app takes none".into());
    }
    if commands.is_empty() && !matches!(source, Source::Start { .. }) {
        return Err("give at least one --command".into());
    }
    if commands.len() > COMMANDS_MAX {
        return Err(format!("at most {COMMANDS_MAX} commands per run"));
    }

    Ok((source, commands))
}

#[cfg(test)]
mod tests {
    use std::io::{self, BufRead, BufReader, ErrorKind, Write};
    use std::os::unix::net::{UnixListener, UnixStream};

    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::{
        CONNECT_ATTEMPTS_MAX, REPLY_LIMIT, run_ask, run_socket_ask, run_socket_ask_exited,
        run_socket_connect, run_start_answering, run_start_with,
    };

    /// A stand-in for `flightdeck` at `folder`, which logs the arguments it was given and ends
    /// with status 3 before it takes any command.
    fn failing_app(folder: &Path) -> PathBuf {
        stand_in(folder, "echo \"started with $*\"\nexit 3")
    }

    /// A stand-in for `flightdeck` at `folder`, which runs `body` in place of the app.
    fn stand_in(folder: &Path, body: &str) -> PathBuf {
        std::fs::create_dir(folder).unwrap();
        let app = folder.join("app");
        std::fs::write(&app, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
        app
    }

    /// Every variable the repository's Info.plist has Launch Services set, as `NAME=value`.
    fn declared_environment() -> Vec<String> {
        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", "LSEnvironment", "json", "-o", "-"])
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Info.plist"))
            .output()
            .unwrap();
        assert!(output.status.success());
        let declared: std::collections::BTreeMap<String, String> =
            serde_json::from_slice(&output.stdout).unwrap();
        declared
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect()
    }

    #[test]
    fn run_start_reports_an_app_that_ends_before_taking_commands() {
        // Goal: a start that fails says so at once and points at the app's own words, and the
        // app keeps everything in the folder's own files, never the user's.
        // Method: start a stand-in that logs its arguments and ends, and read the error, how
        // long the start took, and the log.
        let scratch = scratch::directory().join("e");
        let app = failing_app(&scratch);
        let folder = scratch.join("r");
        let started = std::time::Instant::now();

        let error = run_start_with(&app, folder.to_str().unwrap(), None, &[]).unwrap_err();

        let log = std::fs::read_to_string(folder.join("flightdeck.log")).unwrap();
        assert!(error.contains("exit status: 3"), "{error}");
        assert!(error.contains("flightdeck.log"), "{error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(
            log,
            format!(
                "started with --files {} --preferences {} --control {}\n",
                folder.join("recording").display(),
                folder.display(),
                folder.join("control.sock").display()
            )
        );
    }

    #[test]
    fn run_start_gives_the_app_the_environment_its_bundle_declares() {
        // Goal: an app started here uses the memory the shipped one does, so a measurement of it
        // speaks for the app people run.
        // Method: start a stand-in that logs its environment, and look in the log for every
        // variable the repository's Info.plist declares.
        let scratch = scratch::directory().join("n");
        let app = stand_in(&scratch, "env; exit 3");
        let folder = scratch.join("r");

        run_start_with(&app, folder.to_str().unwrap(), None, &[]).unwrap_err();

        let log = std::fs::read_to_string(folder.join("flightdeck.log")).unwrap();
        let given: Vec<&str> = log.lines().collect();
        let declared = declared_environment();
        assert!(!declared.is_empty());
        for variable in declared {
            assert!(given.contains(&variable.as_str()), "{variable} in {log}");
        }
    }

    #[test]
    fn run_start_refuses_a_folder_whose_app_still_takes_commands() {
        // Goal: a second start in a folder never takes over the socket of the app already
        // driven there.
        // Method: listen at the folder's socket, start there, and read the error and whether
        // the stand-in ran.
        let scratch = scratch::directory().join("f");
        let app = failing_app(&scratch);
        let folder = scratch.join("r");
        std::fs::create_dir(&folder).unwrap();
        let listening = UnixListener::bind(folder.join("control.sock")).unwrap();

        let error = run_start_with(&app, folder.to_str().unwrap(), None, &[]).unwrap_err();

        assert!(error.contains("an app already takes commands"), "{error}");
        drop(listening);
        assert!(!folder.join("flightdeck.log").exists());
    }

    #[test]
    fn run_start_refuses_a_folder_too_deep_for_a_socket_before_starting_the_app() {
        // Goal: a folder whose socket path macOS cannot bind is reported before an app starts
        // that could never take commands.
        // Method: start in a folder whose path is longer than a socket path may be, and read
        // the error and whether the stand-in ran.
        let scratch = scratch::directory().join("d");
        let app = failing_app(&scratch);
        let folder = scratch.join("d".repeat(104));

        let error = run_start_with(&app, folder.to_str().unwrap(), None, &[]).unwrap_err();

        assert!(error.contains("SUN_LEN"), "{error}");
        assert!(!folder.exists());
    }

    #[test]
    fn run_start_reports_an_app_that_takes_connections_but_never_answers() {
        // Goal: a start reports success only once the app answers a command, since an app
        // whose window never opened, as with no window server, still accepts connections.
        // Method: answer the start's first command as the app's socket does when its window
        // never replies, then as it does when it replies, and read each result.
        let unanswered = r#"{"ok":false,"error":"no reply from the window: timed out"}"#;
        let answered = r#"{"ok":true,"result":["help"]}"#;

        let results = [unanswered, answered].map(|reply| {
            let (mut app, start) = UnixStream::pair().unwrap();
            let answering = std::thread::spawn(move || {
                let mut asked = String::new();
                BufReader::new(&app).read_line(&mut asked).unwrap();
                writeln!(app, "{reply}").unwrap();
                asked
            });
            let result = run_start_answering(&start);
            (result, answering.join().unwrap())
        });

        let [(refused, refused_asked), (accepted, accepted_asked)] = results;
        assert_eq!(
            refused,
            Err(format!("the app took no commands: {unanswered}"))
        );
        assert_eq!(accepted, Ok(()));
        assert_eq!(
            (refused_asked.as_str(), accepted_asked.as_str()),
            ("help\n", "help\n")
        );
    }

    /// Pages that went away, so nothing more can be written to them.
    struct Gone;

    #[test]
    fn a_closed_output_pipe_reports_a_write_error() {
        // A consumer can stop reading before the app answers. Write to a closed pipe.
        let error = super::write_reply(Gone, "{}").unwrap_err();

        assert!(error.starts_with("writing a reply:"));
    }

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
    fn run_socket_ask_returns_from_quit_once_the_app_has_exited() {
        // Goal: whoever quits an app may remove its folder at once, since an app still ending
        // writes its preferences there, and an app that never exits is an error.
        // Method: answer quit as the app does, hold the socket open a while as an app that is
        // ending does, and see that the asking ends after it. Then wait on one that stays open.
        let (app, asking) = UnixStream::pair().unwrap();
        let exiting = std::thread::spawn(move || {
            let mut asked = String::new();
            BufReader::new(&app).read_line(&mut asked).unwrap();
            writeln!(&app, r#"{{"ok":true,"result":null}}"#).unwrap();
            std::thread::sleep(Duration::from_millis(200));
            std::time::Instant::now()
        });
        let (_running, waiting) = UnixStream::pair().unwrap();

        let quit = run_socket_ask(&asking, &commands(&["quit"]));
        let returned = std::time::Instant::now();
        let stays = run_socket_ask_exited(&waiting, Duration::from_millis(10)).unwrap_err();

        assert_eq!(quit, Ok(true));
        assert!(returned >= exiting.join().unwrap());
        assert!(stays.starts_with("the app still ran 10ms"), "{stays}");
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

    #[test]
    fn run_socket_connect_waits_for_an_app_that_is_still_starting() {
        // Goal: a command sent the moment the app starts reaches it, though the app has not
        // made its socket yet.
        // Method: listen on the socket only once the connecting pauses, and read whether it
        // connected and how often it paused.
        let socket = scratch::directory().join("starting.sock");
        let path = socket.to_str().unwrap();
        let mut listeners = Vec::new();

        let stream = run_socket_connect(path, || {
            listeners.push(UnixListener::bind(&socket).unwrap());
            Ok(())
        });

        assert!(stream.is_ok(), "{stream:?}");
        assert_eq!(listeners.len(), 1);
    }

    #[test]
    fn run_socket_connect_gives_up_on_a_socket_no_app_makes() {
        // Goal: a run against a socket no app listens on ends with an error that names the
        // socket, after a wait with a bound, whether the socket is missing or left by an app
        // that ended.
        // Method: connect to a path nothing is at, then to a socket whose listener is gone,
        // and read each error and how often each paused.
        let missing = scratch::directory().join("missing.sock");
        let left = scratch::directory().join("left.sock");
        leave_socket(&left);
        let (mut missing_pauses, mut left_pauses) = (0, 0);

        let absent = run_socket_connect(missing.to_str().unwrap(), || {
            missing_pauses += 1;
            Ok(())
        });
        let refused = run_socket_connect(left.to_str().unwrap(), || {
            left_pauses += 1;
            Ok(())
        });

        let absent = absent.map(|_| ()).unwrap_err();
        assert!(absent.starts_with(missing.to_str().unwrap()), "{absent}");
        assert!(absent.ends_with("no app took commands there"), "{absent}");
        assert_eq!(missing_pauses, CONNECT_ATTEMPTS_MAX - 1);
        assert!(refused.is_err());
        assert_eq!(left_pauses, CONNECT_ATTEMPTS_MAX - 1);
    }

    /// Leaves the socket of an app that ended. A process another test starts at that moment holds
    /// the listener too, until its own program runs.
    fn leave_socket(path: &Path) {
        drop(UnixListener::bind(path).unwrap());
        for _ in 0..1_000 {
            if UnixStream::connect(path).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("{} still takes connections", path.display());
    }

    #[test]
    fn run_socket_connect_reports_at_once_a_path_no_socket_can_be_at() {
        // Goal: a mistyped socket path is reported without the wait an app that is starting
        // gets.
        // Method: connect to a path under a file, where no app can make a socket, and read
        // the error and that it never paused.
        let file = scratch::directory().join("file");
        std::fs::write(&file, b"").unwrap();
        let under = file.join("control.sock");
        let mut pauses = 0;

        let stream = run_socket_connect(under.to_str().unwrap(), || {
            pauses += 1;
            Ok(())
        });

        assert!(stream.is_err());
        assert_eq!(pauses, 0);
    }
}
