//! Use the checked SHDR/SHEX register body with the same vertex puller,
//! object payload, strip assembler and mesh entry as a DXIL pair.
use super::{codegen, stream, State, REGISTER_MSL, VERTEX_FETCH_MSL};
use crate::native_dxbc::{
    registers::Program,
    Error,
    Error::{Invalid, Unsupported},
    Scalar, SignatureElement as Row,
};
use crate::native_dxil::graphics::{Component, Field, Semantic};
use crate::{DescriptorRangeType, StageInfo, VertexAttribute};
use std::fmt::Write;

fn convert(e: crate::native_dxil::Error) -> Error {
    if e.is_unsupported() {
        Unsupported(e.to_string())
    } else {
        Invalid(e.to_string())
    }
}

fn field(f: &Row, id: usize, geometry_output: bool) -> Result<Field, Error> {
    let name = f.semantic_name.to_ascii_uppercase();
    let lanes = f.mask >> f.mask.trailing_zeros();
    if f.register >= 32 || !matches!(lanes, 1 | 3 | 7 | 15) {
        return Err(Unsupported(format!("linked register {f:?}")));
    }
    let semantic = match (
        f.system_value,
        name.as_str(),
        f.semantic_index,
        f.scalar,
        lanes,
    ) {
        (0, _, _, _, _) if !name.starts_with("SV_") => Semantic::Varying,
        (1, "SV_POSITION", 0, Scalar::Float, 15) => Semantic::Position,
        (7, "SV_PRIMITIVEID", 0, Scalar::Uint, 1) if geometry_output => Semantic::PrimitiveId,
        (4, "SV_RENDERTARGETARRAYINDEX", 0, Scalar::Uint, 1) if geometry_output => Semantic::Layer,
        (5, "SV_VIEWPORTARRAYINDEX", 0, Scalar::Uint, 1) if geometry_output => Semantic::Viewport,
        _ => return Err(Unsupported(format!("linked semantic {f:?}"))),
    };
    let component = match f.scalar {
        Scalar::Float => Component::Float,
        Scalar::Int => Component::Int,
        Scalar::Uint => Component::Uint,
    };
    Ok(Field {
        id: id as u32,
        row: 0,
        name,
        index: f.semantic_index,
        semantic,
        component,
        width: f.mask.count_ones(),
        interpolation: "",
        register: f.register,
        mask: u32::from(f.mask),
    })
}

fn vertex_inputs(p: &Program, init: &mut String) -> Result<Vec<VertexAttribute>, Error> {
    let mut inputs = vec![];
    let mut occupied = 0u32;
    for f in p.inputs() {
        let name = f.semantic_name.to_ascii_uppercase();
        let r = f.register;
        if r >= 32 || occupied & (1 << r) != 0 {
            return Err(Unsupported(format!("packed geometry VS input {f:?}")));
        }
        occupied |= 1 << r;
        if f.system_value == 0 && !name.starts_with("SV_") && matches!(f.mask, 1 | 3 | 7 | 15) {
            inputs.push(VertexAttribute {
                name: format!("{name}{}", f.semantic_index),
                attribute_index: inputs.len() as u8,
            });
            if f.declared_mask != 0 {
                writeln!(
                    init,
                    "v{r} = pf_fetch(ia, {r}u, vertexID + baseVertex, instanceID, firstInstance);"
                )
                .unwrap();
            }
        } else {
            let value = match (
                f.system_value,
                name.as_str(),
                f.semantic_index,
                f.scalar,
                f.mask,
            ) {
                (6, "SV_VERTEXID", 0, Scalar::Uint, 1) => "vertexID",
                (8, "SV_INSTANCEID", 0, Scalar::Uint, 1) => "instanceID",
                _ => return Err(Unsupported(format!("geometry VS input {f:?}"))),
            };
            if f.declared_mask != 0 {
                writeln!(init, "v{r}.x = {value};").unwrap();
            }
        }
    }
    Ok(inputs)
}

pub(crate) fn legacy(p: &Program, entry: &str) -> Result<(String, StageInfo), Error> {
    let (mut s, info) = legacy_body(p)?;
    codegen::entry(&mut s, p.stage(), entry, &Default::default(), &info);
    Ok((s, info))
}

pub(in crate::native_dxil) fn legacy_body(p: &Program) -> Result<(String, StageInfo), Error> {
    if p.bindings()
        .iter()
        .any(|b| b.class == DescriptorRangeType::Uav)
    {
        return Err(Unsupported("UAV in a linked pre-raster stage".into()));
    }
    let mut s = format!("#include <metal_stdlib>\nusing namespace metal;\n{REGISTER_MSL}");
    let mut init = String::new();
    let mut pack = String::new();
    let mut outputs = vec![];
    let mut packed = 0u32;
    for (i, f) in p.outputs().iter().enumerate() {
        let out = field(f, i, p.geometry().is_some())?;
        if f.declared_mask != f.mask || f.read_write_mask & f.mask != 0 {
            return Err(Unsupported(format!(
                "partially declared linked output {f:?}"
            )));
        }
        let r = f.register;
        if packed & (1 << r) == 0 {
            writeln!(pack, "pf_out.row[{r}] = o{r};").unwrap();
            packed |= 1 << r;
        }
        outputs.push(out);
    }
    let info = if let Some(g) = p.geometry() {
        let state = State::parse_fields(
            g.input_primitive,
            g.max_output_vertices,
            1,
            g.output_topology,
            p.geometry_instance_count().expect("geometry stage"),
        )
        .map_err(convert)?;
        if !outputs.iter().any(|f| f.semantic == Semantic::Position) {
            return Err(Unsupported("raster geometry needs SV_Position".into()));
        }
        for (i, f) in p.inputs().iter().enumerate() {
            // The checked vPrim declaration reads the invocation argument.
            if f.register == u32::MAX {
                continue;
            }
            field(f, i, false)?;
            let r = f.register;
            if f.declared_mask != 0 {
                writeln!(
                    init,
                    "for (uint i=0; i<{}u; ++i) v{r}[i] = pf_input[i].row[{r}];",
                    g.input_vertices
                )
                .unwrap();
            }
        }
        pack.push_str(stream::APPEND);
        let code = p.emit(&init, stream::FINISH, &pack, "pf_stream.strip = 0u;")?;
        s.push_str(&code.prelude);
        let info = stream::declare(&mut s, state, &outputs).map_err(convert)?;
        stream::begin(&mut s, "", &info);
        s.push_str(&code.body);
        info
    } else {
        let inputs = vertex_inputs(p, &mut init)?;
        let finish = format!("PFRegisters pf_out = {{}};\n{pack}return pf_out;");
        let code = p.emit(&init, &finish, "", "")?;
        s.push_str(&code.prelude);
        s.push_str(VERTEX_FETCH_MSL);
        s.push_str(
            r#"
inline PFRegisters pf_run_vertex(constant uint* root, constant PFVertexInputs& ia,
    uint vertexID, uint instanceID, uint baseVertex, uint firstInstance) {
"#,
        );
        s.push_str(&code.body);
        StageInfo::Vertex {
            instance_id_index: -1,
            vertex_id_index: -1,
            vertex_output_size_in_bytes: 512,
            needs_draw_params: true,
            inputs,
        }
    };
    s.push_str("}\n");
    Ok((s, info))
}
