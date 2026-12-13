//! Reuse the D3D11 resource and constant-buffer reflection objects for
//! per-function RDAT binding lists. DXC's disassembly carries the original
//! field offsets and unpadded sizes in its Buffer Definitions section.
use super::*;

fn field(line: &str) -> Option<ParsedVariable> {
    let (declaration, description) = line.split_once(';')?;
    let offset = description
        .trim()
        .strip_prefix("; Offset:")?
        .split_whitespace()
        .next()?
        .parse::<u32>()
        .ok()?;
    let mut words = declaration.split_whitespace();
    let ty = words.next()?;
    let name = words.next()?;
    if words.next().is_some()
        || name.len() > 255
        || !name.bytes().all(|x| x == b'_' || x.is_ascii_alphanumeric())
    {
        return None;
    }
    let (var_type, width) = [("float", 3), ("uint", 19), ("int", 2), ("bool", 1)]
        .iter()
        .find_map(|(base, kind)| ty.strip_prefix(base).map(|width| (*kind, width)))?;
    let columns = if width.is_empty() {
        1
    } else {
        width.parse::<u32>().ok()?
    };
    if !(1..=4).contains(&columns) {
        return None;
    }
    let class = u32::from(columns > 1);
    Some(ParsedVariable {
        name: name.to_string(),
        start_offset: offset,
        size: 4 * columns,
        u_flags: 0,
        default_value: None,
        start_texture: u32::MAX,
        texture_size: 0,
        start_sampler: u32::MAX,
        sampler_size: 0,
        ty: ParsedType {
            class,
            var_type,
            rows: 1,
            columns,
            elements: 0,
            offset: 0,
            name: synthesize_hlsl_type_name(class, var_type, 1, columns),
            members: Vec::new(),
            sub_type: None,
            base_class: None,
            interfaces: Vec::new(),
        },
    })
}

fn buffer_layouts(ir: &str, bindings: &mut ParsedReflection) {
    let mut current: Option<&mut ParsedCBuffer> = None;
    let mut flat = true;
    for line in ir
        .lines()
        .take_while(|line| !line.starts_with("target datalayout"))
    {
        let Some(item) = line.strip_prefix(';').map(str::trim) else {
            continue;
        };
        if let Some(name) = item.strip_prefix("cbuffer ") {
            current = bindings
                .constant_buffers
                .iter_mut()
                .find(|cb| cb.name == name);
            flat = true;
            continue;
        }
        let Some(buffer) = current.as_deref_mut() else {
            continue;
        };
        if let Some((_, size)) = item.rsplit_once(" Size:") {
            if let Ok(bytes) = size.trim().parse::<u32>() {
                buffer.size = bytes;
                if !flat
                    || buffer
                        .variables
                        .iter()
                        .any(|v| v.start_offset.saturating_add(v.size) > bytes)
                {
                    buffer.variables.clear();
                }
            }
            current = None;
        } else if item.contains("; Offset:") {
            if let Some(var) = field(item) {
                buffer.variables.push(var);
            } else {
                flat = false;
            }
        }
    }
}

impl ShaderReflection {
    pub(in crate::misc::d3dcompiler_47) fn library(bytes: &[u8], ir: &str) -> Self {
        let mut parsed = ParsedReflection::default();
        if let Some(data) = ParsedDxbc::parse(bytes).and_then(|p| p.part(b"RDAT")) {
            parse_rdat_resources(data, &mut parsed);
        }
        buffer_layouts(ir, &mut parsed);
        for line in ir
            .lines()
            .skip_while(|s| *s != "; Resource Bindings:")
            .take_while(|s| s.starts_with(';'))
        {
            let tokens: Vec<_> = line.split_whitespace().collect();
            if tokens.len() != 8 {
                continue;
            }
            let Some(r) = parsed
                .bound_resources
                .iter_mut()
                .find(|r| r.name == tokens[1])
            else {
                continue;
            };
            r.return_type = match tokens[3] {
                "snorm" => 2,
                "unorm" => 1,
                "i32" => 3,
                "u32" => 4,
                "f32" => 5,
                "f64" => 7,
                _ => 0,
            };
            if r.input_type == D3D_SIT_TEXTURE && !tokens[4].contains("ms") {
                r.num_samples = u32::MAX;
            }
        }
        Self::from_parsed(parsed, ReflectionApi::D3D11_47)
    }
    pub(in crate::misc::d3dcompiler_47) unsafe fn library_binding(
        &self,
        index: usize,
        out: *mut c_void,
    ) -> HRESULT {
        let Some(binding) = self.resources.get(index) else {
            return E_INVALIDARG;
        };
        if crate::misc::d3dx9_43::checked_range(out.cast::<D3d11ShaderInputBindDesc>(), 1, true)
            .is_err()
        {
            return E_INVALIDARG;
        }
        write_resource_binding_desc(self.api, &binding.desc12, out);
        S_OK
    }
    pub(in crate::misc::d3dcompiler_47) fn library_buffer(
        &self,
        index: Option<usize>,
    ) -> *mut c_void {
        let Some(binding) = index.and_then(|i| self.resources.get(i)) else {
            return invalid_cb_ptr();
        };
        self.cbuffers
            .iter()
            .find(|b| b.name_str == binding.name_str)
            .map(|b| std::ptr::from_ref(&**b).cast_mut().cast())
            .unwrap_or_else(invalid_cb_ptr)
    }
    pub(in crate::misc::d3dcompiler_47) unsafe fn library_variable(
        &self,
        indices: &[usize],
        name: Option<&str>,
    ) -> *mut c_void {
        if let Some(name) = name {
            for &index in indices {
                let Some(binding) = self.resources.get(index) else {
                    continue;
                };
                if binding.desc12.input_type != D3D_SIT_CBUFFER {
                    continue;
                }
                if let Some(buffer) = self
                    .cbuffers
                    .iter()
                    .find(|b| b.name_str == binding.name_str)
                {
                    for &var in &buffer.vars {
                        if (*var).name_str == name {
                            return var.cast();
                        }
                    }
                }
            }
        }
        invalid_var_ptr()
    }
}
