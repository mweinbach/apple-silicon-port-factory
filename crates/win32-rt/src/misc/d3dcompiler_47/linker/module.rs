//! DXIL libraries produced by this runtime's D3DCompile. RDAT gives names,
//! resource lists and stage requirements. Recover parameter direction and
//! signedness from DXIL type annotations, not C++ name-mangling guesses.
//! Reference: DirectXShaderCompiler's DxilRuntimeReflection.h,
//! DxilTypeSystem.h and DxilMetadataHelper.h.
use super::{identifier, Parameter, Value};
use crate::misc::d3dcompiler_47::{compile, dxbc::ParsedDxbc};
use crate::strings::le_u32;
use std::collections::{HashMap, HashSet};

pub(super) struct Library {
    pub bytes: Vec<u8>,
    pub functions: Vec<Function>,
    pub resources: Vec<Resource>,
    pub creator: String,
    pub ir: String,
    pub version: u32,
}

pub(super) struct Resource {
    pub name: String,
    pub class: u32,
    pub kind: u32,
    pub first: u32,
    pub last: u32,
    pub space: u32,
}

pub(super) struct Function {
    pub name: String,
    pub symbol: String,
    pub kind: u32,
    pub features: u64,
    pub signature: Option<Signature>,
    pub resources: Vec<usize>,
    pub instructions: u32,
}

#[derive(Clone)]
pub(super) struct Signature {
    pub parameters: Vec<Parameter>,
    pub result: Option<Parameter>,
}

struct RuntimeData<'a> {
    sections: HashMap<u32, &'a [u8]>,
}

impl<'a> RuntimeData<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        let count = le_u32(bytes, 4)? as usize;
        if count > 64 || le_u32(bytes, 0)? != 0x10 {
            return None;
        }
        let mut sections = HashMap::new();
        let mut end = 8 + count * 4;
        for i in 0..count {
            let offset = le_u32(bytes, 8 + i * 4)? as usize;
            if offset < end || offset % 4 != 0 {
                return None;
            }
            let kind = le_u32(bytes, offset)?;
            end = offset + 8 + le_u32(bytes, offset + 4)? as usize;
            let data = bytes.get(offset + 8..end)?;
            if sections.insert(kind, data).is_some() {
                return None;
            }
        }
        Some(Self { sections })
    }

    fn records(&self, kind: u32, min_stride: usize) -> Option<Vec<&'a [u8]>> {
        let Some(&table) = self.sections.get(&kind) else {
            return Some(Vec::new());
        };
        let count = le_u32(table, 0)? as usize;
        let stride = le_u32(table, 4)? as usize;
        if count > 4096 || stride < min_stride || stride % 4 != 0 {
            return None;
        }
        Some(
            table
                .get(8..8 + count * stride)?
                .chunks_exact(stride)
                .collect(),
        )
    }

    fn string(&self, offset: u32) -> Option<String> {
        let tail = self.sections.get(&1)?.get(offset as usize..)?;
        let len = tail.iter().take(2048).position(|&c| c == 0)?;
        if len == 0 {
            return None;
        }
        Some(std::str::from_utf8(&tail[..len]).ok()?.to_string())
    }

    fn bindings(&self, index: u32, max: usize) -> Option<Vec<usize>> {
        if index == u32::MAX {
            return Some(Vec::new());
        }
        let table = self.sections.get(&2)?;
        let start = index as usize * 4;
        let count = le_u32(table, start)? as usize;
        if count > max {
            return None;
        }
        (0..count)
            .map(|i| {
                let item = le_u32(table, start + 4 + i * 4)? as usize;
                (item < max).then_some(item)
            })
            .collect()
    }
}

impl Library {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let container = ParsedDxbc::parse_signed(bytes)?;
        let code = container.part(b"DXIL")?;
        let version = le_u32(code, 0)?;
        if version >> 16 != 6
            || (version >> 4) & 0xfff != 6
            || le_u32(code, 4)? as usize * 4 != code.len()
            || code.get(8..12)? != b"DXIL"
            || container
                .parts
                .iter()
                .filter(|p| matches!(&p.0, b"DXIL" | b"RDAT"))
                .count()
                != 2
            || container.first_of(&[b"SHDR", b"SHEX"]).is_some()
        {
            return None;
        }
        let start = 8 + le_u32(code, 16)? as usize;
        let size = le_u32(code, 20)? as usize;
        if start < 24 || size < 8 || !code.get(start..start + size)?.starts_with(b"BC\xc0\xde") {
            return None;
        }
        let data = RuntimeData::parse(container.part(b"RDAT")?)?;
        let mut resources = Vec::new();
        for row in data.records(3, 32)? {
            let binding = Resource {
                name: data.string(le_u32(row, 24)?)?,
                class: le_u32(row, 0)?,
                kind: le_u32(row, 4)?,
                space: le_u32(row, 12)?,
                first: le_u32(row, 16)?,
                last: le_u32(row, 20)?,
            };
            if binding.class > 3 || binding.first > binding.last {
                return None;
            }
            resources.push(binding);
        }
        let mut functions = Vec::new();
        let mut symbols = HashSet::new();
        let mut budget = 131_072usize;
        for row in data.records(4, 44)? {
            let name = data.string(le_u32(row, 4)?)?;
            let symbol = data.string(le_u32(row, 0)?)?;
            let refs = data.bindings(le_u32(row, 8)?, resources.len())?;
            budget = budget.checked_sub(refs.len())?;
            if !symbols.insert(symbol.clone()) {
                return None;
            }
            functions.push(Function {
                name,
                symbol,
                kind: le_u32(row, 16)?,
                features: le_u32(row, 28)? as u64 | (le_u32(row, 32)? as u64) << 32,
                resources: refs,
                signature: None,
                instructions: 0,
            });
        }
        if functions.is_empty() {
            return None;
        }
        let ir = compile::library_ir(bytes)
            .map_err(|e| log::warn!("D3DLoadModule: {e}"))
            .ok()?;
        let metadata = Metadata::new(&ir)?;
        for function in &mut functions {
            let key = if let Some(mangled) = function.symbol.strip_prefix('\x01') {
                format!("\"\\01{mangled}\"")
            } else {
                function.symbol.clone()
            };
            let &(definition, instructions) = metadata.definitions.get(key.as_str())?;
            function.instructions = instructions;
            if function.kind == 6 && identifier(&function.name) {
                function.signature = metadata.signature(&key, definition);
            }
        }
        Some(Self {
            bytes: bytes.to_vec(),
            functions,
            resources,
            creator: metadata.creator.to_owned(),
            ir,
            version,
        })
    }
}

struct Metadata<'a> {
    nodes: HashMap<&'a str, &'a str>,
    definitions: HashMap<&'a str, (&'a str, u32)>,
    annotations: HashMap<&'a str, &'a str>,
    creator: &'a str,
}

impl<'a> Metadata<'a> {
    fn new(ir: &'a str) -> Option<Self> {
        let mut nodes = HashMap::new();
        let mut definitions = HashMap::new();
        let mut lines = ir.lines();
        while let Some(line) = lines.next() {
            if let Some(definition) = line.strip_prefix("define ") {
                let (_, rest) = definition.split_once('@')?;
                let (symbol, _) = rest.split_once('(')?;
                let mut count = 0;
                for item in lines.by_ref() {
                    if item.starts_with('}') {
                        break;
                    }
                    if item.starts_with("  ") && !item.trim_start().starts_with(';') {
                        count += 1;
                    }
                }
                definitions.insert(symbol, (definition, count));
                if definitions.len() > 8192 {
                    return None;
                }
            } else if line.starts_with('!') {
                if let Some((name, tuple)) = line.split_once(" = !{") {
                    if let Some(value) = tuple.strip_suffix('}') {
                        nodes.insert(name, value);
                        if nodes.len() > 262144 {
                            return None;
                        }
                    }
                }
            }
        }
        let mut annotations = HashMap::new();
        if let Some(list) = nodes.get("!dx.typeAnnotations") {
            for header in list.split(", ").filter_map(|id| nodes.get(id)) {
                if header.starts_with("i32 1, ") {
                    for reference in header.split("* @").skip(1) {
                        if let Some((symbol, suffix)) = reference.split_once(", !") {
                            if let Some((_, id)) = reference.split_once(", ") {
                                if suffix.starts_with(|c: char| c.is_ascii_digit()) {
                                    annotations.insert(symbol, id.split(',').next()?);
                                }
                            }
                        }
                    }
                }
            }
        }
        let creator = nodes
            .get("!llvm.ident")
            .and_then(|&id| nodes.get(id))
            .and_then(|value| value.strip_prefix("!\""))
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or("");
        Some(Self {
            nodes,
            definitions,
            annotations,
            creator,
        })
    }

    fn signature(&self, key: &str, definition: &str) -> Option<Signature> {
        let tuple = self.nodes.get(*self.annotations.get(key)?)?;
        let mut ids = tuple.split(", ");
        let (ret, tail) = definition.split_once(" @")?;
        let parameters_text = tail
            .strip_prefix(key)?
            .strip_prefix('(')?
            .rsplit_once(')')?
            .0;
        let id = ids.next()?;
        let result = if ret == "void" {
            None
        } else {
            Some(self.parameter(id, ret, 0)?)
        };
        let mut parameters = Vec::new();
        for token in parameters_text.split(", ").filter(|s| !s.is_empty()) {
            if parameters.len() == 64 {
                return None;
            }
            parameters.push(self.parameter(ids.next()?, token, parameters.len() + 1)?);
        }
        if ids.next().is_some() {
            return None;
        }
        Some(Signature { parameters, result })
    }

    fn parameter(&self, id: &str, token: &str, index: usize) -> Option<Parameter> {
        let mut annotation = self.nodes.get(id)?.split(", ");
        let direction = match annotation.next()? {
            "i32 0" => 1,
            "i32 1" => 2,
            "i32 2" => 3,
            _ => return None,
        };
        let mut fields = self.nodes.get(annotation.next()?)?.split(", ");
        let mut component = None;
        let mut semantic = String::new();
        let mut interpolation = 0;
        while let Some(tag) = fields.next() {
            let value = fields.next()?;
            match tag {
                "i32 4" => {
                    semantic = value.strip_prefix("!\"")?.strip_suffix('"')?.to_owned();
                    if !identifier(&semantic) {
                        return None;
                    }
                }
                "i32 5" => interpolation = value.strip_prefix("i32 ")?.parse::<u32>().ok()?,
                "i32 7" => component = Some(value),
                _ => {}
            }
        }
        let (kind, primitive) = match component? {
            "i32 1" => (1, "i1"),
            "i32 4" => (2, "i32"),
            "i32 5" => (19, "i32"),
            "i32 9" => (3, "float"),
            _ => return None,
        };
        let (lanes, rest) = if let Some(vector) = token.strip_prefix('<') {
            let (count, rest) = vector.split_once(" x ")?;
            let lanes = count.parse::<u8>().ok()?;
            if !(2..=4).contains(&lanes) {
                return None;
            }
            (lanes, rest.strip_prefix(primitive)?.strip_prefix('>')?)
        } else {
            (1, token.strip_prefix(primitive)?)
        };
        // DXIL emits an address only for out and inout on this subset.
        if rest.starts_with('*') != (index != 0 && direction & 2 != 0)
            || (index == 0 && (direction != 2 || !rest.is_empty()))
        {
            return None;
        }
        let name = token
            .rsplit_once('%')
            .map(|(_, name)| name)
            .filter(|name| identifier(name))
            .unwrap_or("")
            .to_owned();
        Some(Parameter {
            name,
            semantic,
            value: Value { kind, lanes },
            interpolation,
            direction,
        })
    }
}

impl Library {
    // Library functions read resources via handles. Changing the range in
    // !dx.resources is sufficient while the space and element count stay
    // constant. Reassemble and check the emitted RDAT before publishing.
    pub fn rebind(&self, replacements: &[(usize, u32)]) -> Option<Self> {
        let mut ir = self.ir.clone();
        let mut changes = Vec::new();
        let metadata = Metadata::new(&ir)?;
        let list = metadata.nodes.get("!dx.resources")?;
        let groups = metadata.nodes.get(*list)?;
        for &(index, target) in replacements {
            let resource = self.resources.get(index)?;
            if !identifier(&resource.name) || resource.space != 0 {
                return None;
            }
            let group = groups.split(", ").nth(resource.class as usize)?;
            let pattern = format!("!\"{}\", i32 0, i32 {}, ", resource.name, resource.first);
            let mut matches = metadata
                .nodes
                .get(group)?
                .split(", ")
                .filter_map(|key| metadata.nodes.get(key).copied())
                .filter(|record| record.contains(&pattern));
            let record = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            let position =
                record.as_ptr() as usize - ir.as_ptr() as usize + record.find(&pattern)?;
            changes.push((
                position,
                pattern.len(),
                format!("!\"{}\", i32 0, i32 {target}, ", resource.name),
            ));
        }
        drop(metadata);
        changes.sort_unstable_by_key(|(offset, _, _)| *offset);
        if changes
            .windows(2)
            .any(|pair| pair[0].0 + pair[0].1 > pair[1].0)
        {
            return None;
        }
        for (start, len, text) in changes.into_iter().rev() {
            ir.replace_range(start..start + len, &text);
        }
        let bytes = compile::assemble_library(ir)
            .map_err(|e| log::warn!("ID3D11ModuleInstance: {e}"))
            .ok()?;
        let rebound = Self::parse(&bytes)?;
        if rebound.resources.len() != self.resources.len()
            || rebound.functions.len() != self.functions.len()
            || self
                .functions
                .iter()
                .zip(&rebound.functions)
                .any(|(a, b)| a.symbol != b.symbol)
        {
            return None;
        }
        for (i, (a, b)) in self.resources.iter().zip(&rebound.resources).enumerate() {
            let expected = replacements
                .iter()
                .find(|(index, _)| *index == i)
                .map_or(a.first, |r| r.1);
            if (
                a.name.as_str(),
                a.class,
                a.kind,
                a.space,
                expected,
                a.last - a.first,
            ) != (
                b.name.as_str(),
                b.class,
                b.kind,
                b.space,
                b.first,
                b.last - b.first,
            ) {
                return None;
            }
        }
        Some(rebound)
    }
}
