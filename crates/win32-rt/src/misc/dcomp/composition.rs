//! Guest Windows.UI.Composition activation and in-memory composition objects.
//! The public DirectComposition devices are created through DCompositionCreateDevice*,
//! not by CLSID. The WinRT compositor has its own inspectable object model.
//! ABI references: Wine 12.0-rc2 include/windows.ui.composition.idl (Mohamad
//! Al-Jaf, 2023), and Windows SDK metadata for ICompositionPropertySet2.
//! See also the Microsoft Learn CompositionPropertySet and Compositor contracts.

use super::{guid, read_guid, register_vtable_once, write_null_out, ComPtr, Guid, IID_IUnknown};
use crate::com::{IID_IActivationFactory, IID_IAgileObject, IID_IInspectable};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::{hstring_to_rust, rust_to_hstring, WindowsGetStringRawBuffer};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::windows_storage::{IID_IClosable, RO_E_CLOSED};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const COMPOSITOR: &str = "Windows.UI.Composition.Compositor";
const IID_ICompositor: Guid = guid("b403ca50-7f8c-4e83-985f-cc45060036d8");
const IID_ICompositionObject: Guid = guid("bcb4ad45-7609-4550-934f-16002a68fded");
const IID_ICompositionBrush: Guid = guid("ab0d7608-30c0-40e9-b568-b60a6bd1fb46");
const IID_ICompositionColorBrush: Guid = guid("2b264c5e-bf35-4831-8642-cf70c20fff2f");
const IID_ICompositionPropertySet: Guid = guid("c9d6d202-5f67-4453-9117-9eadd430d3c2");
const IID_ICompositionPropertySet2: Guid = guid("de80731e-a211-4455-8880-7d0f3f6a44fd");
const IID_ICompositionClip: Guid = guid("1ccd2a52-cfc7-4ace-9983-146bb8eb6a3c");
const IID_IInsetClip: Guid = guid("1e73e647-84c7-477a-b474-5880e0442e15");
const IID_ICompositionEasingFunction: Guid = guid("5145e356-bf79-4ea8-8cc2-6b5b472e6c9a");
const IID_ICubicBezierEasingFunction: Guid = guid("32350666-c1e8-44f9-96b8-c98acf0ae698");
const IID_ILinearEasingFunction: Guid = guid("9400975a-c7a6-46b3-acf7-1a268a0a117d");

type Out = *mut *mut c_void;

fn direct_buffer(address: usize, count: usize, write: bool) -> bool {
    address > u16::MAX as usize
        && inaccessible(address, count, write).is_none()
        && !unsafe { crate::heap::size(address as *mut c_void) }.is_some_and(|size| size < count)
}

fn writable<T>(ptr: *mut T) -> bool {
    direct_buffer(ptr as usize, std::mem::size_of::<T>(), true)
}

unsafe fn name(hstr: usize) -> Result<String, HRESULT> {
    if hstr == 0 || !direct_buffer(hstr, 24, false) {
        return Err(E_INVALIDARG);
    }
    let mut len = 0;
    let chars = WindowsGetStringRawBuffer(hstr, &mut len);
    if len == 0 || !direct_buffer(chars as usize, len as usize * 2, false) {
        return Err(E_INVALIDARG);
    }
    Ok(hstring_to_rust(hstr))
}

pub unsafe extern "win64" fn DllGetActivationFactory(class: usize, factory: Out) -> HRESULT {
    if !writable(factory) {
        return E_POINTER;
    }
    write_null_out(factory);
    let Ok(class) = name(class) else {
        return E_INVALIDARG;
    };
    try_get_activation_factory(&class, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub(crate) unsafe fn try_get_activation_factory(
    class: &str,
    iid: *const Guid,
    out: Out,
) -> Option<HRESULT> {
    if class != COMPOSITOR {
        return None;
    }
    let factory = Object::create(Kind::Factory, None);
    let hr = query(factory, iid, out);
    release(factory);
    Some(hr)
}

/// There is no public DirectComposition coclass in dcomp.idl. In particular a
/// device IID is not a CLSID. Do not leak unrelated in-process class factories.
pub unsafe extern "win64" fn DllGetClassObject(
    class: *const Guid,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    write_null_out(out);
    if !direct_buffer(class as usize, 16, false) || !direct_buffer(iid as usize, 16, false) {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

enum Kind {
    Factory,
    Compositor,
    Brush(AtomicU32),
    Properties(Mutex<HashMap<String, Value>>),
    Insets([AtomicU32; 4]),
    Bezier([u64; 2]),
    Linear,
}

impl Kind {
    fn class_name(&self) -> &'static str {
        match self {
            Self::Factory | Self::Compositor => COMPOSITOR,
            Self::Brush(_) => "Windows.UI.Composition.CompositionColorBrush",
            Self::Properties(_) => "Windows.UI.Composition.CompositionPropertySet",
            Self::Insets(_) => "Windows.UI.Composition.InsetClip",
            Self::Bezier(_) => "Windows.UI.Composition.CubicBezierEasingFunction",
            Self::Linear => "Windows.UI.Composition.LinearEasingFunction",
        }
    }

    fn property_set() -> Self {
        Self::Properties(Mutex::new(HashMap::new()))
    }
}

// The first face is the canonical IUnknown. IClosable, ICompositionObject and
// all other faces share its refcount and stay at stable addresses until Release.
#[repr(C)]
struct Face {
    vtable: *const usize,
    object: *mut Object,
    iid: Guid,
}

type This = *mut Face;

struct Object {
    faces: Box<[Face]>,
    refs: AtomicU32,
    closed: AtomicBool,
    kind: Kind,
    compositor: Option<ComPtr>,
    properties: OnceLock<ComPtr>,
}

impl Object {
    fn create(kind: Kind, compositor: Option<ComPtr>) -> This {
        let mut faces = Vec::with_capacity(4);
        let mut add = |iid, vtable| {
            faces.push(Face {
                vtable,
                object: null_mut(),
                iid,
            })
        };
        match &kind {
            Kind::Factory => add(IID_IActivationFactory, factory_vtable()),
            Kind::Compositor => add(IID_ICompositor, compositor_vtable()),
            Kind::Brush(_) => {
                add(IID_ICompositionColorBrush, brush_vtable());
                add(IID_ICompositionBrush, marker_vtable());
            }
            Kind::Properties(_) => {
                add(IID_ICompositionPropertySet, properties_vtable());
                add(IID_ICompositionPropertySet2, properties2_vtable());
            }
            Kind::Insets(_) => {
                add(IID_IInsetClip, inset_vtable());
                add(IID_ICompositionClip, marker_vtable());
            }
            Kind::Bezier(_) => {
                add(IID_ICubicBezierEasingFunction, bezier_vtable());
                add(IID_ICompositionEasingFunction, marker_vtable());
            }
            Kind::Linear => {
                add(IID_ILinearEasingFunction, marker_vtable());
                add(IID_ICompositionEasingFunction, marker_vtable());
            }
        }
        if compositor.is_some() {
            add(IID_ICompositionObject, object_vtable());
        }
        if !matches!(kind, Kind::Factory) {
            add(IID_IClosable, closable_vtable());
        }
        let raw = Box::into_raw(Box::new(Self {
            faces: faces.into_boxed_slice(),
            refs: AtomicU32::new(1),
            closed: AtomicBool::new(false),
            kind,
            compositor,
            properties: OnceLock::new(),
        }));
        unsafe {
            for face in &mut (*raw).faces {
                face.object = raw;
            }
            (*raw).faces.as_mut_ptr()
        }
    }

    unsafe fn from_face<'a>(this: This) -> &'a Self {
        &*(*this).object
    }

    unsafe fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
            || self.compositor.as_ref().is_some_and(|parent| {
                Self::from_face(parent.as_ptr().cast())
                    .closed
                    .load(Ordering::Acquire)
            })
    }
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() || !direct_buffer(iid as usize, 16, false) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    let obj = Object::from_face(this);
    let face = if [IID_IUnknown, IID_IInspectable, IID_IAgileObject].contains(&iid) {
        obj.faces.as_ptr()
    } else if let Some(face) = obj.faces.iter().find(|face| face.iid == iid) {
        std::ptr::from_ref(face)
    } else {
        return E_NOINTERFACE;
    };
    add_ref(this);
    out.write_unaligned(face.cast_mut().cast());
    S_OK
}

unsafe extern "win64" fn add_ref(this: This) -> u32 {
    Object::from_face(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn release(this: This) -> u32 {
    let object = (*this).object;
    let refs = (*object).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if refs == 0 {
        drop(Box::from_raw(object));
    }
    refs
}

unsafe extern "win64" fn get_iids(this: This, count: *mut u32, out: *mut *mut Guid) -> HRESULT {
    if !writable(count) || !writable(out) {
        return E_POINTER;
    }
    count.write_unaligned(0);
    write_null_out(out);
    let obj = Object::from_face(this);
    let ids = CoTaskMemAlloc(obj.faces.len() * std::mem::size_of::<Guid>()).cast::<Guid>();
    if ids.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, face) in obj.faces.iter().enumerate() {
        ids.add(i).write_unaligned(face.iid);
    }
    count.write_unaligned(obj.faces.len() as u32);
    out.write_unaligned(ids);
    S_OK
}

unsafe extern "win64" fn runtime_name(this: This, out: *mut usize) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match rust_to_hstring(Object::from_face(this).kind.class_name()) {
        Ok(value) => {
            out.write_unaligned(value);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn trust(_this: This, out: *mut i32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn close(this: This) -> HRESULT {
    Object::from_face(this)
        .closed
        .store(true, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn activate(_this: This, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(Object::create(Kind::Compositor, None).cast());
    S_OK
}

unsafe fn create_child(this: This, out: Out, kind: Kind) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    write_null_out(out);
    if Object::from_face(this).is_closed() {
        return RO_E_CLOSED;
    }
    let owner = ComPtr::retain(this.cast());
    out.write_unaligned(Object::create(kind, owner).cast());
    S_OK
}

unsafe extern "win64" fn get_compositor(this: This, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    write_null_out(out);
    let object = Object::from_face(this);
    if object.is_closed() {
        return RO_E_CLOSED;
    }
    let Some(parent) = &object.compositor else {
        return E_NOINTERFACE;
    };
    add_ref(parent.as_ptr().cast());
    out.write_unaligned(parent.as_ptr());
    S_OK
}

unsafe extern "win64" fn get_properties(this: This, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    write_null_out(out);
    let object = Object::from_face(this);
    if object.is_closed() {
        return RO_E_CLOSED;
    }
    if let Kind::Properties(_) = &object.kind {
        return query(this, &IID_ICompositionPropertySet, out);
    }
    let properties = object.properties.get_or_init(|| {
        let face = Object::create(Kind::property_set(), object.compositor.clone());
        ComPtr::from_raw(face.cast()).unwrap()
    });
    add_ref(properties.as_ptr().cast());
    out.write_unaligned(properties.as_ptr());
    S_OK
}

unsafe extern "win64" fn create_properties(this: This, out: Out) -> HRESULT {
    create_child(this, out, Kind::property_set())
}

// Color is a four-byte value (A,R,G,B) and Vector2 is an eight-byte value:
// both use a GP slot by value on Win64. Retain the original bits throughout.
unsafe extern "win64" fn create_color(this: This, color: u32, out: Out) -> HRESULT {
    create_child(this, out, Kind::Brush(AtomicU32::new(color)))
}

unsafe extern "win64" fn create_brush(this: This, out: Out) -> HRESULT {
    create_color(this, 0, out)
}

unsafe extern "win64" fn get_color(this: This, out: *mut u32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let object = Object::from_face(this);
    if object.is_closed() {
        return RO_E_CLOSED;
    }
    let Kind::Brush(color) = &object.kind else {
        return E_NOINTERFACE;
    };
    out.write_unaligned(color.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn put_color(this: This, new_color: u32) -> HRESULT {
    let object = Object::from_face(this);
    if object.is_closed() {
        return RO_E_CLOSED;
    }
    let Kind::Brush(color) = &object.kind else {
        return E_NOINTERFACE;
    };
    color.store(new_color, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn create_linear(this: This, out: Out) -> HRESULT {
    create_child(this, out, Kind::Linear)
}

unsafe extern "win64" fn create_bezier(this: This, first: u64, second: u64, out: Out) -> HRESULT {
    create_child(this, out, Kind::Bezier([first, second]))
}

unsafe extern "win64" fn get_point<const INDEX: usize>(this: This, out: *mut u64) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let object = Object::from_face(this);
    if object.is_closed() {
        return RO_E_CLOSED;
    }
    let Kind::Bezier(points) = &object.kind else {
        return E_NOINTERFACE;
    };
    out.write_unaligned(points[INDEX]);
    S_OK
}

unsafe extern "win64" fn create_clip(this: This, out: Out) -> HRESULT {
    create_insets(this, 0., 0., 0., 0., out)
}

unsafe extern "win64" fn create_insets(
    this: This,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    out: Out,
) -> HRESULT {
    let insets = [bottom, left, right, top].map(|v| AtomicU32::new(v.to_bits()));
    create_child(this, out, Kind::Insets(insets))
}
crate::win64_bridge!(fn create_insets(This, f32, f32, f32, f32, Out) -> HRESULT);

unsafe extern "win64" fn get_inset<const INDEX: usize>(this: This, out: *mut f32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let object = Object::from_face(this);
    if object.is_closed() {
        return RO_E_CLOSED;
    }
    let Kind::Insets(values) = &object.kind else {
        return E_NOINTERFACE;
    };
    out.write_unaligned(f32::from_bits(values[INDEX].load(Ordering::Acquire)));
    S_OK
}

macro_rules! inset_setter {
    ($name:ident, $index:literal) => {
        unsafe extern "win64" fn $name(this: This, value: f32) -> HRESULT {
            let object = Object::from_face(this);
            if object.is_closed() { return RO_E_CLOSED }
            let Kind::Insets(values) = &object.kind else { return E_NOINTERFACE };
            values[$index].store(value.to_bits(), Ordering::Release);
            S_OK
        }
        crate::win64_bridge!(fn $name(This, f32) -> HRESULT);
    }
}

inset_setter!(put_bottom, 0);
inset_setter!(put_left, 1);
inset_setter!(put_right, 2);
inset_setter!(put_top, 3);

#[derive(Clone, Copy)]
enum Value {
    Color(u32),
    Matrix3x2([u32; 6]),
    Matrix4x4([u32; 16]),
    Quaternion([u32; 4]),
    Scalar(f32),
    Vector2(u64),
    Vector3([u32; 3]),
    Vector4([u32; 4]),
    Boolean(u8),
}

unsafe fn insert(this: This, key: usize, value: Value) -> HRESULT {
    let object = Object::from_face(this);
    if object.is_closed() {
        return RO_E_CLOSED;
    }
    let Kind::Properties(map) = &object.kind else {
        return E_NOINTERFACE;
    };
    let Ok(key) = name(key) else {
        return E_INVALIDARG;
    };
    map.lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, value);
    S_OK
}

unsafe fn lookup(this: This, key: usize) -> Result<Option<Value>, HRESULT> {
    let object = Object::from_face(this);
    if object.is_closed() {
        return Err(RO_E_CLOSED);
    }
    let Kind::Properties(map) = &object.kind else {
        return Err(E_NOINTERFACE);
    };
    let key = name(key)?;
    let value = map
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .copied();
    Ok(value)
}

// The two failed CompositionGetValueStatus results are successful queries.
// Do not touch the output value on either NotFound or TypeMismatch.
macro_rules! property {
    ($insert:ident, $get:ident, $kind:ident, $ty:ty, $input:ty, $convert:expr) => {
        unsafe extern "win64" fn $insert(this: This, name: usize, value: $input) -> HRESULT {
            let value = match ($convert)(value) {
                Ok(value) => value,
                Err(hr) => return hr,
            };
            insert(this, name, Value::$kind(value))
        }
        unsafe extern "win64" fn $get(
            this: This,
            key: usize,
            value: *mut $ty,
            status: *mut i32,
        ) -> HRESULT {
            if !writable(value) || !writable(status) {
                return E_POINTER;
            }
            let result = match lookup(this, key) {
                Ok(Some(Value::$kind(v))) => {
                    value.write_unaligned(v);
                    0
                }
                Ok(Some(_)) => 1,
                Ok(None) => 2,
                Err(hr) => return hr,
            };
            status.write_unaligned(result);
            S_OK
        }
    };
}

// Larger numeric structs are passed by reference on Win64.
fn indirect<const N: usize>(ptr: *const [u32; N]) -> Result<[u32; N], HRESULT> {
    if !direct_buffer(ptr as usize, 4 * N, false) {
        return Err(E_POINTER);
    }
    Ok(unsafe { ptr.read_unaligned() })
}

property!(insert_color, try_color, Color, u32, u32, Ok);
property!(
    insert_matrix3,
    try_matrix3,
    Matrix3x2,
    [u32; 6],
    *const [u32; 6],
    indirect
);
property!(
    insert_matrix4,
    try_matrix4,
    Matrix4x4,
    [u32; 16],
    *const [u32; 16],
    indirect
);
property!(
    insert_quat,
    try_quat,
    Quaternion,
    [u32; 4],
    *const [u32; 4],
    indirect
);
property!(insert_scalar, try_scalar, Scalar, f32, f32, Ok);
crate::win64_bridge!(fn insert_scalar(This, usize, f32) -> HRESULT);
property!(insert_vec2, try_vec2, Vector2, u64, u64, Ok);
property!(
    insert_vec3,
    try_vec3,
    Vector3,
    [u32; 3],
    *const [u32; 3],
    indirect
);
property!(
    insert_vec4,
    try_vec4,
    Vector4,
    [u32; 4],
    *const [u32; 4],
    indirect
);
property!(insert_bool, try_bool, Boolean, u8, u8, |v: u8| Ok(
    (v != 0) as u8
));

// Unsupported capabilities still need correctly typed vtable entries, a
// cleared object result, and a closed-state check. Keep the slots disjoint
// where the signatures differ, e.g. CreateScopedBatch takes a 32-bit enum.
unsafe extern "win64" fn unavailable(this: This, out: Out) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    write_null_out(out);
    if Object::from_face(this).is_closed() {
        return RO_E_CLOSED;
    }
    log::warn!("Windows.UI.Composition animation, dispatcher or visual output");
    E_NOTIMPL
}

unsafe extern "win64" fn unavailable_input(this: This, input: usize, out: Out) -> HRESULT {
    if input == 0 {
        if !writable(out) { return E_POINTER }
        write_null_out(out);
        return E_INVALIDARG;
    }
    unavailable(this, out)
}

unsafe extern "win64" fn unavailable_effect(
    this: This,
    effect: *mut c_void,
    properties: *mut c_void,
    out: Out,
) -> HRESULT {
    if properties.is_null() {
        if !writable(out) { return E_POINTER }
        write_null_out(out);
        return E_INVALIDARG;
    }
    unavailable_input(this, effect as usize, out)
}

unsafe extern "win64" fn unavailable_batch(this: This, kind: i32, out: Out) -> HRESULT {
    // Only the SDK animation, effect and infinite-animation bits are defined.
    if kind == 0 || kind & !7 != 0 {
        if !writable(out) { return E_POINTER }
        write_null_out(out);
        return E_INVALIDARG;
    }
    unavailable(this, out)
}

unsafe extern "win64" fn stop_animation(this: This, key: usize) -> HRESULT {
    if Object::from_face(this).is_closed() {
        return RO_E_CLOSED;
    }
    if name(key).is_err() {
        return E_INVALIDARG;
    }
    log::warn!("Windows.UI.Composition animation engine unavailable");
    E_NOTIMPL
}

unsafe extern "win64" fn start_animation(this: This, key: usize, anim: *mut c_void) -> HRESULT {
    if anim.is_null() {
        return E_INVALIDARG;
    }
    stop_animation(this, key)
}

macro_rules! inspectable {
    ($name:ident, $slots:literal $(, $method:expr)* $(,)?) => {
        fn $name() -> *const usize {
            static VTABLE: OnceLock<[usize; $slots]> = OnceLock::new();
            register_vtable_once(&VTABLE, || [
                query as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                get_iids as *const () as usize,
                runtime_name as *const () as usize,
                trust as *const () as usize,
                $($method as *const () as usize,)*
            ])
        }
    };
}

inspectable!(factory_vtable, 7, activate);
inspectable!(closable_vtable, 7, close);
inspectable!(marker_vtable, 6);
inspectable!(
    object_vtable,
    11,
    get_compositor,
    unavailable,
    get_properties,
    start_animation,
    stop_animation
);
inspectable!(brush_vtable, 8, get_color, put_color);
inspectable!(bezier_vtable, 8, get_point::<0>, get_point::<1>);
inspectable!(
    inset_vtable,
    14,
    get_inset::<0>,
    crate::bridge_entry!(put_bottom),
    get_inset::<1>,
    crate::bridge_entry!(put_left),
    get_inset::<2>,
    crate::bridge_entry!(put_right),
    get_inset::<3>,
    crate::bridge_entry!(put_top),
);
inspectable!(
    properties_vtable,
    22,
    insert_color,
    insert_matrix3,
    insert_matrix4,
    insert_quat,
    crate::bridge_entry!(insert_scalar),
    insert_vec2,
    insert_vec3,
    insert_vec4,
    try_color,
    try_matrix3,
    try_matrix4,
    try_quat,
    try_scalar,
    try_vec2,
    try_vec3,
    try_vec4,
);
inspectable!(properties2_vtable, 8, insert_bool, try_bool);
inspectable!(
    compositor_vtable,
    30,
    unavailable, // CreateColorKeyFrameAnimation
    create_brush,
    create_color,
    unavailable, // CreateContainerVisual
    create_bezier,
    unavailable_input,
    unavailable_effect, // CreateEffectFactory
    unavailable,
    unavailable_input, // CreateExpressionAnimation
    create_clip,
    crate::bridge_entry!(create_insets),
    create_linear,
    create_properties,
    unavailable,
    unavailable, // quaternion and scalar keyframes
    unavailable_batch,
    unavailable, // CreateSpriteVisual
    unavailable,
    unavailable_input, // CreateSurfaceBrush
    unavailable,       // CreateTargetForCurrentView
    unavailable,
    unavailable,
    unavailable,       // Vector2/3/4 keyframes
    unavailable_batch, // GetCommitBatch
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::WindowsDeleteString;
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn class_activation_and_tearoffs_share_com_identity_and_closed_state() {
        unsafe {
            let mut ptr = 1usize as *mut c_void;
            let bogus = rust_to_hstring("Windows.UI.Composition.Unknown").unwrap();
            assert_eq!(
                DllGetActivationFactory(bogus, &mut ptr),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(ptr.is_null());
            assert_eq!(WindowsDeleteString(bogus), S_OK);
            assert_eq!(DllGetActivationFactory(1, &mut ptr), E_INVALIDARG);
            assert_eq!(
                DllGetClassObject(&IID_ICompositor, &IID_IUnknown, &mut ptr),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(ptr.is_null());
            assert_eq!(
                DllGetClassObject(&IID_ICompositor, &IID_IUnknown, null_mut()),
                E_POINTER
            );

            let name = rust_to_hstring(COMPOSITOR).unwrap();
            let mut boundary = [0xa5u8; 10];
            let out = boundary.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(DllGetActivationFactory(name, out), S_OK);
            assert_eq!((boundary[0], boundary[9]), (0xa5, 0xa5));
            assert_eq!(WindowsDeleteString(name), S_OK);
            let factory = out.read_unaligned().cast();
            assert_eq!(activate(factory, &mut ptr), S_OK);
            assert_eq!(release(factory), 0);
            let compositor = ptr.cast();
            let mut ids = null_mut();
            let mut count = 0;
            assert_eq!(get_iids(compositor, &mut count, &mut ids), S_OK);
            assert_eq!(count, 2);
            assert_eq!(ids.read_unaligned(), IID_ICompositor);
            assert_eq!(ids.add(1).read_unaligned(), IID_IClosable);
            CoTaskMemFree(ids.cast());
            assert_eq!(create_color(compositor, 0x1234_56ff, &mut ptr), S_OK);
            let brush = ptr.cast();
            assert_eq!(query(brush, &IID_ICompositionObject, &mut ptr), S_OK);
            let object = ptr.cast();
            assert_ne!(brush, object);
            assert_eq!(get_compositor(object, &mut ptr), S_OK);
            assert_eq!(ptr.cast::<Face>(), compositor);
            release(ptr.cast());
            assert_eq!(query(object, &IID_IUnknown, &mut ptr), S_OK);
            assert_eq!(ptr.cast::<Face>(), brush);
            release(ptr.cast());
            let mut color = 0;
            assert_eq!(get_color(brush, &mut color), S_OK);
            assert_eq!(color, 0x1234_56ff);
            assert_eq!(put_color(brush, 0xddee_9900), S_OK);
            assert_eq!(get_color(brush, &mut color), S_OK);
            assert_eq!(color, 0xddee_9900);
            assert_eq!(get_properties(object, &mut ptr), S_OK);
            let props = ptr.cast();
            assert_eq!(get_properties(object, &mut ptr), S_OK);
            assert_eq!(ptr.cast::<Face>(), props);
            release(props);
            assert_eq!(query(compositor, &IID_IClosable, &mut ptr), S_OK);
            assert_eq!(close(ptr.cast()), S_OK);
            release(ptr.cast());
            assert_eq!(get_color(brush, &mut color), RO_E_CLOSED);
            assert_eq!(create_brush(compositor, &mut ptr), RO_E_CLOSED);
            assert!(ptr.is_null());
            assert_eq!(release(object), 1);
            assert_eq!(release(brush), 0);
            assert_eq!(release(props), 0);
            assert_eq!(release(compositor), 0);
        }
    }

    #[test]
    fn property_types_large_values_and_clip_coordinates_survive_win64_layout() {
        unsafe {
            let compositor = Object::create(Kind::Compositor, None);
            let mut ptr = null_mut();
            assert_eq!(create_properties(compositor, &mut ptr), S_OK);
            let set = ptr.cast();
            let key = rust_to_hstring("Rotation").unwrap();
            let mut status = -1;
            let mut value = 54.25;
            assert_eq!(try_scalar(set, key, &mut value, &mut status), S_OK);
            assert_eq!((status, value), (2, 54.25));
            let matrix = [0x5500_aa55u32; 16];
            assert_eq!(insert_matrix4(set, key, &matrix), S_OK);
            assert_eq!(try_scalar(set, key, &mut value, &mut status), S_OK);
            assert_eq!((status, value), (1, 54.25));
            let mut bytes = [0x5a; 66];
            let unaligned = bytes.as_mut_ptr().add(1).cast::<[u32; 16]>();
            assert_eq!(try_matrix4(set, key, unaligned, &mut status), S_OK);
            assert_eq!((status, unaligned.read_unaligned()), (0, matrix));
            assert_eq!((bytes[0], bytes[65]), (0x5a, 0x5a));
            assert_eq!(insert_scalar(set, key, -1.25), S_OK);
            assert_eq!(try_scalar(set, key, &mut value, &mut status), S_OK);
            assert_eq!((status, value), (0, -1.25));
            assert_eq!(insert_vec3(set, key, null_mut()), E_POINTER);
            assert_eq!(insert_bool(set, 0, 1), E_INVALIDARG);
            assert_eq!(WindowsDeleteString(key), S_OK);
            assert_eq!(
                create_insets(compositor, 1.25, -2., 3.5, 4., &mut ptr),
                S_OK
            );
            let clip = ptr.cast();
            assert_eq!(get_inset::<0>(clip, &mut value), S_OK);
            assert_eq!(value, 4.);
            assert_eq!(get_inset::<3>(clip, &mut value), S_OK);
            assert_eq!(value, -2.);
            assert_eq!(put_right(clip, 8.75), S_OK);
            assert_eq!(get_inset::<2>(clip, &mut value), S_OK);
            assert_eq!(value, 8.75);
            assert_eq!(release(set), 0);
            assert_eq!(release(clip), 0);
            assert_eq!(release(compositor), 0);
        }
    }
}
