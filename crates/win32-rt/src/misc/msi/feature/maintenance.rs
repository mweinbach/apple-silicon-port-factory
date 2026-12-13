// SPDX-License-Identifier: LGPL-2.1-or-later
//! Choose features using the same CostFinalize plan as the public session
//! APIs. The Installer's "Installing a Missing Component" procedure selects
//! the least expensive linked feature and never installs an isolated file.
//! No payload is copied, launched or removed from a guest drive here.

use super::*;

mod media;

const ERROR_INSTALL_SOURCE_ABSENT: u32 = 1612;
const ERROR_BAD_CONFIGURATION: u32 = 1610;

pub(in crate::misc::msi) enum Request {
    Configure(String, INSTALLSTATE),
    Reinstall(String, u32),
    Component(String, INSTALLSTATE),
    File(String),
}

pub(in crate::misc::msi) struct Publication {
    pub(in crate::misc::msi) name: String,
    pub(in crate::misc::msi) parent: String,
    pub(in crate::misc::msi) data: Option<String>,
    pub(in crate::misc::msi) paths: Vec<(String, String)>,
    pub(in crate::misc::msi) remove_sources: Vec<String>,
}

fn linked(plan: &Plan, id: usize, state: INSTALLSTATE) -> Result<(usize, INSTALLSTATE), u32> {
    let component = &plan.components[id];
    if !component.enabled {
        return Err(ERROR_UNKNOWN_COMPONENT);
    }
    let mut best = None;
    for &id in &component.features {
        let f = &plan.features[id];
        let action = if state == INSTALLSTATE_DEFAULT {
            f.placement()
        } else {
            state
        };
        if f.level <= 0 || plan.valid_states(f) & (1 << action) == 0 {
            continue;
        }
        let candidate = (plan.projected_cost(f, action)?, id, action);
        if best.is_none_or(|prev| candidate < prev) {
            best = Some(candidate);
        }
    }
    best.map(|(_, id, action)| (id, action))
        .ok_or(ERROR_UNKNOWN_FEATURE)
}

fn select(plan: &Plan, request: &Request) -> Result<Vec<(usize, INSTALLSTATE)>, u32> {
    let (id, state) = match request {
        Request::Configure(name, requested) => {
            let &id = plan.feature_ids.get(name).ok_or(ERROR_UNKNOWN_FEATURE)?;
            let state = if *requested == INSTALLSTATE_DEFAULT {
                plan.features[id].placement()
            } else {
                *requested
            };
            (id, state)
        }
        Request::Reinstall(name, _) => {
            // Reinstall neither parents nor descendants. ALL is the value
            // used by Windows Installer to select every installed feature.
            let mut chosen = Vec::new();
            for (id, f) in plan.features.iter().enumerate() {
                if (name == "ALL" || f.name == *name)
                    && matches!(f.state.installed, INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE)
                {
                    chosen.push((id, f.state.installed));
                }
            }
            return if chosen.is_empty() {
                Err(ERROR_UNKNOWN_FEATURE)
            } else {
                Ok(chosen)
            };
        }
        Request::Component(guid, state) => {
            let mut ids = plan.components.iter().enumerate().filter_map(|(i, c)| {
                c.guid
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(guid))
                    .then_some(i)
            });
            let id = ids.next().ok_or(ERROR_UNKNOWN_COMPONENT)?;
            if ids.next().is_some() {
                return Err(ERROR_BAD_CONFIGURATION);
            }
            linked(plan, id, *state)?
        }
        Request::File(name) => {
            let &(id, _) = plan.file_ids.get(name).ok_or(ERROR_UNKNOWN_COMPONENT)?;
            linked(plan, id, INSTALLSTATE_DEFAULT)?
        }
    };
    let mut chosen = vec![(id, state)];
    if state != INSTALLSTATE_ABSENT {
        let mut next = plan.features[id].parent;
        while let Some(parent) = next {
            let f = &plan.features[parent];
            if !matches!(f.state.installed, INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE) {
                let action = if state == INSTALLSTATE_ADVERTISED && f.can_advertise() {
                    INSTALLSTATE_ADVERTISED
                } else {
                    f.placement()
                };
                chosen.push((parent, action));
            }
            next = f.parent;
        }
    }
    if matches!(request, Request::Configure(..)) {
        let mut pending = plan.features[id].children.clone();
        while let Some(child) = pending.pop() {
            let f = &plan.features[child];
            let action = if state == INSTALLSTATE_ADVERTISED && !f.can_advertise() {
                INSTALLSTATE_ABSENT
            } else {
                state
            };
            if f.level > 0 || action == INSTALLSTATE_ABSENT {
                chosen.push((child, action));
            }
            pending.extend(f.children.iter().copied());
        }
    }
    Ok(chosen)
}

fn local_component(
    c: &Component,
    paths: &Targets,
    charge: &files::Charges,
    drives: &Drives,
) -> Result<(String, String), u32> {
    if c.assembly
        || c.attrs & (4 | 0x20) != 0
        || c.install_action(INSTALLSTATE_LOCAL) != INSTALLSTATE_LOCAL
    {
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    let guid = c
        .guid
        .as_ref()
        .filter(|s| is_valid_guid_braced(s))
        .ok_or(ERROR_BAD_CONFIGURATION)?;
    let directory = paths.directory(&c.directory)?;
    let Some(dir) = drives.lookup(directory)? else {
        return Err(ERROR_INSTALL_SOURCE_ABSENT);
    };
    if !dir.is_dir() {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    let mut key = None;
    for file in &c.files {
        let filename = format!("{directory}{}", file.name);
        if !drives
            .lookup(&filename)?
            .is_some_and(|target| target.is_file())
        {
            return Err(ERROR_INSTALL_SOURCE_ABSENT);
        }
        if c.key.as_ref() == Some(&file.id) {
            key = Some(filename);
        }
    }
    if charge.pending_copy {
        // A requested replacement may not become a registration-only
        // repair. The action fails even if a file of equal size is present.
        return Err(ERROR_INSTALL_FAILURE);
    }
    let key = if c.key.is_some() {
        key.ok_or(ERROR_BAD_CONFIGURATION)?
    } else {
        directory.to_owned()
    };
    Ok((guid.clone(), key))
}

// Removing a run-from-source registration never removes media files.
fn detach(
    c: &Component,
    retained: bool,
    removed: &mut HashSet<String>,
    sources: &mut Vec<String>,
) -> Result<(), u32> {
    if retained || c.state.installed == INSTALLSTATE_ABSENT {
        return Ok(());
    }
    if c.state.installed != INSTALLSTATE_SOURCE || c.attrs & 0x10 != 0 {
        // Local or permanent components require a separate uninstall action.
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    let guid = c
        .guid
        .as_deref()
        .filter(|s| is_valid_guid_braced(s))
        .ok_or(ERROR_BAD_CONFIGURATION)?;
    if removed.insert(guid.to_ascii_uppercase()) {
        sources.push(guid.to_owned());
    }
    Ok(())
}

fn publications(
    inst: &MsiInstall,
    request: &Request,
    source: Option<&str>,
    schedule: &execution::Schedule,
) -> Result<Vec<Publication>, u32> {
    let plan = &inst.feature_plan;
    let chosen = select(plan, request)?;
    if !plan.finalized || !schedule.features {
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    if matches!(request, Request::Reinstall(_, mode) if mode & 0x400 != 0) {
        // REINSTALLMODE_PACKAGE requires the original source package,
        // which is distinct from the stripped local installation cache.
        return Err(if source.is_none() {
            ERROR_INSTALL_SOURCE_ABSENT
        } else {
            ERROR_FUNCTION_NOT_CALLED
        });
    }
    let mut desired: Vec<_> = plan.features.iter().map(|f| f.state.installed).collect();
    for &(id, state) in &chosen {
        desired[id] = state;
    }
    let mut removed = HashSet::new();
    let needs_source = chosen.iter().any(|&(id, state)| {
        plan.features[id].components.iter().any(|&i| {
            let component = &plan.components[i];
            component.enabled
                && !component.transitive_removal
                && component.install_action(state) == INSTALLSTATE_SOURCE
        })
    });
    let media = needs_source
        .then(|| media::Media::load(inst, source))
        .transpose()?;
    let targets = Targets::resolve(inst, None)?;
    let charges = files::calculate(inst, &targets)?;
    let drives = Drives(crate::path::list_mounts());
    let mut changes = Vec::new();
    let mut seen = HashSet::new();
    for (id, state) in chosen {
        let feature = &plan.features[id];
        if feature.name.encode_utf16().count() > 38
            || !seen.insert(feature.name.to_ascii_lowercase())
            || (state != INSTALLSTATE_ABSENT && feature.level <= 0)
            || plan.valid_states(feature) & (1 << state) == 0
        {
            return Err(ERROR_INSTALL_FAILURE);
        }
        let mut parent = feature
            .parent
            .map(|p| plan.features[p].name.clone())
            .unwrap_or_default();
        let mut paths = Vec::new();
        let mut remove_sources = Vec::new();
        let data = match state {
            INSTALLSTATE_ADVERTISED | INSTALLSTATE_ABSENT => {
                if !feature.components.is_empty()
                    && matches!(
                        feature.state.installed,
                        INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE
                    )
                {
                    for &index in &feature.components {
                        let c = &plan.components[index];
                        let retained = c.features.iter().any(|&other| {
                            matches!(desired[other], INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE)
                        });
                        detach(c, retained, &mut removed, &mut remove_sources)?;
                    }
                }
                if state == INSTALLSTATE_ABSENT {
                    parent.insert(0, '\u{6}');
                }
                None
            }
            INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE => {
                let mut data = String::new();
                let mut has_source = false;
                for &i in &feature.components {
                    let c = &plan.components[i];
                    if c.transitive_removal {
                        detach(c, false, &mut removed, &mut remove_sources)?;
                        continue;
                    }
                    if !c.enabled {
                        // An unsatisfied component condition excludes the
                        // component from this feature's published key list.
                        continue;
                    }
                    let (guid, path) = if c.install_action(state) == INSTALLSTATE_SOURCE {
                        has_source = true;
                        media
                            .as_ref()
                            .ok_or(ERROR_INSTALL_SOURCE_ABSENT)?
                            .component(inst, c, &drives)?
                    } else {
                        local_component(c, &targets, &charges[i], &drives)?
                    };
                    data.push_str(&descriptor::encode_guid(&guid).ok_or(ERROR_BAD_CONFIGURATION)?);
                    paths.push((guid, path));
                }
                if state == INSTALLSTATE_SOURCE && !has_source {
                    return Err(ERROR_INSTALL_FAILURE);
                }
                if !parent.is_empty() {
                    data.push('\u{2}');
                    data.push_str(&parent);
                }
                Some(data)
            }
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        if !schedule.components && (!paths.is_empty() || !remove_sources.is_empty()) {
            return Err(ERROR_FUNCTION_NOT_CALLED);
        }
        changes.push(Publication {
            name: feature.name.clone(),
            parent,
            data,
            paths,
            remove_sources,
        });
    }
    Ok(changes)
}

fn reinstall_mode(mode: u32) -> String {
    [
        (2, 'p'),
        (4, 'o'),
        (8, 'e'),
        (16, 'd'),
        (32, 'c'),
        (64, 'a'),
        (128, 'm'),
        (256, 'u'),
        (512, 's'),
        (1024, 'v'),
    ]
    .into_iter()
    .filter_map(|(flag, c)| (mode & flag != 0).then_some(c))
    .collect()
}

pub(in crate::misc::msi) fn prepare(
    h: MSIHANDLE,
    request: &Request,
    source: Option<&str>,
) -> Result<Vec<Publication>, u32> {
    let mode = match request {
        Request::Reinstall(_, value) => reinstall_mode(*value),
        Request::File(_) | Request::Component(..) => String::from("p"),
        Request::Configure(..) => String::from("omus"),
    };
    let (key, value) = match request {
        Request::Reinstall(value, _) => ("REINSTALL", value),
        Request::File(value) => ("FILEADDDEFAULT", value),
        Request::Component(value, state) => (
            match *state {
                INSTALLSTATE_LOCAL => "COMPADDLOCAL",
                INSTALLSTATE_SOURCE => "COMPADDSOURCE",
                _ => "COMPADDDEFAULT",
            },
            value,
        ),
        Request::Configure(value, state) => (
            match *state {
                INSTALLSTATE_LOCAL => "ADDLOCAL",
                INSTALLSTATE_SOURCE => "ADDSOURCE",
                INSTALLSTATE_ADVERTISED => "ADVERTISE",
                INSTALLSTATE_ABSENT => "REMOVE",
                _ => "ADDDEFAULT",
            },
            value,
        ),
    };
    let status = with_install(h, |inst| {
        inst.properties.insert("REINSTALLMODE".into(), mode);
        inst.properties.insert(key.into(), value.clone());
        if let Some(source) = source {
            inst.properties
                .insert("SourceDir".into(), source.to_owned());
        }
        Ok(())
    });
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    let schedule = execution::schedule(h, false)?;
    let mut changes = Vec::new();
    let status = with_install(h, |inst| {
        changes = publications(inst, request, source, &schedule)?;
        Ok(())
    });
    if status == ERROR_SUCCESS {
        Ok(changes)
    } else {
        Err(status)
    }
}
