//! Reviewable source decisions from translation of the requested entry.
//! A note describes code that was generated. Reaching that code, or observing
//! a difference from another compiler, depends on the inputs of a particular
//! invocation. Keep these separate from live descriptor admission.

use super::NativeTranslation;
use crate::native_dxil::{GroupRefinement, PhiRefinement};

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceNote {
    /// The source leaves this incoming value unspecified and it may be read.
    UndefPhi(PhiRefinement),
    /// A derivative or implicit sample evaluated across a wider quad.
    FragmentGradient(crate::native_dxil::FragmentGradient),
    /// Returning lanes also participate in this shared barrier.
    PaddedBarrier { block: usize, instruction: usize },
    /// Potential paths in the source. The emitted Metal code adds ordering.
    /// Either direction may be infeasible for a particular dispatch.
    UavOrdering {
        may_signal_without_device_fence: bool,
        may_observe_without_device_fence: bool,
    },
    /// Plain stores to the same shared word use atomic storage.
    SerializedStores { allocation: usize },
    /// The source did not initialize this shared word.
    UnspecifiedSharedWord {
        allocation: usize,
        word: u32,
        bits: u32,
    },
    /// These render target bits select blend equations that consume an
    /// undeclared source alpha. The linked entry supplies positive zero.
    UnspecifiedBlendAlpha { targets: u8 },
    /// These R32_UINT targets receive the raw float32 red bits.
    FloatBitsToUint { targets: u8 },
    /// These declared RGBA lanes may have no store on a surviving
    /// return. Only such lanes on those paths receive the specified word.
    UnwrittenColor { slot: u8, mask: u8, bits: u32 },
    /// The standalone integer mask transports all specified float lanes as
    /// unsigned words. This does not identify an attachment format.
    StandaloneFloatBitsToUint { slot: u8, mask: u8 },
}

impl SourceNote {
    /// Stable JSON category for counting affected requests once per kind.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UndefPhi(_) => "undef_phi",
            Self::FragmentGradient(_) => "fragment_gradient",
            Self::PaddedBarrier { .. } => "padded_barrier",
            Self::UavOrdering { .. } => "uav_ordering",
            Self::SerializedStores { .. } => "serialized_stores",
            Self::UnspecifiedSharedWord { .. } => "unspecified_shared_word",
            Self::UnspecifiedBlendAlpha { .. } => "unspecified_blend_alpha",
            Self::FloatBitsToUint { .. } => "float_bits_to_uint",
            Self::UnwrittenColor { .. } => "unwritten_color",
            Self::StandaloneFloatBitsToUint { .. } => "standalone_float_bits_to_uint",
        }
    }
}

impl From<GroupRefinement> for SourceNote {
    fn from(value: GroupRefinement) -> Self {
        match value {
            GroupRefinement::PaddedBarrier { block, instruction } => {
                Self::PaddedBarrier { block, instruction }
            }
            GroupRefinement::SerializedStores { allocation } => {
                Self::SerializedStores { allocation }
            }
            GroupRefinement::UnspecifiedSharedWord { allocation, word } => {
                Self::UnspecifiedSharedWord {
                    allocation,
                    word,
                    bits: 0,
                }
            }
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
        notes.extend(self.group_refinements.iter().copied().map(SourceNote::from));
        notes.extend(
            self.fragment_gradients
                .iter()
                .copied()
                .map(SourceNote::FragmentGradient),
        );
        let ordering = self.uav_ordering;
        if ordering.may_signal_without_device_fence || ordering.may_observe_without_device_fence {
            notes.push(SourceNote::UavOrdering {
                may_signal_without_device_fence: ordering.may_signal_without_device_fence,
                may_observe_without_device_fence: ordering.may_observe_without_device_fence,
            });
        }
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
            for (slot, mask) in outputs.possibly_unwritten.iter().copied().enumerate() {
                unwritten_color(&mut notes, slot, mask);
            }
        }
        if let crate::StageInfo::StandaloneFragment { outputs, .. }
        | crate::StageInfo::OrderedStandaloneFragment { outputs, .. } = &self.reflection.info
        {
            for (slot, color) in outputs.colors.iter().enumerate() {
                unwritten_color(&mut notes, slot, outputs.possibly_unwritten[slot]);
                if let Some(c) = color.filter(|_| outputs.float_bits_to_uint & (1 << slot) != 0) {
                    notes.push(SourceNote::StandaloneFloatBitsToUint {
                        slot: slot as u8,
                        mask: c.mask,
                    });
                }
            }
        }
        notes
    }
}

fn unwritten_color(notes: &mut Vec<SourceNote>, slot: usize, mask: u8) {
    if mask != 0 {
        notes.push(SourceNote::UnwrittenColor {
            slot: slot as u8,
            mask,
            bits: 0,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_choices_keep_their_coordinates_and_exact_bits() {
        let cases = [
            (
                GroupRefinement::PaddedBarrier {
                    block: 2,
                    instruction: 3,
                },
                serde_json::json!({"kind":"padded_barrier","block":2,"instruction":3}),
            ),
            (
                GroupRefinement::SerializedStores { allocation: 1 },
                serde_json::json!({"kind":"serialized_stores","allocation":1}),
            ),
            (
                GroupRefinement::UnspecifiedSharedWord {
                    allocation: 4,
                    word: 9,
                },
                serde_json::json!({"kind":"unspecified_shared_word","allocation":4,"word":9,"bits":0}),
            ),
        ];
        for (choice, expected) in cases {
            let note = SourceNote::from(choice);
            assert_eq!(note.kind(), expected["kind"]);
            assert_eq!(serde_json::to_value(note).unwrap(), expected);
        }
    }
}
