//! ID3D11LibraryReflection and its borrowed function and parameter views.
//! ABI from the Microsoft Windows SDK d3d11shader.h.
use super::*;
use crate::misc::d3dcompiler_47::reflect::ShaderReflection;
use std::ffi::CString;

#[repr(C)]
struct LibraryDesc {
    creator: LPCSTR,
    flags: u32,
    functions: u32,
}
#[repr(C)]
struct FunctionDesc {
    version: u32,
    creator: LPCSTR,
    flags: u32,
    buffers: u32,
    resources: u32,
    instructions: u32,
    stats: [u32; 20],
    minimum_level: u32,
    required: u64,
    name: LPCSTR,
    parameters: i32,
    has_return: BOOL,
    has_level9_vs: BOOL,
    has_level9_ps: BOOL,
}
const _: () =
    assert!(std::mem::size_of::<LibraryDesc>() == 16 && std::mem::size_of::<FunctionDesc>() == 152);

struct Data {
    library: Library,
    creator: CString,
    resources: ShaderReflection,
}
pub(super) struct Reflection {
    data: Arc<Data>,
    functions: Vec<FunctionView>,
}

#[repr(C)]
struct FunctionView {
    table: usize,
    owner: Arc<Data>,
    index: usize,
    name: CString,
    parameters: Vec<ParameterView>,
    result: Option<ParameterView>,
}
#[repr(C)]
struct ParameterView {
    table: usize,
    name: CString,
    semantic: CString,
    value: Value,
    interpolation: u32,
    direction: u32,
}

interface!(
    Reflection,
    "54384f1b-5b3e-4bb7-ae01-60ba3097cbb6",
    5,
    desc,
    function
);

fn text(s: &CString) -> LPCSTR {
    if s.is_empty() {
        std::ptr::null()
    } else {
        s.as_ptr().cast()
    }
}
fn ptr<T>(value: Option<&T>) -> Object {
    value.map_or(null_mut(), |p| std::ptr::from_ref(p).cast_mut().cast())
}

impl ParameterView {
    fn new(value: &Parameter) -> Self {
        static TABLE: OnceLock<[usize; 1]> = OnceLock::new();
        Self {
            table: register_vtable_once(&TABLE, || [parameter_desc as *const () as usize]) as usize,
            name: CString::new(value.name.as_str()).unwrap_or_default(),
            semantic: CString::new(value.semantic.as_str()).unwrap_or_default(),
            value: value.value,
            interpolation: value.interpolation,
            direction: value.direction,
        }
    }
}

impl Reflection {
    pub fn new(library: Library) -> Self {
        static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                function_desc as *const () as usize,
                buffer as *const () as usize,
                buffer_by_name as *const () as usize,
                resource as *const () as usize,
                variable as *const () as usize,
                resource_by_name as *const () as usize,
                parameter as *const () as usize,
            ]
        }) as usize;
        let data = Arc::new(Data {
            creator: CString::new(library.creator.as_str()).unwrap_or_default(),
            resources: ShaderReflection::library(&library.bytes, &library.ir),
            library,
        });
        let functions = data
            .library
            .functions
            .iter()
            .enumerate()
            .map(|(index, f)| {
                let signature = f.signature.as_ref();
                FunctionView {
                    table,
                    owner: data.clone(),
                    index,
                    name: CString::new(f.name.as_str()).unwrap_or_default(),
                    parameters: signature
                        .into_iter()
                        .flat_map(|s| &s.parameters)
                        .map(ParameterView::new)
                        .collect(),
                    result: signature
                        .and_then(|s| s.result.as_ref())
                        .map(ParameterView::new),
                }
            })
            .collect();
        Self { data, functions }
    }
}

unsafe extern "win64" fn desc(this: This<Reflection>, out: *mut LibraryDesc) -> HRESULT {
    if checked_range(out, 1, true).is_err() {
        return E_INVALIDARG;
    }
    let library = inner(this);
    out.write_unaligned(LibraryDesc {
        creator: text(&library.data.creator),
        flags: 0,
        functions: library.functions.len() as u32,
    });
    S_OK
}
unsafe extern "win64" fn function(this: This<Reflection>, index: i32) -> Object {
    ptr(inner(this).functions.get(index as usize))
}
impl FunctionView {
    fn record(&self) -> &module::Function {
        &self.owner.library.functions[self.index]
    }
    fn buffers(&self) -> impl Iterator<Item = usize> + '_ {
        self.record()
            .resources
            .iter()
            .copied()
            .filter(|&i| self.owner.library.resources[i].class == CBUFFER)
    }
    fn by_name(&self, name: &str) -> Option<usize> {
        self.record()
            .resources
            .iter()
            .copied()
            .find(|&i| self.owner.library.resources[i].name == name)
    }
}

unsafe extern "win64" fn function_desc(
    this: *const FunctionView,
    out: *mut FunctionDesc,
) -> HRESULT {
    if checked_range(out, 1, true).is_err() {
        return E_INVALIDARG;
    }
    let view = &*this;
    let function = view.record();
    // DXIL has no per-function SM4/SM5 opcode counters, legacy level 9
    // alternates or FXC compiler flags (DxilContainerReflection.cpp).
    out.write_unaligned(FunctionDesc {
        version: (function.kind << 16) | (view.owner.library.version & 0xffff),
        creator: text(&view.owner.creator),
        flags: 0,
        buffers: view.buffers().count() as u32,
        resources: function.resources.len() as u32,
        instructions: function.instructions,
        stats: [0; 20],
        minimum_level: 0,
        required: function.features,
        name: text(&view.name),
        parameters: view.parameters.len() as i32,
        has_return: view.result.is_some() as BOOL,
        has_level9_vs: FALSE,
        has_level9_ps: FALSE,
    });
    S_OK
}

unsafe extern "win64" fn buffer(this: *const FunctionView, index: u32) -> Object {
    let view = &*this;
    view.owner
        .resources
        .library_buffer(view.buffers().nth(index as usize))
}
unsafe extern "win64" fn buffer_by_name(this: *const FunctionView, name: LPCSTR) -> Object {
    let view = &*this;
    let wanted = ansi_string(name, &mut 2048);
    let index = view
        .buffers()
        .find(|&i| Some(&view.owner.library.resources[i].name) == wanted.as_ref());
    view.owner.resources.library_buffer(index)
}
unsafe extern "win64" fn resource(this: *const FunctionView, index: u32, out: Object) -> HRESULT {
    let view = &*this;
    let Some(&real) = view.record().resources.get(index as usize) else {
        return E_INVALIDARG;
    };
    view.owner.resources.library_binding(real, out)
}
unsafe extern "win64" fn variable(this: *const FunctionView, name: LPCSTR) -> Object {
    let view = &*this;
    let name = ansi_string(name, &mut 2048);
    view.owner
        .resources
        .library_variable(&view.record().resources, name.as_deref())
}
unsafe extern "win64" fn resource_by_name(
    this: *const FunctionView,
    name: LPCSTR,
    out: Object,
) -> HRESULT {
    let view = &*this;
    let Some(name) = ansi_string(name, &mut 2048) else {
        return E_INVALIDARG;
    };
    let Some(index) = view.by_name(&name) else {
        return 0x80070490u32 as HRESULT;
    };
    view.owner.resources.library_binding(index, out)
}
unsafe extern "win64" fn parameter(this: *const FunctionView, index: i32) -> Object {
    let view = &*this;
    ptr(if index == -1 {
        view.result.as_ref()
    } else {
        view.parameters.get(index as usize)
    })
}
unsafe extern "win64" fn parameter_desc(
    this: *const ParameterView,
    out: *mut ParameterDesc,
) -> HRESULT {
    if checked_range(out, 1, true).is_err() {
        return E_INVALIDARG;
    }
    let parameter = &*this;
    out.write_unaligned(ParameterDesc {
        name: text(&parameter.name),
        semantic: text(&parameter.semantic),
        kind: parameter.value.kind,
        class: u32::from(parameter.value.lanes > 1),
        rows: 1,
        columns: parameter.value.lanes as u32,
        interpolation: parameter.interpolation,
        flags: parameter.direction,
        ..Default::default()
    });
    S_OK
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::misc::d3dcompiler_47::{compile, compile_preprocessed};

    #[test]
    fn library_reflection_keeps_parameters_and_resources_live() {
        let text = "cbuffer Palette:register(b4){float4 tint; float gain;};\n\
                  export float4 adjust(float4 value:COLOR):SV_Target {return value*tint*gain;}";
        let mut bytes = match compile_preprocessed(text, "", "", "lib_5_0", 0, 0, false) {
            Ok((bytes, _)) => bytes,
            Err(reason)
                if reason.contains("No HLSL compiler available")
                    || reason.contains("optional DXC")
                    || reason.contains("precompiled app") =>
            {
                eprintln!("Skipping runtime DXC reflection: {reason}");
                return;
            }
            Err(reason) => panic!("{reason}"),
        };
        if let Err(reason) = compile::library_ir(&bytes) {
            if reason.contains("linker is unavailable") {
                eprintln!("Skipping DXC reflection: {reason}");
                return;
            }
            panic!("{reason}");
        }
        unsafe {
            let mut object = 0x1234usize as Object;
            assert_eq!(
                D3DReflectLibrary(
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    &Library::IID,
                    &mut object
                ),
                E_NOINTERFACE
            );
            assert_eq!(object, 0x1234usize as Object);
            assert_eq!(
                D3DReflectLibrary(
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    &Reflection::IID,
                    &mut object
                ),
                S_OK
            );
            bytes.fill(0x7d);
            let root = object.cast::<ComObj<Holder<Reflection>>>();
            let mut canary = [0xa5u8; 154];
            let data = canary.as_mut_ptr().add(1);
            assert_eq!(desc(root, data.cast()), S_OK);
            assert_eq!(data.cast::<LibraryDesc>().read_unaligned().functions, 1);
            assert!(function(root, 1).is_null());
            let f = function(root, 0).cast::<FunctionView>();
            assert_eq!(function_desc(f, data.cast()), S_OK);
            let record = data.cast::<FunctionDesc>().read_unaligned();
            assert_eq!(
                (
                    record.buffers,
                    record.resources,
                    record.parameters,
                    record.has_return
                ),
                (1, 1, 1, TRUE)
            );
            assert!(record.instructions > 0);
            assert_eq!(
                ansi_string(record.name, &mut 256).as_deref(),
                Some("adjust")
            );
            assert_eq!(canary[0], 0xa5);
            assert_eq!(canary[153], 0xa5);
            let ret = parameter(f, -1).cast::<ParameterView>();
            assert!(!ret.is_null());
            assert_eq!(parameter_desc(ret, data.cast()), S_OK);
            let desc = data.cast::<ParameterDesc>().read_unaligned();
            assert_eq!((desc.kind, desc.columns, desc.flags), (3, 4, 2));
            assert_eq!(
                ansi_string(desc.semantic, &mut 256).as_deref(),
                Some("SV_Target")
            );
            assert!(parameter(f, 1).is_null());
            assert_eq!(
                resource_by_name(f, c"Palette".as_ptr().cast(), data.cast()),
                S_OK
            );
            assert_eq!(data.add(12).cast::<u32>().read_unaligned(), 4);
            assert_eq!(resource(f, 1, data.cast()), E_INVALIDARG);
            let cb = buffer(f, 0);
            assert_eq!(cb, buffer_by_name(f, c"Palette".as_ptr().cast()));
            assert_ne!(cb, buffer(f, 1));
            assert_ne!(
                variable(f, c"gain".as_ptr().cast()),
                variable(f, c"invalid".as_ptr().cast())
            );
            assert_eq!(com_release(root), 0);
        }
    }
}
