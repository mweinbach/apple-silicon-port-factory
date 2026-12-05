//! The wire contract is carried alongside ordinary descriptor and push layouts.
//! A footprint describes one dereference. Its dynamic address may itself come
//! from a previous load, arbitrary integer math, or a device-produced table.

use super::{invalid, Error};
use serde::{Deserialize, Serialize};

/// Key in both ShaderTranslation::requirements and the cached reflection JSON.
pub const REQUIREMENT: &str = "physical_storage_buffer.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Representation {
    MetalBufferGpuAddressLe64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Residency {
    AllReachableBuffersUntilCompletion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bounds {
    CallerEnsuresValidAlignedAccess,
}

/// Physical accesses may alias one another subject to the original Vulkan
/// rules. This contract does not establish read/write coherence between a
/// direct Metal argument (possibly constant) and an indirect device address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectOverlap {
    NoConflictingWrites,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneKind {
    Bits16,
    Bits32,
    Bits64,
    Address64,
}

impl LaneKind {
    pub fn bytes(self) -> u32 {
        match self {
            Self::Bits16 => 2,
            Self::Bits32 => 4,
            Self::Bits64 | Self::Address64 => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lane {
    pub offset: u64,
    pub kind: LaneKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    pub direction: Direction,
    /// The original Aligned promise at the start of the transfer.
    pub alignment: u32,
    /// In byte order. Padding is never transferred.
    pub lanes: Vec<Lane>,
}

impl Access {
    pub(super) fn extent(&self) -> Result<u64, Error> {
        if !self.alignment.is_power_of_two() || self.lanes.is_empty() {
            return Err(invalid("missing lanes or invalid access alignment"));
        }
        let mut end = 0;
        for lane in &self.lanes {
            let n = lane.kind.bytes();
            if self.alignment < n || lane.offset % u64::from(n) != 0 || lane.offset < end {
                return Err(invalid("misaligned or overlapping physical lanes"));
            }
            end = lane
                .offset
                .checked_add(n.into())
                .ok_or_else(|| invalid("access extent overflow"))?;
        }
        Ok(end)
    }

    /// Check a concrete *dereference* relative to a live allocation. An address
    /// used as a base for further arithmetic need not itself be dereferenceable.
    pub fn checked_address(&self, base: u64, length: u64, offset: u64) -> Result<u64, Error> {
        let n = self.extent()?;
        if base == 0
            || base.checked_add(length).is_none()
            || !matches!(offset.checked_add(n), Some(end) if end <= length)
            || !(base + offset).is_multiple_of(self.alignment.into())
        {
            return Err(invalid("null, out-of-range or misaligned GPU address"));
        }
        Ok(base + offset)
    }
}

/// No new slots. Use the binding plan for all ordinary resources. Dynamic
/// ranges, aliasing, synchronization and resource lifetimes belong to the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddressRequirements {
    pub representation: Representation,
    pub residency: Residency,
    pub bounds: Bounds,
    pub direct_overlap: DirectOverlap,
    /// Static operations retained after entry selection and specialization.
    /// Multiple invocations and loop iterations can use different allocations.
    pub accesses: Vec<Access>,
}

impl AddressRequirements {
    pub(super) fn new(accesses: Vec<Access>) -> Self {
        Self {
            representation: Representation::MetalBufferGpuAddressLe64,
            residency: Residency::AllReachableBuffersUntilCompletion,
            bounds: Bounds::CallerEnsuresValidAlignedAccess,
            direct_overlap: DirectOverlap::NoConflictingWrites,
            accesses,
        }
    }

    /// Decode the value at REQUIREMENT. The caller must also account for all
    /// other keys, including unknown versions, before using a stage.
    pub fn parse(json: &str) -> Result<Self, Error> {
        let this: Self = serde_json::from_str(json).map_err(invalid)?;
        for access in &this.accesses {
            access.extent()?;
        }
        Ok(this)
    }
}

#[cfg(feature = "metal")]
pub use resident::ResidentBuffers;

#[cfg(feature = "metal")]
mod resident {
    use super::*;
    use objc2::{rc::Retained, runtime::ProtocolObject, Message};
    use objc2_metal::*;

    /// Keep this set alive until completion. Supply the full closure of buffers
    /// reachable through the shader's GPU addresses, including write targets.
    /// This adapter cannot infer the closure from CPU snapshots of GPU data.
    pub struct ResidentBuffers {
        set: Retained<ProtocolObject<dyn MTLResidencySet>>,
        // Hold the concrete resources for as long as the host keeps this set.
        _buffers: Vec<Retained<ProtocolObject<dyn MTLBuffer>>>,
    }

    impl ResidentBuffers {
        pub fn new(
            device: &ProtocolObject<dyn MTLDevice>,
            buffers: &[&ProtocolObject<dyn MTLBuffer>],
        ) -> Result<Self, Error> {
            let set = device
                .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
                .map_err(|e| Error::Load(format!("physical buffer residency: {e}")))?;
            for &buffer in buffers {
                if !std::ptr::eq(&*buffer.device(), device) || buffer.gpuAddress() == 0 {
                    return Err(invalid("foreign device or unaddressable Metal buffer"));
                }
                set.addAllocation(ProtocolObject::from_ref(buffer));
            }
            set.commit();
            Ok(Self {
                set,
                _buffers: buffers.iter().map(|&b| b.retain()).collect(),
            })
        }

        /// Validate a known access against a buffer included in this set.
        pub fn address(
            &self,
            buffer: &ProtocolObject<dyn MTLBuffer>,
            offset: u64,
            access: &Access,
        ) -> Result<u64, Error> {
            if !self
                .set
                .containsAllocation(ProtocolObject::from_ref(buffer))
            {
                return Err(invalid("buffer missing from the indirect residency set"));
            }
            access.checked_address(buffer.gpuAddress(), buffer.length() as u64, offset)
        }

        /// Call on each recording command buffer before the affected encoders.
        pub fn use_on(
            &self,
            commands: &ProtocolObject<dyn MTL4CommandBuffer>,
        ) -> Result<(), Error> {
            if !std::ptr::eq(&*self.set.device(), &*commands.device()) {
                return Err(invalid(
                    "command buffer belongs to a different Metal device",
                ));
            }
            commands.useResidencySet(&self.set);
            Ok(())
        }
    }
}
