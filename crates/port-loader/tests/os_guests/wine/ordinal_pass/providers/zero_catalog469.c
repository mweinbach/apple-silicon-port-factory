// Dynamic Win64 guest test for verified guest-local combase.dll catalog export
// replacing a Wine 12 stub in db/wine12_exports.tsv:
//   - GetCatalogHelper (Win10 #280 0xc9c20; Win11 22621 #368 0x6c1d0; Win11 26100 #369 0x14bec0)
//
// Exercises genuine COM & WinRT catalog consumers backed by live registry
// registrations (HKCR\CLSID, ProgID, TreatAs, AppID, Interface\ProxyStubClsid32,
// TypeLib, HKLM/HKCU WindowsRuntime\ActivatableClassId) and built-in WinRT
// runtime class registrations (cross-checked against RoGetActivatableClassRegistration):
//   - IComCatalog, IComCatalogSCM, IComCatalogInternal, IComCatalog2,
//     IComCatalog2Internal, IWinRTCatalogInternal, IComCatalogSettings,
//     IComCatalogTreatAsClass, ITypeLibCatalogInternal
//   - IComClassInfo, IClassClassicInfo, IClassClassicInfo2, IRegistration,
//     IComProcessInfo, IWinRTRuntimeClassInfo
//   - Argument/unaligned/read-only validation, singleton over-release safety,
//     and ProcessView HeapFree hardening.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define G_S_OK                     ((HRESULT)0x00000000L)
#define G_E_NOTIMPL                ((HRESULT)0x80004001L)
#define G_E_NOINTERFACE            ((HRESULT)0x80004002L)
#define G_E_POINTER                ((HRESULT)0x80004003L)
#define G_E_FAIL                   ((HRESULT)0x80004005L)
#define G_E_INVALIDARG             ((HRESULT)0x80070057L)
#define G_REGDB_E_INVALIDVALUE     ((HRESULT)0x80040153L)
#define G_REGDB_E_CLASSNOTREG      ((HRESULT)0x80040154L)
#define G_REGDB_E_IIDNOTREG        ((HRESULT)0x80040155L)
#define G_TYPE_E_LIBNOTREGISTERED  ((HRESULT)0x8002801DL)

#define G_HKEY_CLASSES_ROOT        ((HKEY)(ULONG_PTR)0x80000000ULL)
#define G_HKEY_CURRENT_USER        ((HKEY)(ULONG_PTR)0x80000001ULL)
#define G_HKEY_LOCAL_MACHINE       ((HKEY)(ULONG_PTR)0x80000002ULL)
#define G_KEY_WRITE                0x00020006u
#define G_REG_SZ                   1u
#define G_REG_EXPAND_SZ            2u
#define G_REG_DWORD                4u

#define G_CLSCTX_INPROC_SERVER     0x1u
#define G_CLSCTX_LOCAL_SERVER      0x4u
#define G_CLSCTX_REMOTE_SERVER     0x10u
#define G_CLSCTX_ALL               0x17u

#define G_THREADING_APARTMENT      0u
#define G_THREADING_FREE           1u
#define G_THREADING_BOTH           3u

#define G_WINRT_INPROC             0u
#define G_WINRT_OUTOFPROC          1u
#define G_WINRT_THREADING_BOTH     0u
#define G_WINRT_THREADING_STA      1u
#define G_WINRT_THREADING_MTA      2u
#define G_WINRT_SCOPE_MACHINE      0u
#define G_WINRT_SCOPE_USER         1u

typedef void *G_HSTRING;

typedef HRESULT (WINAPI *fn_GetCatalogHelper)(const GUID *, void **);
typedef HRESULT (WINAPI *fn_CoGetTreatAsClass)(const GUID *, GUID *);
typedef HRESULT (WINAPI *fn_RoGetActivatableClassRegistration)(G_HSTRING, void **);
typedef HRESULT (WINAPI *fn_WindowsCreateString)(LPCWSTR, UINT32, G_HSTRING *);
typedef PCWSTR  (WINAPI *fn_WindowsGetStringRawBuffer)(G_HSTRING, UINT32 *);
typedef HRESULT (WINAPI *fn_WindowsDeleteString)(G_HSTRING);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, DWORD, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *fn_AddRef)(void *);
typedef ULONG   (WINAPI *fn_Release)(void *);

typedef struct IUnknownVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
} IUnknownVtbl;

typedef struct IComCatalogVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetClassInfoW)(void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetApplicationInfo)(void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetProcessInfo)(void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetServerGroupInfo)(void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetRetQueueInfo)(void *, LPCWSTR, const GUID *, void **);
    HRESULT (WINAPI *GetApplicationInfoForExe)(void *, LPCWSTR, const GUID *, void **);
    HRESULT (WINAPI *GetTypeLibrary)(void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetInterfaceInfo)(void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *FlushCache)(void *);
    HRESULT (WINAPI *GetClassInfoFromProgId)(void *, LPCWSTR, const GUID *, void **);
} IComCatalogVtbl;

typedef struct IComCatalogSCMVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetClassInfoW)(void *, DWORD, void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetApplicationInfo)(void *, void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetProcessInfo)(void *, DWORD, void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetServerGroupInfo)(void *, void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetRetQueueInfo)(void *, void *, LPCWSTR, const GUID *, void **);
    HRESULT (WINAPI *GetApplicationInfoForExe)(void *, void *, LPCWSTR, const GUID *, void **);
    HRESULT (WINAPI *GetTypeLibrary)(void *, void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetInterfaceInfo)(void *, void *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *FlushCache)(void *);
    HRESULT (WINAPI *GetClassInfoFromProgId)(void *, void *, LPCWSTR, const GUID *, void **);
    HRESULT (WINAPI *FlushIdleEntries)(void *);
} IComCatalogSCMVtbl;

typedef struct IComCatalogInternalVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetClassInfoW)(void *, DWORD, void *, const GUID *, const GUID *, void **, void *);
    HRESULT (WINAPI *GetApplicationInfo)(void *, void *, const GUID *, const GUID *, void **, void *);
    HRESULT (WINAPI *GetProcessInfo)(void *, void *, const GUID *, const GUID *, void **, void *);
    HRESULT (WINAPI *GetServerGroupInfo)(void *, void *, const GUID *, const GUID *, void **, void *);
    HRESULT (WINAPI *GetRetQueueInfo)(void *, void *, LPCWSTR, const GUID *, void **, void *);
    HRESULT (WINAPI *GetApplicationInfoForExe)(void *, void *, LPCWSTR, const GUID *, void **, void *);
    HRESULT (WINAPI *GetTypeLibrary)(void *, void *, const GUID *, const GUID *, void **, void *);
    HRESULT (WINAPI *GetInterfaceInfo)(void *, void *, const GUID *, const GUID *, void **, void *);
    HRESULT (WINAPI *FlushCache)(void *);
    HRESULT (WINAPI *GetClassInfoFromProgId)(void *, void *, LPCWSTR, const GUID *, void **, void *);
    HRESULT (WINAPI *GetProxyStubCLSIDForInterface)(void *, const GUID *, GUID *);
} IComCatalogInternalVtbl;

typedef struct IComCatalog2Vtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetClassInfoByPartition)(void *, const GUID *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetClassInfoByApplication)(void *, const GUID *, const GUID *, const GUID *, const GUID *, void **);
    HRESULT (WINAPI *GetNativeRegistryCatalog)(void *, const GUID *, void **);
    HRESULT (WINAPI *GetNonNativeRegistryCatalog)(void *, const GUID *, void **);
} IComCatalog2Vtbl;

typedef struct IWinRTCatalogInternalVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetRuntimeClassInfo)(void *, DWORD, void *, LPCWSTR, LPCWSTR, BOOL, const GUID *, void **, void *);
    HRESULT (WINAPI *GetServerInfo)(void *, DWORD, void *, LPCWSTR, LPCWSTR, const GUID *, void **, void *);
    HRESULT (WINAPI *GetProxyStubCLSIDForInterface)(void *, DWORD, const GUID *, LPCWSTR, GUID *);
} IWinRTCatalogInternalVtbl;

typedef struct IComCatalogSettingsVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *RefreshComPlusEnabled)(void *);
    HKEY    (WINAPI *GetHKCR)(void *);
} IComCatalogSettingsVtbl;

typedef struct IComCatalogTreatAsClassVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetTreatAsClass)(void *, const GUID *, GUID *);
} IComCatalogTreatAsClassVtbl;

typedef struct ITypeLibCatalogInternalVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetTypeLibPath)(void *, const GUID *, DWORD, DWORD, uint8_t, DWORD, G_HSTRING *, DWORD *, DWORD *);
    HRESULT (WINAPI *GetHelpDirectory)(void *, const GUID *, DWORD, DWORD, DWORD, G_HSTRING *);
    HRESULT (WINAPI *GetTypeLibRegistrationIterator)(void *, void **);
    uint8_t (WINAPI *IsTypeLibRegistered)(void *, const GUID *, G_HSTRING, DWORD);
} ITypeLibCatalogInternalVtbl;

typedef struct IComClassInfoVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetConfiguredClsid)(void *, const GUID **);
    HRESULT (WINAPI *GetProgId)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetClassNameW)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetApplication)(void *, const GUID *, void **);
    HRESULT (WINAPI *GetClassContext)(void *, DWORD, DWORD *);
    HRESULT (WINAPI *GetCustomActivatorCount)(void *, DWORD, DWORD *);
    HRESULT (WINAPI *GetCustomActivatorClsids)(void *, DWORD, void **);
    HRESULT (WINAPI *GetCustomActivators)(void *, DWORD, void **);
    HRESULT (WINAPI *GetTypeInfo)(void *, const GUID *, void **);
    HRESULT (WINAPI *IsComPlusConfiguredClass)(void *, BOOL *);
    HRESULT (WINAPI *MustRunInClientContext)(void *, BOOL *);
    HRESULT (WINAPI *GetVersionNumber)(void *, DWORD *, DWORD *);
    HRESULT (WINAPI *Lock)(void *);
    HRESULT (WINAPI *Unlock)(void *);
} IComClassInfoVtbl;

typedef struct IClassClassicInfoVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetThreadingModel)(void *, DWORD *);
    HRESULT (WINAPI *GetModulePath)(void *, DWORD, LPCWSTR *);
    HRESULT (WINAPI *GetImplementedClsid)(void *, const GUID **);
    HRESULT (WINAPI *GetProcess)(void *, const GUID *, void **);
    HRESULT (WINAPI *GetRemoteServerName)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetLocalServerType)(void *, DWORD *);
    HRESULT (WINAPI *GetSurrogateCommandLine)(void *, LPCWSTR *);
} IClassClassicInfoVtbl;

typedef struct IClassClassicInfo2Vtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetServerExecutable)(void *, LPCWSTR *);
} IClassClassicInfo2Vtbl;

typedef struct IRegistrationVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetSource)(void *, DWORD *);
    HRESULT (WINAPI *GetDeployingPackageName)(void *, G_HSTRING *);
    HRESULT (WINAPI *GetHasVerifiedMachineScope)(void *, BOOL *);
} IRegistrationVtbl;

typedef struct IComProcessInfoVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetProcessId)(void *, const GUID **);
    HRESULT (WINAPI *GetProcessName)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetProcessType)(void *, DWORD *);
    HRESULT (WINAPI *GetSurrogatePath)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetServiceName)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetServiceParameters)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetActivateAtStorage)(void *, BOOL *);
    HRESULT (WINAPI *GetRunAsType)(void *, DWORD *);
    HRESULT (WINAPI *GetRunAsUser)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetLaunchPermission)(void *, void **, DWORD *);
    HRESULT (WINAPI *GetAccessPermission)(void *, void **, DWORD *);
    HRESULT (WINAPI *GetAuthenticationLevel)(void *, DWORD *);
    HRESULT (WINAPI *GetImpersonationLevel)(void *, DWORD *);
    HRESULT (WINAPI *GetAuthenticationCapabilities)(void *, DWORD *);
    HRESULT (WINAPI *GetEndpoints)(void *, DWORD *, void **);
    HRESULT (WINAPI *GetRemoteServerName)(void *, LPCWSTR *);
    HRESULT (WINAPI *SendsProcessEvents)(void *, BOOL *);
} IComProcessInfoVtbl;

typedef struct IWinRTRuntimeClassInfoVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    HRESULT (WINAPI *GetActivatableClassId)(void *, G_HSTRING *);
    HRESULT (WINAPI *GetActivationType)(void *, DWORD *);
    HRESULT (WINAPI *GetDllPath)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetServerName)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetThreadingModel)(void *, DWORD *);
    HRESULT (WINAPI *GetTrustLevel)(void *, DWORD *);
    HRESULT (WINAPI *GetRegistrationScope)(void *, DWORD *);
    HRESULT (WINAPI *GetExecutionPackageName)(void *, G_HSTRING *);
    HRESULT (WINAPI *GetServerInfo)(void *, void **);
    HRESULT (WINAPI *GetActivateAsUser)(void *, DWORD *);
    HRESULT (WINAPI *GetActivateInSharedBroker)(void *, BOOL *);
    HRESULT (WINAPI *GetActivateInBrokerForMediumILContainer)(void *, BOOL *);
    HRESULT (WINAPI *GetAttributes)(void *, const GUID *, void **);
    HRESULT (WINAPI *GetPermissions)(void *, void **);
} IWinRTRuntimeClassInfoVtbl;

typedef struct IDllServerActivatableClassRegVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    void      *GetIids;
    void      *GetRuntimeClassName;
    void      *GetTrustLevel;
    HRESULT (WINAPI *get_DllPath)(void *, G_HSTRING *);
    HRESULT (WINAPI *get_ThreadingType)(void *, int32_t *);
} IDllServerActivatableClassRegVtbl;

static const GUID G_IID_IUnknown                  = {0x00000000,0x0000,0x0000,{0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46}};
static const GUID G_IID_IComCatalog               = {0x000001e0,0x0000,0x0000,{0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46}};
static const GUID G_IID_IComCatalogSCM            = {0x000001fd,0x0000,0x0000,{0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46}};
static const GUID G_IID_IComCatalogInternal       = {0xa6304910,0x4115,0x11d2,{0x81,0x33,0x00,0x60,0x08,0x9f,0x5f,0xed}};
static const GUID G_IID_IComCatalog2              = {0x000001fa,0x0000,0x0000,{0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46}};
static const GUID G_IID_IComCatalog2Internal      = {0x3310dab4,0xedc0,0x4ce9,{0x8a,0x9c,0x8f,0xea,0x29,0x80,0xfd,0x89}};
static const GUID G_IID_IWinRTCatalogInternal     = {0x22de7513,0x3849,0x4767,{0x84,0x7d,0xc6,0x6a,0xeb,0xc8,0x80,0x40}};
static const GUID G_IID_IComCatalogSettings       = {0x000001ff,0x0000,0x0000,{0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46}};
static const GUID G_IID_IComCatalogTreatAsClass   = {0xe6a49338,0x463f,0x4c1d,{0xb5,0xdd,0x6e,0xf1,0x3a,0x6d,0xb3,0xf7}};
static const GUID G_IID_ITypeLibCatalogInternal   = {0xe085ad58,0xb839,0x4625,{0xb4,0x0b,0x4c,0xc5,0x46,0xe8,0x2d,0x75}};

static const GUID G_IID_IComClassInfo             = {0x000001e1,0x0000,0x0000,{0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46}};
static const GUID G_IID_IClassClassicInfo         = {0x000001e2,0x0000,0x0000,{0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46}};
static const GUID G_IID_IClassClassicInfo2        = {0x000001df,0x0000,0x0000,{0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46}};
static const GUID G_IID_IWinRTRuntimeClassInfo    = {0x3ca31250,0x4cd0,0x42ef,{0xa7,0x11,0x2f,0x56,0x86,0xe6,0x9e,0x07}};
static const GUID G_IID_IRegistration             = {0x430be197,0x0244,0x2f7b,{0x80,0xfd,0xc7,0xc4,0x73,0x98,0x3a,0xd0}};
static const GUID G_IID_IComProcessInfo           = {0x000001ed,0x0000,0x0000,{0xc0,0x00,0x00,0x00,0x00,0x00,0x00,0x46}};
static const GUID G_IID_IDllServerActClassReg     = {0xc8aa04f6,0x66c6,0x46a3,{0x8f,0xe6,0xf5,0x6b,0xe7,0xdd,0xc0,0x91}};

static const GUID G_GUID_NULL                     = {0x00000000,0x0000,0x0000,{0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00}};
static const GUID G_IID_BOGUS                     = {0xdead4690,0xbeef,0x4690,{0xaa,0xbb,0xcc,0xdd,0xee,0xff,0x00,0x11}};

static const GUID G_CLSID_TEST                    = {0x46910001,0x5678,0x4690,{0xb0,0x01,0x00,0x00,0x00,0x00,0x00,0x01}};
static const GUID G_CLSID_TREATAS                 = {0x46910002,0x5678,0x4690,{0xb0,0x01,0x00,0x00,0x00,0x00,0x00,0x02}};
static const GUID G_APPID_TEST                    = {0x46910003,0x5678,0x4690,{0xb0,0x01,0x00,0x00,0x00,0x00,0x00,0x03}};
static const GUID G_IID_TEST_IFACE                = {0x46910004,0x5678,0x4690,{0xb0,0x01,0x00,0x00,0x00,0x00,0x00,0x04}};
static const GUID G_CLSID_TEST_PS                 = {0x46910005,0x5678,0x4690,{0xb0,0x01,0x00,0x00,0x00,0x00,0x00,0x05}};
static const GUID G_LIBID_TEST                    = {0x46910006,0x5678,0x4690,{0xb0,0x01,0x00,0x00,0x00,0x00,0x00,0x06}};
static const GUID G_CLSID_WINRT_WIDGET            = {0x46910007,0x5678,0x4690,{0xb0,0x01,0x00,0x00,0x00,0x00,0x00,0x07}};
static const GUID G_CLSID_BAD_REG                 = {0x46910008,0x5678,0x4690,{0xb0,0x01,0x00,0x00,0x00,0x00,0x00,0x08}};

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

static int reg_set_sz(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR subkey,
    LPCWSTR name,
    LPCWSTR val
) {
    HKEY h = NULL;
    if (pCreate(root, subkey, 0, NULL, 0, G_KEY_WRITE, NULL, &h, NULL) != 0 || !h) {
        return 0;
    }
    DWORD cb = (DWORD)((wcslen(val) + 1) * sizeof(WCHAR));
    LONG rc = pSet(h, name, 0, G_REG_SZ, (const BYTE *)val, cb);
    pClose(h);
    return rc == 0;
}

static int reg_set_raw(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR subkey,
    LPCWSTR name,
    DWORD ty,
    const BYTE *data,
    DWORD cb
) {
    HKEY h = NULL;
    if (pCreate(root, subkey, 0, NULL, 0, G_KEY_WRITE, NULL, &h, NULL) != 0 || !h) {
        return 0;
    }
    LONG rc = pSet(h, name, 0, ty, data, cb);
    pClose(h);
    return rc == 0;
}

static int reg_set_dword(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR subkey,
    LPCWSTR name,
    DWORD val
) {
    return reg_set_raw(pCreate, pSet, pClose, root, subkey, name, G_REG_DWORD, (const BYTE *)&val, sizeof(DWORD));
}

int main(void) {
    HMODULE combase = LoadLibraryA("combase.dll");
    HMODULE advapi32 = LoadLibraryA("advapi32.dll");
    CHECK(combase != NULL);
    CHECK(advapi32 != NULL);

    GET(combase, fn_GetCatalogHelper, GetCatalogHelper);
    GET(combase, fn_CoGetTreatAsClass, CoGetTreatAsClass);
    GET(combase, fn_RoGetActivatableClassRegistration, RoGetActivatableClassRegistration);
    GET(combase, fn_WindowsCreateString, WindowsCreateString);
    GET(combase, fn_WindowsGetStringRawBuffer, WindowsGetStringRawBuffer);
    GET(combase, fn_WindowsDeleteString, WindowsDeleteString);

    GET(advapi32, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(advapi32, fn_RegSetValueExW, RegSetValueExW);
    GET(advapi32, fn_RegDeleteTreeW, RegDeleteTreeW);
    GET(advapi32, fn_RegCloseKey, RegCloseKey);

    // 1. Parameter & memory-safety validation (no CoInitializeEx required).
    CHECK(pGetCatalogHelper(&G_IID_IComCatalog, NULL) == G_E_POINTER);

    void *sentinel = (void *)(uintptr_t)0x1234;
    CHECK(pGetCatalogHelper(NULL, &sentinel) == G_E_POINTER);
    CHECK(sentinel == NULL);

    sentinel = (void *)(uintptr_t)0x1234;
    CHECK(pGetCatalogHelper(&G_IID_BOGUS, &sentinel) == G_E_NOINTERFACE);
    CHECK(sentinel == NULL);

    // Read-only output page must fail cleanly with E_POINTER.
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    CHECK(pGetCatalogHelper(&G_IID_IComCatalog, (void **)ro_page) == G_E_POINTER);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // Unaligned output pointer write.
    uint8_t raw_buf[16];
    memset(raw_buf, 0xCC, sizeof(raw_buf));
    void **unaligned_out = (void **)(void *)(raw_buf + 3);
    CHECK(pGetCatalogHelper(&G_IID_IComCatalog, unaligned_out) == G_S_OK);
    void *cat = NULL;
    memcpy(&cat, unaligned_out, sizeof(cat));
    CHECK(cat != NULL);
    CHECK(raw_buf[2] == 0xCC && raw_buf[11] == 0xCC);

    // 2. Multi-interface QueryInterface identity across all 9 CComCatalog interfaces.
    const IComCatalogVtbl *cat_vt = *(const IComCatalogVtbl *const *)cat;
    void *scm = NULL, *internal = NULL, *cat2 = NULL, *cat2_int = NULL;
    void *winrt_cat = NULL, *settings = NULL, *treat_cat = NULL, *tl_cat = NULL;

    CHECK(cat_vt->QueryInterface(cat, &G_IID_IComCatalogSCM, &scm) == G_S_OK && scm != NULL);
    CHECK(cat_vt->QueryInterface(cat, &G_IID_IComCatalogInternal, &internal) == G_S_OK && internal != NULL);
    CHECK(cat_vt->QueryInterface(cat, &G_IID_IComCatalog2, &cat2) == G_S_OK && cat2 != NULL);
    CHECK(cat_vt->QueryInterface(cat, &G_IID_IComCatalog2Internal, &cat2_int) == G_S_OK && cat2_int != NULL);
    CHECK(cat_vt->QueryInterface(cat, &G_IID_IWinRTCatalogInternal, &winrt_cat) == G_S_OK && winrt_cat != NULL);
    CHECK(cat_vt->QueryInterface(cat, &G_IID_IComCatalogSettings, &settings) == G_S_OK && settings != NULL);
    CHECK(cat_vt->QueryInterface(cat, &G_IID_IComCatalogTreatAsClass, &treat_cat) == G_S_OK && treat_cat != NULL);
    CHECK(cat_vt->QueryInterface(cat, &G_IID_ITypeLibCatalogInternal, &tl_cat) == G_S_OK && tl_cat != NULL);

    // Identity check: QI(IUnknown) from every secondary interface returns primary pointer.
    void *unk1 = NULL, *unk2 = NULL;
    CHECK((*(const IUnknownVtbl *const *)scm)->QueryInterface(scm, &G_IID_IUnknown, &unk1) == G_S_OK);
    CHECK((*(const IUnknownVtbl *const *)winrt_cat)->QueryInterface(winrt_cat, &G_IID_IUnknown, &unk2) == G_S_OK);
    CHECK(unk1 == cat && unk2 == cat);
    (*(const IUnknownVtbl *const *)unk1)->Release(unk1);
    (*(const IUnknownVtbl *const *)unk2)->Release(unk2);

    // Settings, cache flush, and GetNativeRegistryCatalog.
    const IComCatalogSettingsVtbl *set_vt = *(const IComCatalogSettingsVtbl *const *)settings;
    CHECK(set_vt->GetHKCR(settings) == G_HKEY_CLASSES_ROOT);
    CHECK(set_vt->RefreshComPlusEnabled(settings) == G_E_NOTIMPL);
    CHECK(cat_vt->FlushCache(cat) == G_E_NOTIMPL);
    const IComCatalogSCMVtbl *scm_vt = *(const IComCatalogSCMVtbl *const *)scm;
    CHECK(scm_vt->FlushIdleEntries(scm) == G_E_NOTIMPL);

    const IComCatalog2Vtbl *cat2_vt = *(const IComCatalog2Vtbl *const *)cat2;
    void *native_reg = NULL;
    CHECK(cat2_vt->GetNativeRegistryCatalog(cat2, &G_IID_IComCatalogInternal, &native_reg) == G_S_OK);
    CHECK(native_reg == internal);
    (*(const IUnknownVtbl *const *)native_reg)->Release(native_reg);

    // COM identity regression: GetNativeRegistryCatalog(IID_IUnknown) must return canonical cat.
    void *native_unk = NULL;
    CHECK(cat2_vt->GetNativeRegistryCatalog(cat2, &G_IID_IUnknown, &native_unk) == G_S_OK);
    CHECK(native_unk == cat);
    (*(const IUnknownVtbl *const *)native_unk)->Release(native_unk);

    // 3. Populate real classic COM registry entries and query via catalog interfaces.
    static const WCHAR K_CLSID[]       = L"CLSID\\{46910001-5678-4690-B001-000000000001}";
    static const WCHAR K_CLSID_PROG[]  = L"CLSID\\{46910001-5678-4690-B001-000000000001}\\ProgID";
    static const WCHAR K_CLSID_TREAT[] = L"CLSID\\{46910001-5678-4690-B001-000000000001}\\TreatAs";
    static const WCHAR K_CLSID_INP[]   = L"CLSID\\{46910001-5678-4690-B001-000000000001}\\InprocServer32";
    static const WCHAR K_CLSID_LOC[]   = L"CLSID\\{46910001-5678-4690-B001-000000000001}\\LocalServer32";
    static const WCHAR K_PROGID_ROOT[] = L"Catalog469.GuestTest.1";
    static const WCHAR K_PROGID_CLS[]  = L"Catalog469.GuestTest.1\\CLSID";
    static const WCHAR K_APPID[]       = L"AppID\\{46910003-5678-4690-B001-000000000003}";
    static const WCHAR K_IFACE_ROOT[]  = L"Interface\\{46910004-5678-4690-B001-000000000004}";
    static const WCHAR K_IFACE_PS[]    = L"Interface\\{46910004-5678-4690-B001-000000000004}\\ProxyStubClsid32";
    static const WCHAR K_TLIB_ROOT[]   = L"TypeLib\\{46910006-5678-4690-B001-000000000006}";
    static const WCHAR K_TLIB_WIN64[]  = L"TypeLib\\{46910006-5678-4690-B001-000000000006}\\1.3\\0\\win64";
    static const WCHAR K_TLIB_HELP[]   = L"TypeLib\\{46910006-5678-4690-B001-000000000006}\\1.3\\HELPDIR";

    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_CLSID, NULL, L"Catalog469 Guest Class"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_CLSID, L"AppID", L"{46910003-5678-4690-B001-000000000003}"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_CLSID_PROG, NULL, K_PROGID_ROOT));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_CLSID_TREAT, NULL, L"{46910002-5678-4690-B001-000000000002}"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_CLSID_INP, NULL, L"C:\\Windows\\System32\\cat469_guest.dll"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_CLSID_INP, L"ThreadingModel", L"Both"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_CLSID_LOC, NULL, L"C:\\Windows\\System32\\cat469_srv.exe"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_PROGID_CLS, NULL, L"{46910001-5678-4690-B001-000000000001}"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_APPID, NULL, L"Catalog469 Guest App"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_APPID, L"DllSurrogate", L"C:\\Windows\\System32\\dllhost.exe"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_APPID, L"RunAs", L"Interactive User"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_APPID, L"RemoteServerName", L"REMOTE-HOST"));
    CHECK(reg_set_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_APPID, L"AuthenticationLevel", 5u));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_IFACE_PS, NULL, L"{46910005-5678-4690-B001-000000000005}"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_TLIB_WIN64, NULL, L"C:\\Windows\\System32\\cat469.tlb"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_TLIB_HELP, NULL, L"C:\\Windows\\Help"));

    // Retail ole32.dll consumer path: IComCatalogSCM::GetClassInfoW -> IComClassInfo.
    void *ci = NULL;
    CHECK(scm_vt->GetClassInfoW(scm, G_CLSCTX_ALL, NULL, &G_CLSID_TEST, &G_IID_IComClassInfo, &ci) == G_S_OK);
    CHECK(ci != NULL);
    const IComClassInfoVtbl *ci_vt = *(const IComClassInfoVtbl *const *)ci;

    const GUID *cfg_clsid = NULL;
    CHECK(ci_vt->GetConfiguredClsid(ci, &cfg_clsid) == G_S_OK && cfg_clsid != NULL);
    CHECK(guid_eq(cfg_clsid, &G_CLSID_TEST));

    LPCWSTR cls_name = NULL, prog_id = NULL;
    CHECK(ci_vt->GetClassNameW(ci, &cls_name) == G_S_OK && wcscmp(cls_name, L"Catalog469 Guest Class") == 0);
    CHECK(ci_vt->GetProgId(ci, &prog_id) == G_S_OK && wcscmp(prog_id, K_PROGID_ROOT) == 0);

    DWORD avail_ctx = 0;
    CHECK(ci_vt->GetClassContext(ci, G_CLSCTX_ALL, &avail_ctx) == G_S_OK);
    CHECK(avail_ctx == (G_CLSCTX_INPROC_SERVER | G_CLSCTX_LOCAL_SERVER | G_CLSCTX_REMOTE_SERVER));

    DWORD act_cnt = 99;
    BOOL complus = TRUE, client_ctx = TRUE;
    CHECK(ci_vt->GetCustomActivatorCount(ci, 0, &act_cnt) == G_S_OK && act_cnt == 0);
    CHECK(ci_vt->IsComPlusConfiguredClass(ci, &complus) == G_S_OK && complus == FALSE);
    CHECK(ci_vt->MustRunInClientContext(ci, &client_ctx) == G_S_OK && client_ctx == FALSE);
    CHECK(ci_vt->Lock(ci) == G_E_NOTIMPL && ci_vt->Unlock(ci) == G_E_NOTIMPL);

    // IClassClassicInfo + IClassClassicInfo2 + IRegistration + IComProcessInfo.
    void *classic = NULL;
    CHECK(ci_vt->QueryInterface(ci, &G_IID_IClassClassicInfo, &classic) == G_S_OK && classic != NULL);
    const IClassClassicInfoVtbl *cl_vt = *(const IClassClassicInfoVtbl *const *)classic;

    DWORD tm = 99;
    CHECK(cl_vt->GetThreadingModel(classic, &tm) == G_S_OK && tm == G_THREADING_BOTH);

    LPCWSTR dll_path = NULL;
    CHECK(cl_vt->GetModulePath(classic, G_CLSCTX_INPROC_SERVER, &dll_path) == G_S_OK);
    CHECK(wcscmp(dll_path, L"C:\\Windows\\System32\\cat469_guest.dll") == 0);
    // Multi-bit CLSCTX must fail with E_FAIL (retail 0x55a46).
    CHECK(cl_vt->GetModulePath(classic, G_CLSCTX_INPROC_SERVER | G_CLSCTX_LOCAL_SERVER, &dll_path) == G_E_FAIL);

    const GUID *impl_clsid = NULL;
    CHECK(cl_vt->GetImplementedClsid(classic, &impl_clsid) == G_S_OK && guid_eq(impl_clsid, &G_CLSID_TREATAS));

    LPCWSTR remote_srv = NULL;
    CHECK(cl_vt->GetRemoteServerName(classic, &remote_srv) == G_S_OK && wcscmp(remote_srv, L"REMOTE-HOST") == 0);
    DWORD loc_type = 99;
    CHECK(cl_vt->GetLocalServerType(classic, &loc_type) == G_S_OK && loc_type == 0);

    // Hardening: guest HeapFree on ProcessView-backed COM shell or borrowed string must fail safely.
    CHECK(!HeapFree(GetProcessHeap(), 0, ci));
    CHECK(!HeapFree(GetProcessHeap(), 0, (void *)(uintptr_t)dll_path));
    CHECK(wcscmp(dll_path, L"C:\\Windows\\System32\\cat469_guest.dll") == 0);

    void *proc_info = NULL;
    CHECK(cl_vt->GetProcess(classic, &G_IID_IComProcessInfo, &proc_info) == G_S_OK && proc_info != NULL);
    const IComProcessInfoVtbl *pi_vt = *(const IComProcessInfoVtbl *const *)proc_info;
    const GUID *pid_guid = NULL;
    LPCWSTR pname = NULL, surr = NULL, run_user = NULL;
    DWORD ptype = 0, run_type = 99, auth_lvl = 0;
    CHECK(pi_vt->GetProcessId(proc_info, &pid_guid) == G_S_OK && guid_eq(pid_guid, &G_APPID_TEST));
    CHECK(pi_vt->GetProcessName(proc_info, &pname) == G_S_OK && wcscmp(pname, L"Catalog469 Guest App") == 0);
    CHECK(pi_vt->GetProcessType(proc_info, &ptype) == G_S_OK && ptype == 3u);
    CHECK(pi_vt->GetSurrogatePath(proc_info, &surr) == G_S_OK && wcscmp(surr, L"C:\\Windows\\System32\\dllhost.exe") == 0);
    CHECK(pi_vt->GetRunAsType(proc_info, &run_type) == G_S_OK && run_type == 1u);
    CHECK(pi_vt->GetRunAsUser(proc_info, &run_user) == G_S_OK && wcscmp(run_user, L"Interactive User") == 0);
    CHECK(pi_vt->GetAuthenticationLevel(proc_info, &auth_lvl) == G_S_OK && auth_lvl == 5u);
    CHECK(pi_vt->Release(proc_info) == 0);

    void *classic2 = NULL;
    CHECK(cl_vt->QueryInterface(classic, &G_IID_IClassClassicInfo2, &classic2) == G_S_OK);
    const IClassClassicInfo2Vtbl *cl2_vt = *(const IClassClassicInfo2Vtbl *const *)classic2;
    LPCWSTR srv_exe = NULL;
    CHECK(cl2_vt->GetServerExecutable(classic2, &srv_exe) == G_S_OK);
    CHECK(wcscmp(srv_exe, L"C:\\Windows\\System32\\cat469_srv.exe") == 0);

    void *reg_ifc = NULL;
    CHECK(cl2_vt->QueryInterface(classic2, &G_IID_IRegistration, &reg_ifc) == G_S_OK);
    const IRegistrationVtbl *reg_vt = *(const IRegistrationVtbl *const *)reg_ifc;
    DWORD reg_src = 0;
    BOOL verified_machine = FALSE;
    G_HSTRING deploy_pkg = (G_HSTRING)(uintptr_t)1;
    CHECK(reg_vt->GetSource(reg_ifc, &reg_src) == G_S_OK && reg_src == 2u);
    CHECK(reg_vt->GetDeployingPackageName(reg_ifc, &deploy_pkg) == G_S_OK && deploy_pkg == NULL);
    CHECK(reg_vt->GetHasVerifiedMachineScope(reg_ifc, &verified_machine) == G_S_OK && verified_machine == TRUE);

    CHECK(reg_vt->Release(reg_ifc) == 3);
    CHECK(cl2_vt->Release(classic2) == 2);
    CHECK(cl_vt->Release(classic) == 1);
    CHECK(ci_vt->Release(ci) == 0);

    // ProgID lookup via IComCatalog::GetClassInfoFromProgId.
    void *ci_prog = NULL;
    CHECK(cat_vt->GetClassInfoFromProgId(cat, K_PROGID_ROOT, &G_IID_IComClassInfo, &ci_prog) == G_S_OK);
    CHECK(ci_prog != NULL);
    const GUID *prog_clsid = NULL;
    CHECK((*(const IComClassInfoVtbl *const *)ci_prog)->GetConfiguredClsid(ci_prog, &prog_clsid) == G_S_OK);
    CHECK(guid_eq(prog_clsid, &G_CLSID_TEST));
    CHECK((*(const IComClassInfoVtbl *const *)ci_prog)->Release(ci_prog) == 0);

    void *missing_ci = (void *)(uintptr_t)1;
    CHECK(cat_vt->GetClassInfoW(cat, &G_IID_BOGUS, &G_IID_IComClassInfo, &missing_ci) == G_REGDB_E_CLASSNOTREG);
    CHECK(missing_ci == NULL);

    // 4. TreatAs agreement with CoGetTreatAsClass, ProxyStub, and TypeLib catalog.
    const IComCatalogTreatAsClassVtbl *ta_vt = *(const IComCatalogTreatAsClassVtbl *const *)treat_cat;
    GUID ta_out, co_ta_out;
    memset(&ta_out, 0, sizeof(ta_out));
    memset(&co_ta_out, 0, sizeof(co_ta_out));
    CHECK(ta_vt->GetTreatAsClass(treat_cat, &G_CLSID_TEST, &ta_out) == G_S_OK);
    CHECK(pCoGetTreatAsClass(&G_CLSID_TEST, &co_ta_out) == G_S_OK);
    CHECK(guid_eq(&ta_out, &G_CLSID_TREATAS) && guid_eq(&ta_out, &co_ta_out));
    CHECK(ta_vt->GetTreatAsClass(treat_cat, &G_CLSID_TREATAS, &ta_out) == G_REGDB_E_CLASSNOTREG);

    const IComCatalogInternalVtbl *int_vt = *(const IComCatalogInternalVtbl *const *)internal;
    GUID ps_out;
    memset(&ps_out, 0, sizeof(ps_out));
    CHECK(int_vt->GetProxyStubCLSIDForInterface(internal, &G_IID_TEST_IFACE, &ps_out) == G_S_OK);
    CHECK(guid_eq(&ps_out, &G_CLSID_TEST_PS));
    CHECK(int_vt->GetProxyStubCLSIDForInterface(internal, &G_IID_BOGUS, &ps_out) == G_REGDB_E_IIDNOTREG);

    const ITypeLibCatalogInternalVtbl *tl_vt = *(const ITypeLibCatalogInternalVtbl *const *)tl_cat;
    CHECK(tl_vt->IsTypeLibRegistered(tl_cat, &G_LIBID_TEST, NULL, 0) == 1);
    CHECK(tl_vt->IsTypeLibRegistered(tl_cat, &G_IID_BOGUS, NULL, 0) == 0);
    G_HSTRING h_tl_path = NULL, h_help = NULL;
    DWORD act_maj = 0, act_min = 0;
    CHECK(tl_vt->GetTypeLibPath(tl_cat, &G_LIBID_TEST, 1, 3, 1, 0, &h_tl_path, &act_maj, &act_min) == G_S_OK);
    CHECK(h_tl_path != NULL && act_maj == 1 && act_min == 3);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_tl_path, NULL), L"C:\\Windows\\System32\\cat469.tlb") == 0);
    CHECK(pWindowsDeleteString(h_tl_path) == G_S_OK);
    CHECK(tl_vt->GetHelpDirectory(tl_cat, &G_LIBID_TEST, 1, 3, 0, &h_help) == G_S_OK && h_help != NULL);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_help, NULL), L"C:\\Windows\\Help") == 0);
    CHECK(pWindowsDeleteString(h_help) == G_S_OK);
    CHECK(tl_vt->GetTypeLibPath(tl_cat, &G_IID_BOGUS, 1, 0, 1, 0, &h_tl_path, NULL, NULL) == G_TYPE_E_LIBNOTREGISTERED);

    // 5. Genuine WinRT runtime class registration consumer (HKLM + HKCU + builtin cross-check).
    static const WCHAR K_WINRT_LM[] = L"SOFTWARE\\Microsoft\\WindowsRuntime\\ActivatableClassId\\Catalog469.Guest.MachineWidget";
    static const WCHAR K_WINRT_CU[] = L"SOFTWARE\\Microsoft\\WindowsRuntime\\ActivatableClassId\\Catalog469.Guest.UserBroker";

    CHECK(reg_set_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_LOCAL_MACHINE, K_WINRT_LM, L"ActivationType", G_WINRT_INPROC));
    CHECK(reg_set_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_LOCAL_MACHINE, K_WINRT_LM, L"Threading", G_WINRT_THREADING_STA));
    CHECK(reg_set_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_LOCAL_MACHINE, K_WINRT_LM, L"TrustLevel", 1u));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_LOCAL_MACHINE, K_WINRT_LM, L"DllPath", L"C:\\Windows\\System32\\cat469_widget.dll"));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_LOCAL_MACHINE, K_WINRT_LM, L"CLSID", L"{46910007-5678-4690-B001-000000000007}"));

    CHECK(reg_set_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CURRENT_USER, K_WINRT_CU, L"ActivationType", G_WINRT_OUTOFPROC));
    CHECK(reg_set_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CURRENT_USER, K_WINRT_CU, L"Threading", G_WINRT_THREADING_MTA));
    CHECK(reg_set_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CURRENT_USER, K_WINRT_CU, L"TrustLevel", 2u));
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CURRENT_USER, K_WINRT_CU, L"Server", L"Catalog469UserHost"));

    const IWinRTCatalogInternalVtbl *wrt_vt = *(const IWinRTCatalogInternalVtbl *const *)winrt_cat;

    // Reserved flag rejection (retail 0xf8181: 0x0ce8 and bit 22).
    void *rt = (void *)(uintptr_t)1;
    CHECK(wrt_vt->GetRuntimeClassInfo(winrt_cat, 0x00400000u, NULL, L"Catalog469.Guest.MachineWidget", NULL, FALSE, &G_IID_IWinRTRuntimeClassInfo, &rt, NULL) == G_E_INVALIDARG);
    CHECK(rt == NULL);

    // HKLM in-proc STA WinRT class.
    CHECK(wrt_vt->GetRuntimeClassInfo(winrt_cat, 0, NULL, L"Catalog469.Guest.MachineWidget", NULL, FALSE, &G_IID_IWinRTRuntimeClassInfo, &rt, NULL) == G_S_OK);
    CHECK(rt != NULL);
    const IWinRTRuntimeClassInfoVtbl *rt_vt = *(const IWinRTRuntimeClassInfoVtbl *const *)rt;

    G_HSTRING h_cls = NULL;
    CHECK(rt_vt->GetActivatableClassId(rt, &h_cls) == G_S_OK && h_cls != NULL);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_cls, NULL), L"Catalog469.Guest.MachineWidget") == 0);
    CHECK(pWindowsDeleteString(h_cls) == G_S_OK);

    DWORD act_ty = 99, th_ty = 99, trust = 99, scope = 99;
    LPCWSTR rt_dll = NULL;
    CHECK(rt_vt->GetActivationType(rt, &act_ty) == G_S_OK && act_ty == G_WINRT_INPROC);
    CHECK(rt_vt->GetDllPath(rt, &rt_dll) == G_S_OK && wcscmp(rt_dll, L"C:\\Windows\\System32\\cat469_widget.dll") == 0);
    CHECK(rt_vt->GetThreadingModel(rt, &th_ty) == G_S_OK && th_ty == G_WINRT_THREADING_STA);
    CHECK(rt_vt->GetTrustLevel(rt, &trust) == G_S_OK && trust == 1u);
    CHECK(rt_vt->GetRegistrationScope(rt, &scope) == G_S_OK && scope == G_WINRT_SCOPE_MACHINE);

    // QI CRuntimeClassInfo to IClassClassicInfo -> STA(1) maps to COM Apartment(0).
    void *rt_classic = NULL;
    CHECK(rt_vt->QueryInterface(rt, &G_IID_IClassClassicInfo, &rt_classic) == G_S_OK);
    const IClassClassicInfoVtbl *rt_cl_vt = *(const IClassClassicInfoVtbl *const *)rt_classic;
    DWORD com_tm = 99;
    const GUID *rt_clsid = NULL;
    CHECK(rt_cl_vt->GetThreadingModel(rt_classic, &com_tm) == G_S_OK && com_tm == G_THREADING_APARTMENT);
    CHECK(rt_cl_vt->GetImplementedClsid(rt_classic, &rt_clsid) == G_S_OK && guid_eq(rt_clsid, &G_CLSID_WINRT_WIDGET));
    CHECK(rt_cl_vt->Release(rt_classic) == 1);
    CHECK(rt_vt->Release(rt) == 0);

    // HKCU out-of-proc MTA WinRT class.
    void *rt_cu = NULL;
    CHECK(wrt_vt->GetRuntimeClassInfo(winrt_cat, 0, NULL, L"Catalog469.Guest.UserBroker", NULL, FALSE, &G_IID_IWinRTRuntimeClassInfo, &rt_cu, NULL) == G_S_OK);
    const IWinRTRuntimeClassInfoVtbl *cu_vt = *(const IWinRTRuntimeClassInfoVtbl *const *)rt_cu;
    LPCWSTR srv_name = NULL;
    CHECK(cu_vt->GetActivationType(rt_cu, &act_ty) == G_S_OK && act_ty == G_WINRT_OUTOFPROC);
    CHECK(cu_vt->GetServerName(rt_cu, &srv_name) == G_S_OK && wcscmp(srv_name, L"Catalog469UserHost") == 0);
    CHECK(cu_vt->GetDllPath(rt_cu, &rt_dll) == G_E_FAIL);
    CHECK(cu_vt->GetThreadingModel(rt_cu, &th_ty) == G_S_OK && th_ty == G_WINRT_THREADING_MTA);
    CHECK(cu_vt->GetRegistrationScope(rt_cu, &scope) == G_S_OK && scope == G_WINRT_SCOPE_USER);

    void *cu_reg = NULL;
    CHECK(cu_vt->QueryInterface(rt_cu, &G_IID_IRegistration, &cu_reg) == G_S_OK);
    BOOL cu_machine = TRUE;
    CHECK((*(const IRegistrationVtbl *const *)cu_reg)->GetHasVerifiedMachineScope(cu_reg, &cu_machine) == G_S_OK && cu_machine == FALSE);
    CHECK((*(const IRegistrationVtbl *const *)cu_reg)->Release(cu_reg) == 1);

    void *cu_classic = NULL;
    CHECK(cu_vt->QueryInterface(rt_cu, &G_IID_IClassClassicInfo, &cu_classic) == G_S_OK);
    DWORD cu_com_tm = 99;
    CHECK((*(const IClassClassicInfoVtbl *const *)cu_classic)->GetThreadingModel(cu_classic, &cu_com_tm) == G_S_OK && cu_com_tm == G_THREADING_FREE);
    CHECK((*(const IClassClassicInfoVtbl *const *)cu_classic)->Release(cu_classic) == 1);
    CHECK(cu_vt->Release(rt_cu) == 0);

    // Cross-check built-in WinRT server catalog against RoGetActivatableClassRegistration.
    static const WCHAR BUILTIN_CLS[] = L"Windows.System.DispatcherQueue";
    G_HSTRING h_builtin = NULL;
    CHECK(pWindowsCreateString(BUILTIN_CLS, (UINT32)wcslen(BUILTIN_CLS), &h_builtin) == G_S_OK);
    void *ro_reg = NULL, *ro_dll = NULL;
    CHECK(pRoGetActivatableClassRegistration(h_builtin, &ro_reg) == G_S_OK && ro_reg != NULL);
    CHECK((*(const IUnknownVtbl *const *)ro_reg)->QueryInterface(ro_reg, &G_IID_IDllServerActClassReg, &ro_dll) == G_S_OK);
    G_HSTRING h_ro_dll = NULL;
    CHECK((*(const IDllServerActivatableClassRegVtbl *const *)ro_dll)->get_DllPath(ro_dll, &h_ro_dll) == G_S_OK && h_ro_dll != NULL);

    void *cat_builtin = NULL;
    CHECK(wrt_vt->GetRuntimeClassInfo(winrt_cat, 0, NULL, BUILTIN_CLS, NULL, FALSE, &G_IID_IWinRTRuntimeClassInfo, &cat_builtin, NULL) == G_S_OK);
    LPCWSTR cat_builtin_dll = NULL;
    CHECK((*(const IWinRTRuntimeClassInfoVtbl *const *)cat_builtin)->GetDllPath(cat_builtin, &cat_builtin_dll) == G_S_OK);
    CHECK(wcscmp(cat_builtin_dll, pWindowsGetStringRawBuffer(h_ro_dll, NULL)) == 0);
    CHECK((*(const IWinRTRuntimeClassInfoVtbl *const *)cat_builtin)->Release(cat_builtin) == 0);
    CHECK(pWindowsDeleteString(h_ro_dll) == G_S_OK);
    CHECK((*(const IUnknownVtbl *const *)ro_dll)->Release(ro_dll) == 1);
    CHECK((*(const IUnknownVtbl *const *)ro_reg)->Release(ro_reg) == 0);
    CHECK(pWindowsDeleteString(h_builtin) == G_S_OK);

    // WinRT proxy-stub lookup & missing class check.
    GUID wrt_ps;
    memset(&wrt_ps, 0, sizeof(wrt_ps));
    CHECK(wrt_vt->GetProxyStubCLSIDForInterface(winrt_cat, 0, &G_IID_TEST_IFACE, NULL, &wrt_ps) == G_S_OK);
    CHECK(guid_eq(&wrt_ps, &G_CLSID_TEST_PS));
    void *missing_rt = (void *)(uintptr_t)1;
    CHECK(wrt_vt->GetRuntimeClassInfo(winrt_cat, 0, NULL, L"Catalog469.Guest.Missing", NULL, FALSE, &G_IID_IWinRTRuntimeClassInfo, &missing_rt, NULL) == G_REGDB_E_CLASSNOTREG);
    CHECK(missing_rt == NULL);

    // 6. Hardening regressions: invalid GUIDs, bounded/typed registry data,
    //    key traversal, short heap inputs, unwritable typelib outputs,
    //    and forged/stale/wrong-slot/cross-class `this` pointers.
    static const WCHAR K_BAD_CLSID[]   = L"CLSID\\{46910008-5678-4690-B001-000000000008}";
    static const WCHAR K_BAD_INP[]     = L"CLSID\\{46910008-5678-4690-B001-000000000008}\\InprocServer32";
    static const WCHAR K_BAD_PROG[]    = L"CLSID\\{46910008-5678-4690-B001-000000000008}\\ProgID";
    static const WCHAR K_BAD_TREAT[]   = L"CLSID\\{46910008-5678-4690-B001-000000000008}\\TreatAs";
    static const WCHAR K_WINRT_BADTY[] = L"SOFTWARE\\Microsoft\\WindowsRuntime\\ActivatableClassId\\Catalog469.Guest.BadType";
    static const WCHAR K_WINRT_EXP[]   = L"SOFTWARE\\Microsoft\\WindowsRuntime\\ActivatableClassId\\Catalog469.Guest.ExpandBound";

    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_BAD_INP, NULL, L"C:\\Windows\\System32\\cat469_bad.dll"));
    // Wrong-type ThreadingModel (REG_DWORD) must NOT default to Single; must fail with REGDB_E_INVALIDVALUE.
    CHECK(reg_set_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_BAD_INP, L"ThreadingModel", 3u));
    // Odd-byte malformed REG_SZ ProgID must be rejected cleanly.
    {
        static const BYTE odd_sz[3] = { 'A', 0, 'B' };
        CHECK(reg_set_raw(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_BAD_PROG, NULL, G_REG_SZ, odd_sz, sizeof(odd_sz)));
    }
    // Signed '+' GUID in TreatAs must be rejected (not parsed by from_str_radix).
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_BAD_TREAT, NULL, L"{+4691002-+678-+690-+0+1-+0+0+0+0+0+2}"));

    void *bad_ci = NULL;
    CHECK(cat_vt->GetClassInfoW(cat, &G_CLSID_BAD_REG, &G_IID_IComClassInfo, &bad_ci) == G_S_OK && bad_ci != NULL);
    const IComClassInfoVtbl *bad_ci_vt = *(const IComClassInfoVtbl *const *)bad_ci;
    LPCWSTR bad_prog = NULL;
    CHECK(bad_ci_vt->GetProgId(bad_ci, &bad_prog) == G_E_FAIL);
    void *bad_classic = NULL;
    CHECK(bad_ci_vt->QueryInterface(bad_ci, &G_IID_IClassClassicInfo, &bad_classic) == G_S_OK);
    const IClassClassicInfoVtbl *bad_cl_vt = *(const IClassClassicInfoVtbl *const *)bad_classic;
    DWORD bad_tm = 99;
    CHECK(bad_cl_vt->GetThreadingModel(bad_classic, &bad_tm) == G_REGDB_E_INVALIDVALUE);
    const GUID *bad_impl = NULL;
    CHECK(bad_cl_vt->GetImplementedClsid(bad_classic, &bad_impl) == G_S_OK && guid_eq(bad_impl, &G_CLSID_BAD_REG));
    CHECK(ta_vt->GetTreatAsClass(treat_cat, &G_CLSID_BAD_REG, &ta_out) == G_REGDB_E_CLASSNOTREG);

    // Non-ASCII UTF-8 38-byte GUID in TreatAs must not panic, and GUID_NULL must be rejected.
    static const WCHAR K_NON_ASCII_GUID[] = {
        L'{', 0x20AC, 0x20AC, L'a', L'a', L'-', 0x20AC, L'a', L'-', 0x20AC, L'a', L'-',
        L'a', 0x20AC, L'-', 0x20AC, 0x20AC, 0x20AC, 0x20AC, L'}', 0
    };
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_BAD_TREAT, NULL, K_NON_ASCII_GUID));
    CHECK(ta_vt->GetTreatAsClass(treat_cat, &G_CLSID_BAD_REG, &ta_out) == G_REGDB_E_CLASSNOTREG);
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_CLASSES_ROOT, K_BAD_TREAT, NULL, L"{00000000-0000-0000-0000-000000000000}"));
    CHECK(ta_vt->GetTreatAsClass(treat_cat, &G_CLSID_BAD_REG, &ta_out) == G_REGDB_E_CLASSNOTREG);

    // Wrong-type WinRT ActivationType (REG_SZ) and over-large REG_EXPAND_SZ expansion rejected.
    CHECK(reg_set_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_LOCAL_MACHINE, K_WINRT_BADTY, L"ActivationType", L"inproc"));
    void *rt_bad = (void *)(uintptr_t)1;
    CHECK(wrt_vt->GetRuntimeClassInfo(winrt_cat, 0, NULL, L"Catalog469.Guest.BadType", NULL, FALSE, &G_IID_IWinRTRuntimeClassInfo, &rt_bad, NULL) == G_REGDB_E_INVALIDVALUE);
    CHECK(rt_bad == NULL);

    {
        WCHAR *big_env = (WCHAR *)HeapAlloc(GetProcessHeap(), 0, 20001 * sizeof(WCHAR));
        CHECK(big_env != NULL);
        for (int i = 0; i < 20000; ++i) {
            big_env[i] = L'X';
        }
        big_env[20000] = 0;
        CHECK(SetEnvironmentVariableW(L"CAT469_GUEST_BIG", big_env));
        CHECK(HeapFree(GetProcessHeap(), 0, big_env));
        static const WCHAR exp_src[] = L"%CAT469_GUEST_BIG%";
        CHECK(reg_set_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_LOCAL_MACHINE, K_WINRT_EXP, L"ActivationType", G_WINRT_INPROC));
        CHECK(reg_set_raw(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, G_HKEY_LOCAL_MACHINE, K_WINRT_EXP, L"DllPath", G_REG_EXPAND_SZ, (const BYTE *)exp_src, (DWORD)sizeof(exp_src)));
        rt_bad = (void *)(uintptr_t)1;
        CHECK(wrt_vt->GetRuntimeClassInfo(winrt_cat, 0, NULL, L"Catalog469.Guest.ExpandBound", NULL, FALSE, &G_IID_IWinRTRuntimeClassInfo, &rt_bad, NULL) == G_REGDB_E_INVALIDVALUE);
        CHECK(rt_bad == NULL);
        CHECK(SetEnvironmentVariableW(L"CAT469_GUEST_BIG", NULL));
    }

    // Registry key-path traversal ('\\' / '/') and short unterminated HeapAlloc wide string rejected.
    static const LPCWSTR bad_keys[] = { L"\\", L"/", L"Catalog469\\Sub", L"Catalog469/Sub" };
    for (size_t i = 0; i < sizeof(bad_keys) / sizeof(bad_keys[0]); ++i) {
        void *out_bad = (void *)(uintptr_t)1;
        CHECK(cat_vt->GetClassInfoFromProgId(cat, bad_keys[i], &G_IID_IComClassInfo, &out_bad) == G_E_INVALIDARG);
        CHECK(out_bad == NULL);
        out_bad = (void *)(uintptr_t)1;
        CHECK(wrt_vt->GetRuntimeClassInfo(winrt_cat, 0, NULL, bad_keys[i], NULL, FALSE, &G_IID_IWinRTRuntimeClassInfo, &out_bad, NULL) == G_E_INVALIDARG);
        CHECK(out_bad == NULL);
    }
    {
        WCHAR *short_buf = (WCHAR *)HeapAlloc(GetProcessHeap(), 0, 4);
        CHECK(short_buf != NULL);
        short_buf[0] = L'A';
        short_buf[1] = L'B';
        void *out_bad = (void *)(uintptr_t)1;
        CHECK(cat_vt->GetClassInfoFromProgId(cat, short_buf, &G_IID_IComClassInfo, &out_bad) == G_E_INVALIDARG);
        CHECK(out_bad == NULL);
        CHECK(HeapFree(GetProcessHeap(), 0, short_buf));
    }

    // Non-empty package_moniker / package_id and read-only typelib version outputs.
    {
        void *out_pkg = (void *)(uintptr_t)1;
        CHECK(wrt_vt->GetRuntimeClassInfo(winrt_cat, 0, NULL, BUILTIN_CLS, L"Example.Pkg_1.0_x64", FALSE, &G_IID_IWinRTRuntimeClassInfo, &out_pkg, NULL) == G_REGDB_E_CLASSNOTREG);
        CHECK(out_pkg == NULL);

        G_HSTRING h_pkg = NULL;
        CHECK(pWindowsCreateString(L"Example.Pkg_1.0_x64", 19, &h_pkg) == G_S_OK && h_pkg != NULL);
        CHECK(tl_vt->IsTypeLibRegistered(tl_cat, &G_LIBID_TEST, h_pkg, 0) == 0);
        CHECK(pWindowsDeleteString(h_pkg) == G_S_OK);
        CHECK(tl_vt->IsTypeLibRegistered(tl_cat, &G_LIBID_TEST, (G_HSTRING)(uintptr_t)0x1234, 0) == 0);
        CHECK(tl_vt->IsTypeLibRegistered(tl_cat, &G_GUID_NULL, NULL, 0) == 0);

        void *ro_tl = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_tl != NULL);
        DWORD ro_old = 0;
        CHECK(VirtualProtect(ro_tl, 4096, PAGE_READONLY, &ro_old));
        G_HSTRING h_ro = (G_HSTRING)(uintptr_t)0x5678;
        CHECK(tl_vt->GetTypeLibPath(tl_cat, &G_LIBID_TEST, 1, 3, 1, 0, &h_ro, (DWORD *)ro_tl, NULL) == G_E_POINTER);
        CHECK(h_ro == NULL);
        CHECK(VirtualFree(ro_tl, 0, MEM_RELEASE));

        GUID ps_zero = G_CLSID_TEST;
        CHECK(int_vt->GetProxyStubCLSIDForInterface(internal, NULL, &ps_zero) == G_E_POINTER);
        CHECK(guid_eq(&ps_zero, &G_GUID_NULL));
    }

    // Forged, wrong-slot, cross-class, and stale `this` rejection without clobbering outputs.
    {
        void *forged = (void *)(uintptr_t)0x12345678ULL;
        void *sent = (void *)(uintptr_t)0xCAFEBABEULL;
        void *out_p = sent;
        LPCWSTR out_w = (LPCWSTR)(uintptr_t)0xBEEFULL;
        DWORD out_d1 = 0x1111u, out_d2 = 0x2222u;

        CHECK(cat_vt->GetClassInfoW(scm, &G_CLSID_TEST, &G_IID_IComClassInfo, &out_p) == G_E_INVALIDARG && out_p == sent);
        CHECK(cat_vt->GetApplicationInfo(forged, &G_CLSID_TEST, &G_IID_IUnknown, &out_p) == G_E_INVALIDARG && out_p == sent);
        CHECK(cat2_vt->GetNonNativeRegistryCatalog(cat, &G_IID_IComCatalog, &out_p) == G_E_INVALIDARG && out_p == sent);
        CHECK(tl_vt->GetTypeLibRegistrationIterator(forged, &out_p) == G_E_INVALIDARG && out_p == sent);
        CHECK(bad_ci_vt->GetApplication(bad_classic, &G_IID_IUnknown, &out_p) == G_E_INVALIDARG && out_p == sent);
        CHECK(bad_cl_vt->GetSurrogateCommandLine(bad_ci, &out_w) == G_E_INVALIDARG && out_w == (LPCWSTR)(uintptr_t)0xBEEFULL);
        CHECK(bad_cl_vt->GetModulePath(forged, 0, &out_w) == G_E_INVALIDARG);
        CHECK(wrt_vt->GetServerInfo(bad_ci, 0, NULL, L"Srv", NULL, &G_IID_IUnknown, &out_p, NULL) == G_E_INVALIDARG && out_p == sent);

        // Overwriting guest-writable ProcessView shell bytes does not affect private refcount/state.
        *(uintptr_t *)bad_ci = 0xDEADBEEFULL;
        CHECK(bad_cl_vt->Release(bad_classic) == 1);
        CHECK(bad_ci_vt->Release(bad_ci) == 0);
        CHECK(bad_ci_vt->AddRef(bad_ci) == 0);
        CHECK(bad_ci_vt->GetApplication(bad_ci, &G_IID_IUnknown, &out_p) == G_E_INVALIDARG && out_p == sent);
        CHECK(bad_ci_vt->GetVersionNumber(bad_ci, &out_d1, &out_d2) == G_E_INVALIDARG && out_d1 == 0x1111u && out_d2 == 0x2222u);
        CHECK(bad_cl_vt->GetSurrogateCommandLine(bad_classic, &out_w) == G_E_INVALIDARG);
    }

    pRegDeleteTreeW(G_HKEY_CLASSES_ROOT, K_BAD_CLSID);
    pRegDeleteTreeW(G_HKEY_LOCAL_MACHINE, K_WINRT_BADTY);
    pRegDeleteTreeW(G_HKEY_LOCAL_MACHINE, K_WINRT_EXP);

    // Singleton over-release hardening: releasing more times than AddRef keeps singleton live.
    CHECK(!HeapFree(GetProcessHeap(), 0, cat));
    (*(const IUnknownVtbl *const *)tl_cat)->Release(tl_cat);
    (*(const IUnknownVtbl *const *)treat_cat)->Release(treat_cat);
    (*(const IUnknownVtbl *const *)settings)->Release(settings);
    (*(const IUnknownVtbl *const *)winrt_cat)->Release(winrt_cat);
    (*(const IUnknownVtbl *const *)cat2_int)->Release(cat2_int);
    (*(const IUnknownVtbl *const *)cat2)->Release(cat2);
    (*(const IUnknownVtbl *const *)internal)->Release(internal);
    (*(const IUnknownVtbl *const *)scm)->Release(scm);
    for (int i = 0; i < 8; ++i) {
        CHECK(cat_vt->Release(cat) >= 1);
    }

    // Re-acquire after over-release and verify catalog still responds cleanly.
    void *cat_again = NULL;
    CHECK(pGetCatalogHelper(&G_IID_IComCatalog, &cat_again) == G_S_OK && cat_again == cat);
    (*(const IUnknownVtbl *const *)cat_again)->Release(cat_again);

    // Cleanup all temporary registry keys.
    pRegDeleteTreeW(G_HKEY_CLASSES_ROOT, K_CLSID);
    pRegDeleteTreeW(G_HKEY_CLASSES_ROOT, K_PROGID_ROOT);
    pRegDeleteTreeW(G_HKEY_CLASSES_ROOT, K_APPID);
    pRegDeleteTreeW(G_HKEY_CLASSES_ROOT, K_IFACE_ROOT);
    pRegDeleteTreeW(G_HKEY_CLASSES_ROOT, K_TLIB_ROOT);
    pRegDeleteTreeW(G_HKEY_LOCAL_MACHINE, K_WINRT_LM);
    pRegDeleteTreeW(G_HKEY_CURRENT_USER, K_WINRT_CU);

    puts("PASS zero_catalog469");
    return 0;
}
