// SPDX-License-Identifier: LGPL-2.1-or-later
//! Registration-only servicing. InstallExecuteSequence and InstallUISequence
//! have the same conditional action order as MsiSequence. Read-only actions
//! operate on the session, publication actions are staged for the same
//! registry journal as the product or feature change. No code or script
//! action can be delegated to an external process.

use super::*;
use std::collections::HashSet;

const ERROR_FUNCTION_NOT_CALLED: u32 = 1626;

// Standard actions with no work when none of the listed tables have rows.
// A task with an active payload outside Installer registration cannot be
// fulfilled by changing a feature or patch state alone.
const RESOURCES: &[(&str, &[&str])] = &[
    ("WriteRegistryValues", &["Registry"]),
    ("RemoveRegistryValues", &["Registry", "RemoveRegistry"]),
    ("MoveFiles", &["MoveFiles"]),
    ("DuplicateFiles", &["DuplicateFile"]),
    ("RemoveDuplicateFiles", &["DuplicateFile"]),
    ("CreateShortcuts", &["Shortcut"]),
    ("RemoveShortcuts", &["Shortcut"]),
    ("RegisterClassInfo", &["Class"]),
    ("UnregisterClassInfo", &["Class"]),
    ("RegisterExtensionInfo", &["Extension"]),
    ("UnregisterExtensionInfo", &["Extension"]),
    ("RegisterMIMEInfo", &["MIME"]),
    ("UnregisterMIMEInfo", &["MIME"]),
    ("RegisterProgIdInfo", &["ProgId"]),
    ("UnregisterProgIdInfo", &["ProgId"]),
    ("RegisterTypeLibraries", &["TypeLib"]),
    ("UnregisterTypeLibraries", &["TypeLib"]),
    ("PublishComponents", &["PublishComponent"]),
    ("UnpublishComponents", &["PublishComponent"]),
    ("RegisterFonts", &["Font"]),
    ("UnregisterFonts", &["Font"]),
    (
        "InstallODBC",
        &["ODBCDriver", "ODBCDataSource", "ODBCTranslator"],
    ),
    (
        "RemoveODBC",
        &["ODBCDriver", "ODBCDataSource", "ODBCTranslator"],
    ),
    ("MsiPublishAssemblies", &["MsiAssembly"]),
    ("MsiUnpublishAssemblies", &["MsiAssembly"]),
    ("InstallServices", &["ServiceInstall"]),
    ("StartServices", &["ServiceControl"]),
    ("StopServices", &["ServiceControl"]),
    ("DeleteServices", &["ServiceControl"]),
    ("WriteEnvironmentStrings", &["Environment"]),
    ("RemoveEnvironmentStrings", &["Environment"]),
    ("SelfRegModules", &["SelfReg"]),
    ("SelfUnregModules", &["SelfReg"]),
    ("WriteIniValues", &["IniFile"]),
    ("RemoveIniValues", &["IniFile", "RemoveIniFile"]),
    ("CreateFolders", &["CreateFolder"]),
    ("RemoveFolders", &["CreateFolder"]),
    ("PatchFiles", &["Patch"]),
    ("RemoveFiles", &["RemoveFile"]),
    ("RemoveExistingProducts", &["Upgrade"]),
];

pub(super) struct Schedule {
    pub components: bool,
    pub features: bool,
    pub product: bool,
}

struct Sequence {
    ui: Option<Vec<Step>>,
    execute: Option<Vec<Step>>,
    tables: HashSet<String>,
    assignments: HashSet<String>,
}

struct Step {
    position: i32,
    name: String,
    condition: String,
}

fn read(db: &MsiDatabase, table: &str) -> Result<Option<Vec<Step>>, u32> {
    if db.find_table_key(table).is_none() {
        return Ok(None);
    }
    let mut actions = Vec::new();
    let mut names = HashSet::new();
    for row in feature::rows(db, table) {
        let sequence = row.number("Sequence").unwrap_or(0);
        // -1 is run on success, -2 through -4 are termination handlers
        // for an aborted operation. This journal never commits on abort.
        if sequence <= 0 && sequence != -1 {
            continue;
        }
        let name = row.required("Action")?;
        if !names.insert(name) {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        actions.push(Step {
            position: if sequence == -1 { i32::MAX } else { sequence },
            name: name.to_owned(),
            condition: row.text("Condition").unwrap_or_default().to_owned(),
        });
    }
    actions.sort_by_key(|step| step.position);
    Ok(Some(actions))
}

fn run(h: MSIHANDLE, action: &str) -> Result<(), u32> {
    match feature::do_action(h, action) {
        ERROR_SUCCESS => Ok(()),
        error => Err(error),
    }
}

impl Sequence {
    fn snapshot(h: MSIHANDLE) -> Result<Self, u32> {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(MsiObject::Install(inst)) = state.handles.get(&h) else {
            return Err(ERROR_INVALID_HANDLE);
        };
        let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
        let ui = match inst.ui_level & 7 {
            INSTALLUILEVEL_NONE | INSTALLUILEVEL_BASIC => None,
            _ => read(&db, "InstallUISequence")?,
        };
        let assignments = feature::rows(&db, "CustomAction")
            .filter(|row| matches!(row.number("Type").map(|kind| kind & !0x2000), Some(35 | 51)))
            .filter_map(|row| row.text("Action").map(str::to_owned))
            .collect();
        Ok(Self {
            ui,
            execute: read(&db, "InstallExecuteSequence")?,
            tables: db
                .tables
                .iter()
                .filter(|(_, t)| !t.rows.is_empty())
                .map(|(name, _)| name.to_ascii_lowercase())
                .collect(),
            assignments,
        })
    }

    fn populated(&self, names: &[&str]) -> bool {
        names
            .iter()
            .any(|name| self.tables.contains(&name.to_ascii_lowercase()))
    }

    fn session_action(&self, h: MSIHANDLE, name: &str) -> Result<(), u32> {
        match name {
            "CostInitialize"
            | "FileCost"
            | "CostFinalize"
            | "LaunchConditions"
            | "InstallValidate"
            | "ResolveSource"
            | "FindRelatedProducts"
            | "AppSearch"
            | "CCPSearch"
            | "RMCCPSearch"
            | "MigrateFeatureStates" => run(h, name),
            _ if self.assignments.contains(name) => run(h, name),
            _ => Err(ERROR_FUNCTION_NOT_CALLED),
        }
    }

    fn execute(&self, h: MSIHANDLE, patch: bool) -> Result<Schedule, u32> {
        let Some(actions) = &self.execute else {
            // A package without an authored sequence uses the built-in
            // maintenance path, including all authored launch conditions.
            if self.populated(&["LaunchCondition"]) {
                run(h, "LaunchConditions")?;
            }
            if !patch {
                if RESOURCES.iter().any(|(_, tables)| self.populated(tables))
                    || self.populated(&["AppId", "Icon", "Verb", "IsolatedComponent"])
                {
                    return Err(ERROR_FUNCTION_NOT_CALLED);
                }
                run(h, "CostInitialize")?;
                run(h, "FileCost")?;
                run(h, "CostFinalize")?;
            }
            return Ok(Schedule {
                components: true,
                features: true,
                product: true,
            });
        };
        let mut result = Schedule {
            components: false,
            features: false,
            product: false,
        };
        let mut initialized = false;
        let mut finalized = false;
        for step in actions {
            if !step.active(h)? {
                continue;
            }
            let name = step.name.as_str();
            match name {
                "InstallInitialize" if !initialized && !finalized => initialized = true,
                "InstallFinalize" if initialized && !finalized => finalized = true,
                "InstallInitialize" | "InstallFinalize" => {
                    return Err(ERROR_INSTALL_PACKAGE_INVALID)
                }
                "ProcessComponents" | "PublishFeatures" | "RegisterProduct" | "PublishProduct"
                | "UnpublishFeatures" | "InstallFiles" => {
                    if !initialized || finalized {
                        return Err(ERROR_INSTALL_PACKAGE_INVALID);
                    }
                    match name {
                        "ProcessComponents" if !patch || !self.populated(&["Component"]) => {
                            result.components = true
                        }
                        "PublishFeatures" | "UnpublishFeatures"
                            if !patch || !self.populated(&["Feature"]) =>
                        {
                            result.features = true
                        }
                        "RegisterProduct" | "PublishProduct" if !self.populated(&["Icon"]) => {
                            result.product = true
                        }
                        "InstallFiles" if !patch || !self.populated(&["File"]) => {
                            // Maintenance validates every selected file's
                            // current size/version and pending-copy decision.
                        }
                        _ => return Err(ERROR_FUNCTION_NOT_CALLED),
                    }
                }
                _ => {
                    if let Some((_, tables)) = RESOURCES.iter().find(|(action, _)| *action == name)
                    {
                        if self.populated(tables) {
                            return Err(ERROR_FUNCTION_NOT_CALLED);
                        }
                    } else {
                        self.session_action(h, name)?;
                    }
                }
            }
        }
        if initialized != finalized {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        Ok(result)
    }
}

impl Step {
    fn active(&self, h: MSIHANDLE) -> Result<bool, u32> {
        match condition::evaluate_handle(h, &self.condition) {
            MSICONDITION_TRUE | MSICONDITION_NONE => Ok(true),
            MSICONDITION_FALSE => Ok(false),
            _ => Err(ERROR_FUNCTION_FAILED),
        }
    }
}

pub(super) fn schedule(h: MSIHANDLE, patch: bool) -> Result<Schedule, u32> {
    let sequence = Sequence::snapshot(h)?;
    let Some(ui) = &sequence.ui else {
        return sequence.execute(h, patch);
    };
    let mut result = None;
    for step in ui {
        if step.active(h)? {
            if step.name == "ExecuteAction" {
                result = Some(sequence.execute(h, patch)?);
            } else {
                sequence.session_action(h, &step.name)?;
            }
        }
    }
    result.ok_or(ERROR_FUNCTION_NOT_CALLED)
}
