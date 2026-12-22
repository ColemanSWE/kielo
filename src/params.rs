use crate::shared::Shared;
use nih_plug::prelude::*;
use nih_plug_egui::EguiState;
use std::sync::Arc;

/// Parameter IDs are what hosts save in projects. Never change them once the plugin has been used.
#[derive(Params)]
pub struct PitchCorrectParams {
    #[persist = "editor-state"]
    pub editor_state: Arc<EguiState>,

    /// The recordings and edits.
    #[persist = "project"]
    pub shared: Arc<Shared>,

    /// Hear the original instead of the edited vocal.
    #[id = "bypass"]
    pub bypass: BoolParam,
}

impl Default for PitchCorrectParams {
    fn default() -> Self {
        Self {
            editor_state: crate::editor::default_state(),
            shared: Arc::default(),
            bypass: BoolParam::new("Bypass", false).make_bypass(),
        }
    }
}
