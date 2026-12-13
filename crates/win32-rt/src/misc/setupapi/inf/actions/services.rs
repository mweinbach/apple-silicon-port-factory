//! INF service directives map to the process-local service records in
//! Advapi32. No process is started and no native driver is loaded.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/install.c and tests/install.c,
//! copyright 2002 Alexandre Julliard for CodeWeavers, 2007 Misha Koshelev.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::advapi32::{
    ChangeServiceConfig2W, CloseServiceHandle, CreateServiceW, DeleteService, OpenSCManagerW,
    OpenServiceW,
};
use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_NOT_SUPPORTED};

const BAD_SECTION: u32 = 0xe000_0217;
const ASSOC_SERVICE: u32 = 2;
const SUPPORTED: u32 = ASSOC_SERVICE | 0x1f8; // no-clobber fields for new services
const SERVICE_DOES_NOT_EXIST: u32 = 1060;

struct ScHandle(HANDLE);
impl ScHandle {
    fn new(raw: HANDLE) -> Api<Self> {
        if raw.is_null() {
            Err(last_error())
        } else {
            Ok(Self(raw))
        }
    }
}
impl Drop for ScHandle {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

struct Spec {
    name: String,
    display: Option<String>,
    description: Option<String>,
    group: Option<String>,
    binary: String,
    kind: u32,
    start: u32,
    error: u32,
    dependencies: Vec<u16>,
}

impl Spec {
    fn parse(inf: HANDLE, name: String, section: &str) -> Api<Self> {
        let config = rows(inf, section).map_err(|_| BAD_SECTION)?;
        let get = |key: &str| config.iter().find(|r| r.key.eq_ignore_ascii_case(key));
        let value = |key: &str| get(key).map(|r| r.get(0)).filter(|s| !s.is_empty());
        let number = |key: &str| integer(value(key).ok_or(BAD_SECTION)?).map_err(|_| BAD_SECTION);
        let binary = value("ServiceBinary").ok_or(BAD_SECTION)?;
        let kind = number("ServiceType")?;
        let start = number("StartType")?;
        let error = number("ErrorControl")?;
        if !matches!(kind, 1 | 2 | 8 | 16 | 32 | 0x110 | 0x120)
            || start > 4
            || error > 3
            || (start < 2 && kind > 2)
            || binary.contains(['\n', '\r'])
        {
            return Err(BAD_SECTION);
        }
        // A malformed or unsupported directive must fail before CreateServiceW.
        for row in &config {
            if !matches!(
                row.key.to_ascii_lowercase().as_str(),
                "servicebinary"
                    | "servicetype"
                    | "starttype"
                    | "errorcontrol"
                    | "dependencies"
                    | "displayname"
                    | "description"
                    | "loadordergroup"
            ) {
                return Err(ERROR_NOT_SUPPORTED);
            }
        }
        let mut dependencies = Vec::new();
        if let Some(list) = get("Dependencies") {
            for item in list.fields.iter().filter(|s| !s.is_empty()) {
                dependencies.extend(to_wide_z(item));
            }
        }
        if !dependencies.is_empty() {
            dependencies.push(0)
        }
        Ok(Self {
            name,
            kind,
            start,
            error,
            binary: binary.to_owned(),
            dependencies,
            display: value("DisplayName").map(str::to_owned),
            description: value("Description").map(str::to_owned),
            group: value("LoadOrderGroup").map(str::to_owned),
        })
    }

    unsafe fn add(&self, scm: HANDLE) -> Api<ScHandle> {
        let display = self.display.as_deref().map(to_wide_z);
        let group = self.group.as_deref().map(to_wide_z);
        let dependencies = if self.dependencies.is_empty() {
            null()
        } else {
            self.dependencies.as_ptr()
        };
        let handle = ScHandle::new(CreateServiceW(
            scm,
            to_wide_z(&self.name).as_ptr(),
            display.as_ref().map_or(null(), |s| s.as_ptr()),
            0x0001_0003,
            self.kind,
            self.start,
            self.error,
            to_wide_z(&self.binary).as_ptr(),
            group.as_ref().map_or(null(), |s| s.as_ptr()),
            null_mut(),
            dependencies,
            null(),
            null(),
        ))?;
        if let Some(description) = &self.description {
            let text = to_wide_z(description);
            let at = text.as_ptr();
            if ChangeServiceConfig2W(handle.0, 1, std::ptr::addr_of!(at).cast()) == FALSE {
                let e = last_error();
                DeleteService(handle.0);
                return Err(e);
            }
        }
        Ok(handle)
    }
}

#[derive(Default)]
pub(super) struct Plan {
    add: Vec<Spec>,
    delete: Vec<String>,
}
impl Plan {
    pub(super) fn parse(inf: HANDLE, section: &str, flags: u32, device: bool) -> Api<Self> {
        if flags & !0x7fff != 0 {
            return Err(ERROR_INVALID_FLAGS);
        }
        if flags & !SUPPORTED != 0 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let records = rows(inf, section)?;
        if records.is_empty() {
            return Err(SECTION_NOT_FOUND);
        }
        let mut plan = Plan::default();
        let mut seen = std::collections::HashSet::new();
        for line in records {
            let add = line.key.eq_ignore_ascii_case("AddService");
            if !add && !line.key.eq_ignore_ascii_case("DelService") {
                if matches!(line.key.to_ascii_lowercase().as_str(), "include" | "needs") {
                    return Err(ERROR_NOT_SUPPORTED);
                }
                continue;
            }
            let options = flags | line.number(1).map_err(|_| BAD_SECTION)?;
            if options & !SUPPORTED != 0 || line.fields.len() > if add { 3 } else { 2 } {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let name = line.get(0);
            if options & ASSOC_SERVICE != 0 {
                if device {
                    return Err(ERROR_NOT_SUPPORTED);
                }
                // A NULL service association introduces no SCM object.
                if add && name.is_empty() && line.get(2).is_empty() {
                    continue;
                }
            }
            if name.is_empty()
                || name.contains(['\\', '/'])
                || name.encode_utf16().count() > 256
                || !seen.insert(name.to_ascii_lowercase())
            {
                return Err(BAD_SECTION);
            }
            if add {
                plan.add
                    .push(Spec::parse(inf, name.to_owned(), line.get(2))?);
            } else {
                plan.delete.push(name.to_owned());
            }
        }
        Ok(plan)
    }

    pub(super) fn apply(self) -> Api<()> {
        if self.add.is_empty() && self.delete.is_empty() {
            return Ok(());
        }
        unsafe {
            let scm = ScHandle::new(OpenSCManagerW(null(), null(), 3))?;
            let mut retiring = Vec::new();
            for name in self.delete {
                match ScHandle::new(OpenServiceW(scm.0, to_wide_z(&name).as_ptr(), 0x10000)) {
                    Ok(service) => retiring.push(service),
                    Err(SERVICE_DOES_NOT_EXIST) => {}
                    Err(e) => return Err(e),
                }
            }
            let mut created: Vec<ScHandle> = Vec::new();
            for spec in self.add {
                match spec.add(scm.0) {
                    Ok(service) => created.push(service),
                    Err(e) => {
                        // Roll back only objects created by this invocation.
                        for service in created {
                            DeleteService(service.0);
                        }
                        return Err(e);
                    }
                }
            }
            for service in retiring {
                if DeleteService(service.0) == FALSE {
                    return Err(last_error());
                }
            }
        }
        Ok(())
    }
}

unsafe fn services<T: Unit>(
    inf: HANDLE,
    section: *const T,
    flags: u32,
    set: HANDLE,
    data: *const u8,
    reserved1: LPVOID,
    reserved2: LPVOID,
) -> Api<()> {
    if !reserved1.is_null() || !reserved2.is_null() || set.is_null() != data.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !data.is_null() {
        match devices::entry(set, data, false)? {
            DevEntry::Guest(node, _) if node.present() => {}
            _ => return Err(ERROR_ACCESS_DENIED),
        }
    }
    Plan::parse(inf, &name(section)?, flags, !data.is_null())?.apply()
}

macro_rules! service_api {
    ($base:ident,$extended:ident,$text:ty) => {
        pub unsafe extern "win64" fn $base(inf: HANDLE, section: $text, flags: u32) -> BOOL {
            result(services(inf, section, flags, NULL, null(), NULL, NULL))
        }
        pub unsafe extern "win64" fn $extended(
            inf: HANDLE,
            section: $text,
            flags: u32,
            set: HANDLE,
            data: *const u8,
            reserved1: LPVOID,
            reserved2: LPVOID,
        ) -> BOOL {
            result(services(
                inf, section, flags, set, data, reserved1, reserved2,
            ))
        }
    };
}
service_api!(
    SetupInstallServicesFromInfSectionA,
    SetupInstallServicesFromInfSectionExA,
    LPCSTR
);
service_api!(
    SetupInstallServicesFromInfSectionW,
    SetupInstallServicesFromInfSectionExW,
    LPCWSTR
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::setupapi::file_sections::tests::TestMount;

    #[test]
    fn validate_whole_service_section_then_create_and_remove_guest_record() {
        let mut mount = TestMount::new();
        let data = r#"[Version]
Signature="$Windows NT$"
[Bad]
AddService=SetupTestGuest,,Details
AddService=SetupTestMissing,,Absent
[Empty]
[Good]
AddService=SetupTestGuest,,Details
[Details]
ServiceType=16
StartType=4
ErrorControl=1
ServiceBinary=%11%\setup-test-guest.exe
DisplayName=Setup Test
Description=Setup Test Description
[Remove]
DelService=SetupTestGuest
"#;
        let file = mount.write("service.inf", data.as_bytes());
        let inf = OpenInf::open(&file).unwrap();
        unsafe {
            let scm = ScHandle::new(OpenSCManagerW(null(), null(), 1)).unwrap();
            let open =
                || ScHandle::new(OpenServiceW(scm.0, to_wide_z("SetupTestGuest").as_ptr(), 1));
            for (section, error) in [
                ("Absent", SECTION_NOT_FOUND),
                ("Empty", SECTION_NOT_FOUND),
                ("Bad", BAD_SECTION),
            ] {
                assert_eq!(
                    SetupInstallServicesFromInfSectionW(inf.0, to_wide_z(section).as_ptr(), 0),
                    FALSE
                );
                assert_eq!(last_error(), error);
                assert!(matches!(open(), Err(SERVICE_DOES_NOT_EXIST)));
            }
            assert_eq!(
                SetupInstallServicesFromInfSectionA(inf.0, b"Good\0".as_ptr(), 0),
                TRUE
            );
            assert!(open().is_ok());
            assert_eq!(
                SetupInstallServicesFromInfSectionExW(
                    inf.0,
                    to_wide_z("Remove").as_ptr(),
                    0,
                    NULL,
                    null(),
                    NULL,
                    1usize as LPVOID
                ),
                FALSE
            );
            assert!(open().is_ok());
            assert_eq!(
                SetupInstallServicesFromInfSectionExW(
                    inf.0,
                    to_wide_z("Remove").as_ptr(),
                    0,
                    NULL,
                    null(),
                    NULL,
                    NULL
                ),
                TRUE
            );
            assert!(matches!(open(), Err(SERVICE_DOES_NOT_EXIST)));
        }
    }
}
