use nih_plug::prelude::*;
use pitch_correct::PitchCorrect;

fn main() {
    nih_export_standalone::<PitchCorrect>();
}
