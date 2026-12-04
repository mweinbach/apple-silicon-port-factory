//! Resolved DXR state, after collection import, renaming and AddToStateObject.
//! Only names, values and content hashes cross the process boundary. The runtime
//! rebuilds function tables, sampler addresses and shader identifiers on the device.

use super::{BinReader, BinWriter};
use crate::dxbc::ProgramKind;
use std::collections::BTreeMap;

// The ray payload has its own version. Version 1 links the indirect dispatch
// kernel and both wrappers, with full software typed-buffer masks. Keep the
// outer framing and the existing kinds' encodings unchanged.
const VERSION: u8 = 1;
const FULL_TBUF_ZERO_OTHERS: u8 = 1;
/// Specialization used by the indirect ray link. These state objects do not
/// lazily respecialize when a new typed view appears.
pub const TBUF_MASKS: (u64, u64) = (u64::MAX, u64::MAX);
const STAGES: [ProgramKind; 6] = [
    ProgramKind::RayGeneration,
    ProgramKind::Intersection,
    ProgramKind::AnyHit,
    ProgramKind::ClosestHit,
    ProgramKind::Miss,
    ProgramKind::Callable,
];

/// `D3D12_RAYTRACING_SHADER_CONFIG` (8 bytes).
#[allow(non_snake_case)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShaderConfig {
    pub MaxPayloadSizeInBytes: u32,
    pub MaxAttributeSizeInBytes: u32,
}

/// `D3D12_RAYTRACING_PIPELINE_CONFIG1` (8 bytes, CONFIG has only the first field).
#[allow(non_snake_case)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineConfig {
    pub MaxTraceRecursionDepth: u32,
    pub Flags: u32,
}

/// One resolved `D3D12_HIT_GROUP_DESC`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HitGroupDesc {
    pub export: String,
    pub hit_group_type: u32,
    pub any_hit: Option<String>,
    pub closest_hit: Option<String>,
    pub intersection: Option<String>,
}

/// The map key gives the public alias. The target names the original library entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RayExport {
    pub target_name: String,
    pub kind: ProgramKind,
    pub dxil_hash: u128,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStateRecipe {
    pub ty: u32,
    pub flags: u32,
    pub node_mask: u32,
    pub shader_config: Option<ShaderConfig>,
    pub pipeline_config: Option<PipelineConfig>,
    pub global_rs: Option<u128>,
    pub default_local_rs: Option<u128>,
    pub export_local_rs: BTreeMap<String, u128>,
    pub exports: BTreeMap<String, RayExport>,
    pub hit_groups: BTreeMap<String, HitGroupDesc>,
}

fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 4096 || name.contains('\0') {
        return Err("DXR recipe has an empty, oversized or NUL-containing name".into());
    }
    Ok(())
}

impl RayStateRecipe {
    pub fn visit_blob_hashes(&self, mut f: impl FnMut(u128)) {
        for hash in self
            .global_rs
            .into_iter()
            .chain(self.default_local_rs)
            .chain(self.export_local_rs.values().copied())
            .chain(self.exports.values().map(|e| e.dxil_hash))
        {
            f(hash);
        }
    }

    /// Validate the resolved link graph before conversion, including on replay.
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.ty, 3 | 4) {
            return Err(format!("DXR recipe requires an executable state, got type {}", self.ty));
        }
        if self.ty == 4 && self.exports.is_empty() && self.hit_groups.is_empty() {
            return Err("executable state has no DXR exports or groups".into());
        }
        // DXR limits. In particular never let an out-of-range unsigned depth
        // turn into the converter's negative sentinel during the i32 cast.
        if self.shader_config.is_some_and(|c| c.MaxAttributeSizeInBytes > 32) {
            return Err("DXR hit attributes exceed 32 bytes".into());
        }
        if self.pipeline_config.is_some_and(|c| c.MaxTraceRecursionDepth > 31) {
            return Err("DXR trace recursion depth exceeds 31".into());
        }
        if self.pipeline_config.is_some_and(|c| c.Flags & !0x300 != 0) {
            return Err("unsupported DXR pipeline flags".into());
        }
        for name in self.export_local_rs.keys() {
            check_name(name)?;
            if !self.exports.contains_key(name) && !self.hit_groups.contains_key(name) {
                return Err(format!("DXR local root refers to unknown export '{name}'"));
            }
        }
        for (name, e) in &self.exports {
            check_name(name)?;
            check_name(&e.target_name)?;
            if !STAGES.contains(&e.kind) {
                return Err(format!("DXR export '{name}' has unsupported kind {:?}", e.kind));
            }
        }
        for (name, g) in &self.hit_groups {
            check_name(name)?;
            if name != &g.export || self.exports.contains_key(name) {
                return Err(format!("DXR hit group '{name}' has a conflicting export name"));
            }
            if g.hit_group_type > 1 || (g.hit_group_type == 1) != g.intersection.is_some() {
                return Err(format!(
                    "DXR hit group '{name}' needs an intersection shader exactly for procedural geometry"
                ));
            }
            let mut local = self.export_local_rs.get(name);
            for (import, kind) in [
                (&g.closest_hit, ProgramKind::ClosestHit),
                (&g.any_hit, ProgramKind::AnyHit),
                (&g.intersection, ProgramKind::Intersection),
            ] {
                if let Some(n) = import {
                    if self.exports.get(n).map(|e| e.kind) != Some(kind) {
                        return Err(format!(
                            "DXR hit group '{name}' has missing or wrong {kind:?} import '{n}'"
                        ));
                    }
                    if let Some(rs) = self.export_local_rs.get(n) {
                        if local.is_some_and(|other| other != rs) {
                            return Err(format!(
                                "DXR hit group '{name}' has conflicting local roots at '{n}'"
                            ));
                        }
                        local = Some(rs);
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn encode(&self, w: &mut BinWriter) {
        w.u8(VERSION).u8(FULL_TBUF_ZERO_OTHERS).u32(self.ty).u32(self.flags).u32(self.node_mask);
        w.bool(self.shader_config.is_some());
        if let Some(c) = self.shader_config {
            w.u32(c.MaxPayloadSizeInBytes).u32(c.MaxAttributeSizeInBytes);
        }
        w.bool(self.pipeline_config.is_some());
        if let Some(c) = self.pipeline_config {
            w.u32(c.MaxTraceRecursionDepth).u32(c.Flags);
        }
        w.opt_u128(self.global_rs).opt_u128(self.default_local_rs);
        w.u32(self.export_local_rs.len() as u32);
        for (name, hash) in &self.export_local_rs {
            w.str(name).u128(*hash);
        }
        w.u32(self.exports.len() as u32);
        for (name, e) in &self.exports {
            let stage = STAGES.iter().position(|k| *k == e.kind).map_or(u8::MAX, |i| i as u8);
            w.str(name).str(&e.target_name).u8(stage).u128(e.dxil_hash);
        }
        w.u32(self.hit_groups.len() as u32);
        for (name, g) in &self.hit_groups {
            w.str(name).u32(g.hit_group_type);
            for import in [&g.any_hit, &g.closest_hit, &g.intersection] {
                w.bool(import.is_some());
                if let Some(n) = import {
                    w.str(n);
                }
            }
        }
    }

    pub(super) fn decode(r: &mut BinReader<'_>) -> Result<Self, String> {
        if r.u8()? != VERSION {
            return Err("unsupported DXR recipe version".into());
        }
        if r.u8()? != FULL_TBUF_ZERO_OTHERS {
            return Err("unsupported DXR specialization".into());
        }
        let mut state = Self {
            ty: r.u32()?,
            flags: r.u32()?,
            node_mask: r.u32()?,
            shader_config: if r.bool()? {
                Some(ShaderConfig { MaxPayloadSizeInBytes: r.u32()?, MaxAttributeSizeInBytes: r.u32()? })
            } else {
                None
            },
            pipeline_config: if r.bool()? {
                Some(PipelineConfig { MaxTraceRecursionDepth: r.u32()?, Flags: r.u32()? })
            } else {
                None
            },
            global_rs: r.opt_u128()?,
            default_local_rs: r.opt_u128()?,
            ..Self::default()
        };
        // Never reserve from an unchecked count. Reject duplicate or out-of-order
        // names so decoding and re-encoding cannot change the portable key.
        fn name<T>(r: &mut BinReader<'_>, map: &BTreeMap<String, T>) -> Result<String, String> {
            let n = r.string()?;
            if map.last_key_value().is_some_and(|(prev, _)| prev >= &n) {
                return Err("noncanonical DXR name order".into());
            }
            Ok(n)
        }
        for _ in 0..r.u32()? {
            let n = name(r, &state.export_local_rs)?;
            state.export_local_rs.insert(n, r.u128()?);
        }
        for _ in 0..r.u32()? {
            let n = name(r, &state.exports)?;
            let e = RayExport {
                target_name: r.string()?,
                kind: *STAGES.get(r.u8()? as usize).ok_or("unknown DXR stage")?,
                dxil_hash: r.u128()?,
            };
            state.exports.insert(n, e);
        }
        for _ in 0..r.u32()? {
            let n = name(r, &state.hit_groups)?;
            let hit_group_type = r.u32()?;
            let mut import = || if r.bool()? { r.string().map(Some) } else { Ok(None) };
            let group = HitGroupDesc {
                export: n.clone(),
                hit_group_type,
                any_hit: import()?,
                closest_hit: import()?,
                intersection: import()?,
            };
            state.hit_groups.insert(n, group);
        }
        state.validate()?;
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pso_manifest::{
        decode_recipe, encode_framed_payload, encode_recipe, parse_records, PsoRecipe,
    };

    fn state() -> RayStateRecipe {
        let mut r = RayStateRecipe {
            ty: 3,
            flags: 4,
            node_mask: 1,
            shader_config: Some(ShaderConfig { MaxPayloadSizeInBytes: 16, MaxAttributeSizeInBytes: 8 }),
            pipeline_config: Some(PipelineConfig { MaxTraceRecursionDepth: 2, Flags: 0 }),
            global_rs: Some(1),
            default_local_rs: Some(2),
            export_local_rs: BTreeMap::from([("group".into(), 3)]),
            ..Default::default()
        };
        for (name, kind, dxil_hash) in [
            ("rg", ProgramKind::RayGeneration, 4),
            ("miss", ProgramKind::Miss, 4),
            ("call", ProgramKind::Callable, 4),
            ("closest", ProgramKind::ClosestHit, 5),
            ("any", ProgramKind::AnyHit, 5),
            ("other", ProgramKind::AnyHit, 5),
            ("isect", ProgramKind::Intersection, 5),
        ] {
            r.exports
                .insert(name.into(), RayExport { target_name: format!("original_{name}"), kind, dxil_hash });
        }
        r.hit_groups.insert(
            "group".into(),
            HitGroupDesc {
                export: "group".into(),
                hit_group_type: 1,
                any_hit: Some("any".into()),
                closest_hit: Some("closest".into()),
                intersection: Some("isect".into()),
            },
        );
        r
    }

    fn encode(s: RayStateRecipe) -> Vec<u8> {
        encode_recipe(&PsoRecipe::Raytracing { state: Box::new(s) })
    }

    #[test]
    fn legacy_v1_and_ray_records_can_share_a_stream() {
        // A hand-encoded historical compute payload locks down the old tags
        // and field order independently of the current encoder.
        let mut old = vec![1, 1];
        old.extend_from_slice(&7u128.to_le_bytes());
        old.extend_from_slice(&8u128.to_le_bytes());
        old.extend_from_slice(&[1, 0]);
        let ray = encode(state());
        let mut stream = encode_framed_payload(&old);
        stream.extend(encode_framed_payload(&ray));
        let (rows, clean) = parse_records(&stream);
        assert!(clean);
        assert_eq!(rows.len(), 2);
        assert_eq!(encode_recipe(&rows[0].recipe), old);
        assert_eq!(encode_recipe(&rows[1].recipe), ray);
        let blobs: std::collections::BTreeSet<_> = rows[1].recipe.blob_hashes().into_iter().collect();
        assert_eq!(blobs, [1, 2, 3, 4, 5].into_iter().collect());
        stream.pop();
        assert_eq!(parse_records(&stream), (rows[..1].to_vec(), false));
    }

    #[test]
    fn state_identity_binds_aliases_imports_roots_and_configuration() {
        let key = |s| decode_recipe(&encode(s)).unwrap().key;
        let original = key(state());
        let mut reordered = state();
        reordered.exports = reordered.exports.into_iter().rev().collect();
        assert_eq!(key(reordered), original);
        let changes: &[fn(&mut RayStateRecipe)] = &[
            |s| s.ty = 4,
            |s| s.flags ^= 1,
            |s| s.node_mask = 2,
            |s| s.shader_config.as_mut().unwrap().MaxPayloadSizeInBytes += 1,
            |s| s.shader_config.as_mut().unwrap().MaxAttributeSizeInBytes += 4,
            |s| s.pipeline_config.as_mut().unwrap().MaxTraceRecursionDepth += 1,
            |s| s.pipeline_config.as_mut().unwrap().Flags = 0x100,
            |s| s.global_rs = None,
            |s| s.default_local_rs = None,
            |s| *s.export_local_rs.get_mut("group").unwrap() = 99,
            |s| s.exports.get_mut("any").unwrap().dxil_hash ^= 42,
            |s| s.exports.get_mut("rg").unwrap().target_name.push('2'),
            |s| {
                let e = s.exports.remove("miss").unwrap();
                s.exports.insert("renamed".into(), e);
            },
            |s| s.hit_groups.get_mut("group").unwrap().any_hit = Some("other".into()),
        ];
        for change in changes {
            let mut changed = state();
            change(&mut changed);
            assert_ne!(key(changed), original);
        }
    }

    #[test]
    fn malformed_or_unsupported_state_never_decodes_as_a_different_link() {
        let bytes = encode(state());
        for n in 0..bytes.len() {
            assert!(decode_recipe(&bytes[..n]).is_err());
        }
        for offset in [2, 3] {
            // payload version and specialization policy
            let mut bad = bytes.clone();
            bad[offset] = 99;
            assert!(decode_recipe(&bad).is_err());
        }
        let invalid: &[fn(&mut RayStateRecipe)] = &[
            |s| s.ty = 0,
            |s| s.shader_config.as_mut().unwrap().MaxAttributeSizeInBytes = 33,
            |s| s.pipeline_config.as_mut().unwrap().MaxTraceRecursionDepth = u32::MAX,
            |s| s.pipeline_config.as_mut().unwrap().Flags = 0x800,
            |s| s.exports.get_mut("rg").unwrap().kind = ProgramKind::Compute,
            |s| s.exports.get_mut("miss").unwrap().target_name.push('\0'),
            |s| s.hit_groups.get_mut("group").unwrap().intersection = None,
            |s| s.hit_groups.get_mut("group").unwrap().any_hit = Some("rg".into()),
            |s| {
                s.export_local_rs.insert("any".into(), 999);
            },
            |s| {
                s.export_local_rs.insert("missing".into(), 3);
            },
        ];
        for change in invalid {
            let mut bad = state();
            change(&mut bad);
            assert!(bad.validate().is_err());
            assert!(decode_recipe(&encode(bad)).is_err());
        }
    }
}
