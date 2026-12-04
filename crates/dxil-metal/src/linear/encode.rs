use super::{stable, Class, Kind, LinearPlan, Source, MAX_SLOTS, UPLOAD_ALIGNMENT};
use crate::runtime::DescriptorTableEntry as Entry;

/// Resolver for already relocated, resident resources. Look up only the specified slots.
/// Reject unknown IDs, unsupported views, permissions and ambiguous or placed aliases.
/// Buffer and texture identities must share a namespace and identify the owning allocation.
/// The caller keeps referenced objects alive until the last execution completes.
pub trait Bindings {
    fn table(&self, sampler: bool, base: u64, index: u32) -> Result<Entry, String>;
    fn static_sampler(&self, base: u64, index: u32) -> Result<Entry, String>;
    /// Allocation identity and remaining logical bytes starting at this exact address.
    fn buffer(&self, address: u64, writable: bool) -> Option<(usize, u64)>;
    fn texture_2d(&self, id: u64, writable: bool) -> Option<usize>;
    fn sampler(&self, id: u64) -> bool;
}

impl LinearPlan {
    /// Reject volatile descriptors **before** reading any table. The caller must also
    /// guarantee the root signature matches [Self::root_hash] and supply the currently
    /// bound heaps. Discard the entire allocation on error.
    pub fn encode_live(
        &self,
        root: &[u8],
        bindings: &impl Bindings,
        gpu: u64,
        dst: &mut [u8],
    ) -> Result<(), String> {
        for b in &self.bindings {
            stable(b.slot.register, b.source)?;
        }
        self.encode_snapshot(root, bindings, gpu, dst)
    }

    /// Encode the final bindings of one immutable replay dispatch. Never pass a live
    /// volatile heap here. The root and tables must reflect all updates at execution.
    /// `dst` starts at `gpu` and stays immutable through GPU completion. Only the first
    /// [Self::upload_bytes] bytes are used. Discard them on error.
    pub fn encode_snapshot(
        &self,
        root: &[u8],
        bindings: &impl Bindings,
        gpu: u64,
        dst: &mut [u8],
    ) -> Result<(), String> {
        if root.len() != self.root_bytes {
            return Err(format!(
                "root image has {} bytes, expected {}",
                root.len(),
                self.root_bytes
            ));
        }
        if gpu == 0
            || !gpu.is_multiple_of(UPLOAD_ALIGNMENT as u64)
            || gpu.checked_add(self.upload_bytes as u64).is_none()
        {
            return Err("invalid or unaligned argument allocation".into());
        }
        let dst = dst
            .get_mut(..self.upload_bytes)
            .ok_or("short linear upload")?;
        dst.fill(0);
        let mut inline = self.image_bytes.next_multiple_of(UPLOAD_ALIGNMENT);
        let mut owners = [(0usize, false); MAX_SLOTS];
        let mut count = 0;
        let pointer = |off: u32| {
            let at = off as usize;
            let bytes = root.get(at..at + 8).ok_or("short root pointer")?;
            let va = u64::from_le_bytes(bytes.try_into().unwrap());
            (va != 0).then_some(va).ok_or("null root pointer")
        };
        for b in &self.bindings {
            let reg = b.slot.register;
            let writable = reg.class == Class::Uav;
            let mut encode = || -> Result<Entry, String> {
                let mut entry = match b.source {
                    Source::Constants { offset, bytes } => {
                        let start = offset as usize;
                        let n = bytes as usize;
                        let src = root.get(start..start + n).ok_or("short root constants")?;
                        dst[inline..inline + n].copy_from_slice(src);
                        let e = Entry::buffer(gpu + inline as u64, bytes as u64);
                        inline += UPLOAD_ALIGNMENT;
                        return Ok(e);
                    }
                    Source::RootBuffer { offset } => Entry::buffer(pointer(offset)?, 0),
                    Source::Table { offset, index, .. } => {
                        bindings.table(b.kind == Kind::Sampler, pointer(offset)?, index)?
                    }
                    Source::StaticSampler { offset, index } => {
                        bindings.static_sampler(pointer(offset)?, index)?
                    }
                };
                if entry == Entry::NULL || entry.metadata > u32::MAX as u64 {
                    return Err("null descriptor or unsupported metadata".into());
                }
                let owner = match b.kind {
                    Kind::Sampler => {
                        if entry.gpu_va == 0
                            || entry.texture_view_id != 0
                            || !f32::from_bits(entry.metadata as u32).is_finite()
                            || !bindings.sampler(entry.gpu_va)
                        {
                            return Err("invalid or unknown sampler".into());
                        }
                        return Ok(entry);
                    }
                    Kind::Texture2D => {
                        if entry.gpu_va != 0
                            || entry.texture_view_id == 0
                            || !f32::from_bits(entry.metadata as u32).is_finite()
                        {
                            return Err("invalid texture descriptor".into());
                        }
                        bindings
                            .texture_2d(entry.texture_view_id, writable)
                            .ok_or("unknown, incompatible or aliased 2D view")?
                    }
                    Kind::Cbv | Kind::Raw | Kind::Structured => {
                        let align = if b.kind == Kind::Cbv { 256 } else { 4 };
                        if entry.gpu_va == 0
                            || !entry.gpu_va.is_multiple_of(align)
                            || entry.texture_view_id != 0
                        {
                            return Err("invalid buffer address, view or counter".into());
                        }
                        let (owner, remaining) = bindings
                            .buffer(entry.gpu_va, writable)
                            .ok_or("unknown, incompatible or aliased buffer")?;
                        if matches!(b.source, Source::RootBuffer { .. }) {
                            // Never mask a >4 GiB root extent down to the descriptor's low bits.
                            entry.metadata = u32::try_from(remaining)
                                .map_err(|_| "root extent exceeds 32 bits")?
                                as u64;
                        } else if b.kind == Kind::Cbv
                            && (!entry.metadata.is_multiple_of(256) || entry.metadata > 65536)
                        {
                            return Err("invalid table CBV size".into());
                        }
                        if entry.metadata == 0
                            || entry.metadata > remaining
                            || entry.gpu_va.checked_add(entry.metadata).is_none()
                        {
                            return Err("empty or out-of-bounds buffer view".into());
                        }
                        owner
                    }
                };
                if owners[..count]
                    .iter()
                    .any(|&(id, write)| id == owner && (write || writable))
                {
                    return Err("writable allocation bound more than once".into());
                }
                owners[count] = (owner, writable);
                count += 1;
                Ok(entry)
            };
            let entry = encode().map_err(|why| format!("{reg}: {why}"))?;
            let at = b.slot.offset as usize;
            dst[at..at + super::STRIDE as usize].copy_from_slice(&entry.to_bytes());
        }
        Ok(())
    }
}
