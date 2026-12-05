//! Fixed operands of a native operation. Only shader tables are resolved
//! from mutable slots. Render targets are the views the pass actually uses.
use super::{
    aliases::{Aliases, Mode},
    registry::{BufferAddress, Pins, RecordedResource, Registry},
};
use crate::metal::{
    cmdlist::{view_flags, TargetView},
    resource::Resource,
};
use objc2_metal::MTLPixelFormat;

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
        let stencil = r.mtl_format == MTLPixelFormat::Depth32Float_Stencil8;
        let read_only = slot == 8
            && view.flags & view_flags::DSV_READ_ONLY_DEPTH != 0
            && (!stencil || view.flags & view_flags::DSV_READ_ONLY_STENCIL != 0);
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
