//! The graph is an ordered list of input, call and output nodes. Its edges
//! retain parameter indices and component masks independently of COM wrappers.
use super::*;
use module::Signature;
use std::collections::HashSet;
use std::fmt::Write;

#[derive(Default)]
pub(super) struct Graph {
    id: Arc<()>,
    state: Mutex<State>,
}
#[derive(Default)]
struct State {
    program: Program,
    error: Option<&'static str>,
}
struct Node {
    graph: Arc<()>,
    index: usize,
}

#[derive(Default, Clone)]
pub(super) struct Program {
    nodes: Vec<Operation>,
    edges: Vec<Edge>,
}
#[derive(Clone)]
enum Operation {
    Inputs(Vec<Parameter>),
    Call {
        library: Arc<Library>,
        function: usize,
        namespace: String,
    },
    Outputs(Vec<Parameter>),
}
#[derive(Clone, Copy)]
struct Endpoint {
    index: usize,
    parameter: i32,
}
#[derive(Clone)]
struct Edge {
    src: Endpoint,
    dst: Endpoint,
    read: String,
    write: String,
    mask: u8,
}

type Check<T> = Result<T, &'static str>;

interface!(Node, "d80dd70c-8d2f-4751-94a1-03c79b3556db", 3);
interface!(
    Graph,
    "54133220-1ce8-43d3-8236-9855c5ceecff",
    11,
    create_instance,
    signature::<1>,
    signature::<2>,
    call,
    pass,
    swizzle,
    last_error,
    generate
);

impl Graph {
    fn edit(&self, f: impl FnOnce(&mut Program) -> Check<()>) -> HRESULT {
        let mut state = self.state.lock().unwrap();
        match f(&mut state.program) {
            Ok(()) => {
                state.error = None;
                S_OK
            }
            Err(reason) => {
                state.error = Some(reason);
                E_INVALIDARG
            }
        }
    }
    unsafe fn insert(&self, output: Out, value: Check<Operation>) -> HRESULT {
        if !writable_blob(output) {
            return E_INVALIDARG;
        }
        self.edit(|graph| {
            let value = value?;
            match (graph.nodes.last(), &value) {
                (None, Operation::Inputs(_)) => (),
                (None, _) => return Err("The first graph node must be its input signature"),
                (_, Operation::Inputs(_)) => return Err("The input signature is already set"),
                (Some(Operation::Outputs(_)), _) => {
                    return Err("The output signature closes the graph")
                }
                _ => (),
            }
            let index = graph.nodes.len();
            if index >= 256 {
                return Err("Function linking graph is too large");
            }
            graph.nodes.push(value);
            output.write_unaligned(allocate(Node {
                graph: self.id.clone(),
                index,
            }));
            Ok(())
        })
    }
    fn endpoint(&self, ptr: Object, parameter: i32) -> Check<Endpoint> {
        let node = lookup::<Node>(ptr).ok_or("Invalid graph node")?;
        if !Arc::ptr_eq(&node.graph, &self.id) {
            return Err("Node belongs to a different graph");
        }
        Ok(Endpoint {
            index: node.index,
            parameter,
        })
    }
}

unsafe fn parameters(desc: *const ParameterDesc, count: usize, direction: u32) -> Check<Operation> {
    if count > 32 || (count != 0 && checked_range(desc, count, false).is_err()) {
        return Err("Invalid signature array");
    }
    let mut parameters = Vec::with_capacity(count);
    let mut semantics = HashSet::new();
    let mut names = HashSet::new();
    for i in 0..count {
        let item = desc.add(i).read_unaligned();
        let name = if item.name.is_null() {
            format!("arg{direction}_{i}")
        } else {
            argument(item.name).ok_or("Invalid parameter name")?
        };
        let semantic = argument(item.semantic).ok_or("Invalid semantic name")?;
        let key = semantic.to_ascii_uppercase();
        if !names.insert(name.clone()) || !semantics.insert(key) {
            return Err("Duplicate signature parameter");
        }
        if item.flags != direction
            || !matches!(item.kind, 1 | 2 | 3 | 19)
            || item.rows != 1
            || !(1..=4).contains(&item.columns)
            || item.class > 1
            || (item.class == 0 && item.columns != 1)
            || item.interpolation > 7
            || item.in_component > 3
            || item.out_component > 3
        {
            return Err("Invalid scalar or vector signature parameter");
        }
        parameters.push(Parameter {
            name,
            semantic,
            direction,
            interpolation: item.interpolation,
            value: Value {
                kind: item.kind,
                lanes: item.columns as u8,
            },
        });
    }
    Ok(if direction == 1 {
        Operation::Inputs(parameters)
    } else {
        Operation::Outputs(parameters)
    })
}

unsafe extern "win64" fn signature<const DIRECTION: u32>(
    this: This<Graph>,
    desc: *const ParameterDesc,
    count: u32,
    output: Out,
) -> HRESULT {
    inner(this).insert(output, parameters(desc, count as usize, DIRECTION))
}

unsafe extern "win64" fn call(
    this: This<Graph>,
    ns: LPCSTR,
    module: Object,
    name: LPCSTR,
    output: Out,
) -> HRESULT {
    let make = || {
        let namespace = namespace(ns).ok_or("Invalid module namespace")?;
        let name = argument(name).ok_or("Invalid function name")?;
        let library = lookup::<Library>(module).ok_or("Unknown module")?;
        let mut functions = library
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| f.name == name);
        let (function, descriptor) = functions
            .next()
            .ok_or("Function was not exported by this module")?;
        if functions.next().is_some() {
            return Err("Ambiguous function overload");
        }
        if descriptor.signature.is_none() {
            return Err("Function has an unsupported signature");
        }
        Ok(Operation::Call {
            library,
            function,
            namespace,
        })
    };
    inner(this).insert(output, make())
}

impl Operation {
    fn signature(&self) -> Option<&Signature> {
        let Self::Call {
            library, function, ..
        } = self
        else {
            return None;
        };
        library.functions[*function].signature.as_ref()
    }
    fn parameter(&self, index: i32, source: bool) -> Check<&Parameter> {
        let parameters = match self {
            Self::Inputs(p) if source => p,
            Self::Outputs(p) if !source => p,
            Self::Call { .. } => {
                let info = self.signature().ok_or("Missing type information")?;
                if index == -1 && source {
                    return info.result.as_ref().ok_or("Function has no return value");
                }
                let arg = info
                    .parameters
                    .get(index as usize)
                    .ok_or("Function parameter index is invalid")?;
                if arg.direction & (if source { 2 } else { 1 }) == 0 {
                    return Err("Function parameter direction mismatch");
                }
                return Ok(arg);
            }
            _ => return Err("Invalid graph value direction"),
        };
        parameters
            .get(index as usize)
            .ok_or("Signature parameter index is invalid")
    }

    fn ports(&self) -> &[Parameter] {
        match self {
            Self::Inputs(p) | Self::Outputs(p) => p,
            Self::Call { .. } => {
                &self
                    .signature()
                    .expect("call is checked on insertion")
                    .parameters
            }
        }
    }
}

unsafe fn components(
    value: Value,
    selection: LPCSTR,
    destination: bool,
) -> Check<(String, u8, u8)> {
    if selection.is_null() {
        return Ok((String::new(), value.mask(), value.lanes));
    }
    let text = ansi_string(selection, &mut 5).ok_or("Invalid swizzle")?;
    if text.is_empty() {
        return Err("Empty swizzle");
    }
    let mut mask = 0;
    let mut channels = String::from(".");
    let alphabet = if text.as_bytes().iter().all(|c| b"rgba".contains(c)) {
        b"rgba"
    } else {
        b"xyzw"
    };
    for ch in text.bytes() {
        let index = alphabet
            .iter()
            .position(|&c| c == ch)
            .ok_or("Invalid swizzle channel")?;
        let bit = 1 << index;
        if bit & value.mask() == 0 || (destination && mask & bit != 0) {
            return Err("Swizzle component is out of range or written twice");
        }
        mask |= bit;
        channels.push(b"xyzw"[index] as char);
    }
    Ok((channels, mask, text.len() as u8))
}

unsafe extern "win64" fn swizzle(
    this: This<Graph>,
    src: Object,
    src_index: i32,
    read: LPCSTR,
    dst: Object,
    dst_index: i32,
    write: LPCSTR,
) -> HRESULT {
    let graph = inner(this);
    graph.edit(|program| {
        let src = graph.endpoint(src, src_index)?;
        let dst = graph.endpoint(dst, dst_index)?;
        if src.index >= dst.index {
            return Err("Values must flow from an earlier node to a later one");
        }
        let input = program.nodes[src.index]
            .parameter(src.parameter, true)?
            .value;
        let output = program.nodes[dst.index]
            .parameter(dst.parameter, false)?
            .value;
        let (read, _, width) = components(input, read, false)?;
        let (write, mask, out_width) = components(output, write, true)?;
        if width != out_width || input.kind != output.kind {
            return Err("Value type or width mismatch");
        }
        if mask & program.assigned(dst) != 0 {
            return Err("Component already has a value");
        }
        if program.edges.len() == 8192 {
            return Err("Too many value assignments");
        }
        program.edges.push(Edge {
            src,
            dst,
            read,
            write,
            mask,
        });
        Ok(())
    })
}

unsafe extern "win64" fn pass(
    this: This<Graph>,
    src: Object,
    src_index: i32,
    dst: Object,
    dst_index: i32,
) -> HRESULT {
    swizzle(
        this,
        src,
        src_index,
        std::ptr::null(),
        dst,
        dst_index,
        std::ptr::null(),
    )
}

impl Program {
    fn assigned(&self, dst: Endpoint) -> u8 {
        self.edges
            .iter()
            .filter(|e| e.dst.index == dst.index && e.dst.parameter == dst.parameter)
            .fold(0, |mask, e| mask | e.mask)
    }

    fn validate(&self) -> Check<()> {
        if !matches!(self.nodes.last(), Some(Operation::Outputs(_))) {
            return Err("Graph is missing its output signature");
        }
        for (index, node) in self.nodes.iter().enumerate().skip(1) {
            for (i, arg) in node.ports().iter().enumerate() {
                if matches!(node, Operation::Outputs(_)) || arg.direction & 1 != 0 {
                    let endpoint = Endpoint {
                        index,
                        parameter: i as i32,
                    };
                    if self.assigned(endpoint) != arg.value.mask() {
                        return Err("Graph contains an unassigned input or output");
                    }
                }
            }
        }
        Ok(())
    }

    fn name(&self, value: Endpoint) -> String {
        let Endpoint { index, parameter } = value;
        if parameter < 0 {
            return format!("flg_ret_{index}");
        }
        let suffix = &self.nodes[index].ports()[parameter as usize].name;
        format!("flg_{index}_{parameter}_{suffix}")
    }

    pub(super) fn has_calls(&self) -> bool {
        self.nodes
            .iter()
            .any(|n| matches!(n, Operation::Call { .. }))
    }

    pub(super) fn source(
        &self,
        entry: &str,
        stage: Option<&str>,
        planes: &[(u32, u32)],
        libs: &[(String, Arc<Library>)],
    ) -> Check<String> {
        self.validate()?;
        let mut text = String::new();
        let mut prototypes = HashMap::<&str, &str>::new();
        if stage.is_some() {
            for node in &self.nodes {
                let Operation::Call {
                    library,
                    function,
                    namespace,
                } = node
                else {
                    continue;
                };
                let descriptor = &library.functions[*function];
                let name = descriptor.name.as_str();
                if !libs.iter().any(|(ns, lib)| {
                    ns == namespace && lib.functions.iter().any(|f| f.symbol == descriptor.symbol)
                }) {
                    return Err("Call has no matching library instance");
                }
                if let Some(previous) = prototypes.insert(name, &descriptor.symbol) {
                    if previous != descriptor.symbol {
                        return Err("Conflicting external function symbols");
                    }
                    continue;
                }
                let sig = node.signature().ok_or("Invalid library function")?;
                let result = sig
                    .result
                    .as_ref()
                    .map(|p| p.value.hlsl())
                    .unwrap_or_else(|| "void".into());
                let params: Vec<_> = sig
                    .parameters
                    .iter()
                    .map(|p| {
                        let kind = match p.direction {
                            2 => "out",
                            3 => "inout",
                            _ => "in",
                        };
                        format!("{kind} {}", p.value.hlsl())
                    })
                    .collect();
                writeln!(&mut text, "{result} {name}({});", params.join(", ")).unwrap();
            }
        }
        let mut args = Vec::new();
        let mut position = None;
        for index in [0, self.nodes.len() - 1] {
            for (i, param) in self.nodes[index].ports().iter().enumerate() {
                let name = self.name(Endpoint {
                    index,
                    parameter: i as i32,
                });
                let qualifier = if index == 0 { "in" } else { "out" };
                if index != 0
                    && (param.semantic.eq_ignore_ascii_case("SV_POSITION")
                        || param.semantic.eq_ignore_ascii_case("SV_POSITION0"))
                    && param.value == (Value { kind: 3, lanes: 4 })
                {
                    position = Some(name.clone());
                }
                let interpolation = match param.interpolation {
                    1 => "nointerpolation ",
                    2 => "linear ",
                    3 => "linear centroid ",
                    4 => "linear noperspective ",
                    5 => "linear noperspective centroid ",
                    6 => "linear sample ",
                    7 => "linear noperspective sample ",
                    _ => "",
                };
                args.push(format!(
                    "{qualifier} {interpolation}{} {name} : {}",
                    param.value.hlsl(),
                    param.semantic
                ));
            }
        }
        if !planes.is_empty() {
            if stage != Some("vertex") || position.is_none() {
                return Err("Clip planes need a float4 vertex position");
            }
            for (i, &(slot, _)) in planes.iter().enumerate() {
                if planes[..i].iter().any(|&(b, _)| b == slot) {
                    continue;
                }
                if libs.iter().any(|(_, lib)| {
                    lib.resources.iter().any(|r| {
                        r.class == CBUFFER && r.space == 0 && r.first <= slot && slot <= r.last
                    })
                }) {
                    return Err("Clip plane buffer conflicts with a library binding");
                }
                writeln!(
                    &mut text,
                    "cbuffer flg_planes_{slot} : register(b{slot}) {{"
                )
                .unwrap();
                for (j, &(b, entry)) in planes.iter().enumerate() {
                    if b == slot {
                        writeln!(&mut text, "  float4 flg_plane_{j} : packoffset(c{entry});")
                            .unwrap();
                    }
                }
                text.push_str("};\n");
            }
            for (i, chunk) in planes.chunks(4).enumerate() {
                let ty = Value {
                    kind: 3,
                    lanes: chunk.len() as u8,
                }
                .hlsl();
                args.push(format!("out {ty} flg_clip_{i} : SV_ClipDistance{i}"));
            }
        }

        if self.has_calls() {
            if let Some(kind) = stage {
                writeln!(&mut text, "[shader(\"{kind}\")]").unwrap();
            }
        }
        writeln!(&mut text, "void {entry}({}) {{", args.join(", ")).unwrap();
        for (index, node) in self.nodes.iter().enumerate().skip(1) {
            let mut arguments = Vec::new();
            if let Some(sig) = node.signature() {
                for (i, p) in sig.parameters.iter().enumerate() {
                    let name = self.name(Endpoint {
                        index,
                        parameter: i as i32,
                    });
                    writeln!(&mut text, "  {} {name};", p.value.hlsl()).unwrap();
                    arguments.push(name);
                }
            }
            for edge in self.edges.iter().filter(|e| e.dst.index == index) {
                writeln!(
                    &mut text,
                    "  {}{} = {}{};",
                    self.name(edge.dst),
                    edge.write,
                    self.name(edge.src),
                    edge.read
                )
                .unwrap();
            }
            if let Operation::Call {
                library,
                function,
                namespace,
            } = node
            {
                let f = &library.functions[*function];
                text.push_str("  ");
                if let Some(result) = node.signature().and_then(|sig| sig.result.as_ref()) {
                    write!(&mut text, "{} flg_ret_{index} = ", result.value.hlsl()).unwrap();
                }
                if stage.is_none() && !namespace.is_empty() {
                    write!(&mut text, "{namespace}::").unwrap();
                }
                writeln!(&mut text, "{}({});", f.name, arguments.join(", ")).unwrap();
            }
        }
        if let Some(position) = position {
            for (i, chunk) in planes.chunks(4).enumerate() {
                let terms: Vec<_> = (0..chunk.len())
                    .map(|n| format!("dot({position}, flg_plane_{})", i * 4 + n))
                    .collect();
                let ty = Value {
                    kind: 3,
                    lanes: chunk.len() as u8,
                }
                .hlsl();
                writeln!(&mut text, "  flg_clip_{i} = {ty}({});", terms.join(", ")).unwrap();
            }
        }
        text.push_str("}\n");
        Ok(text)
    }
}

unsafe extern "win64" fn create_instance(this: This<Graph>, out: Out, errors: Out) -> HRESULT {
    if !outputs(out, errors) {
        return E_INVALIDARG;
    }
    let mut state = inner(this).state.lock().unwrap();
    if let Err(reason) = state.program.validate() {
        state.error = Some(reason);
        diagnostic(errors, reason);
        return E_FAIL;
    }
    state.error = None;
    out.write_unaligned(allocate(Instance::Graph(state.program.clone())));
    S_OK
}
unsafe extern "win64" fn generate(this: This<Graph>, flags: u32, out: Out) -> HRESULT {
    if flags != 0 || !writable_blob(out) {
        return E_INVALIDARG;
    }
    let mut state = inner(this).state.lock().unwrap();
    match state.program.source("main", None, &[], &[]) {
        Ok(mut source) => {
            state.error = None;
            source.push('\0');
            out.write_unaligned(blob::new(source.into_bytes()));
            S_OK
        }
        Err(reason) => {
            state.error = Some(reason);
            out.write_unaligned(null_mut());
            E_FAIL
        }
    }
}
unsafe extern "win64" fn last_error(this: This<Graph>, out: Out) -> HRESULT {
    if !writable_blob(out) {
        return E_INVALIDARG;
    }
    let reason = inner(this).state.lock().unwrap().error;
    out.write_unaligned(reason.map_or(null_mut(), |s| blob::error(s)));
    S_OK
}

impl Program {
    pub(super) fn exported(library: Arc<Library>, function: usize) -> Check<Self> {
        // An exported HLSL function with semantic-bearing arguments can serve
        // as a shader entry directly, without a caller-created graph node.
        let sig = library.functions[function]
            .signature
            .as_ref()
            .ok_or("Missing entry signature")?;
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let mut edges = Vec::new();
        for (index, p) in sig
            .parameters
            .iter()
            .enumerate()
            .map(|(i, p)| (i as i32, p))
            .chain(sig.result.iter().map(|p| (-1, p)))
        {
            if p.semantic.is_empty() {
                return Err("Module entry point needs a semantic on every parameter");
            }
            let call = Endpoint {
                index: 1,
                parameter: index,
            };
            let connect = |src, dst| Edge {
                src,
                dst,
                read: String::new(),
                write: String::new(),
                mask: p.value.mask(),
            };
            if p.direction & 1 != 0 {
                let input = Endpoint {
                    index: 0,
                    parameter: inputs.len() as i32,
                };
                inputs.push(p.clone());
                edges.push(connect(input, call));
            }
            if p.direction & 2 != 0 {
                let output = Endpoint {
                    index: 2,
                    parameter: outputs.len() as i32,
                };
                outputs.push(p.clone());
                edges.push(connect(call, output));
            }
        }
        Ok(Self {
            nodes: vec![
                Operation::Inputs(inputs),
                Operation::Call {
                    library,
                    function,
                    namespace: String::new(),
                },
                Operation::Outputs(outputs),
            ],
            edges,
        })
    }
}

#[cfg(test)]
mod tests;
