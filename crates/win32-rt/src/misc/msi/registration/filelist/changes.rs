// SPDX-License-Identifier: LGPL-2.1-or-later
//! Translate changed File, Patch and MsiFileHash keys to installed paths.
//! The destination comes from a registered component, never a package's
//! default installation directory or the host filesystem.

use super::*;
use std::collections::{BTreeSet, HashSet};

#[derive(Default)]
pub(super) struct Changes {
    files: BTreeSet<String>,
    added_components: BTreeSet<String>,
}

impl Changes {
    /// _TransformView is a temporary table belonging to just this transform.
    /// Its Row is the primary key, with multiple values separated by tabs.
    pub(super) fn inspect(&mut self, before: &MsiDatabase, view: MsiTable) -> Result<(), u32> {
        let mut component_rows = BTreeSet::new();
        let mut directory_rows = BTreeSet::new();
        for row in &view.rows {
            let [FieldVal::Str(table), FieldVal::Str(column), key, data, old] = row.as_slice()
            else {
                return Err(ERROR_PATCH_PACKAGE_INVALID);
            };
            let column = column.to_ascii_uppercase();
            let table = table.to_ascii_uppercase();
            match table.as_str() {
                "MOVEFILE" | "DUPLICATEFILE" | "REMOVEFILE" => {
                    return Err(unsupported("auxiliary file actions"));
                }
                "COMPONENT" | "DIRECTORY" => {
                    if matches!(column.as_str(), "DROP" | "DELETE")
                        || (!matches!(old, FieldVal::Null) && old != data)
                    {
                        return Err(unsupported("component or directory reassignment"));
                    }
                    if old != data || column == "INSERT" {
                        let FieldVal::Str(id) = key else {
                            return Err(unsupported("component or directory schema changes"));
                        };
                        if id.is_empty() || id.len() > 72 {
                            return Err(ERROR_PATCH_PACKAGE_INVALID);
                        }
                        let rows = if table == "COMPONENT" {
                            &mut component_rows
                        } else {
                            &mut directory_rows
                        };
                        rows.insert(id.as_str());
                    }
                    continue;
                }
                "FILE" | "MSIFILEHASH" | "PATCH" => {}
                _ => continue,
            }
            if matches!(column.as_str(), "DROP" | "DELETE") {
                return Err(unsupported("file row deletion"));
            }
            let FieldVal::Str(id) = key else {
                // New Patch and MsiFileHash tables have schema rows too.
                if key != &FieldVal::Null {
                    return Err(ERROR_PATCH_PACKAGE_INVALID);
                }
                continue;
            };
            if table == "FILE"
                && matches!(column.as_str(), "FILENAME" | "COMPONENT_")
                && !matches!(old, FieldVal::Null)
                && old != data
            {
                return Err(unsupported("file relocation"));
            }
            if data == old && column != "INSERT" {
                continue;
            }
            let file = if table == "PATCH" {
                let (name, sequence) = id.split_once('\t').ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
                if !sequence.parse::<i32>().is_ok_and(|n| n > 0) {
                    return Err(ERROR_PATCH_PACKAGE_INVALID);
                }
                name
            } else {
                id.as_str()
            };
            if file.is_empty()
                || file.len() > 72
                || !file
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
            {
                return Err(ERROR_PATCH_PACKAGE_INVALID);
            }
            self.files.insert(file.to_owned());
            if self.files.len() > 131_072 {
                return Err(ERROR_OUTOFMEMORY);
            }
        }
        // A NULL Current value may be an existing component's Condition
        // or a root Directory's parent. INSERT can also replace an existing
        // row when duplicate-key errors are suppressed. Only new keys may
        // inherit the locations of unchanged installed components.
        for (name, rows) in [("Component", component_rows), ("Directory", directory_rows)] {
            if rows.is_empty() {
                continue;
            }
            let prior = Rows::new(before, name)?;
            for id in rows {
                if prior.rows.contains_key(id) {
                    return Err(unsupported("component or directory reassignment"));
                }
                if name == "Component" {
                    self.added_components.insert(id.to_owned());
                    if self.added_components.len() > 131_072 {
                        return Err(ERROR_OUTOFMEMORY);
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn paths(
        self,
        db: &MsiDatabase,
        product: &str,
        context: u32,
    ) -> Result<Vec<String>, u32> {
        if self.files.is_empty() {
            return Ok(Vec::new());
        }
        let files = Rows::new(db, "File")?;
        let components = Rows::new(db, "Component")?;
        let short = db
            .get_property("SHORTFILENAMES")
            .is_some_and(|v| !v.is_empty());
        let resolve = |component: &str| {
            Destination::resolve(product, context, component, &files, &components, short)
        };
        let mut checked = HashSet::new();
        let mut destinations = HashMap::new();
        let mut inherited = HashMap::<&str, Option<Destination>>::new();
        let mut budget = 32usize << 20;
        for id in &self.files {
            let component = files.text(id, "Component_")?;
            if !checked.insert(component) {
                continue;
            }
            if self.added_components.contains(component) {
                let directory = components.new_directory(component, &files, product, context)?;
                inherited.entry(directory).or_default();
            } else {
                let destination = resolve(component)?;
                budget = budget
                    .checked_sub(destination.registered.len())
                    .ok_or(ERROR_OUTOFMEMORY)?;
                destinations.insert(component, destination);
            }
        }
        // A newly introduced component cannot have an installed key path
        // yet. Its exact Directory_ may already be anchored by one or more
        // installed components. Never combine disagreeing observations or
        // fall back to authored defaults or a directory with a similar name.
        if !inherited.is_empty() {
            let directories = Rows::new(db, "Directory")?;
            if inherited
                .keys()
                .any(|key| !directories.rows.contains_key(key))
            {
                return Err(ERROR_BAD_CONFIGURATION);
            }
            for &component in components.rows.keys() {
                if self.added_components.contains(component) {
                    continue;
                }
                let dir = components.text(component, "Directory_")?;
                let Some(slot) = inherited.get_mut(dir) else {
                    continue;
                };
                if !components.file_component(component)?
                    || matches!(components.field(component, "ComponentId")?, FieldVal::Null)
                {
                    continue;
                }
                let other;
                let installed = if let Some(existing) = destinations.get(component) {
                    existing
                } else {
                    other = match resolve(component) {
                        Ok(value) => value,
                        Err(ERROR_UNKNOWN_COMPONENT) => continue,
                        Err(error) => return Err(error),
                    };
                    &other
                };
                installed.anchor(slot, &mut budget)?;
            }
        }
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for id in &self.files {
            let component = files.text(id, "Component_")?;
            let destination = match destinations.get(component) {
                Some(registered) => registered,
                None => inherited
                    .get(components.text(component, "Directory_")?)
                    .and_then(Option::as_ref)
                    .ok_or(ERROR_UNKNOWN_COMPONENT)?,
            };
            let path = destination.path(id, &files)?;
            budget = budget.checked_sub(path.len()).ok_or(ERROR_OUTOFMEMORY)?;
            if seen.insert(path.to_uppercase()) {
                paths.push(path);
            }
        }
        Ok(paths)
    }
}

struct Rows<'a> {
    table: &'a MsiTable,
    rows: HashMap<&'a str, &'a [FieldVal]>,
}

impl<'a> Rows<'a> {
    fn new(db: &'a MsiDatabase, name: &str) -> Result<Self, u32> {
        let table = db.tables.get(name).ok_or(ERROR_BAD_CONFIGURATION)?;
        let key = table.col_index(name).ok_or(ERROR_BAD_CONFIGURATION)?;
        if !table.columns[key].is_key || table.columns.iter().filter(|c| c.is_key).count() != 1 {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let mut rows = HashMap::new();
        rows.try_reserve(table.rows.len())
            .map_err(|_| ERROR_OUTOFMEMORY)?;
        for row in &table.rows {
            let Some(FieldVal::Str(id)) = row.get(key) else {
                return Err(ERROR_BAD_CONFIGURATION);
            };
            if id.is_empty() || rows.insert(id.as_str(), row.as_slice()).is_some() {
                return Err(ERROR_BAD_CONFIGURATION);
            }
        }
        Ok(Self { table, rows })
    }

    fn field(&self, key: &str, column: &str) -> Result<&'a FieldVal, u32> {
        let column = self
            .table
            .col_index(column)
            .ok_or(ERROR_BAD_CONFIGURATION)?;
        self.rows
            .get(key)
            .and_then(|row| row.get(column))
            .ok_or(ERROR_BAD_CONFIGURATION)
    }

    fn text(&self, key: &str, column: &str) -> Result<&'a str, u32> {
        match self.field(key, column)? {
            FieldVal::Str(value) if !value.is_empty() => Ok(value),
            _ => Err(ERROR_BAD_CONFIGURATION),
        }
    }

    fn file_component(&self, component: &str) -> Result<bool, u32> {
        let FieldVal::Int(attributes) = self.field(component, "Attributes")? else {
            return Err(ERROR_BAD_CONFIGURATION);
        };
        // Source-only, registry and ODBC components do not establish a file destination.
        Ok(attributes & (1 | 4 | 32) == 0)
    }

    fn new_directory(
        &self,
        component: &str,
        files: &Self,
        product: &str,
        context: u32,
    ) -> Result<&'a str, u32> {
        // An optional component may run locally or from source. Without
        // an existing registration its selection cannot be reconstructed.
        if !self.file_component(component)?
            || matches!(self.field(component, "Attributes")?, FieldVal::Int(attrs) if attrs & 2 != 0)
            || !matches!(self.field(component, "Condition")?, FieldVal::Null)
        {
            return Err(unsupported("conditional or non-local component insertion"));
        }
        let code = self.text(component, "ComponentId")?;
        // A genuinely new component cannot have a pre-existing product
        // registration. Reject stale or reused identifiers.
        if !matches!(
            state::component_registration(product, code, None, context),
            Err(INSTALLSTATE_UNKNOWN)
        ) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        match self.field(component, "KeyPath")? {
            FieldVal::Null => (),
            FieldVal::Str(id) if files.text(id, "Component_")? == component => {
                files.names(id)?;
            }
            _ => return Err(ERROR_BAD_CONFIGURATION),
        }
        self.text(component, "Directory_")
    }

    fn names(&self, id: &str) -> Result<(&'a str, &'a str), u32> {
        let name = self.text(id, "FileName")?;
        let (short, long) = name.split_once('|').unwrap_or((name, name));
        if !interchange::valid_leaf(short) || !interchange::valid_leaf(long) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        Ok((short, long))
    }
}

/// A normal component's registered file anchors its sibling files. An
/// explicit directory key path can also anchor files in that component.
struct Destination<'a> {
    key: Option<&'a str>,
    registered: String,
    short: bool,
}

impl<'a> Destination<'a> {
    fn resolve(
        product: &str,
        context: u32,
        component: &str,
        files: &Rows<'a>,
        components: &Rows<'a>,
        short: bool,
    ) -> Result<Self, u32> {
        if !components.file_component(component)? {
            return Err(unsupported("non-file component key"));
        }
        let code = components.text(component, "ComponentId")?;
        let (installed, path) = state::component_registration(product, code, None, context)
            .map_err(|_| ERROR_UNKNOWN_COMPONENT)?;
        if !installed {
            return Err(ERROR_UNKNOWN_COMPONENT);
        }
        let registered = path.replace('/', "\\");
        let mut short = short;
        let key = match components.field(component, "KeyPath")? {
            // For a directory registration path() validates the full path
            // including the selected file name, even for a drive root.
            FieldVal::Null if registered.ends_with('\\') => None,
            FieldVal::Str(id)
                if files.text(id, "Component_")? == component && valid_absolute(&registered) =>
            {
                let (alias, name) = files.names(id)?;
                let leaf = registered
                    .rsplit('\\')
                    .next()
                    .ok_or(ERROR_BAD_CONFIGURATION)?;
                if !leaf.eq_ignore_ascii_case(name) && !leaf.eq_ignore_ascii_case(alias) {
                    return Err(ERROR_BAD_CONFIGURATION);
                }
                if !alias.eq_ignore_ascii_case(name) {
                    short = leaf.eq_ignore_ascii_case(alias);
                }
                Some(id.as_str())
            }
            _ => return Err(ERROR_BAD_CONFIGURATION),
        };
        Ok(Self {
            key,
            registered,
            short,
        })
    }

    fn anchor(&self, slot: &mut Option<Self>, budget: &mut usize) -> Result<(), u32> {
        let end = self.registered.rfind('\\').ok_or(ERROR_BAD_CONFIGURATION)?;
        let directory = &self.registered[..=end];
        if let Some(existing) = slot {
            if !existing.registered.eq_ignore_ascii_case(directory) || self.short != existing.short
            {
                return Err(unsupported("conflicting installed directory registrations"));
            }
            // Preserve a stable spelling independent of registry enumeration.
            if directory < existing.registered.as_str() {
                existing.registered = directory.to_owned();
            }
        } else {
            *budget = budget
                .checked_sub(directory.len())
                .ok_or(ERROR_OUTOFMEMORY)?;
            *slot = Some(Self {
                key: None,
                registered: directory.to_owned(),
                short: self.short,
            });
        }
        Ok(())
    }

    fn path(&self, id: &str, files: &Rows<'_>) -> Result<String, u32> {
        if self.key == Some(id) {
            return Ok(self.registered.clone());
        }
        let (directory, _) = self
            .registered
            .rsplit_once('\\')
            .ok_or(ERROR_BAD_CONFIGURATION)?;
        let (alias, name) = files.names(id)?;
        let name = if self.short { alias } else { name };
        let result = format!(r"{directory}\{name}");
        if !valid_absolute(&result) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        Ok(result)
    }
}
