//! UAV properties are independent requirements. In particular the NVAPI
//! extension protocol overloads ordinary DXIL counter operations.
use super::super::{invalid, unsupported, ResourceKind as Kind, Result};
use crate::DescriptorRangeType as Class;

pub(in super::super) fn check(
    class: Class,
    kind: Kind,
    coherent: bool,
    counter: bool,
) -> Result<()> {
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
        return Err(unsupported("structured UAV counter"));
    }
    if coherent {
        return Err(unsupported("UAV device coherence"));
    }
    Ok(())
}
