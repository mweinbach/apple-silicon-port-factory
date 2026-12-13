// Wine 12.0-rc2 dlls/iertutil/uri.c and include/urlmon.idl, adapted to
// native COM objects with shared identity and unaligned Win64 arguments.
// Copyright 2010 Jacek Caban, 2010 Thomas Mullaly, 2026 Zhiyi Zhang.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use std::ptr::{null, null_mut, write_unaligned};

const IID_IUriBuilder: Guid = guid("4221b2e1-8955-46c0-bd5b-de9897565de7");
pub(super) const IID_IUriBuilderFactory: Guid = guid("e982ce48-0b96-440c-bc37-0c869b27a29e");
const USE_ORIGINAL_FLAGS: u32 = 1;

const EDITABLE: [u32; 7] = [
    URI_PROPERTY_FRAGMENT,
    URI_PROPERTY_HOST,
    URI_PROPERTY_PASSWORD,
    URI_PROPERTY_PATH,
    URI_PROPERTY_QUERY,
    URI_PROPERTY_SCHEME_NAME,
    URI_PROPERTY_USER_NAME,
];

type Builder = ComObj<Mutex<BuilderState>>;

#[derive(Default)]
struct BuilderState {
    base: Option<Arc<OwnedComPtr>>,
    original_flags: u32,
    // Each returned LPCWSTR is borrowed until that component is replaced
    // or the builder is reset/released. Keep independent, NUL-terminated
    // allocations so unrelated setters cannot move earlier results.
    values: [Option<Vec<u16>>; URI_PROPERTY_STRING_LAST as usize + 1],
    modified: u32,
    base_port: Option<u32>,
    has_port: BOOL,
    port: u32,
}

impl BuilderState {
    unsafe fn new(base: *mut c_void) -> Result<Self, HRESULT> {
        if base.is_null() {
            return Ok(Self::default());
        }
        let Some(uri) = uri_ops::native(base) else {
            log::warn!("IUriBuilder requires a native URLMON base URI");
            return Err(E_NOTIMPL);
        };
        let mut state = Self {
            original_flags: uri.create_flags,
            base_port: uri.port,
            port: uri.port.unwrap_or(0),
            ..Self::default()
        };
        for prop in EDITABLE {
            state.values[prop as usize] = uri.string_prop(prop).map(strings::to_wide_z);
        }
        com_call_add_ref(base);
        state.base = Some(Arc::new(OwnedComPtr(base)));
        Ok(state)
    }

    fn property(&self, prop: u32) -> Option<String> {
        self.values[prop as usize]
            .as_ref()
            .map(|s| String::from_utf16_lossy(&s[..s.len() - 1]))
    }

    fn replace(&mut self, prop: u32, value: Option<Vec<u16>>) {
        self.values[prop as usize] = value;
        self.modified |= 1 << prop;
    }

    fn assemble(&self, flags: u32) -> Result<ParsedUri, HRESULT> {
        let scheme_name = self.property(URI_PROPERTY_SCHEME_NAME);
        match scheme_name.as_deref() {
            Some(name) if name != "*" && !is_valid_scheme_str(name) => {
                return Err(INET_E_INVALID_URL)
            }
            None if flags & URI_CREATE_ALLOW_RELATIVE == 0 => return Err(INET_E_INVALID_URL),
            _ => {}
        }
        let scheme = scheme_name
            .as_deref()
            .map_or(URL_SCHEME_UNKNOWN, scheme_from_name);
        let known = scheme != URL_SCHEME_UNKNOWN;
        let user_name = self.property(URI_PROPERTY_USER_NAME);
        let password = self.property(URI_PROPERTY_PASSWORD);
        if (scheme == URL_SCHEME_FILE && (user_name.is_some() || password.is_some()))
            || user_name.as_deref().is_some_and(|s| s.contains(':'))
            || [&user_name, &password].into_iter().flatten().any(|s| {
                s.contains(['@', '/', '?', '#'])
                    || (known && (s.contains('\\') || !valid_percent_escapes(s)))
            })
        {
            return Err(INET_E_INVALID_URL);
        }

        let mut host = self.property(URI_PROPERTY_HOST);
        if let Some(name) = &mut host {
            if name.contains(['/', '?', '#', '@']) || (known && name.contains('\\')) {
                return Err(INET_E_INVALID_URL);
            }
            if name.parse::<std::net::Ipv6Addr>().is_ok() {
                *name = format!("[{name}]");
            } else if name.contains(['[', ']'])
                && !name
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .is_some_and(|s| s.parse::<std::net::Ipv6Addr>().is_ok())
            {
                return Err(INET_E_INVALID_URL);
            }
        }
        let explicit_port = if self.modified & (1 << URI_PROPERTY_PORT) == 0 {
            self.base_port
        } else {
            (self.has_port != FALSE).then_some(self.port)
        };
        let has_authority = host.is_some()
            || explicit_port.is_some()
            || (scheme_name.is_some()
                && (user_name.is_some() || password.is_some() || scheme == URL_SCHEME_FILE));

        let mut path = self.property(URI_PROPERTY_PATH).unwrap_or_default();
        let query = self.property(URI_PROPERTY_QUERY);
        let fragment = self.property(URI_PROPERTY_FRAGMENT);
        if path.contains('?')
            || (scheme != URL_SCHEME_FILE && path.contains('#'))
            || (known
                && scheme != URL_SCHEME_FILE
                && (!valid_percent_escapes(&path)
                    || (flags & URI_CREATE_NO_CANONICALIZE != 0 && path.contains('\\'))))
            || (scheme == URL_SCHEME_FILE
                && flags & URI_CREATE_FILE_USE_DOS_PATH != 0
                && path.contains(['<', '>', '"']))
            || query.as_deref().is_some_and(|q| q.contains('#'))
            || (known
                && flags & URI_CREATE_NO_DECODE_EXTRA_INFO == 0
                && [&query, &fragment]
                    .into_iter()
                    .flatten()
                    .any(|s| !valid_percent_escapes(s)))
        {
            return Err(INET_E_INVALID_URL);
        }
        if has_authority
            && !path.starts_with('/')
            && (!path.is_empty()
                || (flags & URI_CREATE_NO_CANONICALIZE == 0 && scheme != URL_SCHEME_WILDCARD))
        {
            path.insert(0, '/');
        }
        let parts = UriComponents {
            scheme_name,
            user_name,
            password,
            host,
            explicit_port,
            path,
            query,
            fragment,
            has_authority,
        };
        let raw = parts.serialize(false);
        Ok(ParsedUri::compose(parts, raw, flags))
    }
}

unsafe extern "win64" fn query_interface(
    this: *mut Builder,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IUriBuilder])
}

unsafe fn return_base(base: Option<Arc<OwnedComPtr>>, out: *mut *mut c_void) -> HRESULT {
    if let Some(ptr) = base {
        com_call_add_ref(ptr.0);
        write_unaligned(out, ptr.0);
    } else {
        write_null_out(out);
    }
    S_OK
}

unsafe fn build(
    this: *mut Builder,
    requested: u32,
    builder_flags: u32,
    encoding_mask: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let state = Builder::inner(this).lock().unwrap();
    if encoding_mask != 0 && (state.base.is_none() || state.modified != 0) {
        log::warn!(
            "IUriBuilder cannot apply encoding mask {encoding_mask:#x} to changed components"
        );
        return E_NOTIMPL;
    }
    let flags = if builder_flags & USE_ORIGINAL_FLAGS != 0 && state.base.is_some() {
        state.original_flags
    } else if conflicting_create_flags(requested) {
        return E_INVALIDARG;
    } else {
        normalized_create_flags(requested)
    };
    if state.modified == 0 && state.base.is_some() && state.original_flags == flags {
        let base = state.base.clone();
        drop(state);
        return return_base(base, out);
    }
    let uri = state.assemble(flags);
    drop(state);
    match uri {
        Ok(parsed) => new_uri(parsed, out),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn create_simple(
    this: *mut Builder,
    encoding_mask: u32,
    _reserved: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    build(this, 0, USE_ORIGINAL_FLAGS, encoding_mask, out)
}

unsafe extern "win64" fn create(
    this: *mut Builder,
    flags: u32,
    encoding_mask: u32,
    _reserved: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if flags == u32::MAX {
        build(this, 0, USE_ORIGINAL_FLAGS, encoding_mask, out)
    } else {
        build(this, flags, 0, encoding_mask, out)
    }
}

unsafe extern "win64" fn create_with_flags(
    this: *mut Builder,
    flags: u32,
    builder_flags: u32,
    encoding_mask: u32,
    _reserved: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    build(this, flags, builder_flags, encoding_mask, out)
}

unsafe extern "win64" fn get_uri(this: *mut Builder, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let base = Builder::inner(this).lock().unwrap().base.clone();
    return_base(base, out)
}

unsafe extern "win64" fn set_uri(this: *mut Builder, base: *mut c_void) -> HRESULT {
    let replacement = match BuilderState::new(base) {
        Ok(state) => state,
        Err(hr) => return hr,
    };
    let mut state = Builder::inner(this).lock().unwrap();
    if state.base.as_ref().map_or(null_mut(), |p| p.0) != base {
        let old = std::mem::replace(&mut *state, replacement);
        drop(state);
        drop(old);
    }
    S_OK
}

unsafe extern "win64" fn get<const P: u32>(
    this: *mut Builder,
    length: *mut u32,
    out: *mut LPCWSTR,
) -> HRESULT {
    if length.is_null() || out.is_null() {
        if !length.is_null() {
            write_unaligned(length, 0);
        }
        if !out.is_null() {
            write_unaligned(out, null());
        }
        return E_POINTER;
    }
    let state = Builder::inner(this).lock().unwrap();
    match &state.values[P as usize] {
        Some(value) => {
            write_unaligned(length, (value.len() - 1) as u32);
            write_unaligned(out, value.as_ptr());
            S_OK
        }
        None => {
            write_unaligned(length, 0);
            write_unaligned(out, null());
            S_FALSE
        }
    }
}

unsafe extern "win64" fn get_port(
    this: *mut Builder,
    has_port: *mut BOOL,
    port: *mut u32,
) -> HRESULT {
    if has_port.is_null() || port.is_null() {
        if !has_port.is_null() {
            write_unaligned(has_port, FALSE);
        }
        if !port.is_null() {
            write_unaligned(port, 0);
        }
        return E_POINTER;
    }
    let state = Builder::inner(this).lock().unwrap();
    write_unaligned(has_port, state.has_port);
    write_unaligned(port, state.port);
    S_OK
}

unsafe extern "win64" fn set<const P: u32>(this: *mut Builder, input: LPCWSTR) -> HRESULT {
    if (P == URI_PROPERTY_HOST && input.is_null())
        || (P == URI_PROPERTY_SCHEME_NAME && (input.is_null() || input.read_unaligned() == 0))
    {
        return E_INVALIDARG;
    }
    // The caller may pass a pointer returned by a getter on this very builder.
    let value = (!input.is_null()).then(|| {
        let mut s = strings::wide_vec_unaligned(input);
        let prefix = match P {
            URI_PROPERTY_FRAGMENT => Some(b'#' as u16),
            URI_PROPERTY_QUERY => Some(b'?' as u16),
            _ => None,
        };
        if let Some(ch) = prefix {
            if s.first() != Some(&ch) {
                s.insert(0, ch);
            }
        }
        s.push(0);
        s
    });
    Builder::inner(this).lock().unwrap().replace(P, value);
    S_OK
}

unsafe extern "win64" fn set_port(this: *mut Builder, has_port: BOOL, port: u32) -> HRESULT {
    let mut state = Builder::inner(this).lock().unwrap();
    state.has_port = has_port;
    state.port = port;
    state.modified |= 1 << URI_PROPERTY_PORT;
    S_OK
}

unsafe extern "win64" fn remove_properties(this: *mut Builder, mask: u32) -> HRESULT {
    // A composite is an accepted flag but does not remove its constituents.
    const ACCEPTED: u32 = (1 << URI_PROPERTY_AUTHORITY)
        | (1 << URI_PROPERTY_DOMAIN)
        | (1 << URI_PROPERTY_EXTENSION)
        | (1 << URI_PROPERTY_FRAGMENT)
        | (1 << URI_PROPERTY_HOST)
        | (1 << URI_PROPERTY_PASSWORD)
        | (1 << URI_PROPERTY_PATH)
        | (1 << URI_PROPERTY_PATH_AND_QUERY)
        | (1 << URI_PROPERTY_QUERY)
        | (1 << URI_PROPERTY_USER_INFO)
        | (1 << URI_PROPERTY_USER_NAME);
    if mask & !ACCEPTED != 0 {
        return E_INVALIDARG;
    }
    let mut state = Builder::inner(this).lock().unwrap();
    for prop in EDITABLE {
        if mask & (1 << prop) != 0 {
            state.replace(prop, None);
        }
    }
    S_OK
}

unsafe extern "win64" fn modified(this: *mut Builder, out: *mut BOOL) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let changed = Builder::inner(this).lock().unwrap().modified != 0;
    write_unaligned(out, BOOL::from(changed));
    S_OK
}

fn builder_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query_interface as *const () as usize,
            com_add_ref::<Mutex<BuilderState>> as *const () as usize,
            com_release::<Mutex<BuilderState>> as *const () as usize,
            create_simple as *const () as usize,
            create as *const () as usize,
            create_with_flags as *const () as usize,
            get_uri as *const () as usize,
            set_uri as *const () as usize,
            get::<URI_PROPERTY_FRAGMENT> as *const () as usize,
            get::<URI_PROPERTY_HOST> as *const () as usize,
            get::<URI_PROPERTY_PASSWORD> as *const () as usize,
            get::<URI_PROPERTY_PATH> as *const () as usize,
            get_port as *const () as usize,
            get::<URI_PROPERTY_QUERY> as *const () as usize,
            get::<URI_PROPERTY_SCHEME_NAME> as *const () as usize,
            get::<URI_PROPERTY_USER_NAME> as *const () as usize,
            set::<URI_PROPERTY_FRAGMENT> as *const () as usize,
            set::<URI_PROPERTY_HOST> as *const () as usize,
            set::<URI_PROPERTY_PASSWORD> as *const () as usize,
            set::<URI_PROPERTY_PATH> as *const () as usize,
            set_port as *const () as usize,
            set::<URI_PROPERTY_QUERY> as *const () as usize,
            set::<URI_PROPERTY_SCHEME_NAME> as *const () as usize,
            set::<URI_PROPERTY_USER_NAME> as *const () as usize,
            remove_properties as *const () as usize,
            modified as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn CreateIUriBuilder(
    base: *mut c_void,
    _flags: u32,
    _reserved: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let state = match BuilderState::new(base) {
        Ok(state) => state,
        Err(hr) => return hr,
    };
    write_unaligned(
        out,
        Builder::new(builder_vtable(), Mutex::new(state)).cast(),
    );
    S_OK
}

// IUriBuilderFactory is a secondary interface of the IUri. Its refcount
// and canonical IUnknown must always be those of the containing object.
unsafe fn factory_owner(this: *mut c_void) -> *mut ComObj<UriInner> {
    let offset = std::mem::offset_of!(ComObj<UriInner>, inner.factory_vtbl);
    this.cast::<u8>().sub(offset).cast()
}

unsafe extern "win64" fn factory_qi(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    uri_qi(factory_owner(this), iid, out)
}

unsafe extern "win64" fn factory_add_ref(this: *mut c_void) -> u32 {
    ComObj::add_ref(factory_owner(this))
}

unsafe extern "win64" fn factory_release(this: *mut c_void) -> u32 {
    ComObj::release(factory_owner(this))
}

unsafe extern "win64" fn factory_create<const INITIALIZED: bool>(
    this: *mut c_void,
    flags: u32,
    reserved: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if flags != 0 || reserved != 0 {
        write_null_out(out);
        return E_INVALIDARG;
    }
    let base = if INITIALIZED {
        factory_owner(this).cast()
    } else {
        null_mut()
    };
    CreateIUriBuilder(base, 0, 0, out)
}

pub(super) fn factory_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            factory_qi as *const () as usize,
            factory_add_ref as *const () as usize,
            factory_release as *const () as usize,
            factory_create::<false> as *const () as usize,
            factory_create::<true> as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn call(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot(obj, slot, args).unwrap() as HRESULT
    }

    unsafe fn uri(s: &str, flags: u32) -> OwnedComPtr {
        let mut out = null_mut();
        assert_eq!(
            CreateUri(strings::to_wide_z(s).as_ptr(), flags, 0, &mut out),
            S_OK
        );
        OwnedComPtr(out)
    }

    unsafe fn builder(uri: *mut c_void) -> OwnedComPtr {
        let mut bytes = [0xabu8; 10];
        let out = bytes.as_mut_ptr().add(1).cast();
        assert_eq!(CreateIUriBuilder(uri, 0, 0, out), S_OK);
        assert_eq!((bytes[0], bytes[9]), (0xab, 0xab));
        OwnedComPtr(out.read_unaligned())
    }

    unsafe fn set_text(obj: *mut c_void, slot: usize, text: &str) {
        let mut bytes = vec![0x11];
        for unit in strings::to_wide_z(text) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(call(obj, slot, &[bytes.as_ptr().add(1) as u64]), S_OK);
    }

    unsafe fn expect_text(obj: *mut c_void, slot: usize, value: Option<&str>) -> LPCWSTR {
        let mut bytes = [0x22u8; 15];
        let length = bytes.as_mut_ptr().add(1).cast::<u32>();
        let out = bytes.as_mut_ptr().add(5).cast::<LPCWSTR>();
        assert_eq!(
            call(obj, slot, &[length as u64, out as u64]),
            if value.is_some() { S_OK } else { S_FALSE }
        );
        assert_eq!(
            length.read_unaligned() as usize,
            value.unwrap_or_default().encode_utf16().count()
        );
        let borrowed = out.read_unaligned();
        assert_eq!(strings::from_wide_opt(borrowed).as_deref(), value);
        assert_eq!((bytes[0], bytes[13]), (0x22, 0x22));
        borrowed
    }

    unsafe fn build_simple(obj: *mut c_void) -> OwnedComPtr {
        let mut out = null_mut::<c_void>();
        assert_eq!(call(obj, 3, &[0, 0, &mut out as *mut _ as u64]), S_OK);
        assert!(!out.is_null());
        OwnedComPtr(out)
    }

    #[test]
    fn factory_and_builder_share_uri_identity_and_reset_only_on_change() {
        unsafe {
            let parent = uri("http://[2001:db8::4]:98/a", 0);
            let mut factory = null_mut();
            assert_eq!(
                com_call_qi(parent.0, &IID_IUriBuilderFactory, &mut factory),
                S_OK
            );
            assert_ne!(factory, parent.0);
            let mut result = null_mut();
            assert_eq!(com_call_qi(factory, &IID_IUnknown, &mut result), S_OK);
            assert_eq!(result, parent.0);
            assert_eq!(com_call_release(result), 2);
            let out = &mut result as *mut _ as u64;
            assert_eq!(call(factory, 4, &[1, 0, out]), E_INVALIDARG);
            assert!(result.is_null());
            assert_eq!(call(factory, 3, &[0, 0, out]), S_OK);
            let empty = OwnedComPtr(result);
            assert_eq!(call(empty.0, 6, &[out]), S_OK);
            assert!(result.is_null());
            assert_eq!(call(factory, 4, &[0, 0, out]), S_OK);
            let initialized = OwnedComPtr(result);
            let obj = initialized.0;
            assert_eq!(com_call_release(factory), 2);
            assert_eq!(com_call_qi(obj, &IID_IUriBuilder, &mut result), S_OK);
            assert_eq!(result, obj);
            assert_eq!(com_call_release(result), 1);
            assert_eq!(call(obj, 6, &[out]), S_OK);
            assert_eq!(result, parent.0);
            assert_eq!(com_call_release(result), 2);
            assert_eq!(build_simple(obj).0, parent.0);
            expect_text(obj, 9, Some("2001:db8::4"));
            let mut changed = -1i32;
            let ptr = &mut changed as *mut _ as u64;
            assert_eq!(call(obj, 25, &[ptr]), S_OK);
            assert_eq!(changed, FALSE);
            set_text(obj, 19, "/next");
            assert_eq!(call(obj, 7, &[parent.0 as u64]), S_OK);
            assert_eq!(call(obj, 25, &[ptr]), S_OK);
            assert_eq!(changed, TRUE);
            expect_text(obj, 11, Some("/next"));
            let next = build_simple(obj);
            let parsed = uri_ops::native(next.0).unwrap();
            assert_eq!(
                parsed.absolute_uri.as_deref(),
                Some("http://[2001:db8::4]:98/next")
            );
            assert_eq!(parsed.string_prop(URI_PROPERTY_HOST), Some("2001:db8::4"));
            assert_eq!(call(obj, 7, &[0]), S_OK);
            assert_eq!(ComObj::<UriInner>::ref_count(parent.0.cast()), 1);
            expect_text(obj, 9, None);
            assert_eq!(call(obj, 25, &[ptr]), S_OK);
            assert_eq!(changed, FALSE);
        }
    }

    #[test]
    fn builder_properties_borrowed_storage_and_canonical_output() {
        unsafe {
            let parent = uri("http://example.com/", 0);
            let b = builder(parent.0);
            drop(parent);
            let obj = b.0;
            let host = expect_text(obj, 9, Some("example.com"));
            expect_text(obj, 8, None);
            set_text(obj, 16, "Fr<|>g");
            set_text(obj, 18, "pass");
            set_text(obj, 19, "a/../page");
            set_text(obj, 21, "q=%78%23");
            set_text(obj, 23, "user");
            expect_text(obj, 8, Some("#Fr<|>g"));
            expect_text(obj, 10, Some("pass"));
            expect_text(obj, 11, Some("a/../page"));
            expect_text(obj, 13, Some("?q=%78%23"));
            expect_text(obj, 14, Some("http"));
            expect_text(obj, 15, Some("user"));
            assert_eq!(host, expect_text(obj, 9, Some("example.com")));
            assert_eq!(call(obj, 17, &[host as u64]), S_OK);
            let created = build_simple(obj);
            let parsed = uri_ops::native(created.0).unwrap();
            assert_eq!(
                parsed.raw_uri,
                "http://user:pass@example.com/a/../page?q=%78%23#Fr<|>g"
            );
            assert_eq!(
                parsed.absolute_uri.as_deref(),
                Some("http://user:pass@example.com/page?q=x%23#Fr%3C%7C%3Eg")
            );
            assert_eq!(
                parsed.display_uri.as_deref(),
                Some("http://example.com/page?q=x%23#Fr%3C%7C%3Eg")
            );
            assert_eq!(parsed.authority.as_deref(), Some("user:pass@example.com"));
            assert_eq!(call(obj, 24, &[1 << URI_PROPERTY_USER_INFO]), S_OK);
            expect_text(obj, 10, Some("pass"));
            assert_eq!(
                call(
                    obj,
                    24,
                    &[(1 << URI_PROPERTY_SCHEME_NAME) | (1 << URI_PROPERTY_PATH)]
                ),
                E_INVALIDARG
            );
            expect_text(obj, 11, Some("a/../page"));
            assert_eq!(
                call(
                    obj,
                    24,
                    &[(1 << URI_PROPERTY_FRAGMENT)
                        | (1 << URI_PROPERTY_PATH)
                        | (1 << URI_PROPERTY_QUERY)
                        | (1 << URI_PROPERTY_USER_NAME)
                        | (1 << URI_PROPERTY_PASSWORD)]
                ),
                S_OK
            );
            let cleared = build_simple(obj);
            assert_eq!(
                uri_ops::native(cleared.0).unwrap().raw_uri,
                "http://example.com/"
            );
            set_text(obj, 16, "");
            expect_text(obj, 8, Some("#"));
        }
    }

    #[test]
    fn builder_ports_and_explicit_flag_precedence() {
        unsafe {
            let base = uri("https://example.com/../test", URI_CREATE_NO_CANONICALIZE);
            let b = builder(base.0);
            let mut raw = [0x93u8; 11];
            let has = raw.as_mut_ptr().add(1).cast::<BOOL>();
            let port = raw.as_mut_ptr().add(5).cast::<u32>();
            let mut result = null_mut::<c_void>();
            let out = &mut result as *mut _ as u64;
            for (slot, args) in [
                (4, vec![u32::MAX as u64, 0, 0, out]),
                (5, vec![0, 1, 0, 0, out]),
            ] {
                assert_eq!(call(b.0, slot, &args), S_OK);
                assert_eq!(result, base.0);
                com_call_release(result);
            }
            assert_eq!(call(b.0, 4, &[0x110, 0, 0, out]), E_INVALIDARG);
            assert!(result.is_null());
            assert_eq!(call(b.0, 12, &[has as u64, port as u64]), S_OK);
            assert_eq!((has.read_unaligned(), port.read_unaligned()), (FALSE, 443));
            assert_eq!(call(b.0, 20, &[122345, 999999]), S_OK);
            assert_eq!(call(b.0, 12, &[has as u64, port as u64]), S_OK);
            assert_eq!(
                (has.read_unaligned(), port.read_unaligned()),
                (122345, 999999)
            );
            assert_eq!((raw[0], raw[9]), (0x93, 0x93));
            assert_eq!(call(b.0, 3, &[1, 0, out]), E_NOTIMPL);
            assert!(result.is_null());
            assert_eq!(call(b.0, 5, &[0, 0, 0, 0, out]), S_OK);
            let changed = OwnedComPtr(result);
            let parsed = uri_ops::native(changed.0).unwrap();
            assert_eq!(
                parsed.absolute_uri.as_deref(),
                Some("https://example.com:999999/test")
            );
            assert_eq!(parsed.port, Some(999999));
            assert_eq!(call(b.0, 20, &[0, 555]), S_OK);
            assert_eq!(call(b.0, 12, &[has as u64, port as u64]), S_OK);
            assert_eq!((has.read_unaligned(), port.read_unaligned()), (FALSE, 555));
            let removed = build_simple(b.0);
            let parsed = uri_ops::native(removed.0).unwrap();
            assert_eq!(
                parsed.absolute_uri.as_deref(),
                Some("https://example.com/../test")
            );
            assert_eq!(parsed.port, Some(443));
        }
    }

    #[test]
    fn empty_builder_rejects_invalid_components_and_clears_outputs() {
        unsafe {
            let b = builder(null_mut());
            let obj = b.0;
            let mut result = obj;
            let out = &mut result as *mut _ as u64;
            assert_eq!(CreateIUriBuilder(obj, 0, 0, &mut result), E_NOTIMPL);
            assert!(result.is_null());
            assert_eq!(CreateIUriBuilder(null_mut(), 0, 0, null_mut()), E_POINTER);
            assert_eq!(call(obj, 3, &[0, 0, out]), INET_E_INVALID_URL);
            assert_eq!(call(obj, 7, &[obj as u64]), E_NOTIMPL);
            assert_eq!(call(obj, 17, &[0]), E_INVALIDARG);
            assert_eq!(call(obj, 22, &[0]), E_INVALIDARG);
            let mut count = 99u32;
            assert_eq!(call(obj, 9, &[&mut count as *mut _ as u64, 0]), E_POINTER);
            assert_eq!(count, 0);
            set_text(obj, 22, "http");
            set_text(obj, 17, "::1");
            let created = build_simple(obj);
            assert_eq!(uri_ops::native(created.0).unwrap().raw_uri, "http://[::1]/");
            for (slot, bad, good) in [
                (22, "bad%schema", "https"),
                (17, "example.com/path", "example.com"),
                (19, "/path?x", "/valid"),
                (21, "query#fragment", "?valid"),
                (18, "pass/invalid", "pass"),
                (23, "user:invalid", "user"),
                (16, "%zz", "#valid"),
                (22, "file", "http"),
            ] {
                set_text(obj, slot, bad);
                result = obj;
                assert_eq!(call(obj, 3, &[0, 0, out]), INET_E_INVALID_URL, "{bad:?}");
                assert!(result.is_null());
                set_text(obj, slot, good);
            }
        }
    }
}
