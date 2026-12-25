//! A film of the window as macOS shows it, one picture for each time the screen changed. It is
//! taken beside the window's own thread, so it also holds the frames in which that thread was busy.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gpui::{App, Global, Window};
use image::RgbaImage;
use serde_json::{Value, json};

use super::{capture, word};

/// The longest a film runs.
const FILM_MAX: Duration = Duration::from_secs(20);
/// How many pictures wait for a writer before the camera waits for one.
const WAITING_MAX: usize = 4;
const WRITERS: usize = 3;
/// How much smaller than the window a picture is, so the writers keep up with the screen.
const SHRINK: usize = 2;

/// The film being taken.
#[derive(Default)]
struct Filming(Option<Film>);

impl Global for Filming {}

struct Film {
    ends: Arc<AtomicBool>,
    camera: JoinHandle<Result<Value, String>>,
    writers: Vec<JoinHandle<Result<(), String>>>,
}

/// A picture and the file it goes to.
type Frame = (PathBuf, RgbaImage);

pub(super) fn execute(words: &[&str], window: &Window, cx: &mut App) -> Result<Value, String> {
    match word(words, 1)? {
        "start" => start(window, word(words, 2)?, cx),
        "stop" => stop(cx),
        other => Err(format!("film takes start PATH or stop, not {other}")),
    }
}

/// Begins a film of `window`, whose pictures go to the folder `path`.
fn start(window: &Window, path: &str, cx: &mut App) -> Result<Value, String> {
    let filming = &mut cx.default_global::<Filming>().0;
    if filming.is_some() {
        return Err("a film is under way; film stop ends it".into());
    }
    let number = capture::window_number(window)?;
    let folder = PathBuf::from(path);
    std::fs::create_dir_all(&folder).map_err(|error| format!("{path}: {error}"))?;

    let ends = Arc::new(AtomicBool::new(false));
    let mut writers = Vec::with_capacity(WRITERS);
    let mut to_write = Vec::with_capacity(WRITERS);
    for _ in 0..WRITERS {
        let (frames, waiting) = sync_channel(WAITING_MAX);
        to_write.push(frames);
        writers.push(thread::spawn(move || write(&waiting)));
    }
    let end = Arc::clone(&ends);
    let camera = thread::spawn(move || film(number, &folder, (&to_write, &end)));
    *filming = Some(Film {
        ends,
        camera,
        writers,
    });
    Ok(Value::Null)
}

/// Ends the film, waits until its pictures are written, and says how many there are.
fn stop(cx: &mut App) -> Result<Value, String> {
    let film = cx.default_global::<Filming>().0.take();
    let film = film.ok_or("no film is under way; film start PATH begins one")?;
    film.ends.store(true, Ordering::Relaxed);
    let filmed = film.camera.join().map_err(|_| "the camera died")?;
    for writer in film.writers {
        writer.join().map_err(|_| "a writer died")??;
    }
    filmed
}

fn film(
    number: u32,
    folder: &Path,
    (writers, ends): (&[SyncSender<Frame>], &AtomicBool),
) -> Result<Value, String> {
    let begun = Instant::now();
    let mut last: Option<RgbaImage> = None;
    let (mut looks, mut pictures) = (0_usize, 0_usize);
    while begun.elapsed() < FILM_MAX && !ends.load(Ordering::Relaxed) {
        let at = begun.elapsed().as_millis();
        let picture = capture::window_picture(number).ok_or("macOS gave no picture")?;
        let picture = capture::pixels(&picture, SHRINK)?;
        looks += 1;
        if last.as_ref() == Some(&picture) {
            continue;
        }
        last = Some(picture.clone());
        let file = folder.join(format!("{pictures:04}-{at}ms.png"));
        let writer = &writers[pictures % writers.len()];
        writer
            .send((file, picture))
            .map_err(|_| "a writer stopped")?;
        pictures += 1;
    }

    let seconds = begun.elapsed().as_secs_f64();
    Ok(json!({"pictures": pictures, "looks": looks, "seconds": seconds}))
}

fn write(waiting: &Receiver<Frame>) -> Result<(), String> {
    for (file, picture) in waiting {
        let saved = picture.save(&file);
        saved.map_err(|error| format!("{}: {error}", file.display()))?;
    }
    Ok(())
}
