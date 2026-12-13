// SPDX-License-Identifier: LGPL-2.1-or-later
//! A type 17 DLL action names an installed File table key. Restrict the
//! guest-local bridge to an immediate, already mapped action belonging to
//! that same package. No implicit DLL loads or forwarder resolution.

use super::*;
use rpc::Action;
use std::os::unix::fs::MetadataExt;

const ERROR_FUNCTION_NOT_CALLED: u32 = 1626;
const DLL_FILE: u32 = 17;
const HIDE_TARGET: u32 = 0x2000;

fn component(db: &MsiDatabase, info: &Action) -> Result<String, u32> {
    if info.kind & !HIDE_TARGET != DLL_FILE {
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    let action = feature::rows(db, "CustomAction")
        .find(|row| row.text("Action") == Some(&info.name))
        .ok_or(ERROR_FUNCTION_NOT_CALLED)?;
    if action.number("Type") != Some(info.kind as i32)
        || action.text("Target") != Some(&info.procedure)
    {
        return Err(ERROR_INVALID_DATA);
    }
    let key = action.text("Source").ok_or(ERROR_INVALID_DATA)?;
    let file = feature::rows(db, "File")
        .find(|row| row.text("File") == Some(key))
        .ok_or(ERROR_INVALID_DATA)?;
    let id = file.text("Component_").ok_or(ERROR_INVALID_DATA)?;
    let row = feature::rows(db, "Component")
        .find(|row| row.text("Component") == Some(id))
        .ok_or(ERROR_INVALID_DATA)?;
    // Only a file-key component gives us an exact registered target.
    // Never infer a DLL path from an adjacent file or registry key.
    if row.text("KeyPath") != Some(key) || row.number("Attributes").unwrap_or(0) & (4 | 32) != 0 {
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    row.text("ComponentId")
        .filter(|s| is_valid_guid_braced(s))
        .map(str::to_owned)
        .ok_or(ERROR_INVALID_DATA)
}

fn registered_target(info: &Action) -> Result<Arc<Mutex<MsiDatabase>>, u32> {
    if info.name.is_empty()
        || info.procedure.is_empty()
        || !info.procedure.is_ascii()
        || !registration::filelist::valid_cache_path(&info.dll)
        || !info.dll.to_ascii_lowercase().ends_with(".dll")
    {
        return Err(ERROR_INVALID_DATA);
    }
    let db = {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match state.handles.get(&info.package) {
            Some(MsiObject::Install(inst)) => Arc::clone(&inst.db),
            _ => return Err(ERROR_INVALID_HANDLE),
        }
    };
    let (product, path, component) = {
        let package = db.lock().unwrap_or_else(|e| e.into_inner());
        let product = package
            .get_property("ProductCode")
            .filter(|s| is_valid_guid_braced(s))
            .ok_or(ERROR_UNKNOWN_PRODUCT)?;
        if !package.read_only {
            return Err(ERROR_FUNCTION_NOT_CALLED);
        }
        let path = package.path.clone().ok_or(ERROR_UNKNOWN_PRODUCT)?;
        (product, path, component(&package, info)?)
    };
    let properties = registration::product::open_product(&product)?;
    let cached = properties
        .get("LocalPackage")
        .or_else(|| properties.get("ManagedLocalPackage"))
        .filter(|s| registration::filelist::valid_cache_path(s))
        .and_then(|s| storage::Location::open(s, false))
        .ok_or(ERROR_UNKNOWN_PRODUCT)?;
    if path != cached.host {
        return Err(ERROR_UNKNOWN_PRODUCT);
    }
    match registration::state::component_path(&product, &component, None, 7) {
        Ok((INSTALLSTATE_LOCAL, path)) if path.eq_ignore_ascii_case(&info.dll) => Ok(db),
        _ => Err(ERROR_MOD_NOT_FOUND),
    }
}

struct Module(&'static dyn crate::LoaderOps, usize);
impl Drop for Module {
    fn drop(&mut self) {
        self.0.free_library(self.1);
    }
}

unsafe fn dispatch(info: &Action, db: &Arc<Mutex<MsiDatabase>>) -> Result<u32, u32> {
    let loader = crate::try_loader().ok_or(ERROR_MOD_NOT_FOUND)?;
    // Some loader lookups materialize a builtin on demand. A snapshot of
    // the live module list never resolves a missing DLL or a routed alias.
    let base = loader
        .loaded_modules()
        .into_iter()
        .find_map(|(base, _, path)| path.eq_ignore_ascii_case(&info.dll).then_some(base))
        .ok_or(ERROR_MOD_NOT_FOUND)?;
    if !loader.add_ref_module(base, false) {
        return Err(ERROR_MOD_NOT_FOUND);
    }
    let _guard = Module(loader, base);
    let metadata = storage::Location::open(&info.dll, false)
        .and_then(|loc| loc.read_file())
        .and_then(|file| file.metadata().ok())
        .ok_or(ERROR_MOD_NOT_FOUND)?;
    if !metadata.is_file()
        || !loader.is_module_live(base)
        || loader.is_builtin_module(base)
        || !loader
            .module_path(Some(base))
            .is_some_and(|p| p.eq_ignore_ascii_case(&info.dll))
        || loader.mapped_image_identity(base) != Some((metadata.dev(), metadata.ino()))
    {
        return Err(ERROR_MOD_NOT_FOUND);
    }
    let name = std::ffi::CString::new(info.procedure.as_bytes()).map_err(|_| ERROR_INVALID_DATA)?;
    let entry =
        crate::ntdll::RtlFindExportedRoutineByName(base as _, name.as_ptr().cast()) as usize;
    if entry == 0
        || loader.module_from_address(entry) != Some(base)
        || !loader.is_guest_pe_code(entry)
    {
        return Err(ERROR_PROC_NOT_FOUND);
    }
    if !crate::has_guest_dispatcher() {
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    // No MSI, registry, loader or database lock spans guest code.
    {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(state.handles.get(&info.package), Some(MsiObject::Install(inst))
            if Arc::ptr_eq(&inst.db, db))
        {
            return Err(ERROR_INVALID_HANDLE);
        }
    }
    Ok(crate::call_guest8(entry, info.package.into(), 0, 0, 0, 0, 0, 0, 0) as u32)
}

pub(super) unsafe fn execute(pid: u32, info: &Action) -> u32 {
    if crate::kernel32::process::GetCurrentProcessId() != pid {
        return ERROR_INVALID_HANDLE;
    }
    registered_target(info)
        .and_then(|db| dispatch(info, &db))
        .unwrap_or_else(|e| e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use feature::insert_test_rows as table;
    use FieldVal::{Int, Str};

    #[test]
    fn file_action_requires_unchanged_type_target_and_exact_component_key() {
        let mut db = MsiDatabase::new(None, true);
        let component_id = "{EAF4F3D6-711A-4A44-B747-E37703321082}";
        let s = |value: &str| Str(value.to_owned());
        table(
            &mut db,
            "CustomAction",
            &["Action", "Type", "Source", "Target"],
            vec![vec![s("Call"), Int(17), s("ActionFile"), s("Run")]],
        );
        table(
            &mut db,
            "File",
            &["File", "Component_"],
            vec![vec![s("ActionFile"), s("Library")]],
        );
        table(
            &mut db,
            "Component",
            &["Component", "ComponentId", "KeyPath", "Attributes"],
            vec![vec![s("Library"), s(component_id), s("ActionFile"), Int(0)]],
        );
        let mut info = Action {
            name: "Call".into(),
            kind: 17,
            dll: r"Q:\Actions\Library.dll".into(),
            procedure: "Run".into(),
            package: 0,
        };
        assert_eq!(component(&db, &info), Ok(component_id.into()));
        assert_eq!(registered_target(&info).err(), Some(ERROR_INVALID_HANDLE));
        info.kind |= 0x400;
        assert_eq!(component(&db, &info), Err(ERROR_FUNCTION_NOT_CALLED));
        info.kind = 17;
        info.procedure = "Other".into();
        assert_eq!(component(&db, &info), Err(ERROR_INVALID_DATA));
        info.procedure = "Run".into();
        db.tables.get_mut("Component").unwrap().rows[0][2] = s("Other");
        assert_eq!(component(&db, &info), Err(ERROR_FUNCTION_NOT_CALLED));
        info.dll = r"Q:\..\Windows\Library.dll".into();
        assert_eq!(registered_target(&info).err(), Some(ERROR_INVALID_DATA));
    }
}
