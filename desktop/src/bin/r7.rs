//! Replays the ranked R7 workflow on an isolated recording. See docs/r7.md.
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use collector::clock::Timebase;
use recording_files::directory::Directory;
use recording_files::retention::Clock;
use serde_json::{Value, json};

#[path = "../bundle_environment.rs"]
mod bundle_environment;
use bundle_environment::BUNDLE_ENVIRONMENT;
#[path = "r7/memory.rs"]
mod memory;
#[path = "r7/report.rs"]
mod report;
#[path = "r7/workflow.rs"]
mod workflow;

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

// Declare the handler as a function pointer so registering it needs no integer cast.
unsafe extern "C" {
    fn signal(number: i32, handler: extern "C" fn(i32)) -> libc::sighandler_t;
}

extern "C" fn interrupt(_: i32) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

fn main() -> ExitCode {
    match run() {
        Ok(result) => {
            println!("{result}");
            if result["observed_failure"] == true {
                ExitCode::FAILURE
            } else if result["inconclusive"] == true {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            println!("{}", json!({"r7":"blocked","error":error.to_string()}));
            ExitCode::from(2)
        }
    }
}

fn run() -> io::Result<Value> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    let mode = mode.as_deref().and_then(std::ffi::OsStr::to_str);
    let Some(mode @ ("--smoke" | "--ranked" | "--motion")) = mode.filter(|_| args.next().is_none())
    else {
        return Err(io::Error::other("usage: r7 --smoke | --ranked | --motion"));
    };
    for number in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler lives for the process and only stores one atomic flag.
        let prior = unsafe { signal(number, interrupt) };
        if prior == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    // A short path leaves room for the control socket even with a long TMPDIR.
    let directory = PathBuf::from(format!(
        "/private/tmp/r7-{}-{}",
        std::process::id(),
        now.as_nanos()
    ));
    fs::DirBuilder::new().mode(0o700).create(&directory)?;
    let result = run_in(&directory, mode, now.as_secs());
    fs::remove_dir_all(directory)?;
    result
}

fn run_in(root: &Path, mode: &str, end: u64) -> io::Result<Value> {
    let suite = Suite {
        root,
        bin: std::env::current_exe()?.with_file_name(""),
        end,
    };
    let identity = suite.identity()?;
    let mut host = suite.host()?;
    let recording = root.join("history");
    let history = suite.generate(&recording)?;
    require(!INTERRUPTED.load(Ordering::Relaxed), "interrupted")?;
    let mut command = suite.command("flightdeck");
    command
        .arg("--files")
        .arg(recording.join("recording"))
        .arg("--control")
        .arg(root.join("socket"))
        .args(["--minutes", "15", "--seconds", "1200"])
        .stderr(File::create(root.join("desktop.log"))?)
        .stdout(Stdio::null());
    let mut app = command.spawn()?;
    let result = suite.observe(&app, mode);
    // Always reap the child, including when a command, assertion or sampler failed.
    let status = finish(&mut app, Duration::from_secs(2))?;
    let (mut measured, memory) = result?;
    if !status.success() {
        measured["shutdown_error"] = json!(status.to_string());
        measured["failed"] = json!(true);
    }
    if INTERRUPTED.load(Ordering::Relaxed) {
        measured["interrupted"] = json!(true);
    } else if mode != "--motion" && measured["incident"].is_object() {
        match workflow::replay(&suite, &measured["incident"]) {
            Ok(()) => measured["replayed"] = json!(true),
            Err(error) => {
                measured["replay_error"] = json!(error.to_string());
                measured["failed"] = json!(true);
            }
        }
    }
    let mut report = summary(mode, end, &identity, measured, &memory);
    if identity != suite.identity()? {
        report["error"] = json!("candidate changed during verification");
        report["inconclusive"] = json!(true);
    }
    host["power_after"] = json!(suite.power()?);
    report["host"] = host;
    report["history_sha256"] = json!(history);
    Ok(report)
}

fn summary(mode: &str, end: u64, identity: &str, mut measured: Value, memory: &Value) -> Value {
    let breaches = report::overruns(memory);
    let excess = report::possible_excess(memory);
    let incomplete = excess
        || memory["desktop_exit_observed"] != true
        || memory["collectors_max"].is_null()
        || memory["nested_collector_samples"] != 0
        || memory["sample_failures"] != 0
        || memory["skipped_samples"] != 0
        || measured["interrupted"] == true;
    let failure = !breaches.is_empty()
        || measured["failed"] == true
        || memory["collectors_max"]
            .as_u64()
            .is_some_and(|count| count != 1);
    measured["mode"] = json!(mode);
    json!({"r7":"blocked","inconclusive":incomplete,"combined_sample_above_limit":excess,
        "observed_failure":failure,"sha256":identity,
        "revision":std::env::var("R7_REVISION").ok(),"exclusive_end":end,
        "measurements":measured,"memory":memory,"memory_overruns":breaches,
        "pending":["B1-B8 and capacity jobs","continuous combined footprint","controlled builds",
          "isolated agent presentation and freshness","CPU windows"]})
}

struct Suite<'a> {
    root: &'a Path,
    bin: PathBuf,
    end: u64,
}

impl Suite<'_> {
    fn command(&self, name: &str) -> Command {
        let mut command = Command::new(self.bin.join(name));
        command
            // Keep terminal interrupts in the runner. It asks the desktop to quit first.
            .process_group(0)
            .env(BUNDLE_ENVIRONMENT.0, BUNDLE_ENVIRONMENT.1)
            .env("HOME", self.root)
            .env("CFFIXED_USER_HOME", self.root)
            .env("TMPDIR", self.root)
            .stdin(Stdio::null());
        command
    }

    fn power(&self) -> io::Result<String> {
        let mut power = Command::new("/usr/bin/pmset");
        let text = self.output(power.args(["-g", "batt"]), 5)?;
        Ok(text.lines().next().unwrap_or_default().to_owned())
    }

    fn host(&self) -> io::Result<Value> {
        let mut limits = Command::new("/usr/sbin/sysctl");
        limits.args([
            "hw.model",
            "hw.logicalcpu",
            "kern.maxproc",
            "kern.maxprocperuid",
        ]);
        let limits = self.output(&mut limits, 5)?;
        let version = self.output(&mut Command::new("/usr/bin/sw_vers"), 5)?;
        Ok(json!({"mac":limits,"system":version,"power_before":self.power()?}))
    }

    /// Hash only the sealed synthetic input, before the live recorder adds host data.
    fn generate(&self, folder: &Path) -> io::Result<String> {
        let mut bench = self.command("recording_bench");
        bench
            .args(["ranked", "--directory"])
            .arg(folder)
            .arg("--end-second")
            .arg(self.end.to_string());
        self.output(&mut bench, 60)?;
        let recording = folder.join("recording");
        let mut minutes = Vec::new();
        for entry in fs::read_dir(&recording)? {
            let day = entry?.file_name();
            if day != "open" {
                for file in fs::read_dir(recording.join(&day))? {
                    minutes.push(Path::new(&day).join(file?.file_name()));
                }
            }
        }
        let count = self.end.div_ceil(60) - (self.end - 3600) / 60;
        require(
            u64::try_from(minutes.len()) == Ok(count),
            "incomplete ranked hour",
        )?;
        minutes.sort_unstable();
        let mut digest = Command::new("/usr/bin/shasum");
        digest
            .current_dir(&recording)
            .args(["-a", "256"])
            .args(minutes);
        let hashes = self.output(&mut digest, 10)?;
        generate_clock(&recording)?;
        Ok(hashes)
    }

    fn identity(&self) -> io::Result<String> {
        let mut command = Command::new("/usr/bin/shasum");
        command.current_dir(&self.bin).args([
            "-a",
            "256",
            "flightdeck",
            "flightctl",
            "collector",
            "recording_build",
            "recording_bench",
            "r7",
        ]);
        self.output(&mut command, 10)
    }

    fn observe(&self, app: &Child, mode: &str) -> io::Result<(Value, Value)> {
        let meter = memory::watch(app.id())?;
        let mut readings = json!({"failed":false});
        if let Err(error) = workflow::exercise(self, mode, app.id(), &mut readings) {
            readings["error"] = json!(error.to_string());
            readings["failed"] = json!(true);
        }
        let quit = self.ask("quit");
        if let Err(error) = quit {
            readings["quit_error"] = json!(error.to_string());
            readings["failed"] = json!(true);
        }
        if !exited(app, Duration::from_secs(10))? {
            readings["shutdown_timeout"] = json!(true);
            readings["failed"] = json!(true);
        }
        let memory = meter
            .finish()
            .unwrap_or_else(|error| json!({"error":error.to_string()}));
        Ok((readings, memory))
    }

    fn ask(&self, action: &str) -> io::Result<Value> {
        if action != "quit" && INTERRUPTED.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"));
        }
        let mut control = self.command("flightctl");
        control
            .arg("--socket")
            .arg(self.root.join("socket"))
            .arg("--command")
            .arg(action);
        let text = self
            .output(&mut control, 12)
            .map_err(|error| io::Error::other(format!("{action}: {error}")))?;
        let reply: Value = serde_json::from_str(&text)?;
        if reply["ok"] != true || reply.get("result").is_none() {
            return Err(io::Error::other(format!("refused {action}")));
        }
        Ok(reply["result"].clone())
    }

    // A pipe can fill before the child exits. Use one private file, truncated for each reply.
    fn output(&self, command: &mut Command, seconds: u64) -> io::Result<String> {
        let path = self.root.join("reply");
        let mut child = command.stdout(File::create(&path)?).spawn()?;
        let status = finish(&mut child, Duration::from_secs(seconds))?;
        let mut text = String::new();
        File::open(path)?
            .take(4_194_305)
            .read_to_string(&mut text)?;
        require(text.len() <= 4_194_304, "reply exceeded four MiB")?;
        if !status.success() {
            return Err(io::Error::other(format!("{status}: {text:.180}")));
        }
        Ok(text)
    }
}

/// Saves the clock the recorder ages the hour by, as a recorder of this boot would have left it.
/// The hour names a boot of its own, and with no saved clock the recorder takes this Mac's whole
/// uptime as time passed since that boot, so on a Mac up for over a day it deletes the hour.
fn generate_clock(recording: &Path) -> io::Result<()> {
    let now = collector::recording::retention_reading(Timebase::read()?)?;
    Clock::started_at(&now).write(&Directory::open(recording)?)
}

fn finish(child: &mut Child, timeout: Duration) -> io::Result<std::process::ExitStatus> {
    let finished = exited(child, timeout);
    if !matches!(finished, Ok(true)) {
        child.kill()?;
        require(
            exited(child, Duration::from_secs(2))?,
            "child did not exit after kill",
        )?;
    }
    let status = child.wait()?;
    require(finished?, "command timed out")?;
    Ok(status)
}

/// Keep the desktop's lifetime counters readable until the final sample.
fn exited(child: &Child, timeout: Duration) -> io::Result<bool> {
    let started = Instant::now();
    for _ in 0..=timeout.as_millis() / 5 {
        // SAFETY: siginfo_t contains plain data. waitid writes to a valid local value.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id(),
                &raw mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        if info.si_pid != 0
            && matches!(
                info.si_code,
                libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED
            )
        {
            return Ok(true);
        }
        if started.elapsed() >= timeout {
            break;
        }
        sleep(Duration::from_millis(5));
    }
    Ok(false)
}

fn require(condition: bool, reason: &str) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(reason.to_owned()))
    }
}
