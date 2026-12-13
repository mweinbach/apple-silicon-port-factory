//! NT 5.x storage for the three Write* policy APIs from Windows powrprof.h.
//!
//! The powrprof.c exports in Wine 12.0-rc2 are stubs. These operations use
//! the runtime's process-local Win32 registry. They never select an active
//! policy, request a transition or modify native power settings. The stored
//! policy and the policy actually applied by an OS are separate concepts.

use super::*;

const REG_SZ: u32 = 1;
const NEWSCHEME: u32 = u32::MAX;

impl Key {
    pub(super) fn create(parent: HANDLE, subkey: &str) -> Result<Self, u32> {
        let mut key = ptr::null_mut();
        let rc = unsafe {
            advapi32::RegCreateKeyExW(
                parent,
                to_wide_z(subkey).as_ptr(),
                0,
                ptr::null_mut(),
                0,
                KEY_READ | KEY_WRITE,
                ptr::null_mut(),
                &mut key,
                ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        Ok(Self(key))
    }

    fn previous(&self, name: &str) -> Result<Option<(u32, Vec<u8>)>, u32> {
        let name = to_wide_z(name);
        let query = |ty: &mut u32, data, bytes: &mut u32| unsafe {
            advapi32::RegQueryValueExW(self.0, name.as_ptr(), ptr::null_mut(), ty, data, bytes)
        };
        let mut bytes = 0;
        let mut ty = 0;
        match query(&mut ty, ptr::null_mut(), &mut bytes) {
            err::ERROR_FILE_NOT_FOUND => return Ok(None),
            0 => (),
            rc => return Err(rc),
        }
        let mut data = Vec::new();
        data.try_reserve_exact(bytes as usize)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        data.resize(bytes as usize, 0);
        let rc = query(&mut ty, data.as_mut_ptr(), &mut bytes);
        if rc != 0 {
            return Err(rc);
        }
        data.truncate(bytes as usize);
        Ok(Some((ty, data)))
    }

    pub(super) fn set(&self, name: &str, ty: u32, data: &[u8]) -> u32 {
        let Ok(bytes) = u32::try_from(data.len()) else {
            return err::ERROR_BAD_LENGTH;
        };
        unsafe {
            advapi32::RegSetValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                0,
                ty,
                data.as_ptr(),
                bytes,
            )
        }
    }
}

type Field<'a> = (&'a Key, &'static str, u32, &'a [u8]);

// Journal all the affected values before updating the first one. On a late
// registry failure, restore the previous type and exact bytes, or remove only
// a value created by this operation. Never delete a guest registry subtree.
fn save(fields: &[Field<'_>]) -> Result<(), u32> {
    let previous = fields
        .iter()
        .map(|(key, name, _, _)| key.previous(name))
        .collect::<Result<Vec<_>, _>>()?;
    for (index, &(key, name, ty, bytes)) in fields.iter().enumerate() {
        let rc = key.set(name, ty, bytes);
        if rc == 0 {
            continue;
        }
        for (&(key, name, _, _), original) in fields[..index].iter().zip(&previous).rev() {
            let undo = match original {
                Some((ty, bytes)) => key.set(name, *ty, bytes),
                None => unsafe { advapi32::RegDeleteValueW(key.0, to_wide_z(name).as_ptr()) },
            };
            if undo != 0 {
                log::warn!("powrprof: could not restore {name} after registry error {rc}: {undo}");
            }
        }
        return Err(rc);
    }
    Ok(())
}

fn terminated(units: &[u16]) -> Result<Vec<u8>, u32> {
    let count = units.len().checked_add(1).ok_or(err::ERROR_BAD_LENGTH)?;
    if count > (u32::MAX / 2) as usize {
        return Err(err::ERROR_BAD_LENGTH);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(count * 2)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    for unit in units.iter().copied().chain([0]) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(bytes)
}

// Stage guest strings before opening or changing any key. Keep the original
// UTF-16, including unpaired surrogates. The registry requires a terminator.
fn guest_text(text: *const u16) -> Result<Vec<u8>, u32> {
    if text.is_null() {
        return terminated(&[]);
    }
    let mut bytes = crate::kernel32::memory::read_terminated_bytes::<2>(
        text as usize,
        crate::strings::DEFAULT_MAX_STR_LEN,
    )
    .map_err(|error| match error {
        err::ERROR_INSUFFICIENT_BUFFER => err::ERROR_BAD_LENGTH,
        other => other,
    })?;
    bytes
        .try_reserve(2)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    bytes.extend_from_slice(&[0, 0]);
    Ok(bytes)
}

impl PowerCfg {
    fn write_scheme(
        &self,
        id: u32,
        name: &[u8],
        description: &[u8],
        policy: &Policy,
    ) -> Result<(), u32> {
        // LastID is a decimal REG_SZ in the machine PowerCfg root. Replacing
        // a scheme below that index must not lower it.
        let last_id = match self.machine.text("LastID") {
            Ok(value) => decimal_id(&value[..value.len() - 1]).ok_or(err::ERROR_INVALID_DATA)?,
            Err(err::ERROR_FILE_NOT_FOUND) => {
                let mut highest = id;
                for root in [&self.user, &self.machine] {
                    match root.ids() {
                        Ok(ids) => highest = ids.into_iter().fold(highest, u32::max),
                        Err(err::ERROR_FILE_NOT_FOUND) => (),
                        Err(rc) => return Err(rc),
                    }
                }
                return self.save_scheme(id, name, description, policy, Some(highest));
            }
            Err(rc) => return Err(rc),
        };
        self.save_scheme(id, name, description, policy, (id > last_id).then_some(id))
    }

    fn save_scheme(
        &self,
        id: u32,
        name: &[u8],
        description: &[u8],
        policy: &Policy,
        last_id: Option<u32>,
    ) -> Result<(), u32> {
        let subkey = format!(r"{SCHEMES}\{id}");
        let machine = Key::create(self.machine.0, &subkey)?;
        let user = Key::create(self.user.0, &subkey)?;
        let mut fields: Vec<Field<'_>> = vec![
            (&machine, "Policies", REG_BINARY, &policy.machine),
            (&user, "Policies", REG_BINARY, &policy.user),
            (&user, "Name", REG_SZ, name),
            (&user, "Description", REG_SZ, description),
        ];
        let last;
        if let Some(id) = last_id {
            last = terminated(&id.to_string().encode_utf16().collect::<Vec<_>>())?;
            fields.push((&self.machine, "LastID", REG_SZ, &last));
        }
        save(&fields)
    }
}

impl Hives {
    fn writable(&self) -> Result<PowerCfg, u32> {
        Ok(PowerCfg {
            machine: Key::create(self.machine, POWER_CFG)?,
            user: Key::create(self.user, USER_POWER_CFG)?,
        })
    }

    pub(in super::super) unsafe fn write_global(&self, data: *const u8) -> BOOLEAN {
        if data.is_null() {
            return completed(Err(err::ERROR_INVALID_PARAMETER));
        }
        if !accessible(data.cast::<GlobalPolicy>(), false) {
            return completed(Err(err::ERROR_NOACCESS));
        }
        let policy = data.cast::<GlobalPolicy>().read_unaligned();
        completed(with_records(|| {
            let cfg = self.writable()?;
            let machine = Key::create(cfg.machine.0, GLOBAL)?;
            let user = Key::create(cfg.user.0, GLOBAL)?;
            save(&[
                (&machine, "Policies", REG_BINARY, &policy.machine),
                (&user, "Policies", REG_BINARY, &policy.user),
            ])
        }))
    }

    pub(in super::super) unsafe fn write_processor(&self, id: u32, data: *const u8) -> BOOLEAN {
        if data.is_null() || id == NEWSCHEME {
            return completed(Err(err::ERROR_INVALID_PARAMETER));
        }
        if !accessible(data.cast::<[u8; PROCESSOR_BYTES]>(), false) {
            return completed(Err(err::ERROR_NOACCESS));
        }
        let policy = data.cast::<[u8; PROCESSOR_BYTES]>().read_unaligned();
        completed(with_records(|| {
            let subkey = format!(r"{POWER_CFG}\{PROCESSORS}\{id}");
            let key = Key::create(self.machine, &subkey)?;
            let rc = key.set("Policies", REG_BINARY, &policy);
            if rc == 0 {
                Ok(())
            } else {
                Err(rc)
            }
        }))
    }

    pub(in super::super) unsafe fn write(
        &self,
        id: *const u32,
        name: *const u16,
        description: *const u16,
        data: *const u8,
    ) -> BOOLEAN {
        if id.is_null() || name.is_null() || data.is_null() {
            return completed(Err(err::ERROR_INVALID_PARAMETER));
        }
        if !accessible(id, false) {
            return completed(Err(err::ERROR_NOACCESS));
        }
        let id = id.read_unaligned();
        if id == NEWSCHEME {
            // The SDK spells this sentinel separately from explicit IDs and
            // marks puiID as input-only. Do not store it as an actual index
            // or write an unverified automatic assignment to guest memory.
            log::warn!("WritePwrScheme: NEWSCHEME requires automatic index assignment");
            return completed(Err(err::ERROR_NOT_SUPPORTED));
        }
        if !accessible(data.cast::<Policy>(), false) {
            return completed(Err(err::ERROR_NOACCESS));
        }
        let policy = data.cast::<Policy>().read_unaligned();
        let strings = guest_text(name)
            .and_then(|name| guest_text(description).map(|description| (name, description)));
        let (name, description) = match strings {
            Ok(pair) => pair,
            Err(rc) => return completed(Err(rc)),
        };
        completed(with_records(|| {
            self.writable()?
                .write_scheme(id, &name, &description, &policy)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{WriteGlobalPwrPolicy, WriteProcessorPwrScheme, WritePwrScheme};
    use super::super::tests::fixture;
    use super::*;

    #[test]
    fn late_access_denial_restores_replaced_and_absent_registry_values() {
        fixture("Rollback", |hives| {
            let cfg = hives.writable().unwrap();
            let readonly = Key::open(hives.machine, POWER_CFG, KEY_READ).unwrap();
            let original = [0x99, 0x21, 0x84];
            assert_eq!(cfg.machine.set("Existing", REG_BINARY, &original), 0);
            assert_eq!(cfg.machine.set("Untouched", REG_DWORD, &[5, 0, 0, 0]), 0);
            // Read access permits a complete journal. The third update
            // fails on the guest registry handle's missing KEY_SET_VALUE.
            assert_eq!(
                save(&[
                    (&cfg.machine, "Existing", REG_DWORD, &[1, 0, 0, 0]),
                    (&cfg.user, "New", REG_SZ, &[0, 0]),
                    (&readonly, "Denied", REG_BINARY, &[2]),
                ]),
                Err(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                cfg.machine.previous("Existing"),
                Ok(Some((REG_BINARY, original.to_vec())))
            );
            assert_eq!(
                cfg.machine.previous("Untouched"),
                Ok(Some((REG_DWORD, vec![5, 0, 0, 0])))
            );
            assert_eq!(cfg.user.previous("New"), Ok(None));
            assert_eq!(cfg.machine.previous("Denied"), Ok(None));
        });
    }

    #[test]
    fn writer_exports_reject_incomplete_inputs_before_opening_a_key() {
        for (name, address) in [
            ("WritePwrScheme", WritePwrScheme as *const ()),
            ("WriteGlobalPwrPolicy", WriteGlobalPwrPolicy as *const ()),
            (
                "WriteProcessorPwrScheme",
                WriteProcessorPwrScheme as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("powrprof.dll", name), Some(address));
        }
        unsafe {
            let name = to_wide_z("Name");
            let policy = [0u8; 144];
            assert_eq!(WriteGlobalPwrPolicy(ptr::null()), 0);
            assert_eq!(WriteProcessorPwrScheme(7, ptr::null()), 0);
            assert_eq!(
                WritePwrScheme(ptr::null(), name.as_ptr(), ptr::null(), policy.as_ptr()),
                0
            );
            assert_eq!(
                WritePwrScheme(&7, ptr::null(), ptr::null(), policy.as_ptr()),
                0
            );
            assert_eq!(
                WritePwrScheme(&7, name.as_ptr(), ptr::null(), ptr::null()),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            fixture("NoIndex", |hives| {
                let mut no_index = [0xabu8; 6];
                let unaligned = no_index.as_mut_ptr().add(1).cast::<u32>();
                unaligned.write_unaligned(NEWSCHEME);
                assert_eq!(
                    hives.write(unaligned, name.as_ptr(), ptr::null(), policy.as_ptr()),
                    0
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert_eq!(no_index, [0xab, 0xff, 0xff, 0xff, 0xff, 0xab]);
                let invalid = usize::MAX as *const u8;
                assert_eq!(hives.write_global(invalid), 0);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                assert_eq!(hives.write_processor(7, invalid), 0);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                for (id, title, desc, p) in [
                    (invalid.cast(), name.as_ptr(), ptr::null(), policy.as_ptr()),
                    (&7, invalid.cast(), ptr::null(), policy.as_ptr()),
                    (&7, name.as_ptr(), invalid.cast(), policy.as_ptr()),
                    (&7, name.as_ptr(), ptr::null(), invalid),
                ] {
                    assert_eq!(hives.write(id, title, desc, p), 0);
                    assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                }
                assert!(matches!(hives.open(), Err(err::ERROR_FILE_NOT_FOUND)));
            });
        }
    }

    #[test]
    fn write_read_replace_enumerate_and_leave_selection_unchanged() {
        struct Snapshot<'a> {
            hives: &'a Hives,
            id: u32,
            bytes: [u8; 144],
            name: Vec<u16>,
            description: Vec<u16>,
            matched: bool,
        }
        unsafe extern "win64" fn inspect(
            id: u32,
            name_bytes: u32,
            name: *const u16,
            description_bytes: u32,
            description: *const u16,
            policy: *const u8,
            context: *mut Snapshot<'_>,
        ) -> BOOLEAN {
            let snapshot = &mut *context;
            if snapshot.id != id {
                return 1;
            }
            // Reenter the policy reader. No store lock may be held.
            let mut bytes = [0; 144];
            let ok = snapshot.hives.read(id, bytes.as_mut_ptr());
            let read = |p: *const u16, count: u32| {
                (0..count as usize / 2)
                    .map(|i| p.add(i).read_unaligned())
                    .collect::<Vec<_>>()
            };
            snapshot.matched = ok == 1
                && bytes == snapshot.bytes
                && policy.cast::<[u8; 144]>().read_unaligned() == bytes
                && read(name, name_bytes) == snapshot.name
                && read(description, description_bytes) == snapshot.description;
            0
        }
        fixture("Store", |hives| unsafe {
            let mut global = [0u8; 194];
            global[1] = 1;
            global[1 + GLOBAL_USER_BYTES] = 1;
            global[192] = 0x75;
            let mut processor = [0u8; 158];
            processor[1] = 1;
            processor[5] = 1;
            processor[81] = 1;
            processor[156] = 0x85;
            let mut policy = [0u8; 146];
            policy[1] = 1;
            policy[1 + USER_BYTES] = 1;
            policy[144] = 0x95;
            let data = policy.as_ptr().add(1);
            let mut id = [0xacu8; 6];
            let index = id.as_mut_ptr().add(1).cast::<u32>();
            index.write_unaligned(17);
            let name = to_wide_z("Portable");
            assert_eq!(hives.write(index, name.as_ptr(), ptr::null(), data), 1);
            assert_eq!(id, [0xac, 17, 0, 0, 0, 0xac]);
            let cfg = hives.writable().unwrap();
            assert_eq!(cfg.machine.text("LastID").unwrap(), to_wide_z("17"));
            assert_eq!(cfg.user.active(), Err(err::ERROR_FILE_NOT_FOUND));
            let key = cfg.user.scheme(17).unwrap();
            assert_eq!(key.text("Description").unwrap(), vec![0]);
            assert_eq!(key.text("Name").unwrap(), name);
            assert_eq!(hives.write_global(global.as_ptr().add(1)), 1);
            assert_eq!(hives.write_processor(17, processor.as_ptr().add(1)), 1);
            let mut out = [0xff; 194];
            let target = out.as_mut_ptr().add(1);
            assert_eq!(hives.global(target), 1);
            assert_eq!(out[1..193], global[1..193]);
            assert_eq!((out[0], out[193]), (0xff, 0xff));
            out.fill(0xff);
            assert_eq!(hives.processor(17, target), 1);
            assert_eq!(out[1..157], processor[1..157]);
            assert_eq!((out[0], out[157]), (0xff, 0xff));
            assert_eq!(
                cfg.user
                    .set("CurrentPowerPolicy", REG_SZ, &[49, 0, 55, 0, 0, 0]),
                0
            );
            // A second scheme can be replaced with new metadata and bytes
            // without switching away from the selected scheme.
            assert_eq!(hives.write(&3, name.as_ptr(), ptr::null(), data), 1);
            let mut replacement = policy;
            replacement[144] = 0x5a;
            let mut raw = vec![0xf1u8];
            let name = to_wide_z("Quiet 🌙");
            raw.extend(name.iter().flat_map(|unit| unit.to_le_bytes()));
            let desc = to_wide_z("Night");
            assert_eq!(
                hives.write(
                    &3,
                    raw.as_ptr().add(1).cast(),
                    desc.as_ptr(),
                    replacement.as_ptr().add(1)
                ),
                1
            );
            raw.fill(0xdd);
            crate::com::register_vtable_ptrs(&[inspect as *const () as usize]);
            let mut snapshot = Snapshot {
                hives,
                id: 3,
                bytes: replacement[1..145].try_into().unwrap(),
                name,
                description: desc,
                matched: false,
            };
            let ctx = ptr::addr_of_mut!(snapshot) as isize;
            assert_eq!(hives.enumerate(inspect as *const () as usize, ctx), 1);
            assert!(snapshot.matched);
            assert_eq!(cfg.machine.text("LastID").unwrap(), to_wide_z("17"));
            let mut active = 0;
            assert_eq!(hives.active(&mut active), 1);
            assert_eq!(active, 17);
            out.fill(0xff);
            assert_eq!(hives.current(ptr::null_mut(), target), 1);
            assert_eq!(out[1..145], policy[1..145]);
            assert_eq!((out[0], out[145]), (0xff, 0xff));
            assert_eq!(
                hives.write(&24, to_wide_z("New").as_ptr(), ptr::null(), data),
                1
            );
            assert_eq!(cfg.machine.text("LastID").unwrap(), to_wide_z("24"));
            assert_eq!(cfg.user.active(), Ok(17));
        });
    }

    #[test]
    fn late_failure_restores_prior_types_data_and_absence() {
        fixture("Rollback", |hives| {
            let cfg = hives.writable().unwrap();
            let deny_write = Key::open(hives.user, USER_POWER_CFG, KEY_READ).unwrap();
            assert_eq!(cfg.machine.set("Old", REG_BINARY, &[1, 2, 3]), 0);
            let result = save(&[
                (&cfg.machine, "Old", REG_SZ, &[0, 0]),
                (&cfg.machine, "New", REG_BINARY, &[4]),
                (&deny_write, "Denied", REG_BINARY, &[5]),
            ]);
            assert_eq!(result, Err(err::ERROR_ACCESS_DENIED));
            assert_eq!(
                cfg.machine.previous("Old"),
                Ok(Some((REG_BINARY, vec![1, 2, 3])))
            );
            assert_eq!(cfg.machine.previous("New"), Ok(None));
            assert_eq!(cfg.user.previous("Denied"), Ok(None));
        });
    }
}
