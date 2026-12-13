//! WinRT property-set factories. ABI from Windows SDK rometadataresolution.h
//! and windows.storage.streams.idl. Microsoft documents the serializer's
//! buffer as transient, even on the same computer across boots. We use a
//! pointer-free, versioned representation shared by local runtime processes.
//! It contains sorted, counted UTF-16 keys and WinRT PropertyType values,
//! preserving the exact little-endian POD bits and array element counts.
//! It is not a persistent or native-Windows interchange format.

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, ComPtr, Guid,
    IID_IAgileObject, IID_IInspectable, IID_IPropertyValue,
};
use crate::misc::combase::{
    checked_hstring,
    interface::{buffer::read_buffer, method, query, ComResult},
    malloc, WindowsDeleteString,
};
use crate::misc::ole32::{new_prop_val, CoTaskMemAlloc, CoTaskMemFree, PropValData};
use crate::misc::oleaut32::marshal::{check, LIMIT};
use crate::misc::windows_storage::create_buffer;
use crate::misc::windows_storage_applicationdata::sets::{self, Values};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::OnceLock;

const IID_SERIALIZER: Guid = guid("6e8ebf1c-ef3d-4376-b20e-5be638aeac77");
const MAGIC: [u8; 4] = *b"PS01";
const NULL: u32 = u32::MAX;
const MAX_ENTRIES: usize = 65536;
const ARRAY: u32 = 1024;
const E_BOUNDS: HRESULT = 0x8000_000bu32 as HRESULT;

fn output<T>(out: *mut T) -> ComResult<()> {
    check(out.cast(), size_of::<T>(), true).map_err(|_| E_POINTER)
}

pub unsafe extern "win64" fn RoCreateNonAgilePropertySet(out: *mut *mut c_void) -> HRESULT {
    if output(out).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(sets::non_agile());
    S_OK
}

struct Serializer;
type Object = ComObj<Serializer>;
unsafe extern "win64" fn qi(this: *mut Object, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[IID_IInspectable, IID_IAgileObject, IID_SERIALIZER],
    )
}

unsafe extern "win64" fn iids(_this: *mut Object, count: *mut u32, out: *mut *mut Guid) -> HRESULT {
    if output(count).is_err() || output(out).is_err() {
        return E_POINTER;
    }
    count.write_unaligned(0);
    out.write_unaligned(null_mut());
    let id = CoTaskMemAlloc(16).cast::<Guid>();
    if id.is_null() {
        return E_OUTOFMEMORY;
    }
    id.write_unaligned(IID_SERIALIZER);
    count.write_unaligned(1);
    out.write_unaligned(id);
    S_OK
}
unsafe extern "win64" fn class_name(_this: *mut Object, out: *mut usize) -> HRESULT {
    if output(out).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    // The SDK publishes this interface through a direct factory export.
    // No activatable class name exists for the implementation.
    E_NOTIMPL
}
unsafe extern "win64" fn trust(_this: *mut Object, out: *mut i32) -> HRESULT {
    if output(out).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    S_OK
}

pub unsafe extern "win64" fn RoCreatePropertySetSerializer(out: *mut *mut c_void) -> HRESULT {
    if output(out).is_err() {
        return E_POINTER;
    }
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            qi as *const () as usize,
            com_add_ref::<Serializer> as *const () as usize,
            com_release::<Serializer> as *const () as usize,
            iids as *const () as usize,
            class_name as *const () as usize,
            trust as *const () as usize,
            serialize as *const () as usize,
            deserialize as *const () as usize,
        ]
    });
    out.write_unaligned(Object::new(table, Serializer).cast());
    S_OK
}

unsafe extern "win64" fn serialize(
    _this: *mut Object,
    set: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if output(out).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let bytes = match encode(set) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    if output(out).is_err() {
        return E_POINTER;
    }
    match create_buffer(bytes.len() as u32, &bytes) {
        Ok(buffer) => {
            out.write_unaligned(buffer);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn deserialize(
    _this: *mut Object,
    set: *mut c_void,
    buffer: *mut c_void,
) -> HRESULT {
    if set.is_null() || buffer.is_null() {
        return E_INVALIDARG;
    }
    let result = read_buffer(buffer)
        .and_then(|bytes| decode(&bytes))
        .and_then(|values| sets::replace(set, values));
    result.err().unwrap_or(S_OK)
}

struct Writer(Vec<u8>);

impl Writer {
    fn reserve(&mut self, bytes: usize) -> ComResult<()> {
        if bytes > LIMIT.saturating_sub(self.0.len()) {
            return Err(E_BOUNDS);
        }
        self.0.try_reserve(bytes).map_err(|_| E_OUTOFMEMORY)
    }
    fn push(&mut self, bytes: &[u8]) -> ComResult<()> {
        self.reserve(bytes.len())?;
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn word(&mut self, value: u32) -> ComResult<()> {
        self.push(&value.to_le_bytes())
    }
    fn string(&mut self, s: &str) -> ComResult<()> {
        let units = s.encode_utf16().count();
        if units > LIMIT / 2 {
            return Err(E_BOUNDS);
        }
        self.word(units as u32)?;
        self.reserve(units * 2)?;
        self.0.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
        Ok(())
    }
    unsafe fn value(&mut self, object: &ComPtr) -> ComResult<()> {
        let value = query(object.as_ptr(), &IID_IPropertyValue)?;
        let mut kind = 0u32;
        get(&value, 6, addr_of_mut!(kind) as u64, 0)?;
        self.word(kind)?;
        if kind == 0 {
            return Ok(());
        }
        let (slot, width) = layout(kind)?;
        if kind < ARRAY {
            let mut raw = [0u64; 2];
            get(&value, slot, raw.as_mut_ptr() as u64, 0)?;
            if kind == 12 {
                self.string(&take_string(raw[0] as usize)?)
            } else {
                let bytes = std::slice::from_raw_parts(raw.as_ptr().cast(), width);
                self.push(bytes)
            }
        } else {
            let mut count = 0u32;
            let mut ptr = null_mut::<u8>();
            get(
                &value,
                slot,
                addr_of_mut!(count) as u64,
                addr_of_mut!(ptr) as u64,
            )?;

            if ptr.is_null() {
                return if count == 0 {
                    self.word(0)
                } else {
                    Err(E_POINTER)
                };
            }
            let extent = malloc::extent(ptr.cast()).ok_or(E_POINTER)?;
            let _owned = Array(ptr);
            let bytes = count as usize * width;
            if bytes > extent || check(ptr, bytes, false).is_err() {
                return Err(E_POINTER);
            }
            let mut result = self.word(count);
            if kind == ARRAY + 12 {
                for i in 0..count as usize {
                    let handle = ptr.cast::<usize>().add(i).read_unaligned();
                    let string = take_string(handle);
                    result = result.and_then(|_| self.string(&string?));
                }
                result
            } else {
                result?;
                self.push(std::slice::from_raw_parts(ptr, bytes))
            }
        }
    }
}

struct Array(*mut u8);
impl Drop for Array {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(self.0.cast()) }
    }
}
unsafe fn take_string(handle: usize) -> ComResult<String> {
    let value = checked_hstring(handle)?;
    WindowsDeleteString(handle);
    Ok(value)
}

unsafe fn get(value: &ComPtr, slot: usize, out: u64, items: u64) -> ComResult<()> {
    let target = method(value.as_ptr(), slot)?;
    let hr =
        crate::call_guest8(target, value.as_usize() as u64, out, items, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 {
        Err(hr)
    } else if hr == S_OK {
        Ok(())
    } else {
        Err(E_FAIL)
    }
}

// IPropertyValue has no scalar Inspectable getter. Guid precedes DateTime
// in its ABI even though it follows TimeSpan in the PropertyType enum.
fn layout(kind: u32) -> ComResult<(usize, usize)> {
    let base = if kind >= ARRAY { kind - ARRAY } else { kind };
    let width = match base {
        1 | 11 => 1,
        2 | 3 | 10 => 2,
        4 | 5 | 8 => 4,
        6 | 7 | 9 | 12 | 14 | 15 | 17 | 18 => 8,
        16 | 19 => 16,
        13 => {
            log::warn!("IPropertySetSerializer does not encode arbitrary IInspectable values");
            return Err(E_NOTIMPL);
        }
        _ => return Err(E_INVALIDARG),
    };

    let scalar = match base {
        1..=12 => 7 + base as usize,
        16 => 20,
        14 => 21,
        15 => 22,
        _ => 6 + base as usize,
    };
    let slot = if kind < ARRAY {
        scalar
    } else if base <= 12 {
        scalar + 18
    } else {
        scalar + 19
    };
    Ok((slot, width))
}

unsafe fn encode(set: *mut c_void) -> ComResult<Vec<u8>> {
    let values = sets::snapshot(set)?;
    if values.len() > MAX_ENTRIES {
        return Err(E_BOUNDS);
    }
    let mut items: Vec<_> = values.into_iter().collect();
    items.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut dest = Writer(Vec::new());
    dest.push(&MAGIC)?;
    dest.word(items.len() as u32)?;
    for (key, value) in items {
        dest.string(&key)?;
        if let Some(object) = value {
            dest.value(&object)?;
        } else {
            dest.word(NULL)?;
        }
    }
    Ok(dest.0)
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> ComResult<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(count).ok_or(E_INVALIDARG)?;
        self.0 = rest;
        Ok(head)
    }
    fn word(&mut self) -> ComResult<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn string(&mut self) -> ComResult<String> {
        let count = self.word()? as usize;
        let bytes = self.take(count * 2)?;
        let chars = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]));
        char::decode_utf16(chars)
            .collect::<Result<String, _>>()
            .map_err(|_| E_INVALIDARG)
    }
    fn value(&mut self) -> ComResult<Option<ComPtr>> {
        let kind = self.word()?;
        if kind == NULL {
            return Ok(None);
        }
        let data = if kind == 0 {
            PropValData::Empty
        } else {
            let (_, width) = layout(kind)?;
            let array = kind >= ARRAY;
            let base = if array { kind - ARRAY } else { kind };
            let count = if array { self.word()? as usize } else { 1 };

            if base == 12 {
                if array {
                    if count > self.0.len() / 4 || count > LIMIT / size_of::<String>() {
                        return Err(E_INVALIDARG);
                    }
                    let mut items = Vec::new();
                    items.try_reserve_exact(count).map_err(|_| E_OUTOFMEMORY)?;
                    for _ in 0..count {
                        items.push(self.string()?);
                    }
                    PropValData::StringArray(items)
                } else {
                    PropValData::String(self.string()?)
                }
            } else {
                let bytes = self.take(count * width)?;
                macro_rules! pod {
                    ($one:ident,$many:ident,$read:expr) => {{
                        let read = $read;
                        if array {
                            PropValData::$many(bytes.chunks_exact(width).map(read).collect())
                        } else {
                            PropValData::$one(read(bytes))
                        }
                    }};
                }
                macro_rules! number {
                    ($one:ident,$many:ident,$type:ty) => {
                        pod!($one, $many, |b: &[u8]| <$type>::from_le_bytes(
                            b.try_into().unwrap()
                        ))
                    };
                }
                match base {
                    1 => number!(UInt8, UInt8Array, u8),
                    2 => number!(Int16, Int16Array, i16),
                    3 => number!(UInt16, UInt16Array, u16),
                    4 => number!(Int32, Int32Array, i32),
                    5 => number!(UInt32, UInt32Array, u32),
                    6 => number!(Int64, Int64Array, i64),
                    7 => number!(UInt64, UInt64Array, u64),
                    8 => number!(Single, SingleArray, f32),
                    9 => number!(Double, DoubleArray, f64),
                    10 => number!(Char16, Char16Array, u16),
                    11 => {
                        if bytes.iter().any(|b| *b > 1) {
                            return Err(E_INVALIDARG);
                        }
                        if array {
                            PropValData::BooleanArray(bytes.to_vec())
                        } else {
                            PropValData::Boolean(bytes[0] != 0)
                        }
                    }
                    14 => number!(DateTime, DateTimeArray, i64),
                    15 => number!(TimeSpan, TimeSpanArray, i64),
                    16 => pod!(Guid, GuidArray, |b: &[u8]| Guid::from_bytes(
                        b.try_into().unwrap()
                    )),

                    17 => pod!(Point, PointArray, point::<2>),
                    18 => pod!(Size, SizeArray, point::<2>),
                    19 => pod!(Rect, RectArray, point::<4>),
                    _ => return Err(E_INVALIDARG),
                }
            }
        };
        let object = unsafe { ComPtr::from_raw(new_prop_val(data)) }.ok_or(E_OUTOFMEMORY)?;
        Ok(Some(object))
    }
}

fn point<const N: usize>(bytes: &[u8]) -> [f32; N] {
    std::array::from_fn(|i| f32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()))
}

fn decode(bytes: &[u8]) -> ComResult<Values> {
    let mut input = Reader(bytes);
    if input.take(4)? != MAGIC {
        return Err(E_INVALIDARG);
    }
    let count = input.word()? as usize;
    if count > MAX_ENTRIES || count > input.0.len() / 8 {
        return Err(E_INVALIDARG);
    }
    let mut values = Values::new();
    values.try_reserve(count).map_err(|_| E_OUTOFMEMORY)?;
    for _ in 0..count {
        let key = input.string()?;
        let value = input.value()?;
        if values.insert(key, value).is_some() {
            return Err(E_INVALIDARG);
        }
    }
    if !input.0.is_empty() {
        return Err(E_INVALIDARG);
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::ole32::{CoInitializeEx, CoUninitialize};

    const IID_MAP: Guid = guid("1b0d3570-0877-5ec2-8a2c-3b9539506aca");
    const WRONG_THREAD: HRESULT = 0x8001_010eu32 as i32;

    unsafe fn object(create: unsafe extern "win64" fn(*mut *mut c_void) -> HRESULT) -> ComPtr {
        let mut raw = [0x55u8; 10];
        let out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(create(out), S_OK);
        assert_eq!((raw[0], raw[9]), (0x55, 0x55));
        ComPtr::from_raw(out.read_unaligned()).unwrap()
    }

    #[test]
    fn non_agile_maps_and_snapshots_follow_the_owner_apartment() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            assert_eq!(RoCreateNonAgilePropertySet(null_mut()), E_POINTER);
            let set = object(RoCreateNonAgilePropertySet);
            let mut unknown = null_mut();
            assert_eq!(
                com_call_qi(set.as_ptr(), &IID_IAgileObject, &mut unknown),
                E_NOINTERFACE
            );
            let map = query(set.as_ptr(), &IID_MAP).unwrap();
            let mut v = null_mut::<c_void>();
            assert_eq!(
                com_call_slot(map.as_ptr(), 9, addr_of_mut!(v) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_qi(v, &IID_IAgileObject, &mut unknown),
                E_NOINTERFACE
            );
            let pair = [map.as_usize(), v as usize];
            std::thread::spawn(move || {
                assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
                for object in pair {
                    let mut size = 42u32;
                    assert_eq!(
                        com_call_slot(object as *mut c_void, 7, addr_of_mut!(size) as u64, 0, 0),
                        WRONG_THREAD
                    );
                    assert_eq!(size, 42);
                }
                CoUninitialize();
            })
            .join()
            .unwrap();
            com_call_release(v);
            drop(map);
            drop(set);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn serializer_preserves_typed_values_and_rejects_malformed_input_atomically() {
        std::thread::spawn(|| unsafe {
            use PropValData as P;
            assert_eq!(RoCreatePropertySetSerializer(null_mut()), E_POINTER);
            assert_eq!(
                crate::lookup("wintypes.dll", "RoCreateNonAgilePropertySet"),
                Some(RoCreateNonAgilePropertySet as *const ())
            );
            let source = object(RoCreateNonAgilePropertySet);
            let target = object(RoCreateNonAgilePropertySet);
            let serializer = object(RoCreatePropertySetSerializer);
            let data = [
                P::Empty,
                P::UInt8(254),
                P::Int16(-12),
                P::UInt16(56565),
                P::Int32(-42),
                P::UInt32(0x8000_0001),
                P::Int64(i64::MIN),
                P::UInt64(u64::MAX),
                P::Single(-0.0),
                P::Double(f64::from_bits(0x7ff8000000000037)),
                P::Char16(0x2603),
                P::Boolean(true),
                P::String("a\0b🦋".into()),
                P::Guid(IID_SERIALIZER),
                P::DateTime(11111),
                P::TimeSpan(-23),
                P::Point([1., 2.]),
                P::Size([3., 4.]),
                P::Rect([5., 6., 7., 8.]),
                P::UInt8Array(vec![0, 254]),
                P::Int16Array(vec![-12, 7]),
                P::UInt16Array(vec![1, 56565]),
                P::Int32Array(vec![-42]),
                P::UInt32Array(vec![0x8000_0001]),
                P::Int64Array(vec![i64::MIN]),
                P::UInt64Array(vec![u64::MAX]),
                P::SingleArray(vec![-0.0]),
                P::DoubleArray(vec![f64::NAN]),
                P::Char16Array(vec![0x2603]),
                P::BooleanArray(vec![1, 0]),
                P::StringArray(vec![String::new(), "a\0b🦋".into()]),
                P::GuidArray(vec![IID_SERIALIZER]),
                P::DateTimeArray(vec![11111]),
                P::TimeSpanArray(vec![-23]),
                P::PointArray(vec![[1., 2.]]),
                P::SizeArray(vec![[3., 4.]]),
                P::RectArray(vec![[5., 6., 7., 8.]]),
            ];
            let mut values = Values::new();
            values.insert("null".into(), None);
            for (i, item) in data.into_iter().enumerate() {
                let value = ComPtr::from_raw(new_prop_val(item)).unwrap();
                let mut wire = Writer(Vec::new());
                assert_eq!(wire.value(&value), Ok(()), "property test row {i}");
                let mut reader = Reader(&wire.0);
                let copy = reader.value().unwrap().unwrap();
                assert!(reader.0.is_empty(), "trailing bytes at row {i}");
                let mut roundtrip = Writer(Vec::new());
                assert_eq!(roundtrip.value(&copy), Ok(()), "re-decoded row {i}");
                assert_eq!(roundtrip.0, wire.0, "wire bytes at row {i}");
                values.insert(format!("entry🦋{i}"), Some(value));
            }
            sets::replace(source.as_ptr(), values).unwrap();
            let mut raw = null_mut();
            assert_eq!(
                serialize(serializer.as_ptr().cast(), source.as_ptr(), &mut raw),
                S_OK
            );
            let buffer = ComPtr::from_raw(raw).unwrap();
            assert_eq!(
                deserialize(serializer.as_ptr().cast(), target.as_ptr(), buffer.as_ptr()),
                S_OK
            );
            let bytes = read_buffer(buffer.as_ptr()).unwrap();
            assert_eq!(encode(target.as_ptr()).unwrap(), bytes);
            assert_eq!(
                com_call_slot(buffer.as_ptr(), 8, bytes.len() as u64 - 1, 0, 0),
                S_OK
            );
            assert_eq!(
                deserialize(serializer.as_ptr().cast(), target.as_ptr(), buffer.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(encode(target.as_ptr()).unwrap(), bytes);
            assert!(decode(b"PS01\xff\xff\xff\xff").is_err());
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert!(decode(&trailing).is_err());
            let fake = [0usize; 1];
            assert_eq!(
                serialize(
                    serializer.as_ptr().cast(),
                    fake.as_ptr().cast_mut().cast(),
                    &mut raw
                ),
                E_NOINTERFACE
            );
            assert!(raw.is_null());
        })
        .join()
        .unwrap();
    }
}
