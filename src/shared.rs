//! What the audio thread, the worker and the editor share.
//!
//! The document sits behind a lock that only the editor, the worker and the host's main thread
//! (saving and loading) take. The audio thread never waits for anyone: it reads atomics, and gets
//! finished audio from the worker through a queue.

use crate::model::{Clip, Document, SavedProject};
use nih_plug::params::persist::PersistentField;
use nih_plug::prelude::AtomicF32;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const MAX_UNDO: usize = 200;
const MESSAGE_TIME: Duration = Duration::from_secs(6);
/// `seek` when there's nothing to do.
pub const NO_SEEK: i64 = i64::MIN;

pub struct AtomicF64(AtomicU64);

impl AtomicF64 {
    pub fn new(x: f64) -> Self {
        Self(AtomicU64::new(x.to_bits()))
    }

    pub fn load(&self) -> f64 {
        f64::from_bits(self.0.load(Relaxed))
    }

    pub fn store(&self, x: f64) {
        self.0.store(x.to_bits(), Relaxed)
    }
}

/// The document and its history.
pub struct Session {
    pub doc: Document,
    undo: Vec<Document>,
    redo: Vec<Document>,
    revision: Arc<AtomicU64>,
}

impl Session {
    /// Call before a change that should be one step in the undo history, then
    /// [`touch`](Self::touch) after each change.
    pub fn checkpoint(&mut self) {
        self.undo.push(self.doc.clone());
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Say that the document changed, so it gets rendered.
    pub fn touch(&mut self) {
        self.revision.fetch_add(1, SeqCst);
    }

    /// Make one undoable change.
    pub fn change<T>(&mut self, f: impl FnOnce(&mut Document) -> T) -> T {
        self.checkpoint();
        let out = f(&mut self.doc);
        self.touch();
        out
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        if let Some(doc) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.doc, doc));
            self.touch();
        }
    }

    pub fn redo(&mut self) {
        if let Some(doc) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.doc, doc));
            self.touch();
        }
    }
}

/// What's being captured right now, for the editor to draw.
#[derive(Default)]
pub struct Live {
    pub start_s: f64,
    /// Loudest sample of every [`LIVE_STEP_S`](Self::STEP_S).
    pub peaks: Vec<f32>,
}

impl Live {
    pub const STEP_S: f64 = 0.02;
}

pub struct Shared {
    session: Mutex<Session>,
    /// Counts changes to the document.
    revision: Arc<AtomicU64>,
    /// The last revision the worker has sent to the audio thread.
    published: AtomicU64,
    pub live: Mutex<Live>,
    message: Mutex<Option<(Instant, String)>>,
    /// Song time to play once the latest edit has been rendered.
    preview: Mutex<Option<(f64, f64)>>,

    /// The host's sample rate.
    pub sample_rate: AtomicF32,
    /// Capture the next time the host plays.
    pub armed: AtomicBool,
    pub capturing: AtomicBool,

    // The host's transport.
    pub host_playing: AtomicBool,
    /// Where we are in the song, whoever is playing. Host samples.
    pub position: AtomicI64,
    pub tempo: AtomicF64,
    /// Song time of beat 0, in seconds.
    pub first_beat: AtomicF64,
    pub beats_per_bar: AtomicF32,

    // Our own playback, for when the host is stopped.
    pub audition: AtomicBool,
    /// Where to play from next, or [`NO_SEEK`].
    pub seek: AtomicI64,
    /// Where to stop.
    pub audition_end: AtomicI64,
}

impl Default for Shared {
    fn default() -> Self {
        let revision = Arc::new(AtomicU64::new(0));
        let session =
            Session { doc: Document::default(), undo: Vec::new(), redo: Vec::new(), revision: revision.clone() };
        Self {
            session: Mutex::new(session),
            revision,
            published: AtomicU64::new(0),
            live: Mutex::default(),
            message: Mutex::default(),
            preview: Mutex::default(),
            sample_rate: AtomicF32::new(48_000.0),
            armed: AtomicBool::new(false),
            capturing: AtomicBool::new(false),
            host_playing: AtomicBool::new(false),
            position: AtomicI64::new(0),
            tempo: AtomicF64::new(120.0),
            first_beat: AtomicF64::new(0.0),
            beats_per_bar: AtomicF32::new(4.0),
            audition: AtomicBool::new(false),
            seek: AtomicI64::new(NO_SEEK),
            audition_end: AtomicI64::new(i64::MAX),
        }
    }
}

/// Lock, also if another thread panicked while holding it: the data is still usable.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    pub fn session(&self) -> MutexGuard<'_, Session> {
        lock(&self.session)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(SeqCst)
    }

    /// Whether there are edits the audio thread doesn't have yet.
    pub fn is_pending(&self) -> bool {
        self.published.load(SeqCst) < self.revision()
    }

    pub fn set_published(&self, revision: u64) {
        self.published.store(revision, SeqCst);
    }

    /// Add a recording as one undoable step.
    pub fn add_clip(&self, clip: Clip) {
        self.session().change(|doc| doc.insert(clip));
    }

    /// Show something to the user for a while.
    pub fn notify(&self, text: impl Into<String>) {
        *lock(&self.message) = Some((Instant::now(), text.into()));
    }

    pub fn message(&self) -> Option<String> {
        lock(&self.message).as_ref().filter(|m| m.0.elapsed() < MESSAGE_TIME).map(|m| m.1.clone())
    }

    fn samples(&self, seconds: f64) -> i64 {
        (seconds * self.sample_rate.load(Relaxed) as f64).round() as i64
    }

    pub fn position_s(&self) -> f64 {
        self.position.load(Relaxed) as f64 / self.sample_rate.load(Relaxed) as f64
    }

    /// Play from `start` (and up to `end`) ourselves. Does nothing audible while the host plays.
    pub fn play(&self, start: f64, end: Option<f64>) {
        self.audition_end.store(end.map_or(i64::MAX, |e| self.samples(e)), SeqCst);
        self.seek.store(self.samples(start), SeqCst);
        self.audition.store(true, SeqCst);
    }

    pub fn stop(&self) {
        self.audition.store(false, SeqCst);
    }

    /// Move the playhead without starting to play.
    pub fn seek_to(&self, seconds: f64) {
        self.audition_end.store(i64::MAX, SeqCst);
        self.seek.store(self.samples(seconds), SeqCst);
    }

    /// Play a stretch as soon as the latest edit has been rendered.
    pub fn preview_when_ready(&self, start: f64, end: f64) {
        *lock(&self.preview) = Some((start, end));
    }

    pub fn take_preview(&self) -> Option<(f64, f64)> {
        lock(&self.preview).take()
    }
}

/// Saving and loading with the host's project.
impl PersistentField<'_, SavedProject> for Arc<Shared> {
    fn set(&self, saved: SavedProject) {
        // This can take a moment, so don't hold the lock for it.
        let doc = saved.open();
        let mut session = self.session();
        session.doc = doc;
        session.undo.clear();
        session.redo.clear();
        session.touch();
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&SavedProject) -> R,
    {
        let doc = self.session().doc.clone();
        f(&SavedProject::new(&doc))
    }
}
