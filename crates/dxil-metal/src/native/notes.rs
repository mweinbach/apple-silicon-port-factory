//! Reviewable source decisions from translation of the requested entry.
//! A note describes code that was generated. Reaching that code, or observing
//! a difference from another compiler, depends on the inputs of a particular
//! invocation. Keep these separate from live descriptor admission.

use super::NativeTranslation;
use crate::native_dxil::PhiRefinement;

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceNote {
    /// The source leaves this incoming value unspecified and it may be read.
    UndefPhi(PhiRefinement),
}

impl SourceNote {
    /// Stable JSON category for counting affected requests once per kind.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UndefPhi(_) => "undef_phi",
        }
    }
}

impl NativeTranslation {
    /// Report from this exact translation, before any optional device build.
    /// An empty list gives no general guarantee of defined source behavior.
    pub fn source_notes(&self) -> Vec<SourceNote> {
        self.phi_refinements
            .iter()
            .cloned()
            .map(SourceNote::UndefPhi)
            .collect()
    }
}
