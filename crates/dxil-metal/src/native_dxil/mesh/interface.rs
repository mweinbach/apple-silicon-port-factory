//! Keep DXIL signature IDs distinct from packed registers, semantic indices
//! and the invocation-selected output vertex or primitive index.
use super::super::{graphics, invalid, ir::Shader, metadata::Metadata, unsupported, Result};
use super::{link, Field, Interface, Outputs};
use crate::{
    dxbc::{Container, ProgramInfo, ProgramKind},
    signature::{read_signature, SignatureKind as Sig, SignatureParameter},
    StageInfo,
};
use std::collections::{BTreeMap, BTreeSet};

impl Interface {
    pub(in crate::native_dxil) fn parse(
        md: &Metadata<'_>,
        ir: &mut Shader,
        profile: ProgramInfo,
        signatures: u64,
        props: &mut BTreeMap<u32, u64>,
    ) -> Result<Self> {
        if profile.minor < 5 {
            return Err(invalid("mesh stages require SM 6.5 or later"));
        }
        let object = profile.kind == ProgramKind::Amplification;
        let tag = if object { 10 } else { 9 };
        let node = props
            .remove(&tag)
            .ok_or_else(|| invalid("missing AS/MS entry properties"))?;
        let (&size, state) = md
            .node(node)?
            .split_first()
            .ok_or_else(|| invalid("empty AS/MS properties"))?;
        let &[x, y, z] = md.node(size)? else {
            return Err(invalid("bad AS/MS numthreads"));
        };
        let u = |id| md.uint(ir, id);
        let threadgroup_size = [u(x)?, u(y)?, u(z)?];
        let info = match (object, state) {
            (true, &[payload]) => StageInfo::Amplification {
                threadgroup_size,
                max_payload_size_in_bytes: u(payload)?,
            },
            (false, &[vertices, primitives, topology, payload]) => StageInfo::Mesh {
                threadgroup_size,
                max_vertex_output_count: u(vertices)?,
                max_primitive_output_count: u(primitives)?,
                primitive_topology: u(topology)?,
                max_payload_size_in_bytes: u(payload)?,
            },
            _ => return Err(invalid("bad AS/MS entry properties")),
        };
        ir.threads = threadgroup_size;
        let (vertices, primitives) = if signatures == 0 {
            (0, 0)
        } else {
            let &[input, vertex, primitive] = md.node(signatures)? else {
                return Err(invalid("bad mesh signature tuple"));
            };
            if input != 0 || (object && (vertex != 0 || primitive != 0)) {
                return Err(invalid("unexpected AS/MS signature"));
            }
            (vertex, primitive)
        };
        let mut names = BTreeSet::new();
        let vertex = Outputs::parse(md, ir, vertices, false, &mut names)?;
        let primitive = Outputs::parse(md, ir, primitives, true, &mut names)?;
        if !object && !vertex.fields.iter().any(|f| f.system == 1) {
            return Err(unsupported("raster mesh entry requires SV_Position"));
        }
        Ok(Self {
            info,
            vertex,
            primitive,
        })
    }

    pub(in crate::native_dxil) fn check_container(&self, c: &Container<'_>) -> Result<(u8, u64)> {
        let (kind, number) = match self.info {
            StageInfo::Amplification { .. } => (ProgramKind::Amplification, 14),
            StageInfo::Mesh { .. } => (ProgramKind::Mesh, 13),
            _ => unreachable!("mesh interface"),
        };
        let map = |e| match e {
            crate::Error::Unsupported(s) => unsupported(s),
            other => invalid(other.to_string()),
        };
        if link::stage_info(c, kind).map_err(map)? != self.info {
            return Err(invalid("PSV0 disagrees with AS/MS entry properties"));
        }
        if !read_signature(c, Sig::Input).map_err(map)?.is_empty() {
            return Err(invalid("unexpected AS/MS input signature"));
        }
        self.vertex
            .check_packed(&read_signature(c, Sig::Output).map_err(map)?)?;
        self.primitive
            .check_packed(&link::primitives(c).map_err(map)?)?;
        Ok((number, 0x2004))
    }
}

impl Outputs {
    fn parse(
        md: &Metadata<'_>,
        ir: &Shader,
        list: u64,
        primitive: bool,
        names: &mut BTreeSet<(String, u32)>,
    ) -> Result<Self> {
        let mut out = Self::default();
        let mut occupied = [0u8; 32];
        for row in graphics::signature_rows(md, ir, list)? {
            if row.stream != 0 || row.interpolation > 7 {
                return Err(unsupported(format!(
                    "mesh stream or interpolation for {}",
                    row.name
                )));
            }
            let name = row.name.to_ascii_uppercase();
            if !names.insert((name.clone(), row.index)) {
                return Err(invalid(format!(
                    "duplicate mesh semantic {name}{}",
                    row.index
                )));
            }
            let (attribute, system) = match (primitive, row.kind, name.as_str()) {
                (_, 0, _) if !name.starts_with("SV_") => {
                    (format!("user({})", graphics::varying(&name, row.index)?), 0)
                }
                (false, 3, "SV_POSITION") => ("position".into(), 1),
                (true, 4, "SV_RENDERTARGETARRAYINDEX") => ("render_target_array_index".into(), 4),
                (true, 5, "SV_VIEWPORTARRAYINDEX") => ("viewport_array_index".into(), 5),
                (true, 10, "SV_PRIMITIVEID") => ("primitive_id".into(), 7),
                (true, 30, "SV_CULLPRIMITIVE") => ("primitive_culled".into(), 25),
                _ => {
                    return Err(unsupported(format!(
                        "mesh semantic {name} (kind {})",
                        row.kind
                    )))
                }
            };
            let shape = match system {
                0 => matches!(row.component, 4 | 5 | 9),
                1 => row.component == 9 && row.width == 4,
                25 => row.component == 1 && row.width == 1,
                _ => row.component == 5 && row.width == 1,
            };
            if !shape
                || (system != 0 && row.index != 0)
                || (row.component != 9 && row.interpolation != 1)
            {
                return Err(unsupported(format!(
                    "mesh type or interpolation for {name}"
                )));
            }
            let mask = if system == 25 && row.register == u32::MAX && row.column == 255 {
                1 // SV_CullPrimitive has a dedicated, unallocated signature row.
            } else {
                if row.register >= 32 || row.column > 4 - row.width {
                    return Err(invalid(format!("bad packed mesh location for {name}")));
                }
                let mask = ((1u8 << row.width) - 1) << row.column;
                let used = &mut occupied[row.register as usize];
                if *used & mask != 0 {
                    return Err(invalid(format!("overlapping mesh signature for {name}")));
                }
                *used |= mask;
                mask
            };
            let offset = out.words;
            out.words += row.width;
            out.fields.push(Field {
                row,
                offset,
                attribute,
                system,
                mask,
            });
        }
        Ok(out)
    }

    fn check_packed(&self, table: &[SignatureParameter<'_>]) -> Result<()> {
        if table.len() != self.fields.len() {
            return Err(invalid("packed mesh signature length disagrees with DXIL"));
        }
        for f in &self.fields {
            let r = &f.row;
            let p = table
                .iter()
                .find(|p| p.matches(&r.name, r.index))
                .ok_or_else(|| {
                    invalid(format!(
                        "missing packed mesh semantic {}{}",
                        r.name, r.index
                    ))
                })?;
            if p.stream != 0 || p.min_precision != 0 {
                return Err(unsupported("mesh output stream or minimum precision"));
            }
            let component = match r.component {
                4 => 2,
                9 => 3,
                _ => 1,
            };
            if p.system_value_type != f.system
                || p.component_type != component
                || p.register != r.register
                || p.mask != f.mask
            {
                return Err(invalid(format!(
                    "packed mesh signature disagrees with {}{}",
                    r.name, r.index
                )));
            }
        }
        Ok(())
    }

    /// DXC lists all rows of one element consecutively with the same width.
    /// Dynamic row indices therefore select a contiguous run of scalar slots.
    pub(super) fn element(&self, id: u32) -> Result<(&Field, u32)> {
        let mut fields = self.fields.iter().filter(|f| f.row.id == id);
        let first = fields
            .next()
            .ok_or_else(|| invalid(format!("unknown mesh signature ID {id}")))?;
        Ok((first, 1 + fields.count() as u32))
    }
}
