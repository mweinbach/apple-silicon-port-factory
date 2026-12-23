//! Native Vulkan-on-Metal 4 SPIR-V stage lowering, metadata and cache identity.
//!
//! Mirrors [`super::opengl`] so native Vulkan pipelines share the exact same
//! `ShaderCache` (`.aw2s`), `ManifestWriter` (`records.aw2m`), `PsoManifest`
//! (`records.p2m`), `precompiled.tsv` (v2), `ios-bundle` offline cross-compile
//! (`ios-26.0` / `ios-simulator-26.0`), and cold-device `MTL4Archive` prewarm
//! path as Direct3D and desktop OpenGL — with zero MoltenVK dependency.

use super::{
    extensions::{address, arrays, image, query},
    prepare, BindingOptions, BoundsCheckPolicy, MetalLimits, MetalSlot, MetalToolchain,
    MslCompileOptions, ResourceAccess, ShaderOptions, ShaderSource, ShaderTranslation,
    SpirvHeader, SPIRV_MAGIC_LE,
};
use crate::{
    hash::{hash128, KeyHasher},
    native::NativeBindings,
    wire::{Reader, Writer},
    CompiledShader, Error, ShaderProducer, ShaderStage,
};
use std::collections::{BTreeMap, BTreeSet};

#[path = "vulkan_prepass.rs"]
mod prepass;
#[path = "vulkan_program.rs"]
mod program;

pub use program::{
    program_key, validate_program_artifact, ProgramMetadata, ProgramStageInput,
    tess_mesh_interface, TessMeshInterface, TessVertexInterface, TessVsInputField, TessVsResource, VulkanProgramKind, STATS_BUFFER,
    TESS_EVAL_PARAMS_SLOT, TESS_VS_IN_SLOT, TESS_VS_OUT_SLOT, TESS_VS_PARAMS_SLOT,
    TESS_VS_VERTEX_INDEX_LOC,
};
pub(crate) use program::compile_program_in_namespace;

/// Reserved Metal buffer slot for Vulkan push constants.
pub const PUSH_CONSTANT_BUFFER: u8 = 30;
/// Reserved Metal buffer slot for Naga's runtime-array byte-length table.
pub const SIZES_BUFFER: u8 = 29;
/// Exclusive upper bound for descriptor and vertex buffer slots (`0..29`).
/// Descriptor buffers are allocated upward from `0`; vertex buffers are mapped
/// downward from `MAX_GENERAL_BUFFERS - 1` (`28, 27, ...`) at pipeline creation.
pub const MAX_GENERAL_BUFFERS: u8 = 29;
pub const MAX_TEXTURES: u8 = 128;
pub const MAX_SAMPLERS: u8 = 16;
pub const MAX_SPIRV_BYTES: usize = 64 << 20;
pub const MAX_ENTRY_LEN: usize = 512;
pub const MAX_SPEC_CONSTANTS: usize = 256;
pub const MAX_VERTEX_LOCATIONS: u32 = 32;

pub const FLAG_OPTIMIZE: u8 = 1 << 0;
pub const FLAG_FLIP_Y: u8 = 1 << 1;
pub const FLAG_POINT_SIZE: u8 = 1 << 2;

fn invalid(s: impl Into<String>) -> Error {
    Error::InvalidInput(format!("Vulkan SPIR-V: {}", s.into()))
}

fn decline(s: impl Into<String>) -> Error {
    Error::Unsupported(format!("Vulkan SPIR-V: {}", s.into()))
}

/// Canonical compilation options for a single native Vulkan shader stage.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StageOptions {
    pub entry: String,
    /// Sorted, deduplicated `(SpecId, raw_u32_bits)` specialization entries.
    pub specialization: Vec<(u32, u32)>,
    pub optimize: bool,
    /// Negate clip-space Y on vertex stages so Vulkan `+Y down` maps to Metal `+Y up`.
    pub flip_y: bool,
    /// Emit `[[point_size]]` for point-list vertex stages.
    pub point_size: bool,
}

impl StageOptions {
    pub fn flags(&self) -> u8 {
        let mut f = 0u8;
        if self.optimize {
            f |= FLAG_OPTIMIZE;
        }
        if self.flip_y {
            f |= FLAG_FLIP_Y;
        }
        if self.point_size {
            f |= FLAG_POINT_SIZE;
        }
        f
    }

    pub fn from_parts(
        entry: String,
        mut specialization: Vec<(u32, u32)>,
        optimize: bool,
        flip_y: bool,
        point_size: bool,
    ) -> Result<Self, Error> {
        if entry.is_empty() || entry.len() > MAX_ENTRY_LEN || entry.contains('\0') {
            return Err(invalid("invalid entry point name"));
        }
        if specialization.len() > MAX_SPEC_CONSTANTS {
            return Err(decline("too many specialization constants"));
        }
        specialization.sort_by_key(|&(id, _)| id);
        if specialization.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(invalid("duplicate specialization SpecId"));
        }
        Ok(Self {
            entry,
            specialization,
            optimize,
            flip_y,
            point_size,
        })
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.entry.is_empty() || self.entry.len() > MAX_ENTRY_LEN || self.entry.contains('\0') {
            return Err(invalid("invalid entry point name"));
        }
        if self.specialization.len() > MAX_SPEC_CONSTANTS {
            return Err(decline("too many specialization constants"));
        }
        if self.specialization.windows(2).any(|w| w[0].0 >= w[1].0) {
            return Err(invalid("specialization constants must be sorted and unique"));
        }
        Ok(())
    }

    pub(crate) fn write_to(&self, w: &mut Writer) {
        w.str(&self.entry)
            .u8(self.flags())
            .u32(self.specialization.len() as u32);
        for &(id, bits) in &self.specialization {
            w.u32(id).u32(bits);
        }
    }

    pub(crate) fn read_from(r: &mut Reader<'_>) -> Result<Self, Error> {
        let entry = r.string()?;
        let flags = r.u8()?;
        if flags & !(FLAG_OPTIMIZE | FLAG_FLIP_Y | FLAG_POINT_SIZE) != 0 {
            return Err(invalid(format!("unknown Vulkan stage flags {flags:#x}")));
        }
        let count = r.u32()? as usize;
        if count > MAX_SPEC_CONSTANTS {
            return Err(invalid("specialization count exceeds limit"));
        }
        let mut specialization = Vec::with_capacity(count);
        for _ in 0..count {
            specialization.push((r.u32()?, r.u32()?));
        }
        let opts = Self {
            entry,
            specialization,
            optimize: flags & FLAG_OPTIMIZE != 0,
            flip_y: flags & FLAG_FLIP_Y != 0,
            point_size: flags & FLAG_POINT_SIZE != 0,
        };
        opts.validate()?;
        Ok(opts)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ResourceKind {
    Buffer = 1,
    Texture = 2,
    Sampler = 3,
    CombinedImageSampler = 4,
    AccelerationStructure = 5,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceBinding {
    pub set: u32,
    pub binding: u32,
    pub kind: ResourceKind,
    /// Metal buffer, texture, or sampler index (for `CombinedImageSampler`, the texture index).
    pub slot: u8,
    /// Metal sampler index when `kind == ResourceKind::CombinedImageSampler`.
    pub sampler_slot: Option<u8>,
    pub writable: bool,
    pub min_bytes: u32,
    /// Word index inside `SIZES_BUFFER` for a runtime-sized buffer array.
    pub size_index: Option<u32>,
}

/// Build provenance stored inside compiled `.aw2s` entries for strict cache-only playback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub namespace: String,
    pub compiler: String,
    pub tools_hash: u128,
    pub target: String,
    pub library_hash: u128,
}

/// Self-contained encoder and link metadata for one compiled native Vulkan stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageMetadata {
    pub build: Option<Build>,
    pub original_hash: u128,
    pub entry: String,
    pub specialization: Vec<(u32, u32)>,
    pub flags: u8,
    pub resources: Vec<ResourceBinding>,
    pub push_constant_size: Option<u32>,
    pub sizes_words: u32,
    /// `(Metal threadgroup index, padded byte length)` for dynamic workgroup arguments.
    pub threadgroup: Vec<(u8, u32)>,
    /// Workgroup size for compute, task (`Amplification`), and mesh stages (`[0, 0, 0]` for VS/FS).
    pub workgroup_size: [u32; 3],
    /// Task-to-mesh payload size in bytes for `Amplification` stages (`0` otherwise).
    pub task_payload_bytes: u32,
    /// Sorted vertex input `[[attribute(loc)]]` locations read by a vertex stage.
    pub used_vertex_locations: Vec<u32>,
    /// Highest descriptor buffer slot index used in `0..MAX_GENERAL_BUFFERS` (including descriptor array tables).
    pub max_buffer_slot: Option<u8>,
    /// True when the shader uses `PhysicalStorageBuffer64` (`physical_storage_buffer.v1`).
    pub physical_storage_buffer: bool,
    /// Serialized `descriptor_arrays.v1` contract JSON when the stage indexes descriptor arrays.
    pub descriptor_arrays_json: Option<String>,
    /// Serialized `ray_query.v1` contract JSON when the stage performs inline ray queries.
    pub ray_query_json: Option<String>,
    /// Serialized `sparse_texture_v1` contract JSON when the stage uses sparse residency checks.
    pub sparse_images_json: Option<String>,
}

impl StageMetadata {
    pub fn options(&self) -> StageOptions {
        StageOptions {
            entry: self.entry.clone(),
            specialization: self.specialization.clone(),
            optimize: self.flags & FLAG_OPTIMIZE != 0,
            flip_y: self.flags & FLAG_FLIP_Y != 0,
            point_size: self.flags & FLAG_POINT_SIZE != 0,
        }
    }

    pub fn has_extensions(&self) -> bool {
        self.task_payload_bytes != 0
            || self.physical_storage_buffer
            || self.descriptor_arrays_json.is_some()
            || self.ray_query_json.is_some()
            || self.sparse_images_json.is_some()
            || self
                .resources
                .iter()
                .any(|r| r.kind == ResourceKind::AccelerationStructure)
    }

    pub fn descriptor_arrays(&self) -> Result<Option<arrays::DescriptorArrays>, Error> {
        match &self.descriptor_arrays_json {
            Some(json) => serde_json::from_str(json)
                .map(Some)
                .map_err(|e| invalid(format!("descriptor_arrays: {e}"))),
            None => Ok(None),
        }
    }

    pub fn validate(&self, stage: ShaderStage) -> Result<(), Error> {
        if !matches!(
            stage,
            ShaderStage::Vertex
                | ShaderStage::Fragment
                | ShaderStage::Compute
                | ShaderStage::Amplification
                | ShaderStage::Mesh
        ) {
            return Err(decline(format!("unsupported Vulkan stage {stage:?}")));
        }
        if self.flags & !(FLAG_OPTIMIZE | FLAG_FLIP_Y | FLAG_POINT_SIZE) != 0 {
            return Err(invalid("unknown Vulkan stage metadata flags"));
        }
        self.options().validate()?;
        let mut seen_vk = BTreeSet::new();
        let mut buffers = BTreeSet::new();
        let mut textures = BTreeSet::new();
        let mut samplers = BTreeSet::new();
        let mut max_buf: Option<u8> = None;
        for r in &self.resources {
            if !seen_vk.insert((r.set, r.binding)) {
                return Err(invalid("duplicate Vulkan descriptor binding in metadata"));
            }
            match r.kind {
                ResourceKind::Buffer | ResourceKind::AccelerationStructure => {
                    if r.slot >= MAX_GENERAL_BUFFERS
                        || r.sampler_slot.is_some()
                        || !buffers.insert(r.slot)
                    {
                        return Err(invalid("invalid Vulkan buffer slot in metadata"));
                    }
                    if let Some(idx) = r.size_index {
                        if r.kind == ResourceKind::AccelerationStructure || idx >= self.sizes_words
                        {
                            return Err(invalid("runtime array size index out of bounds"));
                        }
                    }
                    max_buf = Some(max_buf.map_or(r.slot, |m| m.max(r.slot)));
                }
                ResourceKind::Texture => {
                    if r.slot >= MAX_TEXTURES
                        || r.sampler_slot.is_some()
                        || r.size_index.is_some()
                        || !textures.insert(r.slot)
                    {
                        return Err(invalid("invalid Vulkan texture slot in metadata"));
                    }
                }
                ResourceKind::Sampler => {
                    if r.slot >= MAX_SAMPLERS
                        || r.sampler_slot.is_some()
                        || r.size_index.is_some()
                        || !samplers.insert(r.slot)
                    {
                        return Err(invalid("invalid Vulkan sampler slot in metadata"));
                    }
                }
                ResourceKind::CombinedImageSampler => {
                    let Some(s) = r.sampler_slot else {
                        return Err(invalid("combined image sampler missing sampler slot"));
                    };
                    if r.slot >= MAX_TEXTURES
                        || s >= MAX_SAMPLERS
                        || r.size_index.is_some()
                        || !textures.insert(r.slot)
                        || !samplers.insert(s)
                    {
                        return Err(invalid("invalid combined image sampler slot in metadata"));
                    }
                }
            }
        }
        if let Some(ref json) = self.descriptor_arrays_json {
            let da: arrays::DescriptorArrays =
                serde_json::from_str(json).map_err(|e| invalid(format!("descriptor_arrays: {e}")))?;
            for t in &da.tables {
                if t.buffer >= MAX_GENERAL_BUFFERS || !buffers.insert(t.buffer) {
                    return Err(invalid("invalid or overlapping descriptor array buffer slot"));
                }
                if let Some(len) = t.lengths {
                    if (len.size_word as u64) + 2 > self.sizes_words as u64 {
                        return Err(invalid("descriptor array length slot out of bounds"));
                    }
                }
                max_buf = Some(max_buf.map_or(t.buffer, |m| m.max(t.buffer)));
            }
        }
        if let Some(ref json) = self.ray_query_json {
            let rq: query::Requirements =
                serde_json::from_str(json).map_err(|e| invalid(format!("ray_query: {e}")))?;
            for d in &rq.descriptors {
                if d.buffer >= MAX_GENERAL_BUFFERS {
                    return Err(invalid("invalid ray_query TLAS buffer slot"));
                }
            }
        }
        if let Some(ref json) = self.sparse_images_json {
            image::sparse_images(json, false)?;
        }
        if self.max_buffer_slot != max_buf {
            return Err(invalid("inconsistent max_buffer_slot in metadata"));
        }
        if let Some(sz) = self.push_constant_size {
            if sz == 0 || sz > 4096 {
                return Err(invalid("invalid push constant size in metadata"));
            }
        }
        if self.sizes_words > 1024 {
            return Err(invalid("sizes buffer exceeds limit"));
        }
        let mut tg_slots = BTreeSet::new();
        for &(idx, len) in &self.threadgroup {
            if idx >= 31 || !tg_slots.insert(idx) || len == 0 {
                return Err(invalid("invalid threadgroup memory slot in metadata"));
            }
        }
        if matches!(
            stage,
            ShaderStage::Compute | ShaderStage::Amplification | ShaderStage::Mesh
        ) {
            if self.workgroup_size.contains(&0) {
                return Err(invalid("compute/task/mesh stage missing workgroup size"));
            }
            if !self.used_vertex_locations.is_empty() {
                return Err(invalid("compute/task/mesh stage cannot have vertex locations"));
            }
        } else if self.workgroup_size != [0, 0, 0] {
            return Err(invalid("non-compute stage cannot have workgroup size"));
        }
        if stage != ShaderStage::Vertex && !self.used_vertex_locations.is_empty() {
            return Err(invalid("non-vertex stage cannot have vertex locations"));
        }
        if self
            .used_vertex_locations
            .windows(2)
            .any(|w| w[0] >= w[1] || w[1] >= MAX_VERTEX_LOCATIONS)
            || self
                .used_vertex_locations
                .first()
                .is_some_and(|&v| v >= MAX_VERTEX_LOCATIONS)
        {
            return Err(invalid("invalid vertex input locations in metadata"));
        }
        Ok(())
    }

    pub(crate) fn encode(&self, w: &mut Writer) {
        w.bool(self.build.is_some());
        if let Some(b) = &self.build {
            w.str(&b.namespace)
                .str(&b.compiler)
                .u128(b.tools_hash)
                .str(&b.target)
                .u128(b.library_hash);
        }
        w.u128(self.original_hash)
            .str(&self.entry)
            .u8(self.flags)
            .u32(self.specialization.len() as u32);
        for &(id, bits) in &self.specialization {
            w.u32(id).u32(bits);
        }
        w.u32(self.resources.len() as u32);
        for r in &self.resources {
            w.u32(r.set)
                .u32(r.binding)
                .u8(r.kind as u8)
                .u8(r.slot)
                .bool(r.sampler_slot.is_some());
            if let Some(s) = r.sampler_slot {
                w.u8(s);
            }
            w.bool(r.writable)
                .u32(r.min_bytes)
                .bool(r.size_index.is_some());
            if let Some(idx) = r.size_index {
                w.u32(idx);
            }
        }
        w.bool(self.push_constant_size.is_some());
        if let Some(sz) = self.push_constant_size {
            w.u32(sz);
        }
        w.u32(self.sizes_words).u32(self.threadgroup.len() as u32);
        for &(idx, len) in &self.threadgroup {
            w.u8(idx).u32(len);
        }
        for d in self.workgroup_size {
            w.u32(d);
        }
        w.u32(self.used_vertex_locations.len() as u32);
        for &loc in &self.used_vertex_locations {
            w.u32(loc);
        }
        w.bool(self.max_buffer_slot.is_some());
        if let Some(m) = self.max_buffer_slot {
            w.u8(m);
        }
    }

    pub(crate) fn encode_v2(&self, w: &mut Writer) {
        self.encode(w);
        w.u32(self.task_payload_bytes)
            .bool(self.physical_storage_buffer);
        for opt in [
            &self.descriptor_arrays_json,
            &self.ray_query_json,
            &self.sparse_images_json,
        ] {
            w.bool(opt.is_some());
            if let Some(s) = opt {
                w.str(s);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn decode(r: &mut Reader<'_>, stage: ShaderStage) -> Result<Self, Error> {
        Self::decode_version(r, stage, false)
    }

    pub(crate) fn decode_version(
        r: &mut Reader<'_>,
        stage: ShaderStage,
        v2: bool,
    ) -> Result<Self, Error> {
        let flag = |r: &mut Reader<'_>| match r.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(invalid("bad metadata bool")),
        };
        let build = if flag(r)? {
            Some(Build {
                namespace: r.string()?,
                compiler: r.string()?,
                tools_hash: r.u128()?,
                target: r.string()?,
                library_hash: r.u128()?,
            })
        } else {
            None
        };
        let original_hash = r.u128()?;
        let entry = r.string()?;
        let flags = r.u8()?;
        let spec_count = r.u32()? as usize;
        if spec_count > MAX_SPEC_CONSTANTS {
            return Err(invalid("specialization count exceeds limit"));
        }
        let mut specialization = Vec::with_capacity(spec_count);
        for _ in 0..spec_count {
            specialization.push((r.u32()?, r.u32()?));
        }
        let res_count = r.u32()? as usize;
        if res_count > 512 {
            return Err(invalid("resource binding count exceeds limit"));
        }
        let mut resources = Vec::with_capacity(res_count);
        for _ in 0..res_count {
            let set = r.u32()?;
            let binding = r.u32()?;
            let kind = match r.u8()? {
                1 => ResourceKind::Buffer,
                2 => ResourceKind::Texture,
                3 => ResourceKind::Sampler,
                4 => ResourceKind::CombinedImageSampler,
                5 if v2 => ResourceKind::AccelerationStructure,
                v => return Err(invalid(format!("unknown Vulkan resource kind {v}"))),
            };
            let slot = r.u8()?;
            let sampler_slot = if flag(r)? { Some(r.u8()?) } else { None };
            let writable = flag(r)?;
            let min_bytes = r.u32()?;
            let size_index = if flag(r)? { Some(r.u32()?) } else { None };
            resources.push(ResourceBinding {
                set,
                binding,
                kind,
                slot,
                sampler_slot,
                writable,
                min_bytes,
                size_index,
            });
        }
        let push_constant_size = if flag(r)? { Some(r.u32()?) } else { None };
        let sizes_words = r.u32()?;
        let tg_count = r.u32()? as usize;
        if tg_count > 31 {
            return Err(invalid("threadgroup count exceeds limit"));
        }
        let mut threadgroup = Vec::with_capacity(tg_count);
        for _ in 0..tg_count {
            threadgroup.push((r.u8()?, r.u32()?));
        }
        let workgroup_size = [r.u32()?, r.u32()?, r.u32()?];
        let loc_count = r.u32()? as usize;
        if loc_count > MAX_VERTEX_LOCATIONS as usize {
            return Err(invalid("vertex location count exceeds limit"));
        }
        let mut used_vertex_locations = Vec::with_capacity(loc_count);
        for _ in 0..loc_count {
            used_vertex_locations.push(r.u32()?);
        }
        let max_buffer_slot = if flag(r)? { Some(r.u8()?) } else { None };
        let (
            task_payload_bytes,
            physical_storage_buffer,
            descriptor_arrays_json,
            ray_query_json,
            sparse_images_json,
        ) = if v2 {
            let payload = r.u32()?;
            let psb = flag(r)?;
            let da = if flag(r)? { Some(r.string()?) } else { None };
            let rq = if flag(r)? { Some(r.string()?) } else { None };
            let sp = if flag(r)? { Some(r.string()?) } else { None };
            (payload, psb, da, rq, sp)
        } else {
            (0, false, None, None, None)
        };
        let meta = Self {
            build,
            original_hash,
            entry,
            specialization,
            flags,
            resources,
            push_constant_size,
            sizes_words,
            threadgroup,
            workgroup_size,
            task_payload_bytes,
            used_vertex_locations,
            max_buffer_slot,
            physical_storage_buffer,
            descriptor_arrays_json,
            ray_query_json,
            sparse_images_json,
        };
        meta.validate(stage)?;
        Ok(meta)
    }
}

/// Validates persisted metadata before any slot index is passed to Metal.
pub fn metadata(shader: &CompiledShader) -> Result<&StageMetadata, Error> {
    let Some(NativeBindings::Vulkan(meta)) = &shader.native_bindings else {
        return Err(invalid("missing Vulkan stage metadata"));
    };
    if shader.producer != ShaderProducer::Naga
        || shader.stage != shader.reflection.stage
        || shader.function_name.is_empty()
        || shader.function_name != shader.reflection.function_name
    {
        return Err(invalid("incompatible Vulkan stage artifact"));
    }
    meta.validate(shader.stage)?;
    Ok(meta)
}

/// Check provenance without discovering tools. Rejects libraries copied into
/// the wrong namespace or targeting a different deployment.
pub fn validate_artifact(shader: &CompiledShader) -> Result<&StageMetadata, Error> {
    let meta = metadata(shader)?;
    let b = meta
        .build
        .as_ref()
        .ok_or_else(|| invalid("missing Vulkan build identity"))?;
    let policy = crate::CompilerPolicy::from_namespace(&b.namespace)
        .ok_or_else(|| invalid("unknown Vulkan shader namespace"))?;
    let opts = meta.options();
    if (policy == crate::CompilerPolicy::Native
        && b.namespace != crate::native::recorded_native_namespace(&b.compiler, b.tools_hash))
        || shader.key != request_key(&b.namespace, meta.original_hash, shader.stage, &opts)
        || hash128(&shader.metallib) != b.library_hash
    {
        return Err(invalid(
            "inconsistent Vulkan library, build identity or request key",
        ));
    }
    crate::native::parse_target(&b.target)?.check_deployment(&shader.metallib)?;
    Ok(meta)
}

pub fn stage_key(namespace: &str, spirv: &[u8], stage: ShaderStage, opts: &StageOptions) -> u128 {
    request_key(namespace, hash128(spirv), stage, opts)
}

pub fn request_key(
    namespace: &str,
    original_hash: u128,
    stage: ShaderStage,
    opts: &StageOptions,
) -> u128 {
    let mut h = KeyHasher::new("port-factory/vulkan-stage/v1");
    h.bytes(namespace.as_bytes())
        .u32(stage.to_raw())
        .u128(original_hash)
        .bytes(opts.entry.as_bytes())
        .u32(opts.flags().into())
        .u32(opts.specialization.len() as u32);
    for &(id, bits) in &opts.specialization {
        h.u32(id).u32(bits);
    }
    h.finish()
}

pub fn parse_specialization(
    words: &[u32],
    spec: &[(u32, u32)],
) -> Result<BTreeMap<String, f64>, Error> {
    use spirv::{Decoration, Op};
    use std::collections::HashMap;
    let mut out = BTreeMap::new();
    if spec.is_empty() {
        return Ok(out);
    }
    let mut types: HashMap<u32, (Op, u32, u32)> = HashMap::new();
    let mut results: HashMap<u32, u32> = HashMap::new();
    let mut targets: HashMap<u32, u32> = HashMap::new();
    let mut offset = 5usize;
    while let Some(&first) = words.get(offset) {
        let len = (first >> 16) as usize;
        if len == 0 || len > words.len() - offset {
            return Err(invalid("truncated SPIR-V instruction"));
        }
        let args = &words[offset + 1..offset + len];
        match (Op::from_u32(first & 0xffff), args) {
            (Some(Op::TypeBool), &[id]) => {
                types.insert(id, (Op::TypeBool, 0, 0));
            }
            (Some(Op::TypeInt), &[id, width, signed]) => {
                types.insert(id, (Op::TypeInt, width, signed));
            }
            (Some(Op::TypeFloat), &[id, width, ..]) => {
                types.insert(id, (Op::TypeFloat, width, 0));
            }
            (
                Some(Op::SpecConstant | Op::SpecConstantTrue | Op::SpecConstantFalse),
                &[ty, id, ..],
            ) => {
                results.insert(id, ty);
            }
            (Some(Op::Decorate), &[target, d, spec_id]) if d == Decoration::SpecId as u32 => {
                if targets.insert(spec_id, target).is_some() {
                    return Err(decline(format!("shared SpecId {spec_id}")));
                }
            }
            _ => {}
        }
        offset += len;
    }
    for &(id, bits) in spec {
        let Some(&target) = targets.get(&id) else {
            // Unmatched specialization entries are ignored per the Vulkan spec.
            continue;
        };
        let ty = results.get(&target).and_then(|t| types.get(t)).copied();
        let val = match ty {
            Some((Op::TypeBool, _, _)) => f64::from(u32::from(bits != 0)),
            Some((Op::TypeInt, 32, 0)) => f64::from(bits),
            Some((Op::TypeInt, 32, 1)) => f64::from(bits as i32),
            Some((Op::TypeFloat, 32, _)) if f32::from_bits(bits).is_finite() => {
                f64::from(f32::from_bits(bits))
            }
            _ => {
                return Err(decline(format!(
                    "unsupported specialization constant SpecId {id} (bits {bits:#010x})"
                )));
            }
        };
        out.insert(id.to_string(), val);
    }
    Ok(out)
}

fn collect_vertex_locations(module: &naga::Module) -> Result<Vec<u32>, Error> {
    let ep = &module.entry_points[0];
    let mut locs = BTreeSet::new();
    for arg in &ep.function.arguments {
        if let Some(naga::Binding::Location { location, .. }) = arg.binding {
            if location >= MAX_VERTEX_LOCATIONS {
                return Err(decline(format!("vertex attribute location {location} >= 32")));
            }
            locs.insert(location);
        } else if let naga::TypeInner::Struct { members, .. } = &module.types[arg.ty].inner {
            for m in members {
                if let Some(naga::Binding::Location { location, .. }) = m.binding {
                    if location >= MAX_VERTEX_LOCATIONS {
                        return Err(decline(format!("vertex attribute location {location} >= 32")));
                    }
                    locs.insert(location);
                }
            }
        }
    }
    Ok(locs.into_iter().collect())
}

#[derive(Debug, Clone)]
pub struct Translation {
    pub shader: ShaderTranslation,
    pub metadata: StageMetadata,
}

/// Translate one Vulkan SPIR-V entry point into Metal 4 MSL and self-contained metadata.
pub fn translate(
    spirv: &[u8],
    stage: ShaderStage,
    opts: &StageOptions,
    msl: MslCompileOptions,
) -> Result<Translation, Error> {
    if !matches!(
        stage,
        ShaderStage::Vertex
            | ShaderStage::Fragment
            | ShaderStage::Compute
            | ShaderStage::Amplification
            | ShaderStage::Mesh
    ) {
        return Err(decline(format!("unsupported Vulkan stage {stage:?}")));
    }
    if spirv.len() < 20 || spirv.len() > MAX_SPIRV_BYTES || !spirv.len().is_multiple_of(4) {
        return Err(invalid("invalid SPIR-V byte length"));
    }
    let header = SpirvHeader::parse(spirv).ok_or_else(|| invalid("malformed SPIR-V header"))?;
    if header.big_endian {
        return Err(decline("big-endian SPIR-V is unsupported"));
    }
    opts.validate()?;
    let words: Vec<u32> = spirv
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    if words.first() != Some(&SPIRV_MAGIC_LE) {
        return Err(invalid("missing SPIR-V magic"));
    }
    if matches!(stage, ShaderStage::Amplification | ShaderStage::Mesh) {
        return translate_mesh_stage(spirv, &words, stage, opts, msl);
    }
    let constants = parse_specialization(&words, &opts.specialization)?;
    let adapted = prepass::adapt(&words, &opts.entry)?;
    let encode_words = |ws: &[u32]| {
        let mut buf = Vec::with_capacity(ws.len() * 4);
        for &w in ws {
            buf.extend_from_slice(&w.to_le_bytes());
        }
        buf
    };
    let adapted_owned: Option<Vec<u8>> = if opts.optimize
        && matches!(
            stage,
            ShaderStage::Vertex | ShaderStage::Fragment | ShaderStage::Compute
        )
    {
        match crate::vulkan_shader::optimize_spirv(&adapted.words, stage, &opts.entry) {
            Ok(opt) if opt.rewrites > 0 => Some(encode_words(&opt.words)),
            Ok(_) | Err(crate::vulkan_shader::Failure::Unsupported(_)) => match &adapted.words {
                std::borrow::Cow::Borrowed(_) => None,
                std::borrow::Cow::Owned(w) => Some(encode_words(w)),
            },
            Err(crate::vulkan_shader::Failure::Invalid(msg)) => return Err(invalid(msg)),
            Err(crate::vulkan_shader::Failure::Compiler(msg)) => return Err(decline(msg)),
        }
    } else {
        match &adapted.words {
            std::borrow::Cow::Borrowed(_) => None,
            std::borrow::Cow::Owned(w) => Some(encode_words(w)),
        }
    };
    let optimized_bytes: &[u8] = adapted_owned.as_deref().unwrap_or(spirv);

    let shader_opts = ShaderOptions {
        entry_point: Some(opts.entry.clone()),
        stage: Some(stage),
        constants,
        bindings: BindingOptions {
            push_constant_buffer: PUSH_CONSTANT_BUFFER,
            sizes_buffer: SIZES_BUFFER,
            ..Default::default()
        },
        limits: MetalLimits {
            buffers: 31,
            textures: MAX_TEXTURES,
            samplers: MAX_SAMPLERS,
            threads_per_group: 1024,
        },
        bounds: BoundsCheckPolicy::Unchecked,
        optimize: opts.optimize,
        flip_spirv_y: stage == ShaderStage::Vertex && opts.flip_y,
        point_size: stage == ShaderStage::Vertex && opts.point_size,
        ..Default::default()
    };
    let prepared = prepare(ShaderSource::Spirv(optimized_bytes), &shader_opts)?;
    let workgroup_size = if matches!(
        stage,
        ShaderStage::Compute | ShaderStage::Amplification | ShaderStage::Mesh
    ) {
        prepared.module().entry_points[0].workgroup_size
    } else {
        [0, 0, 0]
    };
    let task_payload_bytes = if stage == ShaderStage::Amplification {
        if let Some(gv) = prepared.module().entry_points[0].task_payload {
            let mut layouter = naga::proc::Layouter::default();
            layouter
                .update(prepared.module().to_ctx())
                .map_err(|e| invalid(format!("task payload layout: {e}")))?;
            layouter[prepared.module().global_variables[gv].ty].size
        } else {
            0
        }
    } else {
        0
    };
    let used_vertex_locations = if stage == ShaderStage::Vertex {
        collect_vertex_locations(prepared.module())?
    } else {
        Vec::new()
    };
    let mut emitted = prepared.emit_vulkan(&shader_opts.bindings, msl)?;
    emitted.finish_vulkan(adapted.rtz_half, |msl| adapted.finish(msl))?;
    if emitted.translation().reflection.needs_function_constants {
        return Err(decline("Vulkan SPIR-V requires unsupported function constants"));
    }

    let mut physical_storage_buffer = false;
    let mut descriptor_arrays_json = None;
    let mut parsed_arrays: Option<arrays::DescriptorArrays> = None;
    let mut ray_query_json = None;
    let mut tlas_bindings: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut sparse_images_json = None;
    for (req_key, req_val) in emitted.requirements() {
        match req_key.as_str() {
            address::REQUIREMENT => {
                address::AddressRequirements::parse(req_val)?;
                physical_storage_buffer = true;
            }
            arrays::REQUIREMENT => {
                let da =
                    arrays::DescriptorArrays::from_reflection(&emitted.translation().reflection)?;
                parsed_arrays = Some(da);
                descriptor_arrays_json = Some(req_val.clone());
            }
            query::REQUIREMENT => {
                let rq = query::Requirements::from_reflection(&emitted.translation().reflection)?;
                for d in &rq.descriptors {
                    tlas_bindings.insert((d.set, d.binding));
                }
                ray_query_json = Some(req_val.clone());
            }
            image::SPARSE_TEXTURE => {
                image::sparse_images(req_val, false)?;
                sparse_images_json = Some(req_val.clone());
            }
            other => {
                return Err(decline(format!(
                    "unresolved Vulkan SPIR-V extension requirement {other:?}"
                )));
            }
        }
    }

    let plan = emitted.bindings();
    if plan
        .push_constants
        .is_some_and(|p| p.buffer != PUSH_CONSTANT_BUFFER)
        || plan.sizes_buffer.is_some_and(|s| s != SIZES_BUFFER)
    {
        return Err(decline("push constants or sizes buffer overflowed reserved slot"));
    }

    // Merge split combined image sampler halves (same set/binding with `combined == true`).
    let mut merged: BTreeMap<(u32, u32), ResourceBinding> = BTreeMap::new();
    let mut max_buffer_slot: Option<u8> = None;
    for r in &plan.resources {
        if r.descriptor_array.is_some() {
            if parsed_arrays.is_none() {
                return Err(decline(format!(
                    "descriptor array at set {} binding {} missing descriptor_arrays.v1 contract",
                    r.source.space, r.source.slot
                )));
            }
            continue;
        }
        let key = (r.source.space, r.source.slot);
        let writable = r.access.intersects(ResourceAccess::WRITE | ResourceAccess::ATOMIC);
        let min_bytes = u32::try_from(r.source.size_bytes)
            .map_err(|_| decline("resource block exceeds 4 GiB"))?;
        match r.slot {
            MetalSlot::Buffer(idx) => {
                if idx >= MAX_GENERAL_BUFFERS {
                    return Err(decline("shader exceeds 29 descriptor buffer slots"));
                }
                max_buffer_slot = Some(max_buffer_slot.map_or(idx, |m| m.max(idx)));
                let kind = if tlas_bindings.contains(&key) {
                    ResourceKind::AccelerationStructure
                } else {
                    ResourceKind::Buffer
                };
                merged.insert(
                    key,
                    ResourceBinding {
                        set: key.0,
                        binding: key.1,
                        kind,
                        slot: idx,
                        sampler_slot: None,
                        writable,
                        min_bytes,
                        size_index: r.runtime_array.map(|a| a.size_index),
                    },
                );
            }
            MetalSlot::Texture(idx) => {
                if let Some(existing) = merged.get_mut(&key) {
                    if r.combined && existing.kind == ResourceKind::Sampler {
                        existing.sampler_slot = Some(existing.slot);
                        existing.slot = idx;
                        existing.kind = ResourceKind::CombinedImageSampler;
                        existing.writable |= writable;
                        continue;
                    }
                    return Err(decline("conflicting Vulkan texture binding"));
                }
                merged.insert(
                    key,
                    ResourceBinding {
                        set: key.0,
                        binding: key.1,
                        kind: ResourceKind::Texture,
                        slot: idx,
                        sampler_slot: None,
                        writable,
                        min_bytes: 0,
                        size_index: None,
                    },
                );
            }
            MetalSlot::Sampler(idx) => {
                if let Some(existing) = merged.get_mut(&key) {
                    if r.combined && existing.kind == ResourceKind::Texture {
                        existing.sampler_slot = Some(idx);
                        existing.kind = ResourceKind::CombinedImageSampler;
                        continue;
                    }
                    return Err(decline("conflicting Vulkan sampler binding"));
                }
                merged.insert(
                    key,
                    ResourceBinding {
                        set: key.0,
                        binding: key.1,
                        kind: ResourceKind::Sampler,
                        slot: idx,
                        sampler_slot: None,
                        writable: false,
                        min_bytes: 0,
                        size_index: None,
                    },
                );
            }
        }
    }

    if let Some(ref da) = parsed_arrays {
        for t in &da.tables {
            if t.buffer >= MAX_GENERAL_BUFFERS {
                return Err(decline("descriptor array exceeds 29 buffer slots"));
            }
            max_buffer_slot = Some(max_buffer_slot.map_or(t.buffer, |m| m.max(t.buffer)));
        }
    }

    let metadata = StageMetadata {
        build: None,
        original_hash: hash128(spirv),
        entry: opts.entry.clone(),
        specialization: opts.specialization.clone(),
        flags: opts.flags(),
        resources: merged.into_values().collect(),
        push_constant_size: plan.push_constants.map(|p| p.size),
        sizes_words: plan.sizes_word_count,
        threadgroup: plan
            .threadgroup_memory
            .iter()
            .map(|t| (t.index, t.length))
            .collect(),
        workgroup_size,
        task_payload_bytes,
        used_vertex_locations,
        max_buffer_slot,
        physical_storage_buffer,
        descriptor_arrays_json,
        ray_query_json,
        sparse_images_json,
    };
    metadata.validate(stage)?;
    Ok(Translation {
        shader: emitted,
        metadata,
    })
}

/// Translate a Vulkan `SPV_EXT_mesh_shader` task or mesh entry point via
/// `crate::vulkan_shader::program::mesh` (Naga's SPIR-V frontend does not parse
/// `MeshShadingEXT` instructions directly).
fn translate_mesh_stage(
    spirv: &[u8],
    words: &[u32],
    stage: ShaderStage,
    opts: &StageOptions,
    msl: MslCompileOptions,
) -> Result<Translation, Error> {
    use crate::vulkan_shader::{
        program::{mesh, ExecutionModel, Stage},
        Failure,
    };
    let model = if stage == ShaderStage::Amplification {
        ExecutionModel::TaskEXT
    } else {
        ExecutionModel::MeshEXT
    };
    let input = Stage {
        words,
        model: Some(model),
        entry: &opts.entry,
        specialization: &opts.specialization,
    };
    let translated = mesh::translate_vulkan_stage(input, PUSH_CONSTANT_BUFFER, SIZES_BUFFER, 1024)
        .map_err(|e| match e {
            Failure::Invalid(s) => invalid(s),
            Failure::Unsupported(s) | Failure::Compiler(s) => decline(s),
        })?;
    let plan = &translated.plan;
    if plan
        .push_constants
        .is_some_and(|p| p.buffer != PUSH_CONSTANT_BUFFER)
        || plan.sizes_buffer.is_some_and(|s| s != SIZES_BUFFER)
    {
        return Err(decline("mesh push constants or sizes buffer overflowed reserved slot"));
    }
    let mut merged: BTreeMap<(u32, u32), ResourceBinding> = BTreeMap::new();
    let mut max_buffer_slot: Option<u8> = None;
    for r in &plan.resources {
        let key = (r.source.space, r.source.slot);
        let writable = r.access.intersects(ResourceAccess::WRITE | ResourceAccess::ATOMIC);
        let min_bytes = u32::try_from(r.source.size_bytes)
            .map_err(|_| decline("mesh resource block exceeds 4 GiB"))?;
        match r.slot {
            MetalSlot::Buffer(idx) => {
                if idx >= MAX_GENERAL_BUFFERS {
                    return Err(decline("mesh shader exceeds 29 descriptor buffer slots"));
                }
                max_buffer_slot = Some(max_buffer_slot.map_or(idx, |m| m.max(idx)));
                merged.insert(
                    key,
                    ResourceBinding {
                        set: key.0,
                        binding: key.1,
                        kind: ResourceKind::Buffer,
                        slot: idx,
                        sampler_slot: None,
                        writable,
                        min_bytes,
                        size_index: r.runtime_array.map(|a| a.size_index),
                    },
                );
            }
            MetalSlot::Texture(idx) => {
                if let Some(existing) = merged.get_mut(&key) {
                    if r.combined && existing.kind == ResourceKind::Sampler {
                        existing.sampler_slot = Some(existing.slot);
                        existing.slot = idx;
                        existing.kind = ResourceKind::CombinedImageSampler;
                        existing.writable |= writable;
                        continue;
                    }
                    return Err(decline("conflicting Vulkan mesh texture binding"));
                }
                merged.insert(
                    key,
                    ResourceBinding {
                        set: key.0,
                        binding: key.1,
                        kind: ResourceKind::Texture,
                        slot: idx,
                        sampler_slot: None,
                        writable,
                        min_bytes: 0,
                        size_index: None,
                    },
                );
            }
            MetalSlot::Sampler(idx) => {
                if let Some(existing) = merged.get_mut(&key) {
                    if r.combined && existing.kind == ResourceKind::Texture {
                        existing.sampler_slot = Some(idx);
                        existing.kind = ResourceKind::CombinedImageSampler;
                        continue;
                    }
                    return Err(decline("conflicting Vulkan mesh sampler binding"));
                }
                merged.insert(
                    key,
                    ResourceBinding {
                        set: key.0,
                        binding: key.1,
                        kind: ResourceKind::Sampler,
                        slot: idx,
                        sampler_slot: None,
                        writable: false,
                        min_bytes: 0,
                        size_index: None,
                    },
                );
            }
        }
    }
    let workgroup_size = translated.threads;
    let threadgroup: Vec<(u8, u32)> = translated
        .object_threadgroup_lengths
        .iter()
        .enumerate()
        .map(|(i, &len)| (i as u8, len))
        .collect();
    let info = if stage == ShaderStage::Amplification {
        crate::StageInfo::Amplification {
            threadgroup_size: workgroup_size,
            max_payload_size_in_bytes: translated.task_payload_bytes,
        }
    } else {
        let primitive_topology = match translated.topology.unwrap_or(mesh::Topology::Triangles) {
            mesh::Topology::Points => 0,
            mesh::Topology::Lines => 1,
            mesh::Topology::Triangles => 2,
        };
        crate::StageInfo::Mesh {
            max_vertex_output_count: translated.max_vertices,
            max_primitive_output_count: translated.max_primitives,
            primitive_topology,
            max_payload_size_in_bytes: translated.payload_bytes,
            threadgroup_size: workgroup_size,
        }
    };
    let original_hash = hash128(spirv);
    let mut kh = KeyHasher::new("dxil-metal/vulkan-mesh/v3");
    kh.u32(stage.to_raw())
        .u128(original_hash)
        .bytes(opts.entry.as_bytes())
        .u32(u32::from(opts.flags()))
        .u32(opts.specialization.len() as u32);
    for &(id, bits) in &opts.specialization {
        kh.u32(id).u32(bits);
    }
    let metadata = StageMetadata {
        build: None,
        original_hash,
        entry: opts.entry.clone(),
        specialization: opts.specialization.clone(),
        flags: opts.flags(),
        resources: merged.into_values().collect(),
        push_constant_size: plan.push_constants.map(|p| p.size),
        sizes_words: plan.sizes_word_count,
        threadgroup,
        workgroup_size,
        task_payload_bytes: translated.task_payload_bytes,
        used_vertex_locations: Vec::new(),
        max_buffer_slot,
        physical_storage_buffer: false,
        descriptor_arrays_json: None,
        ray_query_json: None,
        sparse_images_json: None,
    };
    metadata.validate(stage)?;
    let shader = ShaderTranslation::from_program(
        translated.msl,
        opts.entry.clone(),
        translated.function_name,
        stage,
        info,
        r#"{"schema":"vulkan-mesh/v3"}"#.to_owned(),
        msl,
        kh.finish(),
    );
    Ok(Translation { shader, metadata })
}

pub(crate) fn compile_in_namespace(
    namespace: &str,
    spirv: &[u8],
    stage: ShaderStage,
    opts: &StageOptions,
    tools: &MetalToolchain,
) -> Result<CompiledShader, Error> {
    if crate::cache::source_compilation_disabled() {
        return Err(decline(
            "source compilation disabled during strict playback",
        ));
    }
    let target = tools
        .target()
        .ok_or_else(|| invalid("an explicit Metal deployment target is required"))?;
    let platform = match target.platform {
        super::ApplePlatform::MacOS => "macos",
        super::ApplePlatform::Ios => "ios",
        super::ApplePlatform::IosSimulator => "ios-simulator",
    };
    let mut t = translate(spirv, stage, opts, tools.msl_options())?;
    let mut shader = t.shader.compile(tools)?;
    t.metadata.build = Some(Build {
        namespace: namespace.into(),
        compiler: env!("PORT_SHADER_BUILD").into(),
        tools_hash: tools.fingerprint(),
        target: format!("{platform}-{}.{}", target.min_os.0, target.min_os.1),
        library_hash: hash128(&shader.metallib),
    });
    let json = &mut shader.reflection.json;
    if json.pop() != Some('}') {
        return Err(invalid("invalid Naga reflection object"));
    }
    let entry_json = serde_json::to_string(&opts.entry).unwrap_or_else(|_| "\"\"".into());
    json.push_str(&format!(
        r#","vulkan":{{"abi":1,"original_hash":"{:032x}","entry":{entry_json},"flags":{}}}}}"#,
        t.metadata.original_hash,
        opts.flags()
    ));
    shader.key = stage_key(namespace, spirv, stage, opts);
    shader.native_bindings = Some(NativeBindings::Vulkan(Box::new(t.metadata)));
    validate_artifact(&shader)?;
    Ok(shader)
}

pub fn compile_offline(
    spirv: &[u8],
    stage: ShaderStage,
    opts: &StageOptions,
    tools: &MetalToolchain,
) -> Result<CompiledShader, Error> {
    compile_in_namespace(
        &crate::native::native_namespace(tools),
        spirv,
        stage,
        opts,
        tools,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Manifest, ManifestKind, ManifestWriter};
    use crate::spirv_metal::{sample_vulkan_compute_spirv, MetalTarget};

    #[test]
    fn metadata_and_manifest_roundtrip() {
        let spirv = sample_vulkan_compute_spirv();
        let opts = StageOptions::from_parts("main".into(), vec![(3, 9), (1, 2)], true, false, false)
            .unwrap();
        assert_eq!(opts.specialization, vec![(1, 2), (3, 9)]);
        let t = translate(&spirv, ShaderStage::Compute, &opts, MetalTarget::ios(26, 0).msl).unwrap();
        let mut w = Writer::default();
        t.metadata.encode(&mut w);
        let mut r = Reader::new(&w.buf);
        let decoded = StageMetadata::decode(&mut r, ShaderStage::Compute).unwrap();
        assert_eq!(r.remaining(), 0);
        assert_eq!(decoded, t.metadata);

        let dir = std::env::temp_dir().join(format!("vk-manifest-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let writer = ManifestWriter::open(&dir).unwrap();
        assert!(writer.record_vulkan(&spirv, ShaderStage::Compute, &opts).unwrap());
        assert!(!writer.record_vulkan(&spirv, ShaderStage::Compute, &opts).unwrap());
        let loaded = Manifest::load_strict(&dir).unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert!(matches!(
            &loaded.entries[0].kind,
            ManifestKind::Vulkan { entry, specialization, optimize: true, flip_y: false, point_size: false }
                if entry == "main" && specialization == &[(1, 2), (3, 9)]
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires Xcode Metal and the macOS, iOS and Simulator SDKs"]
    fn offline_compiles_for_ios_and_simulator_and_macos() {
        let spirv = sample_vulkan_compute_spirv();
        let opts = StageOptions::from_parts("main".into(), vec![], true, false, false).unwrap();
        for (target, expected_prefix) in [
            (MetalTarget::macos(26, 0), "macos-26.0"),
            (MetalTarget::ios(26, 0), "ios-26.0"),
            (MetalTarget::ios_simulator(26, 0), "ios-simulator-26.0"),
        ] {
            let tools = MetalToolchain::discover(target).expect("discover Xcode Metal toolchain");
            let shader = compile_offline(&spirv, ShaderStage::Compute, &opts, &tools)
                .expect("offline compile vulkan stage");
            assert!(shader.metallib.starts_with(b"MTLB"));
            let meta = validate_artifact(&shader).expect("validate compiled artifact");
            assert_eq!(meta.build.as_ref().unwrap().target, expected_prefix);
            let mut w = Writer::default();
            crate::wire::put_shader(&mut w, &shader);
            let mut r = Reader::new(&w.buf);
            let round = crate::wire::get_shader(&mut r, shader.key).expect("decode wire shader");
            assert_eq!(round.key, shader.key);
            assert_eq!(round.metallib, shader.metallib);
            validate_artifact(&round).expect("validate decoded wire shader");
        }
    }
}
