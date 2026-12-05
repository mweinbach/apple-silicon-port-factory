//! The fixed-function inputs consumed by one pixel pipeline and the exact
//! interface of its specialized Metal entry. Slots always use SV_Target indices.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FragmentComponent {
    Float = 1,
    Uint = 2,
    Sint = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FragmentTarget {
    pub component: FragmentComponent,
    /// D3D RGBA bits required by storage *or* the blend equation. This can
    /// include alpha even on a single-channel attachment.
    pub mask: u8,
    /// Metal field width. A channel may be present solely to satisfy the
    /// attachment's vector type. Such padding must be outside `mask`.
    pub width: u8,
}

/// In a request, None is an unbound slot and Some with mask zero is a bound
/// but unobserved slot. The latter still participates in type checking.
pub type FragmentTargets = [Option<FragmentTarget>; 8];

impl FragmentTarget {
    pub(crate) fn valid(self) -> bool {
        (1..=4).contains(&self.width) && self.mask >> self.width == 0
    }
}

/// Two requests can have identical Metal fields yet accept different source
/// signatures. In particular R8_UINT and R32_UINT both use a scalar uint, and
/// a blend factor can require alpha even when alpha storage is masked off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FragmentProjection {
    pub colors: FragmentTargets,
    /// Slots whose live RGB equation reads alpha without storing alpha.
    pub blend_alpha_only: u8,
    /// Slots with precisely DXGI_FORMAT_R32_UINT storage.
    pub r32_uint: u8,
}

impl From<FragmentTargets> for FragmentProjection {
    fn from(colors: FragmentTargets) -> Self {
        Self {
            colors,
            ..Self::default()
        }
    }
}

impl FragmentProjection {
    /// Class mismatches are invalid even on a masked slot. A caller can
    /// distinguish those from a missing lane before attempting the link.
    pub fn accepts(&self, slot: usize, component: FragmentComponent) -> bool {
        self.colors.get(slot).copied().flatten().is_some_and(|t| {
            t.component == component
                || (component == FragmentComponent::Float
                    && t.component == FragmentComponent::Uint
                    && t.width == 1
                    && self.r32_uint & (1 << slot) != 0)
        })
    }

    /// Link one declared source register. An entirely undeclared register
    /// leaves its attachment untouched, regardless of the output write mask.
    /// Keep the declaration separate from the write proof. A conditional
    /// store of declared alpha has a different source rule from absent alpha.
    pub fn link_color(
        &self,
        outputs: &mut FragmentOutputs,
        slot: usize,
        component: FragmentComponent,
        declared: u8,
        available: u8,
    ) -> Result<(), String> {
        let Some(&target) = self.colors.get(slot) else {
            return Err(format!("invalid SV_Target{slot}"));
        };
        validate_slot(slot, target, self.blend_alpha_only, self.r32_uint)?;
        let Some(target) = target else { return Ok(()) };
        if !matches!(declared, 1 | 3 | 7 | 15) || available & !declared != 0 {
            return Err(format!("invalid SV_Target{slot} source masks"));
        }
        if outputs.colors[slot].is_some() {
            return Err(format!("duplicate SV_Target{slot}"));
        }
        if !self.accepts(slot, component) {
            return Err(format!(
                "SV_Target{slot} is {component:?}, attachment needs {:?}",
                target.component
            ));
        }
        if target.mask == 0 {
            return Ok(());
        }
        let bit = 1 << slot;
        let missing_alpha = self.blend_alpha_only & bit != 0 && declared & 8 == 0;
        let required = source_mask(target.mask, missing_alpha);
        if required & !available != 0 {
            return Err(format!(
                "SV_Target{slot} needs lanes {:#x} for writes and blending, available {available:#x}",
                target.mask
            ));
        }
        outputs.colors[slot] = Some(target);
        if missing_alpha {
            outputs.unspecified_alpha |= bit;
        }
        if component != target.component {
            outputs.float_bits_to_uint |= bit;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FragmentDepth {
    #[default]
    None = 0,
    Any = 1,
    LessEqual = 2,
    GreaterEqual = 3,
}

/// Adaptations of an unlinked pixel entry. Every declared channel is exposed.
/// This ABI makes no assumptions about attachment formats or blend equations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StandaloneOutputs {
    pub colors: FragmentTargets,
    pub depth: FragmentDepth,
    pub coverage: bool,
    /// Per-slot RGBA bits that may lack a store on a surviving return. On
    /// those paths the native entry supplies a zero word for that lane.
    pub possibly_unwritten: [u8; 8],
    /// Explicit integer slots receiving every original float32 register word
    /// as uint. No channel is narrowed or numerically converted.
    pub float_bits_to_uint: u8,
}

impl StandaloneOutputs {
    pub(crate) fn adapted(&self) -> bool {
        self.possibly_unwritten != [0; 8] || self.float_bits_to_uint != 0
    }

    pub(crate) fn valid_fields(&self) -> bool {
        self.colors.iter().enumerate().all(|(slot, target)| {
            let cast = self.float_bits_to_uint & (1 << slot) != 0;
            let missing = self.possibly_unwritten[slot];
            match target {
                None => !cast && missing == 0,
                Some(t) => {
                    t.valid()
                        && t.mask == (1 << t.width) - 1
                        && missing & !t.mask == 0
                        && (!cast || t.component == FragmentComponent::Uint)
                }
            }
        })
    }
}

/// Flat inputs required from the native ordered vertex ABI. The renderer
/// routes the physical layer and viewport separately from these raw values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OrderedFragmentInputs {
    pub layer: bool,
    pub viewport: bool,
    /// Splitting a draw must retain the original D3D primitive ID.
    pub primitive_base: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FragmentOutputs {
    /// Only emitted fields. Lanes outside the mask are unobservable padding.
    pub colors: FragmentTargets,
    pub depth: FragmentDepth,
    pub coverage: bool,
    /// Slot bits where the RGB equation consumes an undeclared source alpha.
    /// D3D leaves this value unspecified. The native entry exports +0.0 there.
    pub unspecified_alpha: u8,
    /// Slot bits where a float32 source exports its raw red bits to R32_UINT.
    /// This follows MSC's raw register interpretation.
    pub float_bits_to_uint: u8,
    /// Per-slot RGBA bits needed by the merger that a surviving path in the
    /// original DXIL may leave unwritten. Only those paths use the zero word.
    /// Excludes vector padding, masked stores and undeclared blend alpha.
    pub possibly_unwritten: [u8; 8],
}

impl FragmentOutputs {
    /// Original stores that must reach every surviving return. An unspecified
    /// blend input still appears in the emitted field's mask.
    pub(crate) fn source_mask(&self, slot: usize) -> u8 {
        let mask = self.colors[slot].map_or(0, |t| t.mask);
        source_mask(mask, self.unspecified_alpha & (1 << slot) != 0)
    }
}

fn source_mask(mask: u8, unspecified_alpha: bool) -> u8 {
    if unspecified_alpha {
        mask & !8
    } else {
        mask
    }
}

pub(crate) fn integer_mask(targets: &FragmentTargets) -> u8 {
    let mut mask = 0;
    for (i, target) in targets.iter().enumerate() {
        if target.is_some_and(|t| t.component != FragmentComponent::Float) {
            mask |= 1 << i;
        }
    }
    mask
}

pub(crate) fn validate_fields(
    colors: &FragmentTargets,
    blend_alpha_only: u8,
    r32_uint: u8,
) -> Result<(), String> {
    for (i, &color) in colors.iter().enumerate() {
        validate_slot(i, color, blend_alpha_only, r32_uint)?;
    }
    Ok(())
}

fn validate_slot(
    i: usize,
    color: Option<FragmentTarget>,
    blend_alpha_only: u8,
    r32_uint: u8,
) -> Result<(), String> {
    if color.is_some_and(|t| !t.valid()) {
        return Err("invalid native fragment lane mask or width".into());
    }
    if blend_alpha_only & (1 << i) != 0
        && !color.is_some_and(|t| {
            t.component == FragmentComponent::Float && t.mask & 8 != 0 && t.mask & 7 != 0
        })
    {
        return Err(format!("invalid blend alpha input for SV_Target{i}"));
    }
    if r32_uint & (1 << i) != 0
        && !color.is_some_and(|t| t.component == FragmentComponent::Uint && t.width == 1)
    {
        return Err(format!("invalid R32_UINT export for SV_Target{i}"));
    }
    Ok(())
}

pub(crate) fn validate(targets: &FragmentProjection, int_rt_mask: u8) -> Result<(), String> {
    validate_fields(&targets.colors, targets.blend_alpha_only, targets.r32_uint)?;
    if integer_mask(&targets.colors) != int_rt_mask {
        return Err("native fragment targets disagree with int_rt_mask".into());
    }
    Ok(())
}

/// Fixed encoding shared by request hashes, manifests, workers and cache entries.
pub(crate) fn encode(targets: &FragmentTargets) -> [u8; 24] {
    let mut bytes = [0; 24];
    for (field, target) in bytes.chunks_exact_mut(3).zip(targets) {
        if let Some(t) = target {
            field.copy_from_slice(&[t.component as u8, t.mask, t.width]);
        }
    }
    bytes
}
