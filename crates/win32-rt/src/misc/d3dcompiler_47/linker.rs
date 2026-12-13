//! ID3D11FunctionLinkingGraph, ID3D11Module and ID3D11Linker. Factory
//! argument checks and interface order follow Wine 12 dlls/d3dcompiler_43/
//! linker.c (2025 Zhiyi Zhang for CodeWeavers, LGPL-2.1-or-later), its
//! tests/hlsl_d3d11.c and d3d11shader.h. The graph, HLSL generation and
//! DXC-backed linker operate on real shader parameters and DXIL libraries.
use super::{ansi_string, blob, guest_bytes, writable_blob};
use crate::com::{com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, Guid};
use crate::misc::d3dx9_43::checked_range;
use crate::types::*;
use std::any::Any;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock, Weak};

type Object = *mut c_void;
type Out = *mut Object;
type This<T> = *mut ComObj<Holder<T>>;
type Shared = dyn Any + Send + Sync;

struct Holder<T>(Arc<T>);
trait Interface: Any + Send + Sync {
    const IID: Guid;
    fn table() -> *const usize;
}

// Callers can retain nodes past their graph and release modules after creating
// instances. Only look up objects created here, without casting a guest vtable.
fn objects() -> &'static Mutex<HashMap<usize, Weak<Shared>>> {
    static MAP: OnceLock<Mutex<HashMap<usize, Weak<Shared>>>> = OnceLock::new();
    MAP.get_or_init(Mutex::default)
}
impl<T> Drop for Holder<T> {
    fn drop(&mut self) {
        let base = std::ptr::from_ref(self) as usize - std::mem::offset_of!(ComObj<Self>, inner);
        objects().lock().unwrap().remove(&base);
    }
}
fn allocate<T: Interface>(item: T) -> Object {
    let value = Arc::new(item);
    let ptr = ComObj::new(T::table(), Holder(value.clone()));
    let weak: Weak<Shared> = Arc::downgrade(&value) as Weak<Shared>;
    objects().lock().unwrap().insert(ptr as usize, weak);
    ptr.cast()
}
fn lookup<T: Interface>(ptr: Object) -> Option<Arc<T>> {
    let owner = objects().lock().unwrap().get(&(ptr as usize))?.upgrade()?;
    owner.downcast::<T>().ok()
}
unsafe fn inner<'a, T: Interface>(this: This<T>) -> &'a T {
    &ComObj::inner(this).0
}

unsafe extern "win64" fn query<T: Interface>(this: This<T>, iid: *const Guid, out: Out) -> HRESULT {
    if !writable_blob(out) || checked_range(iid, 1, false).is_err() {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[T::IID])
}

macro_rules! interface {
    ($type:ty, $iid:literal, $count:literal $(, $slot:path)* $(,)?) => {
        impl Interface for $type {
            const IID: Guid = guid($iid);
            fn table() -> *const usize {
                static TABLE: OnceLock<[usize; $count]> = OnceLock::new();
                register_vtable_once(&TABLE, || [
                    query::<$type> as *const () as usize,
                    com_add_ref::<Holder<$type>> as *const () as usize,
                    com_release::<Holder<$type>> as *const () as usize,
                    $($slot as *const () as usize,)*
                ])
            }
        }
    };
}

mod graph;
mod module;
mod reflection;
use graph::{Graph, Program};
use module::Library;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ParameterDesc {
    name: LPCSTR,
    semantic: LPCSTR,
    kind: u32,
    class: u32,
    rows: u32,
    columns: u32,
    interpolation: u32,
    flags: u32,
    in_register: u32,
    in_component: u32,
    out_register: u32,
    out_component: u32,
}
const _: () = assert!(std::mem::size_of::<ParameterDesc>() == 56);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    kind: u32,
    lanes: u8,
}
impl Value {
    fn hlsl(self) -> String {
        let ty = match self.kind {
            1 => "bool",
            2 => "int",
            3 => "float",
            19 => "uint",
            _ => unreachable!("parameter type checked at creation"),
        };
        if self.lanes == 1 {
            ty.to_string()
        } else {
            format!("{ty}{}", self.lanes)
        }
    }
    fn mask(self) -> u8 {
        (1 << self.lanes) - 1
    }
}

#[derive(Clone)]
struct Parameter {
    name: String,
    semantic: String,
    value: Value,
    interpolation: u32,
    direction: u32,
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name
            .bytes()
            .enumerate()
            .all(|(i, c)| c == b'_' || c.is_ascii_alphabetic() || (i != 0 && c.is_ascii_digit()))
}

unsafe fn argument(ptr: LPCSTR) -> Option<String> {
    ansi_string(ptr, &mut 256).filter(|name| identifier(name))
}
unsafe fn namespace(ptr: LPCSTR) -> Option<String> {
    if ptr.is_null() {
        Some(String::new())
    } else {
        ansi_string(ptr, &mut 256).filter(|s| s.is_empty() || identifier(s))
    }
}

unsafe fn outputs(result: Out, errors: Out) -> bool {
    if !writable_blob(result)
        || (!errors.is_null()
            && (!writable_blob(errors)
                || (result as usize).abs_diff(errors as usize) < std::mem::size_of::<Object>()))
    {
        return false;
    }
    result.write_unaligned(null_mut());
    if !errors.is_null() {
        errors.write_unaligned(null_mut());
    }
    true
}
unsafe fn diagnostic(out: Out, msg: &str) {
    if !out.is_null() && !msg.is_empty() {
        out.write_unaligned(blob::error(msg));
    }
}

struct Loaded {
    source: Arc<Library>,
    bound: Mutex<Arc<Library>>,
    namespace: String,
}
enum Instance {
    Library(Loaded),
    Graph(Program),
}

interface!(Library, "cac701ee-80fc-4122-8242-10b39c8cec34", 4, instance);
unsafe extern "win64" fn instance(this: This<Library>, ns: LPCSTR, out: Out) -> HRESULT {
    let Some(ns) = namespace(ns) else {
        return E_INVALIDARG;
    };
    if !writable_blob(out) {
        return E_INVALIDARG;
    }
    let library = ComObj::inner(this).0.clone();
    out.write_unaligned(allocate(Instance::Library(Loaded {
        source: library.clone(),
        bound: Mutex::new(library),
        namespace: ns,
    })));
    S_OK
}

unsafe fn load(data: *const c_void, size: usize) -> Result<Library, HRESULT> {
    if !(32..=64 * 1024 * 1024).contains(&size) {
        return Err(E_INVALIDARG);
    }
    let bytes = guest_bytes(data, size).ok_or(E_INVALIDARG)?;
    Library::parse(bytes).ok_or(E_FAIL)
}

const SRV: u32 = 0;
const UAV: u32 = 1;
const CBUFFER: u32 = 2;
const SAMPLER: u32 = 3;
const CONVERT: u32 = 4;
const LIMIT: [u32; 4] = [128, 64, 14, 16];

interface!(
    Instance,
    "469e07f7-045a-48d5-aa12-68a478cdf75d",
    13,
    bind_index::<CBUFFER>,
    bind_name::<CBUFFER>,
    bind_index::<SRV>,
    bind_name::<SRV>,
    bind_index::<SAMPLER>,
    bind_name::<SAMPLER>,
    bind_index::<UAV>,
    bind_name::<UAV>,
    bind_index::<CONVERT>,
    bind_name::<CONVERT>
);

unsafe extern "win64" fn bind_name<const OP: u32>(
    this: This<Instance>,
    name: LPCSTR,
    dst: u32,
    value: u32,
) -> HRESULT {
    let Some(name) = ansi_string(name, &mut 2048) else {
        return E_INVALIDARG;
    };
    let Instance::Library(library) = inner(this) else {
        return S_FALSE;
    };
    let class = if OP == CONVERT { SRV } else { OP };
    let mut slots = library
        .source
        .resources
        .iter()
        .filter(|r| r.class == class && r.space == 0 && r.name == name);
    let Some(resource) = slots.next() else {
        return S_FALSE;
    };
    if slots.next().is_some() {
        return E_FAIL;
    }
    bind_index::<OP>(this, resource.first, dst, value)
}

unsafe extern "win64" fn bind_index<const OP: u32>(
    this: This<Instance>,
    src: u32,
    dst: u32,
    value: u32,
) -> HRESULT {
    let (source, target) = if OP == CONVERT { (SRV, UAV) } else { (OP, OP) };
    let count = if OP == CBUFFER { 1 } else { value };
    if count == 0
        || src.saturating_add(count) > LIMIT[source as usize]
        || dst.saturating_add(count) > LIMIT[target as usize]
        || (OP == CBUFFER && (value >= 65536 || value % 16 != 0))
    {
        return E_FAIL;
    }
    let Instance::Library(library) = inner(this) else {
        return S_FALSE;
    };
    let mut bound = library.bound.lock().unwrap();
    let mut changes = Vec::new();
    let mut found = false;
    for (i, r) in library.source.resources.iter().enumerate() {
        if r.class != source || r.space != 0 || r.first >= src + count || r.last < src {
            continue;
        }
        found = true;
        if r.first < src || r.last >= src + count || OP == CONVERT || (OP == CBUFFER && value != 0)
        {
            // DXIL range rebinding cannot split arrays, rewrite load offsets
            // or replace read-only accesses with UAV operations.
            return E_FAIL;
        }
        let first = dst + r.first - src;
        if first != bound.resources[i].first {
            changes.push((i, first));
        }
    }
    if !found {
        return S_FALSE;
    }
    if changes.is_empty() {
        return S_OK;
    }
    for &(index, first) in &changes {
        let r = &bound.resources[index];
        let last = first + (r.last - r.first);
        if bound.resources.iter().enumerate().any(|(i, other)| {
            other.class == target
                && other.space == 0
                && !changes.iter().any(|&(j, _)| i == j)
                && other.first <= last
                && other.last >= first
        }) {
            return E_FAIL;
        }
    }
    match bound.rebind(&changes) {
        Some(updated) => {
            *bound = Arc::new(updated);
            S_OK
        }
        None => E_FAIL,
    }
}

#[derive(Clone, Default)]
struct LinkState {
    libraries: Vec<Arc<Instance>>,
    planes: Vec<(u32, u32)>,
}
#[derive(Default)]
struct Linker(Mutex<LinkState>);
interface!(
    Linker,
    "59a6cd0e-e10d-4c1f-88c0-63aba1daf30e",
    6,
    link,
    use_library,
    clip_plane
);

unsafe extern "win64" fn use_library(this: This<Linker>, object: Object) -> HRESULT {
    let Some(instance) = lookup::<Instance>(object) else {
        return E_INVALIDARG;
    };
    let Instance::Library(_) = instance.as_ref() else {
        return E_INVALIDARG;
    };
    let mut state = inner(this).0.lock().unwrap();
    if state.libraries.len() >= 64
        || state
            .libraries
            .iter()
            .any(|lib| Arc::ptr_eq(lib, &instance))
    {
        return E_FAIL;
    }
    state.libraries.push(instance);
    S_OK
}

unsafe extern "win64" fn clip_plane(this: This<Linker>, slot: u32, entry: u32) -> HRESULT {
    if slot >= 14 || entry >= 4096 {
        return E_INVALIDARG;
    }
    let mut state = inner(this).0.lock().unwrap();
    if state.planes.len() >= 6 || state.planes.contains(&(slot, entry)) {
        return E_FAIL;
    }
    state.planes.push((slot, entry));
    S_OK
}

impl LinkState {
    fn compile(
        &self,
        value: &Instance,
        entry: &str,
        profile: &str,
    ) -> Result<(Vec<u8>, String), String> {
        let (prefix, model) = profile.split_once('_').ok_or("Invalid target profile")?;
        let (stage, kind) = match prefix {
            "vs" => ("vertex", 1),
            "ps" => ("pixel", 0),
            "gs" => ("geometry", 2),
            "cs" => ("compute", 5),
            "hs" => ("hull", 3),
            "ds" => ("domain", 4),
            _ => return Err("Invalid shader type for linking".into()),
        };
        let low = matches!(model, "4_0_level_9_1" | "4_0_level_9_2" | "4_0_level_9_3");
        if low && kind > 1
            || !low
                && !matches!(
                    model,
                    "4_0"
                        | "4_1"
                        | "5_0"
                        | "5_1"
                        | "6_0"
                        | "6_1"
                        | "6_2"
                        | "6_3"
                        | "6_4"
                        | "6_5"
                        | "6_6"
                        | "6_7"
                        | "6_8"
                        | "6_9"
                )
        {
            return Err("Invalid shader model".into());
        }
        if !self.planes.is_empty() && (!low || kind != 1) {
            return Err("Clip planes require a feature level 9 vertex shader".into());
        }
        let mut libraries = Vec::new();
        for item in &self.libraries {
            if let Instance::Library(lib) = item.as_ref() {
                libraries.push((lib.namespace.clone(), lib.bound.lock().unwrap().clone()));
            }
        }
        let direct;
        let mut selected = entry;
        let graph = match value {
            Instance::Graph(program) => Some(program),
            Instance::Library(loaded) => {
                let library = loaded.bound.lock().unwrap().clone();
                let mut matches = library
                    .functions
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.name == entry);
                let (index, f) = matches.next().ok_or("Missing library entry point")?;
                if matches.next().is_some() {
                    return Err("Ambiguous entry point".into());
                }
                let graph = if f.kind == 6 {
                    direct = Program::exported(library.clone(), index)?;
                    selected = "flg_entry";
                    Some(&direct)
                } else if f.kind == kind && self.planes.is_empty() {
                    None
                } else {
                    return Err("Library entry does not match the requested profile".into());
                };
                libraries.insert(0, (String::new(), library));
                graph
            }
        };

        let wrapper;
        let mut inputs = Vec::new();
        let mut warnings = String::new();
        if let Some(program) = graph {
            if kind > 1 {
                return Err("Only vertex and pixel function graphs are supported".into());
            }
            let source = program.source(selected, Some(stage), &self.planes, &libraries)?;
            if !program.has_calls() {
                return super::compile_preprocessed(&source, "", selected, profile, 0, 0, false);
            }
            (wrapper, warnings) =
                super::compile_preprocessed(&source, "", "", "lib_6_3", 0, 0, false)?;
            inputs.push(wrapper.as_slice());
        }
        let mut seen = std::collections::HashSet::new();
        for (_, library) in &libraries {
            if seen.insert(Arc::as_ptr(library)) {
                inputs.push(library.bytes.as_slice());
            }
        }
        let outcome = super::compile::link_libraries(&inputs, selected, profile)?;
        warnings.push_str(&outcome.warnings);
        Ok((outcome.bytecode, warnings))
    }
}

unsafe extern "win64" fn link(
    this: This<Linker>,
    object: Object,
    entry: LPCSTR,
    target: LPCSTR,
    flags: u32,
    shader: Out,
    errors: Out,
) -> HRESULT {
    let (Some(instance), Some(entry), Some(profile)) = (
        lookup::<Instance>(object),
        argument(entry),
        argument(target),
    ) else {
        return E_INVALIDARG;
    };
    if flags != 0 || !outputs(shader, errors) {
        return E_INVALIDARG;
    }
    let state = inner(this).0.lock().unwrap().clone();
    match state.compile(&instance, &entry, &profile.to_ascii_lowercase()) {
        Ok((bytes, warnings)) => {
            shader.write_unaligned(blob::new(bytes));
            diagnostic(errors, &warnings);
            S_OK
        }
        Err(message) => {
            diagnostic(errors, &message);
            E_FAIL
        }
    }
}

pub unsafe extern "win64" fn D3DCreateFunctionLinkingGraph(flags: u32, graph: Out) -> HRESULT {
    if flags != 0 || !writable_blob(graph) {
        return E_INVALIDARG;
    }
    graph.write_unaligned(allocate(Graph::default()));
    S_OK
}
pub unsafe extern "win64" fn D3DCreateLinker(linker: Out) -> HRESULT {
    if !writable_blob(linker) {
        return E_INVALIDARG;
    }
    linker.write_unaligned(allocate(Linker::default()));
    S_OK
}
pub unsafe extern "win64" fn D3DLoadModule(data: *const c_void, size: usize, out: Out) -> HRESULT {
    if !writable_blob(out) {
        return E_INVALIDARG;
    }
    match load(data, size) {
        Ok(library) => {
            out.write_unaligned(allocate(library));
            S_OK
        }
        Err(hr) => hr,
    }
}
pub unsafe extern "win64" fn D3DReflectLibrary(
    data: *const c_void,
    size: usize,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    if !writable_blob(out) || checked_range(iid, 1, false).is_err() {
        return E_INVALIDARG;
    }
    if iid.read_unaligned() != reflection::Reflection::IID {
        return E_NOINTERFACE;
    }
    match load(data, size) {
        Ok(library) => {
            out.write_unaligned(allocate(reflection::Reflection::new(library)));
            S_OK
        }
        Err(hr) => hr,
    }
}
