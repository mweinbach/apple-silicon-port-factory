//! ITnef message properties. MS-OXTNEF §§2.1.2–2.1.3 describe the stream,
//! little-endian attributes and padded encapsulated property records.
//! This implementation handles single-valued, unnamed message properties,
//! and fails closed on unsupported attachment or recipient operations.

use super::mailbox::{ansi, readable};
use super::values::{self as v, out, Property, Result, CORRUPT};
use super::*;
use crate::com::ComPtr;
use std::collections::BTreeMap;

const SIGNATURE: u32 = 0x223e_9f78;
const VERSION: u32 = 0x0008_9006;
const CODEPAGE: u32 = 0x0006_9007;
const MESSAGE_PROPS: u32 = 0x0006_9003;
const SUBJECT: u32 = 0x0001_8004;
const BODY: u32 = 0x0002_800c;
const PR_SUBJECT_A: u32 = 0x0037_001e;
const PR_BODY_A: u32 = 0x1000_001e;
const TNEF_ENCODE: u32 = 2;
const PURE: u32 = 0x0001_0000;
const COMPATIBILITY: u32 = 0x0002_0000;
const BEST_DATA: u32 = 0x0004_0000;
const INCLUDE: u32 = 1;
const EXCLUDE: u32 = 2;
const MESSAGE_ONLY: u32 = 8;
const IID_ITNEF: Guid = guid("00020319-0000-0000-c000-000000000046");

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(CORRUPT)?;
        self.0 = tail;
        Ok(head)
    }
    fn word(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn dword(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}

fn checksum(raw: &[u8]) -> u16 {
    raw.iter().fold(0u16, |sum, &b| sum.wrapping_add(b as u16))
}

fn walk(raw: &[u8], mut visit: impl FnMut(u8, u32, &[u8]) -> Result<()>) -> Result<u16> {
    let mut r = Reader(raw);
    if r.dword()? != SIGNATURE {
        return Err(CORRUPT);
    }
    let key = r.word()?;
    while !r.0.is_empty() {
        let level = r.take(1)?[0];
        if !matches!(level, 1 | 2) {
            return Err(CORRUPT);
        }
        let kind = r.dword()?;
        let len = r.dword()? as usize;
        let data = r.take(len)?;
        if r.word()? != checksum(data) {
            return Err(CORRUPT);
        }
        visit(level, kind, data)?;
    }
    Ok(key)
}

fn codepage(raw: &[u8]) -> Result<(u32, u32)> {
    let mut pages = None;
    walk(raw, |level, kind, data| {
        if level == 1 && kind == CODEPAGE {
            if data.len() != 8 || pages.is_some() {
                return Err(CORRUPT);
            }
            let mut r = Reader(data);
            pages = Some((r.dword()?, r.dword()?));
        }
        Ok(())
    })?;
    Ok(pages.unwrap_or((437, 0)))
}

pub(crate) unsafe extern "win64" fn GetTnefStreamCodepage(
    stream: LPVOID,
    page: *mut u32,
    subpage: *mut u32,
) -> HRESULT {
    if !out(page) || !out(subpage) || stream.is_null() {
        return E_INVALIDARG;
    }
    let position = match v::seek(stream, 0, 1) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if let Err(e) = v::seek(stream, 0, 0) {
        return e;
    }
    let result = v::read_stream(stream).and_then(|raw| codepage(&raw));
    if let Err(e) = v::seek(stream, position as i64, 0) {
        return e;
    }
    match result {
        Ok((cp, sub)) => {
            ptr::write_unaligned(page, cp);
            ptr::write_unaligned(subpage, sub);
            S_OK
        }
        Err(e) => e,
    }
}

fn attr(bytes: &mut Vec<u8>, tag: u32, payload: &[u8]) -> Result<()> {
    if bytes.len() + 11 + payload.len() > v::LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    bytes
        .try_reserve(11 + payload.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    bytes.push(1);
    bytes.extend_from_slice(&tag.to_le_bytes());
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes.extend_from_slice(&checksum(payload).to_le_bytes());
    Ok(())
}

type Props = BTreeMap<u32, Property>;

fn supported(tag: u32) -> Result<()> {
    if prop_id(tag) >= 0x8000 || prop_type(tag) == PT_ERROR {
        return Err(MAPI_E_NO_SUPPORT);
    }
    v::fixed(prop_type(tag))?;
    Ok(())
}

fn encode(props: &Props, key: u16, pure: bool) -> Result<Vec<u8>> {
    let mut bytes = SIGNATURE.to_le_bytes().to_vec();
    bytes.extend_from_slice(&key.to_le_bytes());
    attr(&mut bytes, VERSION, &0x0001_0000u32.to_le_bytes())?;
    attr(&mut bytes, CODEPAGE, &1252u64.to_le_bytes())?;
    let mut encapsulated = vec![0; 4];
    let mut count = 0u32;
    for p in props.values() {
        supported(p.tag)?;
        if !pure && matches!(p.tag, PR_SUBJECT_A | PR_BODY_A) {
            attr(
                &mut bytes,
                if p.tag == PR_SUBJECT_A { SUBJECT } else { BODY },
                &p.data,
            )?;
            continue;
        }
        if encapsulated.len() + p.data.len() + 15 > v::LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        encapsulated.extend_from_slice(&p.tag.to_le_bytes());
        if v::fixed(prop_type(p.tag))?.is_none() {
            encapsulated.extend_from_slice(&1u32.to_le_bytes());
            encapsulated.extend_from_slice(&(p.data.len() as u32).to_le_bytes());
        }
        encapsulated.extend_from_slice(&p.data);
        while encapsulated.len() % 4 != 0 {
            encapsulated.push(0);
        }
        count += 1;
    }
    if count != 0 {
        encapsulated[..4].copy_from_slice(&count.to_le_bytes());
        attr(&mut bytes, MESSAGE_PROPS, &encapsulated)?;
    }
    Ok(bytes)
}

fn decode_props(data: &[u8], props: &mut Props) -> Result<()> {
    let mut r = Reader(data);
    let count = r.dword()?;
    if count > 65535 {
        return Err(CORRUPT);
    }
    for _ in 0..count {
        let tag = r.dword()?;
        supported(tag)?;
        let len = if let Some(n) = v::fixed(prop_type(tag))? {
            n
        } else {
            if r.dword()? != 1 {
                return Err(CORRUPT);
            }
            r.dword()? as usize
        };
        let p = Property::new(tag, r.take(len)?)?;
        r.take((4 - len % 4) % 4)?;
        props.insert(prop_id(tag), p);
    }
    if !r.0.is_empty() {
        return Err(CORRUPT);
    }
    Ok(())
}

fn decode(raw: &[u8], message_only: bool) -> Result<(Props, u16)> {
    let mut props = Props::new();
    let key = walk(raw, |level, kind, data| {
        if level == 2 {
            return if message_only {
                Ok(())
            } else {
                Err(MAPI_E_NO_SUPPORT)
            };
        }
        match kind {
            VERSION if data.len() == 4 => (),
            CODEPAGE if data.len() == 8 => (),
            VERSION | CODEPAGE => return Err(CORRUPT),
            SUBJECT | BODY => {
                let tag = if kind == SUBJECT {
                    PR_SUBJECT_A
                } else {
                    PR_BODY_A
                };
                let mut contents = data.to_vec();
                if !contents.ends_with(&[0]) {
                    contents.push(0);
                }
                props.insert(prop_id(tag), Property::new(tag, contents)?);
            }
            MESSAGE_PROPS => decode_props(data, &mut props)?,
            _ => return Err(MAPI_E_NO_SUPPORT),
        }
        Ok(())
    })?;
    Ok((props, key))
}

#[derive(Clone)]
struct Selection {
    flags: u32,
    tags: Vec<u32>,
}
impl Selection {
    unsafe fn new(flags: u32, tags: *const SPropTagArray) -> Result<Self> {
        if flags & !(INCLUDE | EXCLUDE | MESSAGE_ONLY) != 0 {
            return Err(MAPI_E_NO_SUPPORT);
        }
        if !matches!(flags & 3, INCLUDE | EXCLUDE) {
            return Err(E_INVALIDARG);
        }
        let tags = if tags.is_null() {
            Vec::new()
        } else {
            v::tags(tags)?
        };
        Ok(Self { flags, tags })
    }
    fn picks(&self, tag: u32) -> bool {
        let present = self
            .tags
            .iter()
            .any(|&t| t == tag || (prop_type(t) == PT_UNSPECIFIED && prop_id(t) == prop_id(tag)));
        present == (self.flags & INCLUDE != 0)
    }
}

#[derive(Clone, Default)]
struct Plan {
    selections: Vec<Selection>,
    overrides: Props,
}

struct Tnef {
    stream: ComPtr,
    message: ComPtr,
    _support: Option<ComPtr>,
    _address_book: Option<ComPtr>,
    flags: u32,
    key: u16,
    // None while processing guest COM calls and after successful Finish.
    plan: Mutex<Option<Plan>>,
}

impl Drop for Tnef {
    fn drop(&mut self) {
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Tnef {
    fn queue(&self, edit: impl FnOnce(&mut Plan)) -> HRESULT {
        let mut guard = self.plan.lock().unwrap_or_else(|e| e.into_inner());
        let Some(plan) = guard.as_mut() else {
            return MAPI_E_CALL_FAILED;
        };
        edit(plan);
        S_OK
    }
    unsafe fn process(&self, plan: &Plan) -> Result<u16> {
        let stream = self.stream.as_ptr();
        let message = self.message.as_ptr();
        if self.flags & TNEF_ENCODE != 0 {
            let mut props = Props::new();
            for selection in &plan.selections {
                let tags = if selection.flags & INCLUDE != 0 {
                    selection.tags.clone()
                } else {
                    v::read_tags(message)?
                };
                for tag in tags {
                    if !selection.picks(tag) || plan.overrides.contains_key(&prop_id(tag)) {
                        continue;
                    }
                    let p = v::read_prop(message, tag)?;
                    props.insert(prop_id(p.tag), p);
                }
            }
            props.extend(plan.overrides.clone());
            let raw = encode(&props, self.key, self.flags & PURE != 0)?;
            v::write_stream(stream, &raw)?;
            Ok(self.key)
        } else {
            let raw = v::read_stream(stream)?;
            let message_only = !plan.selections.is_empty()
                && plan.selections.iter().all(|s| s.flags & MESSAGE_ONLY != 0);
            let (props, key) = decode(&raw, message_only)?;
            let selected: Vec<_> = props
                .into_values()
                .filter(|p| {
                    plan.selections.is_empty() || plan.selections.iter().any(|s| s.picks(p.tag))
                })
                .collect();
            v::set_props(message, &selected)?;
            Ok(key)
        }
    }
}

type This = *mut ComObj<Tnef>;

unsafe extern "win64" fn query(this: This, iid: *const Guid, result: *mut LPVOID) -> HRESULT {
    if !out(result) {
        return E_POINTER;
    }
    write_null_out(result);
    if !readable(iid) {
        return E_INVALIDARG;
    }
    let g = ptr::read_unaligned(iid);
    if g != IID_IUnknown && g != IID_ITNEF {
        return E_NOINTERFACE;
    }
    ComObj::add_ref(this);
    ptr::write_unaligned(result, this.cast());
    S_OK
}

unsafe extern "win64" fn add_ref(this: This) -> u32 {
    ComObj::add_ref(this)
}
unsafe extern "win64" fn release(this: This) -> u32 {
    ComObj::release(this)
}

unsafe extern "win64" fn add(
    this: This,
    flags: u32,
    elem: u32,
    data: LPVOID,
    tags: *const SPropTagArray,
) -> HRESULT {
    let inner = ComObj::inner(this);
    if inner.flags & TNEF_ENCODE == 0 || elem != 0 || !data.is_null() {
        return MAPI_E_NO_SUPPORT;
    }
    match Selection::new(flags, tags) {
        Err(e) => e,
        Ok(s) => inner.queue(|plan| plan.selections.push(s)),
    }
}

unsafe extern "win64" fn extract(
    this: This,
    flags: u32,
    tags: *const SPropTagArray,
    problems: *mut LPVOID,
) -> HRESULT {
    let inner = ComObj::inner(this);
    if inner.flags & TNEF_ENCODE != 0 {
        return MAPI_E_NO_SUPPORT;
    }
    if !problems.is_null() && !out(problems) {
        return E_INVALIDARG;
    }
    let selection = match Selection::new(flags, tags) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let hr = inner.queue(|plan| plan.selections.push(selection));
    if hr == S_OK {
        write_null_out(problems);
    }
    hr
}

unsafe extern "win64" fn finish(
    this: This,
    flags: u32,
    key: *mut u16,
    problems: *mut LPVOID,
) -> HRESULT {
    if flags != 0 || (!key.is_null() && !out(key)) || (!problems.is_null() && !out(problems)) {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let Some(plan) = inner.plan.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return MAPI_E_CALL_FAILED;
    };
    match inner.process(&plan) {
        Ok(k) => {
            if !key.is_null() {
                ptr::write_unaligned(key, k);
            }
            write_null_out(problems);
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "win64" fn set(
    this: This,
    flags: u32,
    elem: u32,
    count: u32,
    props: *const SPropValue,
) -> HRESULT {
    let inner = ComObj::inner(this);
    if inner.flags & TNEF_ENCODE == 0 || flags != 0 || elem != 0 {
        return MAPI_E_NO_SUPPORT;
    }
    let input = match Property::array(props, count) {
        Ok(p) => p,
        Err(e) => return e,
    };
    for p in &input {
        if let Err(e) = supported(p.tag) {
            return e;
        }
    }
    inner.queue(|plan| {
        for p in input {
            plan.overrides.insert(prop_id(p.tag), p);
        }
    })
}

unsafe extern "win64" fn tagged_body(
    _this: This,
    _message: LPVOID,
    _flags: u32,
    result: *mut LPVOID,
) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    write_null_out(result);
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn recipients(_this: This, _flags: u32, _table: LPVOID) -> HRESULT {
    MAPI_E_NO_SUPPORT
}
unsafe extern "win64" fn component(
    _this: This,
    _flags: u32,
    _id: u32,
    _tags: *const SPropTagArray,
    _props: *const SPropValue,
    _list: *const SPropTagArray,
    _problems: *mut LPVOID,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

fn table() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            add as *const () as usize,
            extract as *const () as usize,
            finish as *const () as usize,
            tagged_body as *const () as usize,
            set as *const () as usize,
            recipients as *const () as usize,
            component as *const () as usize,
        ]
    })
}

unsafe fn open(
    support: LPVOID,
    stream: LPVOID,
    name: LPCSTR,
    flags: u32,
    message: LPVOID,
    key: u16,
    book: LPVOID,
    result: *mut LPVOID,
) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    write_null_out(result);
    if stream.is_null()
        || message.is_null()
        || (flags & (PURE | COMPATIBILITY | BEST_DATA)).count_ones() > 1
    {
        return E_INVALIDARG;
    }
    if flags & !(TNEF_ENCODE | PURE | COMPATIBILITY | BEST_DATA) != 0 {
        return MAPI_E_NO_SUPPORT;
    }
    if flags & TNEF_ENCODE != 0 {
        let Some(name) = ansi(name) else {
            return E_INVALIDARG;
        };
        if name.is_empty() || name.iter().any(|c| *c < 32 || b"[]:<>\"/\\|?*".contains(c)) {
            return E_INVALIDARG;
        }
    }
    let required = |p| v::retain(p).map_err(|_| E_INVALIDARG);
    let optional = |p: LPVOID| {
        if p.is_null() {
            Ok(None)
        } else {
            required(p).map(Some)
        }
    };
    let build = || {
        Ok::<_, HRESULT>(Tnef {
            stream: required(stream)?,
            message: required(message)?,
            _support: optional(support)?,
            _address_book: optional(book)?,
            flags,
            key,
            plan: Mutex::new(Some(Plan::default())),
        })
    };
    let inner = match build() {
        Ok(v) => v,
        Err(e) => return e,
    };
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(table(), inner);
    ptr::write_unaligned(result, obj.cast());
    S_OK
}

pub(crate) unsafe extern "win64" fn OpenTnefStream(
    support: LPVOID,
    stream: LPVOID,
    name: LPCSTR,
    flags: u32,
    message: LPVOID,
    key: u16,
    result: *mut LPVOID,
) -> HRESULT {
    open(
        support,
        stream,
        name,
        flags,
        message,
        key,
        ptr::null_mut(),
        result,
    )
}

pub(crate) unsafe extern "win64" fn OpenTnefStreamEx(
    support: LPVOID,
    stream: LPVOID,
    name: LPCSTR,
    flags: u32,
    message: LPVOID,
    key: u16,
    book: LPVOID,
    result: *mut LPVOID,
) -> HRESULT {
    if (book.is_null() && support.is_null()) || (flags & TNEF_ENCODE != 0 && key == 0) {
        if out(result) {
            write_null_out(result);
        }
        return E_INVALIDARG;
    }
    open(support, stream, name, flags, message, key, book, result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_padding_and_downlevel_fields() {
        let mut props = Props::new();
        for p in [
            Property::new(PR_SUBJECT_A, b"Hi\0".to_vec()).unwrap(),
            Property::new(PR_BODY_A, b"body\0".to_vec()).unwrap(),
            Property::new(0x0e07_0003, 0x12345678u32.to_le_bytes().to_vec()).unwrap(),
            Property::new(0x3001_001f, vec![65, 0, 0, 0]).unwrap(),
            Property::new(0x0fff_0102, vec![3, 1, 4]).unwrap(),
        ] {
            props.insert(prop_id(p.tag), p);
        }
        for pure in [true, false] {
            let raw = encode(&props, 0x1234, pure).unwrap();
            assert_eq!(codepage(&raw).unwrap(), (1252, 0));
            assert_eq!(decode(&raw, false).unwrap(), (props.clone(), 0x1234));
            assert_eq!(raw.windows(5).any(|v| v == [1, 4, 128, 1, 0]), !pure);
            let mut damaged = raw.clone();
            *damaged.last_mut().unwrap() ^= 1;
            assert_eq!(decode(&damaged, false), Err(CORRUPT));
            assert_eq!(codepage(&raw[..raw.len() - 1]), Err(CORRUPT));
        }
    }

    #[test]
    fn rejects_malformed_and_unsupported_streams() {
        let mut raw = vec![0x78, 0x9f, 0x3e, 0x22, 1, 0];
        assert_eq!(codepage(&raw), Ok((437, 0)));
        assert_eq!(codepage(&raw[..5]), Err(CORRUPT));
        attr(&mut raw, CODEPAGE, &[0xe9, 0xfd, 0, 0, 8, 0, 0, 0]).unwrap();
        assert_eq!(codepage(&raw), Ok((65001, 8)));
        let mut bad = raw.clone();
        bad[11..15].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(codepage(&bad), Err(CORRUPT));
        let mut malformed = Vec::new();
        for d in [1u32, 0x1000_001f, 1, 2, 0x41] {
            malformed.extend_from_slice(&d.to_le_bytes());
        }
        attr(&mut raw, MESSAGE_PROPS, &malformed).unwrap();
        assert_eq!(decode(&raw, false), Err(CORRUPT));
        assert_eq!(supported(0x8000_0003), Err(MAPI_E_NO_SUPPORT));
        assert_eq!(supported(0x3001_101e), Err(MAPI_E_NO_SUPPORT));
    }
}
