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
    /// These render target bits select blend equations that consume an
    /// undeclared source alpha. The linked entry supplies positive zero.
    UnspecifiedBlendAlpha { targets: u8 },
    /// These R32_UINT targets receive the raw float32 red bits.
    FloatBitsToUint { targets: u8 },
}

impl SourceNote {
    /// Stable JSON category for counting affected requests once per kind.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UndefPhi(_) => "undef_phi",
            Self::UnspecifiedBlendAlpha { .. } => "unspecified_blend_alpha",
            Self::FloatBitsToUint { .. } => "float_bits_to_uint",
        }
    }
}

impl NativeTranslation {
    /// Report from this exact translation, before any optional device build.
    /// An empty list gives no general guarantee of defined source behavior.
    pub fn source_notes(&self) -> Vec<SourceNote> {
        let mut notes: Vec<_> = self
            .phi_refinements
            .iter()
            .cloned()
            .map(SourceNote::UndefPhi)
            .collect();
        if let crate::StageInfo::LinkedFragment { outputs, .. } = &self.reflection.info {
            if outputs.unspecified_alpha != 0 {
                notes.push(SourceNote::UnspecifiedBlendAlpha {
                    targets: outputs.unspecified_alpha,
                });
            }
            if outputs.float_bits_to_uint != 0 {
                notes.push(SourceNote::FloatBitsToUint {
                    targets: outputs.float_bits_to_uint,
                });
            }
        }
        notes
    }
}
