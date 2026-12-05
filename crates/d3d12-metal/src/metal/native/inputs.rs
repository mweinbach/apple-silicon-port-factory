//! Fixed operands of a native operation. Only shader tables are resolved
//! from mutable slots. Render targets are the views the pass actually uses.
use super::{
    aliases::{Aliases, Mode},
    registry::{BufferAddress, Pins, RecordedResource, Registry},
};
use crate::metal::{cmdlist::TargetView, resource::Resource};

pub(in crate::metal) enum Input {
    Buffer(&'static str, BufferAddress, u64),
    Attachment {
        resource: RecordedResource,
        mip: u32,
        slices: (u32, u32),
        slot: u8,
        read_only: bool,
        accesses_storage: bool,
    },
}

impl Input {
    /// Also compare the registration. The caller can move a Resource and
    /// reuse its old address for a different, still-live attachment.
    pub(in crate::metal) fn same_attachment(&self, other: &Self) -> bool {
        let Self::Attachment {
            resource,
            mip,
            slices,
            slot,
            read_only,
            accesses_storage,
        } = self
        else {
            return false;
        };
        let Self::Attachment {
            resource: owner,
            mip: level,
            slices: layers,
            slot: index,
            read_only: read,
            accesses_storage: storage,
        } = other
        else {
            return false;
        };
        resource.same_registration(owner)
            && mip == level
            && slices == layers
            && slot == index
            && read_only == read
            && accesses_storage == storage
    }

    pub(in crate::metal) fn buffer(
        name: &'static str,
        address: impl Into<BufferAddress>,
        bytes: u64,
    ) -> Self {
        Self::Buffer(name, address.into().fixed(), bytes)
    }

    pub(in crate::metal) fn attachment(
        r: &Resource,
        view: &TargetView,
        slot: u8,
        read_only: bool,
        transient: bool,
    ) -> Result<Self, String> {
        let resource = r
            .native
            .as_ref()
            .ok_or("unregistered native attachment")?
            .recorded();
        let mip = u32::from(view.mip);
        // All W planes of a volume mip are one D3D subresource. The
        // shader view validator uses array slice zero for that subresource.
        let volume = r.desc.Dimension == crate::types::dim::TEXTURE3D;
        let count = if volume {
            r.desc.depth().checked_shr(mip).unwrap_or(0).max(1)
        } else {
            r.desc.array_size()
        };
        if mip >= r.desc.mip_levels()
            || view.slices == 0
            || view
                .first_slice
                .checked_add(view.slices)
                .is_none_or(|end| end > count)
        {
            return Err("invalid native attachment subresources".into());
        }
        Ok(Self::Attachment {
            resource,
            mip,
            slices: if volume {
                (0, 1)
            } else {
                (view.first_slice, view.slices)
            },
            slot,
            read_only,
            accesses_storage: !transient,
        })
    }

    pub(super) fn admit(
        &self,
        live: &Registry,
        keep: &mut Pins,
        aliases: &mut Aliases,
    ) -> Result<(), String> {
        match *self {
            Self::Buffer(name, address, bytes) => {
                let va = address.va();
                live.buffer(address, bytes, keep)
                    .map_err(|e| format!("native {name}: {e}"))?;
                aliases.input_buffer(va, va + bytes);
            }
            Self::Attachment {
                ref resource,
                mip,
                slices,
                slot,
                read_only,
                accesses_storage,
            } => {
                let owner = resource
                    .bind_attachment(keep, accesses_storage)
                    .map_err(|e| format!("attachment {slot}: {e}"))?;
                let mode = if read_only {
                    Mode::Read
                } else {
                    Mode::Attachment(slot)
                };
                aliases.attachment(owner, mip, slices, mode);
            }
        }
        Ok(())
    }
}
