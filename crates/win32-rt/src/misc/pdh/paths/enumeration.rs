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

fn push_unique_ci(list: &mut Vec<String>, value: String) {
    if !list.iter().any(|s| s.eq_ignore_ascii_case(&value)) {
        list.push(value);
    }
}

fn machine_matches(col_machine: Option<&str>, filter: &str) -> bool {
    match col_machine {
        Some(m) => m.eq_ignore_ascii_case(filter),
        None => is_local_machine(filter),
    }
}

unsafe fn source_from_name<T: Unit>(source: *const T) -> Result<sources::Source, i32> {
    sources::Source::named(source.cast(), std::mem::size_of::<T>() == 2)
}

unsafe fn check_live_machine<T: Unit>(machine: *const T) -> Result<(), i32> {
    if let Some(machine) = T::string(machine) {
        if !is_local_machine(machine.trim_start_matches('\\')) {
            return Err(PDH_CSTATUS_NO_MACHINE);
        }
    }
    Ok(())
}

pub(in crate::misc::pdh) fn machines_for_source(source: &sources::Source) -> Result<Vec<String>, i32> {
    match source {
        sources::Source::Live => Ok(vec![format!(
            r"\\{}",
            crate::config::app_config().computer_name
        )]),
        sources::Source::Text(log) => {
            let mut list = Vec::new();
            let fallback = crate::config::app_config().computer_name;
            for raw in log.names() {
                if let Some(path) = Path::parse(raw) {
                    let host = path.machine.unwrap_or(&fallback);
                    push_unique_ci(&mut list, format!(r"\\{host}"));
                }
            }
            Ok(list)
        }
        sources::Source::Write(_) | sources::Source::SqlWrite(_) => Err(sources::INVALID_SOURCE),
    }
}

unsafe fn machines_from<T: Unit>(
    source: sources::Source,
    out: *mut T,
    len: *mut u32,
) -> Result<(), i32> {
    let list = machines_for_source(&source)?;
    deliver(out, len, &multi(list))
}

pub unsafe extern "win64" fn PdhEnumMachinesA(source: LPCSTR, out: LPSTR, len: *mut u32) -> i32 {
    source_from_name(source)
        .and_then(|s| machines_from(s, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumMachinesW(source: LPCWSTR, out: LPWSTR, len: *mut u32) -> i32 {
    source_from_name(source)
        .and_then(|s| machines_from(s, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumMachinesHA(source: usize, out: LPSTR, len: *mut u32) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| machines_from(s, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumMachinesHW(source: usize, out: LPWSTR, len: *mut u32) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| machines_from(s, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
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

pub(in crate::misc::pdh) fn objects_for_source(
    source: &sources::Source,
    machine: Option<&str>,
) -> Result<Vec<String>, i32> {
    match source {
        sources::Source::Live => {
            if let Some(m) = machine {
                if !is_local_machine(m.trim_start_matches('\\')) {
                    return Err(PDH_CSTATUS_NO_MACHINE);
                }
            }
            Ok(OBJECTS.iter().map(|&s| s.to_owned()).collect())
        }
        sources::Source::Text(log) => {
            let filter = match machine {
                Some(m) => {
                    let trimmed = m.trim_start_matches('\\');
                    if trimmed.is_empty() {
                        return Err(PDH_CSTATUS_NO_MACHINE);
                    }
                    Some(trimmed)
                }
                None => None,
            };
            let mut matched_machine = false;
            let mut list = Vec::new();
            for raw in log.names() {
                if let Some(path) = Path::parse(raw) {
                    if let Some(mf) = filter {
                        if !machine_matches(path.machine, mf) {
                            continue;
                        }
                    }
                    matched_machine = true;
                    push_unique_ci(&mut list, path.object.to_owned());
                }
            }
            if filter.is_some() && !matched_machine {
                return Err(PDH_CSTATUS_NO_MACHINE);
            }
            Ok(list)
        }
        sources::Source::Write(_) | sources::Source::SqlWrite(_) => Err(sources::INVALID_SOURCE),
    }
}

unsafe fn objects_from<T: Unit>(
    source: sources::Source,
    machine: *const T,
    out: *mut T,
    len: *mut u32,
    detail: u32,
) -> Result<(), i32> {
    let m = T::string(machine);
    let list = objects_for_source(&source, m.as_deref())?;
    detail_level(detail)?;
    deliver(out, len, &multi(list))
}
pub unsafe extern "win64" fn PdhEnumObjectsA(
    source: LPCSTR,
    machine: LPCSTR,
    out: LPSTR,
    len: *mut u32,
    detail: u32,
    _refresh: BOOL,
) -> i32 {
    source_from_name(source)
        .and_then(|s| objects_from(s, machine, out, len, detail))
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
    source_from_name(source)
        .and_then(|s| objects_from(s, machine, out, len, detail))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumObjectsHA(
    source: usize,
    machine: LPCSTR,
    out: LPSTR,
    len: *mut u32,
    detail: u32,
    _refresh: BOOL,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| objects_from(s, machine, out, len, detail))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumObjectsHW(
    source: usize,
    machine: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
    detail: u32,
    _refresh: BOOL,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| objects_from(s, machine, out, len, detail))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub(in crate::misc::pdh) fn items_for_source(
    source: &sources::Source,
    machine: Option<&str>,
    obj_name: &str,
) -> Result<(Vec<String>, Option<Vec<String>>), i32> {
    match source {
        sources::Source::Live => {
            if let Some(m) = machine {
                if !is_local_machine(m.trim_start_matches('\\')) {
                    return Err(PDH_CSTATUS_NO_MACHINE);
                }
            }
            let obj = object(obj_name)?;
            Ok((
                obj.counters.iter().map(|&s| s.to_owned()).collect(),
                obj.instances,
            ))
        }
        sources::Source::Text(log) => {
            let filter = match machine {
                Some(m) => {
                    let trimmed = m.trim_start_matches('\\');
                    if trimmed.is_empty() {
                        return Err(PDH_CSTATUS_NO_MACHINE);
                    }
                    Some(trimmed)
                }
                None => None,
            };
            let mut matched_machine = false;
            let mut counters = Vec::new();
            let mut instances = Vec::new();
            let mut seen_instances: Vec<(Option<String>, String, u32)> = Vec::new();
            let mut has_instance = false;
            for raw in log.names() {
                if let Some(path) = Path::parse(raw) {
                    if let Some(mf) = filter {
                        if !machine_matches(path.machine, mf) {
                            continue;
                        }
                    }
                    matched_machine = true;
                    if !path.object.eq_ignore_ascii_case(obj_name) {
                        continue;
                    }
                    push_unique_ci(&mut counters, path.counter.to_owned());
                    if let Some(inst) = path.instance.name {
                        has_instance = true;
                        let key = (
                            path.instance.parent.map(str::to_ascii_lowercase),
                            inst.to_ascii_lowercase(),
                            path.instance.index,
                        );
                        if !seen_instances.contains(&key) {
                            seen_instances.push(key);
                            let formatted = match path.instance.parent {
                                Some(parent) => format!("{parent}/{inst}"),
                                None => inst.to_owned(),
                            };
                            instances.push(formatted);
                        }
                    }
                }
            }
            if filter.is_some() && !matched_machine {
                return Err(PDH_CSTATUS_NO_MACHINE);
            }
            if counters.is_empty() {
                return Err(PDH_CSTATUS_NO_OBJECT);
            }
            Ok((counters, has_instance.then_some(instances)))
        }
        sources::Source::Write(_) | sources::Source::SqlWrite(_) => Err(sources::INVALID_SOURCE),
    }
}

unsafe fn items_from<T: Unit>(
    source: sources::Source,
    machine: *const T,
    name: *const T,
    counters: *mut T,
    counter_len: *mut u32,
    instances: *mut T,
    instance_len: *mut u32,
    detail: u32,
    flags: u32,
) -> Result<(), i32> {
    if source.live() {
        check_live_machine(machine)?;
    }
    detail_level(detail)?;
    if flags != 0 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let c = capacity(counters, counter_len)?;
    let i = capacity(instances, instance_len)?;
    let m = T::string(machine);
    let obj_name = T::string(name).ok_or(PDH_INVALID_ARGUMENT)?;
    let (ctr_list, inst_list) = items_for_source(&source, m.as_deref(), &obj_name)?;
    let counter_data = multi::<T, _>(ctr_list);
    // Singleton objects have *no* instance buffer. An instanced provider
    // with zero current instances instead returns an empty double-NUL list.
    let instance_data = inst_list.map(multi::<T, _>).unwrap_or_default();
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
    source_from_name(source)
        .and_then(|s| {
            items_from(
                s,
                machine,
                name,
                counters,
                counter_len,
                instances,
                instance_len,
                detail,
                flags,
            )
        })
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
    source_from_name(source)
        .and_then(|s| {
            items_from(
                s,
                machine,
                name,
                counters,
                counter_len,
                instances,
                instance_len,
                detail,
                flags,
            )
        })
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumObjectItemsHA(
    source: usize,
    machine: LPCSTR,
    name: LPCSTR,
    counters: LPSTR,
    counter_len: *mut u32,
    instances: LPSTR,
    instance_len: *mut u32,
    detail: u32,
    flags: u32,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| {
            items_from(
                s,
                machine,
                name,
                counters,
                counter_len,
                instances,
                instance_len,
                detail,
                flags,
            )
        })
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhEnumObjectItemsHW(
    source: usize,
    machine: LPCWSTR,
    name: LPCWSTR,
    counters: LPWSTR,
    counter_len: *mut u32,
    instances: LPWSTR,
    instance_len: *mut u32,
    detail: u32,
    flags: u32,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| {
            items_from(
                s,
                machine,
                name,
                counters,
                counter_len,
                instances,
                instance_len,
                detail,
                flags,
            )
        })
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
fn expand_log_paths(log: &sources::Log, text: &str, flags: u32) -> Result<Vec<String>, i32> {
    if flags & !7 != 0 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let clean = text.replace("#*)", ")");
    let pat = Path::parse(&clean).ok_or(PDH_INVALID_PATH)?;
    let keep_inst = flags & 2 != 0
        && (pat.instance.name.is_some_and(|s| s.contains('*'))
            || pat.instance.parent.is_some()
            || text.contains("#*)"));
    let raw_inst = if keep_inst {
        text.rsplit_once('\\')
            .and_then(|(head, _)| head.split_once('('))
            .map(|(_, tail)| format!("({tail}"))
    } else {
        None
    };
    let keep_counter = flags & 1 != 0 && pat.counter.contains('*');
    let mut any_machine = false;
    let mut any_object = false;
    let mut any_instance = false;
    let mut data = Vec::new();
    for raw in log.names() {
        let Some(col) = Path::parse(raw) else {
            continue;
        };
        if let Some(pm) = pat.machine {
            if !col.machine.is_some_and(|cm| matches(pm, cm)) {
                continue;
            }
        }
        any_machine = true;
        if !matches(pat.object, col.object) {
            continue;
        }
        any_object = true;
        let inst_match = match (col.instance.name, pat.instance.name) {
            (None, None) => true,
            (Some(ci), Some(pi)) => {
                matches(pi, ci)
                    && pat.instance.parent.map_or(true, |pp| {
                        pp == "*" || col.instance.parent.is_some_and(|cp| matches(pp, cp))
                    })
                    && (text.contains("#*)") || pat.instance.index == col.instance.index)
            }
            _ => false,
        };
        if !inst_match {
            continue;
        }
        any_instance = true;
        if !matches(pat.counter, col.counter) {
            continue;
        }
        let prefix = match col.machine {
            Some(m) => format!(r"\\{m}\"),
            None => "\\".to_owned(),
        };
        let inst_part = if let Some(ref kept) = raw_inst {
            kept.clone()
        } else if let Some(ci) = col.instance.name {
            let mut s = String::from("(");
            if let Some(parent) = col.instance.parent {
                s.push_str(parent);
                s.push('/');
            }
            s.push_str(ci);
            if col.instance.index != 0 {
                s.push('#');
                s.push_str(&col.instance.index.to_string());
            }
            s.push(')');
            s
        } else {
            String::new()
        };
        let ctr_part = if keep_counter {
            pat.counter
        } else {
            col.counter
        };
        push_unique_ci(
            &mut data,
            format!(r"{prefix}{}{inst_part}\{ctr_part}", col.object),
        );
    }
    if data.is_empty() {
        return Err(if !any_machine {
            PDH_CSTATUS_NO_MACHINE
        } else if !any_object {
            PDH_CSTATUS_NO_OBJECT
        } else if !any_instance {
            PDH_CSTATUS_NO_INSTANCE
        } else {
            PDH_CSTATUS_NO_COUNTER
        });
    }
    Ok(data)
}

unsafe fn expand_from<T: Unit>(
    source: sources::Source,
    wildcard: *const T,
    out: *mut T,
    len: *mut u32,
    flags: u32,
) -> Result<(), i32> {
    let text = T::string(wildcard).ok_or(PDH_INVALID_ARGUMENT)?;
    let expanded = match &source {
        sources::Source::Live => expand_paths(&text, flags)?,
        sources::Source::Text(log) => expand_log_paths(log, &text, flags)?,
        sources::Source::Write(_) | sources::Source::SqlWrite(_) => {
            return Err(sources::INVALID_SOURCE)
        }
    };
    deliver(out, len, &multi(expanded))
}
pub unsafe extern "win64" fn PdhExpandWildCardPathA(
    source: LPCSTR,
    path: LPCSTR,
    out: LPSTR,
    len: *mut u32,
    flags: u32,
) -> i32 {
    source_from_name(source)
        .and_then(|s| expand_from(s, path, out, len, flags))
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
    source_from_name(source)
        .and_then(|s| expand_from(s, path, out, len, flags))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhExpandWildCardPathHA(
    source: usize,
    path: LPCSTR,
    out: LPSTR,
    len: *mut u32,
    flags: u32,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| expand_from(s, path, out, len, flags))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhExpandWildCardPathHW(
    source: usize,
    path: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
    flags: u32,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| expand_from(s, path, out, len, flags))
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

unsafe fn default_object_from<T: Unit>(
    source: sources::Source,
    machine: *const T,
    out: *mut T,
    len: *mut u32,
) -> Result<(), i32> {
    if !sources::out(len as usize, 4) {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let m = T::string(machine);
    let objs = objects_for_source(&source, m.as_deref())?;
    let chosen = objs
        .iter()
        .find(|o| o.eq_ignore_ascii_case("Processor"))
        .cloned()
        .or_else(|| objs.into_iter().next())
        .ok_or(PDH_CSTATUS_NO_OBJECT)?;
    let status = write_string(&chosen, out, len);
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

unsafe fn default_counter_from<T: Unit>(
    source: sources::Source,
    machine: *const T,
    object_name: *const T,
    out: *mut T,
    len: *mut u32,
) -> Result<(), i32> {
    if !sources::out(len as usize, 4) {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let Some(obj_name) = T::string(object_name).filter(|s| !s.is_empty()) else {
        return Err(PDH_INVALID_ARGUMENT);
    };
    let m = T::string(machine);
    let (counters, _) = items_for_source(&source, m.as_deref(), &obj_name)?;
    let chosen = if obj_name.eq_ignore_ascii_case("Processor")
        || obj_name.eq_ignore_ascii_case("Processor Information")
        || obj_name.eq_ignore_ascii_case("Process")
    {
        counters
            .iter()
            .find(|c| c.eq_ignore_ascii_case("% Processor Time"))
            .cloned()
            .or_else(|| counters.into_iter().next())
    } else {
        counters.into_iter().next()
    }
    .ok_or(PDH_CSTATUS_NO_COUNTER)?;
    let status = write_string(&chosen, out, len);
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

pub unsafe extern "win64" fn PdhGetDefaultPerfObjectA(
    source: LPCSTR,
    machine: LPCSTR,
    out: LPSTR,
    len: *mut u32,
) -> i32 {
    source_from_name(source)
        .and_then(|s| default_object_from(s, machine, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhGetDefaultPerfObjectW(
    source: LPCWSTR,
    machine: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> i32 {
    source_from_name(source)
        .and_then(|s| default_object_from(s, machine, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhGetDefaultPerfObjectHA(
    source: usize,
    machine: LPCSTR,
    out: LPSTR,
    len: *mut u32,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| default_object_from(s, machine, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhGetDefaultPerfObjectHW(
    source: usize,
    machine: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| default_object_from(s, machine, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhGetDefaultPerfCounterA(
    source: LPCSTR,
    machine: LPCSTR,
    object_name: LPCSTR,
    out: LPSTR,
    len: *mut u32,
) -> i32 {
    source_from_name(source)
        .and_then(|s| default_counter_from(s, machine, object_name, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhGetDefaultPerfCounterW(
    source: LPCWSTR,
    machine: LPCWSTR,
    object_name: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> i32 {
    source_from_name(source)
        .and_then(|s| default_counter_from(s, machine, object_name, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhGetDefaultPerfCounterHA(
    source: usize,
    machine: LPCSTR,
    object_name: LPCSTR,
    out: LPSTR,
    len: *mut u32,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| default_counter_from(s, machine, object_name, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn PdhGetDefaultPerfCounterHW(
    source: usize,
    machine: LPCWSTR,
    object_name: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> i32 {
    sources::Source::lookup(source)
        .and_then(|s| default_counter_from(s, machine, object_name, out, len))
        .err()
        .unwrap_or(ERROR_SUCCESS)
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

    #[test]
    fn handle_discovery_and_defaults_support_live_and_bound_text_logs() {
        unsafe {
            // Live default object & counter with sizing probes.
            let mut n = 0u32;
            assert_eq!(PdhGetDefaultPerfObjectA(null(), null(), null_mut(), &mut n), PDH_MORE_DATA);
            let mut obj_buf = vec![0xccu8; n as usize + 1];
            assert_eq!(PdhGetDefaultPerfObjectA(null(), null(), obj_buf.as_mut_ptr(), &mut n), ERROR_SUCCESS);
            assert_eq!(crate::strings::from_ansi(obj_buf.as_ptr()), "Processor");
            assert_eq!(obj_buf[n as usize], 0xcc);

            let mut cn = 0u32;
            assert_eq!(
                PdhGetDefaultPerfCounterA(null(), null(), c"Processor".as_ptr().cast(), null_mut(), &mut cn),
                PDH_MORE_DATA
            );
            let mut ctr_buf = vec![0xccu8; cn as usize + 1];
            assert_eq!(
                PdhGetDefaultPerfCounterA(null(), null(), c"Processor".as_ptr().cast(), ctr_buf.as_mut_ptr(), &mut cn),
                ERROR_SUCCESS
            );
            assert_eq!(crate::strings::from_ansi(ctr_buf.as_ptr()), "% Processor Time");

            // Bound CSV log discovery via H-variants, including multi-instance preservation (#0 and #1).
            let csv = concat!(
                "\"(PDH-CSV 4.0) (UTC)(0)\",\"\\\\RECBOX\\Memory\\Available MBytes\",",
                "\"\\\\RECBOX\\Processor(0)\\% Processor Time\",",
                "\"\\\\RECBOX\\Process(svchost)\\Working Set\",",
                "\"\\\\RECBOX\\Process(svchost)\\Private Bytes\",",
                "\"\\\\RECBOX\\Process(svchost#1)\\Working Set\"\r\n",
                "\"03/15/2026 10:05:00.000\",\"128\",\"12.5\",\"1000\",\"500\",\"2000\"\r\n"
            );
            let root = std::env::temp_dir().join(format!(
                "pdh-enum-{}-{}",
                std::process::id(),
                now_filetime()
            ));
            std::fs::create_dir(&root).unwrap();
            let file = root.join("enum.csv");
            std::fs::write(&file, csv).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"S:\", &root);

            let mut hsrc = 0usize;
            assert_eq!(PdhBindInputDataSourceA(&mut hsrc, b"S:\\enum.csv\0\0".as_ptr()), ERROR_SUCCESS);

            let mut mlen = 0u32;
            assert_eq!(PdhEnumMachinesHA(hsrc, null_mut(), &mut mlen), PDH_MORE_DATA);
            let mut mbuf = vec![0u8; mlen as usize];
            assert_eq!(PdhEnumMachinesHA(hsrc, mbuf.as_mut_ptr(), &mut mlen), ERROR_SUCCESS);
            assert_eq!(crate::strings::from_ansi(mbuf.as_ptr()), r"\\RECBOX");

            let mut olen = 0u32;
            assert_eq!(PdhEnumObjectsHA(hsrc, c"\\RECBOX".as_ptr().cast(), null_mut(), &mut olen, 400, 0), PDH_MORE_DATA);
            let mut obuf = vec![0u8; olen as usize];
            assert_eq!(PdhEnumObjectsHA(hsrc, c"\\RECBOX".as_ptr().cast(), obuf.as_mut_ptr(), &mut olen, 400, 0), ERROR_SUCCESS);
            assert_eq!(crate::strings::from_ansi(obuf.as_ptr()), "Memory");

            // PdhEnumObjectItemsHA preserves both svchost (#0) and svchost (#1) without collapsing them,
            // while deduplicating multiple counters on the same instance (#0).
            let mut pclen = 0u32;
            let mut pilen = 0u32;
            assert_eq!(
                PdhEnumObjectItemsHA(
                    hsrc,
                    c"\\RECBOX".as_ptr().cast(),
                    c"Process".as_ptr().cast(),
                    null_mut(),
                    &mut pclen,
                    null_mut(),
                    &mut pilen,
                    400,
                    0
                ),
                PDH_MORE_DATA
            );
            let mut pcbuf = vec![0u8; pclen as usize];
            let mut pibuf = vec![0u8; pilen as usize];
            assert_eq!(
                PdhEnumObjectItemsHA(
                    hsrc,
                    c"\\RECBOX".as_ptr().cast(),
                    c"Process".as_ptr().cast(),
                    pcbuf.as_mut_ptr(),
                    &mut pclen,
                    pibuf.as_mut_ptr(),
                    &mut pilen,
                    400,
                    0
                ),
                ERROR_SUCCESS
            );
            let p_insts: Vec<&str> = pibuf[..pilen as usize]
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| std::str::from_utf8(s).unwrap())
                .collect();
            assert_eq!(p_insts, vec!["svchost", "svchost"]);
            let p_ctrs: Vec<&str> = pcbuf[..pclen as usize]
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| std::str::from_utf8(s).unwrap())
                .collect();
            assert_eq!(p_ctrs, vec!["Working Set", "Private Bytes"]);

            let mut dlen = 0u32;
            assert_eq!(PdhGetDefaultPerfObjectHA(hsrc, null(), null_mut(), &mut dlen), PDH_MORE_DATA);
            let mut dbuf = vec![0u8; dlen as usize];
            assert_eq!(PdhGetDefaultPerfObjectHA(hsrc, null(), dbuf.as_mut_ptr(), &mut dlen), ERROR_SUCCESS);
            assert_eq!(crate::strings::from_ansi(dbuf.as_ptr()), "Processor");

            let mut xlen = 0u32;
            assert_eq!(
                PdhExpandWildCardPathHA(hsrc, c"\\Processor(*)\\*".as_ptr().cast(), null_mut(), &mut xlen, 0),
                PDH_MORE_DATA
            );
            let mut xbuf = vec![0u8; xlen as usize];
            assert_eq!(
                PdhExpandWildCardPathHA(hsrc, c"\\Processor(*)\\*".as_ptr().cast(), xbuf.as_mut_ptr(), &mut xlen, 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                crate::strings::from_ansi(xbuf.as_ptr()),
                r"\\RECBOX\Processor(0)\% Processor Time"
            );

            assert_eq!(PdhCloseLog(hsrc, 0), ERROR_SUCCESS);
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
