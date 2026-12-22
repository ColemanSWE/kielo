//! The audio thread must never allocate or free. A counting global allocator checks `process` while
//! capturing, playing, receiving edits, comparing and auditioning.
//!
//! Release builds only (`cargo test --release`): in debug builds nih-plug installs its own
//! `assert_process_allocs` global allocator, and a crate can only have one.
#![cfg(not(debug_assertions))]

use pitch_correct::engine::Host;
use pitch_correct::shared::Shared;
use pitch_correct::worker::Worker;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Counting;

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    if WATCHING.with(|w| w.get()) {
        COUNT.with(|c| c.set(c.get() + 1));
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn audio_path_does_not_allocate() {
    let shared: Arc<Shared> = Arc::default();
    let (_worker, mut engine) = Worker::start(shared.clone());
    engine.set_sample_rate(48_000.0);
    let (mut l, mut r) = (vec![0.0f32; 700], vec![0.0f32; 700]);
    let mut block = |pos: Option<i64>, bypass: bool| {
        for (i, x) in l.iter_mut().enumerate() {
            let t = (pos.unwrap_or(0) + i as i64) as f32 / 48_000.0;
            *x = (1..6).map(|k| (std::f32::consts::TAU * 220.0 * k as f32 * t).sin() / k as f32).sum::<f32>() * 0.2;
        }
        r.copy_from_slice(&l);
        let mut channels = [&mut l[..], &mut r[..]];
        WATCHING.with(|w| w.set(true));
        engine.process(&mut channels, Host { playing: pos.is_some(), position: pos, bypass, ..Host::default() });
        WATCHING.with(|w| w.set(false));
    };

    shared.armed.store(true, SeqCst);
    for i in 0..100 {
        block(Some(i * 700), false);
    }
    block(None, false);
    let started = Instant::now();
    while shared.session().doc.clips.is_empty() {
        assert!(started.elapsed() < Duration::from_secs(20), "the capture never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Edits keep coming in while playing.
    for i in 0..400 {
        if i % 5 == 0 {
            shared.session().change(|doc| doc.clips[0].notes[0].shift += 0.01);
        }
        block(Some(i % 100 * 700), i % 60 > 40);
        std::thread::sleep(Duration::from_millis(3));
    }
    shared.play(0.1, None);
    for i in 0..50 {
        block(None, i > 25);
    }
    assert!(shared.audition.load(SeqCst), "should still have been playing");
    assert_eq!(COUNT.with(|c| c.get()), 0, "the audio thread allocated or freed memory");
}
