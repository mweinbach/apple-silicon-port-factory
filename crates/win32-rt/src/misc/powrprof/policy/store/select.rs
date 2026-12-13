//! Windows SDK powrprof.h. Legacy schemes use decimal IDs and two
//! registry trees, distinct from the GUID-based APIs. Never change the
//! host power source or native power preferences.
use super::*;

impl Hives {
    pub(in super::super::super) unsafe fn select(
        &self,
        id: u32,
        global: *const u8,
        local: *const u8,
    ) -> BOOLEAN {
        if id == NEWSCHEME {
            return completed(Err(err::ERROR_INVALID_PARAMETER));
        }
        if (!global.is_null() && !accessible(global.cast::<GlobalPolicy>(), false))
            || (!local.is_null() && !accessible(local.cast::<Policy>(), false))
        {
            return completed(Err(err::ERROR_NOACCESS));
        }
        let global = (!global.is_null()).then(|| global.cast::<GlobalPolicy>().read_unaligned());
        let local = (!local.is_null()).then(|| local.cast::<Policy>().read_unaligned());
        completed(with_records(|| {
            // A replacement cannot implicitly invent a scheme.
            self.open()?.read(id)?;
            let cfg = self.writable()?;
            let selected = terminated(&id.to_string().encode_utf16().collect::<Vec<_>>())?;
            let (machine, user, local_machine, local_user);
            let mut fields: Vec<Field<'_>> = vec![];
            if let Some(data) = &global {
                machine = Key::create(cfg.machine.0, GLOBAL)?;
                user = Key::create(cfg.user.0, GLOBAL)?;
                fields.push((&machine, "Policies", REG_BINARY, &data.machine));
                fields.push((&user, "Policies", REG_BINARY, &data.user));
            }
            if let Some(data) = &local {
                let path = format!(r"{SCHEMES}\{id}");
                local_machine = Key::create(cfg.machine.0, &path)?;
                local_user = Key::create(cfg.user.0, &path)?;
                fields.push((&local_machine, "Policies", REG_BINARY, &data.machine));
                fields.push((&local_user, "Policies", REG_BINARY, &data.user));
            }
            fields.push((&cfg.user, "CurrentPowerPolicy", REG_SZ, &selected));
            save(&fields)
        }))
    }

    pub(in super::super::super) fn delete(&self, id: u32) -> BOOLEAN {
        if id == NEWSCHEME {
            return completed(Err(err::ERROR_INVALID_PARAMETER));
        }
        completed(with_records(|| {
            let cfg = self.open()?;
            match cfg.user.active() {
                Ok(current) if current == id => return Err(err::ERROR_ACCESS_DENIED),
                Ok(_) | Err(err::ERROR_FILE_NOT_FOUND) => (),
                Err(e) => return Err(e),
            }
            cfg.read(id)?;
            let cfg = self.writable()?;
            let path = format!(r"{SCHEMES}\{id}");
            let mut records = vec![
                Record::capture(cfg.user.0, &path, &["Name", "Description", "Policies"])?,
                Record::capture(cfg.machine.0, &path, &["Policies"])?,
            ];
            let cpu = format!(r"{PROCESSORS}\{id}");
            match Record::capture(cfg.machine.0, &cpu, &["Policies"]) {
                Ok(record) => records.push(record),
                Err(err::ERROR_FILE_NOT_FOUND) => (),
                Err(e) => return Err(e),
            }
            for (i, record) in records.iter().enumerate() {
                let result = unsafe {
                    advapi32::RegDeleteKeyW(record.root, to_wide_z(&record.path).as_ptr())
                };
                if result != 0 {
                    for prior in records[..i].iter().rev() {
                        if let Err(e) = prior.restore() {
                            log::warn!(
                                "powrprof: failed to restore policy {id} after error {result}: {e}"
                            );
                        }
                    }
                    return Err(result);
                }
            }
            Ok(())
        }))
    }

    pub(in super::super::super) fn select_balanced(&self, root: &str, id: &str) -> u32 {
        with_records(|| {
            let select = || {
                let value = terminated(&id.encode_utf16().collect::<Vec<_>>())?;
                let key = Key::create(self.machine, root)?;
                save(&[(&key, "ActivePowerScheme", REG_SZ, &value)])
            };
            select().err().unwrap_or(0)
        })
    }
}

struct Record {
    root: HANDLE,
    path: String,
    fields: Vec<(&'static str, u32, Vec<u8>)>,
}

impl Record {
    fn capture(root: HANDLE, path: &str, names: &[&'static str]) -> Result<Self, u32> {
        let key = Key::open(root, path, KEY_READ)?;
        let mut children = 0;
        let mut values = 0;
        let status = unsafe {
            advapi32::RegQueryInfoKeyW(
                key.0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut children,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut values,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(status);
        }
        // No recursive removals or destruction of arbitrary guest data.
        if children != 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let mut fields = Vec::new();
        for &name in names {
            if let Some((ty, bytes)) = key.previous(name)? {
                fields.push((name, ty, bytes));
            }
        }
        if values as usize != fields.len() {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        Ok(Self {
            root,
            path: path.into(),
            fields,
        })
    }

    fn restore(&self) -> Result<(), u32> {
        let key = Key::create(self.root, &self.path)?;
        for (name, ty, bytes) in &self.fields {
            let result = key.set(name, *ty, bytes);
            if result != 0 {
                return Err(result);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::fixture;
    use super::*;
    #[test]
    fn activate_merge_switch_and_delete_only_owned_records() {
        fixture("Selection", |hives| unsafe {
            let cfg = hives.writable().unwrap();
            let data = Policy {
                user: [5; 80],
                machine: [6; 64],
            };
            let name = terminated(&[65]).unwrap();
            for id in [3, 7] {
                cfg.save_scheme(id, &name, &name, &data, None).unwrap();
            }
            let global = [0xa1u8; 192];
            let local = [0xb2u8; 144];
            assert_eq!(hives.select(3, global.as_ptr(), local.as_ptr()), 1);
            assert_eq!(cfg.user.active(), Ok(3));

            assert_eq!(cfg.global().unwrap().user, [0xa1; 176]);
            assert_eq!(cfg.read(3).unwrap().machine, [0xb2; 64]);
            assert_eq!(hives.delete(3), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(hives.select(12, ptr::null(), ptr::null()), 0);
            assert_eq!(cfg.user.active(), Ok(3));
            assert_eq!(hives.select(7, ptr::null(), ptr::null()), 1);
            assert_eq!(cfg.user.active(), Ok(7));
            assert_eq!(cfg.read(7).unwrap().machine, [6; 64]);
            assert_eq!(hives.delete(3), 1);
            assert!(matches!(cfg.read(3), Err(err::ERROR_FILE_NOT_FOUND)));
            assert_eq!(hives.delete(3), 0);
        });
    }

    #[test]
    fn preserve_unknown_values_and_distinguish_guid_selection() {
        fixture("SelectionReserved", |hives| {
            let cfg = hives.writable().unwrap();
            let data = Policy {
                user: [5; 80],
                machine: [6; 64],
            };
            let name = terminated(&[65]).unwrap();
            cfg.save_scheme(3, &name, &name, &data, None).unwrap();
            let scheme = Key::create(cfg.machine.0, &format!(r"{SCHEMES}\3")).unwrap();
            assert_eq!(scheme.set("Extra", REG_SZ, &name), 0);
            assert_eq!(hives.delete(3), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(cfg.read(3).unwrap().machine, [6; 64]);
            assert_eq!(hives.select_balanced("Modern", "TestGuid"), 0);
            assert_eq!(
                Key::open(hives.machine, "Modern", KEY_READ)
                    .unwrap()
                    .text("ActivePowerScheme")
                    .unwrap(),
                to_wide_z("TestGuid")
            );
            assert_eq!(cfg.user.active(), Err(err::ERROR_FILE_NOT_FOUND));
        });
    }
}
