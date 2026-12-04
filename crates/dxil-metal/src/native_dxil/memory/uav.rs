//! UAV properties are independent requirements. In particular the NVAPI
//! extension protocol overloads ordinary DXIL counter operations.
use super::super::{invalid, unsupported, Binding, ResourceAccess, ResourceKind as Kind, Result};
use crate::DescriptorRangeType as Class;

pub(in super::super) fn check(
    class: Class,
    kind: Kind,
    coherent: bool,
    counter: bool,
) -> Result<()> {
    check_shape(class, kind, coherent, counter)?;
    if counter {
        return Err(unsupported("structured UAV counter"));
    }
    if coherent {
        return Err(unsupported("UAV device coherence"));
    }
    Ok(())
}

fn check_shape(class: Class, kind: Kind, coherent: bool, counter: bool) -> Result<()> {
    if (coherent || counter) && class != Class::Uav {
        return Err(invalid("UAV properties on a non-UAV"));
    }
    if counter {
        let Kind::Structured { stride } = kind else {
            return Err(invalid("a UAV counter requires a structured buffer"));
        };
        // The driver interprets accesses through the registered NVAPI slot
        // as commands. The request carries no such registration, and DXIL
        // can strip every type and resource name. Decline ambiguous ordinary
        // buffers of the same size too. See UAV.md.
        if stride == 256 {
            return Err(unsupported(
                "256-byte counter UAV may encode NVAPI shader extensions (unknown extension slot)",
            ));
        }
        if !(4..=2048).contains(&stride) || stride % 4 != 0 {
            return Err(invalid("invalid counter structure stride"));
        }
    }
    if coherent
        && (counter
            || !matches!(
                kind,
                Kind::Raw
                    | Kind::Structured { .. }
                    | Kind::Texture2d { .. }
                    | Kind::Texture2dArray { .. }
            ))
    {
        return Err(unsupported("device coherence for this UAV kind"));
    }
    Ok(())
}

impl ResourceAccess {
    pub(crate) fn check_uav_requirements(&self) -> Result<()> {
        check_shape(self.class, self.kind, self.globally_coherent, self.counter)?;
        if self.counter && !matches!(self.binding, Binding::Table { .. } | Binding::Heap { .. }) {
            return Err(invalid("a UAV counter needs a descriptor slot"));
        }
        if self.globally_coherent
            && !matches!(
                self.binding,
                Binding::Root { .. } | Binding::Table { .. } | Binding::Heap { .. }
            )
        {
            return Err(invalid("device-coherent UAV needs a writable binding"));
        }
        Ok(())
    }
}
