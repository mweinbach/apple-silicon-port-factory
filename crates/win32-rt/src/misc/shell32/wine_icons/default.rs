//! SHCreateDefaultExtractIcon and the legacy shell icon-list release.
//! Interface order and IIDs from shobjidl.h and shlobj.h. A cache owns
//! its original HICONs, while each successful Extract transfers independent
//! copies to the caller. FreeIconList accepts only tracked DWORD identities.
use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

const IID_INIT: Guid = guid("41ded17d-d6b3-4261-997d-88c60e4b1d58");
const GIL_PERCLASS: u32 = 4;
const OUTPUT_FLAGS: u32 = GIL_SIMULATEDOC
    | GIL_PERINSTANCE
    | GIL_PERCLASS
    | GIL_NOTFILENAME
    | GIL_DONTCACHE
    | GIL_SHIELD
    | GIL_FORCENOSHIELD;

struct Pair {
    large: Icon,
    small: Icon,
}

static OWNED: Mutex<BTreeMap<DWORD, Arc<Pair>>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU32 = AtomicU32::new(1);

struct List(DWORD);
impl List {
    fn new(images: Arc<Pair>) -> Option<Self> {
        // Do not reuse an invalidated token even if a client held it longer
        // than its extractor. A DWORD is deliberately never a host address.
        let id = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()?;
        OWNED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, images);
        Some(Self(id))
    }
    fn images(&self) -> Option<Arc<Pair>> {
        OWNED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.0)
            .cloned()
    }
}
fn release(id: DWORD) -> bool {
    let images = OWNED.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    images.is_some()
}
impl Drop for List {
    fn drop(&mut self) {
        release(self.0);
    }
}

pub unsafe extern "win64" fn FreeIconList(handle: DWORD) {
    if handle != 0 && !release(handle) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    }
}

#[derive(PartialEq)]
struct Request {
    name: String,
    index: i32,
    size: u32,
    large: bool,
    small: bool,
}

#[derive(Default)]
struct Settings {
    flags: u32,
    // Normal, open, shortcut, default.
    locations: [Option<(String, i32)>; 4],
    cache: Option<(Request, List)>,
    generation: u64,
}

impl Settings {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cache = None;
    }
    fn selected(&self, flags: u32) -> Option<&(String, i32)> {
        let choose = if flags & GIL_DEFAULTICON != 0 {
            3
        } else if flags & GIL_FORSHORTCUT != 0 {
            2
        } else if flags & GIL_OPENICON != 0 {
            1
        } else {
            0
        };
        self.locations[choose]
            .as_ref()
            .or(self.locations[0].as_ref())
            .or(self.locations[3].as_ref())
    }
}

#[repr(C)]
struct Defaults {
    wide: *const usize,
    ansi: *const usize,
    settings: Mutex<Settings>,
}
type Object = ComObj<Defaults>;
const WIDE_OFFSET: usize =
    std::mem::offset_of!(Object, inner) + std::mem::offset_of!(Defaults, wide);
const NARROW_OFFSET: usize =
    std::mem::offset_of!(Object, inner) + std::mem::offset_of!(Defaults, ansi);

unsafe fn owner<const OFFSET: usize>(iface: *mut c_void) -> *mut Object {
    if iface.is_null() {
        null_mut()
    } else {
        iface.cast::<u8>().sub(OFFSET).cast()
    }
}
unsafe extern "win64" fn query<const OFFSET: usize>(
    iface: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let this = owner::<OFFSET>(iface);
    if this.is_null() || !accessible(iid, 1, false) {
        return E_POINTER;
    }
    qi_from_table(
        this,
        iid,
        out,
        &[
            (IID_INIT, this.cast()),
            (IID_EXTRACT_W, this.cast::<u8>().add(WIDE_OFFSET).cast()),
            (IID_EXTRACT_A, this.cast::<u8>().add(NARROW_OFFSET).cast()),
        ],
    )
}
unsafe extern "win64" fn add<const OFFSET: usize>(iface: *mut c_void) -> u32 {
    ComObj::add_ref(owner::<OFFSET>(iface))
}
unsafe extern "win64" fn remove<const OFFSET: usize>(iface: *mut c_void) -> u32 {
    ComObj::release(owner::<OFFSET>(iface))
}

unsafe extern "win64" fn flags(this: *mut Object, value: u32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if value & !OUTPUT_FLAGS != 0
        || value & GIL_PERCLASS != 0 && value & GIL_PERINSTANCE != 0
        || value & GIL_SHIELD != 0 && value & GIL_FORCENOSHIELD != 0
    {
        return E_INVALIDARG;
    }
    let mut settings = ComObj::inner(this)
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    settings.flags = value;
    settings.invalidate();
    S_OK
}

unsafe fn assign(this: *mut Object, kind: usize, name: String, index: i32) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if name.is_empty() {
        return E_INVALIDARG;
    }
    let mut settings = ComObj::inner(this)
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    settings.locations[kind] = Some((name, index));
    settings.invalidate();
    S_OK
}

unsafe extern "win64" fn set_key(this: *mut Object, key: HANDLE) -> HRESULT {
    if key.is_null() {
        return E_INVALIDARG;
    }
    let Some(value) = registry_text(key as usize, "DefaultIcon", "") else {
        return super::super::hresult_from_win32(err::ERROR_FILE_NOT_FOUND);
    };
    let Some((name, index)) = split_icon_location(&value) else {
        return E_INVALIDARG;
    };
    assign(this, 0, name.to_owned(), index)
}

unsafe extern "win64" fn set_icon<const KIND: usize>(
    this: *mut Object,
    file: LPCWSTR,
    index: i32,
) -> HRESULT {
    let Some(name) = icon_path(file.cast(), true, 32768) else {
        return E_INVALIDARG;
    };
    assign(this, KIND, name, index)
}

unsafe extern "win64" fn location<const OFFSET: usize>(
    iface: *mut c_void,
    flags: u32,
    name: *mut u8,
    cap: u32,
    index: *mut i32,
    attrs: *mut u32,
) -> HRESULT {
    let this = owner::<OFFSET>(iface);
    if this.is_null() || name.is_null() || !accessible(index, 1, true) || !optional_out(attrs) {
        return E_POINTER;
    }
    let wide = OFFSET == WIDE_OFFSET;
    let settings = ComObj::inner(this)
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some((path, id)) = settings.selected(flags) else {
        return S_FALSE;
    };
    let bytes = path_bytes(path, wide);
    if bytes > cap as usize * (if wide { 2 } else { 1 }) {
        return super::super::hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if outputs_overlap(name, bytes, index, 1)
        || outputs_overlap(name, bytes, attrs, 1)
        || outputs_overlap(index, 1, attrs, 1)
    {
        return E_INVALIDARG;
    }
    if !write_path(name, wide, cap as usize, path) {
        return E_POINTER;
    }
    index.write_unaligned(*id);
    if !attrs.is_null() {
        attrs.write_unaligned(settings.flags);
    }
    S_OK
}

unsafe fn extract_pair(request: &Request, flags: u32) -> Result<Pair, HRESULT> {
    let mut pair = Pair {
        large: Icon::default(),
        small: Icon::default(),
    };
    let hr = SHDefExtractIconW(
        to_wide_z(&request.name).as_ptr(),
        request.index,
        flags,
        if request.large {
            &mut pair.large.0
        } else {
            null_mut()
        },
        if request.small {
            &mut pair.small.0
        } else {
            null_mut()
        },
        request.size,
    );
    if hr != S_OK {
        return Err(hr);
    }
    Ok(pair)
}

unsafe fn copies(pair: &Pair, large: *mut usize, small: *mut usize) -> HRESULT {
    let mut first = Icon::default();
    let mut second = Icon::default();
    if !large.is_null() {
        first.0 = cursor::CopyIcon(pair.large.0);
        if first.0 == 0 {
            return E_FAIL;
        }
    }
    if !small.is_null() {
        second.0 = cursor::CopyIcon(pair.small.0);
        if second.0 == 0 {
            return E_FAIL;
        }
    }
    first.publish(large);
    second.publish(small);
    S_OK
}

unsafe extern "win64" fn extract<const OFFSET: usize>(
    iface: *mut c_void,
    file: *const u8,
    index: u32,
    large: *mut usize,
    small: *mut usize,
    size: u32,
) -> HRESULT {
    let this = owner::<OFFSET>(iface);
    if this.is_null() {
        return E_POINTER;
    }
    if (large.is_null() && small.is_null()) || !separate_outputs(large, small) {
        return E_INVALIDARG;
    }
    let Some(name) = icon_path(file, OFFSET == WIDE_OFFSET, 32768).filter(|s| !s.is_empty()) else {
        return E_INVALIDARG;
    };
    let request = Request {
        name,
        index: index as i32,
        size,
        large: !large.is_null(),
        small: !small.is_null(),
    };
    let state = &ComObj::inner(this).settings;
    let (generation, flags, cached) = {
        let settings = state.lock().unwrap_or_else(|e| e.into_inner());
        let cached = settings
            .cache
            .as_ref()
            .filter(|(entry, _)| entry == &request)
            .and_then(|(_, list)| list.images());
        (settings.generation, settings.flags, cached)
    };
    if let Some(pair) = cached {
        return copies(&pair, large, small);
    }
    // Do not retain file-backed icons whose contents can change on disk.
    let cacheable = flags & GIL_DONTCACHE == 0 && request.name.eq_ignore_ascii_case(&shell_dll());
    let mut pair = match extract_pair(&request, flags) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !cacheable {
        pair.large.publish(large);
        pair.small.publish(small);
        return S_OK;
    }
    let images = Arc::new(pair);
    let Some(list) = List::new(images.clone()) else {
        return E_OUTOFMEMORY;
    };
    let mut settings = state.lock().unwrap_or_else(|e| e.into_inner());
    if settings.generation == generation {
        settings.cache = Some((request, list));
    }
    drop(settings);
    copies(&images, large, small)
}

fn extract_vtbl<const OFFSET: usize>(cell: &'static OnceLock<[usize; 5]>) -> *const usize {
    register_vtable_once(cell, || {
        [
            query::<OFFSET> as *const () as usize,
            add::<OFFSET> as *const () as usize,
            remove::<OFFSET> as *const () as usize,
            location::<OFFSET> as *const () as usize,
            extract::<OFFSET> as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn SHCreateDefaultExtractIcon(
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    static INIT: OnceLock<[usize; 9]> = OnceLock::new();
    static WIDE: OnceLock<[usize; 5]> = OnceLock::new();
    static ANSI: OnceLock<[usize; 5]> = OnceLock::new();
    let vtbl = register_vtable_once(&INIT, || {
        [
            query::<0> as *const () as usize,
            add::<0> as *const () as usize,
            remove::<0> as *const () as usize,
            flags as *const () as usize,
            set_key as *const () as usize,
            set_icon::<0> as *const () as usize,
            set_icon::<1> as *const () as usize,
            set_icon::<2> as *const () as usize,
            set_icon::<3> as *const () as usize,
        ]
    });
    let obj = ComObj::new(
        vtbl,
        Defaults {
            wide: extract_vtbl::<WIDE_OFFSET>(&WIDE),
            ansi: extract_vtbl::<NARROW_OFFSET>(&ANSI),
            settings: Mutex::new(Settings::default()),
        },
    );
    let result = query::<0>(obj.cast(), iid, out);
    ComObj::release(obj);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, IID_IUnknown};
    use crate::teb::{last_error, set_last_error};

    #[test]
    fn default_extractor_retains_typed_locations_and_releases_only_owned_icons() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut init = null_mut();
            assert_eq!(SHCreateDefaultExtractIcon(&IID_INIT, &mut init), S_OK);
            let mut wide = null_mut();
            let mut ansi = null_mut();
            assert_eq!(com_call_qi(init, &IID_EXTRACT_W, &mut wide), S_OK);
            assert_eq!(com_call_qi(wide, &IID_EXTRACT_A, &mut ansi), S_OK);
            let mut identity = null_mut();
            assert_eq!(com_call_qi(ansi, &IID_IUnknown, &mut identity), S_OK);
            assert_eq!(identity, init);
            assert_eq!(com_call_release(identity), 3);
            let path = to_wide_z(&shell_dll());
            let mut output = [0x55u8; MAX_PATH * 2 + 2];
            let address = output.as_mut_ptr().add(1);
            let mut index = -81;
            let mut attrs = 77u32;
            let obj = init.cast::<Object>();
            assert_eq!(
                location::<WIDE_OFFSET>(wide, 0, address, MAX_PATH as u32, &mut index, &mut attrs),
                S_FALSE
            );
            assert_eq!((index, attrs), (-81, 77));
            assert_eq!(flags(obj, GIL_PERINSTANCE | GIL_PERCLASS), E_INVALIDARG);
            assert_eq!(flags(obj, GIL_PERINSTANCE), S_OK);
            assert_eq!(set_icon::<0>(obj, path.as_ptr(), 0), S_OK);
            assert_eq!(set_icon::<1>(obj, path.as_ptr(), -5), S_OK);
            assert_eq!(set_icon::<2>(obj, path.as_ptr(), -4), S_OK);
            assert_eq!(set_icon::<3>(obj, path.as_ptr(), -3), S_OK);
            assert!(location::<WIDE_OFFSET>(wide, 0, address, 1, &mut index, &mut attrs) < 0);
            assert_eq!((index, attrs), (-81, 77));
            assert!(output.iter().all(|b| *b == 0x55));
            for (mode, want) in [
                (0, 0),
                (GIL_OPENICON, -5),
                (GIL_FORSHORTCUT, -4),
                (GIL_DEFAULTICON, -3),
            ] {
                assert_eq!(
                    location::<WIDE_OFFSET>(
                        wide,
                        mode,
                        address,
                        MAX_PATH as u32,
                        &mut index,
                        &mut attrs
                    ),
                    S_OK
                );
                assert_eq!((index, attrs), (want, GIL_PERINSTANCE));
                assert_eq!(crate::strings::from_wide(address.cast()), shell_dll());
            }
            assert_eq!(
                location::<NARROW_OFFSET>(
                    ansi,
                    0,
                    address,
                    MAX_PATH as u32,
                    &mut index,
                    &mut attrs
                ),
                S_OK
            );
            assert_eq!(crate::strings::from_ansi(address), shell_dll());
            assert_eq!((output[0], output[MAX_PATH * 2 + 1]), (0x55, 0x55));
            let mut a = Icon::default();
            let mut b = Icon::default();
            let mut c = Icon::default();
            let size = (16 << 16) | 32;
            assert_eq!(
                extract::<WIDE_OFFSET>(wide, path.as_ptr().cast(), 0, &mut a.0, &mut b.0, size),
                S_OK
            );
            let state = &ComObj::inner(obj).settings;
            let handle = state.lock().unwrap().cache.as_ref().unwrap().1 .0;
            let original = OWNED.lock().unwrap().get(&handle).unwrap().large.0;
            assert_ne!(original, a.0);
            FreeIconList(handle);
            assert!(cursor::icon_frame(original).is_none());
            assert!(cursor::icon_frame(a.0).is_some() && cursor::icon_frame(b.0).is_some());
            set_last_error(41);
            FreeIconList(0);
            assert_eq!(last_error(), 41);
            FreeIconList(handle);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                extract::<NARROW_OFFSET>(ansi, address, 0, &mut c.0, null_mut(), size),
                S_OK
            );
            let second = state.lock().unwrap().cache.as_ref().unwrap().1 .0;
            assert_ne!(second, handle);
            assert_eq!(com_call_release(ansi), 2);
            assert_eq!(com_call_release(wide), 1);
            assert_eq!(com_call_release(init), 0);
            assert!(!OWNED.lock().unwrap().contains_key(&second));
            assert!(cursor::icon_frame(c.0).is_some());
        }
    }
}
