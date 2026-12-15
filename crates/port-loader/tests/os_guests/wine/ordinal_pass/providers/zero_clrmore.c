// Dynamic Win64 guest test for CLR performance counters (mscoree.dll),
// CLR identity/policy managers, SxS isolation authorities, Fusion application
// context (mscorwks.dll).
#undef _WIN32_WINNT
#include "check.h"

typedef DWORD (WINAPI *open_ctrs_fn)(LPWSTR);
typedef DWORD (WINAPI *collect_ctrs_fn)(LPWSTR, void **, DWORD *, DWORD *);
typedef DWORD (WINAPI *close_ctrs_fn)(void);
typedef HRESULT (WINAPI *get_real_proc_fn)(LPCSTR, void **);
typedef HRESULT (WINAPI *get_clr_id_mgr_fn)(const GUID *, void **);
typedef HRESULT (WINAPI *get_id_auth_fn)(void **);
typedef HRESULT (WINAPI *get_asm_id_file_fn)(LPCWSTR, const GUID *, void **);
typedef HRESULT (WINAPI *create_app_ctx_fn)(void *, void **);
typedef HRESULT (WINAPI *create_asm_name_fn)(void **, LPCWSTR, DWORD, void *);
typedef void (WINAPI *cotask_free_fn)(void *);

typedef struct {
    DWORD TotalByteLength;
    DWORD DefinitionLength;
    DWORD HeaderLength;
    DWORD ObjectNameTitleIndex;
    DWORD ObjectNameTitle;
    DWORD ObjectHelpTitleIndex;
    DWORD ObjectHelpTitle;
    DWORD DetailLevel;
    DWORD NumCounters;
    LONG DefaultCounter;
    LONG NumInstances;
    DWORD CodePage;
    LONGLONG PerfTime;
    LONGLONG PerfFreq;
} PERF_OBJ_64;

typedef struct {
    LPCWSTR pszNamespace;
    LPCWSTR pszName;
    LPCWSTR pszValue;
} ID_ATTR;

typedef struct {
    DWORD ofsNamespace;
    DWORD ofsName;
    DWORD ofsValue;
} ID_ATTR_BLOB;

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

// Minimal guest-implemented read-only IStream to exercise callback path.
typedef struct {
    void **vtbl;
    LONG refs;
    const BYTE *data;
    size_t len;
    size_t pos;
} MemStream;

static HRESULT WINAPI mem_qi(void *self, const GUID *riid, void **out) {
    (void)riid;
    if (!out) return E_POINTER;
    *out = self;
    ((MemStream *)self)->refs++;
    return S_OK;
}
static ULONG WINAPI mem_addref(void *self) {
    return (ULONG)++((MemStream *)self)->refs;
}
static ULONG WINAPI mem_release(void *self) {
    return (ULONG)--((MemStream *)self)->refs;
}
static HRESULT WINAPI mem_read(void *self, void *buf, ULONG cb, ULONG *pcbRead) {
    MemStream *s = (MemStream *)self;
    size_t rem = (s->pos < s->len) ? (s->len - s->pos) : 0;
    size_t n = cb;
    if (n > 256) n = 256; // Force multi-chunk streaming.
    if (n > rem) n = rem;
    if (n > 0) {
        memcpy(buf, s->data + s->pos, n);
        s->pos += n;
    }
    if (pcbRead) *pcbRead = (ULONG)n;
    return S_OK;
}

static void *mem_vtbl[4] = {
    (void *)mem_qi,
    (void *)mem_addref,
    (void *)mem_release,
    (void *)mem_read,
};

static ULONG com_release(void *obj) {
    typedef ULONG (WINAPI *rel_fn)(void *);
    void **vt = *(void ***)obj;
    return ((rel_fn)vt[2])(obj);
}

static BOOL write_file_bytes(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(f, data, len, &written, NULL);
    CloseHandle(f);
    return ok && written == len;
}

static const GUID IID_ICLRAssemblyIdentityManager =
    {0x15f0a9da, 0x3ff6, 0x4393, {0x9d, 0xa9, 0xfd, 0xfd, 0x28, 0x4e, 0x69, 0x72}};
static const GUID IID_ICLRHostBindingPolicyManager =
    {0x4b3545e7, 0x1856, 0x48c9, {0xa8, 0xba, 0x24, 0xb2, 0x1a, 0x75, 0x3c, 0x09}};
static const GUID IID_IReferenceIdentity =
    {0x6eaf5ace, 0x7917, 0x4f3c, {0xb1, 0x29, 0xe0, 0x46, 0xa9, 0x70, 0x47, 0x66}};
static const GUID IID_UnknownFake =
    {0x12345678, 0x1111, 0x2222, {0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa}};

int main(void) {
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    HMODULE core = LoadLibraryW(L"mscorwks.dll");
    HMODULE fus = LoadLibraryW(L"fusion.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(shim && core && fus && ole);

    open_ctrs_fn open_ctrs = (open_ctrs_fn)(void *)GetProcAddress(shim, "OpenCtrs");
    collect_ctrs_fn collect_ctrs = (collect_ctrs_fn)(void *)GetProcAddress(shim, "CollectCtrs");
    close_ctrs_fn close_ctrs = (close_ctrs_fn)(void *)GetProcAddress(shim, "CloseCtrs");
    get_real_proc_fn get_real = (get_real_proc_fn)(void *)GetProcAddress(shim, "GetRealProcAddress");
    get_clr_id_mgr_fn get_id_mgr = (get_clr_id_mgr_fn)(void *)GetProcAddress(core, "GetCLRIdentityManager");
    get_id_auth_fn get_id_auth = (get_id_auth_fn)(void *)GetProcAddress(core, "GetIdentityAuthority");
    get_id_auth_fn get_app_auth = (get_id_auth_fn)(void *)GetProcAddress(core, "GetAppIdAuthority");
    get_asm_id_file_fn get_asm_file = (get_asm_id_file_fn)(void *)GetProcAddress(core, "GetAssemblyIdentityFromFile");
    create_app_ctx_fn create_ctx = (create_app_ctx_fn)(void *)GetProcAddress(core, "CreateApplicationContext");
    create_asm_name_fn create_name = (create_asm_name_fn)(void *)GetProcAddress(fus, "CreateAssemblyNameObject");
    cotask_free_fn cotask_free = (cotask_free_fn)(void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(open_ctrs && collect_ctrs && close_ctrs && get_real);
    CHECK(get_id_mgr && get_id_auth && get_app_auth && get_asm_file);
    CHECK(create_ctx && create_name && cotask_free);

    // Export boundary checks.
    CHECK(!GetProcAddress(core, "OpenCtrs"));
    CHECK(!GetProcAddress(shim, "GetCLRIdentityManager"));
    void *real_mgr_fn = NULL;
    CHECK(get_real("GetCLRIdentityManager", &real_mgr_fn) == S_OK && real_mgr_fn != NULL);

    // -----------------------------------------------------------------------
    // 1. mscoree.dll!OpenCtrs / CollectCtrs / CloseCtrs
    // -----------------------------------------------------------------------
    BYTE perf_buf[256];
    void *p = perf_buf;
    DWORD cb = sizeof(perf_buf), nobjs = 9;
    CHECK(collect_ctrs(NULL, &p, &cb, &nobjs) == ERROR_SUCCESS && cb == 0 && nobjs == 0);
    CHECK(open_ctrs(NULL) == ERROR_SUCCESS);

    CHECK(collect_ctrs(NULL, NULL, &cb, &nobjs) == ERROR_INVALID_PARAMETER);
    CHECK(collect_ctrs(NULL, &p, &cb, &cb) == ERROR_INVALID_PARAMETER);
    cb = 32; nobjs = 5;
    CHECK(collect_ctrs(L"Global", &p, &cb, &nobjs) == ERROR_MORE_DATA && cb == 0 && nobjs == 0);

    // Unaligned output pointers.
    BYTE unaligned_out[20];
    memset(unaligned_out, 0x5a, sizeof(unaligned_out));
    void **u_ptr = (void **)(unaligned_out + 1);
    DWORD *u_cb = (DWORD *)(unaligned_out + 10);
    DWORD *u_objs = (DWORD *)(unaligned_out + 15);
    void *start_p = perf_buf + 3;
    DWORD cap = 250, zero = 0;
    memcpy(u_ptr, &start_p, sizeof(void *));
    memcpy(u_cb, &cap, sizeof(DWORD));
    memcpy(u_objs, &zero, sizeof(DWORD));
    CHECK(collect_ctrs(L"Global", u_ptr, u_cb, u_objs) == ERROR_SUCCESS);
    DWORD out_cb = 0, out_objs = 0;
    void *end_p = NULL;
    memcpy(&end_p, u_ptr, sizeof(void *));
    memcpy(&out_cb, u_cb, sizeof(DWORD));
    memcpy(&out_objs, u_objs, sizeof(DWORD));
    CHECK(out_cb == 200 && out_objs == 1 && end_p == (BYTE *)start_p + 200);
    CHECK(unaligned_out[0] == 0x5a && unaligned_out[9] == 0x5a && unaligned_out[14] == 0x5a && unaligned_out[19] == 0x5a);
    PERF_OBJ_64 hdr;
    memcpy(&hdr, start_p, sizeof(hdr));
    CHECK(hdr.TotalByteLength == 200 && hdr.HeaderLength == 64 && hdr.NumCounters == 3 && hdr.PerfFreq > 0);

    p = perf_buf; cb = sizeof(perf_buf); nobjs = 7;
    CHECK(collect_ctrs(L"Foreign \\\\SERVER", &p, &cb, &nobjs) == ERROR_SUCCESS && cb == 0 && nobjs == 0);
    CHECK(close_ctrs() == ERROR_SUCCESS);

    // -----------------------------------------------------------------------
    // 2. mscorwks.dll!GetCLRIdentityManager (IdentityManager + PolicyManager)
    // -----------------------------------------------------------------------
    CHECK(get_id_mgr(&IID_ICLRAssemblyIdentityManager, NULL) == E_POINTER);
    void *bad_mgr = (void *)(uintptr_t)0xdead;
    CHECK(get_id_mgr(&IID_UnknownFake, &bad_mgr) == E_NOINTERFACE && bad_mgr == NULL);

    void *id_mgr = NULL;
    CHECK(get_id_mgr(&IID_ICLRAssemblyIdentityManager, &id_mgr) == S_OK && id_mgr != NULL);
    void **id_vt = *(void ***)id_mgr;

    WCHAR temp_dir[MAX_PATH], probe_path[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);
    swprintf(probe_path, MAX_PATH, L"%lszero_clrmore_probe.dll", temp_dir);
    CHECK(write_file_bytes(probe_path, probe_image, sizeof(probe_image)));

    typedef HRESULT (WINAPI *get_bind_file_fn)(void *, LPCWSTR, DWORD, LPWSTR, DWORD *);
    typedef HRESULT (WINAPI *get_bind_stream_fn)(void *, void *, DWORD, LPWSTR, DWORD *);
    typedef HRESULT (WINAPI *get_ref_list_fn)(void *, const LPCWSTR *, DWORD, void **);
    typedef HRESULT (WINAPI *get_probing_fn)(void *, DWORD, DWORD, LPCWSTR, void **);
    typedef HRESULT (WINAPI *is_strong_fn)(void *, LPCWSTR, BOOL *);

    DWORD bind_cch = 0;
    CHECK(((get_bind_file_fn)id_vt[4])(id_mgr, probe_path, 0, NULL, &bind_cch) == (HRESULT)0x8007007a);
    CHECK(bind_cch > 10 && bind_cch < 256);
    WCHAR bind_buf[256] = {0};
    DWORD cap_cch = 256;
    CHECK(((get_bind_file_fn)id_vt[4])(id_mgr, probe_path, 0, bind_buf, &cap_cch) == S_OK);
    CHECK(wcsncmp(bind_buf, L"Probe, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null", 60) == 0);

    // Guest IStream callback path via GetBindingIdentityFromStream.
    MemStream ms = { mem_vtbl, 1, probe_image, sizeof(probe_image), 0 };
    WCHAR stream_buf[256] = {0};
    DWORD stream_cch = 256;
    CHECK(((get_bind_stream_fn)id_vt[5])(id_mgr, &ms, 0, stream_buf, &stream_cch) == S_OK);
    CHECK(wcscmp(stream_buf, bind_buf) == 0 && ms.refs == 1);

    // Reference list + IsStringAssemblyReferenceInList + IsAssemblyReferenceInList.
    LPCWSTR refs_arr[1] = { L"Probe, Version=1.0.0.0" };
    void *ref_list = NULL;
    CHECK(((get_ref_list_fn)id_vt[3])(id_mgr, refs_arr, 1, &ref_list) == S_OK && ref_list != NULL);
    void **rl_vt = *(void ***)ref_list;
    typedef HRESULT (WINAPI *is_str_in_fn)(void *, LPCWSTR);
    typedef HRESULT (WINAPI *is_name_in_fn)(void *, void *);
    CHECK(((is_str_in_fn)rl_vt[3])(ref_list, L"Probe, Version=1.0.0.0, Culture=neutral") == S_OK);
    CHECK(((is_str_in_fn)rl_vt[3])(ref_list, L"Other, Version=1.0.0.0") == S_FALSE);

    void *asm_name = NULL;
    CHECK(create_name(&asm_name, L"Probe, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null", 1, NULL) == S_OK);
    CHECK(((is_name_in_fn)rl_vt[4])(ref_list, asm_name) == S_OK);
    com_release(ref_list);

    // GetProbingAssembliesFromReference + IsStronglyNamed.
    const WCHAR *strong_id = L"LibZ, Version=1.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089";
    BOOL is_strong = FALSE;
    CHECK(((is_strong_fn)id_vt[9])(id_mgr, strong_id, &is_strong) == S_OK && is_strong == TRUE);
    CHECK(((is_strong_fn)id_vt[9])(id_mgr, bind_buf, &is_strong) == S_OK && is_strong == FALSE);

    void *probe_enum = NULL;
    CHECK(((get_probing_fn)id_vt[8])(id_mgr, 0x8664, 0, strong_id, &probe_enum) == S_OK && probe_enum != NULL);
    void **pe_vt = *(void ***)probe_enum;
    typedef HRESULT (WINAPI *enum_get_fn)(void *, DWORD, LPWSTR, DWORD *);
    WCHAR pbuf[256];
    DWORD pcch = 256;
    CHECK(((enum_get_fn)pe_vt[3])(probe_enum, 0, pbuf, &pcch) == S_OK && wcsstr(pbuf, L"AMD64") != NULL);
    pcch = 256;
    CHECK(((enum_get_fn)pe_vt[3])(probe_enum, 1, pbuf, &pcch) == S_OK && wcsstr(pbuf, L"MSIL") != NULL);
    pcch = 256;
    CHECK(((enum_get_fn)pe_vt[3])(probe_enum, 2, pbuf, &pcch) == S_OK && wcsstr(pbuf, L"processorArchitecture") == NULL);
    pcch = 256;
    CHECK(((enum_get_fn)pe_vt[3])(probe_enum, 3, pbuf, &pcch) == (HRESULT)0x80070103);
    com_release(probe_enum);
    com_release(id_mgr);

    // ICLRHostBindingPolicyManager: Modify (DEFAULT + CHAIN + REMOVE) and EvaluatePolicy.
    void *pol_mgr = NULL;
    CHECK(get_id_mgr(&IID_ICLRHostBindingPolicyManager, &pol_mgr) == S_OK && pol_mgr != NULL);
    void **pm_vt = *(void ***)pol_mgr;
    typedef HRESULT (WINAPI *mod_pol_fn)(void *, LPCWSTR, LPCWSTR, const BYTE *, DWORD, DWORD, BYTE *, DWORD *);
    typedef HRESULT (WINAPI *eval_pol_fn)(void *, LPCWSTR, const BYTE *, DWORD, LPWSTR, DWORD *, DWORD *);

    const WCHAR *v1 = L"Demo, Version=1.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089";
    const WCHAR *v2 = L"Demo, Version=2.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089";
    const WCHAR *v3 = L"Demo, Version=3.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089";
    BYTE xml1[1024], xml2[1024], xml3[1024];
    DWORD xlen1 = sizeof(xml1), xlen2 = sizeof(xml2), xlen3 = sizeof(xml3);
    CHECK(((mod_pol_fn)pm_vt[3])(pol_mgr, v1, v2, NULL, 0, 0, xml1, &xlen1) == S_OK && xlen1 > 0);
    CHECK(((mod_pol_fn)pm_vt[3])(pol_mgr, v2, v3, xml1, xlen1, 1, xml2, &xlen2) == S_OK && xlen2 > 0);

    WCHAR post[256];
    DWORD post_cch = 256, level = 0;
    CHECK(((eval_pol_fn)pm_vt[4])(pol_mgr, v1, xml2, xlen2, post, &post_cch, &level) == S_OK);
    CHECK(level == 4 && wcscmp(post, v3) == 0);

    CHECK(((mod_pol_fn)pm_vt[3])(pol_mgr, v1, NULL, xml2, xlen2, 2, xml3, &xlen3) == S_OK);
    post_cch = 256; level = 99;
    CHECK(((eval_pol_fn)pm_vt[4])(pol_mgr, v1, xml3, xlen3, post, &post_cch, &level) == S_OK);
    CHECK(level == 0 && wcscmp(post, v1) == 0);
    com_release(pol_mgr);

    // -----------------------------------------------------------------------
    // 3. mscorwks.dll!GetIdentityAuthority + GetAppIdAuthority + GetAssemblyIdentityFromFile
    // -----------------------------------------------------------------------
    CHECK(get_id_auth(NULL) == E_POINTER);
    CHECK(get_app_auth(NULL) == E_POINTER);

    void *id_auth = NULL, *app_auth = NULL;
    CHECK(get_id_auth(&id_auth) == S_OK && id_auth != NULL);
    CHECK(get_app_auth(&app_auth) == S_OK && app_auth != NULL);
    void **ia_vt = *(void ***)id_auth;

    typedef HRESULT (WINAPI *text_to_id_fn)(void *, DWORD, LPCWSTR, void **);
    typedef HRESULT (WINAPI *id_to_text_fn)(void *, DWORD, void *, LPWSTR *);
    typedef HRESULT (WINAPI *id_to_buf_fn)(void *, DWORD, void *, SIZE_T, LPWSTR, SIZE_T *);
    typedef HRESULT (WINAPI *id_match_fn)(void *, DWORD, void *, void *, BOOL *);
    typedef HRESULT (WINAPI *id_hash_fn)(void *, DWORD, void *, ULONGLONG *);
    typedef HRESULT (WINAPI *id_buflen_fn)(void *, DWORD, void *, SIZE_T *);

    // Negative: unknown attribute in null namespace rejected without flag 0x1.
    void *bad_def = NULL;
    CHECK(((text_to_id_fn)ia_vt[3])(id_auth, 0, L"Foo, UnknownAttr=1", &bad_def) == E_INVALIDARG);

    void *def_id = NULL, *ref_id = NULL;
    // Flag 0x2 = MAKE_READONLY.
    CHECK(((text_to_id_fn)ia_vt[3])(id_auth, 2, v1, &def_id) == S_OK && def_id != NULL);
    CHECK(((text_to_id_fn)ia_vt[4])(id_auth, 0, L"Demo, Version=1.0.0.0", &ref_id) == S_OK && ref_id != NULL);

    void **def_vt = *(void ***)def_id;
    typedef HRESULT (WINAPI *get_attr_fn)(void *, LPCWSTR, LPCWSTR, LPWSTR *);
    typedef HRESULT (WINAPI *set_attr_fn)(void *, LPCWSTR, LPCWSTR, LPCWSTR);
    typedef HRESULT (WINAPI *enum_attr_fn)(void *, void **);
    typedef HRESULT (WINAPI *clone_id_fn)(void *, SIZE_T, const ID_ATTR *, void **);

    CHECK(((set_attr_fn)def_vt[4])(def_id, NULL, L"Version", L"9.0.0.0") == E_ACCESSDENIED);
    ID_ATTR delta = { NULL, L"Version", L"2.0.0.0" };
    void *cloned_def = NULL;
    CHECK(((clone_id_fn)def_vt[6])(def_id, 1, &delta, &cloned_def) == S_OK && cloned_def != NULL);
    LPWSTR ver_out = NULL;
    CHECK(((get_attr_fn)(*(void ***)cloned_def)[3])(cloned_def, NULL, L"Version", &ver_out) == S_OK);
    CHECK(ver_out && wcscmp(ver_out, L"2.0.0.0") == 0);
    cotask_free(ver_out);
    com_release(cloned_def);

    BOOL matched = FALSE;
    CHECK(((id_match_fn)ia_vt[13])(id_auth, 0, def_id, ref_id, &matched) == S_OK && matched == TRUE);
    CHECK(((id_match_fn)ia_vt[13])(id_auth, 1, def_id, ref_id, &matched) == S_OK && matched == FALSE);

    SIZE_T req_cch = 0, got_cch = 0;
    CHECK(((id_buflen_fn)ia_vt[21])(id_auth, 0, def_id, &req_cch) == S_OK && req_cch > 10);
    WCHAR fmt_buf[256];
    CHECK(((id_to_buf_fn)ia_vt[6])(id_auth, 0, def_id, 256, fmt_buf, &got_cch) == S_OK && got_cch == req_cch);
    LPWSTR alloc_txt = NULL;
    CHECK(((id_to_text_fn)ia_vt[5])(id_auth, 0, def_id, &alloc_txt) == S_OK && wcscmp(alloc_txt, fmt_buf) == 0);
    cotask_free(alloc_txt);

    ULONGLONG h_full = 0, h_nover = 0;
    CHECK(((id_hash_fn)ia_vt[16])(id_auth, 0, def_id, &h_full) == S_OK && h_full != 0);
    CHECK(((id_hash_fn)ia_vt[16])(id_auth, 1, def_id, &h_nover) == S_OK && h_nover != h_full);

    // EnumAttributes -> CurrentSize + CurrentIntoBuffer.
    void *attr_enum = NULL;
    CHECK(((enum_attr_fn)def_vt[5])(def_id, &attr_enum) == S_OK && attr_enum != NULL);
    void **ae_vt = *(void ***)attr_enum;
    typedef HRESULT (WINAPI *cur_size_fn)(void *, SIZE_T *);
    typedef HRESULT (WINAPI *cur_buf_fn)(void *, SIZE_T, BYTE *, SIZE_T *);
    SIZE_T blob_req = 0, blob_used = 0;
    CHECK(((cur_size_fn)ae_vt[8])(attr_enum, &blob_req) == S_OK && blob_req > sizeof(ID_ATTR_BLOB));
    BYTE blob_mem[256];
    CHECK(blob_req <= sizeof(blob_mem));
    CHECK(((cur_buf_fn)ae_vt[4])(attr_enum, sizeof(blob_mem), blob_mem, &blob_used) == S_OK && blob_used == blob_req);
    com_release(attr_enum);
    com_release(def_id);
    com_release(ref_id);
    com_release(id_auth);

    // IAppIdAuthority.
    void **aa_vt = *(void ***)app_auth;
    void *app_def = NULL, *app_ref = NULL;
    const WCHAR *app_d = L"https://host/a.app#A.app, Version=1.0.0.0/A.exe, Version=1.0.0.0";
    const WCHAR *app_r = L"A.app, Version=1.0.0.0/A.exe, Version=1.0.0.0";
    CHECK(((text_to_id_fn)aa_vt[3])(app_auth, 0, app_d, &app_def) == S_OK && app_def != NULL);
    CHECK(((text_to_id_fn)aa_vt[4])(app_auth, 0, app_r, &app_ref) == S_OK && app_ref != NULL);
    matched = FALSE;
    CHECK(((id_match_fn)aa_vt[11])(app_auth, 0, app_def, app_ref, &matched) == S_OK && matched == TRUE);

    void *path_enum = NULL;
    typedef HRESULT (WINAPI *enum_path_fn)(void *, void **);
    typedef HRESULT (WINAPI *enum_ids_next_fn)(void *, SIZE_T, void **, SIZE_T *);
    CHECK(((enum_path_fn)(*(void ***)app_def)[7])(app_def, &path_enum) == S_OK && path_enum != NULL);
    void *path_items[2] = {0, 0};
    SIZE_T path_n = 0;
    CHECK(((enum_ids_next_fn)(*(void ***)path_enum)[3])(path_enum, 2, path_items, &path_n) == S_OK && path_n == 2);
    com_release(path_items[0]);
    com_release(path_items[1]);
    com_release(path_enum);
    com_release(app_def);
    com_release(app_ref);
    com_release(app_auth);

    // GetAssemblyIdentityFromFile with IID_IReferenceIdentity.
    void *file_ref_id = NULL;
    CHECK(get_asm_file(probe_path, &IID_IReferenceIdentity, &file_ref_id) == S_OK && file_ref_id != NULL);
    LPWSTR file_name_attr = NULL;
    CHECK(((get_attr_fn)(*(void ***)file_ref_id)[3])(file_ref_id, NULL, L"Name", &file_name_attr) == S_OK);
    CHECK(file_name_attr && wcscmp(file_name_attr, L"Probe") == 0);
    cotask_free(file_name_attr);
    com_release(file_ref_id);

    // -----------------------------------------------------------------------
    // 4. mscorwks.dll!CreateApplicationContext (IApplicationContext)
    // -----------------------------------------------------------------------
    CHECK(create_ctx(NULL, NULL) == E_POINTER);
    void *ctx = NULL;
    CHECK(create_ctx(asm_name, &ctx) == S_OK && ctx != NULL);
    void **ctx_vt = *(void ***)ctx;
    typedef HRESULT (WINAPI *ctx_get_name_fn)(void *, void **);
    typedef HRESULT (WINAPI *ctx_set_fn)(void *, LPCWSTR, const void *, DWORD, DWORD);
    typedef HRESULT (WINAPI *ctx_get_fn)(void *, LPCWSTR, void *, DWORD *, DWORD);
    typedef HRESULT (WINAPI *ctx_dyn_fn)(void *, LPWSTR, DWORD *);

    void *got_name = NULL;
    CHECK(((ctx_get_name_fn)ctx_vt[4])(ctx, &got_name) == S_OK && got_name == asm_name);
    com_release(got_name);

    DWORD missing_cb = 16;
    CHECK(((ctx_get_fn)ctx_vt[6])(ctx, L"NO_SUCH_KEY", perf_buf, &missing_cb, 0) == (HRESULT)0x80070490);

    ctx_dyn_fn cache_dir = (ctx_dyn_fn)ctx_vt[8];
    DWORD count = 0;
    CHECK(cache_dir(ctx, NULL, NULL) == E_INVALIDARG);
    CHECK(cache_dir(ctx, NULL, &count) == (HRESULT)0x80070490);
    const WCHAR cache_base[] = L"C:\\ZeroClrCache\\";
    CHECK(((ctx_set_fn)ctx_vt[5])(ctx, L"CACHE_BASE", cache_base, sizeof(cache_base), 0) == S_OK);
    CHECK(cache_dir(ctx, NULL, &count) == (HRESULT)0x80070490);
    const WCHAR *dyn_base = L"C:\\ZeroClrDyn";
    const WCHAR *app_nm = L"DemoSvc";
    CHECK(((ctx_set_fn)ctx_vt[5])(ctx, L"DYNAMIC_BASE", dyn_base, (DWORD)((wcslen(dyn_base) + 1) * 2), 0) == S_OK);
    CHECK(((ctx_set_fn)ctx_vt[5])(ctx, L"APP_NAME", app_nm, (DWORD)((wcslen(app_nm) + 1) * 2), 0) == S_OK);
    WCHAR dyn_out[128] = {0};
    DWORD dyn_cch = 128;
    CHECK(((ctx_dyn_fn)ctx_vt[7])(ctx, dyn_out, &dyn_cch) == S_OK);
    CHECK(wcscmp(dyn_out, L"C:\\ZeroClrDyn\\DemoSvc") == 0);

    const WCHAR expected[] = L"C:\\ZeroClrCache\\DemoSvc";
    const DWORD need = sizeof(expected) / sizeof(WCHAR);
    BYTE odd[sizeof(expected) + 2];
    memset(odd, 0x6d, sizeof(odd));
    count = 0;
    CHECK(cache_dir(ctx, NULL, &count) == (HRESULT)0x8007007a && count == need);
    count--;
    CHECK(cache_dir(ctx, (LPWSTR)(odd + 1), &count) == (HRESULT)0x8007007a && count == need);
    CHECK(odd[1] == 0x6d);
    CHECK(cache_dir(ctx, (LPWSTR)(odd + 1), &count) == S_OK);
    CHECK(!memcmp(odd + 1, expected, sizeof(expected)));
    CHECK(odd[0] == 0x6d && odd[sizeof(odd) - 1] == 0x6d);
    DWORD cache_bytes = sizeof(dyn_out);
    CHECK(((ctx_get_fn)ctx_vt[6])(ctx, L"__FUSION_APP_CACHE_DIRECTORY__", dyn_out, &cache_bytes, 0) == S_OK);
    CHECK(cache_bytes == sizeof(expected) && !memcmp(dyn_out, expected, sizeof(expected)));

    CHECK(((ctx_set_fn)ctx_vt[5])(ctx, L"IFACE_PROP", asm_name, sizeof(void *), 1) == S_OK);
    void *got_iface = NULL;
    DWORD if_cb = sizeof(void *);
    CHECK(((ctx_get_fn)ctx_vt[6])(ctx, L"IFACE_PROP", &got_iface, &if_cb, 1) == S_OK && got_iface == asm_name);
    com_release(got_iface);
    com_release(ctx);
    com_release(asm_name);

    DeleteFileW(probe_path);

    puts("PASS zero_clrmore");
    return 0;
}
