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

    /// Link one declared source register. An entirely undeclared register
    /// leaves its attachment untouched, regardless of the output write mask.
    pub fn export(
        self,
        slot: u32,
        component: FragmentComponent,
        available: u8,
    ) -> Result<Option<Self>, String> {
        if !self.valid() {
            return Err(format!("invalid SV_Target{slot} mask or width"));
        }
        if self.component != component {
            return Err(format!(
                "SV_Target{slot} is {component:?}, attachment needs {:?}",
                self.component
            ));
        }
        if self.mask & !available != 0 {
            return Err(format!(
                "SV_Target{slot} needs lanes {:#x} for writes and blending, available {available:#x}",
                self.mask
            ));
        }
        Ok((self.mask != 0).then_some(self))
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FragmentOutputs {
    /// Only emitted fields. Lanes outside the mask are unobservable padding.
    pub colors: FragmentTargets,
    pub depth: FragmentDepth,
    pub coverage: bool,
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

pub(crate) fn validate(targets: &FragmentTargets, int_rt_mask: u8) -> Result<(), String> {
    if targets.iter().flatten().any(|t| !t.valid()) {
        return Err("invalid native fragment lane mask or width".into());
    }
    if integer_mask(targets) != int_rt_mask {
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
