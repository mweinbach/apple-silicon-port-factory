// SPDX-License-Identifier: LGPL-2.1-or-later
// Late binding, interface IDs and dispatch IDs adapted from Wine 12.0-rc2
// dlls/msi/{automation.c,msiserver.idl,msiserver_dispids.h}, copyright
// 2007 Misha Koshelev and Mike McCormack. Additional numeric metadata:
// https://www.winehq.org/pipermail/wine-patches/2007-February/036360.html
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! WindowsInstaller.Installer late binding over the native MSI handles.
//! The objects own handles, while the Session also retains its Installer.
//! Returned BSTRs and IDispatch instances transfer ownership to the caller.

mod dispatch;
mod lists;
mod operations;
mod registry;

use super::*;
use crate::misc::oleaut32;
use std::ptr::{null, null_mut};

const DISP_E_UNKNOWNINTERFACE: HRESULT = 0x8002_0001u32 as i32;
const DISP_E_PARAMNOTFOUND: HRESULT = 0x8002_0004u32 as i32;
const DISP_E_TYPEMISMATCH: HRESULT = 0x8002_0005u32 as i32;
const DISP_E_EXCEPTION: HRESULT = 0x8002_0009u32 as i32;
const DISP_E_BADINDEX: HRESULT = 0x8002_000bu32 as i32;
const DISP_E_BADPARAMCOUNT: HRESULT = 0x8002_000eu32 as i32;
const DISP_E_PARAMNOTOPTIONAL: HRESULT = 0x8002_000fu32 as i32;
const DISPID_PROPERTYPUT: i32 = -3;

const METHOD: u16 = 1;
const GET: u16 = 2;
const PUT: u16 = 4;
const PROPERTY: u16 = GET | PUT;
const VT_EMPTY: u16 = 0;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_BYREF: u16 = 0x4000;

type Call<T> = Result<T, HRESULT>;
static ACTIVE_SESSION: AtomicU32 = AtomicU32::new(0);
type Interface = *mut ComObj<Object>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Installer,
    Session,
    Database,
    View,
    Record,
    Summary,
    StringList,
}

struct Member {
    id: i32,
    name: &'static str,
    flags: u16,
    params: &'static [&'static str],
    required: usize,
}

const fn member(
    id: i32,
    name: &'static str,
    flags: u16,
    params: &'static [&'static str],
) -> Member {
    Member {
        id,
        name,
        flags,
        params,
        required: params.len(),
    }
}
impl Member {
    const fn optional_last(mut self) -> Self {
        self.required -= 1;
        self
    }
}

impl Kind {
    fn iid(self) -> Guid {
        match self {
            Self::Installer => CLSID_MsiInstaller,
            Self::Session => guid("000c109e-0000-0000-c000-000000000046"),
            Self::Database => guid("000c109d-0000-0000-c000-000000000046"),
            Self::View => guid("000c109c-0000-0000-c000-000000000046"),
            Self::Record => guid("000c1093-0000-0000-c000-000000000046"),
            Self::StringList => guid("000c1095-0000-0000-c000-000000000046"),
            Self::Summary => guid("000c109b-0000-0000-c000-000000000046"),
        }
    }

    fn members(self) -> &'static [Member] {
        const INSTALLER: &[Member] = &[
            member(1, "CreateRecord", METHOD, &["Count"]),
            member(2, "OpenPackage", METHOD, &["PackagePath", "Options"]).optional_last(),
            member(3, "OpenProduct", METHOD, &["ProductCode"]),
            member(4, "OpenDatabase", METHOD, &["DatabasePath", "OpenMode"]),
            member(
                5,
                "SummaryInformation",
                GET | METHOD,
                &["PackagePath", "UpdateCount"],
            )
            .optional_last(),
            member(6, "UILevel", PROPERTY, &[]),
            member(7, "EnableLog", METHOD, &["LogMode", "LogFile"]),
            member(9, "Version", GET, &[]),
            member(10, "LastErrorRecord", METHOD, &[]),
            member(11, "RegistryValue", METHOD, &["Root", "Key", "Value"]).optional_last(),
            member(12, "Environment", PROPERTY, &["Variable"]),
            member(13, "FileAttributes", METHOD | GET, &["FilePath"]),
            member(15, "FileSize", METHOD, &["FilePath"]),
            member(16, "FileVersion", METHOD, &["FilePath", "Language"]).optional_last(),
            member(17, "ProductState", GET, &["Product"]),
            member(18, "ProductInfo", GET, &["Product", "Attribute"]),
            member(23, "FeatureParent", GET, &["Product", "Feature"]),
            member(24, "FeatureState", GET, &["Product", "Feature"]),
            member(
                25,
                "UseFeature",
                METHOD,
                &["Product", "Feature", "InstallMode"],
            ),
            member(26, "FeatureUsageCount", GET, &["Product", "Feature"]),
            member(27, "FeatureUsageDate", GET, &["Product", "Feature"]),
            member(31, "ComponentPath", GET, &["Product", "Component"]),
            member(33, "QualifierDescription", GET, &["Category", "Qualifier"]),
            member(34, "ComponentQualifiers", GET, &["Category"]),
            member(35, "Products", GET, &[]),
            member(36, "Features", GET, &["Product"]),
            member(37, "Components", GET, &[]),
            member(38, "ComponentClients", GET, &["Component"]),
            member(39, "Patches", GET, &["Product"]),
            member(40, "RelatedProducts", GET, &["UpgradeCode"]),
            member(41, "PatchInfo", GET, &["Patch", "Attribute"]),
            member(46, "ShortcutTarget", GET, &["FilePath"]),
            member(47, "FileHash", METHOD, &["FilePath", "Options"]),
        ];
        const LIST: &[Member] = &[
            member(-4, "_NewEnum", GET | METHOD, &[]),
            member(0, "Item", GET, &["Index"]),
            member(1, "Count", GET, &[]),
        ];
        const RECORD: &[Member] = &[
            member(0, "FieldCount", GET, &[]),
            member(1, "StringData", PROPERTY, &["Field"]),
            member(2, "IntegerData", PROPERTY, &["Field"]),
            member(3, "SetStream", METHOD, &["Field", "FilePath"]),
            member(4, "ReadStream", METHOD, &["Field", "Length", "Format"]),
            member(5, "DataSize", GET, &["Field"]),
            member(6, "IsNull", GET, &["Field"]),
            member(7, "ClearData", METHOD, &[]),
            member(8, "FormatText", METHOD, &[]),
        ];
        const DATABASE: &[Member] = &[
            member(1, "DatabaseState", GET, &[]),
            member(2, "SummaryInformation", GET, &["UpdateCount"]).optional_last(),
            member(3, "OpenView", METHOD, &["Sql"]),
            member(4, "Commit", METHOD, &[]),
            member(5, "PrimaryKeys", GET, &["Table"]),
            member(6, "Import", METHOD, &["Folder", "File"]),
            member(7, "Export", METHOD, &["Table", "Folder", "File"]),
            member(8, "Merge", METHOD, &["OtherDatabase", "ErrorTable"]),
            member(
                9,
                "GenerateTransform",
                METHOD,
                &["ReferenceDatabase", "TransformFile"],
            ),
            member(
                10,
                "ApplyTransform",
                METHOD,
                &["TransformFile", "ErrorConditions"],
            )
            .optional_last(),
            member(12, "TablePersistent", GET, &["Table"]),
            member(
                13,
                "CreateTransformSummaryInfo",
                METHOD,
                &[
                    "ReferenceDatabase",
                    "TransformFile",
                    "ErrorConditions",
                    "Validation",
                ],
            ),
        ];
        const VIEW: &[Member] = &[
            member(1, "Execute", METHOD, &["Params"]).optional_last(),
            member(2, "Fetch", METHOD, &[]),
            member(3, "Modify", METHOD, &["Mode", "Record"]),
            member(4, "Close", METHOD, &[]),
            member(5, "ColumnInfo", GET, &["Info"]),
            member(6, "GetError", METHOD, &[]),
        ];
        const SESSION: &[Member] = &[
            member(1, "Installer", GET, &[]),
            member(2, "Property", PROPERTY, &["Name"]),
            member(3, "Language", GET, &[]),
            member(4, "Mode", PROPERTY, &["Flag"]),
            member(5, "Database", GET, &[]),
            member(6, "SourcePath", GET, &["Folder"]),
            member(7, "TargetPath", PROPERTY, &["Folder"]),
            member(8, "DoAction", METHOD, &["Action"]),
            member(9, "Sequence", METHOD, &["Table", "Mode"]).optional_last(),
            member(10, "EvaluateCondition", METHOD, &["Expression"]),
            member(11, "FormatRecord", METHOD, &["Record"]),
            member(13, "FeatureCurrentState", GET, &["Feature"]),
            member(14, "FeatureRequestState", PROPERTY, &["Feature"]),
            member(15, "FeatureValidStates", GET, &["Feature"]),
            member(16, "FeatureCost", GET, &["Feature", "CostTree", "State"]),
            member(17, "ComponentCurrentState", GET, &["Component"]),
            member(18, "ComponentRequestState", PROPERTY, &["Component"]),
            member(19, "SetInstallLevel", METHOD, &["Level"]),
            member(20, "VerifyDiskSpace", GET, &[]),
            member(21, "ProductProperty", GET, &["Property"]),
        ];
        const SUMMARY: &[Member] = &[
            member(1, "Property", PROPERTY, &["Pid"]),
            member(2, "PropertyCount", GET, &[]),
            member(3, "Persist", METHOD, &[]),
        ];
        match self {
            Self::Installer => INSTALLER,
            Self::StringList => LIST,
            Self::Record => RECORD,
            Self::Database => DATABASE,
            Self::View => VIEW,
            Self::Session => SESSION,
            Self::Summary => SUMMARY,
        }
    }
}

pub(super) struct Object {
    kind: Kind,
    handle: MSIHANDLE,
    installer: Interface,
    address: usize,
    entries: Vec<String>,
}

// Foreign VT_DISPATCH values are not pointers to our ComObj. Resolve a
// borrowed parameter by exact object identity without dereferencing it.
// Do not hold this mutex across an MSI operation, AddRef or Release.
fn objects() -> &'static Mutex<HashMap<usize, (Kind, MSIHANDLE)>> {
    static OBJECTS: OnceLock<Mutex<HashMap<usize, (Kind, MSIHANDLE)>>> = OnceLock::new();
    OBJECTS.get_or_init(Default::default)
}

pub(super) fn busy() -> bool {
    !objects()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
}

unsafe fn allocate(kind: Kind, handle: MSIHANDLE, installer: Interface) -> Interface {
    allocate_with_entries(kind, handle, installer, Vec::new())
}

unsafe fn allocate_with_entries(
    kind: Kind,
    handle: MSIHANDLE,
    installer: Interface,
    entries: Vec<String>,
) -> Interface {
    if !installer.is_null() {
        ComObj::add_ref(installer);
    }
    let object = ComObj::new(
        vtable(),
        Object {
            kind,
            handle,
            installer,
            address: 0,
            entries,
        },
    );
    (*object).inner.address = object as usize;
    objects()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(object as usize, (kind, handle));
    object
}

pub(super) unsafe fn new_installer() -> Interface {
    allocate(Kind::Installer, 0, null_mut())
}

impl Drop for Object {
    fn drop(&mut self) {
        objects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.address);
        unsafe {
            if self.kind == Kind::Session {
                ACTIVE_SESSION.store(0, Ordering::Release);
            }
            if self.handle != 0 {
                MsiCloseHandle(self.handle);
            }
            if !self.installer.is_null() {
                ComObj::release(self.installer);
            }
        }
    }
}

pub(super) unsafe extern "win64" fn query_interface(
    this: Interface,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(out);
        return E_INVALIDARG;
    }
    qi_helper(
        this,
        riid,
        out,
        &[IID_IDispatch, ComObj::inner(this).kind.iid()],
    )
}

unsafe extern "win64" fn type_info_count(_: Interface, count: *mut u32) -> HRESULT {
    if count.is_null() {
        return E_POINTER;
    }
    count.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn type_info(
    _: Interface,
    _index: u32,
    _lcid: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    DISP_E_BADINDEX
}

fn vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query_interface as *const () as usize,
            com_add_ref::<Object> as *const () as usize,
            com_release::<Object> as *const () as usize,
            type_info_count as *const () as usize,
            type_info as *const () as usize,
            dispatch::names as *const () as usize,
            dispatch::invoke as *const () as usize,
        ]
    })
}

enum Output {
    Void,
    Number(i32),
    Bool(bool),
    Date(f64),
    Text(Vec<u16>),
    Object(Interface),
    Enumerator(lists::Cursor),
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use self::tests::list_snapshot;
