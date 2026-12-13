//! Disk-space costing for MSI sessions. Adapted from Wine 12.0-rc2
//! dlls/msi/{action.c,install.c,msi.c,msipriv.h}.
//! Copyright 2004-2005 Aric Stewart and 2002-2005 Mike McCormack for CodeWeavers.
//! LGPL-2.1-or-later.
use super::*;

// Wine msipriv.h cost_from_size. Round each file, not the aggregate, to
// a 4 KiB allocation unit, returning the number of 512-byte units.
pub(super) fn cost_units(bytes: i64) -> Result<i32, u32> {
    let rounded = bytes.checked_add(4095).ok_or(ERROR_FUNCTION_FAILED)? & !4095;
    i32::try_from(rounded / 512).map_err(|_| ERROR_FUNCTION_FAILED)
}

/// ReserveCost amounts are bytes of free space, not individual files.
/// Round to the 512-byte unit exposed by the MSI cost APIs.
#[derive(Default)]
pub(super) struct Reservation {
    local: i32,
    source: i32,
}

impl Reservation {
    fn units(&self, action: INSTALLSTATE) -> i32 {
        match action {
            INSTALLSTATE_LOCAL => self.local,
            INSTALLSTATE_SOURCE => self.source,
            _ => 0,
        }
    }
}

fn reservations(inst: &MsiInstall, paths: &Targets) -> Result<Vec<BTreeMap<u8, Reservation>>, u32> {
    let plan = &inst.feature_plan;
    let mut reserved: Vec<_> = (0..plan.components.len())
        .map(|_| BTreeMap::new())
        .collect();
    // MSIFASTINSTALL bit 2 limits this pass to file costing.
    if number(inst, "MSIFASTINSTALL", 0) & 2 != 0 {
        return Ok(reserved);
    }
    let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
    // ReserveCost rows may be added between CostInitialize and FileCost.
    for row in rows(&db, "ReserveCost") {
        let &id = plan
            .component_ids
            .get(row.required("Component_")?)
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let component = &plan.components[id];
        if !component.enabled {
            continue;
        }
        let units = |name| {
            row.number(name)
                .filter(|&n| n >= 0)
                .map(|n| (n as u32).div_ceil(512) as i32)
                .ok_or(ERROR_INSTALL_PACKAGE_INVALID)
        };
        let local = units("ReserveLocal")?;
        let source = units("ReserveSource")?;
        if local == 0 && source == 0 {
            continue;
        }
        // ReserveFolder normally names a Directory or an AppSearch
        // property. A row without a separate folder uses its component.
        let folder = row.text("ReserveFolder").unwrap_or(&component.directory);
        let drive = paths
            .directory(folder)
            .ok()
            .or_else(|| inst.properties.get(folder).map(String::as_str))
            .and_then(drive_letter)
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let reserve = reserved[id]
            .entry(drive)
            .or_insert_with(Reservation::default);
        reserve.local = reserve
            .local
            .checked_add(local)
            .ok_or(ERROR_FUNCTION_FAILED)?;
        reserve.source = reserve
            .source
            .checked_add(source)
            .ok_or(ERROR_FUNCTION_FAILED)?;
    }
    Ok(reserved)
}

impl Component {
    pub(super) fn required_units(&self, action: INSTALLSTATE) -> Result<i32, u32> {
        if !self.enabled {
            return Ok(0);
        }
        let base = if action == INSTALLSTATE_LOCAL {
            self.cost
        } else {
            0
        };
        self.reserves.values().try_fold(base, |total, reserve| {
            total
                .checked_add(reserve.units(action))
                .ok_or(ERROR_FUNCTION_FAILED)
        })
    }
}

pub(super) fn calculate_costs(inst: &mut MsiInstall, paths: &Targets) -> Result<(), u32> {
    let reserved = reservations(inst, paths)?;
    let costs = files::calculate(inst, paths)?;
    for ((c, charge), reserves) in inst
        .feature_plan
        .components
        .iter_mut()
        .zip(costs)
        .zip(reserved)
    {
        c.reserves = reserves;
        c.cost = charge.cost;
        c.rollback = charge.rollback;
        c.drive = charge.drive;
    }
    Ok(())
}

pub(super) fn clear_space(inst: &mut MsiInstall) {
    for name in [
        "OutOfDiskSpace",
        "OutOfNoRbDiskSpace",
        "PrimaryVolumePath",
        "PrimaryVolumeSpaceAvailable",
        "PrimaryVolumeSpaceRequired",
        "PrimaryVolumeSpaceRemaining",
    ] {
        inst.properties.remove(name);
    }
}

fn drive_root(drives: &Drives, drive: u8) -> Option<(String, PathBuf)> {
    let root = format!(r"{}:\", drive as char);
    let host = drives.existing(&root)?;
    (host.is_dir() && drive::maps_to(&root, &host)).then_some((root, host))
}

fn measure(drives: &Drives, drive: u8) -> Option<u64> {
    let (root, _) = drive_root(drives, drive)?;
    free_space(&root)
}

fn free_space(root: &str) -> Option<u64> {
    let mut available = 0;
    let saved = crate::teb::last_error();
    let ok = unsafe {
        crate::kernel32::file::GetDiskFreeSpaceExW(
            to_wide_z(root).as_ptr(),
            &mut available,
            null_mut(),
            null_mut(),
        )
    };
    crate::teb::set_last_error(saved);
    (ok != FALSE).then_some(available)
}

// ROOTDRIVE for a local installation is the writable fixed drive with
// the most space available to this user. Check permissions without a
// temporary write. Never treat a mapped subdirectory as a drive root.
fn choose_root(drives: &Drives, available: impl Fn(&str) -> Option<u64>) -> Option<u8> {
    use std::cmp::Reverse;
    const DRIVE_FIXED: u32 = 3;
    let mut best = None;
    for (prefix, _) in &drives.0 {
        let [letter, b':'] = prefix.as_bytes() else {
            continue;
        };
        let letter = letter.to_ascii_uppercase();
        let Some((guest, host)) = drive_root(drives, letter) else {
            continue;
        };
        if crate::path::is_protected_host_write(&host) {
            continue;
        }
        let Ok(path) = std::ffi::CString::new(host.as_os_str().as_encoded_bytes()) else {
            continue;
        };
        if unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) } != 0
            || unsafe { crate::kernel32::file::GetDriveTypeW(to_wide_z(&guest).as_ptr()) }
                != DRIVE_FIXED
        {
            continue;
        }
        if let Some(space) = available(&guest) {
            // Several virtual letters often refer to the same host volume.
            best = best.max(Some((space, letter == SYSTEM_DRIVE, Reverse(letter))));
        }
    }
    best.map(|(_, _, Reverse(letter))| letter)
}

pub(super) fn default_root() -> String {
    let drives = Drives(crate::path::list_mounts());
    let letter = choose_root(&drives, free_space).unwrap_or(SYSTEM_DRIVE);
    format!(r"{}:\", letter as char)
}

/// CostFinalize can price files even when a target volume isn't present
/// yet. Leave unavailable measurements unset. InstallValidate must fail
/// if a selected target cannot be measured or does not have enough space.
pub(super) fn refresh_space(inst: &mut MsiInstall) {
    if inst.feature_plan.finalized {
        let _ = validate_space(inst);
    }
}

pub(super) fn validate_space(inst: &mut MsiInstall) -> Result<(), u32> {
    let drives = Drives(crate::path::list_mounts());
    check_space(inst, |letter| measure(&drives, letter))
}

pub(super) fn check_space(
    inst: &mut MsiInstall,
    available: impl Fn(u8) -> Option<u64>,
) -> Result<(), u32> {
    if !inst.feature_plan.finalized {
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    clear_space(inst);
    let primary = inst.feature_plan.primary;
    let rollback = number(inst, "RollbackDisabled", 0) == 0;
    let mut volumes = BTreeMap::<u8, (i128, i128)>::new();
    for c in &inst.feature_plan.components {
        if !c.enabled {
            continue;
        }
        for (&drive, reserve) in &c.reserves {
            let amount = reserve.units(c.state.action);
            if amount != 0 {
                volumes.entry(drive).or_default().0 += i128::from(amount);
            }
        }
        if c.state.action == INSTALLSTATE_LOCAL {
            if let Some(drive) = c.drive {
                let (required, backup) = volumes.entry(drive).or_default();
                *required += i128::from(c.cost);
                *backup += i128::from(c.rollback);
            }
        }
    }
    let mut missing = false;
    let mut short = false;
    let mut short_no_rollback = false;
    if let Some(letter) = primary {
        volumes.entry(letter).or_default();
    }
    for (drive, (need, backup)) in volumes {
        let free = available(drive).map(|bytes| i128::from(bytes / 512));
        if primary == Some(drive) {
            let props = &mut inst.properties;
            props.insert("PrimaryVolumePath".into(), format!("{}:", drive as char));
            props.insert("PrimaryVolumeSpaceRequired".into(), need.to_string());
            if let Some(free) = free {
                props.insert("PrimaryVolumeSpaceAvailable".into(), free.to_string());
                props.insert(
                    "PrimaryVolumeSpaceRemaining".into(),
                    (free - need).to_string(),
                );
            }
        }
        let Some(free) = free else {
            missing |= need > 0 || rollback && backup > 0;
            continue;
        };
        short_no_rollback |= need > free;
        short |= need + if rollback { backup } else { 0 } > free;
    }
    for (key, value) in [
        ("OutOfDiskSpace", short),
        ("OutOfNoRbDiskSpace", short_no_rollback),
    ] {
        if value || !missing {
            inst.properties
                .insert(key.into(), u8::from(value).to_string());
        }
    }
    if short {
        Err(ERROR_INSTALL_FAILURE)
    } else if missing {
        Err(ERROR_FUNCTION_FAILED)
    } else {
        Ok(())
    }
}

impl Plan {
    pub(super) fn feature_cost(
        &self,
        name: &str,
        tree: i32,
        state: INSTALLSTATE,
    ) -> Result<i32, u32> {
        let &root = self.feature_ids.get(name).ok_or(ERROR_UNKNOWN_FEATURE)?;
        if !self.finalized {
            return Err(ERROR_FUNCTION_NOT_CALLED);
        }
        if !(0..=2).contains(&tree)
            || !matches!(
                state,
                INSTALLSTATE_UNKNOWN
                    | INSTALLSTATE_ABSENT
                    | INSTALLSTATE_LOCAL
                    | INSTALLSTATE_SOURCE
                    | INSTALLSTATE_DEFAULT
            )
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        // MsiGetFeatureCost includes the named feature both when walking
        // toward the root and when including descendants.
        let mut pending = vec![root];
        let mut seen = HashSet::new();
        let mut cost = 0i32;
        while let Some(id) = pending.pop() {
            let f = &self.features[id];
            match tree {
                1 => pending.extend_from_slice(&f.children),
                2 => pending.extend(f.parent),
                _ => (),
            }
            let requested = if state == INSTALLSTATE_DEFAULT {
                f.default_action()
            } else {
                state
            };
            if f.state.action != requested {
                continue;
            }
            for &component in &f.components {
                if seen.insert(component) {
                    let c = &self.components[component];
                    cost = cost
                        .checked_add(c.required_units(c.state.action)?)
                        .ok_or(ERROR_FUNCTION_FAILED)?;
                }
            }
        }
        Ok(cost)
    }
}

const SYSTEM_DRIVE: u8 = crate::kernel32::sysinfo::WINDOWS_DIR.as_bytes()[0];
const MAX_DATABASE: u64 = 512 * 1024 * 1024;

pub(super) fn component_cost(
    c: &Component,
    state: INSTALLSTATE,
    index: u32,
) -> Result<(u8, i32, i32), u32> {
    let action = match state {
        INSTALLSTATE_UNKNOWN | INSTALLSTATE_DEFAULT => c.state.action,
        INSTALLSTATE_ADVERTISED
        | INSTALLSTATE_ABSENT
        | INSTALLSTATE_LOCAL
        | INSTALLSTATE_SOURCE => state,
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let mut drives = BTreeMap::new();
    if c.enabled {
        if !c.files.is_empty() {
            let drive = c.drive.ok_or(ERROR_NO_MORE_ITEMS)?;
            let cost = if action == INSTALLSTATE_LOCAL {
                c.cost
            } else {
                0
            };
            drives.insert(drive, (cost, if c.assembly { cost.max(0) } else { 0 }));
        }
        // Combine a target and any reservations for it. Other reserved
        // volumes occupy their own indices in deterministic drive order.
        for (&drive, reserve) in &c.reserves {
            let amount = reserve.units(action);
            if amount > 0 {
                let (total, _) = drives.entry(drive).or_default();
                *total = total.checked_add(amount).ok_or(ERROR_FUNCTION_FAILED)?;
            }
        }
    }
    if drives.is_empty() && (!c.enabled || c.key.is_none()) {
        drives.insert(SYSTEM_DRIVE, (0, 0));
    }
    let (letter, (cost, temporary)) = drives
        .into_iter()
        .nth(index as usize)
        .ok_or(ERROR_NO_MORE_ITEMS)?;
    Ok((letter, cost, temporary))
}

// The package storage represented by a session can be an immutable opened
// image, a newly created physical package or an in-memory database.
fn database_size(db: &MsiDatabase) -> Result<u64, u32> {
    if let Some(bytes) = db.image.as_ref().and_then(|image| image.bytes()) {
        return Ok(bytes.len() as u64);
    }
    if let Some(host) = &db.path {
        let guest = crate::path::to_win(host)
            .filter(|name| !name.contains('%'))
            .ok_or(ERROR_FUNCTION_FAILED)?;
        let file = storage::Location::open(&guest, false)
            .filter(|location| &location.host == host)
            .and_then(|location| location.read_file())
            .ok_or(ERROR_FUNCTION_FAILED)?;
        return file
            .metadata()
            .map(|m| m.len())
            .map_err(|_| ERROR_FUNCTION_FAILED);
    }

    // Guard the encoder's input as well as its output. A repeated reference
    // in an OBJECT column may otherwise make a small image expensive to price.
    let mut remaining = MAX_DATABASE;
    for value in db
        .tables
        .values()
        .filter(|table| table.persistent)
        .flat_map(|table| table.rows.iter().flatten())
    {
        let bytes = match value {
            FieldVal::Str(text) => text.len(),
            FieldVal::Stream { data, .. } => data.len(),
            _ => 0,
        };
        remaining = remaining
            .checked_sub(4)
            .and_then(|remaining| remaining.checked_sub(bytes as u64))
            .ok_or(ERROR_OUTOFMEMORY)?;
    }
    let image = if db.image.is_some() {
        compound::write::package(db).ok_or(ERROR_FUNCTION_FAILED)?
    } else {
        db.serialize()
    };
    Ok(image.len() as u64)
}

pub(super) fn enumerate(
    h: MSIHANDLE,
    name: Option<&str>,
    state: INSTALLSTATE,
    index: u32,
    capacity: u32,
) -> Result<(u8, i32, i32), u32> {
    // A null/empty name asks for the temporary package cache. Release the
    // process handle lock before opening a file or encoding the database.
    let db = {
        let handles = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(MsiObject::Install(inst)) = handles.handles.get(&h) else {
            return Err(ERROR_INVALID_HANDLE);
        };
        if !inst.feature_plan.initialized {
            return Err(ERROR_INVALID_HANDLE_STATE);
        }
        if !inst.feature_plan.finalized || number(inst, "CostingComplete", 0) == 0 {
            return Err(ERROR_FUNCTION_NOT_CALLED);
        }
        let component = name
            .filter(|n| !n.is_empty())
            .map(|n| inst.feature_plan.component(n))
            .transpose()?;
        if capacity < 3 {
            return Err(ERROR_MORE_DATA);
        }
        if let Some(component) = component {
            return component_cost(component, state, index);
        }
        if index != 0 {
            return Err(ERROR_NO_MORE_ITEMS);
        }
        Arc::clone(&inst.db)
    };
    let size = database_size(&db.lock().unwrap_or_else(|e| e.into_inner()))?;
    if size > MAX_DATABASE {
        return Err(ERROR_OUTOFMEMORY);
    }
    Ok((SYSTEM_DRIVE, 0, cost_units(size as i64)?))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{property, Root, Session};
    use super::*;

    #[test]
    fn default_drive_uses_available_space_and_respects_package_overrides() {
        let root = Root::new();
        let mounts = ["C:", "Q:", "R:", r"S:\nested"];
        let _guards: Vec<_> = mounts
            .iter()
            .map(|prefix| crate::path::tests::scoped_mount_for_test(prefix, &root.0))
            .collect();
        let drives = Drives(
            mounts
                .into_iter()
                .map(|prefix| (prefix.into(), root.0.clone()))
                .collect(),
        );
        let available = |prefix: &str| match prefix {
            r"C:\" => Some(1024),
            r"Q:\" => Some(4096),
            r"R:\" => None,
            _ => panic!("queried a non-drive mapping"),
        };
        assert_eq!(choose_root(&drives, available), Some(b'Q'));
        assert_eq!(choose_root(&drives, |_| Some(2048)), Some(b'C'));
        assert_eq!(choose_root(&drives, |_| None), None);
        assert!(choose_root(&drives, free_space).is_some());

        let mut db = MsiDatabase::new(None, false);
        db.set_property("ROOTDRIVE", Some(r"R:\"));
        let session = Session::open(db);
        assert_eq!(do_action(session.0, "CostInitialize"), ERROR_SUCCESS);
        assert_eq!(property(session.0, "ROOTDRIVE"), r"R:\");
    }
}
