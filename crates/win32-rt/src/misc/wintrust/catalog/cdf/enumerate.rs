//! Enumerated entries belong to the definition's catalog store. The CDF
//! tag and the catalog's reference tag are distinct for a <HASH> entry.

use super::*;

fn import(item: &mut Item, parent: &str, store: usize, algorithm: Digest) -> Parsed<usize> {
    let entry = &mut item.entry;
    if entry.result != 0 {
        return Ok(entry.result);
    }
    let fail = |local, status| Fault::new(MEMBER, local, &entry.line, status);
    let path = parse::relative(parent, &entry.value).map_err(|e| fail(0x10001, e))?;
    let data = hash::member(&path, algorithm).map_err(|e| match e {
        err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => fail(0x10004, e),
        _ => fail(0x10002, e),
    })?;
    let tag = if entry
        .key
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("<HASH>"))
    {
        reference_tag(&data.digest, &data.digest)?
    } else {
        entry.key.clone()
    };
    let member = CATALOGS
        .with_mut(store, |cat| {
            store::add_member(cat, Some(path), &tag, &data.subject, 0x200, &data.indirect)
        })
        .ok_or(INVALID)?
        .map_err(|e| fail(0x10002, e))?;
    entry.result = member as usize;
    Ok(entry.result)
}

fn import_attr(entry: &mut Entry, store: usize, member: Option<usize>) -> Parsed<usize> {
    if entry.result != 0 {
        return Ok(entry.result);
    }
    let (flags, key, value) = parse::attribute(entry)?;
    let result = CATALOGS
        .with_mut(store, |cat| {
            store::add_attribute(cat, member.map(|p| p as *mut c_void), key, flags, &value)
        })
        .ok_or(INVALID)?
        .map_err(|e| Fault::new(ATTRIBUTE, 0x20004, &entry.line, e))?;
    entry.result = result as usize;
    Ok(entry.result)
}

enum Cursor {
    First,
    Pointer(usize),
    Tag(String),
}

impl Cursor {
    fn pointer(p: *const c_void) -> Self {
        if p.is_null() {
            Self::First
        } else {
            Self::Pointer(p as usize)
        }
    }
    unsafe fn tag(p: *const u16) -> Result<Self> {
        if p.is_null() {
            Ok(Self::First)
        } else {
            Guest::new(p).wide().map(Self::Tag)
        }
    }
    fn index(&self, members: &[Item]) -> Result<usize> {
        if matches!(self, Self::First) {
            return Ok(0);
        }
        members
            .iter()
            .position(|item| {
                item.entry.result != 0
                    && match self {
                        Self::Pointer(p) => item.entry.result == *p,
                        Self::Tag(tag) => item.entry.key.eq_ignore_ascii_case(tag),
                        Self::First => false,
                    }
            })
            .map(|n| n + 1)
            .ok_or(INVALID)
    }
}

impl State {
    fn member(&mut self, index: usize, output: Option<Guest>) -> Parsed<usize> {
        let Some(item) = self.definition.members.get_mut(index) else {
            self.position(self.length, None, true)?;
            return Ok(0);
        };
        let start = item.entry.begin;
        let end = item.entry.end;
        let result = import(item, &self.parent, self.store, self.definition.algorithm);
        let tag = item.tag.as_mut_ptr() as usize;
        self.position(end, Some(start), false)?;
        let pointer = result?;
        if let Some(output) = output {
            unsafe { output.put_ptr(0, Guest(pointer))? };
            Ok(tag)
        } else {
            Ok(pointer)
        }
    }

    fn attribute(
        &mut self,
        owner: Option<usize>,
        tag: Option<&str>,
        previous: usize,
    ) -> Parsed<usize> {
        let entries = if let Some(member) = owner {
            if member == 0 {
                return Err(INVALID.into());
            }
            let item = self
                .definition
                .members
                .iter_mut()
                .find(|item| {
                    item.entry.result == member
                        && tag.is_none_or(|t| item.entry.key.eq_ignore_ascii_case(t))
                })
                .ok_or(INVALID)?;
            &mut item.attributes
        } else {
            &mut self.definition.attributes
        };
        let index = if previous == 0 {
            0
        } else {
            entries
                .iter()
                .position(|e| e.result == previous)
                .ok_or(INVALID)?
                + 1
        };
        let Some(entry) = entries.get_mut(index) else {
            self.position(self.length, None, true)?;
            return Ok(0);
        };
        let end = entry.end;
        let result = import_attr(entry, self.store, owner);
        self.position(end, None, false)?;
        result
    }
}

// Errors are delivered after dropping both the definition and store locks.
// A callback is allowed to close the definition. Reentry cannot redirect
// the rest of this enumeration to an unrelated handle at the same address.
unsafe fn visit(
    cdf: *mut c_void,
    callback: *const c_void,
    keep_going: bool,
    mut operation: impl FnMut(&mut State) -> Parsed<usize>,
) -> *mut c_void {
    let Some(cell) = DEFINITIONS.get_cloned(cdf as usize) else {
        set_last_error(INVALID);
        return null_mut();
    };
    if check_callback(callback).is_err() {
        set_last_error(INVALID);
        return null_mut();
    }
    loop {
        let result = {
            let mut guard = crate::thread::defer_lock(&cell);
            guard
                .as_mut()
                .filter(|state| CATALOGS.contains(state.store))
                .ok_or_else(|| Fault::from(INVALID))
                .and_then(&mut operation)
        };
        match result {
            Ok(pointer) => {
                set_last_error(err::ERROR_SUCCESS);
                return pointer as *mut c_void;
            }
            Err(fault) => {
                fault.report(callback);
                if !keep_going || fault.area != MEMBER || fault.local == 0 {
                    return null_mut();
                }
            }
        }
    }
}

pub unsafe extern "win64" fn CryptCATCDFEnumMembers(
    cdf: *mut c_void,
    previous: *const c_void,
    callback: *const c_void,
) -> *mut c_void {
    let cursor = Cursor::pointer(previous);
    visit(cdf, callback, false, |state| {
        state.member(cursor.index(&state.definition.members)?, None)
    })
}

pub unsafe extern "win64" fn CryptCATCDFEnumMembersByCDFTagEx(
    cdf: *mut c_void,
    previous: *const u16,
    callback: *const c_void,
    member: *mut *mut c_void,
    keep_going: i32,
    reserved: *mut c_void,
) -> *mut u16 {
    let output = Guest::new(member);
    if !reserved.is_null() || output.span(size_of::<usize>(), true).is_err() {
        set_last_error(INVALID);
        return null_mut();
    }
    let mut next = None;
    visit(cdf, callback, keep_going != 0, |state| {
        let index = match next {
            Some(n) => n,
            None => Cursor::tag(previous)?.index(&state.definition.members)?,
        };
        next = Some(index + 1);
        state.member(index, Some(output))
    })
    .cast()
}

pub unsafe extern "win64" fn CryptCATCDFEnumMembersByCDFTag(
    cdf: *mut c_void,
    previous: *const u16,
    callback: *const c_void,
    member: *mut *mut c_void,
    keep_going: i32,
) -> *mut u16 {
    CryptCATCDFEnumMembersByCDFTagEx(cdf, previous, callback, member, keep_going, null_mut())
}

pub unsafe extern "win64" fn CryptCATCDFEnumCatAttributes(
    cdf: *mut c_void,
    previous: *const c_void,
    callback: *const c_void,
) -> *mut c_void {
    visit(cdf, callback, false, |state| {
        state.attribute(None, None, previous as usize)
    })
}

pub unsafe extern "win64" fn CryptCATCDFEnumAttributes(
    cdf: *mut c_void,
    member: *mut c_void,
    previous: *const c_void,
    callback: *const c_void,
) -> *mut c_void {
    visit(cdf, callback, false, |state| {
        state.attribute(Some(member as usize), None, previous as usize)
    })
}

pub unsafe extern "win64" fn CryptCATCDFEnumAttributesWithCDFTag(
    cdf: *mut c_void,
    tag: *const u16,
    member: *mut c_void,
    previous: *const c_void,
    callback: *const c_void,
) -> *mut c_void {
    visit(cdf, callback, false, |state| {
        let tag = Guest::new(tag).wide()?;
        state.attribute(Some(member as usize), Some(&tag), previous as usize)
    })
}
