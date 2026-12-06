//! Restrict the desktop interface *before* Naga sees Vulkan-style GLSL.
//! Only edit complete tokens. Preserve the guest expressions, helper functions,
//! control flow and comments between edits, including early returns from main.
use super::*;
use std::ops::Range;

// Disjoint logical sets are internal. GL permits UBO 0, SSBO 0 and unit 0
// simultaneously, while Naga requires unique (group, binding) pairs.
pub(super) const UBO: u32 = 0;
pub(super) const SSBO: u32 = 1;
pub(super) const UNIFORM: u32 = 2;
pub(super) const TEXTURE: u32 = 3;
pub(super) const SAMPLER: u32 = 4;

#[derive(Default)]
pub(super) struct Lowered {
    pub text: String,
    pub inputs: Vec<Variable>,
    pub outputs: Vec<Variable>,
    pub uniforms: Vec<Uniform>,
    pub blocks: BTreeMap<(u32, u32), (String, u128)>,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    s: &'a str,
    start: usize,
    end: usize,
}

// This scanner only needs identifiers, decimal layout literals and interface
// punctuation. Naga consumes the original expression spelling (e.g. 1e-4).
// Reject line splices and extra directives so no macro can hide a GL interface
// or select the wrong code under the frontend's different predefined symbols.
fn tokens(src: &str) -> Result<Vec<Token<'_>>, Error> {
    if src.len() > MAX_SOURCE_BYTES || src.contains(['\0', '\\']) {
        return Err(decline("oversized source, embedded NUL or line splice"));
    }
    let mut out = Vec::new();
    let b = src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if src[i..].starts_with("//") {
            i += src[i..].find(['\r', '\n']).unwrap_or(b.len() - i);
            continue;
        }
        if src[i..].starts_with("/*") {
            i += src[i + 2..]
                .find("*/")
                .ok_or_else(|| invalid("unterminated comment"))?
                + 4;
            continue;
        }
        if !b[i].is_ascii() {
            return Err(decline("non-ASCII token"));
        }
        if b[i].is_ascii_alphanumeric() || b[i] == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
        } else {
            i += 1;
        }
        out.push(Token {
            s: &src[start..i],
            start,
            end: i,
        });
    }
    Ok(out)
}

struct Cursor<'a> {
    t: &'a [Token<'a>],
    i: usize,
}
impl<'a> Cursor<'a> {
    fn peek(&self) -> &'a str {
        self.t.get(self.i).map_or("", |t| t.s)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.peek() != s {
            return false;
        }
        self.i += 1;
        true
    }
    fn need(&mut self, s: &str) -> Result<(), Error> {
        if self.eat(s) {
            return Ok(());
        }
        Err(decline(format!(
            "expected '{s}' in interface, found '{}'",
            self.peek()
        )))
    }
    fn name(&mut self) -> Result<&'a str, Error> {
        let s = self.peek();
        if !s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') || s.starts_with("gl_") {
            return Err(invalid(format!("expected identifier, found '{s}'")));
        }
        self.i += 1;
        Ok(s)
    }
    fn number(&mut self) -> Result<u32, Error> {
        let s = self.peek();
        let n = s
            .parse()
            .ok()
            .filter(|_: &u32| s == "0" || !s.starts_with('0'))
            .ok_or_else(|| decline(format!("expected unsigned decimal literal, found '{s}'")))?;
        self.i += 1;
        Ok(n)
    }
    fn layout(&mut self) -> Result<BTreeMap<&'a str, u32>, Error> {
        let mut q = BTreeMap::new();
        if self.eat("layout") {
            self.need("(")?;
            loop {
                let key = self.name()?;
                let value = match key {
                    "std140" | "std430" => 1,
                    "location" | "binding" | "local_size_x" | "local_size_y" | "local_size_z" => {
                        self.need("=")?;
                        self.number()?
                    }
                    _ => return Err(decline(format!("layout({key})"))),
                };
                if q.insert(key, value).is_some() {
                    return Err(invalid("duplicate layout qualifier"));
                }
                if !self.eat(",") {
                    break;
                }
            }
            self.need(")")?;
        }
        Ok(q)
    }
}

fn lanes(s: &str) -> Result<u8, Error> {
    match s {
        "float" => Ok(1),
        "vec2" => Ok(2),
        "vec3" => Ok(3),
        "vec4" => Ok(4),
        _ => Err(decline(format!("stage interface type {s}"))),
    }
}

fn uniform_type(s: &str) -> Result<UniformType, Error> {
    use UniformType::*;
    match s {
        "float" => Ok(Float),
        "vec2" => Ok(Vec2),
        "vec3" => Ok(Vec3),
        "vec4" => Ok(Vec4),
        "int" => Ok(Int),
        "uint" => Ok(Uint),
        "mat4" => Ok(Mat4),
        "sampler2D" => Ok(Sampler2D),
        _ => Err(decline(format!("uniform type {s}"))),
    }
}

// Keep only block layouts whose Naga/MSL member offsets and array strides
// agree with GL. In particular, std140 scalar arrays have padded strides.
struct BlockDecl<'a> {
    signature: u128,
    members: Vec<Token<'a>>,
    instance: Option<Token<'a>>,
    unsized_tail: bool,
}

fn block<'a>(c: &mut Cursor<'a>, storage: bool) -> Result<BlockDecl<'a>, Error> {
    c.need("{")?;
    let mut hash = KeyHasher::new("opengl-block-v1");
    let mut members = Vec::new();
    let mut unsized_tail = false;
    while !c.eat("}") {
        let ty = c.name()?;
        let wide = matches!(ty, "vec4" | "ivec4" | "uvec4" | "mat4");
        if !wide && !matches!(ty, "float" | "int" | "uint" | "vec2" | "ivec2" | "uvec2") {
            return Err(decline(format!("block member type {ty}")));
        }
        hash.bytes(ty.as_bytes()).bytes(c.name()?.as_bytes());
        members.push(c.t[c.i - 1]);
        let mut runtime = false;
        if c.eat("[") {
            if !storage && !wide {
                return Err(decline("padded std140 array"));
            }
            runtime = c.peek() == "]";
            let n = if runtime { u32::MAX } else { c.number()? };
            if !runtime && !(1..=1_048_576).contains(&n) {
                return Err(decline("block array length"));
            }
            hash.u32(n);
            c.need("]")?;
        } else {
            hash.u32(0);
        }
        c.need(";")?;
        if runtime && (!storage || c.peek() != "}") {
            return Err(invalid("runtime array must end an SSBO"));
        }
        unsized_tail = runtime;
    }
    // Instance names can differ across stages, but both declarations must
    // agree on whether there is an instance name.
    let instance = if c.peek() != ";" {
        c.name()?;
        Some(c.t[c.i - 1])
    } else {
        None
    };
    c.need(";")?;
    Ok(BlockDecl {
        signature: hash.u32(instance.is_some().into()).finish(),
        members,
        instance,
        unsized_tail,
    })
}

struct Adapter<'a> {
    src: &'a str,
    stage: ShaderStage,
    version: u32,
    out: Lowered,
    edits: Vec<(Range<usize>, String)>,
    input_edits: Vec<usize>,
    output_edits: Vec<usize>,
    samplers: BTreeMap<&'a str, usize>,
    members: BTreeMap<&'a str, BTreeMap<&'a str, String>>,
    local_size: bool,
}

// An explicit location reserves its slot even when declared after an
// implicit variable. Assign each interface independently, then use the
// same locations for the generated GLSL and the guest-visible metadata.
fn assign_locations(
    vars: &mut [Variable],
    indices: &[usize],
    edits: &mut [(Range<usize>, String)],
) -> Result<(), Error> {
    let mut used = BTreeSet::new();
    for v in vars.iter().filter(|v| v.explicit) {
        if v.location >= MAX_ATTRIBUTES || !used.insert(v.location) {
            return Err(invalid(format!(
                "invalid or duplicate location {}",
                v.location
            )));
        }
    }
    let mut available = (0..MAX_ATTRIBUTES).filter(|n| !used.contains(n));
    for (v, &index) in vars.iter_mut().zip(indices) {
        if !v.explicit {
            v.location = available
                .next()
                .ok_or_else(|| invalid("no free interface location"))?;
        }
        edits[index]
            .1
            .insert_str(0, &format!("layout(location={}) ", v.location));
    }
    Ok(())
}

impl<'a> Adapter<'a> {
    fn declaration(&mut self, c: &mut Cursor<'a>) -> Result<(), Error> {
        let start = c.t[c.i].start;
        let mut q = c.layout()?;
        let qualifier = match c.peek() {
            s @ ("readonly" | "writeonly" | "smooth" | "noperspective") => {
                c.i += 1;
                s
            }
            _ => "",
        };
        let storage = c.peek();
        let decl =
            c.t.get(c.i)
                .ok_or_else(|| invalid("missing declaration"))?
                .start;
        c.i += 1;
        let mut replacement = None;
        if storage == "in" && self.stage == ShaderStage::Compute {
            if self.local_size || !qualifier.is_empty() || q.is_empty() {
                return Err(invalid("expected one compute local size declaration"));
            }
            for key in ["local_size_x", "local_size_y", "local_size_z"] {
                if q.remove(key) == Some(0) {
                    return Err(invalid("zero local size"));
                }
            }
            self.local_size = true;
            c.need(";")?;
        } else if matches!(storage, "in" | "out") && self.stage != ShaderStage::Compute {
            let input = storage == "in";
            let varying = (self.stage == ShaderStage::Fragment) == input;
            if !qualifier.is_empty()
                && (!varying || !matches!(qualifier, "smooth" | "noperspective"))
            {
                return Err(decline(format!("{qualifier} on {storage}")));
            }
            let explicit = q.remove("location");
            if self.version < 430 && varying && explicit.is_some() {
                return Err(invalid(
                    "explicit varying locations need GLSL 430 in this subset",
                ));
            }
            let width = lanes(c.name()?)?;
            let name = c.name()?;
            c.need(";")?;
            let (vars, indices) = if input {
                (&mut self.out.inputs, &mut self.input_edits)
            } else {
                (&mut self.out.outputs, &mut self.output_edits)
            };
            indices.push(self.edits.len());
            vars.push(Variable {
                name: name.into(),
                location: explicit.unwrap_or_default(),
                explicit: explicit.is_some(),
                lanes: width,
                noperspective: qualifier == "noperspective",
            });
            replacement = Some(format!("{qualifier} {}", &self.src[decl..c.t[c.i - 1].end]));
        } else if matches!(storage, "uniform" | "buffer") {
            let ty = c.name()?;
            let binding = q.remove("binding");
            if self.version < 430 && (binding.is_some() || q.contains_key("location")) {
                return Err(decline(
                    "explicit uniform qualifiers require GLSL 430 or newer",
                ));
            }
            if c.peek() == "{" {
                let ssbo = storage == "buffer";
                let (set, layout) = if ssbo {
                    (SSBO, "std430")
                } else {
                    (UBO, "std140")
                };
                if q.remove(layout).is_none()
                    || !qualifier.is_empty()
                        && (!ssbo || !matches!(qualifier, "readonly" | "writeonly"))
                {
                    return Err(decline(format!("expected {layout} {storage} block")));
                }
                let n = binding.ok_or_else(|| decline("block needs an explicit binding"))?;
                if n >= MAX_BLOCK_BINDINGS {
                    return Err(decline("block binding exceeds limit"));
                }
                let block = block(c, ssbo)?;
                if self
                    .out
                    .blocks
                    .insert((set, n), (ty.into(), block.signature))
                    .is_some()
                {
                    return Err(decline(format!("duplicate {storage} binding {n}")));
                }
                let mut text = format!("layout({layout},set={set},binding={n}) {qualifier} ");
                if let Some(instance) = block.instance.filter(|_| block.unsized_tail) {
                    // Naga's GLSL parser loads the entire named struct for
                    // b.data.length() and b.header. An unsized struct cannot
                    // be loaded. The equivalent uninstanced form takes member
                    // addresses directly. Keep the member order and types.
                    let mut names = BTreeMap::new();
                    let mut pos = decl;
                    for (i, m) in block.members.iter().enumerate() {
                        let name = format!("pfgl_block{n}_member{i}");
                        text.push_str(&self.src[pos..m.start]);
                        text.push_str(&name);
                        pos = m.end;
                        if names.insert(m.s, name).is_some() {
                            return Err(invalid("duplicate block member"));
                        }
                    }
                    text.push_str(&self.src[pos..instance.start]);
                    text.push(';');
                    if self.members.insert(instance.s, names).is_some() {
                        return Err(invalid("duplicate block instance"));
                    }
                } else {
                    text.push_str(&self.src[decl..c.t[c.i - 1].end]);
                }
                replacement = Some(text);
            } else {
                if storage != "uniform" || !qualifier.is_empty() {
                    return Err(invalid("expected uniform declaration"));
                }
                let kind = uniform_type(ty)?;
                let name = c.name()?;
                c.need(";")?;
                let i = self.out.uniforms.len();
                if self.out.uniforms.iter().any(|u| u.name == name) {
                    return Err(invalid(format!("duplicate uniform {name}")));
                }
                self.out.uniforms.push(Uniform {
                    name: name.into(),
                    ty: kind,
                    location: q.remove("location"),
                    unit: binding.unwrap_or(0),
                });
                if kind == UniformType::Sampler2D {
                    self.samplers.insert(name, i);
                    replacement = Some(format!("layout(set={TEXTURE},binding={i}) uniform texture2D pfgl_tex{i}; layout(set={SAMPLER},binding={i}) uniform sampler pfgl_smp{i};"));
                } else {
                    if binding.is_some() {
                        return Err(invalid("binding on a numeric uniform"));
                    }
                    replacement = Some(format!(
                        "layout(set={UNIFORM},binding={i}) uniform {ty} {name};"
                    ));
                }
            }
        } else {
            return Err(decline(format!(
                "unsupported interface declaration '{storage}'"
            )));
        }
        if !q.is_empty() {
            return Err(decline(format!("inapplicable layout qualifiers {q:?}")));
        }
        if let Some(text) = replacement {
            self.edits.push((start..c.t[c.i - 1].end, text));
        }
        Ok(())
    }
}

pub(super) fn lower(src: &str, stage: ShaderStage) -> Result<Lowered, Error> {
    let tokens = tokens(src)?;
    let mut c = Cursor { t: &tokens, i: 0 };
    c.need("#")?;
    c.need("version")?;
    let version = c.number()?;
    if !matches!(version, 330 | 430 | 440 | 450 | 460)
        || version == 330 && stage == ShaderStage::Compute
    {
        return Err(decline(format!("desktop version {version} for {stage:?}")));
    }
    c.eat("core");
    let version_end = tokens[c.i - 1].end;
    if src[tokens[0].start..version_end].contains(['\n', '\r'])
        || tokens
            .get(c.i)
            .is_some_and(|t| !src[version_end..t.start].contains(['\n', '\r']))
    {
        return Err(decline(
            "expected a single #version line with optional core profile",
        ));
    }
    let mut a = Adapter {
        src,
        stage,
        version,
        out: Lowered::default(),
        edits: vec![(tokens[0].start..version_end, "#version 450 core".into())],
        input_edits: Vec::new(),
        output_edits: Vec::new(),
        samplers: BTreeMap::new(),
        members: BTreeMap::new(),
        local_size: false,
    };
    let (mut depth, mut parens) = (0usize, 0usize);
    let mut has_position = false;
    let mut has_main = false;
    // No other directives, reserved internal names or hidden Vulkan builtins
    // are accepted, even inside interface declarations consumed as a group.
    for t in &tokens[c.i..] {
        if t.s == "#"
            || t.s.starts_with("pfgl_")
            || t.s.starts_with("__")
            || matches!(
                t.s,
                "flat"
                    | "centroid"
                    | "sample"
                    | "precise"
                    | "invariant"
                    | "subroutine"
                    | "coherent"
                    | "volatile"
                    | "restrict"
                    | "texture2D"
                    | "sampler"
            )
        {
            return Err(decline(format!("token '{}' at byte {}", t.s, t.start)));
        }
    }
    while c.i < tokens.len() {
        let i = c.i;
        let t = tokens[i];
        if depth == 0
            && parens == 0
            && matches!(
                t.s,
                "layout"
                    | "in"
                    | "out"
                    | "uniform"
                    | "buffer"
                    | "smooth"
                    | "noperspective"
                    | "readonly"
                    | "writeonly"
            )
        {
            a.declaration(&mut c)?;
            continue;
        }
        let change = match t.s {
            "{" => {
                depth += 1;
                None
            }
            "}" => {
                depth = depth.checked_sub(1).ok_or_else(|| invalid("unmatched }"))?;
                None
            }
            "(" => {
                parens += 1;
                None
            }
            ")" => {
                parens = parens
                    .checked_sub(1)
                    .ok_or_else(|| invalid("unmatched )"))?;
                None
            }
            "layout" | "uniform" | "buffer" | "sampler2D" => {
                return Err(decline(format!("unexpected {}", t.s)))
            }
            "main" => {
                if has_main || depth != 0 || i == 0 || tokens[i - 1].s != "void" {
                    return Err(invalid("expected a single void main() definition"));
                }
                let mut signature = Cursor {
                    t: &tokens,
                    i: i + 1,
                };
                signature.need("(")?;
                signature.eat("void");
                signature.need(")")?;
                signature.need("{")?;
                has_main = true;
                (stage == ShaderStage::Vertex).then(|| "pfgl_main".into())
            }
            "gl_Position" if stage == ShaderStage::Vertex => {
                has_position = true;
                None
            }
            "gl_VertexID" if stage == ShaderStage::Vertex => Some("int(gl_VertexIndex)".into()),
            "gl_InstanceID" if stage == ShaderStage::Vertex => Some("int(gl_InstanceIndex)".into()),
            "gl_FragCoord" | "gl_FrontFacing" if stage == ShaderStage::Fragment => None,
            "gl_GlobalInvocationID"
            | "gl_LocalInvocationID"
            | "gl_LocalInvocationIndex"
            | "gl_WorkGroupID"
            | "gl_NumWorkGroups"
            | "gl_WorkGroupSize"
                if stage == ShaderStage::Compute =>
            {
                None
            }
            name if name.starts_with("gl_") => {
                return Err(decline(format!("builtin {name} for {stage:?}")))
            }
            name if a.members.contains_key(name) => {
                if i > 0 && tokens[i - 1].s == "." {
                    return Err(decline("ambiguous block instance reference"));
                }
                c.i += 1;
                c.need(".")?;
                let member = c.name()?;
                let replacement = a.members[name]
                    .get(member)
                    .ok_or_else(|| invalid(format!("unknown member {name}.{member}")))?;
                a.edits
                    .push((t.start..tokens[c.i - 1].end, replacement.clone()));
                continue;
            }
            name if a.samplers.contains_key(name) => {
                if i < 2
                    || tokens[i - 1].s != "("
                    || !matches!(tokens[i - 2].s, "texture" | "textureLod")
                {
                    return Err(decline(format!(
                        "sampler {name} must be the first argument of texture or textureLod"
                    )));
                }
                let n = a.samplers[name];
                Some(format!("sampler2D(pfgl_tex{n}, pfgl_smp{n})"))
            }
            _ => None,
        };
        if let Some(text) = change {
            a.edits.push((t.start..t.end, text));
        }
        c.i += 1;
    }
    if !has_main {
        return Err(invalid("missing void main() definition"));
    }
    if stage == ShaderStage::Compute && !a.local_size {
        return Err(invalid("missing compute local size"));
    }
    assign_locations(&mut a.out.inputs, &a.input_edits, &mut a.edits)?;
    assign_locations(&mut a.out.outputs, &a.output_edits, &mut a.edits)?;
    let mut end = 0;
    for (span, text) in a.edits {
        a.out.text.push_str(&src[end..span.start]);
        a.out.text.push_str(&text);
        end = span.end;
    }
    a.out.text.push_str(&src[end..]);
    if stage == ShaderStage::Vertex {
        if !has_position {
            return Err(invalid("vertex stage must provide gl_Position"));
        }
        // Keep the software framebuffer's row zero at GL y=0. Inverting clip Y
        // cancels Metal's viewport flip, including for FragCoord and derivatives.
        // Remap -w..w to 0..w before clipping, independent of the depth range.
        a.out.text.push_str("\nvoid main() { pfgl_main(); gl_Position.y = -gl_Position.y; gl_Position.z = 0.5 * gl_Position.z + 0.5 * gl_Position.w; }\n");
    }
    Ok(a.out)
}
