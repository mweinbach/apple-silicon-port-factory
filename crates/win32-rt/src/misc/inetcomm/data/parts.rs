//! Offline, immutable multipart message views. MIME framing follows RFC 2046
//! §5.1.1. The Win64 ABI, depth-first body order, counts (including the parent)
//! and all non-multipart leaves returned by GetAttachments follow Wine 12.0-rc2
//! include/mimeole.idl and dlls/inetcomm/{mimeole.c,tests/mimeole.c}.
//! Copyright 2006–2007 Robert Shearman and 2007 Huw Davies for CodeWeavers,
//! LGPL-2.1-or-later. No content location is opened or resolved.

use super::*;

pub(in super::super) const STG_E_ACCESSDENIED: HRESULT = 0x80030005u32 as HRESULT;
pub(super) const MIME_E_BOUNDARY_MISMATCH: HRESULT = 0x800cce04u32 as HRESULT;

// These are implementation limits for eager in-memory reads. Nested entities
// share the original payload. Bound both the number of objects and work spent
// rescanning enclosing entities, even for adversarially deep messages.
pub(super) const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 16;
const MAX_PARTS: usize = 256;
const MAX_HEADER_BYTES: usize = 2 * strings::DEFAULT_MAX_STR_LEN;
const MAX_ENTRIES: usize = 16 * 1024;
const MAX_SCAN: usize = 4 * MAX_MESSAGE;
const ROOT: u32 = 1;

// A multipart snapshot owns every child. Bound child COM interfaces can outlive
// the message without a parent pointer, retaining only their byte window.
#[derive(Default)]
pub(in super::super) enum Membership {
    #[default]
    Free,
    Root(Arc<Parts>),
    Child,
}

impl Membership {
    pub(in super::super) fn check_write(&self) -> Result<(), HRESULT> {
        if matches!(self, Self::Free) {
            return Ok(());
        }
        log::warn!("inetcomm loaded multipart bodies support read-only access");
        Err(STG_E_ACCESSDENIED)
    }
}

struct Part {
    handle: u32,
    parent: u32,
    depth: usize,
    body: Body,
}

// Native IMimeBody lifetime uses atomic COM references. Once published,
// this private reference holds a read-only body under its existing mutex.
unsafe impl Send for Part {}
unsafe impl Sync for Part {}

impl Drop for Part {
    fn drop(&mut self) {
        unsafe {
            ComObj::release(self.body);
        }
    }
}

#[derive(Default)]
pub(in super::super) struct Parts(Vec<Part>);

struct Builder {
    bytes: Arc<Vec<u8>>,
    parts: Parts,
    base: DWORD,
    header_bytes: usize,
    fields: usize,
    scanned: usize,
}

fn boundary(content_type: &str, encoding: DWORD) -> Result<Option<String>, HRESULT> {
    let media = properties::without_comments(parameters::primary(content_type));
    let (primary, subtype) = media.split_once('/').unwrap_or((&media, ""));
    if !primary.trim().eq_ignore_ascii_case("multipart") {
        return Ok(None);
    }
    if !parameters::token(subtype.trim()) {
        return Err(MIME_E_INVALID_HEADER_NAME);
    }
    if !matches!(encoding, IET_7BIT | IET_8BIT | IET_BINARY) {
        return Err(MIME_E_INVALID_ENCTYPE);
    }
    let mut params = parameters::pairs(content_type)
        .filter_map(|(key, value)| key.eq_ignore_ascii_case("boundary").then_some(value));
    let value = params.next().ok_or(MIME_E_BOUNDARY_MISMATCH)?;
    if params.next().is_some()
        || !(1..=70).contains(&value.len())
        || value.ends_with(' ')
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"'()+_,-./:=? ".contains(&b))
    {
        return Err(MIME_E_BOUNDARY_MISMATCH);
    }
    Ok(Some(format!("--{value}")))
}

struct Range {
    marker: usize,
    headers: usize,
    end: usize,
}

// The CRLF immediately preceding a delimiter belongs to the delimiter.
// Recognize an exact delimiter line (plus optional linear whitespace), never
// an embedded match in base64, a filename, preamble or binary payload.
fn ranges(
    bytes: &[u8],
    base: usize,
    marker: &[u8],
    remaining: usize,
) -> Result<Vec<Range>, HRESULT> {
    let mut current = None;
    let mut parts = Vec::new();
    let mut offset = 0;
    for raw in bytes.split_inclusive(|b| *b == b'\n') {
        let start = offset;
        offset += raw.len();
        if start != 0 && (start < 2 || &bytes[start - 2..start] != b"\r\n") {
            continue;
        }
        let Some(after) = raw.strip_prefix(marker) else {
            continue;
        };
        let closed = after.starts_with(b"--");
        let tail = if closed { &after[2..] } else { after };
        let tail = if let Some(trimmed) = tail.strip_suffix(b"\r\n") {
            trimmed
        } else if closed && offset == bytes.len() {
            tail
        } else {
            continue;
        };
        if !tail.iter().all(|b| matches!(b, b' ' | b'\t')) {
            continue;
        }
        if let Some((marker, headers)) = current.take() {
            let end = base + start - 2;
            if headers > end {
                return Err(MIME_E_BOUNDARY_MISMATCH);
            }
            if parts.len() >= remaining {
                return Err(E_OUTOFMEMORY);
            }
            parts.push(Range {
                marker,
                headers,
                end,
            });
        }
        if closed {
            return if parts.is_empty() {
                Err(MIME_E_BOUNDARY_MISMATCH)
            } else {
                Ok(parts)
            };
        }
        current = Some((base + start, base + offset));
    }
    Err(MIME_E_BOUNDARY_MISMATCH)
}

fn header_block(input: &[u8]) -> Result<(&[u8], usize), HRESULT> {
    if input.is_empty() {
        return Ok((&[], 0));
    }
    if input.starts_with(b"\r\n") {
        return Ok((&[], 2));
    }
    let bounded = &input[..input.len().min(strings::DEFAULT_MAX_STR_LEN)];
    let Some(index) = bounded.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if bounded.len() != input.len() {
            Err(MIME_E_BUFFER_TOO_SMALL)
        } else {
            Err(MIME_E_INVALID_HEADER_NAME)
        };
    };
    Ok((&input[..index + 2], index + 4))
}

fn next_handle() -> Result<u32, HRESULT> {
    // Keep DWORD cursor values unique across loaded snapshots and messages.
    // Never recycle a stale handle or use either HBODY_ROOT representation.
    static NEXT: AtomicU32 = AtomicU32::new(ROOT + 1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| E_OUTOFMEMORY)
}

impl Builder {
    fn descend(
        &mut self,
        parent: u32,
        depth: usize,
        start: usize,
        end: usize,
        marker: &str,
    ) -> Result<(), HRESULT> {
        if depth > MAX_DEPTH || self.parts.0.len() >= MAX_PARTS {
            return Err(E_OUTOFMEMORY);
        }
        self.scanned += end - start;
        if self.scanned > MAX_SCAN {
            return Err(E_OUTOFMEMORY);
        }
        let children = ranges(
            &self.bytes[start..end],
            start,
            marker.as_bytes(),
            MAX_PARTS - self.parts.0.len(),
        )?;
        for range in children {
            if self.parts.0.len() >= MAX_PARTS {
                return Err(E_OUTOFMEMORY);
            }
            let (block, size) = header_block(&self.bytes[range.headers..range.end])?;
            self.header_bytes += size;
            if self.header_bytes > MAX_HEADER_BYTES {
                return Err(MIME_E_BUFFER_TOO_SMALL);
            }
            let header_start = self.base + range.headers as DWORD;
            let rows = stream::parse(header_start as u64, block)?;
            self.fields += rows.len();
            if self.fields > MAX_ENTRIES {
                return Err(MIME_E_BUFFER_TOO_SMALL);
            }
            let (content_type, encoding, charset) = attributes(&rows)?;
            let nested = boundary(&content_type, encoding)?;
            let begin = range.headers + size;
            let handle = next_handle()?;
            let body = new_mime_body_obj(handle as usize);
            {
                let mut state = unsafe { (*body).inner.lock() };
                state.membership = Membership::Child;
                state.props = rows;
                state.charset = charset;
                state.encoding = encoding;
                state.data = Some(Arc::new(Source::Window(
                    self.bytes.clone(),
                    begin..range.end,
                )));
                state.offsets = BODYOFFSETS {
                    cbBoundaryStart: self.base + range.marker as DWORD,
                    cbHeaderStart: header_start,
                    cbBodyStart: self.base + begin as DWORD,
                    cbBodyEnd: self.base + range.end as DWORD,
                };
            }
            self.parts.0.push(Part {
                handle,
                parent,
                depth,
                body,
            });
            if let Some(nested) = nested {
                self.descend(handle, depth + 1, begin, range.end, &nested)?;
            }
        }
        Ok(())
    }
}

pub(super) fn parse(
    content_type: &str,
    encoding: DWORD,
    rows: &table::Rows,
    start: DWORD,
    bytes: Vec<u8>,
) -> Result<(Source, Membership), HRESULT> {
    let Some(marker) = boundary(content_type, encoding)? else {
        return Ok((Source::Loaded(bytes), Membership::Free));
    };
    let len = bytes.len();
    if len > (DWORD::MAX - start) as usize || len > MAX_MESSAGE {
        return Err(E_OUTOFMEMORY);
    }
    let mut builder = Builder {
        bytes: Arc::new(bytes),
        parts: Parts::default(),
        base: start,
        header_bytes: start as usize - rows.base as usize,
        fields: rows.len(),
        scanned: 0,
    };
    builder.descend(ROOT, 1, 0, len, &marker)?;
    Ok((
        Source::Window(builder.bytes, 0..len),
        Membership::Root(Arc::new(builder.parts)),
    ))
}

// Keep a strong reference to the loaded snapshot while looking up a child.
// Calling a body or IStream method must never hold its parent mutex.
pub(super) struct View {
    root: Body,
    parts: Option<Arc<Parts>>,
}

impl View {
    pub(super) unsafe fn new(message: Message) -> Self {
        let root = (*message).inner.root_body;
        let parts = match &(*root).inner.lock().membership {
            Membership::Root(parts) => Some(parts.clone()),
            _ => None,
        };
        Self { root, parts }
    }

    fn children(&self) -> &[Part] {
        self.parts.as_deref().map_or(&[], |tree| &tree.0)
    }

    pub(super) fn bodies(&self) -> impl Iterator<Item = (u32, Body)> + '_ {
        std::iter::once((ROOT, self.root))
            .chain(self.children().iter().map(|part| (part.handle, part.body)))
    }

    fn index(&self, handle: HBODY) -> Result<usize, HRESULT> {
        match handle as usize {
            0 => Err(E_INVALIDARG),
            1 | 0xffff_ffff | usize::MAX => Ok(0),
            id => self
                .children()
                .iter()
                .position(|part| part.handle as usize == id)
                .map(|i| i + 1)
                .ok_or(MIME_E_INVALID_HANDLE),
        }
    }

    fn adjacent(&self, location: DWORD, pivot: HBODY) -> Result<u32, HRESULT> {
        if location == 0 {
            return Ok(ROOT);
        }
        let pos = self.index(pivot)?;
        let children = self.children();
        let part = pos.checked_sub(1).map(|i| &children[i]);
        let id = part.map_or(ROOT, |p| p.handle);
        let mut direct = children.iter().filter(|p| p.parent == id);
        match location {
            1 => part.map(|p| p.parent),
            2 => direct.next().map(|p| p.handle),
            3 => direct.next_back().map(|p| p.handle),
            4 => part.and_then(|here| {
                children[pos..]
                    .iter()
                    .find(|p| p.parent == here.parent)
                    .map(|p| p.handle)
            }),
            5 => part.and_then(|here| {
                children[..pos - 1]
                    .iter()
                    .rev()
                    .find(|p| p.parent == here.parent)
                    .map(|p| p.handle)
            }),
            _ => return Err(crate::types::E_FAIL),
        }
        .ok_or(MIME_E_NOT_FOUND)
    }
}

pub(in super::super) unsafe fn with_body(
    this: Message,
    handle: HBODY,
    call: impl FnOnce(Body) -> HRESULT,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let view = View::new(this);
    match view.index(handle) {
        Ok(0) => call(view.root),
        Ok(i) => call(view.children()[i - 1].body),
        Err(hr) => hr,
    }
}

pub(in super::super) unsafe extern "win64" fn get_body(
    this: Message,
    location: DWORD,
    pivot: HBODY,
    out: *mut HBODY,
) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    match View::new(this).adjacent(location, pivot) {
        Ok(handle) => {
            out.write_unaligned(handle as HBODY);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub(in super::super) unsafe extern "win64" fn count(
    this: Message,
    parent: HBODY,
    recurse: u8,
    out: *mut ULONG,
) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    let view = View::new(this);
    let pos = match view.index(parent) {
        Ok(pos) => pos,
        Err(hr) => return hr,
    };
    let parts = view.children();
    let depth = if pos == 0 { 0 } else { parts[pos - 1].depth };
    let n = parts[pos..]
        .iter()
        .take_while(|p| p.depth > depth)
        .filter(|p| recurse != 0 || p.depth == depth + 1)
        .count();
    out.write_unaligned((n + 1) as ULONG);
    S_OK
}

pub(in super::super) unsafe extern "win64" fn attachments(
    this: Message,
    count: *mut ULONG,
    out: *mut *mut HBODY,
) -> HRESULT {
    if this.is_null() || !writable(count) || !writable(out) {
        return E_INVALIDARG;
    }
    count.write_unaligned(0);
    out.write_unaligned(ptr::null_mut());
    let view = View::new(this);
    let mut handles = Vec::new();
    for (handle, body) in view.bodies() {
        match body_is_content_type(body, b"multipart\0".as_ptr(), ptr::null()) {
            S_OK => (),
            S_FALSE => handles.push(handle as HBODY),
            hr => return hr,
        }
    }
    if !handles.is_empty() {
        let result = CoTaskMemAlloc(handles.len() * std::mem::size_of::<HBODY>()).cast::<HBODY>();
        if result.is_null() {
            return E_OUTOFMEMORY;
        }
        for (i, handle) in handles.iter().enumerate() {
            result.add(i).write_unaligned(*handle);
        }
        out.write_unaligned(result);
        count.write_unaligned(handles.len() as ULONG);
    }
    S_OK
}

#[cfg(test)]
mod tests;
