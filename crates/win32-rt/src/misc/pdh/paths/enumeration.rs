//! Discover and expand the live local PDH provider. The ABI and delegation
//! follow Wine 12.0-rc2 dlls/pdh/pdh_main.c and pdh.spec (Copyright 2007
//! Andrey Turkin and Hans Leidekker, LGPL-2.1-or-later). Wine stubs these
//! enumerators, so MULTI_SZ sizing and wildcard rules follow Microsoft Learn
//! PdhEnumObjectItemsW and PdhExpandWildCardPathW.
use super::*;

const OBJECTS: [&str; 5] = [
    "Memory",
    "Process",
    "Processor",
    "Processor Information",
    "System",
];
const CPU_COUNTERS: [&str; 4] = [
    "% Processor Time",
    "% User Time",
    "% Privileged Time",
    "% Idle Time",
];

struct Object {
    name: &'static str,
    counters: &'static [&'static str],
    instances: Option<Vec<String>>,
}

fn object(name: &str) -> Result<Object, i32> {
    let name = OBJECTS
        .into_iter()
        .find(|s| s.eq_ignore_ascii_case(name))
        .ok_or(PDH_CSTATUS_NO_OBJECT)?;
    let (counters, instances): (&[&str], _) = match name {
        "Memory" => (
            &["Available Bytes", "Available KBytes", "Available MBytes"],
            None,
        ),
        "System" => (&["System Up Time"], None),
        "Process" => (
            &[
                "Working Set",
                "Working Set - Private",
                "Private Bytes",
                "Virtual Bytes",
                "% Processor Time",
            ],
            Some(current_process_instance_name().into_iter().collect()),
        ),
        "Processor" | "Processor Information" => {
            let groups = name == "Processor Information";
            let mut values: Vec<_> = (0..crate::process::num_cpus().max(1))
                .map(|i| {
                    if groups {
                        format!("0,{i}")
                    } else {
                        i.to_string()
                    }
                })
                .collect();
            if groups {
                values.push("0,_Total".into());
            }
            values.push("_Total".into());
            (&CPU_COUNTERS, Some(values))
        }
        _ => return Err(PDH_CSTATUS_NO_OBJECT),
    };
    Ok(Object {
        name,
        counters,
        instances,
    })
}

fn multi<T: Unit, S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Vec<T> {
    let mut data = Vec::new();
    for s in values {
        data.extend(T::terminated(s.as_ref()));
    }
    if data.is_empty() {
        data.extend(T::terminated(""));
    }
    data.extend(T::terminated(""));
    data
}

unsafe fn capacity<T: Unit>(out: *mut T, len: *mut u32) -> Result<usize, i32> {
    if len.is_null() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let n = len.read_unaligned() as usize;
    if n > 0 && out.is_null() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    Ok(n)
}

unsafe fn deliver<T: Unit>(out: *mut T, len: *mut u32, data: &[T]) -> Result<(), i32> {
    let available = capacity(out, len)?;
    len.write_unaligned(data.len() as u32);
    if available < data.len() {
        return Err(PDH_MORE_DATA);
    }
    if !data.is_empty() {
        copy_units(data, out.cast());
    }
    Ok(())
}

unsafe fn local<T: Unit>(source: *const T, machine: *const T) -> Result<(), i32> {
    if !source.is_null() {
        return Err(PDH_NOT_IMPLEMENTED);
    }
    if let Some(machine) = T::string(machine) {
        if !is_local_machine(machine.trim_start_matches('\\')) {
            return Err(PDH_CSTATUS_NO_MACHINE);
        }
    }
    Ok(())
}

unsafe fn machines<T: Unit>(source: *const T, out: *mut T, len: *mut u32) -> Result<(), i32> {
    local(source, std::ptr::null())?;
    let name = &crate::config::app_config().computer_name;
    deliver(out, len, &multi([format!(r"\\{}", name)]))
}
pub unsafe extern "win64" fn PdhEnumMachinesA(source: LPCSTR, out: LPSTR, len: *mut u32) -> i32 {
    machines(source, out, len).err().unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumMachinesW(source: LPCWSTR, out: LPWSTR, len: *mut u32) -> i32 {
    machines(source, out, len).err().unwrap_or(ERROR_SUCCESS)
}

fn detail_level(detail: u32) -> Result<(), i32> {
    // The local provider exposes one set of counters for every PERF_DETAIL
    // threshold. There are no additional expensive providers to load.
    if matches!(detail, 100 | 200 | 300 | 400) {
        Ok(())
    } else {
        Err(PDH_INVALID_ARGUMENT)
    }
}

unsafe fn objects<T: Unit>(
    source: *const T,
    machine: *const T,
    out: *mut T,
    len: *mut u32,
    detail: u32,
) -> Result<(), i32> {
    local(source, machine)?;
    detail_level(detail)?;
    deliver(out, len, &multi(OBJECTS))
}
pub unsafe extern "win64" fn PdhEnumObjectsA(
    source: LPCSTR,
    machine: LPCSTR,
    out: LPSTR,
    len: *mut u32,
    detail: u32,
    _refresh: BOOL,
) -> i32 {
    objects(source, machine, out, len, detail)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumObjectsW(
    source: LPCWSTR,
    machine: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
    detail: u32,
    _refresh: BOOL,
) -> i32 {
    objects(source, machine, out, len, detail)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

unsafe fn items<T: Unit>(
    source: *const T,
    machine: *const T,
    name: *const T,
    counters: *mut T,
    counter_len: *mut u32,
    instances: *mut T,
    instance_len: *mut u32,
    detail: u32,
    flags: u32,
) -> Result<(), i32> {
    local(source, machine)?;
    detail_level(detail)?;
    if flags != 0 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let c = capacity(counters, counter_len)?;
    let i = capacity(instances, instance_len)?;
    let obj = object(&T::string(name).ok_or(PDH_INVALID_ARGUMENT)?)?;
    let counter_data = multi::<T, _>(obj.counters);
    // Singleton objects have *no* instance buffer. An instanced provider
    // with zero current instances instead returns an empty double-NUL list.
    let instance_data = obj.instances.map(multi::<T, _>).unwrap_or_default();
    counter_len.write_unaligned(counter_data.len() as u32);
    instance_len.write_unaligned(instance_data.len() as u32);
    if c < counter_data.len() || i < instance_data.len() {
        return Err(PDH_MORE_DATA);
    }
    copy_units(&counter_data, counters.cast());
    if !instance_data.is_empty() {
        copy_units(&instance_data, instances.cast());
    }
    Ok(())
}
pub unsafe extern "win64" fn PdhEnumObjectItemsA(
    source: LPCSTR,
    machine: LPCSTR,
    name: LPCSTR,
    counters: LPSTR,
    counter_len: *mut u32,
    instances: LPSTR,
    instance_len: *mut u32,
    detail: u32,
    flags: u32,
) -> i32 {
    items(
        source,
        machine,
        name,
        counters,
        counter_len,
        instances,
        instance_len,
        detail,
        flags,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumObjectItemsW(
    source: LPCWSTR,
    machine: LPCWSTR,
    name: LPCWSTR,
    counters: LPWSTR,
    counter_len: *mut u32,
    instances: LPWSTR,
    instance_len: *mut u32,
    detail: u32,
    flags: u32,
) -> i32 {
    items(
        source,
        machine,
        name,
        counters,
        counter_len,
        instances,
        instance_len,
        detail,
        flags,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

// The asterisk matches a run of zero or more characters. Other punctuation,
// notably '%' in a counter name, is literal. Avoid recursive backtracking.
fn matches(pattern: &str, text: &str) -> bool {
    let (p, s) = (pattern.as_bytes(), text.as_bytes());
    let (mut i, mut j) = (0, 0);
    let mut repeat = None;
    while j < s.len() {
        if p.get(i) == Some(&b'*') {
            i += 1;
            repeat = Some((i, j));
        } else if p.get(i).is_some_and(|c| c.eq_ignore_ascii_case(&s[j])) {
            i += 1;
            j += 1;
        } else if let Some((after, start)) = repeat {
            i = after;
            j = start + 1;
            repeat = Some((after, j));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == b'*')
}
fn expand_paths(text: &str, flags: u32) -> Result<Vec<String>, i32> {
    if flags & !7 != 0 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    // The local provider has one instance per name. A wildcard index may
    // select that sole instance just like an explicit zero.
    let clean = text.replace("#*)", ")");
    let path = Path::parse(&clean).ok_or(PDH_INVALID_PATH)?;
    if path.machine.is_some_and(|name| !is_local_machine(name)) {
        return Err(PDH_CSTATUS_NO_MACHINE);
    }
    let obj = object(path.object)?;
    let prefix = path
        .machine
        .map_or_else(|| "\\".to_owned(), |name| format!(r"\\{}\", name));
    let mut targets = Vec::new();
    match (&obj.instances, path.instance.name) {
        (None, None) => targets.push(String::new()),
        (None, Some(_)) => return Err(PDH_INVALID_PATH),
        (Some(_), None) => return Err(PDH_CSTATUS_NO_INSTANCE),
        (Some(instances), Some(pattern)) => {
            if path.instance.index != 0 || path.instance.parent.is_some_and(|p| p != "*") {
                return Err(PDH_CSTATUS_NO_INSTANCE);
            }
            if flags & 2 != 0
                && (pattern.contains('*') || path.instance.parent.is_some() || text.contains("#*)"))
            {
                let raw = text
                    .rsplit_once('\\')
                    .and_then(|(t, _)| t.split_once('('))
                    .ok_or(PDH_INVALID_PATH)?
                    .1;
                targets.push(format!("({raw}"));
            } else {
                for name in instances.iter().filter(|s| matches(pattern, s)) {
                    targets.push(format!("({name})"));
                }
            }
            if targets.is_empty() {
                return Err(PDH_CSTATUS_NO_INSTANCE);
            }
        }
    }
    let mut counters: Vec<_> = obj
        .counters
        .iter()
        .copied()
        .filter(|s| matches(path.counter, s))
        .collect();
    if counters.is_empty() {
        if path.counter.eq_ignore_ascii_case("% Processor Utility")
            && obj.name.starts_with("Processor")
        {
            counters.push("% Processor Utility");
        } else {
            return Err(PDH_CSTATUS_NO_COUNTER);
        }
    }
    if flags & 1 != 0 && path.counter.contains('*') {
        counters = vec![path.counter];
    }
    let mut data = Vec::new();
    for target in targets {
        for counter in &counters {
            data.push(format!(r"{prefix}{}{target}\{counter}", obj.name));
        }
    }
    Ok(data)
}
unsafe fn expand<T: Unit>(
    source: *const T,
    wildcard: *const T,
    out: *mut T,
    len: *mut u32,
    flags: u32,
) -> Result<(), i32> {
    local(source, std::ptr::null())?;
    let text = T::string(wildcard).ok_or(PDH_INVALID_ARGUMENT)?;
    deliver(out, len, &multi(expand_paths(&text, flags)?))
}
pub unsafe extern "win64" fn PdhExpandWildCardPathA(
    source: LPCSTR,
    path: LPCSTR,
    out: LPSTR,
    len: *mut u32,
    flags: u32,
) -> i32 {
    expand(source, path, out, len, flags)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhExpandWildCardPathW(
    source: LPCWSTR,
    path: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
    flags: u32,
) -> i32 {
    expand(source, path, out, len, flags)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhExpandCounterPathA(path: LPCSTR, out: LPSTR, len: *mut u32) -> i32 {
    PdhExpandWildCardPathA(std::ptr::null(), path, out, len, 0)
}
pub unsafe extern "win64" fn PdhExpandCounterPathW(
    path: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> i32 {
    PdhExpandWildCardPathW(std::ptr::null(), path, out, len, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn discovery_sizes_both_lists_and_returns_only_supported_counters() {
        unsafe {
            let mut bytes = [0xccu8; 512];
            let counters = bytes.as_mut_ptr().add(1).cast::<u16>();
            let clen = bytes.as_mut_ptr().add(501).cast::<u32>();
            let ilen = bytes.as_mut_ptr().add(505).cast::<u32>();
            clen.write_unaligned(0);
            ilen.write_unaligned(0);
            let object = crate::strings::to_wide_z("Memory");
            assert_eq!(
                PdhEnumObjectItemsW(
                    null(),
                    null(),
                    object.as_ptr(),
                    null_mut(),
                    clen,
                    null_mut(),
                    ilen,
                    100,
                    0
                ),
                PDH_MORE_DATA
            );
            assert_eq!(ilen.read_unaligned(), 0);
            let need = clen.read_unaligned() as usize;
            assert!(need > 1 && need < 250);
            assert_eq!(
                PdhEnumObjectItemsW(
                    null(),
                    null(),
                    object.as_ptr(),
                    counters,
                    clen,
                    null_mut(),
                    ilen,
                    100,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(counters.add(need - 1).read_unaligned(), 0);
            assert_eq!(counters.add(need - 2).read_unaligned(), 0);
            assert_eq!(bytes[1 + need * 2], 0xcc);
            assert_eq!(crate::strings::from_wide(counters), "Available Bytes");
            assert_eq!(
                PdhEnumObjectsA(
                    null(),
                    b"remote.invalid\0".as_ptr(),
                    null_mut(),
                    clen,
                    400,
                    1
                ),
                PDH_CSTATUS_NO_MACHINE
            );
            assert_eq!(
                PdhEnumObjectsA(null(), null(), null_mut(), clen, 400, 1),
                PDH_INVALID_ARGUMENT
            );
        }
    }
    #[test]
    fn expansion_is_sized_in_characters_and_generated_paths_validate() {
        let expected = expand_paths(r"\Processor(*)\% * Time", 0).unwrap();
        assert_eq!(
            expected.len(),
            4 * (crate::process::num_cpus().max(1) as usize + 1)
        );
        assert!(expected.iter().all(|s| parse_counter_path(s).is_ok()));
        assert_eq!(
            expand_paths(r"\Processor(*)\*", 3).unwrap(),
            [r"\Processor(*)\*"]
        );
        assert_eq!(expand_paths(r"\Memory(*)\*", 0), Err(PDH_INVALID_PATH));
        assert_eq!(
            expand_paths(r"\Processor(999999)\*", 0),
            Err(PDH_CSTATUS_NO_INSTANCE)
        );
        let raw = b"\\Memory\\Available *Bytes\0";
        let mut size = 0;
        unsafe {
            assert_eq!(
                PdhExpandCounterPathA(raw.as_ptr(), null_mut(), &mut size),
                PDH_MORE_DATA
            );
            let mut buf = vec![0xcc; size as usize + 1];
            assert_eq!(
                PdhExpandCounterPathA(raw.as_ptr(), buf.as_mut_ptr(), &mut size),
                ERROR_SUCCESS
            );
            let paths: Vec<_> = buf[..size as usize]
                .split(|&c| c == 0)
                .filter(|s| !s.is_empty())
                .collect();
            assert_eq!(paths.len(), 3);
            assert_eq!(buf[size as usize], 0xcc);
            assert_eq!(&buf[size as usize - 2..size as usize], &[0, 0]);
            assert!(paths
                .iter()
                .all(|s| parse_counter_path(std::str::from_utf8(s).unwrap()).is_ok()));
        }
    }
}
