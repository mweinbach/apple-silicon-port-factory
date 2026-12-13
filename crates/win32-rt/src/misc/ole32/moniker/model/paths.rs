//! File and generic moniker path operations. Derived from Wine 12.0-rc2
//! dlls/ole32/{filemoniker,compositemoniker}.c and include/objbase.h.
//! Copyright 1999 Noomen Hamza, 2005-2007 Robert Shearman and 2008
//! Robert Shearman for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const SEP: u16 = b'\\' as u16;
const DOT: u16 = b'.' as u16;

fn same(a: &[u16], b: &[u16]) -> bool {
    a.iter()
        .copied()
        .map(upper)
        .eq(b.iter().copied().map(upper))
}

// A file moniker names the complete object. Its last segment counts when
// computing the number of parent steps, unlike a path relative to a directory.
// Work only on UTF-16 path components. No file or network lookup is involved.
struct Path {
    root: Vec<u16>,
    parts: Vec<Vec<u16>>,
    trailing: bool,
}

impl Path {
    fn parse(text: &[u16]) -> Hr<Self> {
        let mut root = Vec::new();
        let mut rest = text;
        if let [drive, 58, SEP, tail @ ..] = text {
            if !matches!(upper(*drive), 65..=90) {
                return Err(MK_E_SYNTAX);
            }
            root.extend([*drive, 58]);
            rest = tail;
        } else if let [SEP, SEP, tail @ ..] = text {
            let mut share = tail.splitn(3, |&c| c == SEP);
            let server = share.next().ok_or(MK_E_SYNTAX)?;
            let volume = share.next().ok_or(MK_E_SYNTAX)?;
            if server.is_empty() || volume.is_empty() || matches!(server, [DOT] | [63]) {
                return Err(MK_E_SYNTAX);
            }
            root.extend([SEP, SEP]);
            root.extend(server);
            root.push(SEP);
            root.extend(volume);
            rest = share.next().unwrap_or_default();
        } else if text.starts_with(&[SEP]) || text.get(1) == Some(&58) {
            return Err(MK_E_NOTBINDABLE);
        }
        let mut path = Self {
            root,
            parts: Vec::new(),
            trailing: text.ends_with(&[SEP]),
        };
        for segment in rest.split(|&c| c == SEP) {
            if !segment.is_empty() && segment != [DOT] {
                path.push(segment.to_vec())?;
            }
        }
        Ok(path)
    }

    fn push(&mut self, part: Vec<u16>) -> Hr<()> {
        if part == [DOT, DOT] {
            if self
                .parts
                .last()
                .is_some_and(|p| p.as_slice() != [DOT, DOT])
            {
                self.parts.pop();
                return Ok(());
            }
            if !self.root.is_empty() {
                return Err(MK_E_SYNTAX);
            }
        }
        self.parts.push(part);
        Ok(())
    }

    fn file(self) -> Hr<ComPtr> {
        let mut result = self.root;
        let drive = result.len() == 2 && result[1] == 58;
        let root_only = self.parts.is_empty();
        for part in self.parts {
            if !result.is_empty() {
                result.push(SEP);
            }
            result.extend(part);
        }
        if !result.is_empty() && (self.trailing || (drive && root_only)) {
            result.push(SEP);
        }
        if result.len() >= NAME_MAX {
            return Err(MK_E_SYNTAX);
        }
        Ok(make(Form::File(result)))
    }

    fn shared(&self, destination: &Path) -> Option<usize> {
        if self.root.is_empty() || !same(&self.root, &destination.root) {
            return None;
        }
        Some(
            self.parts
                .iter()
                .zip(&destination.parts)
                .take_while(|(a, b)| same(a, b))
                .count(),
        )
    }
}

pub(super) fn join(left: &[u16], right: &[u16]) -> Hr<ComPtr> {
    let mut base = Path::parse(left)?;
    let relative = Path::parse(right)?;
    if !relative.root.is_empty() || left.is_empty() && !right.is_empty() {
        return Err(MK_E_SYNTAX);
    }
    if right.is_empty() {
        return base.file();
    }
    let purely_up = relative.parts.iter().all(|p| p.as_slice() == [DOT, DOT]);
    for segment in relative.parts {
        base.push(segment)?;
    }
    base.trailing = relative.trailing && !purely_up;
    base.file()
}

pub(super) fn prefix(left: Interface, right: Interface) -> Hr<ComPtr> {
    let (Some(a), Some(b)) = (local(left), local(right)) else {
        return Err(MK_E_NOPREFIX);
    };
    let (Form::File(a), Form::File(b)) = (&*a, &*b) else {
        return Err(MK_E_NOPREFIX);
    };
    let mut a = Path::parse(a)?;
    let b = Path::parse(b)?;
    let common = a.shared(&b).ok_or(MK_E_NOPREFIX)?;
    a.trailing = common < a.parts.len() && common < b.parts.len();
    a.parts.truncate(common);
    a.file()
}

unsafe fn system_type(obj: Interface) -> Hr<u32> {
    if let Some(form) = local(obj) {
        return Ok(form.system().1);
    }
    let mut kind = 0u32;
    succeeds(call(obj, 22, &[(&mut kind) as *mut _ as u64]))?;
    Ok(kind)
}

// For a caller-provided generic composite, enumerate its owned components
// without assuming that either the object or its vtable belongs to the host.
unsafe fn components(obj: Interface) -> Hr<Vec<Arc<ComPtr>>> {
    if local(obj).is_some() || system_type(obj)? != 1 {
        return flatten(obj);
    }
    let mut enumerator = null_mut();
    let hr = call(obj, 12, &[1, (&mut enumerator) as Output as u64]);
    let enumerator = owned(hr, enumerator)?;
    let mut parts = Vec::new();
    loop {
        let mut item: Interface = null_mut();
        let mut fetched = 0u32;
        let hr = call(
            enumerator.as_ptr(),
            3,
            &[
                1,
                (&mut item) as Output as u64,
                (&mut fetched) as *mut _ as u64,
            ],
        );
        if hr == S_FALSE && fetched == 0 && item.is_null() {
            break;
        }
        let item = owned(hr, item)?;
        if hr != S_OK || fetched != 1 || parts.len() == MAX_COMPONENTS {
            return Err(E_UNEXPECTED);
        }
        parts.push(Arc::new(item));
    }
    if parts.is_empty() {
        return Err(MK_E_NOTBINDABLE);
    }
    Ok(parts)
}

unsafe fn file_path(obj: Interface) -> Hr<Path> {
    let path = if let Some(form) = local(obj) {
        if let Form::File(text) = &*form {
            Path::parse(text)?
        } else {
            return Err(MK_E_NOTBINDABLE);
        }
    } else {
        if system_type(obj)? != 2 {
            return Err(MK_E_NOTBINDABLE);
        }
        let ctx = context()?;
        Path::parse(&display_name(obj, ctx.as_ptr())?)?
    };
    if path.root.is_empty() {
        return Err(MK_E_NOTBINDABLE);
    }
    Ok(path)
}

unsafe fn compute(source: Interface, destination: Interface) -> Hr<(ComPtr, HRESULT)> {
    if source.is_null() || destination.is_null() {
        return Err(E_INVALIDARG);
    }
    match system_type(source)? {
        3 | 7 => return Ok((retain(destination)?, MK_S_HIM)),
        5 | 8 => return Err(E_NOTIMPL),
        _ => {}
    }
    let from = components(source)?;
    let to = components(destination)?;
    let first = from.first().ok_or(MK_E_NOTBINDABLE)?.as_ptr();
    let other = to.first().ok_or(MK_E_NOTBINDABLE)?.as_ptr();
    let left = file_path(first)?;
    let mut right = match file_path(other) {
        Err(MK_E_NOTBINDABLE) => return Ok((retain(destination)?, MK_S_HIM)),
        value => value?,
    };
    let Some(shared) = left.shared(&right) else {
        return Ok((retain(destination)?, MK_S_HIM));
    };
    let mut start = 1;
    let mut remainder = None;
    if shared == left.parts.len() && shared == right.parts.len() {
        while start < from.len() && start < to.len() {
            let hr = call(from[start].as_ptr(), 13, &[to[start].as_usize() as u64]);
            succeeds(hr)?;
            if hr != S_OK {
                break;
            }
            start += 1;
        }
    } else {
        let mut parts = vec![vec![DOT, DOT]; left.parts.len() - shared];
        let only_parents = shared == right.parts.len();
        parts.extend(right.parts.drain(shared..));
        let relative = Path {
            root: Vec::new(),
            trailing: right.trailing || only_parents,
            parts,
        };
        remainder = Some(relative.file()?);
    }
    // Relative = Inverse(source tail) composed with the destination tail.
    let mut result = None;
    if let Some(tail) = assemble(from[start..].to_vec()) {
        let mut inv = null_mut();
        let hr = call(tail.as_ptr(), 17, &[(&mut inv) as Output as u64]);
        result = Some(owned(hr, inv)?);
    }
    for tail in remainder.into_iter().chain(assemble(to[start..].to_vec())) {
        result = compose(
            result.as_ref().map_or(null_mut(), ComPtr::as_ptr),
            tail.as_ptr(),
        )?;
    }
    if let Some(result) = result {
        Ok((result, S_OK))
    } else {
        Ok((retain(destination)?, MK_S_HIM))
    }
}

pub unsafe extern "win64" fn MonikerRelativePathTo(
    source: Interface,
    destination: Interface,
    out: Output,
    reserved: BOOL,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if reserved == FALSE {
        return E_INVALIDARG;
    }
    match compute(source, destination) {
        Ok((value, status)) => {
            let hr = finish(out, Ok(value));
            if hr < 0 {
                hr
            } else {
                status
            }
        }
        Err(hr) => hr,
    }
}
