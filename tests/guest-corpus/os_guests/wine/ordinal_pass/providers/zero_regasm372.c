// Dynamic Win64 guest test for mscoree.dll & mscorwks.dll
// EEDllRegisterServer / EEDllUnregisterServer:
// - Verified genuine backed Win64 loaded managed PE32+ modules only
// - Microsoft Reference Source RegistrationServices.RegisterManagedType /
//   UnregisterManagedType HKCR layout (no CodeBase for flags=0)
// - LockClrVersion shim gating on mscoree vs direct mscorwks
// - Cross-API integration with GetRequestedRuntimeVersionForCLSID,
//   CLSIDFromProgID, ProgIDFromCLSID
// - Callback rejection ([ComRegisterFunction]), atomic multi-class collision
//   refusal, external registration refusal, identity-pinned unregister refusal,
//   and backing-file identity mismatch refusal.
#include "check.h"

#define HR_E_ACCESSDENIED        ((HRESULT)0x80070005L)
#define HR_E_HANDLE              ((HRESULT)0x80070006L)
#define HR_COR_E_BADIMAGEFORMAT  ((HRESULT)0x8007000BL)
#define HR_COR_E_INVALIDOP       ((HRESULT)0x80131509L)
#define HR_COR_E_NOTSUPPORTED    ((HRESULT)0x80131515L)
#define HR_COR_E_FILELOAD        ((HRESULT)0x80131621L)
#define HR_REGDB_E_CLASSNOTREG   ((HRESULT)0x80040154L)

typedef HRESULT (WINAPI *ee_reg_fn)(HMODULE);
typedef HRESULT (WINAPI *host_cb_fn)(void);
typedef HRESULT (WINAPI *lock_clr_fn)(host_cb_fn, host_cb_fn *, host_cb_fn *);
typedef HRESULT (WINAPI *real_proc_fn)(LPCSTR, FARPROC *);
typedef HRESULT (WINAPI *ver_for_clsid_fn)(const GUID *, LPWSTR, DWORD, DWORD *, INT);
typedef LONG    (WINAPI *reg_override_fn)(HKEY, HKEY);
typedef LONG    (WINAPI *reg_del_tree_fn)(HKEY, LPCWSTR);
typedef HRESULT (WINAPI *clsid_from_progid_fn)(LPCWSTR, GUID *);
typedef HRESULT (WINAPI *progid_from_clsid_fn)(const GUID *, LPWSTR *);
typedef void    (WINAPI *cotaskmemfree_fn)(void *);

static const GUID kClsidWidget = {
    0x11223344u, 0x5566u, 0x7788u, { 0x99u, 0xAAu, 0xBBu, 0xCCu, 0xDDu, 0xEEu, 0xFFu, 0x01u }
};
static const GUID kClsidGadget = {
    0x11223344u, 0x5566u, 0x7788u, { 0x99u, 0xAAu, 0xBBu, 0xCCu, 0xDDu, 0xEEu, 0xFFu, 0x02u }
};

static host_cb_fn g_begin_setup = NULL;
static host_cb_fn g_end_setup = NULL;
static unsigned g_setup_calls = 0;

static HRESULT WINAPI lock_setup_cb(void) {
    ++g_setup_calls;
    if (!g_begin_setup || !g_end_setup) return E_FAIL;
    if (g_begin_setup() != S_OK) return E_FAIL;
    return g_end_setup();
}

// ---------------------------------------------------------------------------
// Minimal ECMA-335 BSJB + PE32+ DLL builder (all 2-byte indices)
// ---------------------------------------------------------------------------

typedef struct {
    BYTE str[1536];
    DWORD str_len;
    BYTE blob[1536];
    DWORD blob_len;
    BYTE mvid[16];
    WORD asm_ver[4];
    char asm_name[64];
    char mod_name[64];

    struct { WORD scope, name, ns; } tr[16];
    DWORD tr_cnt;

    struct { DWORD flags; WORD name, ns, ext, fl, ml; } td[16];
    DWORD td_cnt;

    struct { WORD flags, name, sig; } md[32];
    DWORD md_cnt;

    struct { WORD cls, name, sig; } mr[16];
    DWORD mr_cnt;

    struct { WORD parent, ctor, val; } ca[32];
    DWORD ca_cnt;
} MdBuilder;

static WORD md_add_str(MdBuilder *b, const char *s) {
    if (!s || !s[0]) return 0;
    WORD off = (WORD)b->str_len;
    size_t n = strlen(s) + 1;
    memcpy(b->str + b->str_len, s, n);
    b->str_len += (DWORD)n;
    return off;
}

static WORD md_add_blob(MdBuilder *b, const BYTE *data, DWORD len) {
    WORD off = (WORD)b->blob_len;
    b->blob[b->blob_len++] = (BYTE)len;
    if (len > 0) {
        memcpy(b->blob + b->blob_len, data, len);
        b->blob_len += len;
    }
    return off;
}

static void md_init(MdBuilder *b, const char *asm_name, const char *mod_name,
                    WORD v0, WORD v1, WORD v2, WORD v3, const BYTE mvid[16]) {
    memset(b, 0, sizeof(*b));
    b->str[0] = 0;
    b->str_len = 1;
    b->blob[0] = 0;
    b->blob_len = 1;
    memcpy(b->mvid, mvid, 16);
    b->asm_ver[0] = v0;
    b->asm_ver[1] = v1;
    b->asm_ver[2] = v2;
    b->asm_ver[3] = v3;
    snprintf(b->asm_name, sizeof(b->asm_name), "%s", asm_name);
    snprintf(b->mod_name, sizeof(b->mod_name), "%s", mod_name);

    // TypeDef row 1: <Module>
    b->td[0].flags = 0;
    b->td[0].name = md_add_str(b, "<Module>");
    b->td[0].ns = 0;
    b->td[0].ext = 0;
    b->td[0].fl = 1;
    b->td[0].ml = 1;
    b->td_cnt = 1;
}

static WORD md_add_typeref(MdBuilder *b, const char *ns, const char *name) {
    DWORD idx = b->tr_cnt++;
    b->tr[idx].scope = (WORD)((1u << 2) | 2u); // AssemblyRef #1
    b->tr[idx].name = md_add_str(b, name);
    b->tr[idx].ns = md_add_str(b, ns);
    return (WORD)(idx + 1);
}

static WORD md_add_attr_ctor(MdBuilder *b, WORD tr_rid) {
    static const BYTE sig[3] = { 0x20, 0x00, 0x01 };
    DWORD idx = b->mr_cnt++;
    b->mr[idx].cls = (WORD)((tr_rid << 3) | 1u); // MemberRefParent: TypeRef
    b->mr[idx].name = md_add_str(b, ".ctor");
    b->mr[idx].sig = md_add_blob(b, sig, 3);
    return (WORD)(idx + 1);
}

static WORD md_add_typedef(MdBuilder *b, DWORD flags, const char *ns, const char *name, WORD base_tr) {
    DWORD idx = b->td_cnt++;
    b->td[idx].flags = flags;
    b->td[idx].name = md_add_str(b, name);
    b->td[idx].ns = md_add_str(b, ns);
    b->td[idx].ext = base_tr ? (WORD)((base_tr << 2) | 1u) : 0; // TypeDefOrRef: TypeRef
    b->td[idx].fl = 1;
    b->td[idx].ml = (WORD)(b->md_cnt + 1);
    return (WORD)(idx + 1);
}

static WORD md_add_method(MdBuilder *b, WORD flags, const char *name, const BYTE *sig, DWORD sig_len) {
    DWORD idx = b->md_cnt++;
    b->md[idx].flags = flags;
    b->md[idx].name = md_add_str(b, name);
    b->md[idx].sig = md_add_blob(b, sig, sig_len);
    return (WORD)(idx + 1);
}

static WORD md_add_default_ctor(MdBuilder *b) {
    static const BYTE sig[3] = { 0x20, 0x00, 0x01 };
    return md_add_method(b, 0x1886, ".ctor", sig, 3);
}

static void md_add_ca_str(MdBuilder *b, WORD parent_coded, WORD mr_rid, const char *text) {
    BYTE buf[128];
    DWORD len = 0;
    buf[len++] = 0x01;
    buf[len++] = 0x00;
    if (!text) {
        buf[len++] = 0xFF;
    } else {
        size_t n = strlen(text);
        buf[len++] = (BYTE)n;
        memcpy(buf + len, text, n);
        len += (DWORD)n;
    }
    buf[len++] = 0x00;
    buf[len++] = 0x00;
    DWORD idx = b->ca_cnt++;
    b->ca[idx].parent = parent_coded;
    b->ca[idx].ctor = (WORD)((mr_rid << 3) | 3u); // CustomAttributeType: MemberRef
    b->ca[idx].val = md_add_blob(b, buf, len);
}

static void md_add_ca_bool(MdBuilder *b, WORD parent_coded, WORD mr_rid, BYTE val) {
    BYTE buf[5] = { 0x01, 0x00, val ? 1 : 0, 0x00, 0x00 };
    DWORD idx = b->ca_cnt++;
    b->ca[idx].parent = parent_coded;
    b->ca[idx].ctor = (WORD)((mr_rid << 3) | 3u);
    b->ca[idx].val = md_add_blob(b, buf, 5);
}

static void md_add_ca_empty(MdBuilder *b, WORD parent_coded, WORD mr_rid) {
    BYTE buf[4] = { 0x01, 0x00, 0x00, 0x00 };
    DWORD idx = b->ca_cnt++;
    b->ca[idx].parent = parent_coded;
    b->ca[idx].ctor = (WORD)((mr_rid << 3) | 3u);
    b->ca[idx].val = md_add_blob(b, buf, 4);
}

static void wr_u16(BYTE *p, DWORD *off, WORD v) {
    memcpy(p + *off, &v, 2);
    *off += 2;
}
static void wr_u32(BYTE *p, DWORD *off, DWORD v) {
    memcpy(p + *off, &v, 4);
    *off += 4;
}
static void wr_u64(BYTE *p, DWORD *off, uint64_t v) {
    memcpy(p + *off, &v, 8);
    *off += 8;
}

static BOOL write_managed_pe64_dll(LPCWSTR path, MdBuilder *b) {
    WORD mod_name = md_add_str(b, b->mod_name);
    WORD asm_name = md_add_str(b, b->asm_name);
    WORD mscorlib = md_add_str(b, "mscorlib");

    BYTE tbl[2048];
    DWORD t = 0;
    uint64_t valid = (1ULL << 0x00) | (1ULL << 0x02) | (1ULL << 0x20) | (1ULL << 0x23);
    if (b->tr_cnt) valid |= (1ULL << 0x01);
    if (b->md_cnt) valid |= (1ULL << 0x06);
    if (b->mr_cnt) valid |= (1ULL << 0x0A);
    if (b->ca_cnt) valid |= (1ULL << 0x0C);

    wr_u32(tbl, &t, 0);
    tbl[t++] = 2; tbl[t++] = 0; tbl[t++] = 0; tbl[t++] = 1;
    wr_u64(tbl, &t, valid);
    wr_u64(tbl, &t, 0);

    wr_u32(tbl, &t, 1); // Module
    if (b->tr_cnt) wr_u32(tbl, &t, b->tr_cnt);
    wr_u32(tbl, &t, b->td_cnt);
    if (b->md_cnt) wr_u32(tbl, &t, b->md_cnt);
    if (b->mr_cnt) wr_u32(tbl, &t, b->mr_cnt);
    if (b->ca_cnt) wr_u32(tbl, &t, b->ca_cnt);
    wr_u32(tbl, &t, 1); // Assembly
    wr_u32(tbl, &t, 1); // AssemblyRef

    // Module row
    wr_u16(tbl, &t, 0);
    wr_u16(tbl, &t, mod_name);
    wr_u16(tbl, &t, 1);
    wr_u16(tbl, &t, 0);
    wr_u16(tbl, &t, 0);

    // TypeRef rows
    for (DWORD i = 0; i < b->tr_cnt; ++i) {
        wr_u16(tbl, &t, b->tr[i].scope);
        wr_u16(tbl, &t, b->tr[i].name);
        wr_u16(tbl, &t, b->tr[i].ns);
    }
    // TypeDef rows
    for (DWORD i = 0; i < b->td_cnt; ++i) {
        wr_u32(tbl, &t, b->td[i].flags);
        wr_u16(tbl, &t, b->td[i].name);
        wr_u16(tbl, &t, b->td[i].ns);
        wr_u16(tbl, &t, b->td[i].ext);
        wr_u16(tbl, &t, b->td[i].fl);
        wr_u16(tbl, &t, b->td[i].ml);
    }
    // MethodDef rows
    for (DWORD i = 0; i < b->md_cnt; ++i) {
        wr_u32(tbl, &t, 0);
        wr_u16(tbl, &t, 0);
        wr_u16(tbl, &t, b->md[i].flags);
        wr_u16(tbl, &t, b->md[i].name);
        wr_u16(tbl, &t, b->md[i].sig);
        wr_u16(tbl, &t, 1);
    }
    // MemberRef rows
    for (DWORD i = 0; i < b->mr_cnt; ++i) {
        wr_u16(tbl, &t, b->mr[i].cls);
        wr_u16(tbl, &t, b->mr[i].name);
        wr_u16(tbl, &t, b->mr[i].sig);
    }
    // CustomAttribute rows
    for (DWORD i = 0; i < b->ca_cnt; ++i) {
        wr_u16(tbl, &t, b->ca[i].parent);
        wr_u16(tbl, &t, b->ca[i].ctor);
        wr_u16(tbl, &t, b->ca[i].val);
    }
    // Assembly row
    wr_u32(tbl, &t, 0x8004);
    for (int i = 0; i < 4; ++i) wr_u16(tbl, &t, b->asm_ver[i]);
    wr_u32(tbl, &t, 0);
    wr_u16(tbl, &t, 0);
    wr_u16(tbl, &t, asm_name);
    wr_u16(tbl, &t, 0);
    // AssemblyRef row
    wr_u16(tbl, &t, 4); wr_u16(tbl, &t, 0); wr_u16(tbl, &t, 0); wr_u16(tbl, &t, 0);
    wr_u32(tbl, &t, 0);
    wr_u16(tbl, &t, 0);
    wr_u16(tbl, &t, mscorlib);
    wr_u16(tbl, &t, 0);
    wr_u16(tbl, &t, 0);

    while (t & 3) tbl[t++] = 0;
    while (b->str_len & 3) b->str[b->str_len++] = 0;
    while (b->blob_len & 3) b->blob[b->blob_len++] = 0;

    BYTE md_root[4000];
    DWORD m = 0;
    wr_u32(md_root, &m, 0x424A5342u); // BSJB
    wr_u16(md_root, &m, 1);
    wr_u16(md_root, &m, 1);
    wr_u32(md_root, &m, 0);
    wr_u32(md_root, &m, 12);
    memcpy(md_root + m, "v4.0.30319\0", 12);
    m += 12;
    wr_u16(md_root, &m, 0);
    wr_u16(md_root, &m, 4);

    DWORD off = 96; // 16 + 12 + 4 + (8+4) + (8+12) + (8+8) + (8+8)
    wr_u32(md_root, &m, off); wr_u32(md_root, &m, t);
    memcpy(md_root + m, "#~\0", 4); m += 4;
    off += t;

    wr_u32(md_root, &m, off); wr_u32(md_root, &m, b->str_len);
    memcpy(md_root + m, "#Strings\0\0\0", 12); m += 12;
    off += b->str_len;

    wr_u32(md_root, &m, off); wr_u32(md_root, &m, 16);
    memcpy(md_root + m, "#GUID\0\0", 8); m += 8;
    off += 16;

    wr_u32(md_root, &m, off); wr_u32(md_root, &m, b->blob_len);
    memcpy(md_root + m, "#Blob\0\0", 8); m += 8;
    off += b->blob_len;

    if (m != 96 || off > sizeof(md_root)) return FALSE;
    memcpy(md_root + m, tbl, t); m += t;
    memcpy(md_root + m, b->str, b->str_len); m += b->str_len;
    memcpy(md_root + m, b->mvid, 16); m += 16;
    memcpy(md_root + m, b->blob, b->blob_len); m += b->blob_len;

    // Build PE32+ DLL (512 header + 4096 .rdata = 4608 bytes)
    BYTE pe[0x1200];
    memset(pe, 0, sizeof(pe));
    IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)(void *)pe;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;

    IMAGE_NT_HEADERS64 *nt = (IMAGE_NT_HEADERS64 *)(void *)(pe + 0x80);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics =
        IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_LARGE_ADDRESS_AWARE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.ImageBase = 0x180000000ULL;
    nt->OptionalHeader.SectionAlignment = 4096;
    nt->OptionalHeader.FileAlignment = 512;
    nt->OptionalHeader.SizeOfHeaders = 512;
    nt->OptionalHeader.SizeOfImage = 8192;
    nt->OptionalHeader.SizeOfInitializedData = 4096;
    nt->OptionalHeader.Subsystem = IMAGE_SUBSYSTEM_WINDOWS_CUI;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR].VirtualAddress = 0x1000;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR].Size = 72;

    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    memcpy(sec->Name, ".rdata", 6);
    sec->VirtualAddress = 0x1000;
    sec->PointerToRawData = 0x200;
    sec->Misc.VirtualSize = 0x1000;
    sec->SizeOfRawData = 0x1000;
    sec->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;

    // IMAGE_COR20_HEADER at file offset 0x200 (RVA 0x1000)
    DWORD cor = 0x200;
    wr_u32(pe, &cor, 72);       // cb
    wr_u16(pe, &cor, 2);        // MajorRuntimeVersion
    wr_u16(pe, &cor, 5);        // MinorRuntimeVersion
    wr_u32(pe, &cor, 0x1050);   // MetaData RVA
    wr_u32(pe, &cor, m);        // MetaData Size
    wr_u32(pe, &cor, 1);        // COMIMAGE_FLAGS_ILONLY
    wr_u32(pe, &cor, 0);        // EntryPointToken

    memcpy(pe + 0x250, md_root, m);

    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(f, pe, sizeof(pe), &written, NULL);
    CloseHandle(f);
    return ok && written == sizeof(pe);
}

static BOOL hkcr_expect_sz(LPCWSTR subkey, LPCWSTR val_name, LPCWSTR expected) {
    HKEY h = NULL;
    if (RegOpenKeyExW(HKEY_CLASSES_ROOT, subkey, 0, KEY_READ, &h) != ERROR_SUCCESS) return FALSE;
    WCHAR buf[256];
    DWORD ty = 0, bytes = sizeof(buf);
    LONG rc = RegQueryValueExW(h, val_name, NULL, &ty, (BYTE *)buf, &bytes);
    RegCloseKey(h);
    return rc == ERROR_SUCCESS && ty == REG_SZ && wcscmp(buf, expected) == 0;
}

static BOOL hkcr_value_absent(LPCWSTR subkey, LPCWSTR val_name) {
    HKEY h = NULL;
    if (RegOpenKeyExW(HKEY_CLASSES_ROOT, subkey, 0, KEY_READ, &h) != ERROR_SUCCESS) return FALSE;
    DWORD ty = 0, bytes = 0;
    LONG rc = RegQueryValueExW(h, val_name, NULL, &ty, NULL, &bytes);
    RegCloseKey(h);
    return rc == ERROR_FILE_NOT_FOUND;
}

static BOOL hkcr_key_exists(LPCWSTR subkey) {
    HKEY h = NULL;
    if (RegOpenKeyExW(HKEY_CLASSES_ROOT, subkey, 0, KEY_READ, &h) != ERROR_SUCCESS) return FALSE;
    RegCloseKey(h);
    return TRUE;
}

static BOOL join_temp_path(WCHAR *dst, size_t cap, LPCWSTR dir, LPCWSTR name) {
    size_t dlen = wcslen(dir);
    size_t nlen = wcslen(name);
    if (dlen + nlen + 1 > cap) return FALSE;
    memcpy(dst, dir, dlen * sizeof(WCHAR));
    memcpy(dst + dlen, name, (nlen + 1) * sizeof(WCHAR));
    return TRUE;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE core = LoadLibraryW(L"mscorwks.dll");
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(core && is_port_builtin(core));
    CHECK(shim && is_port_builtin(shim));
    CHECK(adv && ole);

    ee_reg_fn wks_reg = (ee_reg_fn)(void *)GetProcAddress(core, "EEDllRegisterServer");
    ee_reg_fn wks_unreg = (ee_reg_fn)(void *)GetProcAddress(core, "EEDllUnregisterServer");
    ee_reg_fn ee_reg = (ee_reg_fn)(void *)GetProcAddress(shim, "EEDllRegisterServer");
    ee_reg_fn ee_unreg = (ee_reg_fn)(void *)GetProcAddress(shim, "EEDllUnregisterServer");
    lock_clr_fn lock_clr = (lock_clr_fn)(void *)GetProcAddress(shim, "LockClrVersion");
    real_proc_fn real_proc = (real_proc_fn)(void *)GetProcAddress(shim, "GetRealProcAddress");
    ver_for_clsid_fn ver_for_clsid =
        (ver_for_clsid_fn)(void *)GetProcAddress(shim, "GetRequestedRuntimeVersionForCLSID");
    reg_override_fn reg_override =
        (reg_override_fn)(void *)GetProcAddress(adv, "RegOverridePredefKey");
    reg_del_tree_fn reg_del_tree =
        (reg_del_tree_fn)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    clsid_from_progid_fn clsid_from_progid =
        (clsid_from_progid_fn)(void *)GetProcAddress(ole, "CLSIDFromProgID");
    progid_from_clsid_fn progid_from_clsid =
        (progid_from_clsid_fn)(void *)GetProcAddress(ole, "ProgIDFromCLSID");
    cotaskmemfree_fn co_free =
        (cotaskmemfree_fn)(void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(wks_reg && wks_unreg && ee_reg && ee_unreg && lock_clr && real_proc && ver_for_clsid);
    CHECK(reg_override && reg_del_tree && clsid_from_progid && progid_from_clsid && co_free);

    // Isolate HKCR inside a guest-private HKCU subtree.
    const WCHAR *kTestRoot = L"Software\\RegAsm372GuestRoot";
    reg_del_tree(HKEY_CURRENT_USER, kTestRoot);
    HKEY hkcr_root = NULL;
    CHECK(RegCreateKeyExW(
              HKEY_CURRENT_USER, kTestRoot, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkcr_root, NULL) ==
          ERROR_SUCCESS);
    CHECK(reg_override(HKEY_CLASSES_ROOT, hkcr_root) == ERROR_SUCCESS);

    // Install LockClrVersion before mscoree calls; mscorwks direct calls must NOT trigger it.
    CHECK(lock_clr(lock_setup_cb, &g_begin_setup, &g_end_setup) == S_OK);
    CHECK(g_setup_calls == 0);
    CHECK(wks_reg(NULL) == HR_E_HANDLE);
    CHECK(wks_unreg(NULL) == HR_E_HANDLE);
    CHECK(wks_reg((HMODULE)(uintptr_t)0x1001) == HR_E_HANDLE);
    CHECK(wks_reg(GetModuleHandleA("kernel32.dll")) == HR_COR_E_BADIMAGEFORMAT);
    CHECK(wks_reg(GetModuleHandleA(NULL)) == HR_COR_E_BADIMAGEFORMAT);
    CHECK(g_setup_calls == 0);

    // mscoree!EEDllRegisterServer binds the CLR shim first.
    CHECK(ee_reg(NULL) == HR_E_HANDLE);
    CHECK(g_setup_calls == 1);

    FARPROC resolved_reg = NULL, resolved_unreg = NULL;
    CHECK(real_proc("EEDllRegisterServer", &resolved_reg) == S_OK && resolved_reg != NULL);
    CHECK(real_proc("EEDllUnregisterServer", &resolved_unreg) == S_OK && resolved_unreg != NULL);
    CHECK(((ee_reg_fn)(void *)resolved_reg)(NULL) == HR_E_HANDLE);
    CHECK(((ee_reg_fn)(void *)resolved_unreg)(NULL) == HR_E_HANDLE);

    WCHAR tmp_dir[MAX_PATH];
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tmp_len > 0 && tmp_len < MAX_PATH - 64);

    WCHAR path_good[MAX_PATH], path_impostor[MAX_PATH], path_cb[MAX_PATH], path_collide[MAX_PATH];
    CHECK(join_temp_path(path_good, MAX_PATH, tmp_dir, L"regasm372_good.dll"));
    CHECK(join_temp_path(path_impostor, MAX_PATH, tmp_dir, L"regasm372_impostor.dll"));
    CHECK(join_temp_path(path_cb, MAX_PATH, tmp_dir, L"regasm372_cb.dll"));
    CHECK(join_temp_path(path_collide, MAX_PATH, tmp_dir, L"regasm372_collide.dll"));

    // Fixture A: valid managed PE32+ assembly with 2 concrete COM-visible classes
    // + skipped [ComVisible(false)], internal, and abstract classes.
    MdBuilder b;
    const BYTE mvid_a[16] = { 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,1 };
    md_init(&b, "RegAsmDemo", "regasm372_good.dll", 2, 3, 4, 5, mvid_a);
    WORD tr_obj = md_add_typeref(&b, "System", "Object");
    WORD tr_guid = md_add_typeref(&b, "System.Runtime.InteropServices", "GuidAttribute");
    WORD tr_progid = md_add_typeref(&b, "System.Runtime.InteropServices", "ProgIdAttribute");
    WORD tr_comvis = md_add_typeref(&b, "System.Runtime.InteropServices", "ComVisibleAttribute");
    WORD mr_guid = md_add_attr_ctor(&b, tr_guid);
    WORD mr_progid = md_add_attr_ctor(&b, tr_progid);
    WORD mr_comvis = md_add_attr_ctor(&b, tr_comvis);

    WORD t_widget = md_add_typedef(&b, 0x00100001u, "DemoNs", "Widget", tr_obj);
    md_add_default_ctor(&b);
    md_add_ca_str(&b, (WORD)((t_widget << 5) | 3u), mr_guid, "11223344-5566-7788-99aa-bbccddeeff01");

    WORD t_gadget = md_add_typedef(&b, 0x00100001u, "DemoNs", "Gadget", tr_obj);
    md_add_default_ctor(&b);
    md_add_ca_str(&b, (WORD)((t_gadget << 5) | 3u), mr_guid, "{11223344-5566-7788-99AA-BBCCDDEEFF02}");
    md_add_ca_str(&b, (WORD)((t_gadget << 5) | 3u), mr_progid, "Custom.Gadget.1");

    WORD t_hidden = md_add_typedef(&b, 0x00100001u, "DemoNs", "Hidden", tr_obj);
    md_add_default_ctor(&b);
    md_add_ca_bool(&b, (WORD)((t_hidden << 5) | 3u), mr_comvis, 0);

    md_add_typedef(&b, 0x00100000u, "DemoNs", "InternalOnly", tr_obj);
    md_add_default_ctor(&b);
    md_add_typedef(&b, 0x00100081u, "DemoNs", "AbstractOnly", tr_obj);
    md_add_default_ctor(&b);

    CHECK(write_managed_pe64_dll(path_good, &b));

    // Datafile mapping must be rejected (requires a genuine loaded PE image module).
    HMODULE df_mod = LoadLibraryExW(path_good, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(df_mod != NULL);
    CHECK(ee_reg(df_mod) == HR_E_HANDLE);
    CHECK(ee_unreg(df_mod) == HR_E_HANDLE);
    CHECK(FreeLibrary(df_mod));

    // Genuine loaded Win64 guest managed module.
    HMODULE mod_good = LoadLibraryW(path_good);
    CHECK(mod_good != NULL && !is_port_builtin(mod_good));

    // Positive registration via mscoree!EEDllRegisterServer.
    CHECK(ee_reg(mod_good) == S_OK);
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}", L"", L"DemoNs.Widget"));
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\InprocServer32", L"", L"mscoree.dll"));
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\InprocServer32", L"ThreadingModel", L"Both"));
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\InprocServer32", L"Class", L"DemoNs.Widget"));
    CHECK(hkcr_expect_sz(
        L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\InprocServer32",
        L"Assembly",
        L"RegAsmDemo, Version=2.3.4.5, Culture=neutral, PublicKeyToken=null"));
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\InprocServer32", L"RuntimeVersion", L"v4.0.30319"));
    CHECK(hkcr_value_absent(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\InprocServer32", L"CodeBase"));
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\InprocServer32\\2.3.4.5", L"Class", L"DemoNs.Widget"));
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\InprocServer32\\2.3.4.5", L"RuntimeVersion", L"v4.0.30319"));
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\ProgId", L"", L"DemoNs.Widget"));
    CHECK(hkcr_key_exists(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\Implemented Categories\\{62C8FE65-4EBB-45e7-B440-6E39B2CDBF29}"));
    CHECK(hkcr_expect_sz(L"DemoNs.Widget", L"", L"DemoNs.Widget"));
    CHECK(hkcr_expect_sz(L"DemoNs.Widget\\CLSID", L"", L"{11223344-5566-7788-99AA-BBCCDDEEFF01}"));
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF02}\\ProgId", L"", L"Custom.Gadget.1"));
    CHECK(hkcr_expect_sz(L"Custom.Gadget.1\\CLSID", L"", L"{11223344-5566-7788-99AA-BBCCDDEEFF02}"));
    CHECK(hkcr_expect_sz(L"Component Categories\\{62C8FE65-4EBB-45e7-B440-6E39B2CDBF29}", L"0", L".NET Category"));

    // Cross-API verification: GetRequestedRuntimeVersionForCLSID, CLSIDFromProgID, ProgIDFromCLSID.
    WCHAR ver_buf[64] = {0};
    DWORD ver_bytes = 0;
    CHECK(ver_for_clsid(&kClsidWidget, ver_buf, 64, &ver_bytes, 0) == S_OK);
    CHECK(wcscmp(ver_buf, L"v4.0.30319") == 0);
    GUID got_guid;
    memset(&got_guid, 0, sizeof(got_guid));
    CHECK(clsid_from_progid(L"DemoNs.Widget", &got_guid) == S_OK);
    CHECK(memcmp(&got_guid, &kClsidWidget, sizeof(GUID)) == 0);
    CHECK(clsid_from_progid(L"Custom.Gadget.1", &got_guid) == S_OK);
    CHECK(memcmp(&got_guid, &kClsidGadget, sizeof(GUID)) == 0);
    LPWSTR got_pid = NULL;
    CHECK(progid_from_clsid(&kClsidGadget, &got_pid) == S_OK && got_pid != NULL);
    CHECK(wcscmp(got_pid, L"Custom.Gadget.1") == 0);
    co_free(got_pid);

    // Idempotent re-register of exact same module identity succeeds.
    CHECK(wks_reg(mod_good) == S_OK);

    // Fixture B: impostor module (different file + MVID) claiming Widget's CLSID.
    const BYTE mvid_b[16] = { 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,2 };
    md_init(&b, "RegAsmDemo", "regasm372_impostor.dll", 2, 3, 4, 5, mvid_b);
    tr_obj = md_add_typeref(&b, "System", "Object");
    tr_guid = md_add_typeref(&b, "System.Runtime.InteropServices", "GuidAttribute");
    mr_guid = md_add_attr_ctor(&b, tr_guid);
    t_widget = md_add_typedef(&b, 0x00100001u, "DemoNs", "Widget", tr_obj);
    md_add_default_ctor(&b);
    md_add_ca_str(&b, (WORD)((t_widget << 5) | 3u), mr_guid, "11223344-5566-7788-99AA-BBCCDDEEFF01");
    CHECK(write_managed_pe64_dll(path_impostor, &b));

    HMODULE mod_impostor = LoadLibraryW(path_impostor);
    CHECK(mod_impostor != NULL && !is_port_builtin(mod_impostor));
    CHECK(ee_reg(mod_impostor) == HR_COR_E_INVALIDOP);
    CHECK(ee_unreg(mod_impostor) == HR_E_ACCESSDENIED);
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}\\InprocServer32", L"", L"mscoree.dll"));
    CHECK(FreeLibrary(mod_impostor));

    // Fixture C: class with [ComRegisterFunction] callback -> rejected honestly.
    const BYTE mvid_c[16] = { 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,3 };
    md_init(&b, "CbAsm", "regasm372_cb.dll", 1, 0, 0, 0, mvid_c);
    tr_obj = md_add_typeref(&b, "System", "Object");
    tr_guid = md_add_typeref(&b, "System.Runtime.InteropServices", "GuidAttribute");
    WORD tr_regfn = md_add_typeref(&b, "System.Runtime.InteropServices", "ComRegisterFunctionAttribute");
    mr_guid = md_add_attr_ctor(&b, tr_guid);
    WORD mr_regfn = md_add_attr_ctor(&b, tr_regfn);
    WORD t_cb = md_add_typedef(&b, 0x00100001u, "DemoNs", "HasCb", tr_obj);
    md_add_default_ctor(&b);
    static const BYTE cb_sig[4] = { 0x00, 0x01, 0x01, 0x0E };
    WORD m_cb = md_add_method(&b, 0x0011, "OnRegister", cb_sig, 4);
    md_add_ca_str(&b, (WORD)((t_cb << 5) | 3u), mr_guid, "11223344-5566-7788-99AA-BBCCDDEEFF09");
    md_add_ca_empty(&b, (WORD)((m_cb << 5) | 0u), mr_regfn);
    CHECK(write_managed_pe64_dll(path_cb, &b));

    HMODULE mod_cb = LoadLibraryW(path_cb);
    CHECK(mod_cb != NULL);
    CHECK(ee_reg(mod_cb) == HR_COR_E_NOTSUPPORTED);
    CHECK(!hkcr_key_exists(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF09}"));
    CHECK(FreeLibrary(mod_cb));

    // Fixture D: atomic multi-class collision against pre-existing external HKCR CLSID.
    HKEY foreign_key = NULL;
    CHECK(RegCreateKeyExW(
              HKEY_CLASSES_ROOT,
              L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF12}\\InprocServer32",
              0, NULL, 0, KEY_ALL_ACCESS, NULL, &foreign_key, NULL) == ERROR_SUCCESS);
    const WCHAR *kForeignDll = L"foreign_native.dll";
    CHECK(RegSetValueExW(
              foreign_key, L"", 0, REG_SZ,
              (const BYTE *)kForeignDll, (DWORD)((wcslen(kForeignDll) + 1) * sizeof(WCHAR))) == ERROR_SUCCESS);
    CHECK(RegCloseKey(foreign_key) == ERROR_SUCCESS);

    const BYTE mvid_d[16] = { 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,4 };
    md_init(&b, "CollideAsm", "regasm372_collide.dll", 1, 0, 0, 0, mvid_d);
    tr_obj = md_add_typeref(&b, "System", "Object");
    tr_guid = md_add_typeref(&b, "System.Runtime.InteropServices", "GuidAttribute");
    mr_guid = md_add_attr_ctor(&b, tr_guid);
    WORD t_c1 = md_add_typedef(&b, 0x00100001u, "DemoNs", "AtomicFirst", tr_obj);
    md_add_default_ctor(&b);
    md_add_ca_str(&b, (WORD)((t_c1 << 5) | 3u), mr_guid, "11223344-5566-7788-99AA-BBCCDDEEFF11");
    WORD t_c2 = md_add_typedef(&b, 0x00100001u, "DemoNs", "AtomicSecond", tr_obj);
    md_add_default_ctor(&b);
    md_add_ca_str(&b, (WORD)((t_c2 << 5) | 3u), mr_guid, "11223344-5566-7788-99AA-BBCCDDEEFF12");
    CHECK(write_managed_pe64_dll(path_collide, &b));

    HMODULE mod_collide = LoadLibraryW(path_collide);
    CHECK(mod_collide != NULL);
    CHECK(ee_reg(mod_collide) == HR_COR_E_INVALIDOP);
    CHECK(!hkcr_key_exists(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF11}"));
    CHECK(!hkcr_key_exists(L"DemoNs.AtomicFirst"));
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF12}\\InprocServer32", L"", L"foreign_native.dll"));
    // Unregister must also refuse to delete an external registration.
    CHECK(ee_unreg(mod_collide) == HR_E_ACCESSDENIED);
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF12}\\InprocServer32", L"", L"foreign_native.dll"));
    CHECK(FreeLibrary(mod_collide));

    // Positive unregistration of mod_good via mscoree!EEDllUnregisterServer.
    CHECK(ee_unreg(mod_good) == S_OK);
    CHECK(!hkcr_key_exists(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF01}"));
    CHECK(!hkcr_key_exists(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF02}"));
    CHECK(!hkcr_key_exists(L"DemoNs.Widget"));
    CHECK(!hkcr_key_exists(L"Custom.Gadget.1"));
    CHECK(ver_for_clsid(&kClsidWidget, ver_buf, 64, &ver_bytes, 0) == HR_REGDB_E_CLASSNOTREG);
    // Foreign entry and managed component category remain intact.
    CHECK(hkcr_expect_sz(L"CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF12}\\InprocServer32", L"", L"foreign_native.dll"));
    CHECK(hkcr_expect_sz(L"Component Categories\\{62C8FE65-4EBB-45e7-B440-6E39B2CDBF29}", L"0", L".NET Category"));
    // Idempotent second unregister on absent keys succeeds cleanly.
    CHECK(wks_unreg(mod_good) == S_OK);

    // Backing-file identity check: deleting or replacing the on-disk file with a new inode
    // invalidates registration for the already-loaded mod_good.
    CHECK(DeleteFileW(path_good));
    CHECK(ee_reg(mod_good) == HR_COR_E_FILELOAD);
    CHECK(ee_unreg(mod_good) == HR_COR_E_FILELOAD);
    md_init(&b, "RegAsmDemo", "regasm372_good.dll", 2, 3, 4, 5, mvid_a);
    CHECK(write_managed_pe64_dll(path_good, &b));
    CHECK(ee_reg(mod_good) == HR_COR_E_FILELOAD);
    CHECK(DeleteFileW(path_good));

    CHECK(FreeLibrary(mod_good));
    DeleteFileW(path_impostor);
    DeleteFileW(path_cb);
    DeleteFileW(path_collide);

    CHECK(reg_override(HKEY_CLASSES_ROOT, NULL) == ERROR_SUCCESS);
    CHECK(RegCloseKey(hkcr_root) == ERROR_SUCCESS);
    reg_del_tree(HKEY_CURRENT_USER, kTestRoot);

    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(core));
    CHECK(FreeLibrary(shim));
    puts("PASS zero_regasm372");
    return 0;
}
