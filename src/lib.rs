//! A vocal pitch editor. It captures a vocal from the host, finds the notes in it, lets you move
//! them around on a piano roll, and plays the result back in place of the original.

use nih_plug::prelude::*;
use std::sync::Arc;

pub mod analysis;
pub mod codec;
mod editor;
pub mod engine;
pub mod io;
pub mod midi;
pub mod model;
mod params;
pub mod render;
pub mod resample;
pub mod shared;
pub mod theory;
pub mod worker;

use engine::{Engine, Host};
use params::KieloParams;
use worker::Worker;

#[derive(Default)]
pub struct Kielo {
    params: Arc<KieloParams>,
    /// Both exist once the host has told us the sample rate.
    engine: Option<Engine>,
    worker: Option<Worker>,
    offline: bool,
}

impl Plugin for Kielo {
    const NAME: &'static str = "Kielo";
    const VENDOR: &'static str = "ColemanSWE";
    const URL: &'static str = env!("CARGO_PKG_HOMEPAGE");
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            ..AudioIOLayout::const_default()
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(1),
            ..AudioIOLayout::const_default()
        },
    ];

    const MIDI_INPUT: MidiConfig = MidiConfig::None;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        editor::create(self.params.clone())
    }

    fn initialize(&mut self, _: &AudioIOLayout, config: &BufferConfig, _: &mut impl InitContext<Self>) -> bool {
        self.offline = config.process_mode == ProcessMode::Offline;
        let engine = self.engine.get_or_insert_with(|| {
            let (worker, engine) = Worker::start(self.params.shared.clone());
            self.worker = Some(worker);
            engine
        });
        engine.set_sample_rate(config.sample_rate);
        true
    }

    fn reset(&mut self) {
        if let Some(engine) = &mut self.engine {
            engine.reset();
        }
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let Some(engine) = &mut self.engine else { return ProcessStatus::Normal };
        let standalone = context.plugin_api() == PluginApi::Standalone;
        let t = context.transport();
        let host = Host {
            // The standalone wrapper's transport always runs, so it says nothing.
            playing: t.playing && !standalone,
            position: t.pos_samples(),
            offline: self.offline,
            standalone,
            bypass: self.params.bypass.value(),
        };
        let shared = &self.params.shared;
        if let Some(tempo) = t.tempo.filter(|&t| t > 0.0) {
            shared.tempo.store(tempo);
            if let Some((seconds, beats)) = t.pos_seconds().zip(t.pos_beats()) {
                shared.first_beat.store(seconds - beats * 60.0 / tempo);
            }
        }
        if let Some((n, d)) = t.time_sig_numerator.zip(t.time_sig_denominator).filter(|s| s.0 > 0 && s.1 > 0) {
            shared.beats_per_bar.store(n as f32 * 4.0 / d as f32, std::sync::atomic::Ordering::Relaxed);
        }
        engine.process(buffer.as_slice(), host);
        // Hosts may stop calling us when it's quiet, but our own playback starts from silence.
        ProcessStatus::KeepAlive
    }
}

impl ClapPlugin for Kielo {
    const CLAP_ID: &'static str = "com.colemanswe.kielo";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Correct a vocal's pitch by hand on a piano roll");
    const CLAP_MANUAL_URL: Option<&'static str> = Some(Self::URL);
    const CLAP_SUPPORT_URL: Option<&'static str> = Some("https://github.com/ColemanSWE/kielo/issues");
    const CLAP_FEATURES: &'static [ClapFeature] =
        &[ClapFeature::AudioEffect, ClapFeature::Stereo, ClapFeature::Mono, ClapFeature::PitchCorrection];
}

impl Vst3Plugin for Kielo {
    const VST3_CLASS_ID: [u8; 16] = *b"KieloVocalEditor";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Fx, Vst3SubCategory::PitchShift];
}

nih_export_clap!(Kielo);
nih_export_vst3!(Kielo);
