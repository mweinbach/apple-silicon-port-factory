//! SM5 hull and domain shader state, phase metadata and portable declaration
//! scanning for `native_dxil::tessellation::check_link` (no PSV0 required).
use super::ir::Step;
use super::operand::{IndexReg, Local};
use super::tokens;
use super::Error::{self, Invalid, Unsupported};
use crate::{dxbc::Container, ShaderStage};
use std::collections::BTreeMap;

/// Tessellation stage declarations extracted from `SHEX` tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tessellation {
    pub inputs: u32,
    pub outputs: u32,
    pub domain: u32,
    pub partition: u32,
    pub topology: u32,
    pub limit: f32,
}

impl Default for Tessellation {
    fn default() -> Self {
        Self {
            inputs: 0,
            outputs: 0,
            domain: 0,
            partition: 0,
            topology: 0,
            limit: 64.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PhaseKind {
    None,
    #[default]
    Main,
    HullDecls,
    ControlPoint,
    Fork,
    Join,
}

#[derive(Debug)]
pub(super) struct HullPhase {
    pub kind: PhaseKind,
    pub instances: u32,
    pub locals: BTreeMap<Local, u8>,
    pub indexable_temps: BTreeMap<u32, (u32, u32)>,
    pub code: Vec<Step>,
    pub has_indexed_output: bool,
}

#[derive(Debug, Default)]
pub(super) struct TessDecls {
    pub info: Tessellation,
    pub has_limit: bool,
}

impl TessDecls {
    pub fn declare(&mut self, stage: ShaderStage, op: u32, flags: u32, r: &mut super::operand::Reader<'_>) -> Result<(), Error> {
        let hull = stage == ShaderStage::Hull;
        match op {
            147 => {
                super::ir::controls(flags, 0x3f << 11)?;
                let n = (flags >> 11) & 0x3f;
                if self.info.inputs != 0 || !(1..=32).contains(&n) {
                    return Err(Invalid(format!("invalid or duplicate input control point count {n}")));
                }
                self.info.inputs = n;
            }
            148 if hull => {
                super::ir::controls(flags, 0x3f << 11)?;
                let n = (flags >> 11) & 0x3f;
                if self.info.outputs != 0 || !(1..=32).contains(&n) {
                    return Err(Invalid(format!("invalid or duplicate output control point count {n}")));
                }
                self.info.outputs = n;
            }
            149 => {
                super::ir::controls(flags, 0x3 << 11)?;
                let d = (flags >> 11) & 0x3;
                if self.info.domain != 0 || !(1..=3).contains(&d) {
                    return Err(Invalid(format!("invalid or duplicate tessellator domain {d}")));
                }
                self.info.domain = d;
            }
            150 if hull => {
                super::ir::controls(flags, 0x7 << 11)?;
                let p = (flags >> 11) & 0x7;
                if self.info.partition != 0 || !(1..=4).contains(&p) {
                    return Err(Invalid(format!("invalid or duplicate tessellator partitioning {p}")));
                }
                self.info.partition = p;
            }
            151 if hull => {
                super::ir::controls(flags, 0x7 << 11)?;
                let t = (flags >> 11) & 0x7;
                if self.info.topology != 0 || !(1..=4).contains(&t) {
                    return Err(Invalid(format!("invalid or duplicate tessellator output primitive {t}")));
                }
                self.info.topology = t;
            }
            152 if hull => {
                super::ir::controls(flags, 0)?;
                let v = f32::from_bits(r.word()?);
                if self.has_limit || !(1.0..=64.0).contains(&v) {
                    return Err(Invalid(format!("invalid or duplicate max tessellation factor {v}")));
                }
                self.info.limit = v;
                self.has_limit = true;
            }
            _ => return Err(Invalid(format!("tessellation declaration {op:#x} outside hull shader"))),
        }
        Ok(())
    }

    pub fn validate(&self, stage: ShaderStage) -> Result<(), Error> {
        if self.info.inputs == 0 || self.info.domain == 0 {
            return Err(Invalid("missing tessellation control point count or domain".into()));
        }
        if stage == ShaderStage::Hull {
            if self.info.outputs == 0 || self.info.partition == 0 || self.info.topology == 0 {
                return Err(Invalid("missing hull output count, partitioning or output primitive".into()));
            }
            if self.info.topology != 1 && (self.info.domain == 1) != (self.info.topology == 2) {
                return Err(Invalid("incompatible tessellation domain and output primitive".into()));
            }
        }
        Ok(())
    }
}

/// Read PSV0-equivalent stage state directly from SM4/SM5 `SHDR`/`SHEX` tokens.
/// Returns `[inputs, outputs, domain, topology]` for HS, `[inputs, 0, domain, 0]`
/// for DS, and `[input_primitive, 0, 0, 0]` for GS.
pub(crate) fn legacy_state(c: &Container<'_>) -> Result<[u32; 4], Error> {
    let (stage, words) = tokens::program(c, None)?;
    if matches!(stage, ShaderStage::Hull | ShaderStage::Domain) && (words[0] & 0xffff) != 0x50 {
        return Err(Invalid("hull and domain shaders require SM5.0".into()));
    }
    let instructions = tokens::instructions(&words)?;
    match stage {
        ShaderStage::Geometry => {
            let mut prim = 0u32;
            for i in instructions {
                if i.opcode() == 93 {
                    let n = (i.words[0] >> 11) & 0x3f;
                    if i.words.len() != 1 || prim != 0 || n == 0 {
                        return Err(Invalid("invalid or duplicate dcl_inputprimitive".into()));
                    }
                    prim = n;
                }
            }
            if prim == 0 {
                return Err(Invalid("missing dcl_inputprimitive".into()));
            }
            Ok([prim, 0, 0, 0])
        }
        ShaderStage::Hull | ShaderStage::Domain => {
            let mut decls = TessDecls::default();
            let mut in_decls = stage == ShaderStage::Domain;
            let mut seen_decls = in_decls;
            for i in instructions {
                let op = i.opcode();
                if op == 53 {
                    continue;
                }
                if stage == ShaderStage::Hull {
                    match op {
                        113 => {
                            if seen_decls || i.words.len() != 1 || i.words[0] & 0xfff800 != 0 {
                                return Err(Invalid("invalid or duplicate hs_decls".into()));
                            }
                            in_decls = true;
                            seen_decls = true;
                            continue;
                        }
                        114..=116 => {
                            if !seen_decls {
                                return Err(Invalid("hull phase before hs_decls".into()));
                            }
                            in_decls = false;
                            continue;
                        }
                        _ if !seen_decls => {
                            return Err(Invalid("hull shader must begin with hs_decls".into()));
                        }
                        _ => {}
                    }
                }
                if matches!(op, 147..=152) {
                    if !in_decls {
                        return Err(Invalid("tessellation declaration outside hs_decls".into()));
                    }
                    let mut r = super::operand::Reader(&i.words[1..]);
                    decls.declare(stage, op, i.words[0] & 0xfff800, &mut r)?;
                    r.finish()?;
                }
            }
            decls.validate(stage)?;
            let d = decls.info;
            Ok([d.inputs, d.outputs, d.domain, d.topology])
        }
        _ => Err(Unsupported(format!("legacy tessellation state for {stage:?}"))),
    }
}

/// Check that a dynamic output write uses the phase's own instance index so
/// definite-write analysis can account for all `instances` lanes cleanly.
pub(super) fn instance_index_for(kind: PhaseKind, reg: IndexReg) -> bool {
    matches!(
        (kind, reg),
        (PhaseKind::Fork, IndexReg::ForkInstanceId) | (PhaseKind::Join, IndexReg::JoinInstanceId)
    )
}

#[cfg(test)]
mod tests {
    use crate::{
        dxbc, native_dxbc, native_dxil::tessellation, root_signature::RootSignatureVersion,
        CompileOptions, CompileRequest, DescriptorRange, DescriptorRangeType, RootDescriptor,
        RootDescriptorKind, RootParameter, RootParameterKind, RootSignature, RootSignatureDesc,
        ShaderStage,
    };
    use std::sync::Arc;

    fn le(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn shex(version: u32, body: &[u32]) -> Vec<u8> {
        let mut w = vec![version, body.len() as u32 + 2];
        w.extend_from_slice(body);
        le(&w)
    }

    fn sig(entries: &[(&str, u32, u32, u32, u32, u8, u8)]) -> Vec<u8> {
        let mut w = vec![entries.len() as u32, 8];
        let mut str_off = 8 + entries.len() * 24;
        let mut strs = Vec::new();
        for &(name, idx, sv, comp, reg, mask, rw) in entries {
            w.extend_from_slice(&[str_off as u32, idx, sv, comp, reg, u32::from(mask) | (u32::from(rw) << 8)]);
            strs.extend_from_slice(name.as_bytes());
            strs.push(0);
            while strs.len() % 4 != 0 {
                strs.push(0);
            }
            str_off = 8 + entries.len() * 24 + strs.len();
        }
        let mut out = le(&w);
        out.extend_from_slice(&strs);
        out
    }

    fn table_uav_root() -> Arc<RootSignature> {
        RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_0,
            parameters: vec![RootParameter {
                visibility: 0,
                kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                    range_type: DescriptorRangeType::Uav,
                    num_descriptors: 1,
                    base_shader_register: 0,
                    register_space: 0,
                    offset_in_descriptors_from_table_start: 0,
                    flags: 0,
                }]),
            }],
            static_samplers: vec![],
            flags: 0,
        })
    }

    #[test]
    fn dxbc_uav_counters_alloc_consume_and_reject_invalid() {
        let cs = |dcl_word: u32, stride: u32, op_word: u32, dst_words: &[u32]| {
            let mut body = vec![
                dcl_word, 0x0011_e000, 0, stride,
                0x0200_0068, 1,
                0x0400_009b, 1, 1, 1,
                op_word,
            ];
            body.extend_from_slice(dst_words);
            body.extend_from_slice(&[0x0011_e000, 0, 0x0100_003e]);
            dxbc::build_container(&[(*b"SHEX", &shex(0x0005_0050, &body))])
        };
        let root = table_uav_root();
        let opts = CompileOptions::default();
        // alloc with _opc flag into r0.y
        let alloc = cs(0x0480_009e, 16, 0x0500_00b2, &[0x0010_0022, 0]);
        let t = native_dxbc::translate(&CompileRequest::new(&alloc, Some(&root), &opts)).unwrap();
        assert_eq!(t.bindings.len(), 1);
        assert!(t.bindings[0].counter && t.bindings[0].read && t.bindings[0].write);
        assert!(t.msl.contains("atomic_fetch_add"));
        // consume without _opc flag (ConsumeStructuredBuffer) into null destination
        let consume = cs(0x0400_009e, 16, 0x0400_00b3, &[0x0000_d000]);
        let tc = native_dxbc::translate(&CompileRequest::new(&consume, Some(&root), &opts)).unwrap();
        assert!(tc.bindings[0].counter);
        assert!(tc.msl.contains("atomic_fetch_sub") && tc.msl.contains("- 1u"));
        // 256-byte NVAPI stride ambiguity is rejected as Unsupported
        let nvapi = cs(0x0480_009e, 256, 0x0500_00b2, &[0x0010_0012, 0]);
        assert!(native_dxbc::translate(&CompileRequest::new(&nvapi, Some(&root), &opts))
            .unwrap_err()
            .is_unsupported());
        // Root descriptor cannot carry a counter
        let root_desc = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_0,
            parameters: vec![RootParameter {
                visibility: 0,
                kind: RootParameterKind::Descriptor(
                    RootDescriptorKind::Uav,
                    RootDescriptor {
                        shader_register: 0,
                        register_space: 0,
                        flags: 0,
                    },
                ),
            }],
            static_samplers: vec![],
            flags: 0,
        });
        assert!(!native_dxbc::translate(&CompileRequest::new(&alloc, Some(&root_desc), &opts))
            .unwrap_err()
            .is_unsupported());
        // Vertex and Fragment UAV counters are accepted (Fragment guarded against helper lanes);
        // Geometry/Hull linked pre-raster stages remain rejected.
        let ps = dxbc::build_container(&[
            (*b"ISGN", &sig(&[])),
            (*b"OSGN", &sig(&[])),
            (*b"SHEX", &shex(0x0000_0050, &[
                0x0480_009e, 0x0011_e000, 0, 16,
                0x0400_00b2, 0x0000_d000, 0x0011_e000, 0,
                0x0100_003e,
            ])),
        ]);
        let tp = native_dxbc::translate(&CompileRequest::new(&ps, Some(&root), &opts)).unwrap();
        assert!(tp.bindings[0].counter && tp.msl.contains("simd_is_helper_thread"));
        let vs_cnt = dxbc::build_container(&[
            (*b"ISGN", &sig(&[])),
            (*b"OSGN", &sig(&[("SV_Position", 0, 1, 3, 0, 15, 0)])),
            (*b"SHEX", &shex(0x0001_0050, &[
                0x0480_009e, 0x0011_e000, 0, 16,
                0x0400_0067, 0x0010_20f2, 0, 1,
                0x0400_00b2, 0x0000_d000, 0x0011_e000, 0,
                0x0500_0036, 0x0010_20f2, 0, 0x0000_4001, 0,
                0x0100_003e,
            ])),
        ]);
        assert!(native_dxbc::translate(&CompileRequest::new(&vs_cnt, Some(&root), &opts)).unwrap().bindings[0].counter);
        let gs_cnt = dxbc::build_container(&[
            (*b"ISGN", &sig(&[("SV_Position", 0, 1, 3, 0, 15, 15)])),
            (*b"OSGN", &sig(&[("SV_Position", 0, 1, 3, 0, 15, 0)])),
            (*b"SHEX", &shex(0x0002_0050, &[
                0x0480_009e, 0x0011_e000, 0, 16,
                0x0100_085d, // dcl_inputprimitive point
                0x0100_085c, // dcl_outputtopology pointlist
                0x0200_005e, 1, // dcl_maxout 1
                0x0500_0061, 0x0020_10f2, 1, 0, 1,
                0x0400_0067, 0x0010_20f2, 0, 1,
                0x0400_00b2, 0x0000_d000, 0x0011_e000, 0,
                0x0100_003e,
            ])),
        ]);
        assert!(native_dxbc::translate(&CompileRequest::new(&gs_cnt, Some(&root), &opts))
            .unwrap_err()
            .is_unsupported());
    }

    #[test]
    fn dxbc_hull_domain_instanced_fork_join_quad_and_isoline() {
        let pos_in = sig(&[("POSITION", 0, 0, 3, 0, 15, 15)]);
        let pos_out = sig(&[("POSITION", 0, 0, 3, 0, 15, 0)]);
        let sv_pos = sig(&[("SV_Position", 0, 1, 3, 0, 15, 0)]);
        let vs = dxbc::build_container(&[
            (*b"ISGN", &pos_in),
            (*b"OSGN", &pos_out),
            (*b"SHEX", &shex(0x0001_0050, &[
                0x0300_005f, 0x0010_10f2, 0,
                0x0300_0065, 0x0010_20f2, 0,
                0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
                0x0100_003e,
            ])),
        ]);
        // Quad HS with explicit control-point phase, instanced fork phase (4 edges via vForkInstanceID),
        // and join phase reading vpc0.x to write inside factors o4.x, o5.x.
        let pcsg = sig(&[
            ("SV_TessFactor", 0, 11, 3, 0, 1, 0),
            ("SV_TessFactor", 1, 11, 3, 1, 1, 0),
            ("SV_TessFactor", 2, 11, 3, 2, 1, 0),
            ("SV_TessFactor", 3, 11, 3, 3, 1, 0),
            ("SV_InsideTessFactor", 0, 12, 3, 4, 1, 0),
            ("SV_InsideTessFactor", 1, 12, 3, 5, 1, 0),
        ]);
        // Operand encodings:
        // vOutputControlPointID (kind 22, 0D, scalar): 0x0001_6001
        // vForkInstanceID (kind 23, 0D, scalar): 0x0001_7001
        // vicp[vOutputControlPointID][0].xyzw (kind 25, 2D, repr0=2, repr1=0, swiz xyzw): 0x00a1_9e46
        // o[vForkInstanceID].x (kind 2, 1D, repr0=2, mask x): 0x0090_2012
        let hs = dxbc::build_container(&[
            (*b"ISGN", &pos_in),
            (*b"OSGN", &pos_out),
            (*b"PCSG", &pcsg),
            (*b"SHEX", &shex(0x0003_0050, &[
                0x0100_0071, // hs_decls
                0x0100_2093, // dcl_input_control_point_count 4
                0x0100_2094, // dcl_output_control_point_count 4
                0x0100_1895, // dcl_tess_domain quad (3)
                0x0100_0896, // dcl_tess_partitioning integer (1)
                0x0100_1897, // dcl_tess_output_primitive tri_cw (3)
                0x0200_0098, 0x4080_0000, // max_tessfactor 4.0
                0x0100_0072, // hs_control_point_phase
                0x0200_005f, 0x0001_6001, // dcl_input vOutputControlPointID
                0x0400_005f, 0x0021_90f2, 4, 0, // dcl_input vicp[4][0].xyzw
                0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
                0x0600_0036, 0x0010_20f2, 0, 0x00a1_9e46, 0x0001_6001, 0, // mov o0, vicp[vOutputControlPointID][0]
                0x0100_003e, // ret
                0x0100_0073, // hs_fork_phase
                0x0200_0099, 4, // dcl_hs_fork_phase_instance_count 4
                0x0200_005f, 0x0001_7001, // dcl_input vForkInstanceID
                0x0400_0067, 0x0010_2012, 0, 11,
                0x0400_0067, 0x0010_2012, 1, 11,
                0x0400_0067, 0x0010_2012, 2, 11,
                0x0400_0067, 0x0010_2012, 3, 11,
                0x0400_005b, 0x0010_2012, 0, 4, // dcl_indexrange o0.x, 4
                0x0500_0036, 0x0090_2012, 0x0001_7001, 0x0000_4001, 0x4000_0000, // mov o[vForkInstanceID].x, l(2.0)
                0x0100_003e, // ret
                0x0100_0074, // hs_join_phase
                0x0300_005f, 0x0011_b012, 0, // dcl_input vpc0.x
                0x0400_0067, 0x0010_2012, 4, 12,
                0x0400_0067, 0x0010_2012, 5, 12,
                0x0500_0036, 0x0010_2012, 4, 0x0011_b00a, 0, // mov o4.x, vpc0.x
                0x0500_0036, 0x0010_2012, 5, 0x0011_b00a, 0, // mov o5.x, vpc0.x
                0x0100_003e, // ret
            ])),
        ]);
        let ds = dxbc::build_container(&[
            (*b"ISGN", &pos_in),
            (*b"OSGN", &sv_pos),
            (*b"PCSG", &sig(&[("SV_TessFactor", 0, 11, 3, 0, 1, 0)])),
            (*b"SHEX", &shex(0x0004_0050, &[
                0x0100_2093, // dcl_input_control_point_count 4
                0x0100_1895, // dcl_tess_domain quad (3)
                0x0200_005f, 0x0001_c032, // dcl_input vDomain.xy
                0x0400_005f, 0x0021_90f2, 4, 0, // dcl_input vicp[4][0].xyzw
                0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
                0x0600_0036, 0x0010_20f2, 0, 0x0021_9e46, 0, 0, // mov o0, vicp[0][0]
                0x0100_003e,
            ])),
        ]);
        let link = tessellation::check_link(&vs, &hs, &ds, None, None).unwrap();
        assert_eq!((link.inputs, link.outputs, link.domain, link.topology), (4, 4, 3, 3));
        let vs_o = tessellation::stage_options(ShaderStage::Vertex);
        let hs_o = tessellation::stage_options(ShaderStage::Hull);
        let ds_o = tessellation::stage_options(ShaderStage::Domain);
        assert!(native_dxbc::translate(&CompileRequest::new(&vs, None, &vs_o)).unwrap().msl.contains(tessellation::VERTEX_ENTRY));
        assert!(native_dxbc::translate(&CompileRequest::new(&hs, None, &hs_o)).unwrap().msl.contains("pf_hs_phase_"));
        assert!(native_dxbc::translate(&CompileRequest::new(&ds, None, &ds_o)).unwrap().msl.contains("pf_tess_triangles"));
        // Compact and multi-patch compact layouts now apply to DXBC HS+DS too.
        let (chs_o, cds_o) = link.native_pair_options();
        assert_ne!(chs_o.metal_function_name, hs_o.metal_function_name);
        assert!(native_dxbc::translate(&CompileRequest::new(&hs, None, &chs_o)).unwrap().msl.contains(chs_o.metal_function_name.as_deref().unwrap()));
        assert!(native_dxbc::translate(&CompileRequest::new(&ds, None, &cds_o)).unwrap().msl.contains(cds_o.metal_function_name.as_deref().unwrap()));
        let (mhs_o, mds_o) = link.native_compat_pair_options();
        assert!(mhs_o.metal_function_name.as_deref().unwrap().contains("p8"));
        assert!(native_dxbc::translate(&CompileRequest::new(&hs, None, &mhs_o)).unwrap().msl.contains("struct PFInRegs"));
        assert!(native_dxbc::translate(&CompileRequest::new(&ds, None, &mds_o)).unwrap().msl.contains("PFTessPatch"));
        // Standalone non-emulated HS/DS stays declined.
        assert!(native_dxbc::translate(&CompileRequest::new(&hs, None, &CompileOptions::default()))
            .unwrap_err()
            .is_unsupported());
        // Swapped isoline SV_TessFactor sysvals are rejected as invalid.
        let bad_iso = dxbc::build_container(&[
            (*b"ISGN", &pos_in),
            (*b"OSGN", &pos_out),
            (*b"PCSG", &sig(&[
                ("SV_TessFactor", 0, 15, 3, 0, 1, 0),
                ("SV_TessFactor", 1, 16, 3, 1, 1, 0),
            ])),
            (*b"SHEX", &shex(0x0003_0050, &[
                0x0100_0071, 0x0100_1093, 0x0100_1094, 0x0100_0895, 0x0100_0896, 0x0100_1097,
                0x0100_0073,
                0x0400_0067, 0x0010_2012, 0, 15,
                0x0400_0067, 0x0010_2012, 1, 16,
                0x0500_0036, 0x0010_2012, 0, 0x0000_4001, 0x3f80_0000,
                0x0500_0036, 0x0010_2012, 1, 0x0000_4001, 0x3f80_0000,
                0x0100_003e,
            ])),
        ]);
        assert!(!native_dxbc::translate(&CompileRequest::new(&bad_iso, None, &hs_o))
            .unwrap_err()
            .is_unsupported());
        // Non-counter UAV in DXBC DS is accepted; counter UAV in DXBC DS stays rejected.
        let ds_uav = |op_words: &[u32]| dxbc::build_container(&[
            (*b"ISGN", &pos_in),
            (*b"OSGN", &sv_pos),
            (*b"PCSG", &sig(&[("SV_TessFactor", 0, 11, 3, 0, 1, 0)])),
            (*b"SHEX", &shex(0x0004_0050, &[
                &[
                    0x0400_009e, 0x0011_e000, 0, 16,
                    0x0100_2093, 0x0100_1895,
                    0x0200_005f, 0x0001_c032,
                    0x0400_005f, 0x0021_90f2, 4, 0,
                    0x0400_0067, 0x0010_20f2, 0, 1,
                ],
                op_words,
                &[0x0600_0036, 0x0010_20f2, 0, 0x0021_9e46, 0, 0, 0x0100_003e],
            ].concat())),
        ]);
        let ds_store = ds_uav(&[0x0900_00a8, 0x0011_e012, 0, 0x0000_4001, 0, 0x0000_4001, 0, 0x0000_4001, 1]);
        assert!(native_dxbc::translate(&CompileRequest::new(&ds_store, None, &ds_o)).is_ok());
        let ds_cnt = ds_uav(&[0x0400_00b2, 0x0000_d000, 0x0011_e000, 0]);
        assert!(native_dxbc::translate(&CompileRequest::new(&ds_cnt, None, &ds_o)).unwrap_err().is_unsupported());
    }

    #[test]
    fn dxbc_atomics_sync_xtemp_comparison_and_fine_derivs() {
        let ins = |b: &mut Vec<u32>, op: u32, flags: u32, args: &[u32]| {
            b.push((op & 0x7ff) | (flags & 0xfff800) | (((args.len() + 1) as u32) << 24));
            b.extend_from_slice(args);
        };
        let opts = CompileOptions::default();
        let mut b = Vec::new();
        ins(&mut b, 157, 0, &[0x0011_e000, 0]); // dcl_uav_raw u0
        ins(&mut b, 161, 0, &[0x0010_7000, 0]); // dcl_resource_raw t0 (promoted to atomic_uint*)
        ins(&mut b, 104, 0, &[2]); // dcl_temps 2
        ins(&mut b, 105, 0, &[0, 4, 4]); // dcl_indexableTemp x0[4], 4
        ins(&mut b, 155, 0, &[4, 1, 1]); // dcl_thread_group 4,1,1
        ins(&mut b, 54, 0, &[0x0010_0012, 0, 0x0000_4001, 1]); // mov r0.x, 1
        ins(&mut b, 54, 0, &[0x0620_3012, 0, 0, 0x0010_000a, 0, 0x0000_4001, 42]); // mov x0[r0.x+0].x, 42
        ins(&mut b, 165, 0, &[0x0010_0012, 1, 0x0000_4001, 0, 0x0010_7e46, 0]); // ld_raw r1.x, 0, t0
        ins(&mut b, 180, 0, &[0x0010_0012, 1, 0x0011_e000, 0, 0x0000_4001, 0, 0x0620_3e46, 0, 0, 0x0010_000a, 0]); // imm_atomic_iadd
        ins(&mut b, 185, 0, &[0x0010_0012, 1, 0x0011_e000, 0, 0x0000_4001, 0, 0x0000_4001, 0, 0x0000_4001, 7]); // imm_atomic_cmp_exch
        ins(&mut b, 187, 0, &[0x0010_0012, 1, 0x0011_e000, 0, 0x0000_4001, 0, 0x0000_4001, 3]); // imm_atomic_imin
        ins(&mut b, 184, 0, &[0x0010_0012, 1, 0x0011_e000, 0, 0x0000_4001, 0, 0x0000_4001, 9]); // imm_atomic_exch
        ins(&mut b, 190, 0x4000, &[]); // sync_uglobal
        ins(&mut b, 190, 0x5800, &[]); // sync_g_t_uglobal
        ins(&mut b, 190, 0x2000, &[]); // sync_ugroup
        ins(&mut b, 62, 0, &[]);
        let cs = dxbc::build_container(&[(*b"SHEX", &shex(0x0005_0050, &b))]);
        let t = native_dxbc::translate(&CompileRequest::new(&cs, None, &opts)).unwrap();
        assert!(t.bindings.iter().any(|r| r.class == DescriptorRangeType::Uav && r.atomic));
        assert!(t.msl.contains("pf_xload") && t.msl.contains("device atomic_uint *"));
        assert!(t.msl.contains("atomic_compare_exchange_weak_explicit") && t.msl.contains("atomic_exchange_explicit"));
        assert!(t.msl.contains("thread_scope_device") && t.msl.contains("threadgroup_barrier"));
        // sync 0 and combined ugroup+uglobal are invalid.
        for bad_flags in [0u32, 0x6000] {
            let mut bb = Vec::new();
            ins(&mut bb, 155, 0, &[1, 1, 1]);
            ins(&mut bb, 190, bad_flags, &[]);
            ins(&mut bb, 62, 0, &[]);
            let bad = dxbc::build_container(&[(*b"SHEX", &shex(0x0005_0050, &bb))]);
            assert!(!native_dxbc::translate(&CompileRequest::new(&bad, None, &opts)).unwrap_err().is_unsupported());
        }
        // Pixel: ddx_fine, ddy_fine, sample_c, sample_c_lz, gather4_c
        let mut pb = Vec::new();
        ins(&mut pb, 90, 0, &[0x0010_6000, 0]); // dcl_sampler s0
        ins(&mut pb, 88, 3 << 11, &[0x0010_7000, 0, 0x5555]); // dcl_resource_texture2d (float) t0
        ins(&mut pb, 101, 0, &[0x0010_20f2, 0]); // dcl_output o0.xyzw
        ins(&mut pb, 104, 0, &[2]);
        ins(&mut pb, 70, 0, &[0x0010_0012, 0, 0x0000_4001, 0x3f00_0000, 0x0010_7e46, 0, 0x0010_6000, 0, 0x0000_4001, 0x3f00_0000]); // sample_c
        ins(&mut pb, 71, 0, &[0x0010_0022, 0, 0x0000_4001, 0x3f00_0000, 0x0010_7e46, 0, 0x0010_6000, 0, 0x0000_4001, 0x3f00_0000]); // sample_c_lz
        ins(&mut pb, 126, 0, &[0x0010_00f2, 1, 0x0000_4001, 0x3f00_0000, 0x0010_7e46, 0, 0x0010_600a, 0, 0x0000_4001, 0x3f00_0000]); // gather4_c
        ins(&mut pb, 123, 0, &[0x0010_0042, 0, 0x0010_000a, 1]); // deriv_rtx_fine
        ins(&mut pb, 125, 0, &[0x0010_0082, 0, 0x0010_005a, 1]); // deriv_rty_fine
        ins(&mut pb, 54, 0, &[0x0010_20f2, 0, 0x0010_0e46, 0]);
        ins(&mut pb, 62, 0, &[]);
        let ps = dxbc::build_container(&[
            (*b"ISGN", &sig(&[])),
            (*b"OSGN", &sig(&[("SV_Target", 0, 64, 3, 0, 15, 0)])),
            (*b"SHEX", &shex(0x0000_0050, &pb)),
        ]);
        let tp = native_dxbc::translate(&CompileRequest::new(&ps, None, &opts)).unwrap();
        assert!(tp.bindings.iter().all(|r| r.comparison));
        assert!(tp.msl.contains("depth2d<float") && tp.msl.contains("sample_compare") && tp.msl.contains("gather_compare"));
        assert!(tp.msl.contains("dfdx(") && tp.msl.contains("dfdy("));
        // Mixing comparison and ordinary sample on the same texture is rejected as Unsupported.
        let mut mix = pb[..pb.len() - 1].to_vec();
        ins(&mut mix, 69, 0, &[0x0010_0012, 0, 0x0000_4001, 0, 0x0010_7e46, 0, 0x0010_6000, 0]);
        ins(&mut mix, 62, 0, &[]);
        let pmix = dxbc::build_container(&[
            (*b"ISGN", &sig(&[])),
            (*b"OSGN", &sig(&[("SV_Target", 0, 64, 3, 0, 15, 0)])),
            (*b"SHEX", &shex(0x0000_0050, &mix)),
        ]);
        assert!(native_dxbc::translate(&CompileRequest::new(&pmix, None, &opts)).unwrap_err().is_unsupported());
    }
}
