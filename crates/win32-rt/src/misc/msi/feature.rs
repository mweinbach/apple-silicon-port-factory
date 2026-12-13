//! Session feature selection and disk costs. Adapted from Wine 12.0-rc2
//! dlls/msi/{action.c,format.c,install.c,msi.c,msipriv.h} and include/{msiquery.h,msidefs.h}.
//! Copyright 2004-2005 Aric Stewart and 2002-2005 Mike McCormack for CodeWeavers.
//! LGPL-2.1-or-later. Planning does not install files or publish registration.
mod cost;
mod drive;
mod files;
mod font;
pub(super) mod maintenance;
mod script;
mod search;
mod selection;
mod targets;
mod upgrade;

use targets::Targets;

use cost::{calculate_costs, validate_space};
use drive::{drive_letter, existing_version, version_tuple, Drives};
use interchange::valid_leaf;

use super::*;
use crate::strings::{from_ansi_opt, from_wide_opt};
use std::collections::HashSet;
use std::ptr::{null, null_mut};

const ERROR_INSTALL_FAILURE: u32 = 1603;
const ERROR_FUNCTION_NOT_CALLED: u32 = 1626;
const FAVOR_SOURCE: u32 = 1;
const FOLLOW_PARENT: u32 = 2;
const FAVOR_ADVERTISE: u32 = 4;
const DISALLOW_ADVERTISE: u32 = 8;
const SOURCE_ONLY: u32 = 1;
const OPTIONAL: u32 = 2;

#[derive(Clone, Copy)]
struct State {
    installed: INSTALLSTATE,
    action: INSTALLSTATE,
}

const UNKNOWN: State = State {
    installed: INSTALLSTATE_UNKNOWN,
    action: INSTALLSTATE_UNKNOWN,
};

struct Feature {
    name: String,
    parent: Option<usize>,
    children: Vec<usize>,
    components: Vec<usize>,
    attrs: u32,
    base_level: i32,
    level: i32,
    request: Option<INSTALLSTATE>,
    property_request: Option<INSTALLSTATE>,
    state: State,
}

impl Feature {
    fn can_advertise(&self) -> bool {
        // No shell activation of advertised installer descriptors here.
        self.attrs & (DISALLOW_ADVERTISE | 0x20) == 0
    }

    // ADDDEFAULT resolves the actual install location even when a feature
    // would ordinarily advertise on the first run (Feature table, bit 4).
    fn placement(&self) -> INSTALLSTATE {
        if self.attrs & FAVOR_SOURCE != 0 {
            INSTALLSTATE_SOURCE
        } else {
            INSTALLSTATE_LOCAL
        }
    }

    fn default_action(&self) -> INSTALLSTATE {
        if self.attrs & FAVOR_ADVERTISE != 0 && self.can_advertise() {
            INSTALLSTATE_ADVERTISED
        } else {
            self.placement()
        }
    }
}

struct Component {
    guid: Option<String>,
    directory: String,
    attrs: u32,
    condition: String,
    key: Option<String>,
    enabled: bool,
    transitive_removal: bool,
    assembly: bool,
    compressed: bool,
    features: Vec<usize>,
    files: Vec<PackageFile>,
    state: State,
    cost: i32,
    rollback: i64,
    reserves: BTreeMap<u8, cost::Reservation>,
    drive: Option<u8>,
}

struct PackageFile {
    id: String,
    name: String,
    media_name: Option<String>,
    size: i32,
    rule: files::Rule,
    checksum: bool,
}

/// All identifiers, links and actions belong to this package handle. The
/// installed state is independent of any requests made during this session.
#[derive(Default)]
pub(super) struct Plan {
    derived_paths: HashMap<String, String>,
    installed_paths: HashMap<String, String>,
    primary: Option<u8>,
    found_related: bool,
    migrated: bool,
    set_preselected: bool,
    initialized: bool,
    finalized: bool,
    features: Vec<Feature>,
    components: Vec<Component>,
    feature_ids: HashMap<String, usize>,
    component_ids: HashMap<String, usize>,
    file_ids: HashMap<String, (usize, usize)>,
    // Parent before child. Traversals never recurse on package-supplied data.
    order: Vec<usize>,
}

pub(super) struct Row<'a>(&'a MsiTable, &'a [FieldVal]);

pub(super) fn rows<'a>(db: &'a MsiDatabase, name: &str) -> impl Iterator<Item = Row<'a>> {
    db.find_table_key(name)
        .and_then(|key| db.tables.get(&key))
        .into_iter()
        .flat_map(|t| t.rows.iter().map(move |r| Row(t, r)))
}

impl<'a> Row<'a> {
    fn field(&self, key: &str) -> Option<&'a FieldVal> {
        self.1.get(self.0.col_index(key)?)
    }
    pub(super) fn text(&self, key: &str) -> Option<&'a str> {
        match self.field(key)? {
            FieldVal::Str(s) if !s.is_empty() => Some(s),
            _ => None,
        }
    }
    pub(super) fn number(&self, key: &str) -> Option<i32> {
        match self.field(key)? {
            FieldVal::Int(n) => Some(*n),
            FieldVal::Str(s) => s.parse().ok(),
            _ => None,
        }
    }
    pub(super) fn required(&self, key: &str) -> Result<&'a str, u32> {
        self.text(key).ok_or(ERROR_INSTALL_PACKAGE_INVALID)
    }
}

/// Resolve the complete tree before publishing anything. Even though MSI
/// identifiers are case sensitive, the registry value names are not.
pub(super) fn advertised_features(
    db: &MsiDatabase,
    properties: &HashMap<String, String>,
) -> Result<Vec<(String, String)>, u32> {
    let mut plan = Plan::load(db)?;
    for row in rows(db, "Condition") {
        let key = row.required("Feature_")?;
        let index = plan.feature_ids.get(key).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let level = row.number("Level").filter(|n| (0..=32767).contains(n))
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let expression = row.text("Condition").unwrap_or_default();
        match condition::evaluate_properties(properties, expression) {
            MSICONDITION_TRUE => plan.features[*index].level = level,
            MSICONDITION_FALSE | MSICONDITION_NONE => (),
            _ => return Err(ERROR_INSTALL_PACKAGE_INVALID),
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut values = Vec::with_capacity(plan.features.len());
    for id in &plan.order {
        let f = &plan.features[*id];
        if f.name.len() > 38
            || !f.name.bytes().enumerate().all(|(i, c)| {
                c.is_ascii_alphabetic() || c == b'_' || (i > 0 && (c.is_ascii_digit() || c == b'.'))
            })
            || !seen.insert(f.name.to_ascii_lowercase())
        {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        let mut parent = f.parent.map(|id| plan.features[id].name.clone()).unwrap_or_default();
        if f.level <= 0 || !f.can_advertise() {
            parent.insert(0, '\u{6}');
        }
        values.push((f.name.clone(), parent));
    }
    Ok(values)
}

impl Plan {
    fn load(db: &MsiDatabase) -> Result<Self, u32> {
        let mut plan = Plan::default();
        let mut parents = Vec::new();
        for row in rows(db, "Feature") {
            let name = row.required("Feature")?.to_owned();
            if plan
                .feature_ids
                .insert(name.clone(), plan.features.len())
                .is_some()
            {
                return Err(ERROR_INSTALL_PACKAGE_INVALID);
            }
            parents.push(row.text("Feature_Parent"));
            let level = row.number("Level").unwrap_or_default();
            plan.features.push(Feature {
                name,
                parent: None,
                children: Vec::new(),
                components: Vec::new(),
                attrs: row.number("Attributes").unwrap_or_default() as u32,
                base_level: level,
                level,
                request: None,
                property_request: None,
                state: UNKNOWN,
            });
        }
        for (child, parent) in parents.into_iter().enumerate() {
            if let Some(name) = parent {
                let &p = plan
                    .feature_ids
                    .get(name)
                    .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
                plan.features[p].children.push(child);
                plan.features[child].parent = Some(p);
            } else {
                plan.order.push(child);
            }
        }
        let mut i = 0;
        while i < plan.order.len() {
            plan.order
                .extend_from_slice(&plan.features[plan.order[i]].children);
            i += 1;
        }
        if plan.order.len() != plan.features.len() {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }

        for row in rows(db, "Component") {
            let id = row.required("Component")?;
            if plan
                .component_ids
                .insert(id.to_owned(), plan.components.len())
                .is_some()
            {
                return Err(ERROR_INSTALL_PACKAGE_INVALID);
            }
            plan.components.push(Component {
                guid: row.text("ComponentId").map(str::to_owned),
                directory: row.text("Directory_").unwrap_or_default().to_owned(),
                attrs: row.number("Attributes").unwrap_or_default() as u32,
                condition: row.text("Condition").unwrap_or_default().to_owned(),
                key: row.text("KeyPath").map(str::to_owned),
                enabled: false,
                transitive_removal: false,
                assembly: false,
                compressed: false,
                features: Vec::new(),
                files: Vec::new(),
                state: UNKNOWN,
                cost: 0,
                rollback: 0,
                reserves: BTreeMap::new(),
                drive: None,
            });
        }
        let mut links = HashSet::new();
        for row in rows(db, "FeatureComponents") {
            let (Some(&f), Some(&c)) = (
                plan.feature_ids.get(row.required("Feature_")?),
                plan.component_ids.get(row.required("Component_")?),
            ) else {
                continue;
            };
            if links.insert((f, c)) {
                plan.features[f].components.push(c);
                plan.components[c].features.push(f);
                plan.components[c].enabled = true;
            }
        }
        for row in rows(db, "MsiAssembly") {
            if let Some(&id) = row
                .text("Component_")
                .and_then(|s| plan.component_ids.get(s))
            {
                plan.components[id].assembly = row.text("File_Application").is_none();
            }
        }
        let source = match db.summary.get(&15) {
            Some(SummaryProp::Int(n)) => *n,
            _ => 0,
        };
        let patched: HashSet<_> = rows(db, "Patch")
            .filter_map(|row| row.text("File_"))
            .collect();
        for row in rows(db, "File") {
            let Some(&id) = plan.component_ids.get(row.required("Component_")?) else {
                continue;
            };
            let file = row.required("File")?;
            let field = row.required("FileName")?;
            let (short, name) = field.split_once('|').unwrap_or((field, field));
            let media_name =
                (source & 1 != 0 && !short.is_empty() && short != name).then(|| short.to_owned());
            if !valid_leaf(name) || media_name.as_deref().is_some_and(|s| !valid_leaf(s)) {
                return Err(ERROR_INSTALL_PACKAGE_INVALID);
            }
            let size = row
                .number("FileSize")
                .filter(|n| *n >= 0)
                .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
            let attrs = row.number("Attributes").unwrap_or_default();
            let component = &mut plan.components[id];
            // Admin images use the summary flag, otherwise a file can
            // override the default compression or be added by a patch.
            component.compressed |= patched.contains(file)
                || if source & 4 != 0 {
                    source & 2 != 0
                } else {
                    attrs & 0x5000 != 0 || (attrs & 0x2000 == 0 && source & 2 != 0)
                };
            if plan
                .file_ids
                .insert(file.to_owned(), (id, component.files.len()))
                .is_some()
            {
                return Err(ERROR_INSTALL_PACKAGE_INVALID);
            }
            component.files.push(PackageFile {
                id: file.into(),
                name: name.into(),
                media_name,
                size,
                rule: files::Rule::load(&row)?,
                checksum: attrs & 0x400 != 0,
            });
        }
        files::link(&mut plan, db)?;
        plan.initialized = true;
        Ok(plan)
    }

    fn feature(&self, name: &str) -> Result<&Feature, u32> {
        self.feature_ids
            .get(name)
            .map(|&id| &self.features[id])
            .ok_or(ERROR_UNKNOWN_FEATURE)
    }

    fn component(&self, name: &str) -> Result<&Component, u32> {
        self.component_ids
            .get(name)
            .map(|&id| &self.components[id])
            .ok_or(ERROR_UNKNOWN_COMPONENT)
    }

    fn state(&self, name: &str, feature: bool) -> Result<State, u32> {
        if feature {
            return Ok(self.feature(name)?.state);
        }
        let c = self.component(name)?;
        Ok(if c.enabled { c.state } else { UNKNOWN })
    }
}

/// MsiGetFileVersion returns the first advertised translation. The
/// complete list is retained for AppSearch and file costing decisions.
pub(super) fn file_version(file: &std::fs::File) -> Result<(String, String), u32> {
    let version = drive::version(file)?;
    let [a, b, c, d] = version.numbers;
    let language = version
        .languages
        .first()
        .map(u16::to_string)
        .unwrap_or_default();
    Ok((format!("{a}.{b}.{c}.{d}"), language))
}

pub(super) fn standard_folders(properties: &mut HashMap<String, String>) {
    targets::standard_folders(properties);
}

/// MsiFormatRecord resolves file and component references only after
/// costing. In ordinary formatted strings, [!file] follows [#file]. The
/// registry/INI Value column's short-name interpretation is separate.
/// Callers must release their database lock before resolving a source.
pub(super) fn format_path(inst: &MsiInstall, prefix: char, token: &str) -> Option<String> {
    let plan = &inst.feature_plan;
    if !plan.finalized {
        return None;
    }
    let (component, file) = match prefix {
        '$' => (plan.component(token).ok()?, None),
        '#' | '!' => {
            let &(id, index) = plan.file_ids.get(token)?;
            let component = plan.components.get(id)?;
            (component, Some(component.files.get(index)?))
        }
        _ => return None,
    };
    if !component.enabled {
        return None;
    }
    let source = match component.state.action {
        INSTALLSTATE_LOCAL => false,
        INSTALLSTATE_SOURCE => true,
        _ => return None,
    };
    let mut path = if source {
        session::resolve(inst, &component.directory, true).ok()?
    } else {
        inst.properties.get(&component.directory)?.clone()
    };
    if path.is_empty() {
        return None;
    }
    if !path.ends_with('\\') {
        path.push('\\');
    }
    if let Some(file) = file {
        let name = if source {
            file.media_name.as_deref().unwrap_or(&file.name)
        } else {
            &file.name
        };
        path.push_str(name);
    }
    Some(path)
}

pub(super) fn condition_state(inst: &MsiInstall, prefix: char, name: &str) -> Option<i32> {
    let state = inst
        .feature_plan
        .state(name, matches!(prefix, '&' | '!'))
        .ok()?;
    match prefix {
        '&' | '$' => Some(state.action),
        '!' | '?' => Some(state.installed),
        _ => None,
    }
}

fn with_install(h: MSIHANDLE, op: impl FnOnce(&mut MsiInstall) -> Result<(), u32>) -> u32 {
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Install(inst)) = state.handles.get_mut(&h) else {
        return ERROR_INVALID_HANDLE;
    };
    op(inst).err().unwrap_or(ERROR_SUCCESS)
}

fn number(inst: &MsiInstall, key: &str, default: i32) -> i32 {
    inst.properties
        .get(key)
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

// MsiSetFeatureAttributes uses INSTALLFEATUREATTRIBUTE, which has a
// separate FavorLocal bit. Translate it back to Feature.Attributes.
fn apply_attributes(inst: &mut MsiInstall) {
    for (name, &attrs) in &inst.feature_attrs {
        if let Some(&id) = inst.feature_plan.feature_ids.get(name) {
            inst.feature_plan.features[id].attrs = ((attrs & 0x1e) >> 1) | (attrs & 0x20);
        }
    }
}

impl Plan {
    // MsiGetFeatureValidStatesW on Microsoft Learn specifies eligibility
    // across all linked components. Wine's constant LOCAL answer misses
    // source-only, optional, compressed and non-advertisable installations.
    fn valid_states<'a>(&'a self, mut feature: &'a Feature) -> u32 {
        while feature.attrs & FOLLOW_PARENT != 0 {
            let Some(id) = feature.parent else { break };
            feature = &self.features[id];
            for state in [feature.state.action, feature.state.installed] {
                if (INSTALLSTATE_ADVERTISED..=INSTALLSTATE_DEFAULT).contains(&state) {
                    return 1 << state;
                }
            }
        }
        let mut mask = 0;
        if feature.can_advertise() {
            mask |= 1 << INSTALLSTATE_ADVERTISED;
        }
        if feature.attrs & 0x10 == 0 {
            mask |= 1 << INSTALLSTATE_ABSENT;
        }
        let mut local = feature.components.is_empty();
        let mut source = local;
        let mut compressed = false;
        for &id in &feature.components {
            let c = &self.components[id];
            local |= c.attrs & SOURCE_ONLY == 0 || c.attrs & OPTIONAL != 0;
            source |= c.attrs & (SOURCE_ONLY | OPTIONAL) != 0;
            compressed |= c.compressed;
        }
        if local {
            mask |= 1 << INSTALLSTATE_LOCAL;
        }
        if source && !compressed {
            mask |= 1 << INSTALLSTATE_SOURCE;
        }
        mask
    }

    fn update_component(&mut self, id: usize) {
        let c = &mut self.components[id];
        if !c.enabled {
            return;
        }
        if c.transitive_removal {
            c.state.action = INSTALLSTATE_ABSENT;
            return;
        }
        let mut local = false;
        let mut source = false;
        let mut advertised = false;
        let mut absent = false;
        for &f in &c.features {
            let feature = &self.features[f];
            let mut action = feature.state.action;
            if action == INSTALLSTATE_UNKNOWN && feature.state.installed != INSTALLSTATE_ABSENT {
                action = feature.state.installed;
            }
            match action {
                INSTALLSTATE_LOCAL => local = true,
                INSTALLSTATE_SOURCE => source = true,
                INSTALLSTATE_ADVERTISED => advertised = true,
                INSTALLSTATE_ABSENT => absent = true,
                _ => (),
            }
        }
        c.state.action = if local || source {
            c.install_action(if local {
                INSTALLSTATE_LOCAL
            } else {
                INSTALLSTATE_SOURCE
            })
        } else if advertised {
            INSTALLSTATE_ADVERTISED
        } else if absent && c.guid.is_some() {
            INSTALLSTATE_ABSENT
        } else {
            INSTALLSTATE_UNKNOWN
        };
        if c.state.action == INSTALLSTATE_SOURCE
            && c.state.installed == INSTALLSTATE_SOURCE
            && source
        {
            c.state.action = INSTALLSTATE_UNKNOWN;
        }
    }

    fn set_feature(&mut self, name: &str, state: INSTALLSTATE) -> Result<(), u32> {
        let &root = self.feature_ids.get(name).ok_or(ERROR_UNKNOWN_FEATURE)?;
        if !(INSTALLSTATE_ADVERTISED..=INSTALLSTATE_SOURCE).contains(&state) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut pending = vec![(root, state)];
        let mut changed = HashSet::new();
        while let Some((id, mut action)) = pending.pop() {
            let f = &mut self.features[id];
            if action == INSTALLSTATE_ADVERTISED && !f.can_advertise() {
                action = INSTALLSTATE_ABSENT;
            }
            f.property_request = None;
            f.request = Some(action);
            f.state.action = action;
            changed.extend(f.components.iter().copied());
            pending.extend(f.children.iter().map(|&child| (child, action)));
        }
        for id in changed {
            self.update_component(id);
        }
        Ok(())
    }
}

fn select_features(inst: &mut MsiInstall) {
    apply_attributes(inst);
    let level = number(inst, "INSTALLLEVEL", 1);
    let preselected = number(inst, "Preselected", 0) != 0;
    let installed = number(inst, "Installed", 0) != 0;
    let plan = &mut inst.feature_plan;
    let mut selected = vec![false; plan.features.len()];
    for &id in &plan.order {
        let f = &plan.features[id];
        let parent = f.parent.map(|p| plan.features[p].state.action);
        let disabled_parent = f.parent.is_some_and(|p| !selected[p]);
        let explicit = matches!(
            f.property_request,
            Some(INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE | INSTALLSTATE_ADVERTISED)
        );
        selected[id] = !disabled_parent && f.level > 0 && (f.level <= level || explicit);
        let action = if f.level <= 0 {
            INSTALLSTATE_UNKNOWN
        } else if let Some(parent) = parent.filter(|_| f.attrs & FOLLOW_PARENT != 0) {
            parent
        } else if disabled_parent {
            INSTALLSTATE_UNKNOWN
        } else if let Some(request) = f.property_request.or(f.request) {
            request
        } else if !selected[id] || installed && !preselected {
            INSTALLSTATE_UNKNOWN
        } else if preselected {
            if f.state.installed == INSTALLSTATE_ABSENT {
                INSTALLSTATE_UNKNOWN
            } else {
                f.state.installed
            }
        } else {
            f.default_action()
        };
        plan.features[id].state.action = plan.effective_action(f, action);
    }
    for id in 0..plan.components.len() {
        plan.update_component(id);
    }
}

unsafe fn get_state(
    h: MSIHANDLE,
    name: Option<String>,
    feature: bool,
    installed: *mut INSTALLSTATE,
    action: *mut INSTALLSTATE,
) -> u32 {
    set_error_record(None);
    let Some(name) = name else {
        return if feature {
            ERROR_UNKNOWN_FEATURE
        } else {
            ERROR_UNKNOWN_COMPONENT
        };
    };
    with_install(h, |inst| {
        let state = inst.feature_plan.state(&name, feature)?;
        if installed.is_null() || action.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        installed.write_unaligned(state.installed);
        action.write_unaligned(state.action);
        Ok(())
    })
}

pub unsafe extern "win64" fn MsiGetComponentStateA(
    h: MSIHANDLE,
    name: LPCSTR,
    installed: *mut INSTALLSTATE,
    action: *mut INSTALLSTATE,
) -> u32 {
    get_state(h, from_ansi_opt(name), false, installed, action)
}
pub unsafe extern "win64" fn MsiGetComponentStateW(
    h: MSIHANDLE,
    name: LPCWSTR,
    installed: *mut INSTALLSTATE,
    action: *mut INSTALLSTATE,
) -> u32 {
    get_state(h, from_wide_opt(name), false, installed, action)
}
pub unsafe extern "win64" fn MsiGetFeatureStateA(
    h: MSIHANDLE,
    name: LPCSTR,
    installed: *mut INSTALLSTATE,
    action: *mut INSTALLSTATE,
) -> u32 {
    get_state(h, from_ansi_opt(name), true, installed, action)
}
pub unsafe extern "win64" fn MsiGetFeatureStateW(
    h: MSIHANDLE,
    name: LPCWSTR,
    installed: *mut INSTALLSTATE,
    action: *mut INSTALLSTATE,
) -> u32 {
    get_state(h, from_wide_opt(name), true, installed, action)
}

unsafe fn valid_states(h: MSIHANDLE, name: Option<String>, out: *mut u32) -> u32 {
    set_error_record(None);
    let Some(name) = name else {
        return ERROR_UNKNOWN_FEATURE;
    };
    with_install(h, |inst| {
        if out.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        apply_attributes(inst);
        let plan = &inst.feature_plan;
        out.write_unaligned(plan.valid_states(plan.feature(&name)?));
        Ok(())
    })
}

pub unsafe extern "win64" fn MsiGetFeatureValidStatesA(
    h: MSIHANDLE,
    name: LPCSTR,
    out: *mut u32,
) -> u32 {
    valid_states(h, from_ansi_opt(name), out)
}
pub unsafe extern "win64" fn MsiGetFeatureValidStatesW(
    h: MSIHANDLE,
    name: LPCWSTR,
    out: *mut u32,
) -> u32 {
    valid_states(h, from_wide_opt(name), out)
}

fn set_component(h: MSIHANDLE, name: Option<String>, state: INSTALLSTATE) -> u32 {
    set_error_record(None);
    let Some(name) = name else {
        return ERROR_UNKNOWN_COMPONENT;
    };
    with_install(h, |inst| {
        let plan = &mut inst.feature_plan;
        let &id = plan
            .component_ids
            .get(&name)
            .ok_or(ERROR_UNKNOWN_COMPONENT)?;
        if !(INSTALLSTATE_ABSENT..=INSTALLSTATE_SOURCE).contains(&state) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let c = &mut plan.components[id];
        if c.enabled {
            c.state.action = state;
            cost::refresh_space(inst);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn MsiSetComponentStateA(
    h: MSIHANDLE,
    name: LPCSTR,
    state: INSTALLSTATE,
) -> u32 {
    set_component(h, from_ansi_opt(name), state)
}
pub unsafe extern "win64" fn MsiSetComponentStateW(
    h: MSIHANDLE,
    name: LPCWSTR,
    state: INSTALLSTATE,
) -> u32 {
    set_component(h, from_wide_opt(name), state)
}

fn set_feature(h: MSIHANDLE, name: Option<String>, state: INSTALLSTATE) -> u32 {
    set_error_record(None);
    let Some(name) = name else {
        return ERROR_UNKNOWN_FEATURE;
    };
    with_install(h, |inst| {
        apply_attributes(inst);
        inst.feature_plan.set_feature(&name, state)?;
        cost::refresh_space(inst);
        Ok(())
    })
}

pub unsafe extern "win64" fn MsiSetFeatureStateA(
    h: MSIHANDLE,
    name: LPCSTR,
    state: INSTALLSTATE,
) -> u32 {
    set_feature(h, from_ansi_opt(name), state)
}
pub unsafe extern "win64" fn MsiSetFeatureStateW(
    h: MSIHANDLE,
    name: LPCWSTR,
    state: INSTALLSTATE,
) -> u32 {
    set_feature(h, from_wide_opt(name), state)
}
pub unsafe extern "win64" fn MsiSetInstallLevel(h: MSIHANDLE, level: i32) -> u32 {
    set_error_record(None);
    with_install(h, |inst| {
        if level > 32767 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if level > 0 {
            inst.properties
                .insert("INSTALLLEVEL".into(), level.to_string());
        }
        select_features(inst);
        cost::refresh_space(inst);
        Ok(())
    })
}

// Wine 12.0-rc2 msi.spec reserves 142. The SDK distinguishes a
// verification failure from the InstallValidate action's result code.
pub unsafe extern "win64" fn MsiVerifyDiskSpace(h: MSIHANDLE) -> u32 {
    const ERROR_DISK_FULL: u32 = 112;
    with_install(h, |inst| {
        if !inst.feature_plan.finalized || number(inst, "CostingComplete", 0) == 0 {
            return Err(ERROR_INVALID_HANDLE_STATE);
        }
        validate_space(inst).map_err(|error| match error {
            ERROR_INSTALL_FAILURE => ERROR_DISK_FULL,
            // A selected target without a live measurement is unverifiable.
            ERROR_FUNCTION_NOT_CALLED | ERROR_FUNCTION_FAILED => ERROR_INVALID_HANDLE_STATE,
            other => other,
        })
    })
}

/// Check a registered Windows component path against the same bounded
/// drive roots and link policy used by AppSearch and costing.
pub(super) fn installed_path_exists(path: &str) -> bool {
    Drives(crate::path::list_mounts()).existing(path).is_some()
}

pub(super) fn installed_file_exists(path: &str) -> bool {
    let drives = Drives(crate::path::list_mounts());
    drives.existing(path).is_some_and(|host| {
        host.is_file() && drive::open(path, &host).is_some()
    })
}

fn installed_directory(product: &str, guid: &str, context: u32, c: &Component) -> Option<String> {
    // Registry and ODBC key paths do not describe target directories.
    if c.attrs & (0x04 | 0x20) != 0 || c.directory.is_empty() {
        return None;
    }
    let (installed, path) =
        registration::state::component_registration(product, guid, None, context).ok()?;
    if !installed || drive_letter(&path).is_none() {
        return None;
    }
    let path = crate::path::normalize(&path);
    if c.key.is_none() {
        return Some(path);
    }
    let (folder, leaf) = path.rsplit_once('\\')?;
    valid_leaf(leaf).then(|| format!("{folder}\\"))
}

fn load_installed_states(inst: &mut MsiInstall) {
    let code = inst
        .properties
        .get("ProductCode")
        .map(String::as_str)
        .filter(|p| is_valid_guid_braced(p));
    let product = code.map(to_wide_z);
    let mut installed = HashMap::new();
    // These two registry queries do not re-enter the package handle manager.
    for c in &mut inst.feature_plan.components {
        let Some(guid) = &c.guid else { continue };
        c.state.installed = INSTALLSTATE_ABSENT;
        if let (Some(product), Some(code)) = (&product, code) {
            let wide = to_wide_z(guid);
            for context in [1, 2, 4] {
                let mut state = INSTALLSTATE_UNKNOWN;
                if unsafe {
                    MsiQueryComponentStateW(
                        product.as_ptr(),
                        null(),
                        context,
                        wide.as_ptr(),
                        &mut state,
                    )
                } == ERROR_SUCCESS
                {
                    c.state.installed = state;
                    if state == INSTALLSTATE_LOCAL && !installed.contains_key(&c.directory) {
                        if let Some(path) = installed_directory(code, guid, context, c) {
                            installed.insert(c.directory.clone(), path);
                        }
                    }
                    break;
                }
            }
        }
    }
    inst.feature_plan.installed_paths = installed;
    for f in &mut inst.feature_plan.features {
        let state = product.as_ref().map_or(INSTALLSTATE_UNKNOWN, |p| unsafe {
            MsiQueryFeatureStateW(p.as_ptr(), to_wide_z(&f.name).as_ptr())
        });
        f.state.installed = match state {
            INSTALLSTATE_UNKNOWN | INSTALLSTATE_INVALIDARG => INSTALLSTATE_ABSENT,
            _ => state,
        };
    }
}

/// Called by MsiSetTargetPath after validating the directory and guest path.
/// Reprice against the proposed target before changing any session properties.
pub(super) fn set_target_path(inst: &mut MsiInstall, name: String, path: String) -> u32 {
    if !inst.feature_plan.finalized {
        inst.properties.insert(name, path);
        return ERROR_SUCCESS;
    }
    let result = (|| {
        let paths = Targets::resolve(inst, Some((&name, &path)))?;
        calculate_costs(inst, &paths)?;
        paths.publish(inst);
        cost::refresh_space(inst);
        Ok(())
    })();
    result.err().unwrap_or(ERROR_SUCCESS)
}

// Re-running any costing phase must invalidate the prior volume checks
// before a package error can leave a stale "complete" indication behind.
fn begin_costing(inst: &mut MsiInstall) {
    inst.feature_plan.finalized = false;
    inst.properties.insert("CostingComplete".into(), "0".into());
    cost::clear_space(inst);
}

fn finalize(inst: &mut MsiInstall) -> Result<(), u32> {
    if !inst.feature_plan.initialized {
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    begin_costing(inst);
    apply_attributes(inst);
    load_installed_states(inst);
    let paths = Targets::resolve(inst, None)?;
    paths.publish(inst);
    selection::conditions(inst)?;
    // Conditions, component selection and target directory changes can
    // invalidate the preliminary FileCost result.
    calculate_costs(inst, &paths)?;
    selection::overrides(inst)?;
    inst.properties
        .entry("INSTALLLEVEL".into())
        .or_insert_with(|| "1".into());
    select_features(inst);
    inst.feature_plan.finalized = true;
    cost::refresh_space(inst);
    inst.properties.insert("CostingComplete".into(), "1".into());
    Ok(())
}

fn launch_conditions(h: MSIHANDLE) -> u32 {
    let mut message = None;
    let status = with_install(h, |inst| {
        let conditions = {
            let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
            let mut list = Vec::new();
            for row in rows(&db, "LaunchCondition") {
                list.push((
                    row.required("Condition")?.to_owned(),
                    row.text("Description").map(str::to_owned),
                ));
            }
            list
        };
        for (expression, description) in conditions {
            if condition::evaluate(inst, &expression) != MSICONDITION_TRUE {
                if let Some(text) = description {
                    let record = MsiRecord {
                        fields: vec![FieldVal::Str(text)],
                    };
                    message = Some(format_msi_record_text(Some(inst), &record)?);
                }
                return Err(ERROR_INSTALL_FAILURE);
            }
        }
        Ok(())
    });
    // A launch-condition failure is reported to registered external handlers
    // only. A callback may access or close the session reentrantly.
    if let Some(text) = message {
        ui::show_error(INSTALLUILEVEL_NONE, None, &text);
    }
    status
}

pub(super) fn do_action(h: MSIHANDLE, action: &str) -> u32 {
    let log = super::logging::action(h, action);
    let status = run_action(h, action);
    if let Some(log) = log {
        log.completed(status);
    }
    status
}

fn run_action(h: MSIHANDLE, action: &str) -> u32 {
    // Never enter a custom action while holding a database or handle lock.
    match action {
        "CostInitialize" => with_install(h, |inst| {
            begin_costing(inst);
            selection::clear_preselection(inst);
            targets::clear(inst);
            let found_related = inst.feature_plan.found_related;
            *inst.feature_plan = Plan {
                found_related,
                ..Plan::default()
            };
            let mut plan = {
                let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
                Plan::load(&db)?
            };
            plan.found_related = found_related;
            *inst.feature_plan = plan;
            inst.properties
                .entry("ROOTDRIVE".into())
                .or_insert_with(cost::default_root);
            Ok(())
        }),
        "ResolveSource" => with_install(h, targets::resolve_source),
        "FindRelatedProducts" => with_install(h, upgrade::find_related),
        "MigrateFeatureStates" => with_install(h, upgrade::migrate_states),
        "AppSearch" => search::run(h, search::Action::App),
        "CCPSearch" => search::run(h, search::Action::Qualifying),
        "RMCCPSearch" => search::run(h, search::Action::Removable),
        "FileCost" => with_install(h, |inst| {
            if !inst.feature_plan.initialized {
                return Err(ERROR_FUNCTION_NOT_CALLED);
            }
            begin_costing(inst);
            let paths = Targets::resolve(inst, None)?;
            calculate_costs(inst, &paths)
        }),
        "CostFinalize" => with_install(h, finalize),
        "LaunchConditions" => launch_conditions(h),
        "InstallValidate" => with_install(h, validate_space),
        _ => condition::custom_action(h, action),
    }
}

pub unsafe extern "win64" fn MsiDoActionA(h: MSIHANDLE, action: LPCSTR) -> u32 {
    from_ansi_opt(action).map_or(ERROR_INVALID_PARAMETER, |name| do_action(h, &name))
}
pub unsafe extern "win64" fn MsiDoActionW(h: MSIHANDLE, action: LPCWSTR) -> u32 {
    from_wide_opt(action).map_or(ERROR_INVALID_PARAMETER, |name| do_action(h, &name))
}

unsafe fn feature_cost(
    h: MSIHANDLE,
    name: Option<String>,
    tree: i32,
    state: INSTALLSTATE,
    out: *mut i32,
) -> u32 {
    set_error_record(None);
    let Some(name) = name else {
        return ERROR_INVALID_PARAMETER;
    };
    with_install(h, |inst| {
        if out.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        out.write_unaligned(inst.feature_plan.feature_cost(&name, tree, state)?);
        Ok(())
    })
}

pub unsafe extern "win64" fn MsiGetFeatureCostA(
    h: MSIHANDLE,
    name: LPCSTR,
    tree: i32,
    state: INSTALLSTATE,
    cost: *mut i32,
) -> u32 {
    feature_cost(h, from_ansi_opt(name), tree, state, cost)
}
pub unsafe extern "win64" fn MsiGetFeatureCostW(
    h: MSIHANDLE,
    name: LPCWSTR,
    tree: i32,
    state: INSTALLSTATE,
    cost: *mut i32,
) -> u32 {
    feature_cost(h, from_wide_opt(name), tree, state, cost)
}

unsafe fn enum_costs<T: From<u8>>(
    h: MSIHANDLE,
    name: Option<String>,
    index: u32,
    state: INSTALLSTATE,
    drive: *mut T,
    length: *mut u32,
    cost: *mut i32,
    temp: *mut i32,
) -> u32 {
    if drive.is_null() || length.is_null() || cost.is_null() || temp.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let capacity = length.read_unaligned();
    if capacity != 0 {
        drive.write_unaligned(0.into());
    }
    cost.write_unaligned(0);
    temp.write_unaligned(0);
    match cost::enumerate(h, name.as_deref(), state, index, capacity) {
        Ok((letter, final_cost, temporary)) => {
            drive.write_unaligned(letter.into());
            drive.add(1).write_unaligned(b':'.into());
            drive.add(2).write_unaligned(0.into());
            length.write_unaligned(2);
            cost.write_unaligned(final_cost);
            temp.write_unaligned(temporary);
            ERROR_SUCCESS
        }
        Err(ERROR_MORE_DATA) => {
            length.write_unaligned(2);
            ERROR_MORE_DATA
        }
        Err(error) => error,
    }
}

pub unsafe extern "win64" fn MsiEnumComponentCostsA(
    h: MSIHANDLE,
    name: LPCSTR,
    index: u32,
    state: INSTALLSTATE,
    drive: LPSTR,
    length: *mut u32,
    cost: *mut i32,
    temp: *mut i32,
) -> u32 {
    enum_costs(
        h,
        from_ansi_opt(name),
        index,
        state,
        drive,
        length,
        cost,
        temp,
    )
}
pub unsafe extern "win64" fn MsiEnumComponentCostsW(
    h: MSIHANDLE,
    name: LPCWSTR,
    index: u32,
    state: INSTALLSTATE,
    drive: LPWSTR,
    length: *mut u32,
    cost: *mut i32,
    temp: *mut i32,
) -> u32 {
    enum_costs(
        h,
        from_wide_opt(name),
        index,
        state,
        drive,
        length,
        cost,
        temp,
    )
}

// The SDK's msi.h defines both eight-argument entry points. Wine 12.0-rc2
// has ordinal reservations only. These read metadata and never advertise.
pub unsafe extern "win64" fn MsiGetProductInfoFromScriptA(
    path: LPCSTR,
    product: LPSTR,
    language: *mut u16,
    version: *mut u32,
    name: LPSTR,
    name_len: *mut u32,
    package: LPSTR,
    package_len: *mut u32,
) -> u32 {
    if path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    script::get(
        &read_ansi_z(path, 32768),
        product,
        language,
        version,
        name,
        name_len,
        package,
        package_len,
        write_msi_string_a,
    )
}

pub unsafe extern "win64" fn MsiGetProductInfoFromScriptW(
    path: LPCWSTR,
    product: LPWSTR,
    language: *mut u16,
    version: *mut u32,
    name: LPWSTR,
    name_len: *mut u32,
    package: LPWSTR,
    package_len: *mut u32,
) -> u32 {
    if path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    script::get(
        &read_wide_z(path, 32768),
        product,
        language,
        version,
        name,
        name_len,
        package,
        package_len,
        write_msi_string_w,
    )
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use self::tests::{insert as insert_test_rows, Root as TestRoot};
