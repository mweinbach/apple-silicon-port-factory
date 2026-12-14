// Dynamic Win64 guest test for verified mscorwks.dll exports:
// - Guest CLR activation contexts: CreateActContext, CreateActContextInternal
// - Assembly manifest parsing: CreateCMSFromXml, CreateCMSFromXmlInternal,
//                              ParseManifest, ParseManifestInternal
// - Fusion history: CreateHistoryReader, LookupHistoryAssembly
// - Runtime metadata bridges: GetMetaDataInternalInterface,
//                             GetMetaDataInternalInterfaceFromPublic,
//                             GetMetaDataPublicInterfaceFromInternal
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *create_actctx_fn)(const void *, void **);
typedef HRESULT (WINAPI *create_cms_fn)(const BYTE *, DWORD, void *, const GUID *, void **);
typedef HRESULT (WINAPI *parse_manifest_fn)(LPCWSTR, void *, const GUID *, void **);
typedef HRESULT (WINAPI *create_hist_reader_fn)(LPCWSTR, void **);
typedef HRESULT (WINAPI *lookup_hist_asm_fn)(LPCWSTR, const FILETIME *, LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR, void **);
typedef HRESULT (WINAPI *get_md_internal_fn)(const void *, DWORD, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *get_md_from_pub_fn)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *get_md_from_int_fn)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *get_id_auth_fn)(void **);
typedef HRESULT (WINAPI *get_appid_auth_fn)(void **);
typedef void (WINAPI *cotask_free_fn)(void *);

static const GUID kIID_IUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IActContext =
    {0x0af57545, 0xa72a, 0x4fbe, {0x81, 0x3c, 0x85, 0x54, 0xed, 0x7d, 0x45, 0x28}};
static const GUID kIID_ICMS =
    {0xa504e5b0, 0x8ccf, 0x4cb4, {0x99, 0x02, 0xc9, 0xd1, 0xb9, 0xab, 0xd0, 0x33}};
static const GUID kIID_ISectionWithStringKey =
    {0x285a8871, 0xc84a, 0x11d7, {0x85, 0x0f, 0x00, 0x5c, 0xd0, 0x62, 0x46, 0x4f}};
static const GUID kIID_ISectionWithReferenceIdentityKey =
    {0x285a8876, 0xc84a, 0x11d7, {0x85, 0x0f, 0x00, 0x5c, 0xd0, 0x62, 0x46, 0x4f}};
static const GUID kIID_IMetadataSectionEntry =
    {0xab1ed79f, 0x943e, 0x407d, {0xa8, 0x0b, 0x07, 0x44, 0xe3, 0xa9, 0x5b, 0x28}};
static const GUID kIID_IFileEntry =
    {0xa2a55fad, 0x349b, 0x469b, {0xbf, 0x12, 0xad, 0xc3, 0x3d, 0x14, 0xa9, 0x37}};
static const GUID kIID_IHistoryReader =
    {0x1d23df4d, 0xa1e2, 0x4b8b, {0x93, 0xd6, 0x6e, 0xa3, 0xdc, 0x28, 0x5a, 0x54}};
static const GUID kIID_IHistoryAssembly =
    {0xe6096a07, 0xe188, 0x4a49, {0x8d, 0x50, 0x2a, 0x01, 0x72, 0xa0, 0xd2, 0x05}};
static const GUID kIID_IMDInternalImport =
    {0xce0f34ed, 0xbbc6, 0x11d2, {0x94, 0x1e, 0x00, 0x00, 0xf8, 0x08, 0x34, 0x60}};
static const GUID kIID_IMetaDataImport =
    {0x7dac8207, 0xd3ae, 0x4c75, {0x9b, 0x67, 0x92, 0x80, 0x1a, 0x49, 0x7d, 0x44}};
static const GUID kIID_IMetaDataAssemblyImport =
    {0xee62470b, 0xe94b, 0x424e, {0x9b, 0x7c, 0x2f, 0x00, 0xc9, 0x24, 0x9f, 0x93}};
static const GUID kIID_Bogus =
    {0x11112222, 0x3333, 0x4444, {0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc}};

// Minimal synthetic PE32+ metadata-only assembly ("Probe", v1.0.0.0, unsigned).
static const BYTE probe_image[1536] = {
    [0]=0x4d, [1]=0x5a, [60]=0x80, [128]=0x50, [129]=0x45, [132]=0x64, [133]=0x86,
    [134]=0x01, [148]=0xf0, [150]=0x22, [151]=0x20, [152]=0x0b, [153]=0x02, [179]=0x40,
    [180]=0x01, [185]=0x10, [189]=0x02, [209]=0x20, [213]=0x02, [220]=0x03, [260]=0x10,
    [377]=0x10, [380]=0x48, [392]=0x2e, [393]=0x6d, [394]=0x65, [395]=0x74, [396]=0x61,
    [401]=0x04, [405]=0x10, [409]=0x04, [413]=0x02, [428]=0x40, [431]=0x40, [512]=0x48,
    [516]=0x02, [518]=0x05, [520]=0x80, [521]=0x10, [524]=0x30, [525]=0x01, [528]=0x01,
    [545]=0x13, [548]=0x80, [640]=0x42, [641]=0x53, [642]=0x4a, [643]=0x42, [644]=0x01,
    [646]=0x01, [652]=0x0c, [656]=0x76, [657]=0x34, [658]=0x2e, [659]=0x30, [660]=0x2e,
    [661]=0x33, [662]=0x30, [663]=0x33, [664]=0x31, [665]=0x39, [670]=0x03, [672]=0x50,
    [676]=0x34, [680]=0x23, [681]=0x7e, [684]=0x84, [688]=0x08, [692]=0x23, [693]=0x53,
    [694]=0x74, [695]=0x72, [696]=0x69, [697]=0x6e, [698]=0x67, [699]=0x73, [704]=0x8c,
    [708]=0xa4, [712]=0x23, [713]=0x42, [714]=0x6c, [715]=0x6f, [716]=0x62, [724]=0x02,
    [727]=0x01, [732]=0x01, [744]=0x01, [748]=0x04, [749]=0x80, [752]=0x01, [760]=0x01,
    [764]=0x00, [766]=0x01, [773]=0x50, [774]=0x72, [775]=0x6f, [776]=0x62, [777]=0x65,
    [781]=0x80, [782]=0xa0,
};

// Minimal ECMA-335 BSJB metadata root ("RichProbe" v2.3.4.5, Module "ProbeMod.dll",
// AssemblyRef "mscorlib", TypeRef "System.Object", TypeDef "DemoNs.Widget",
// Field "Count", MethodDef "Compute" (RVA 0x2050), Param "x", UserString "HiMD").
static const BYTE rich_md_blob[404] = {
    0x42, 0x53, 0x4a, 0x42, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00,
    0x76, 0x32, 0x2e, 0x30, 0x2e, 0x35, 0x30, 0x37, 0x32, 0x37, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00,
    0x6c, 0x00, 0x00, 0x00, 0xa8, 0x00, 0x00, 0x00, 0x23, 0x7e, 0x00, 0x00, 0x14, 0x01, 0x00, 0x00,
    0x58, 0x00, 0x00, 0x00, 0x23, 0x53, 0x74, 0x72, 0x69, 0x6e, 0x67, 0x73, 0x00, 0x00, 0x00, 0x00,
    0x6c, 0x01, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x23, 0x55, 0x53, 0x00, 0x78, 0x01, 0x00, 0x00,
    0x10, 0x00, 0x00, 0x00, 0x23, 0x47, 0x55, 0x49, 0x44, 0x00, 0x00, 0x00, 0x88, 0x01, 0x00, 0x00,
    0x0c, 0x00, 0x00, 0x00, 0x23, 0x42, 0x6c, 0x6f, 0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x01, 0x57, 0x01, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00,
    0x0e, 0x00, 0x15, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x01, 0x00, 0x01, 0x00, 0x10, 0x00, 0x25, 0x00, 0x2c, 0x00, 0x05, 0x00, 0x01, 0x00, 0x01, 0x00,
    0x06, 0x00, 0x33, 0x00, 0x01, 0x00, 0x50, 0x20, 0x00, 0x00, 0x00, 0x00, 0x86, 0x00, 0x39, 0x00,
    0x04, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x41, 0x00, 0x04, 0x80, 0x00, 0x00, 0x02, 0x00,
    0x03, 0x00, 0x04, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x43, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x4d, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x50, 0x72, 0x6f, 0x62, 0x65, 0x4d, 0x6f, 0x64, 0x2e, 0x64, 0x6c,
    0x6c, 0x00, 0x4f, 0x62, 0x6a, 0x65, 0x63, 0x74, 0x00, 0x53, 0x79, 0x73, 0x74, 0x65, 0x6d, 0x00,
    0x3c, 0x4d, 0x6f, 0x64, 0x75, 0x6c, 0x65, 0x3e, 0x00, 0x57, 0x69, 0x64, 0x67, 0x65, 0x74, 0x00,
    0x44, 0x65, 0x6d, 0x6f, 0x4e, 0x73, 0x00, 0x43, 0x6f, 0x75, 0x6e, 0x74, 0x00, 0x43, 0x6f, 0x6d,
    0x70, 0x75, 0x74, 0x65, 0x00, 0x78, 0x00, 0x52, 0x69, 0x63, 0x68, 0x50, 0x72, 0x6f, 0x62, 0x65,
    0x00, 0x6d, 0x73, 0x63, 0x6f, 0x72, 0x6c, 0x69, 0x62, 0x00, 0x00, 0x00, 0x00, 0x09, 0x48, 0x00,
    0x69, 0x00, 0x4d, 0x00, 0x44, 0x00, 0x00, 0x00, 0x78, 0x56, 0x34, 0x12, 0xbc, 0x9a, 0xf0, 0xde,
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x00, 0x02, 0x06, 0x08, 0x04, 0x20, 0x01, 0x08,
    0x08, 0x00, 0x00, 0x00,
};

typedef struct {
    DWORD tk_kind;
    ULONG ul_count;
    DWORD enum_type;
    ULONG ul_start;
    ULONG ul_end;
    ULONG ul_cur;
    BYTE cursor[32];
} GuestHEnumInternal;

typedef struct {
    USHORT major;
    USHORT minor;
    USHORT build;
    USHORT revision;
    LPCSTR sz_locale;
    DWORD *r_processor;
    ULONG ul_processor;
    void *r_os;
    ULONG ul_os;
} GuestAsmMetaInternal;

static HRESULT com_qi(void *obj, const GUID *riid, void **out) {
    typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
    void **vt = *(void ***)obj;
    return ((qi_fn)vt[0])(obj, riid, out);
}

static ULONG com_release(void *obj) {
    typedef ULONG (WINAPI *rel_fn)(void *);
    void **vt = *(void ***)obj;
    return ((rel_fn)vt[2])(obj);
}

static BOOL write_file_bytes(LPCWSTR path, const void *data, DWORD len) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(f, data, len, &written, NULL);
    CloseHandle(f);
    return ok && written == len;
}

// Guest COM IManifestParseErrorCallback
typedef struct {
    void **vtbl;
    LONG refs;
    DWORD calls;
    DWORD last_line;
    HRESULT last_hr;
} GuestErrCb;

static HRESULT WINAPI errcb_qi(void *self, const GUID *riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!riid) return E_POINTER;
    if (memcmp(riid, &kIID_IUnknown, sizeof(GUID)) == 0) {
        *out = self;
        ((GuestErrCb *)self)->refs++;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI errcb_addref(void *self) { return (ULONG)++((GuestErrCb *)self)->refs; }
static ULONG WINAPI errcb_release(void *self) { return (ULONG)--((GuestErrCb *)self)->refs; }
static HRESULT WINAPI errcb_on_error(
    void *self,
    DWORD line,
    DWORD col,
    DWORD cch,
    HRESULT hr,
    LPCWSTR host_file,
    DWORD param_cnt,
    const LPCWSTR *params
) {
    (void)col; (void)cch; (void)host_file; (void)param_cnt; (void)params;
    GuestErrCb *cb = (GuestErrCb *)self;
    cb->calls++;
    cb->last_line = line;
    cb->last_hr = hr;
    return S_OK;
}
static void *errcb_vtbl[4] = {
    (void *)errcb_qi, (void *)errcb_addref, (void *)errcb_release, (void *)errcb_on_error,
};

// Win64 CreateActContextParameters layouts (corroborated against isolation.h & mscorwks.dll)
typedef struct {
    DWORD Size;
    DWORD Flags;
    void *AppId;
} ActCtxSrcDefAppId;

typedef struct {
    DWORD Size;
    DWORD Flags;
    DWORD SourceType;
    DWORD _pad;
    const void *Data;
} ActCtxSrc;

typedef struct {
    DWORD Size;
    DWORD Flags;
    LPCWSTR CustomStoreList;
    LPCWSTR CultureFallbackList;
    LPCWSTR ProcessorArchitectureList;
    const ActCtxSrc *Source;
    WORD ProcArch;
    WORD _pad;
    DWORD ComponentStoreType;
} ActCtxParams;

static void to_file_url(LPCWSTR win_path, WCHAR *out, size_t cap) {
    size_t j = 0;
    const WCHAR *pfx = L"file:///";
    while (*pfx && j + 1 < cap) out[j++] = *pfx++;
    for (size_t i = 0; win_path[i] && j + 1 < cap; i++) {
        out[j++] = (win_path[i] == L'\\') ? L'/' : win_path[i];
    }
    out[j] = 0;
}

int main(void) {
    HMODULE wks = LoadLibraryW(L"mscorwks.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(wks && ole);

    create_actctx_fn p_create_actctx = (create_actctx_fn)(void *)GetProcAddress(wks, "CreateActContext");
    create_actctx_fn p_create_actctx_int = (create_actctx_fn)(void *)GetProcAddress(wks, "CreateActContextInternal");
    create_cms_fn p_create_cms = (create_cms_fn)(void *)GetProcAddress(wks, "CreateCMSFromXml");
    create_cms_fn p_create_cms_int = (create_cms_fn)(void *)GetProcAddress(wks, "CreateCMSFromXmlInternal");
    parse_manifest_fn p_parse_manifest = (parse_manifest_fn)(void *)GetProcAddress(wks, "ParseManifest");
    parse_manifest_fn p_parse_manifest_int = (parse_manifest_fn)(void *)GetProcAddress(wks, "ParseManifestInternal");
    create_hist_reader_fn p_create_hist = (create_hist_reader_fn)(void *)GetProcAddress(wks, "CreateHistoryReader");
    lookup_hist_asm_fn p_lookup_hist = (lookup_hist_asm_fn)(void *)GetProcAddress(wks, "LookupHistoryAssembly");
    get_md_internal_fn p_get_md_int = (get_md_internal_fn)(void *)GetProcAddress(wks, "GetMetaDataInternalInterface");
    get_md_from_pub_fn p_get_md_from_pub = (get_md_from_pub_fn)(void *)GetProcAddress(wks, "GetMetaDataInternalInterfaceFromPublic");
    get_md_from_int_fn p_get_md_from_int = (get_md_from_int_fn)(void *)GetProcAddress(wks, "GetMetaDataPublicInterfaceFromInternal");
    get_id_auth_fn p_get_id_auth = (get_id_auth_fn)(void *)GetProcAddress(wks, "GetIdentityAuthority");
    get_appid_auth_fn p_get_appid_auth = (get_appid_auth_fn)(void *)GetProcAddress(wks, "GetAppIdAuthority");
    cotask_free_fn p_cotask_free = (cotask_free_fn)(void *)GetProcAddress(ole, "CoTaskMemFree");

    CHECK(p_create_actctx && p_create_actctx_int);
    CHECK(p_create_cms && p_create_cms_int);
    CHECK(p_parse_manifest && p_parse_manifest_int);
    CHECK(p_create_hist && p_lookup_hist);
    CHECK(p_get_md_int && p_get_md_from_pub && p_get_md_from_int);
    CHECK(p_get_id_auth && p_get_appid_auth && p_cotask_free);

    // Prepare temp workspace under %TEMP%
    WCHAR temp_dir[MAX_PATH] = {0};
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);
    WCHAR work_dir[MAX_PATH] = {0};
    swprintf(work_dir, MAX_PATH, L"%lsclr53_%lu", temp_dir, (unsigned long)GetCurrentProcessId());
    CreateDirectoryW(work_dir, NULL);

    WCHAR manifest_path[MAX_PATH] = {0};
    swprintf(manifest_path, MAX_PATH, L"%ls\\DemoApp.manifest", work_dir);
    WCHAR hist_path[MAX_PATH] = {0};
    swprintf(hist_path, MAX_PATH, L"%ls\\DemoApp.ini", work_dir);

    const char *xml =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n"
        "<assembly manifestVersion=\"1.0\" xmlns=\"urn:schemas-microsoft-com:asm.v1\">\r\n"
        "  <assemblyIdentity name=\"DemoApp\" version=\"2.1.0.0\" processorArchitecture=\"amd64\" publicKeyToken=\"0123456789abcdef\" language=\"neutral\" />\r\n"
        "  <file name=\"helper.dll\" size=\"4096\" hashalg=\"SHA1\" />\r\n"
        "  <dependency>\r\n"
        "    <dependentAssembly codebase=\"CoreLib.dll\" size=\"8192\">\r\n"
        "      <assemblyIdentity name=\"CoreLib\" version=\"1.5.0.0\" publicKeyToken=\"b77a5c561934e089\" processorArchitecture=\"msil\" language=\"neutral\" />\r\n"
        "    </dependentAssembly>\r\n"
        "  </dependency>\r\n"
        "  <entryPoint name=\"MainEntry\">\r\n"
        "    <commandLine file=\"DemoApp.exe\" parameters=\"--run\" />\r\n"
        "  </entryPoint>\r\n"
        "  <trustInfo><security><requestedPrivileges>\r\n"
        "    <requestedExecutionLevel level=\"asInvoker\" uiAccess=\"false\" />\r\n"
        "  </requestedPrivileges></security></trustInfo>\r\n"
        "</assembly>\r\n";
    CHECK(write_file_bytes(manifest_path, xml, (DWORD)strlen(xml)));

    // -----------------------------------------------------------------------
    // 1. Assembly Manifest Parsing: CreateCMSFromXml* & ParseManifest*
    // -----------------------------------------------------------------------
    GuestErrCb err_cb = { errcb_vtbl, 1, 0, 0, S_OK };
    const char *bad_xml = "<assembly>\n<broken>";
    void *cms = (void *)(uintptr_t)0xdead;
    CHECK(p_create_cms((const BYTE *)bad_xml, (DWORD)strlen(bad_xml), &err_cb, &kIID_ICMS, &cms) == (HRESULT)0x800736b6);
    CHECK(cms == NULL);
    CHECK(err_cb.calls == 1 && err_cb.last_line >= 2 && err_cb.last_hr == (HRESULT)0x800736b6);

    CHECK(p_create_cms(NULL, 10, NULL, &kIID_ICMS, &cms) == E_INVALIDARG);
    CHECK(p_create_cms((const BYTE *)xml, 0, NULL, &kIID_ICMS, &cms) == E_INVALIDARG);
    CHECK(p_create_cms((const BYTE *)xml, (DWORD)strlen(xml), NULL, &kIID_Bogus, &cms) == E_NOINTERFACE);

    // Unaligned out-pointer test for CreateCMSFromXmlInternal
    BYTE cms_raw[10];
    memset(cms_raw, 0x5a, sizeof(cms_raw));
    void **u_cms = (void **)(cms_raw + 1);
    CHECK(p_create_cms_int((const BYTE *)xml, (DWORD)strlen(xml), NULL, &kIID_ICMS, u_cms) == S_OK);
    CHECK(cms_raw[0] == 0x5a && cms_raw[9] == 0x5a);
    memcpy(&cms, u_cms, sizeof(cms));
    CHECK(cms != NULL);
    com_release(cms);

    // ParseManifest & ParseManifestInternal from guest file
    cms = NULL;
    CHECK(p_parse_manifest(manifest_path, NULL, &kIID_ICMS, &cms) == S_OK && cms != NULL);
    com_release(cms);

    cms = NULL;
    CHECK(p_parse_manifest_int(manifest_path, NULL, &kIID_ICMS, &cms) == S_OK && cms != NULL);
    void **cms_vt = *(void ***)cms;

    typedef HRESULT (WINAPI *get_iface_fn)(void *, void **);
    typedef HRESULT (WINAPI *get_u32_fn)(void *, DWORD *);
    typedef HRESULT (WINAPI *get_u64_fn)(void *, ULONGLONG *);
    typedef HRESULT (WINAPI *get_str_fn)(void *, LPWSTR *);
    typedef HRESULT (WINAPI *get_bool_fn)(void *, BOOL *);
    typedef HRESULT (WINAPI *id_get_attr_fn)(void *, LPCWSTR, LPCWSTR, LPWSTR *);

    void *def_id = NULL;
    CHECK(((get_iface_fn)cms_vt[3])(cms, &def_id) == S_OK && def_id != NULL);
    LPWSTR attr_val = NULL;
    CHECK(((id_get_attr_fn)(*(void ***)def_id)[3])(def_id, NULL, L"Name", &attr_val) == S_OK && attr_val != NULL);
    CHECK(wcscmp(attr_val, L"DemoApp") == 0);
    p_cotask_free(attr_val);
    com_release(def_id);

    // FileSection (slot 4) -> Count, SectionName, ISectionWithStringKey::Lookup -> IFileEntry::get_Size
    void *fsec = NULL;
    CHECK(((get_iface_fn)cms_vt[4])(cms, &fsec) == S_OK && fsec != NULL);
    DWORD fcnt = 0;
    CHECK(((get_u32_fn)(*(void ***)fsec)[4])(fsec, &fcnt) == S_OK && fcnt == 1);
    LPWSTR sname = NULL;
    CHECK(((get_str_fn)(*(void ***)fsec)[6])(fsec, &sname) == S_OK && sname != NULL);
    CHECK(wcscmp(sname, L"FileSection") == 0);
    p_cotask_free(sname);

    void *fsec_str = NULL;
    CHECK(com_qi(fsec, &kIID_ISectionWithStringKey, &fsec_str) == S_OK && fsec_str != NULL);
    typedef HRESULT (WINAPI *str_lookup_fn)(void *, LPCWSTR, void **);
    BOOL is_ci = FALSE;
    CHECK(((get_bool_fn)(*(void ***)fsec_str)[4])(fsec_str, &is_ci) == S_OK && is_ci == TRUE);
    void *fentry = NULL;
    CHECK(((str_lookup_fn)(*(void ***)fsec_str)[3])(fsec_str, L"HELPER.DLL", &fentry) == S_OK && fentry != NULL);
    void *fentry_if = NULL;
    CHECK(com_qi(fentry, &kIID_IFileEntry, &fentry_if) == S_OK && fentry_if != NULL);
    ULONGLONG fsz = 0;
    CHECK(((get_u64_fn)(*(void ***)fentry_if)[13])(fentry_if, &fsz) == S_OK && fsz == 4096);
    com_release(fentry_if);
    com_release(fentry);
    com_release(fsec_str);
    com_release(fsec);

    // AssemblyReferenceSection (slot 9) -> ISectionWithReferenceIdentityKey::Lookup
    void *id_auth = NULL;
    CHECK(p_get_id_auth(&id_auth) == S_OK && id_auth != NULL);
    typedef HRESULT (WINAPI *text_to_id_fn)(void *, DWORD, LPCWSTR, void **);
    void *ref_corelib = NULL;
    CHECK(((text_to_id_fn)(*(void ***)id_auth)[4])(
        id_auth, 0, L"CoreLib, Version=1.5.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089", &ref_corelib) == S_OK);
    void *arsec = NULL;
    CHECK(((get_iface_fn)cms_vt[9])(cms, &arsec) == S_OK && arsec != NULL);
    void *arsec_ref = NULL;
    CHECK(com_qi(arsec, &kIID_ISectionWithReferenceIdentityKey, &arsec_ref) == S_OK && arsec_ref != NULL);
    typedef HRESULT (WINAPI *ref_lookup_fn)(void *, void *, void **);
    void *arentry = NULL;
    CHECK(((ref_lookup_fn)(*(void ***)arsec_ref)[3])(arsec_ref, ref_corelib, &arentry) == S_OK && arentry != NULL);
    com_release(arentry);
    com_release(arsec_ref);
    com_release(arsec);
    com_release(ref_corelib);

    // MetadataSectionEntry (slot 14) -> RequestedExecutionLevel (slot 20) & LocalPath (slot 8)
    void *mse = NULL;
    CHECK(((get_iface_fn)cms_vt[14])(cms, &mse) == S_OK && mse != NULL);
    void *mse_if = NULL;
    CHECK(com_qi(mse, &kIID_IMetadataSectionEntry, &mse_if) == S_OK && mse_if != NULL);
    LPWSTR exec_lvl = NULL;
    CHECK(((get_str_fn)(*(void ***)mse_if)[20])(mse_if, &exec_lvl) == S_OK && exec_lvl != NULL);
    CHECK(wcscmp(exec_lvl, L"asInvoker") == 0);
    p_cotask_free(exec_lvl);
    LPWSTR loc_path = NULL;
    CHECK(((get_str_fn)(*(void ***)mse_if)[8])(mse_if, &loc_path) == S_OK && loc_path != NULL);
    CHECK(wcscmp(loc_path, manifest_path) == 0);
    p_cotask_free(loc_path);
    com_release(mse_if);
    com_release(mse);
    com_release(cms);

    // -----------------------------------------------------------------------
    // 2. Guest CLR Activation Contexts: CreateActContext & CreateActContextInternal
    // -----------------------------------------------------------------------
    void *appid_auth = NULL;
    CHECK(p_get_appid_auth(&appid_auth) == S_OK && appid_auth != NULL);
    WCHAR app_url[512] = {0};
    WCHAR app_url_base[320] = {0};
    to_file_url(manifest_path, app_url_base, 320);
    swprintf(
        app_url, 512,
        L"%ls#DemoApp, Version=2.1.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef/CoreLib, Version=1.5.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089",
        app_url_base
    );
    void *def_appid = NULL;
    CHECK(((text_to_id_fn)(*(void ***)appid_auth)[3])(appid_auth, 0, app_url, &def_appid) == S_OK && def_appid != NULL);

    ActCtxSrcDefAppId src_def = { sizeof(ActCtxSrcDefAppId), 0, def_appid };
    ActCtxSrc src = { sizeof(ActCtxSrc), 0, 1, 0, &src_def };
    ActCtxParams act_params;
    memset(&act_params, 0, sizeof(act_params));
    act_params.Size = sizeof(act_params);
    act_params.Flags = 0x10 | 0x02; // SourceValid | CultureListValid
    act_params.CultureFallbackList = L"en-US";
    act_params.Source = &src;

    void *actctx = NULL;
    CHECK(p_create_actctx(NULL, &actctx) == E_INVALIDARG);
    ActCtxParams bad_params = act_params;
    bad_params.Flags = 0x8000;
    CHECK(p_create_actctx(&bad_params, &actctx) == E_INVALIDARG);

    BYTE act_raw[10];
    memset(act_raw, 0x3c, sizeof(act_raw));
    void **u_act = (void **)(act_raw + 1);
    CHECK(p_create_actctx(&act_params, u_act) == S_OK);
    CHECK(act_raw[0] == 0x3c && act_raw[9] == 0x3c);
    memcpy(&actctx, u_act, sizeof(actctx));
    CHECK(actctx != NULL);

    void *act_if = NULL;
    CHECK(com_qi(actctx, &kIID_IActContext, &act_if) == S_OK && act_if != NULL);
    void **act_vt = *(void ***)act_if;

    // Slot 3: GetAppId
    void *got_appid = NULL;
    CHECK(((get_iface_fn)act_vt[3])(act_if, &got_appid) == S_OK && got_appid != NULL);
    com_release(got_appid);

    // Slot 7: ReplaceStringMacros
    typedef HRESULT (WINAPI *replace_macros_fn)(void *, DWORD, LPCWSTR, LPCWSTR, LPWSTR *);
    LPWSTR expanded = NULL;
    CHECK(((replace_macros_fn)act_vt[7])(act_if, 0, NULL, L"loc=$(runtime.culture)", &expanded) == S_OK && expanded != NULL);
    CHECK(wcscmp(expanded, L"loc=en-US") == 0);
    p_cotask_free(expanded);

    // Slot 10: ApplicationBasePath
    typedef HRESULT (WINAPI *flags_str_fn)(void *, DWORD, LPWSTR *);
    LPWSTR base_path = NULL;
    CHECK(((flags_str_fn)act_vt[10])(act_if, 0, &base_path) == S_OK && base_path != NULL);
    CHECK(wcsstr(base_path, L"clr53_") != NULL);
    p_cotask_free(base_path);

    // Slot 13: FindReferenceInContext
    void *ref_demo = NULL;
    CHECK(((text_to_id_fn)(*(void ***)id_auth)[4])(id_auth, 0, L"DemoApp, Version=2.1.0.0", &ref_demo) == S_OK);
    typedef HRESULT (WINAPI *find_ref_fn)(void *, DWORD, void *, void **);
    void *matched_def = NULL;
    CHECK(((find_ref_fn)act_vt[13])(act_if, 0, ref_demo, &matched_def) == S_OK && matched_def != NULL);

    // Slot 11: GetComponentManifest -> loads DemoApp.manifest from work_dir!
    typedef HRESULT (WINAPI *get_comp_man_fn)(void *, DWORD, void *, const GUID *, void **);
    void *comp_cms = NULL;
    CHECK(((get_comp_man_fn)act_vt[11])(act_if, 0, matched_def, &kIID_ICMS, &comp_cms) == S_OK && comp_cms != NULL);
    com_release(comp_cms);

    // Slot 15: EnumComponents
    typedef HRESULT (WINAPI *enum_comps_fn)(void *, DWORD, void **);
    typedef HRESULT (WINAPI *enum_next_sz_fn)(void *, SIZE_T, void **, SIZE_T *);
    void *comp_enum = NULL;
    CHECK(((enum_comps_fn)act_vt[15])(act_if, 0, &comp_enum) == S_OK && comp_enum != NULL);
    void *enum_items[4] = {0};
    SIZE_T fetched = 0;
    CHECK(((enum_next_sz_fn)(*(void ***)comp_enum)[3])(comp_enum, 4, enum_items, &fetched) == S_FALSE);
    CHECK(fetched == 2);
    for (SIZE_T i = 0; i < fetched; i++) com_release(enum_items[i]);
    com_release(comp_enum);

    // Slot 16 & 17: PrepareForExecution & SetApplicationRunningState
    typedef HRESULT (WINAPI *prep_fn)(void *, const void *, void *);
    typedef HRESULT (WINAPI *set_run_fn)(void *, DWORD, DWORD, DWORD *);
    CHECK(((prep_fn)act_vt[16])(act_if, NULL, NULL) == S_OK);
    DWORD disp = 0;
    CHECK(((set_run_fn)act_vt[17])(act_if, 0, 3, &disp) == S_OK && disp == 5);
    CHECK(((set_run_fn)act_vt[17])(act_if, 0, 3, &disp) == S_OK && disp == 1);
    CHECK(((set_run_fn)act_vt[17])(act_if, 0, 2, &disp) == S_OK && disp == 2);
    CHECK(((set_run_fn)act_vt[17])(act_if, 0, 3, &disp) == S_OK && disp == 4);

    // Slot 20: FindComponentsByReference
    typedef HRESULT (WINAPI *find_comps_fn)(void *, DWORD, SIZE_T, void *const *, SIZE_T *, DWORD *);
    void *ref_arr[1] = { ref_demo };
    SIZE_T found_idx[1] = { 99 };
    DWORD found_disp[1] = { 0 };
    CHECK(((find_comps_fn)act_vt[20])(act_if, 0, 1, ref_arr, found_idx, found_disp) == S_OK);
    CHECK(found_disp[0] == 1 && found_idx[0] == 0);

    com_release(matched_def);
    com_release(ref_demo);
    com_release(act_if);
    com_release(actctx);

    // Verify CreateActContextInternal too
    void *actctx2 = NULL;
    CHECK(p_create_actctx_int(&act_params, &actctx2) == S_OK && actctx2 != NULL);
    com_release(actctx2);
    com_release(def_appid);
    com_release(appid_auth);
    com_release(id_auth);

    // -----------------------------------------------------------------------
    // 3. Fusion Application History: CreateHistoryReader & LookupHistoryAssembly
    // -----------------------------------------------------------------------
    const char *ini =
        "[Header]\r\n"
        "ApplicationName=DemoHistApp\r\n"
        "ExeModulePath=C:\\DemoHist\\DemoHistApp.exe\r\n"
        "NumSnapshots=1\r\n"
        "Snapshot_1=1d9a0002.00004040\r\n"
        "\r\n"
        "[1d9a0002.00004040]\r\n"
        "URTVersion=v2.0.50727\r\n"
        "NumAssemblies=1\r\n"
        "Asm_1=CoreLib,b77a5c561934e089,neutral,1.0.0.0\r\n"
        "\r\n"
        "[1d9a0002.00004040_CoreLib,b77a5c561934e089,neutral,1.0.0.0]\r\n"
        "VerAppCfg=1.1.0.0\r\n"
        "VerPubCfg=1.2.0.0\r\n"
        "VerAdminCfg=1.3.0.0\r\n";
    CHECK(write_file_bytes(hist_path, ini, (DWORD)strlen(ini)));

    void *hreader = NULL;
    CHECK(p_create_hist(NULL, &hreader) == E_INVALIDARG);
    CHECK(p_create_hist(hist_path, &hreader) == S_OK && hreader != NULL);
    void *hr_if = NULL;
    CHECK(com_qi(hreader, &kIID_IHistoryReader, &hr_if) == S_OK && hr_if != NULL);
    void **hr_vt = *(void ***)hr_if;

    typedef HRESULT (WINAPI *hr_str_fn)(void *, LPWSTR, DWORD *);
    typedef HRESULT (WINAPI *hr_date_fn)(void *, DWORD, FILETIME *);
    typedef HRESULT (WINAPI *hr_ft_str_fn)(void *, const FILETIME *, LPWSTR, DWORD *);
    typedef HRESULT (WINAPI *hr_ft_u32_fn)(void *, const FILETIME *, DWORD *);
    typedef HRESULT (WINAPI *hr_get_asm_fn)(void *, const FILETIME *, DWORD, void **);

    DWORD sz_need = 0;
    CHECK(((hr_str_fn)hr_vt[4])(hr_if, NULL, &sz_need) == (HRESULT)0x8007007a && sz_need == 12);
    WCHAR hbuf[128] = {0};
    DWORD hcap = 128;
    CHECK(((hr_str_fn)hr_vt[4])(hr_if, hbuf, &hcap) == S_OK && wcscmp(hbuf, L"DemoHistApp") == 0);

    DWORD n_act = 0;
    CHECK(((get_u32_fn)hr_vt[6])(hr_if, &n_act) == S_OK && n_act == 1);

    FILETIME ft = {0, 0};
    CHECK(((hr_date_fn)hr_vt[7])(hr_if, 0, &ft) == E_INVALIDARG);
    CHECK(((hr_date_fn)hr_vt[7])(hr_if, 1, &ft) == S_OK);
    CHECK(ft.dwHighDateTime == 0x1d9a0002 && ft.dwLowDateTime == 0x00004040);

    hcap = 128;
    CHECK(((hr_ft_str_fn)hr_vt[8])(hr_if, &ft, hbuf, &hcap) == S_OK && wcscmp(hbuf, L"v2.0.50727") == 0);
    DWORD n_asms = 0;
    CHECK(((hr_ft_u32_fn)hr_vt[9])(hr_if, &ft, &n_asms) == S_OK && n_asms == 1);

    void *hasm1 = NULL;
    CHECK(((hr_get_asm_fn)hr_vt[10])(hr_if, &ft, 1, &hasm1) == S_OK && hasm1 != NULL);
    com_release(hasm1);
    com_release(hr_if);
    com_release(hreader);

    // LookupHistoryAssembly with unaligned FILETIME and out pointer
    BYTE ft_raw[10];
    memcpy(ft_raw + 1, &ft, sizeof(ft));
    BYTE ha_raw[10];
    memset(ha_raw, 0x77, sizeof(ha_raw));
    void **u_ha = (void **)(ha_raw + 1);
    CHECK(p_lookup_hist(hist_path, (const FILETIME *)(ft_raw + 1), L"CoreLib", L"b77a5c561934e089", NULL, L"1.0.0.0", u_ha) == S_OK);
    CHECK(ha_raw[0] == 0x77 && ha_raw[9] == 0x77);
    void *hasm = NULL;
    memcpy(&hasm, u_ha, sizeof(hasm));
    CHECK(hasm != NULL);
    void *ha_if = NULL;
    CHECK(com_qi(hasm, &kIID_IHistoryAssembly, &ha_if) == S_OK && ha_if != NULL);
    void **ha_vt = *(void ***)ha_if;
    hcap = 128;
    CHECK(((hr_str_fn)ha_vt[8])(ha_if, hbuf, &hcap) == S_OK && wcscmp(hbuf, L"1.1.0.0") == 0);
    hcap = 128;
    CHECK(((hr_str_fn)ha_vt[9])(ha_if, hbuf, &hcap) == S_OK && wcscmp(hbuf, L"1.2.0.0") == 0);
    hcap = 128;
    CHECK(((hr_str_fn)ha_vt[10])(ha_if, hbuf, &hcap) == S_OK && wcscmp(hbuf, L"1.3.0.0") == 0);
    com_release(ha_if);
    com_release(hasm);

    void *missing_ha = (void *)(uintptr_t)0xbeef;
    CHECK(p_lookup_hist(hist_path, &ft, L"NoSuchLib", L"b77a5c561934e089", NULL, L"1.0.0.0", &missing_ha) == (HRESULT)0x80070490);
    CHECK(missing_ha == NULL);

    // -----------------------------------------------------------------------
    // 4. Runtime Metadata Bridges: GetMetaDataInternalInterface / FromPublic / PublicFromInternal
    // -----------------------------------------------------------------------
    void *md_int = NULL;
    CHECK(p_get_md_int(probe_image, 0, 0, &kIID_IMDInternalImport, &md_int) == E_INVALIDARG);
    CHECK(p_get_md_int(probe_image, sizeof(probe_image), 0x80000000, &kIID_IMDInternalImport, &md_int) == E_INVALIDARG);
    const BYTE junk[16] = {1, 2, 3, 4};
    CHECK(p_get_md_int(junk, sizeof(junk), 0, &kIID_IMDInternalImport, &md_int) < 0 && md_int == NULL);
    CHECK(p_get_md_int(probe_image, sizeof(probe_image), 0, &kIID_Bogus, &md_int) == E_NOINTERFACE && md_int == NULL);

    BYTE md_raw[10];
    memset(md_raw, 0x42, sizeof(md_raw));
    void **u_md = (void **)(md_raw + 1);
    CHECK(p_get_md_int(probe_image, sizeof(probe_image), 0, &kIID_IMDInternalImport, u_md) == S_OK);
    CHECK(md_raw[0] == 0x42 && md_raw[9] == 0x42);
    memcpy(&md_int, u_md, sizeof(md_int));
    CHECK(md_int != NULL);

    // Non-metadata COM object rejected by both bridges
    void *bad_out = NULL;
    CHECK(p_get_md_from_pub(&err_cb, &kIID_IMDInternalImport, &bad_out) == E_NOINTERFACE && bad_out == NULL);
    CHECK(p_get_md_from_int(&err_cb, &kIID_IMetaDataImport, &bad_out) == E_INVALIDARG && bad_out == NULL);

    // Internal -> Public (IMetaDataAssemblyImport) -> read real assembly name "Probe"
    void *asm_imp = NULL;
    CHECK(p_get_md_from_int(md_int, &kIID_IMetaDataAssemblyImport, &asm_imp) == S_OK && asm_imp != NULL);
    typedef HRESULT (WINAPI *get_asm_props_fn)(
        void *, DWORD, const void **, DWORD *, DWORD *, LPWSTR, DWORD, DWORD *, void *, DWORD *);
    WCHAR asm_name_buf[64] = {0};
    DWORD asm_name_len = 0;
    CHECK(((get_asm_props_fn)(*(void ***)asm_imp)[3])(
        asm_imp, 0x20000001, NULL, NULL, NULL, asm_name_buf, 64, &asm_name_len, NULL, NULL) == S_OK);
    CHECK(wcscmp(asm_name_buf, L"Probe") == 0);

    // Public -> Internal -> Public (IMetaDataImport & IUnknown)
    void *md_int2 = NULL;
    CHECK(p_get_md_from_pub(asm_imp, &kIID_IMDInternalImport, &md_int2) == S_OK && md_int2 != NULL);
    void *md_pub2 = NULL;
    CHECK(p_get_md_from_int(md_int2, &kIID_IMetaDataImport, &md_pub2) == S_OK && md_pub2 != NULL);
    void *md_unk = NULL;
    CHECK(p_get_md_from_int(md_int2, &kIID_IUnknown, &md_unk) == S_OK && md_unk != NULL);

    com_release(md_unk);
    com_release(md_pub2);
    com_release(md_int2);
    com_release(asm_imp);
    com_release(md_int);

    // -----------------------------------------------------------------------
    // 5. Verified IMDInternalImport vtable queries on real ECMA-335 metadata
    // -----------------------------------------------------------------------
    CHECK(sizeof(GuestHEnumInternal) == 0x38);
    CHECK(sizeof(GuestAsmMetaInternal) == 0x30);

    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    CHECK(shim);
    p_get_md_int = (get_md_internal_fn)(void *)GetProcAddress(shim, "GetMetaDataInternalInterface");
    p_get_md_from_pub = (get_md_from_pub_fn)(void *)GetProcAddress(shim, "GetMetaDataInternalInterfaceFromPublic");
    p_get_md_from_int = (get_md_from_int_fn)(void *)GetProcAddress(shim, "GetMetaDataPublicInterfaceFromInternal");
    CHECK(p_get_md_int && p_get_md_from_pub && p_get_md_from_int);
    CHECK(p_get_md_int(junk, sizeof(junk), 0, &kIID_IMDInternalImport, &md_int) < 0 && !md_int);
    void *rmd = NULL;
    CHECK(p_get_md_int(rich_md_blob, sizeof(rich_md_blob), 0, &kIID_IMDInternalImport, &rmd) == S_OK && rmd != NULL);
    void **rmd_vt = *(void ***)rmd;

    typedef ULONG (WINAPI *imd_cnt_fn)(void *, DWORD);
    typedef HRESULT (WINAPI *imd_enum_td_init_fn)(void *, GuestHEnumInternal *);
    typedef ULONG (WINAPI *imd_enum_cnt_fn)(void *, GuestHEnumInternal *);
    typedef void (WINAPI *imd_enum_reset_fn)(void *, GuestHEnumInternal *);
    typedef BYTE (WINAPI *imd_enum_next_fn)(void *, GuestHEnumInternal *, DWORD *);
    typedef void (WINAPI *imd_enum_close_fn)(void *, GuestHEnumInternal *);
    typedef HRESULT (WINAPI *imd_enum_init_fn)(void *, DWORD, DWORD, GuestHEnumInternal *);
    typedef HRESULT (WINAPI *imd_get_parent_fn)(void *, DWORD, DWORD *);
    typedef HRESULT (WINAPI *imd_scope_props_fn)(void *, LPCSTR *, GUID *);
    typedef HRESULT (WINAPI *imd_find_md_fn)(void *, DWORD, LPCSTR, const BYTE *, ULONG, DWORD *);
    typedef HRESULT (WINAPI *imd_find_param_fn)(void *, DWORD, ULONG, DWORD *);
    typedef void (WINAPI *imd_td_name_fn)(void *, DWORD, LPCSTR *, LPCSTR *);
    typedef LPCSTR (WINAPI *imd_name_ret_fn)(void *, DWORD);
    typedef LPCSTR (WINAPI *imd_name_sig_fn)(void *, DWORD, const BYTE **, ULONG *);
    typedef DWORD (WINAPI *imd_tok_ret_fn)(void *, DWORD);
    typedef HRESULT (WINAPI *imd_find_tr_fn)(void *, LPCSTR, LPCSTR, DWORD, DWORD *);
    typedef HRESULT (WINAPI *imd_td_props_fn)(void *, DWORD, DWORD *, DWORD *);
    typedef const BYTE *(WINAPI *imd_sig_ret_fn)(void *, DWORD, ULONG *);
    typedef HRESULT (WINAPI *imd_mimpl_props_fn)(void *, DWORD, ULONG *, DWORD *);
    typedef LPCSTR (WINAPI *imd_param_props_fn)(void *, DWORD, USHORT *, DWORD *);
    typedef LPCWSTR (WINAPI *imd_user_str_fn)(void *, DWORD, ULONG *, BOOL *);
    typedef HRESULT (WINAPI *imd_asm_props_fn)(
        void *, DWORD, const void **, ULONG *, ULONG *, LPCSTR *, GuestAsmMetaInternal *, DWORD *);
    typedef HRESULT (WINAPI *imd_ar_props_fn)(
        void *, DWORD, const void **, ULONG *, LPCSTR *, GuestAsmMetaInternal *, const void **, ULONG *, DWORD *);
    typedef HRESULT (WINAPI *imd_asm_scope_fn)(void *, DWORD *);
    typedef BOOL (WINAPI *imd_is_valid_fn)(void *, DWORD);
    typedef DWORD (WINAPI *imd_noarg_u32_fn)(void *);
    typedef HRESULT (WINAPI *imd_tbl_info_fn)(void *, ULONG, const void **, SIZE_T *);
    typedef HRESULT (WINAPI *imd_ver_str_fn)(void *, LPCSTR *);

    // Slot 3: GetCountWithTokenKind (TypeDef count excludes global <Module>)
    CHECK(((imd_cnt_fn)rmd_vt[3])(rmd, 0x02000000) == 1);
    CHECK(((imd_cnt_fn)rmd_vt[3])(rmd, 0x01000000) == 1);
    CHECK(((imd_cnt_fn)rmd_vt[3])(rmd, 0x04000000) == 1);
    CHECK(((imd_cnt_fn)rmd_vt[3])(rmd, 0x06000000) == 1);
    CHECK(((imd_cnt_fn)rmd_vt[3])(rmd, 0x08000000) == 1);
    CHECK(((imd_cnt_fn)rmd_vt[3])(rmd, 0x20000000) == 1);
    CHECK(((imd_cnt_fn)rmd_vt[3])(rmd, 0x23000000) == 1);

    // Slots 4..8: EnumTypeDefInit/GetCount/Reset/Next/Close
    GuestHEnumInternal he;
    memset(&he, 0, sizeof(he));
    CHECK(((imd_enum_td_init_fn)rmd_vt[4])(rmd, &he) == S_OK);
    CHECK(((imd_enum_cnt_fn)rmd_vt[5])(rmd, &he) == 1);
    DWORD td_tok = 0;
    CHECK(((imd_enum_next_fn)rmd_vt[7])(rmd, &he, &td_tok) == 1 && td_tok == 0x02000002);
    CHECK(((imd_enum_next_fn)rmd_vt[7])(rmd, &he, &td_tok) == 0);
    ((imd_enum_reset_fn)rmd_vt[6])(rmd, &he);
    CHECK(((imd_enum_next_fn)rmd_vt[7])(rmd, &he, &td_tok) == 1 && td_tok == 0x02000002);
    ((imd_enum_close_fn)rmd_vt[8])(rmd, &he);

    // Slots 16, 18, 19, 21: EnumInit/EnumNext/EnumGetCount/EnumClose on MethodDef & FieldDef
    GuestHEnumInternal hm;
    CHECK(((imd_enum_init_fn)rmd_vt[16])(rmd, 0x06000000, td_tok, &hm) == S_OK);
    CHECK(((imd_enum_cnt_fn)rmd_vt[19])(rmd, &hm) == 1);
    DWORD md_tok = 0;
    CHECK(((imd_enum_next_fn)rmd_vt[18])(rmd, &hm, &md_tok) == 1 && md_tok == 0x06000001);
    CHECK(((imd_enum_next_fn)rmd_vt[18])(rmd, &hm, &md_tok) == 0);
    ((imd_enum_close_fn)rmd_vt[21])(rmd, &hm);

    // Slot 24: GetParentToken (MethodDef -> TypeDef, Param -> MethodDef)
    DWORD par_tok = 0;
    CHECK(((imd_get_parent_fn)rmd_vt[24])(rmd, 0x06000001, &par_tok) == S_OK && par_tok == 0x02000002);
    CHECK(((imd_get_parent_fn)rmd_vt[24])(rmd, 0x08000001, &par_tok) == S_OK && par_tok == 0x06000001);

    // Slot 27: GetScopeProps
    LPCSTR mod_name = NULL;
    GUID mvid = {0};
    CHECK(((imd_scope_props_fn)rmd_vt[27])(rmd, &mod_name, &mvid) == S_OK && mod_name != NULL);
    CHECK(strcmp(mod_name, "ProbeMod.dll") == 0);
    CHECK(mvid.Data1 == 0x12345678 && mvid.Data2 == 0x9abc && mvid.Data3 == 0xdef0);

    // Slot 28 & 29: FindMethodDef & FindParamOfMethod
    const BYTE msig_expect[4] = {0x20, 0x01, 0x08, 0x08};
    DWORD found_md = 0, found_pd = 0;
    CHECK(((imd_find_md_fn)rmd_vt[28])(rmd, td_tok, "Compute", msig_expect, 4, &found_md) == S_OK && found_md == 0x06000001);
    CHECK(((imd_find_param_fn)rmd_vt[29])(rmd, found_md, 1, &found_pd) == S_OK && found_pd == 0x08000001);

    // Slot 30, 39, 55: GetNameOfTypeDef (name, ns), GetTypeDefProps, FindTypeDef
    LPCSTR td_name = NULL, td_ns = NULL;
    ((imd_td_name_fn)rmd_vt[30])(rmd, td_tok, &td_name, &td_ns);
    CHECK(td_name && strcmp(td_name, "Widget") == 0);
    CHECK(td_ns && strcmp(td_ns, "DemoNs") == 0);
    DWORD td_flags = 0, td_ext = 0;
    CHECK(((imd_td_props_fn)rmd_vt[39])(rmd, td_tok, &td_flags, &td_ext) == S_OK);
    CHECK(td_flags == 0x00100001 && td_ext == 0x01000001);
    DWORD found_td = 0;
    CHECK(((imd_find_tr_fn)rmd_vt[55])(rmd, "DemoNs", "Widget", 0, &found_td) == S_OK && found_td == td_tok);

    // Slots 33, 34, 35, 45, 46, 48, 49, 51, 58: MethodDef, FieldDef, ParamDef
    LPCSTR mname = ((imd_name_ret_fn)rmd_vt[33])(rmd, 0x06000001);
    CHECK(mname && strcmp(mname, "Compute") == 0);
    const BYTE *msig_p = NULL;
    ULONG msig_len = 0;
    LPCSTR mname2 = ((imd_name_sig_fn)rmd_vt[34])(rmd, 0x06000001, &msig_p, &msig_len);
    CHECK(mname2 && strcmp(mname2, "Compute") == 0 && msig_len == 4 && memcmp(msig_p, msig_expect, 4) == 0);
    LPCSTR fname = ((imd_name_ret_fn)rmd_vt[35])(rmd, 0x04000001);
    CHECK(fname && strcmp(fname, "Count") == 0);
    ULONG fsig_len = 0;
    const BYTE *fsig_p = ((imd_sig_ret_fn)rmd_vt[46])(rmd, 0x04000001, &fsig_len);
    CHECK(fsig_p && fsig_len == 2 && fsig_p[0] == 0x06 && fsig_p[1] == 0x08);
    CHECK(((imd_tok_ret_fn)rmd_vt[48])(rmd, 0x06000001) == 0x0086);
    ULONG mrva = 0;
    DWORD mimpl = 0;
    CHECK(((imd_mimpl_props_fn)rmd_vt[49])(rmd, 0x06000001, &mrva, &mimpl) == S_OK && mrva == 0x2050 && mimpl == 0);
    CHECK(((imd_tok_ret_fn)rmd_vt[51])(rmd, 0x04000001) == 0x0006);
    USHORT pseq = 0;
    DWORD pattr = 0;
    LPCSTR pname = ((imd_param_props_fn)rmd_vt[58])(rmd, 0x08000001, &pseq, &pattr);
    CHECK(pname && strcmp(pname, "x") == 0 && pseq == 1 && pattr == 1);

    // Slots 36, 37, 38: TypeRef (namespace, name!)
    LPCSTR tr_ns = NULL, tr_name = NULL;
    ((imd_td_name_fn)rmd_vt[36])(rmd, 0x01000001, &tr_ns, &tr_name);
    CHECK(tr_ns && strcmp(tr_ns, "System") == 0 && tr_name && strcmp(tr_name, "Object") == 0);
    CHECK(((imd_tok_ret_fn)rmd_vt[37])(rmd, 0x01000001) == 0x23000001);
    DWORD found_tr = 0;
    CHECK(((imd_find_tr_fn)rmd_vt[38])(rmd, "System", "Object", 0x23000001, &found_tr) == S_OK && found_tr == 0x01000001);

    // Slot 73: GetUserString
    ULONG us_cch = 0;
    BOOL us_80 = TRUE;
    LPCWSTR us_ptr = ((imd_user_str_fn)rmd_vt[73])(rmd, 0x70000001, &us_cch, &us_80);
    CHECK(us_ptr != NULL && us_cch == 4 && us_80 == FALSE);
    CHECK(us_ptr[0] == L'H' && us_ptr[1] == L'i' && us_ptr[2] == L'M' && us_ptr[3] == L'D');

    // Slots 76, 77, 83: GetAssemblyFromScope, GetAssemblyProps, GetAssemblyRefProps
    DWORD mda = 0;
    CHECK(((imd_asm_scope_fn)rmd_vt[83])(rmd, &mda) == S_OK && mda == 0x20000001);
    LPCSTR aname = NULL;
    ULONG hash_alg = 0;
    GuestAsmMetaInternal ameta;
    memset(&ameta, 0, sizeof(ameta));
    CHECK(((imd_asm_props_fn)rmd_vt[76])(rmd, mda, NULL, NULL, &hash_alg, &aname, &ameta, NULL) == S_OK);
    CHECK(aname && strcmp(aname, "RichProbe") == 0 && hash_alg == 0x8004);
    CHECK(ameta.major == 2 && ameta.minor == 3 && ameta.build == 4 && ameta.revision == 5);
    LPCSTR arname = NULL;
    CHECK(((imd_ar_props_fn)rmd_vt[77])(rmd, 0x23000001, NULL, NULL, &arname, NULL, NULL, NULL, NULL) == S_OK);
    CHECK(arname && strcmp(arname, "mscorlib") == 0);

    // Slots 87, 94, 98, 102, 106: IsValidToken, GetModuleFromScope, GetTableInfoWithIndex, GetVersionString, GetMetadataStreamVersion
    CHECK(((imd_is_valid_fn)rmd_vt[87])(rmd, 0x02000002) == TRUE);
    CHECK(((imd_is_valid_fn)rmd_vt[87])(rmd, 0x70000001) == TRUE);
    CHECK(((imd_is_valid_fn)rmd_vt[87])(rmd, 0x02000099) == FALSE);
    CHECK(((imd_noarg_u32_fn)rmd_vt[94])(rmd) == 0x00000001);
    const void *tbl_ptr = NULL;
    SIZE_T tbl_sz = 0;
    CHECK(((imd_tbl_info_fn)rmd_vt[98])(rmd, 45, &tbl_ptr, &tbl_sz) == S_OK && tbl_ptr != NULL && tbl_sz > 0);
    CHECK(((imd_tbl_info_fn)rmd_vt[98])(rmd, 99, &tbl_ptr, &tbl_sz) == E_INVALIDARG);
    LPCSTR ver_str = NULL;
    CHECK(((imd_ver_str_fn)rmd_vt[102])(rmd, &ver_str) == S_OK && ver_str != NULL && strcmp(ver_str, "v2.0.50727") == 0);
    CHECK(((imd_noarg_u32_fn)rmd_vt[106])(rmd) == 0x00020000);

    // Round-trip rich scope through Public -> Internal and verify queries still work
    void *rmd_pub = NULL;
    CHECK(p_get_md_from_int(rmd, &kIID_IMetaDataImport, &rmd_pub) == S_OK && rmd_pub != NULL);
    void *rmd2 = NULL;
    CHECK(p_get_md_from_pub(rmd_pub, &kIID_IMDInternalImport, &rmd2) == S_OK && rmd2 != NULL);
    CHECK(((imd_cnt_fn)(*(void ***)rmd2)[3])(rmd2, 0x02000000) == 1);
    LPCSTR td_n2 = NULL, td_ns2 = NULL;
    ((imd_td_name_fn)(*(void ***)rmd2)[30])(rmd2, 0x02000002, &td_n2, &td_ns2);
    CHECK(td_n2 && strcmp(td_n2, "Widget") == 0 && td_ns2 && strcmp(td_ns2, "DemoNs") == 0);

    com_release(rmd2);
    com_release(rmd_pub);
    com_release(rmd);
    FreeLibrary(shim);

    DeleteFileW(manifest_path);
    DeleteFileW(hist_path);
    RemoveDirectoryW(work_dir);

    puts("PASS zero_clr53");
    return 0;
}
