//! File inspection works on a build host or a cache-only player. No compiler
//! discovery, device, or interpretation of a cache filename is needed.

use crate::spirv_metal::ApplePlatform;
use crate::{
    cache, hash::hash128, CompiledShader, Error, ShaderProducer, ShaderReflection, ShaderStage,
};

/// Platform and deployment version in the public MTLB header. Older libraries
/// may have no deployment tag. This does not identify an SDK build or a GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryTarget {
    pub platform: ApplePlatform,
    pub min_os: (u16, u16),
}

pub fn library_target(bytes: &[u8]) -> Option<LibraryTarget> {
    if !bytes.starts_with(b"MTLB") || bytes.len() < 88 {
        return None;
    }
    let platform = match bytes[11] {
        0x81 => ApplePlatform::MacOS,
        0x82 => ApplePlatform::Ios,
        0x87 => ApplePlatform::IosSimulator,
        _ => return None,
    };
    Some(LibraryTarget {
        platform,
        min_os: (
            u16::from_le_bytes([bytes[12], bytes[13]]),
            u16::from_le_bytes([bytes[14], bytes[15]]),
        ),
    })
}

/// Metadata retained by `shader-inspect` without keeping every library in memory.
#[derive(Debug, Clone)]
pub struct CachedShaderInfo {
    pub version: u8,
    pub key: u128,
    pub producer: ShaderProducer,
    pub reflection: ShaderReflection,
    pub native_bindings: Option<crate::native::NativeBindings>,
    pub metallib_len: usize,
    pub metallib_hash: u128,
    pub target: Option<LibraryTarget>,
}

impl CachedShaderInfo {
    pub(super) fn inspect(bytes: &[u8]) -> Result<(Self, Vec<MetalEntry>), Error> {
        let (shader, entries) = read_record(bytes)?;
        let info = Self {
            // The runtime decoder already checked the exact supported magic.
            version: cache::entry_version(bytes).expect("verified cache magic"),
            key: shader.key,
            producer: shader.producer,
            reflection: shader.reflection,
            native_bindings: shader.native_bindings,
            metallib_len: shader.metallib.len(),
            metallib_hash: hash128(&shader.metallib),
            target: library_target(&shader.metallib),
        };
        Ok((info, entries))
    }
}

/// Verify and read a standalone cache record. V2 has no producer tag.
/// V4 adds typed native bindings. Missing historical fields stay unknown.
/// A portable inventory must additionally check the key against its own index.
pub fn decode_aw2s(bytes: &[u8]) -> Result<CompiledShader, Error> {
    read_record(bytes).map(|(shader, _)| shader)
}

fn read_record(bytes: &[u8]) -> Result<(CompiledShader, Vec<MetalEntry>), Error> {
    let key = bytes
        .get(8..24)
        .ok_or_else(|| Error::InvalidInput("truncated .aw2s header".into()))?;
    let shader = cache::decode_entry(bytes, u128::from_le_bytes(key.try_into().unwrap()))?;
    let entries = verify_library(&shader)?;
    Ok((shader, entries))
}

pub(super) fn verify_library(shader: &CompiledShader) -> Result<Vec<MetalEntry>, Error> {
    if shader.stage != shader.reflection.stage
        || shader.function_name != shader.reflection.function_name
    {
        return Err(Error::InvalidInput(
            "shader stage or entry disagrees with its reflection".into(),
        ));
    }
    let entries = metal_entries(&shader.metallib)?;
    let entry = entries
        .iter()
        .find(|e| e.name == shader.function_name)
        .ok_or_else(|| {
            Error::InvalidInput(format!(
                "library has no public function named {:?}",
                shader.function_name
            ))
        })?;
    // Linked and synthesized Direct3D entries can have a different Metal
    // function class. Only check producers with a one-to-one stage mapping.
    if matches!(
        shader.producer,
        ShaderProducer::Naga | ShaderProducer::Msl | ShaderProducer::NativeSm13
    ) && entry.stage() != Some(shader.stage)
    {
        return Err(Error::InvalidInput(format!(
            "library export {:?} has type {}, recorded stage is {:?}",
            entry.name,
            entry.description(),
            shader.stage
        )));
    }
    Ok(entries)
}

/// Write the current wire version using the runtime codec. For byte-identical
/// copies of older records, verify with `decode_aw2s` and retain the input bytes.
pub fn encode_aw2s(shader: &CompiledShader) -> Vec<u8> {
    cache::encode_entry(shader)
}

fn malformed() -> Error {
    Error::InvalidInput("malformed or truncated MTLB library".into())
}

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], Error> {
    let (head, tail) = bytes.split_at_checked(n).ok_or_else(malformed)?;
    *bytes = tail;
    Ok(head)
}

fn u32_le(bytes: &mut &[u8]) -> Result<usize, Error> {
    Ok(u32::from_le_bytes(take(bytes, 4)?.try_into().unwrap()) as usize)
}

fn u64_le(bytes: &mut &[u8]) -> Result<usize, Error> {
    usize::try_from(u64::from_le_bytes(take(bytes, 8)?.try_into().unwrap()))
        .map_err(|_| malformed())
}

// MTLB stores four offset/length pairs after the file size. The function-list
// length excludes the leading count. Metadata can follow it before section 2.
fn sections(bytes: &[u8]) -> Result<&[u8], Error> {
    let mut header = bytes.get(16..88).ok_or_else(malformed)?;
    if !bytes.starts_with(b"MTLB") || u64_le(&mut header)? != bytes.len() {
        return Err(malformed());
    }
    let mut end = 88;
    let mut functions = &[][..];
    for section in 0..4 {
        let start = u64_le(&mut header)?;
        let size = u64_le(&mut header)?;
        if start < end || (section == 3 && size == 0) {
            return Err(malformed());
        }
        end = start.checked_add(size).ok_or_else(malformed)?;
        if section == 0 {
            end = end.checked_add(4).ok_or_else(malformed)?;
        }
        let data = bytes.get(start..end).ok_or_else(malformed)?;
        if section == 0 {
            functions = data;
        }
    }
    Ok(functions)
}

#[derive(Debug, Clone)]
pub(super) struct MetalEntry {
    pub name: String,
    pub kind: u8,
}

impl MetalEntry {
    pub fn into_summary(self) -> (String, String) {
        let stage = self.description();
        (self.name, stage)
    }

    pub fn stage(&self) -> Option<ShaderStage> {
        match self.kind {
            0 => Some(ShaderStage::Vertex),
            1 => Some(ShaderStage::Fragment),
            2 => Some(ShaderStage::Compute),
            7 => Some(ShaderStage::Mesh),
            8 => Some(ShaderStage::Amplification),
            _ => None,
        }
    }

    pub fn description(&self) -> String {
        self.stage()
            .map_or_else(|| format!("Metal type {}", self.kind), |s| format!("{s:?}"))
    }
}

/// Read only public function names and types. This does not validate AIR,
/// reflect resource accesses, or imply that a device can load the library.
pub(super) fn metal_entries(bytes: &[u8]) -> Result<Vec<MetalEntry>, Error> {
    let mut records = sections(bytes)?;
    let count = u32_le(&mut records)?;
    let mut entries = Vec::new();
    for _ in 0..count {
        let size = u32_le(&mut records)?.checked_sub(4).ok_or_else(malformed)?;
        let mut record = take(&mut records, size)?;
        let (mut name, mut kind) = (None, None);
        loop {
            let tag = take(&mut record, 4)?;
            if tag == b"ENDT" {
                break;
            }
            let n = u16::from_le_bytes(take(&mut record, 2)?.try_into().unwrap());
            let value = take(&mut record, n as usize)?;
            match tag {
                b"NAME" if name.is_none() => {
                    let s = std::ffi::CStr::from_bytes_with_nul(value)
                        .map_err(|_| malformed())?
                        .to_str()
                        .map_err(|_| malformed())?;
                    if s.is_empty() {
                        return Err(malformed());
                    }
                    name = Some(s.to_owned());
                }
                b"TYPE" if kind.is_none() && value.len() == 1 => kind = Some(value[0]),
                b"NAME" | b"TYPE" => return Err(malformed()),
                _ => {}
            }
        }
        if !record.is_empty() {
            return Err(malformed());
        }
        entries.push(MetalEntry {
            name: name.ok_or_else(malformed)?,
            kind: kind.ok_or_else(malformed)?,
        });
    }
    if !records.is_empty() {
        return Err(malformed());
    }
    Ok(entries)
}

#[cfg(all(test, target_os = "macos"))]
#[test]
#[ignore = "requires Xcode Metal tools with object and mesh support"]
fn public_object_and_mesh_types_and_recorded_stage_agree() {
    use super::{process_shader, OfflineOptions};
    use crate::spirv_metal::MetalTarget;
    let source = br#"
        #include <metal_stdlib>
        using namespace metal;
        struct V { float4 p [[position]]; };
        struct P { float4 c; };
        struct Payload { uint n; };
        [[object]] void init_grid(object_data Payload& p [[payload]], mesh_grid_properties grid) {
            p.n = 0;
            grid.set_threadgroups_per_grid(uint3(1));
        }
        [[mesh]] void emit_mesh(const object_data Payload& p [[payload]], mesh<V,P,1,1,topology::point> out) {
            out.set_primitive_count(p.n);
        }
        [[visible]] int helper(int x) { return x + 1; }
    "#;
    let mut opts = OfflineOptions {
        target: Some(MetalTarget::macos(26, 0)),
        ..Default::default()
    };
    opts.shader.stage = Some(ShaderStage::Amplification);
    let s = process_shader(None, source, &opts, None).unwrap();
    let mut record = s.compiled().unwrap().clone();
    assert_eq!(record.function_name, "init_grid");
    opts.target = None;
    opts.shader.stage = Some(ShaderStage::Mesh);
    let mesh = process_shader(None, &record.metallib, &opts, None).unwrap();
    assert_eq!(mesh.reflection().function_name, "emit_mesh");
    opts.shader.stage = None;
    opts.shader.entry_point = Some("helper".into());
    assert!(matches!(
        process_shader(None, &record.metallib, &opts, None),
        Err(Error::Unsupported(_))
    ));
    record.stage = ShaderStage::Vertex;
    record.reflection.stage = ShaderStage::Vertex;
    assert!(decode_aw2s(&encode_aw2s(&record)).is_err());
}
