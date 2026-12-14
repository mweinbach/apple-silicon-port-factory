//! PDH paths, ANSI and UTF-16 character counts, and Win64 output layouts.
//! Adapted from Wine 12.0-rc2 dlls/pdh/{pdh_main.c,tests/pdh.c} and
//! include/{pdh.h,pdhmsg.h}. Copyright 2007 Andrey Turkin and Hans
//! Leidekker. LGPL-2.1-or-later. Wine lists the two parsing APIs as stubs.
//! Their buffer and error contracts follow Microsoft Learn's pdh.h pages
//! for PdhParseCounterPathW, PdhParseInstanceNameW and PDH_COUNTER_INFO_W.

mod enumeration;
pub(super) use enumeration::{items_for_source, machines_for_source, objects_for_source};
pub use enumeration::{
    PdhEnumMachinesA, PdhEnumMachinesHA, PdhEnumMachinesHW, PdhEnumMachinesW,
    PdhEnumObjectItemsA, PdhEnumObjectItemsHA, PdhEnumObjectItemsHW, PdhEnumObjectItemsW,
    PdhEnumObjectsA, PdhEnumObjectsHA, PdhEnumObjectsHW, PdhEnumObjectsW, PdhExpandCounterPathA,
    PdhExpandCounterPathW, PdhExpandWildCardPathA, PdhExpandWildCardPathHA,
    PdhExpandWildCardPathHW, PdhExpandWildCardPathW, PdhGetDefaultPerfCounterA,
    PdhGetDefaultPerfCounterHA, PdhGetDefaultPerfCounterHW, PdhGetDefaultPerfCounterW,
    PdhGetDefaultPerfObjectA, PdhGetDefaultPerfObjectHA, PdhGetDefaultPerfObjectHW,
    PdhGetDefaultPerfObjectW,
};

use super::*;
use std::mem::size_of;

const PDH_STRING_NOT_FOUND: i32 = 0xc000_0bd4u32 as i32;
const PDH_CSTATUS_BAD_COUNTERNAME: i32 = 0xc000_0bc0u32 as i32;
const PDH_INVALID_PATH: i32 = 0xc000_0bc4u32 as i32;
const PDH_INVALID_INSTANCE: i32 = 0xc000_0bc5u32 as i32;
const PDH_MAX_COUNTER_PATH: usize = 2048;

pub(super) trait Unit: Copy {
    unsafe fn string(p: *const Self) -> Option<String>;
    fn terminated(s: &str) -> Vec<Self>;
}

impl Unit for u8 {
    unsafe fn string(p: LPCSTR) -> Option<String> {
        crate::strings::from_ansi_opt(p)
    }
    fn terminated(s: &str) -> Vec<Self> {
        s.bytes().chain([0]).collect()
    }
}

impl Unit for u16 {
    unsafe fn string(p: LPCWSTR) -> Option<String> {
        crate::strings::from_wide_opt(p)
    }
    fn terminated(s: &str) -> Vec<Self> {
        crate::strings::to_wide_z(s)
    }
}

pub(super) unsafe fn copy_units<T: Unit>(data: &[T], output: *mut u8) {
    let bytes = std::mem::size_of_val(data);
    std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), output, bytes);
}

// Lengths for ordinary strings count TCHARs, including the terminator.
pub(super) unsafe fn write_string<T: Unit>(text: &str, output: *mut T, size: *mut u32) -> i32 {
    if size.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    let data = T::terminated(text);
    let capacity = size.read_unaligned();
    if !output.is_null() && capacity as usize >= data.len() {
        if !sources::out(output as usize, std::mem::size_of_val(data.as_slice())) {
            return PDH_INVALID_ARGUMENT;
        }
        copy_units(&data, output.cast());
        size.write_unaligned(data.len() as u32);
        ERROR_SUCCESS
    } else if output.is_null() && capacity != 0 {
        PDH_INVALID_ARGUMENT
    } else {
        size.write_unaligned(data.len() as u32);
        PDH_MORE_DATA
    }
}

#[derive(Default)]
struct Instance<'a> {
    parent: Option<&'a str>,
    name: Option<&'a str>,
    index: u32,
}

fn parse_instance(s: &str) -> Option<Instance<'_>> {
    let (parent, rest) = if let Some((p, rest)) = s.split_once('/') {
        if p.is_empty() || p.contains(['#', '\\']) {
            return None;
        }
        (Some(p), rest)
    } else {
        (None, s)
    };
    let (name, index) = if let Some((name, index)) = rest.split_once('#') {
        if !index.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        (name, index.parse().ok()?)
    } else {
        (rest, 0)
    };
    if name.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    Some(Instance {
        name: Some(name),
        parent,
        index,
    })
}

pub(super) struct Path<'a> {
    machine: Option<&'a str>,
    object: &'a str,
    instance: Instance<'a>,
    counter: &'a str,
}

impl<'a> Path<'a> {
    pub(super) fn parse(path: &'a str) -> Option<Self> {
        if path.encode_utf16().count() >= PDH_MAX_COUNTER_PATH {
            return None;
        }
        let (machine, rest) = if let Some(unc) = path.strip_prefix(r"\\") {
            let (machine, rest) = unc.split_once('\\')?;
            if machine.is_empty() {
                return None;
            }
            (Some(machine), rest)
        } else {
            (None, path.strip_prefix('\\')?)
        };
        let (object, counter) = rest.split_once('\\')?;
        if counter.is_empty() || counter.contains('\\') {
            return None;
        }
        let (object, instance) = if let Some((object, tail)) = object.split_once('(') {
            (object, parse_instance(tail.strip_suffix(')')?)?)
        } else {
            (object, Instance::default())
        };
        if object.is_empty() || object.contains(')') {
            return None;
        }
        Some(Self {
            machine,
            object,
            instance,
            counter,
        })
    }

    pub(super) fn instance(&self) -> &str {
        self.instance.name.unwrap_or_default()
    }

    pub(super) fn machine_name(&self) -> Option<&'a str> {
        self.machine
    }

    pub(super) fn object_name(&self) -> &'a str {
        self.object
    }

    pub(super) fn counter_name(&self) -> &'a str {
        self.counter
    }

    pub(super) fn instance_opt(&self) -> Option<&'a str> {
        self.instance.name
    }

    pub(super) fn parent_opt(&self) -> Option<&'a str> {
        self.instance.parent
    }

    pub(super) fn instance_index(&self) -> u32 {
        self.instance.index
    }

    fn strings<T: Unit>(&self, base: usize) -> Vec<(usize, Vec<T>)> {
        [
            (base, self.machine),
            (base + 8, Some(self.object)),
            (base + 16, self.instance.name),
            (base + 24, self.instance.parent),
            (base + 40, Some(self.counter)),
        ]
        .into_iter()
        .filter_map(|(slot, s)| Some((slot, T::terminated(s?))))
        .collect()
    }
}

pub(super) fn same_counter_path(existing: &str, incoming: &str) -> bool {
    let (Some(a), Some(b)) = (Path::parse(existing), Path::parse(incoming)) else {
        return existing.eq_ignore_ascii_case(incoming);
    };
    let machine_ok = match (a.machine, b.machine) {
        (Some(am), Some(bm)) => {
            am.eq_ignore_ascii_case(bm) || (is_local_machine(am) && is_local_machine(bm))
        }
        (Some(m), None) | (None, Some(m)) => is_local_machine(m),
        (None, None) => true,
    };
    let opt_ci = |x: Option<&str>, y: Option<&str>| match (x, y) {
        (Some(xs), Some(ys)) => xs.eq_ignore_ascii_case(ys),
        (None, None) => true,
        _ => false,
    };
    machine_ok
        && a.object.eq_ignore_ascii_case(b.object)
        && a.counter.eq_ignore_ascii_case(b.counter)
        && opt_ci(a.instance.name, b.instance.name)
        && opt_ci(a.instance.parent, b.instance.parent)
        && a.instance.index == b.instance.index
}

// Both Win64 structures have pointer slots followed by inline strings.
// Compute every byte before touching guest memory, including the size probe.
unsafe fn write_packed<T: Unit>(
    output: *mut u8,
    size: *mut u32,
    prefix: usize,
    strings: &[(usize, Vec<T>)],
) -> Result<u32, i32> {
    if size.is_null() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let bytes = strings
        .iter()
        .try_fold(prefix, |n, (_, data)| {
            n.checked_add(data.len().checked_mul(size_of::<T>())?)
        })
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(PDH_INVALID_ARGUMENT)?;
    let capacity = size.read_unaligned();
    if capacity < bytes {
        size.write_unaligned(bytes);
        return Err(PDH_MORE_DATA);
    }
    if output.is_null() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    size.write_unaligned(bytes);
    // Null optional members, reserved fields and alignment padding.
    std::ptr::write_bytes(output, 0, prefix);
    let mut next = output.add(prefix);
    for (slot, units) in strings {
        output.add(*slot).cast::<*mut u8>().write_unaligned(next);
        copy_units(units, next);
        next = next.add(std::mem::size_of_val(units.as_slice()));
    }
    Ok(bytes)
}

unsafe fn split_path<T: Unit>(input: *const T, output: *mut u8, size: *mut u32, flags: u32) -> i32 {
    if input.is_null() || size.is_null() || flags != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    let text = T::string(input).unwrap_or_default();
    let Some(path) = Path::parse(&text) else {
        return PDH_INVALID_PATH;
    };
    if let Err(status) = write_packed(output, size, 48, &path.strings::<T>(0)) {
        return status;
    }
    output
        .add(32)
        .cast::<u32>()
        .write_unaligned(path.instance.index);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhParseCounterPathA(
    input: LPCSTR,
    output: *mut u8,
    bytes: *mut u32,
    flags: u32,
) -> i32 {
    split_path(input, output, bytes, flags)
}

pub unsafe extern "win64" fn PdhParseCounterPathW(
    input: LPCWSTR,
    output: *mut u8,
    bytes: *mut u32,
    flags: u32,
) -> i32 {
    split_path(input, output, bytes, flags)
}

/// Visual Basic counter-path splitter (`pdhvbgetcounterpathelements.md`).
/// Validates all non-null caller buffers and checks uniform `buffer_size` before
/// writing any output element.
pub unsafe extern "win64" fn PdhVbGetCounterPathElements(
    path_string: LPCSTR,
    machine_name: LPSTR,
    object_name: LPSTR,
    instance_name: LPSTR,
    parent_instance: LPSTR,
    counter_name: LPSTR,
    buffer_size: u32,
) -> i32 {
    if path_string.is_null() || buffer_size == 0 {
        return PDH_INVALID_ARGUMENT;
    }
    let Ok(text) = sources::text(path_string, false) else {
        return PDH_INVALID_ARGUMENT;
    };
    let Some(path) = Path::parse(&text) else {
        return PDH_INVALID_PATH;
    };
    let cap = buffer_size as usize;
    let slots: [(*mut u8, &str); 5] = [
        (machine_name, path.machine.unwrap_or("")),
        (object_name, path.object),
        (instance_name, path.instance.name.unwrap_or("")),
        (parent_instance, path.instance.parent.unwrap_or("")),
        (counter_name, path.counter),
    ];
    for &(buf, val) in &slots {
        if !buf.is_null() {
            if !sources::out(buf as usize, cap) {
                return PDH_INVALID_ARGUMENT;
            }
            if val.len() + 1 > cap {
                return PDH_MORE_DATA;
            }
        }
    }
    for &(buf, val) in &slots {
        if !buf.is_null() {
            let bytes = u8::terminated(val);
            copy_units(&bytes, buf);
        }
    }
    ERROR_SUCCESS
}

unsafe fn split_instance<T: Unit>(
    input: *const T,
    instance: *mut T,
    icch: *mut u32,
    parent: *mut T,
    pcch: *mut u32,
    index: *mut u32,
) -> i32 {
    if input.is_null() || icch.is_null() || pcch.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    let text = T::string(input).unwrap_or_default();
    if text.encode_utf16().count() >= 260 {
        return PDH_INVALID_INSTANCE;
    }
    let Some(parts) = parse_instance(&text) else {
        return PDH_INVALID_INSTANCE;
    };
    let child = T::terminated(parts.name.unwrap_or_default());
    let owner = T::terminated(parts.parent.unwrap_or_default());
    let child_cap = icch.read_unaligned() as usize;
    let owner_cap = pcch.read_unaligned() as usize;
    if (instance.is_null() && child_cap != 0) || (parent.is_null() && owner_cap != 0) {
        return PDH_INVALID_ARGUMENT;
    }
    icch.write_unaligned(child.len() as u32);
    pcch.write_unaligned(owner.len() as u32);
    if child_cap < child.len() || owner_cap < owner.len() {
        return PDH_MORE_DATA;
    }
    copy_units(&child, instance.cast());
    copy_units(&owner, parent.cast());
    if !index.is_null() {
        index.write_unaligned(parts.index);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhParseInstanceNameA(
    input: LPCSTR,
    instance: LPSTR,
    icch: *mut u32,
    parent: LPSTR,
    pcch: *mut u32,
    index: *mut u32,
) -> i32 {
    split_instance(input, instance, icch, parent, pcch, index)
}

pub unsafe extern "win64" fn PdhParseInstanceNameW(
    input: LPCWSTR,
    instance: LPWSTR,
    icch: *mut u32,
    parent: LPWSTR,
    pcch: *mut u32,
    index: *mut u32,
) -> i32 {
    split_instance(input, instance, icch, parent, pcch, index)
}

unsafe fn make_path<T: Unit>(
    elements: *const u8,
    output: *mut T,
    size: *mut u32,
    flags: u32,
) -> i32 {
    if elements.is_null() || size.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    if flags != 0 {
        return PDH_NOT_IMPLEMENTED;
    } // no WMI conversion
    let string = |at: usize| T::string(elements.add(at).cast::<*const T>().read_unaligned());
    let (Some(object), Some(counter)) = (string(8), string(40)) else {
        return PDH_INVALID_ARGUMENT;
    };
    if object.is_empty() || counter.is_empty() {
        return PDH_INVALID_ARGUMENT;
    }
    let mut path = String::new();
    if let Some(host) = string(0) {
        path.push_str(r"\\");
        path.push_str(host.trim_start_matches('\\'));
    }
    path.push('\\');
    path.push_str(&object);
    if let Some(instance) = string(16) {
        path.push('(');
        if let Some(parent) = string(24) {
            path.push_str(&parent);
            path.push('/');
        }
        path.push_str(&instance);
        let index = elements.add(32).cast::<u32>().read_unaligned();
        if index != u32::MAX {
            path.push('#');
            path.push_str(&index.to_string());
        }
        path.push(')');
    }
    path.push('\\');
    path.push_str(&counter);
    if path.encode_utf16().count() >= PDH_MAX_COUNTER_PATH {
        return PDH_INVALID_ARGUMENT;
    }
    write_string(&path, output, size)
}

pub unsafe extern "win64" fn PdhMakeCounterPathA(
    elements: *const u8,
    output: LPSTR,
    size: *mut u32,
    flags: u32,
) -> i32 {
    make_path(elements, output, size, flags)
}

pub unsafe extern "win64" fn PdhMakeCounterPathW(
    elements: *const u8,
    output: LPWSTR,
    size: *mut u32,
    flags: u32,
) -> i32 {
    make_path(elements, output, size, flags)
}

unsafe fn validate<T: Unit>(source: usize, value: *const T) -> i32 {
    let source = match sources::Source::lookup(source) {
        Ok(source) => source,
        Err(error) => return error,
    };
    let Some(path) = T::string(value).filter(|s| !s.is_empty()) else {
        return PDH_INVALID_ARGUMENT;
    };
    if Path::parse(&path).is_none() {
        return PDH_CSTATUS_BAD_COUNTERNAME;
    }
    if !source.live() {
        return source
            .column(&path)
            .map_or_else(|error| error, |_| ERROR_SUCCESS);
    }
    match parse_counter_path(&path) {
        Ok(_) => ERROR_SUCCESS,
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn PdhValidatePathA(path: LPCSTR) -> i32 {
    validate(0, path)
}
pub unsafe extern "win64" fn PdhValidatePathW(path: LPCWSTR) -> i32 {
    validate(0, path)
}
pub unsafe extern "win64" fn PdhValidatePathExA(source: usize, path: LPCSTR) -> i32 {
    validate(source, path)
}
pub unsafe extern "win64" fn PdhValidatePathExW(source: usize, path: LPCWSTR) -> i32 {
    validate(source, path)
}

// The two English names with stable numeric indices in Wine's source table.
// No localized Perflib database is assumed for the other provider counters.
const NAMES: [(u32, &str); 2] = [(6, "% Processor Time"), (674, "System Up Time")];

unsafe fn lookup_index<T: Unit>(machine: *const T, name: *const T, result: *mut u32) -> i32 {
    if name.is_null() || result.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    if T::string(machine).is_some_and(|s| !is_local_machine(s.trim_start_matches('\\'))) {
        return PDH_CSTATUS_NO_MACHINE;
    }
    let name = T::string(name).unwrap_or_default();
    let value = if name.contains('\\') {
        match parse_counter_path(&name) {
            Ok(CounterKind::ProcessorTotalPct(_) | CounterKind::ProcessProcessorPct) => Some(6),
            Ok(CounterKind::SystemUptimeSec) => Some(674),
            _ => None,
        }
    } else {
        NAMES
            .iter()
            .find(|(_, text)| text.eq_ignore_ascii_case(&name))
            .map(|&(index, _)| index)
    };
    let Some(value) = value else {
        return PDH_STRING_NOT_FOUND;
    };
    result.write_unaligned(value);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhLookupPerfIndexByNameA(
    machine: LPCSTR,
    name: LPCSTR,
    index: *mut u32,
) -> i32 {
    lookup_index(machine, name, index)
}
pub unsafe extern "win64" fn PdhLookupPerfIndexByNameW(
    machine: LPCWSTR,
    name: LPCWSTR,
    index: *mut u32,
) -> i32 {
    lookup_index(machine, name, index)
}

unsafe fn lookup_name<T: Unit>(
    machine: *const T,
    index: u32,
    output: *mut T,
    size: *mut u32,
) -> i32 {
    if output.is_null() || size.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    if T::string(machine).is_some_and(|s| !is_local_machine(s.trim_start_matches('\\'))) {
        return PDH_CSTATUS_NO_MACHINE;
    }
    let Some((_, name)) = NAMES.iter().find(|(id, _)| *id == index) else {
        return PDH_INVALID_ARGUMENT;
    };
    write_string(name, output, size)
}

pub unsafe extern "win64" fn PdhLookupPerfNameByIndexA(
    machine: LPCSTR,
    index: u32,
    output: LPSTR,
    size: *mut u32,
) -> i32 {
    lookup_name(machine, index, output, size)
}
pub unsafe extern "win64" fn PdhLookupPerfNameByIndexW(
    machine: LPCWSTR,
    index: u32,
    output: LPWSTR,
    size: *mut u32,
) -> i32 {
    lookup_name(machine, index, output, size)
}

unsafe fn counter_info<T: Unit>(
    id: usize,
    explain: BOOLEAN,
    size: *mut u32,
    output: *mut u8,
) -> i32 {
    let guard = state().lock().unwrap();
    let Some(counter) = guard.counters.get(&id) else {
        return PDH_INVALID_HANDLE;
    };
    let Some(query) = guard.queries.get(&counter.query) else {
        return PDH_INVALID_HANDLE;
    };
    let Some(path) = Path::parse(&counter.path) else {
        return PDH_INVALID_PATH;
    };
    let mut fields = vec![(40, T::terminated(&counter.path))];
    fields.extend(path.strings::<T>(48));
    if explain != 0 {
        fields.push((96, T::terminated(counter.kind.explanation())));
    }
    // PDH_COUNTER_INFO.DataBuffer starts at byte 104 on Win64.
    let bytes = match write_packed(output, size, 104, &fields) {
        Ok(bytes) => bytes,
        Err(code) => return code,
    };
    output.cast::<u32>().write_unaligned(bytes);
    output
        .add(4)
        .cast::<u32>()
        .write_unaligned(counter.kind.perf_type());
    let status = if counter.last_value.is_some() {
        ERROR_SUCCESS
    } else {
        PDH_NO_DATA
    };
    output.add(12).cast::<i32>().write_unaligned(status);
    output.add(16).cast::<i32>().write_unaligned(counter.scale);
    // Provider values are already expressed in their nominal units, so
    // the suggested default decimal scale (offset 20) is zero.
    output
        .add(24)
        .cast::<usize>()
        .write_unaligned(counter.user_data);
    output
        .add(32)
        .cast::<usize>()
        .write_unaligned(query.user_data);
    output
        .add(80)
        .cast::<u32>()
        .write_unaligned(path.instance.index);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhGetCounterInfoA(
    counter: usize,
    explain: BOOLEAN,
    size: *mut u32,
    output: *mut u8,
) -> i32 {
    counter_info::<u8>(counter, explain, size, output)
}

pub unsafe extern "win64" fn PdhGetCounterInfoW(
    counter: usize,
    explain: BOOLEAN,
    size: *mut u32,
    output: *mut u8,
) -> i32 {
    counter_info::<u16>(counter, explain, size, output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, to_wide_z};
    use std::ptr::{null, null_mut};

    #[test]
    fn parsed_counter_path_has_inline_strings_and_makes_the_same_path() {
        unsafe {
            let text = r"\\machine\object(parent/steam#23)\counter";
            let wide = to_wide_z(text);
            let mut n = 0;
            assert_eq!(
                PdhParseCounterPathW(wide.as_ptr(), null_mut(), &mut n, 0),
                PDH_MORE_DATA
            );
            assert_eq!(n, 48 + 2 * (8 + 7 + 6 + 7 + 8));
            let mut buffer = vec![0xccu8; n as usize + 2];
            let out = buffer.as_mut_ptr().add(1);
            let mut short = n - 1;
            assert_eq!(
                PdhParseCounterPathW(wide.as_ptr(), out, &mut short, 0),
                PDH_MORE_DATA
            );
            assert!(buffer.iter().all(|&b| b == 0xcc));
            assert_eq!(
                PdhParseCounterPathW(wide.as_ptr(), out, &mut n, 0),
                ERROR_SUCCESS
            );
            assert_eq!(out.add(32).cast::<u32>().read_unaligned(), 23);
            let child = out.add(16).cast::<LPCWSTR>().read_unaligned();
            assert_eq!(crate::strings::from_wide(child), "steam");
            assert_eq!((buffer[0], buffer[n as usize + 1]), (0xcc, 0xcc));
            let mut chars = 0;
            assert_eq!(
                PdhMakeCounterPathW(out, null_mut(), &mut chars, 0),
                PDH_MORE_DATA
            );
            assert_eq!(chars as usize, wide.len());
            let mut rebuilt = vec![0xccu8; 2 * chars as usize + 2];
            let dst = rebuilt.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(PdhMakeCounterPathW(out, dst, &mut chars, 0), ERROR_SUCCESS);
            assert_eq!(crate::strings::from_wide(dst), text);
            assert_eq!((rebuilt[0], *rebuilt.last().unwrap()), (0xcc, 0xcc));
            assert_eq!(
                PdhParseCounterPathA(c"bad".as_ptr().cast(), out, &mut n, 0),
                PDH_INVALID_PATH
            );
            assert_eq!(
                PdhParseCounterPathW(wide.as_ptr(), out, &mut n, 1),
                PDH_INVALID_ARGUMENT
            );
        }
    }

    #[test]
    fn split_instance_sizes_both_buffers_before_writing_either() {
        unsafe {
            let text = c"owner/café#12".as_ptr().cast();
            let mut icch = 0;
            let mut pcch = 0;
            let mut idx = 0xdeadbeef;
            assert_eq!(
                PdhParseInstanceNameA(text, null_mut(), &mut icch, null_mut(), &mut pcch, &mut idx),
                PDH_MORE_DATA
            );
            assert_eq!((icch, pcch, idx), (6, 6, 0xdeadbeef));
            let mut child = [0xcc; 6];
            let mut parent = [0xcc; 6];
            pcch -= 1;
            assert_eq!(
                PdhParseInstanceNameA(
                    text,
                    child.as_mut_ptr(),
                    &mut icch,
                    parent.as_mut_ptr(),
                    &mut pcch,
                    &mut idx
                ),
                PDH_MORE_DATA
            );
            assert_eq!(child, [0xcc; 6]);
            assert_eq!(
                PdhParseInstanceNameA(
                    text,
                    child.as_mut_ptr(),
                    &mut icch,
                    parent.as_mut_ptr(),
                    &mut pcch,
                    &mut idx
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                (from_ansi(child.as_ptr()), from_ansi(parent.as_ptr()), idx),
                ("café".into(), "owner".into(), 12)
            );
            let invalid = to_wide_z("instance#4294967296");
            assert_eq!(
                PdhParseInstanceNameW(
                    invalid.as_ptr(),
                    null_mut(),
                    &mut icch,
                    null_mut(),
                    &mut pcch,
                    null_mut()
                ),
                PDH_INVALID_INSTANCE
            );
        }
    }

    #[test]
    fn validate_and_lookup_use_local_provider_status_and_character_counts() {
        unsafe {
            let uptime = to_wide_z(r"\System\System Up Time");
            assert_eq!(PdhValidatePathW(uptime.as_ptr()), ERROR_SUCCESS);
            assert_eq!(PdhValidatePathExW(1, uptime.as_ptr()), PDH_INVALID_HANDLE);
            assert_eq!(
                PdhValidatePathA(c"System Up Time".as_ptr().cast()),
                PDH_CSTATUS_BAD_COUNTERNAME
            );
            assert_eq!(
                PdhValidatePathA(c"\\System\\missing".as_ptr().cast()),
                PDH_CSTATUS_NO_COUNTER
            );
            assert_eq!(PdhValidatePathW(null()), PDH_INVALID_ARGUMENT);
            let mut index = 0;
            assert_eq!(
                PdhLookupPerfIndexByNameW(null(), uptime.as_ptr(), &mut index),
                ERROR_SUCCESS
            );
            assert_eq!(index, 674);
            let mut name = [0xccu8; 32];
            let mut size = 2;
            assert_eq!(
                PdhLookupPerfNameByIndexA(null(), index, name.as_mut_ptr(), &mut size),
                PDH_MORE_DATA
            );
            assert_eq!((size, name[0]), (15, 0xcc));
            assert_eq!(
                PdhLookupPerfNameByIndexA(null(), index, name.as_mut_ptr(), &mut size),
                ERROR_SUCCESS
            );
            assert_eq!(from_ansi(name.as_ptr()), "System Up Time");
            assert_eq!(
                PdhLookupPerfIndexByNameA(null(), c"unknown".as_ptr().cast(), &mut index),
                PDH_STRING_NOT_FOUND
            );
            assert_eq!(index, 674);
        }
    }

    #[test]
    fn vb_counter_path_elements_validates_all_buffers_before_writing() {
        unsafe {
            let path = c"\\\\box\\Process(parent/app#2)\\Working Set".as_ptr().cast();
            let mut m = [0xccu8; 16];
            let mut o = [0xccu8; 16];
            let mut i = [0xccu8; 16];
            let mut p = [0xccu8; 16];
            let mut c = [0xccu8; 16];
            // Too small for "Working Set" (12 bytes): no output buffer may be modified.
            assert_eq!(
                PdhVbGetCounterPathElements(
                    path,
                    m.as_mut_ptr(),
                    o.as_mut_ptr(),
                    i.as_mut_ptr(),
                    p.as_mut_ptr(),
                    c.as_mut_ptr(),
                    10
                ),
                PDH_MORE_DATA
            );
            assert!(m.iter().all(|&b| b == 0xcc));
            assert_eq!(
                PdhVbGetCounterPathElements(
                    path,
                    m.as_mut_ptr(),
                    o.as_mut_ptr(),
                    i.as_mut_ptr(),
                    p.as_mut_ptr(),
                    c.as_mut_ptr(),
                    16
                ),
                ERROR_SUCCESS
            );
            assert_eq!(from_ansi(m.as_ptr()), "box");
            assert_eq!(from_ansi(o.as_ptr()), "Process");
            assert_eq!(from_ansi(i.as_ptr()), "app");
            assert_eq!(from_ansi(p.as_ptr()), "parent");
            assert_eq!(from_ansi(c.as_ptr()), "Working Set");
            assert_eq!(
                PdhVbGetCounterPathElements(
                    c"bad".as_ptr().cast(),
                    m.as_mut_ptr(),
                    o.as_mut_ptr(),
                    i.as_mut_ptr(),
                    p.as_mut_ptr(),
                    c.as_mut_ptr(),
                    16
                ),
                PDH_INVALID_PATH
            );
            assert_eq!(
                PdhVbGetCounterPathElements(
                    path,
                    m.as_mut_ptr(),
                    o.as_mut_ptr(),
                    i.as_mut_ptr(),
                    p.as_mut_ptr(),
                    c.as_mut_ptr(),
                    0
                ),
                PDH_INVALID_ARGUMENT
            );
        }
    }
}
