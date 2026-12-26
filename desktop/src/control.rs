//! The control socket. A test or an agent drives the running window by writing one command
//! per line to a Unix socket and reads one JSON reply per line. Its window opens hidden;
//! only an explicit show command takes focus. The app outlives its window, so a command can
//! close the window and another show it again. Built only with the automation feature.
//! Screenshots render GPUI's frame offscreen, excluding native animation surfaces, which a
//! capture of the window on the screen includes.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use gpui::{App, Entity, Modifiers, MouseButton, PlatformInput, Window, point, px, size};
use serde_json::{Value, json};

use crate::live_board::WINDOW_SIZE_MIN;
use crate::live_dashboard::{LiveDashboard, Move, StripPull};
use crate::live_routes::ROUTES;
use crate::live_simple::Part;

/// The longest command line the socket reads, which bounds each read.
const LINE_LIMIT: u64 = 4096;
/// The words a command may have, which bounds its parsing.
const WORDS_MAX: usize = 8;
/// How long a connection waits for the window to answer one command.
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a screenshot waits for the window to draw the commands before it.
const SETTLE: Duration = Duration::from_millis(250);
/// How often, and how many times, a screenshot looks for the page's readings to arrive, so
/// a page that never answers still gets its screenshot after five seconds.
const READING_POLL: Duration = Duration::from_millis(50);
const READING_POLLS_MAX: u32 = 100;
/// The answer to a measured command sent before `profile-resume`, whose epoch would never
/// begin.
const MEASUREMENTS_OFF: &str = "resume measurements are off; send profile-resume first";
/// The answer to `profile-hold` where the page draws no chart of the live Mac to click on.
const HOLD_UNCHARTED: &str = "profile-hold holds a second of the live Mac's charts";
/// The answer to `profile-scroll` where its scroll moved no list, since no frame follows it.
const SCROLL_UNMOVED: &str = "profile-scroll moved no list";

pub struct Command {
    line: String,
    reply: mpsc::Sender<String>,
}

/// What a connection hands the window.
enum Message {
    Command(Command),
    /// The connection has written its answer to `quit`, so the app may end.
    Quit,
}

/// The window's end of the socket's commands, whose task sleeps until a command arrives, so a
/// controlled window wakes for nothing between commands and its CPU is the app's own.
pub struct Commands {
    receiver: mpsc::Receiver<Message>,
    waiting: Arc<Mutex<Option<Waker>>>,
    /// The socket the commands arrive on, where `serve` made one.
    socket: Option<Socket>,
}

/// The socket file a run made, known by the file the file system holds at its path, so that
/// the run removes its own socket and never one another app has since made there.
struct Socket {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Socket {
    /// Removes the socket as the app quits, so that a run leaves no file behind.
    fn remove(&self) {
        let found = match std::fs::symlink_metadata(&self.path) {
            Ok(found) => found,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => return eprintln!("Control: {}: {error}", self.path.display()),
        };
        if (found.dev(), found.ino()) != (self.device, self.inode) {
            return;
        }

        if let Err(error) = std::fs::remove_file(&self.path) {
            eprintln!("Control: {}: {error}", self.path.display());
        }
    }
}

/// The socket's end of the window's commands, which wakes the window's task with each.
pub struct CommandSender {
    sender: mpsc::Sender<Message>,
    waiting: Arc<Mutex<Option<Waker>>>,
}

/// The two ends of the commands the socket hands the window.
pub fn command_channel() -> (CommandSender, Commands) {
    let (sender, receiver) = mpsc::channel();
    let waiting = Arc::new(Mutex::new(None));
    let commands = Commands {
        receiver,
        waiting: Arc::clone(&waiting),
        socket: None,
    };

    (CommandSender { sender, waiting }, commands)
}

impl CommandSender {
    /// Hands the window `message` and wakes its task, or fails once the window has closed.
    fn send(&self, message: Message) -> Result<(), mpsc::SendError<Message>> {
        self.sender.send(message)?;
        self.wake();
        Ok(())
    }

    /// Hands the window the command `line` and answers where its reply will arrive, or none once
    /// the window's end of the commands has gone.
    pub fn ask(&self, line: &str) -> Option<mpsc::Receiver<String>> {
        let (reply, replies) = mpsc::channel();
        let command = Command {
            line: line.to_owned(),
            reply,
        };

        match self.send(Message::Command(command)) {
            Ok(()) => Some(replies),
            Err(mpsc::SendError(_)) => None,
        }
    }

    /// Wakes the window's task where it waits for a command.
    fn wake(&self) {
        // The slot holds only a waker, which no panic leaves half written.
        let waiting = self
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(waker) = waiting {
            waker.wake();
        }
    }
}

impl Drop for CommandSender {
    /// Lets go of the commands and wakes the window's task, which finds them gone and ends rather
    /// than waiting for as long as the window lives. The sender goes before the wake, since a task
    /// that woke while it was still there would wait again with nothing left to wake it.
    fn drop(&mut self) {
        let (closed, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.sender, closed));
        self.wake();
    }
}

impl Commands {
    /// What the socket hands the window next, once it arrives, or none once the socket is gone.
    async fn next(&self) -> Option<Message> {
        std::future::poll_fn(|context| {
            // The waker is left under the lock the sender takes after its send, so a command
            // sent between the look and the wait still wakes the task.
            let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            match self.receiver.try_recv() {
                Ok(message) => Poll::Ready(Some(message)),
                Err(mpsc::TryRecvError::Disconnected) => Poll::Ready(None),
                Err(mpsc::TryRecvError::Empty) => {
                    *waiting = Some(context.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}

/// Binds the socket and answers its connections on a thread of their own. A file already at
/// the path is replaced only when it is a socket, which a previous run left behind.
pub fn serve(path: &Path) -> Result<Commands, String> {
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        if !metadata.file_type().is_socket() {
            return Err(format!("{} exists and is not a socket", path.display()));
        }
        std::fs::remove_file(path).map_err(|error| format!("{}: {error}", path.display()))?;
    }

    let listener =
        UnixListener::bind(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let made =
        std::fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let (sender, mut commands) = command_channel();
    commands.socket = Some(Socket {
        path: path.to_owned(),
        device: made.dev(),
        inode: made.ino(),
    });
    std::thread::Builder::new()
        .name("flightdeck-control".into())
        .spawn(move || accept(&listener, &sender))
        .map_err(|error| format!("control thread: {error}"))?;
    eprintln!("Control socket listening at {}", path.display());
    Ok(commands)
}

/// Answers one connection at a time for as long as the app runs.
fn accept(listener: &UnixListener, commands: &CommandSender) {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(error) = converse(stream, commands) {
                    eprintln!("Control connection: {error}");
                }
            }
            Err(error) => eprintln!("Control accept: {error}"),
        }
    }
}

/// Answers the commands of `stream` one after another. The app takes this thread with it as it
/// ends, so it is told to quit only once the answer to `quit` is written, or could not be.
fn converse(stream: UnixStream, commands: &CommandSender) -> Result<(), String> {
    let mut writer = stream.try_clone().map_err(|error| error.to_string())?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        let read = (&mut reader)
            .take(LINE_LIMIT)
            .read_line(&mut line)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Ok(());
        }

        let replies = commands
            .ask(line.trim())
            .ok_or_else(|| "the window has closed".to_owned())?;
        let answer = replies
            .recv_timeout(REPLY_TIMEOUT)
            .unwrap_or_else(|error| failure(&format!("no reply from the window: {error}")));
        let written = writeln!(writer, "{answer}");
        if quits(&line) {
            let told = commands.send(Message::Quit);
            told.map_err(|_| "the window has closed".to_owned())?;
        }
        written.map_err(|error| error.to_string())?;
    }
}

/// Whether the command `line` ends the app.
fn quits(line: &str) -> bool {
    line.split_whitespace().next() == Some("quit")
}

/// The answer to a command sent while the app has no window to carry it out.
const WINDOW_CLOSED: &str = "the window is closed; open it with show";

/// Runs the socket's commands on the app's foreground, each in the app's window, for as long as
/// the socket lives.
pub fn install(mut commands: Commands, cx: &mut App) {
    if let Some(socket) = commands.socket.take() {
        cx.on_app_quit(move |_| {
            socket.remove();
            async {}
        })
        .detach();
    }
    cx.spawn(async move |cx| {
        // The window whose pointer the socket already took over.
        let mut parked = None;
        install_park(&mut parked, cx);
        while let Some(message) = commands.next().await {
            let command = match message {
                Message::Command(command) => command,
                Message::Quit => {
                    cx.update(|cx| cx.quit());
                    continue;
                }
            };
            install_park(&mut parked, cx);
            let answer = install_answer(&command.line, cx).await;
            // A show may have opened a window, which the real pointer must not hover either.
            install_park(&mut parked, cx);
            if command.reply.send(answer).is_err() {
                eprintln!("Control: the connection closed before its reply");
            }
        }
    })
    .detach();
}

/// Takes the pointer out of the app's window where it is not the window `parked` names. A
/// window starts from the real pointer's place on the screen, which would hover whatever lies
/// under it, and a controlled window's pointer is only the socket's.
fn install_park(parked: &mut Option<gpui::WindowId>, cx: &mut gpui::AsyncApp) {
    let Some(window) = cx.update(|cx| install_window(cx)) else {
        return;
    };
    if *parked == Some(window.window_id()) {
        return;
    }

    let exited =
        gpui::AnyWindowHandle::from(window).update(cx, |_, window, cx| window_park(window, cx));
    if exited.is_ok() {
        *parked = Some(window.window_id());
    }
}

/// Takes the pointer out of `window`.
fn window_park(window: &mut Window, cx: &mut App) {
    let exit = gpui::MouseExitEvent {
        position: point(px(-1.0), px(-1.0)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    };
    window.dispatch_event(PlatformInput::MouseExited(exit), cx);
}

/// The reply to one command, which the app's window carries out, but for `quit`, which the app
/// takes once its connection has written this answer.
async fn install_answer(line: &str, cx: &mut gpui::AsyncApp) -> String {
    if quits(line) {
        return success(&Value::Null);
    }
    if line.split_whitespace().next() == Some("menu-bar") {
        return install_menu_bar(line, cx).await;
    }
    if line.split_whitespace().next().is_some_and(macos::takes) {
        return install_macos(line, cx).await;
    }
    let Some(window) = cx.update(|cx| install_window(cx)) else {
        return install_answer_closed(line, cx).await;
    };
    if line.split_whitespace().next() == Some("close") {
        let window = gpui::AnyWindowHandle::from(window);
        return match window.update(cx, |_, window, _| window.remove_window()) {
            Ok(()) => success(&Value::Null),
            Err(_) => failure(WINDOW_CLOSED),
        };
    }
    let Some((dashboard, mut context)) = install_context(window, cx) else {
        return failure(WINDOW_CLOSED);
    };

    match respond(line, &dashboard, &mut context).await {
        Some(answer) => answer,
        None => failure(WINDOW_CLOSED),
    }
}

/// The reply to a command that reaches the app from macOS, once the window, where there is one, has
/// drawn what it changed.
async fn install_macos(line: &str, cx: &mut gpui::AsyncApp) -> String {
    let mut result = macos::execute(line, cx).await;
    if result.is_ok() && line.trim() == "reopen" {
        result = install_shown(cx).await;
    }
    if let Some(window) = cx.update(|cx| install_window(cx))
        && let Some((dashboard, mut context)) = install_context(window, cx)
        && redraw(&dashboard, &mut context).await.is_none()
    {
        eprintln!("Control: the window closed before it drew what {line:?} changed");
    }

    answer(result)
}

/// The reply to one command sent while the app has no window: show opens the window again, as a
/// click on the menu bar item does, and help needs none.
async fn install_answer_closed(line: &str, cx: &mut gpui::AsyncApp) -> String {
    let result = match line.split_whitespace().next() {
        Some("show") => return install_reopened(cx).await,
        Some("help") => Ok(json!(HELP)),
        _ => Err(WINDOW_CLOSED.to_owned()),
    };

    answer(result)
}

/// The reply to a `menu-bar` command, which drives the app's menu bar item, put in the menu bar
/// first where the app left it out. macOS calls the item's actions outside any GPUI update, and
/// they update the app, so they run here, between updates.
async fn install_menu_bar(line: &str, cx: &mut gpui::AsyncApp) -> String {
    let words: Vec<&str> = line.split_whitespace().take(WORDS_MAX).collect();
    let request = match menu_bar_request(&words) {
        Ok(request) => request,
        Err(error) => return failure(&error),
    };
    let controls = match cx.update(crate::live_launch::menu_bar_controls) {
        Ok(controls) => controls,
        Err(error) => return failure(&error),
    };

    let command = match request {
        MenuBarRequest::Report => {
            let graph = cx.update(|cx| crate::live_launch::menu_bar_report(cx));
            return success(&json!({
                "shown": controls.shown(), "items": controls.titles(), "graph": graph,
            }));
        }
        MenuBarRequest::Capture(path) => return answer(menu_bar_capture(&controls, &path)),
        MenuBarRequest::Click => controls.click(),
        MenuBarRequest::Pick(title) => controls.pick(&title),
    };
    match command {
        Ok(crate::menu_bar::Command::Show) => answer(install_shown(cx).await),
        Ok(crate::menu_bar::Command::Quit) => success(&Value::Null),
        Err(error) => failure(&error),
    }
}

/// What a `menu-bar` command asks of the item.
enum MenuBarRequest {
    /// Whether the item stands in the menu bar, and its menu's items.
    Report,
    Click,
    /// The menu's item with this title.
    Pick(String),
    /// A picture of the item's graph as it stands now, saved at this path.
    Capture(String),
}

fn menu_bar_capture(controls: &crate::menu_bar::Controls, path: &str) -> Result<Value, String> {
    let picture = capture::save_view(controls.graph(), path)?;
    Ok(json!({"path": path, "width": picture.width(), "height": picture.height()}))
}

fn menu_bar_request(words: &[&str]) -> Result<MenuBarRequest, String> {
    match words.get(1).copied() {
        None => Ok(MenuBarRequest::Report),
        Some("click") => Ok(MenuBarRequest::Click),
        Some("pick") => match words.get(2..) {
            Some(title) if !title.is_empty() => Ok(MenuBarRequest::Pick(title.join(" "))),
            _ => Err("menu-bar pick needs an item's title".to_owned()),
        },
        Some("capture") => match words.get(2..) {
            Some(path) if !path.is_empty() => Ok(MenuBarRequest::Capture(path.join(" "))),
            _ => Err("menu-bar capture needs a path".to_owned()),
        },
        Some(other) => Err(format!(
            "menu-bar takes click, pick TITLE or capture PATH, not {other:?}"
        )),
    }
}

/// Opens the closed window again, and answers once macOS reports it shown.
async fn install_reopened(cx: &mut gpui::AsyncApp) -> String {
    if let Err(error) = cx.update(crate::live_launch::shown) {
        return failure(&error);
    }

    answer(install_shown(cx).await)
}

/// Answers once macOS reports the app's window shown, so that a `state` sent next reads the
/// window as shown.
async fn install_shown(cx: &mut gpui::AsyncApp) -> Result<Value, String> {
    let closed = || WINDOW_CLOSED.to_owned();
    let window = cx.update(|cx| install_window(cx)).ok_or_else(closed)?;
    let (dashboard, mut context) = install_context(window, cx).ok_or_else(closed)?;

    let reported = visibility_reported(&dashboard, &mut context, Settled::Shown).await;
    reported.ok_or_else(closed)?.map(|()| Value::Null)
}

/// The page of `window` and a context that carries commands out in it, or none once the window
/// is gone.
fn install_context(
    window: gpui::WindowHandle<LiveDashboard>,
    cx: &mut gpui::AsyncApp,
) -> Option<(Entity<LiveDashboard>, gpui::AsyncWindowContext)> {
    let dashboard = window.entity(cx).ok()?;
    let context = gpui::AnyWindowHandle::from(window)
        .update(cx, |_, window, cx| window.to_async(cx))
        .ok()?;

    Some((dashboard, context))
}

/// The app's window, where it has one.
fn install_window(cx: &App) -> Option<gpui::WindowHandle<LiveDashboard>> {
    let window = cx.windows().first().copied()?;

    window.downcast::<LiveDashboard>()
}

/// The reply to one command, or none once the window is gone.
async fn respond(
    line: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<String> {
    let words: Vec<&str> = line.split_whitespace().take(WORDS_MAX).collect();
    if words.first() == Some(&"profile-cycle") {
        let hidden = cx
            .update(|window, cx| profile_cycle(dashboard, window, cx))
            .ok()?;
        if let Err(error) = hidden {
            return Some(failure(&error));
        }
        if !settle(dashboard, cx, Settled::Hidden).await? {
            return Some(failure("the window did not hide"));
        }
        let before = cx
            .update(|window, cx| {
                dashboard.update(cx, |dashboard, cx| {
                    let before = dashboard.resume_metrics.count();
                    dashboard.window_show(window, cx);
                    before
                })
            })
            .ok()?;
        return resume_frame(before, dashboard, cx).await;
    }
    if let Some(begin) = respond_measured(&words) {
        let begun = cx
            .update(|window, cx| begin(&words, dashboard, window, cx))
            .ok()?;
        return match begun {
            Ok(before) => resume_frame(before, dashboard, cx).await,
            Err(error) => Some(failure(&error)),
        };
    }
    match words.as_slice() {
        ["screenshot"] => Some(failure("screenshot needs a path")),
        ["screenshot", path] => respond_screenshot(path, dashboard, cx).await,
        ["screenshot", path, "at-once"] => respond_screenshot_at_once(path, dashboard, cx),
        ["screenshot", _, other, ..] => Some(failure(&format!(
            "screenshot takes at-once after its path, not {other}"
        ))),
        ["wait"] => respond_wait(dashboard, cx).await,
        ["full-screen", asked] => respond_full_screen(asked, dashboard, cx).await,
        _ => respond_executed(line, &words, dashboard, cx).await,
    }
}

/// Saves a picture of the page once it has what it draws.
async fn respond_screenshot(
    path: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<String> {
    let settled = settle(dashboard, cx, Settled::Page).await?;
    // The picture is of what the window draws, so no layer may carry a chart meanwhile.
    let _cover = cx.update(|_, cx| crate::live_plot::Cover::raise(cx)).ok()?;
    // Two frames apart, so rows measured in the first frame lay out in the second.
    cx.update(|window, cx| draw(dashboard, window, cx)).ok()?;
    cx.background_executor().timer(SETTLE).await;
    cx.update(|window, cx| {
        draw(dashboard, window, cx);
        screenshot(window, path, settled)
    })
    .ok()
}

/// Saves a picture of the page as it stands, so what a reader sees while it reads can be judged.
fn respond_screenshot_at_once(
    path: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<String> {
    let _cover = cx.update(|_, cx| crate::live_plot::Cover::raise(cx)).ok()?;
    cx.update(|window, cx| {
        let settled = page_settled(dashboard.read(cx));
        // Rows measured in the first frame lay out in the second.
        draw(dashboard, window, cx);
        draw(dashboard, window, cx);
        screenshot(window, path, settled)
    })
    .ok()
}

/// Answers once the page has what it draws and has drawn it.
async fn respond_wait(
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<String> {
    let settled = settle(dashboard, cx, Settled::Page).await?;
    redraw(dashboard, cx).await?;
    if settled {
        return Some(success(&Value::Null));
    }

    Some(failure(&format!(
        "the page did not get its readings in {:?}",
        READING_POLL * READING_POLLS_MAX
    )))
}

/// Takes the shown window to full screen and back, as the green button does, and answers once macOS
/// has it there.
async fn respond_full_screen(
    asked: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<String> {
    let wanted = match asked {
        "on" => true,
        "off" => false,
        other => {
            return Some(failure(&format!(
                "full-screen takes on or off, not {other}"
            )));
        }
    };
    let begun = cx
        .update(|window, _| {
            if !window.is_visible() {
                return Err("macOS makes only a shown window full screen".to_owned());
            }
            if window.is_fullscreen() == wanted {
                return Ok(None);
            }
            let moved = macos::FullScreenMove::heard(window, wanted)?;
            window.toggle_fullscreen();
            Ok(Some(moved))
        })
        .ok()?;
    let moved = match begun {
        Ok(Some(moved)) => moved,
        Ok(None) => return Some(success(&Value::Null)),
        Err(error) => return Some(failure(&error)),
    };

    // macOS ignores the way back until it has finished the way there.
    for _ in 0..READING_POLLS_MAX {
        if moved.ended() {
            // macOS can call the window hidden for a moment as it arrives.
            let shown = visibility_reported(dashboard, cx, Settled::Shown).await?;
            redraw(dashboard, cx).await?;
            return Some(answer(shown.map(|()| Value::Null)));
        }
        cx.background_executor().timer(READING_POLL).await;
    }
    Some(failure(&format!(
        "macOS did not finish in {:?}",
        READING_POLL * READING_POLLS_MAX
    )))
}

/// The reply to a command that answers once it has run, and for `show` and `minimize` once
/// macOS reports the window as the command left it.
async fn respond_executed(
    line: &str,
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<String> {
    let pending = match words {
        ["open-recording", ..] => Some(
            cx.update(|_, cx| actions::open_recording(line, dashboard, cx))
                .ok()?,
        ),
        _ => None,
    };
    let result = if let Some(pending) = pending {
        match pending {
            Ok(task) => task.await.map(|()| Value::Null),
            Err(error) => Err(error),
        }
    } else {
        cx.update(|window, cx| match words {
            ["controls", ..] => tree::report(line, dashboard, window, cx),
            ["dashboard", ..] => actions::show_dashboard(line, dashboard, cx),
            ["press", ..] => tree::press(line, dashboard, window, cx),
            ["type", ..] => type_text(line, window, cx),
            _ => execute(words, dashboard, window, cx),
        })
        .ok()?
    };
    redraw(dashboard, cx).await?;
    if let (Ok(_), Some(visibility)) = (&result, reported_visibility(words))
        && let Err(error) = visibility_reported(dashboard, cx, visibility).await?
    {
        return Some(failure(&error));
    }
    Some(answer(result))
}

/// The visibility macOS reports after the command of `words`, which the command answers only
/// once macOS reports it, so that a `state` sent next reads the window as the command left it.
fn reported_visibility(words: &[&str]) -> Option<Settled> {
    match words.first().copied() {
        Some("show") => Some(Settled::Shown),
        Some("minimize") => Some(Settled::Hidden),
        _ => None,
    }
}

/// Starts the measurement epoch of a measured command that changes the page while the window
/// shows, and answers the epoch count before it.
type MeasuredBegin =
    fn(&[&str], &Entity<LiveDashboard>, &mut Window, &mut App) -> Result<u64, String>;

/// How the measured command `words` names starts its epoch, for every measured command but
/// profile-cycle, which hides the window and waits for the pause first.
fn respond_measured(words: &[&str]) -> Option<MeasuredBegin> {
    match words.first().copied() {
        Some("profile-navigate") => Some(profile_navigate),
        Some("profile-range") => Some(profile_range),
        Some("profile-hold") => Some(profile_hold),
        Some("profile-scroll") => Some(profile_scroll),
        _ => None,
    }
}

/// Minimizes the window, which profile-cycle shows again once it hid.
fn profile_cycle(
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    profile_enabled(dashboard.read(cx))?;

    window.minimize_window();
    Ok(())
}

/// Starts a measurement epoch and opens the route, as a press on its tab does, and
/// answers the epoch count before it.
fn profile_navigate(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    _window: &mut Window,
    cx: &mut App,
) -> Result<u64, String> {
    let route = word(words, 1)?;
    route_known(route)?;
    profile_enabled(dashboard.read(cx))?;

    Ok(dashboard.update(cx, |dashboard, cx| {
        let before = dashboard.resume_begin_navigation();

        dashboard.navigate(route, cx);
        before
    }))
}

/// Starts a measurement epoch and picks the range, as a click on the range picker does, and
/// answers the epoch count before it.
fn profile_range(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    _window: &mut Window,
    cx: &mut App,
) -> Result<u64, String> {
    let range = range_word(words)?;
    profile_enabled(dashboard.read(cx))?;

    Ok(dashboard.update(cx, |dashboard, cx| {
        let before = dashboard.resume_begin_switch();

        dashboard.follow_seconds(range, cx);
        before
    }))
}

/// Starts a measurement epoch and holds the second, as a click on a chart of the live Mac does,
/// and answers the epoch count before it. A second past the charts' window is refused, since no
/// click on a chart picks one, and so is any hold before the app follows the live Mac and has
/// read one of its seconds.
fn profile_hold(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    _window: &mut Window,
    cx: &mut App,
) -> Result<u64, String> {
    let second = word(words, 1)?
        .parse::<u64>()
        .map_err(|error| error.to_string())?;
    profile_enabled(dashboard.read(cx))?;
    let last = dashboard
        .read(cx)
        .live_window_last()
        .ok_or(HOLD_UNCHARTED)?;
    if last < second {
        return Err(format!(
            "second {second} lies past the charts' last second {last}"
        ));
    }

    Ok(dashboard.update(cx, |dashboard, cx| {
        let before = dashboard.resume_begin_hold();

        dashboard.pin_second(second, cx);
        before
    }))
}

/// Times a wheel from its dispatch.
fn profile_scroll(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<u64, String> {
    let event = scroll_vertical(words)?;
    profile_enabled(dashboard.read(cx))?;
    let scroll_top = |cx: &App| {
        let top = dashboard.read(cx).list.logical_scroll_top();
        (top.item_ix, top.offset_in_item)
    };
    let scrolled_from = scroll_top(cx);
    let started = dashboard
        .read(cx)
        .resume_scroll_start()
        .map_err(|error| error.to_string())?;

    window.dispatch_event(event, cx);
    if scroll_top(cx) == scrolled_from {
        return Err(SCROLL_UNMOVED.to_owned());
    }

    Ok(dashboard.update(cx, |dashboard, _| dashboard.resume_begin_scroll(started)))
}

/// Waits for macOS's report that the window shows or hides, as `visibility` names, and says
/// where none came, or none after the window closes.
async fn visibility_reported(
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
    visibility: Settled,
) -> Option<Result<(), String>> {
    let named = if matches!(visibility, Settled::Shown) {
        "shown"
    } else {
        "hidden"
    };
    if settle(dashboard, cx, visibility).await? {
        return Some(Ok(()));
    }

    Some(Err(format!(
        "macOS did not report the window {named} in {:?}",
        READING_POLL * READING_POLLS_MAX
    )))
}

/// Refuses a measured command while measurements are off, since its epoch would never begin
/// and its wait for the epoch's frame would end in a timeout.
fn profile_enabled(dashboard: &LiveDashboard) -> Result<(), String> {
    if dashboard.resume_metrics.enabled() {
        return Ok(());
    }
    Err(MEASUREMENTS_OFF.to_owned())
}

/// The measurement of the epoch after `before`, once its fresh frame is drawn.
async fn resume_frame(
    before: u64,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<String> {
    for _ in 0..READING_POLLS_MAX {
        cx.background_executor().timer(READING_POLL).await;
        let result = cx
            .update(|_, cx| dashboard.read(cx).resume_metrics.after(before))
            .ok()?;
        match result {
            Ok(Some(result)) => return Some(json!({"ok":true, "result":result}).to_string()),
            Ok(None) => {}
            Err(_) => return Some(failure(SCROLL_UNMOVED)),
        }
    }
    Some(failure(&format!(
        "fresh resume frame did not arrive in {:?}, and a hidden window draws no frames",
        READING_POLL * READING_POLLS_MAX
    )))
}

enum Settled {
    Page,
    Shown,
    Hidden,
}

/// Waits for the requested page or for macOS's report that the window shows or hides, or none
/// after the window closes.
async fn settle(
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
    settled: Settled,
) -> Option<bool> {
    for _ in 0..READING_POLLS_MAX {
        let settled = cx
            .update(|window, cx| {
                let dashboard = dashboard.read(cx);
                match settled {
                    Settled::Page => page_settled(dashboard),
                    Settled::Shown => window.is_visible(),
                    Settled::Hidden => !window.is_visible(),
                }
            })
            .ok()?;
        if settled {
            return Some(true);
        }
        cx.background_executor().timer(READING_POLL).await;
    }
    Some(false)
}

/// Whether the page `dashboard` shows has what it draws: the files' read of it or the process
/// search's, or an error that says why it has none.
pub(crate) fn page_settled(dashboard: &LiveDashboard) -> bool {
    let read_ended = dashboard.processes_read_ended();
    read_ended.unwrap_or_else(|| dashboard.files_read_ended()) || dashboard.error.is_some()
}

/// How long the screen has to refresh a shown window before the harness draws the frame itself, as
/// it must while the display sleeps.
const REFRESH_WAIT: Duration = Duration::from_millis(250);
/// How often the harness looks whether it has, several times a refresh.
const REFRESH_POLL: Duration = Duration::from_millis(2);

/// Has the window draw what a command changed. A shown window draws it as it does for a user, at
/// the screen's next refresh, so its frame and the layers under it reach the screen together.
async fn redraw(
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<()> {
    let (shown, frames) = cx
        .update(|window, cx| {
            let frames = dashboard.read(cx).renders;
            let shown = window.is_visible();
            if shown {
                window.refresh();
            } else {
                draw(dashboard, window, cx);
            }
            (shown, frames)
        })
        .ok()?;
    let asked = Instant::now();
    while shown && dashboard.read_with(cx, |page, _| page.renders) == frames {
        if asked.elapsed() > REFRESH_WAIT {
            return cx.update(|window, cx| draw(dashboard, window, cx)).ok();
        }
        cx.background_executor().timer(REFRESH_POLL).await;
    }
    Some(())
}

/// Draws a frame now. A hidden window gets no display refresh, so without this its hit
/// areas and its screenshots would stay at the first frame. A window that follows macOS's
/// visibility, as profile-resume has it, draws none while macOS hides it, since the app draws
/// none then and a frame would read the page's readings before the show that reads them.
fn draw(dashboard: &Entity<LiveDashboard>, window: &mut Window, cx: &mut App) {
    if dashboard.read(cx).resume_metrics.enabled() && !window.is_visible() {
        return;
    }

    window.refresh();
    window.draw(cx).clear(cx);
}

fn answer(result: Result<Value, String>) -> String {
    match result {
        Ok(value) => success(&value),
        Err(error) => failure(&error),
    }
}

fn success(result: &Value) -> String {
    json!({"ok": true, "result": result}).to_string()
}

fn failure(error: &str) -> String {
    json!({"ok": false, "error": error}).to_string()
}

fn screenshot(window: &Window, path: &str, settled: bool) -> String {
    let image = match window.render_to_image() {
        Ok(image) => image,
        Err(error) => return failure(&format!("render: {error}")),
    };
    match image.save(path) {
        Ok(()) => json!({"ok": true, "result": {"path": path, "width": image.width(),
            "height": image.height(), "settled": settled}})
        .to_string(),
        Err(error) => failure(&format!("{path}: {error}")),
    }
}

pub(crate) fn execute(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    match words.first().copied().unwrap_or("") {
        "state" => Ok(state(dashboard.read(cx), window, cx)),
        "reduce-motion" => execute_reduce_motion(word(words, 1)?, cx),
        "profile-resume" => {
            let enabled = dashboard.update(cx, |dashboard, _| dashboard.resume_metrics.enable());
            if enabled {
                crate::live_dashboard::observe_visibility(dashboard, window, cx);
            }
            Ok(Value::Null)
        }
        "range" => execute_range(words, dashboard, window, cx),
        "page" => Ok(dashboard.read(cx).page_report(cx)),
        "chart" => dashboard.read(cx).chart_report(word(words, 1)?),
        "hovers" => Ok(dashboard.read(cx).hover_timings.report()),
        "show" => execute_show(words, dashboard, window, cx),
        "minimize" => {
            window.minimize_window();
            Ok(Value::Null)
        }
        "navigate" => navigate(word(words, 1)?, dashboard, cx),
        "inspect" => execute_inspect(words, dashboard, cx),
        "live" => {
            dashboard.update(cx, |dashboard, cx| {
                if dashboard.request.second.is_some() {
                    dashboard.pause(cx);
                }
            });
            Ok(Value::Null)
        }
        "resize" => {
            let asked = size(px(number(words, 1)?), px(number(words, 2)?));
            // macOS holds only the user's own resizing to the least window.
            if asked.max(&WINDOW_SIZE_MIN) != asked {
                return Err("the window can't be that small".to_owned());
            }
            window.resize(asked);
            Ok(Value::Null)
        }
        "key" => execute_key(word(words, 1)?, window, cx),
        "zoom" => {
            window.zoom_window();
            Ok(Value::Null)
        }
        "help" => Ok(json!(HELP)),
        "drag" => drag(words, window, cx),
        "drag-on" => drag_on(words, window, cx),
        "release" => drag_release(words, window, cx),
        "strip" => execute_strip(words, dashboard, window, cx),
        "edit" => edit::execute(words, dashboard, window, cx),
        "part" => execute_part(word(words, 1)?, dashboard, cx),
        "happened" => execute_happened(word(words, 1)?, dashboard, cx),
        "accessibility" => tree::step(words, dashboard, window, cx),
        "motion" => motion::execute(word(words, 1)?, dashboard, cx),
        "capture" => capture::capture(word(words, 1)?, dashboard, window, cx),
        "film" => film::execute(words, window, cx),
        "move" => execute_move(words, dashboard, window, cx),
        _ => actions::execute(words, dashboard, window, cx),
    }
}

fn execute_show(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    match words {
        [_] => {
            aside::end(window)?;
            dashboard.update(cx, |dashboard, cx| dashboard.window_show(window, cx));
        }
        [_, "aside"] => {
            dashboard.update(cx, LiveDashboard::prepare_show);
            aside::show(window)?;
            // macOS tells a window that comes on the screen where the real pointer is.
            window_park(window, cx);
        }
        _ => return Err("show takes aside or nothing".to_owned()),
    }
    Ok(Value::Null)
}

fn execute_key(key: &str, window: &mut Window, cx: &mut App) -> Result<Value, String> {
    let keystroke = gpui::Keystroke::parse(key).map_err(|error| error.to_string())?;
    let handled = window.dispatch_keystroke(keystroke.clone(), cx);
    // A button takes the press as the key comes up, which the keystroke alone never does.
    window.dispatch_event(PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }), cx);
    Ok(json!({"handled": handled}))
}

fn execute_reduce_motion(state: &str, cx: &mut App) -> Result<Value, String> {
    match state {
        "on" => cx.set_reduce_motion(true),
        "off" => cx.set_reduce_motion(false),
        _ => return Err("reduce-motion takes on or off".into()),
    }
    Ok(Value::Null)
}

/// Moves the pointer to the point of words `move X Y`, and answers the id of the hover the move
/// started, null where it started none.
fn execute_move(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    // A later layout can start another hover under the stationary pointer.
    let before = dashboard.read(cx).hover_timings.started();
    let mut answer = pointer(words, window, cx)?;
    let after = dashboard.read(cx).hover_timings.started();
    answer["hover_id"] = json!((after != before).then_some(after));
    Ok(answer)
}

fn execute_inspect(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let second = word(words, 1)?
        .parse::<u64>()
        .map_err(|error| error.to_string())?;

    dashboard.update(cx, |dashboard, cx| dashboard.inspect(second, cx));
    Ok(Value::Null)
}

fn execute_time_menu(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let page = dashboard.read(cx);
    if matches!(word(words, 1)?, "menu" | "input")
        && (page.settings.open || page.inspecting_processes())
    {
        return Err("this page has no time picker".into());
    }
    match word(words, 1)? {
        "menu" if words.len() == 2 => {
            if !dashboard.read(cx).native.time_menu_open {
                dashboard.update(cx, LiveDashboard::toggle_time_menu);
            }
            let page = dashboard.read(cx);
            let error = page
                .native
                .navigation
                .as_ref()
                .and_then(|navigation| navigation.error.as_ref());
            let choices = page.board_range_choices(cx);
            let rows = choices.rows.iter();
            let rows: Vec<_> = rows.map(|row| [&row.name, &row.aside]).collect();
            return Ok(json!({
                "error": error,
                "hint": choices.refused,
                "choices": rows,
                "chosen": choices.chosen,
            }));
        }
        "input" if words.len() > 2 => {
            use gpui::Focusable;
            let navigation = page
                .native
                .navigation
                .as_ref()
                .filter(|_| page.native.time_menu_open)
                .ok_or("open the time menu first")?;
            let field = navigation.field.clone();
            let text = words[2..].join(" ");
            if text.len() > crate::native_text::TEXT_BYTES_MAX {
                return Err("local time is too long".into());
            }
            window.focus(&field.focus_handle(cx), cx);
            field.update(cx, |field, cx| {
                field.replace(&text, window, cx);
            });
        }
        _ => return Err("invalid time menu arguments".into()),
    }
    Ok(Value::Null)
}

fn execute_range(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let asked = word(words, 1)?;
    let step = Move::ALL.into_iter().find(|step| step.word() == asked);
    if let Some(step) = step {
        return execute_move_in_time(step, dashboard, cx);
    }
    match asked {
        "menu" | "input" => return execute_time_menu(words, dashboard, window, cx),
        _ => {
            let seconds = range_word(words)?;
            dashboard.update(cx, |dashboard, cx| dashboard.follow_seconds(seconds, cx));
        }
    }

    Ok(Value::Null)
}

/// Makes `step` as its button and key on a board do, and refuses where they do nothing, so a
/// caller never takes an unchanged range for a moved one.
fn execute_move_in_time(
    step: Move,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let page = dashboard.read(cx);
    if !page.board_shown() {
        return Err("only a board moves through time so".into());
    }
    if !page.time_move_leads(step) {
        return Err(format!("{} leads nowhere from here", step.word()));
    }
    dashboard.update(cx, |page, cx| page.time_move(step, cx));

    Ok(Value::Null)
}

/// The seconds of the range `words` give in minutes, up to the longest a recording keeps.
fn range_word(words: &[&str]) -> Result<u64, String> {
    let longest = recording_files::retention::RetentionPeriod::SECONDS_MAX / 60;
    let minutes: u64 = word(words, 1)?
        .parse()
        .map_err(|error: std::num::ParseIntError| error.to_string())?;
    if !(1..=longest).contains(&minutes) {
        return Err(format!("range must be 1..{longest} minutes"));
    }

    Ok(minutes * 60)
}

const HELP: &[&str] = &[
    "profile-cycle",
    "profile-navigate ROUTE",
    "profile-range MINUTES",
    "profile-hold SECOND",
    "profile-scroll X Y DELTA_Y",
    "profile-resume",
    "reduce-motion on|off",
    "range MINUTES",
    "range menu",
    "range input YYYY-MM-DD HH:MM:SS [±HHMM]",
    "range input WORDS",
    "range back|forward|earlier|later|narrower|wider",
    "strip start SECOND|end SECOND|move SIGNED_SECONDS|pick FIRST_SECOND LAST_SECOND|center SECOND",
    "edit begin|done|cancel|undo|reset",
    "edit add|remove|focus GRAPH_ID|apps",
    "edit drag|hold GRAPH_ID|apps COLUMN ROW",
    "edit size GRAPH_ID|apps COLUMNS ROWS",
    "condense average|busiest|highest",
    "part processor|memory|power|disk|network|graphics|temperature",
    "happened PLACE",
    "state",
    "page",
    "chart PANEL_ID",
    "hovers",
    "show [aside]",
    "close",
    "dashboard PATH",
    "minimize",
    "navigate ROUTE",
    "inspect SECOND",
    "live",
    "drag-range PANEL_ID FROM_SECOND TO_SECOND",
    "hold SECOND",
    "hold-highest ROW_NAME",
    "hover PANEL_ID SECOND [HEIGHT_PERCENT] | hover none",
    "list apps|programs|processes",
    "open-app APP_KEY",
    "open-program PROGRAM_KEY",
    "open-recording PATH",
    "process find|apps|graphs|results|whole-range|retry",
    "process details",
    "process follow|open PROCESS_KEY",
    "process search [TEXT]",
    "retention less|more|minutes|hours|days",
    "retry-recording",
    "search-apps [TEXT]",
    "settings",
    "single-out APP_KEY|PROCESS_KEY|none",
    "table PANEL_ID|none",
    "sort-apps app|cpu|memory|disk|power|processes|pid",
    "step back|forward",
    "resize WIDTH HEIGHT",
    "move X Y",
    "click X Y",
    "double-click X Y",
    "drag X Y TO_X TO_Y [hold]",
    "drag-on X Y",
    "release X Y",
    "scroll X Y DELTA_Y",
    "scroll-x X Y DELTA_X",
    "exit X Y",
    "key KEYSTROKE",
    "type TEXT",
    "controls [TEXT]",
    "press NAME | press #PLACE",
    "accessibility increment|decrement TITLE",
    "menu-bar [click|pick TITLE|capture PATH]",
    "main-menu [pick TITLE]",
    "open-panel [cancel]",
    "reopen",
    "full-screen on|off",
    "zoom",
    "motion start|stop",
    "wait",
    "screenshot PATH [at-once]",
    "capture PATH",
    "film start PATH|stop",
    "quit",
];

/// Pointer input at window coordinates in points, as the platform would deliver it.
fn pointer(words: &[&str], window: &mut Window, cx: &mut App) -> Result<Value, String> {
    let action = words.first().copied().unwrap_or("");
    if !matches!(
        action,
        "move" | "click" | "double-click" | "scroll" | "scroll-x" | "exit"
    ) {
        return Err(format!("unknown command {action:?}; try help"));
    }

    let position = point(px(number(words, 1)?), px(number(words, 2)?));
    let modifiers = Modifiers::default();
    let event = match action {
        "click" => return Ok(click(position, 1, window, cx)),
        "double-click" => {
            let handled = [1, 2].map(|count| click(position, count, window, cx));
            return Ok(json!({"handled": handled.contains(&json!({"handled": true}))}));
        }
        "exit" => PlatformInput::MouseExited(gpui::MouseExitEvent {
            position,
            pressed_button: None,
            modifiers,
        }),
        "scroll" => scroll_vertical(words)?,
        "scroll-x" => PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(point(px(-number(words, 3)?), px(0.0))),
            modifiers,
            touch_phase: gpui::TouchPhase::Moved,
        }),
        _ => PlatformInput::MouseMove(gpui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        }),
    };

    Ok(json!({"handled": !window.dispatch_event(event, cx).propagate}))
}

/// A scroll wheel's move of `DELTA_Y` points down at the point `X Y` of words `_ X Y DELTA_Y`.
fn scroll_vertical(words: &[&str]) -> Result<PlatformInput, String> {
    Ok(PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
        position: point(px(number(words, 1)?), px(number(words, 2)?)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-number(words, 3)?))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    }))
}

/// Picks the part of the Mac called `name` as a press on it does, in the Simple page's list or in
/// Where it went on a dashboard.
fn execute_part(
    name: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let page = dashboard.read(cx);
    let simple = page.simple_shown();
    if !simple && page.flow_part().is_none() {
        return Err("the page shown lists no parts of the Mac".into());
    }
    let parts = Part::ALL.into_iter();
    let parts: Vec<_> = parts
        .filter(|part| simple || part.column().is_some())
        .collect();
    let mut listed = parts.iter();
    let Some(&part) = listed.find(|part| part.name().eq_ignore_ascii_case(name)) else {
        let names: Vec<_> = parts.iter().map(|part| part.name()).collect();
        return Err(format!("the page lists {}, not {name}", names.join(", ")));
    };
    dashboard.update(cx, |page, cx| {
        if simple {
            page.simple_pick(part, cx);
        } else {
            page.flow_pick(part, cx);
        }
    });

    Ok(Value::Null)
}

/// Shows the stretch in place `place` of What happened in every graph, as a press on it does.
fn execute_happened(
    place: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let place: usize = place
        .parse()
        .map_err(|_| format!("{place} is no place in a list"))?;
    let page = dashboard.read(cx);
    let list = if page.happened_charts().is_empty() {
        None
    } else {
        page.happened_list()
    };
    let list = list.ok_or("the page shown does not list what happened, or still reads it")?;
    let count = list.len();
    let happening = list.into_iter().nth(place);
    let happening = happening.ok_or_else(|| format!("the list has {count} entries, from 0"))?;
    dashboard.update(cx, |page, cx| page.happened_show(&happening.seconds, cx));
    Ok(Value::Null)
}

/// Drags the strip of the whole recording as the pointer does: one end of the range or the range
/// itself, or a stretch beside it. Refuses a press that would take hold of another part.
fn execute_strip(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let second = |index| -> Result<u64, String> {
        word(words, index)?
            .parse()
            .map_err(|_| "expected a Unix second".to_owned())
    };
    let pull = match word(words, 1)? {
        "start" => StripPull::Start(second(2)?),
        "end" => StripPull::End(second(2)?),
        "move" => StripPull::Range(
            word(words, 2)?
                .parse()
                .map_err(|_| "expected a signed offset in seconds")?,
        ),
        "pick" => StripPull::Pick(second(2)?, second(3)?),
        "center" => StripPull::Center(second(2)?),
        other => {
            return Err(format!(
                "strip takes start, end, move, pick or center, not {other}"
            ));
        }
    };
    let [from, to] = dashboard.read(cx).strip_pull(pull)?;

    Ok(drag_between(from, to, window, cx))
}

/// Drags from one point of the words `drag X Y TO_X TO_Y` to the other, and with `hold` after them
/// leaves the button down there.
fn drag(words: &[&str], window: &mut Window, cx: &mut App) -> Result<Value, String> {
    let from = point(px(number(words, 1)?), px(number(words, 2)?));
    let to = point(px(number(words, 3)?), px(number(words, 4)?));

    match words.get(5) {
        None => Ok(drag_between(from, to, window, cx)),
        Some(&"hold") => Ok(json!({"handled": drag_hold(from, to, window, cx)})),
        Some(other) => Err(format!("drag takes hold after its points, not {other}")),
    }
}

/// Moves the pointer with the button down, as a drag begun before goes on.
fn drag_on(words: &[&str], window: &mut Window, cx: &mut App) -> Result<Value, String> {
    let to = PlatformInput::MouseMove(gpui::MouseMoveEvent {
        position: point(px(number(words, 1)?), px(number(words, 2)?)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    Ok(json!({"handled": drag_events([to], window, cx)}))
}

/// Lets the button go at a point.
fn drag_release(words: &[&str], window: &mut Window, cx: &mut App) -> Result<Value, String> {
    let release = PlatformInput::MouseUp(gpui::MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(number(words, 1)?), px(number(words, 2)?)),
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    Ok(json!({"handled": drag_events([release], window, cx)}))
}

/// Presses at one point, moves to another with the button down, and releases there.
fn drag_between(
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> Value {
    let held = drag_hold(from, to, window, cx);
    let release = PlatformInput::MouseUp(gpui::MouseUpEvent {
        button: MouseButton::Left,
        position: to,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    json!({"handled": drag_events([release], window, cx) || held})
}

/// Presses at one point and moves to another with the button down, which stays down. Whether the
/// window took any of it.
fn drag_hold(
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let modifiers = Modifiers::default();
    let events = [
        PlatformInput::MouseDown(gpui::MouseDownEvent {
            button: MouseButton::Left,
            position: from,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        PlatformInput::MouseMove(gpui::MouseMoveEvent {
            position: to,
            pressed_button: Some(MouseButton::Left),
            modifiers,
        }),
    ];
    drag_events(events, window, cx)
}

fn drag_events<const COUNT: usize>(
    events: [PlatformInput; COUNT],
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let mut handled = false;
    for event in events {
        // A press can add what hears the pointer from then on, which a frame puts in place.
        handled |= !window.dispatch_event(event, cx).propagate;
        window.draw(cx).clear(cx);
    }
    handled
}

/// Types the rest of `line`, one key after another, into whatever has the keyboard. Refuses where
/// a key does nothing, since the text would then stand in no field.
fn type_text(line: &str, window: &mut Window, cx: &mut App) -> Result<Value, String> {
    let text = line.strip_prefix("type ").unwrap_or("");
    if text.is_empty() {
        return Err("type needs the text".into());
    }

    for character in text.chars() {
        let key = if character == ' ' {
            "space".into()
        } else {
            character.to_lowercase().to_string()
        };
        let keystroke = gpui::Keystroke {
            modifiers: Modifiers {
                shift: character.is_uppercase(),
                ..Modifiers::default()
            },
            key,
            key_char: Some(character.to_string()),
        };
        if !window.dispatch_keystroke(keystroke, cx) {
            return Err(format!("nothing takes the key {character:?}"));
        }
        // A key can move the keyboard, and only a frame hands it to the next field.
        window.draw(cx).clear(cx);
    }
    Ok(Value::Null)
}

/// Moves the pointer to a point, presses there and releases, as the press number `click_count` of
/// those made in a row.
fn click(
    position: gpui::Point<gpui::Pixels>,
    click_count: usize,
    window: &mut Window,
    cx: &mut App,
) -> Value {
    let modifiers = Modifiers::default();
    let events = [
        PlatformInput::MouseMove(gpui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        }),
        PlatformInput::MouseDown(gpui::MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count,
            first_mouse: false,
        }),
        PlatformInput::MouseUp(gpui::MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count,
        }),
    ];

    let mut handled = false;
    for event in events {
        handled |= !window.dispatch_event(event, cx).propagate;
    }
    json!({"handled": handled})
}

fn navigate(route: &str, dashboard: &Entity<LiveDashboard>, cx: &mut App) -> Result<Value, String> {
    route_known(route)?;

    dashboard.update(cx, |dashboard, cx| dashboard.navigate(route, cx));
    Ok(Value::Null)
}

fn route_known(route: &str) -> Result<(), String> {
    if !ROUTES.iter().any(|(known, _)| *known == route) {
        let known: Vec<&str> = ROUTES.iter().map(|(known, _)| *known).collect();
        let known = known.join(", ");
        return Err(format!("unknown route {route:?}, the pages are {known}"));
    }

    Ok(())
}

fn state(dashboard: &LiveDashboard, window: &Window, cx: &App) -> Value {
    let viewport = window.viewport_size();

    json!({
        "route": dashboard.request.route,
        "files_work": dashboard.files_work_report(),
        "resume": dashboard.resume_metrics.result(),
        "settings_open": dashboard.settings.open,
        "window_visible": window.is_visible(),
        "window_active": window.is_window_active(),
        "full_screen": window.is_fullscreen(),
        "requested_second": dashboard.request.second,
        "selected_second": dashboard.shown_second(),
        "status": dashboard.status(),
        "recorder_pid": crate::live_launch::collector_pid(cx),
        "recording_status": crate::live_launch::collector_status(cx),
        "error": dashboard.page_error(cx),
        "hover_second": dashboard.chart_hover.as_ref().map(|hover| hover.second),
        "target_second": dashboard.reading_target().map(|target| target.second),
        "viewport": {"width": f32::from(viewport.width), "height": f32::from(viewport.height)},
        "scale": window.scale_factor(),
        "screen_buffers": crate::live_launch::screen_buffers(window)
            .map_or_else(Value::from, Value::from),
        "scroll": f32::from(dashboard.list.logical_scroll_top().offset_in_item),
        "renders": dashboard.renders,
        "plots": dashboard.plots.report(cx.background_executor().now()),
        "reduce_motion": crate::live_plot::motion_reduced(cx),
    })
}

fn word<'a>(words: &[&'a str], index: usize) -> Result<&'a str, String> {
    words
        .get(index)
        .copied()
        .ok_or_else(|| format!("{} needs argument {index}", words.first().unwrap_or(&"")))
}

fn number(words: &[&str], index: usize) -> Result<f32, String> {
    let value = word(words, index)?
        .parse::<f32>()
        .map_err(|error| format!("argument {index}: {error}"))?;
    if !value.is_finite() {
        return Err(format!("argument {index} is not a finite number"));
    }
    Ok(value)
}

#[path = "control_actions.rs"]
mod actions;
#[path = "control_aside.rs"]
mod aside;
#[path = "control_capture.rs"]
mod capture;

#[path = "control_edit.rs"]
mod edit;
#[path = "control_headless.rs"]
pub mod headless;
#[path = "control_installed.rs"]
pub mod installed;

#[path = "control_macos.rs"]
mod macos;

#[path = "control_film.rs"]
mod film;
#[path = "control_motion.rs"]
mod motion;
#[path = "control_page.rs"]
pub(crate) mod page;

#[path = "control_tree.rs"]
mod tree;

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
