// Isolated Win64 guest test for mscorwks.dll legacy NGen Zapper APIs:
// - LegacyNGenCreateZapper
// - LegacyNGenFreeZapper
// - LegacyNGenTryEnumerateFusionCache
#include "check.h"

typedef HRESULT (WINAPI *create_zapper_fn)(HANDLE *, const void *);
typedef HRESULT (WINAPI *free_zapper_fn)(HANDLE);
typedef HRESULT (WINAPI *try_enum_fn)(HANDLE, LPCWSTR, UCHAR, UCHAR);

typedef struct {
    DWORD dwSize;
    BYTE reserved[0x34];
} NGenOptions573;

typedef struct {
    DWORD hash1;
    DWORD hash2;
    DWORD idx;
    WORD ver[4];
} NgenDepBlob573;

static const WCHAR kIndexRoot[] =
    L"Software\\Microsoft\\Fusion\\NativeImagesIndex\\v2.0.50727_64";
static const WCHAR kConfigStr[] = L"52";

static DWORD hash_string_ci(LPCWSTR s, DWORD h) {
    while (*s) {
        WCHAR c = *s++;
        if (c >= L'A' && c <= L'Z') c = (WCHAR)(c + 0x20);
        h = h * 0x1003fu + (DWORD)c;
    }
    return h;
}

static void compute_hashes(LPCWSTR name, const WORD ver[4], LPCWSTR cfg,
                           DWORD *out_h1, DWORD *out_ni_h2, DWORD *out_il_h2) {
    DWORD h1_raw = hash_string_ci(name, 0);
    DWORD h2 = h1_raw;
    for (int i = 0; i < 4; ++i) {
        h2 = h2 * 0x1003fu + (DWORD)(ver[i] & 0xffu);
        h2 = h2 * 0x1003fu + (DWORD)((ver[i] >> 8) & 0xffu);
    }
    *out_h1 = h1_raw % 0x7fffffffu;
    *out_il_h2 = h2 % 0x7fffffffu;
    if (cfg && *cfg) h2 = hash_string_ci(cfg, h2);
    *out_ni_h2 = h2 % 0x7fffffffu;
}

static void bin_to_hex_lower(const BYTE *src, DWORD len, WCHAR *dst) {
    static const WCHAR hex[] = L"0123456789abcdef";
    for (DWORD i = 0; i < len; ++i) {
        dst[i * 2] = hex[(src[i] >> 4) & 0xf];
        dst[i * 2 + 1] = hex[src[i] & 0xf];
    }
    dst[len * 2] = 0;
}

static BOOL ensure_dir_tree(LPCWSTR dir) {
    WCHAR buf[MAX_PATH];
    size_t len = wcslen(dir);
    if (len == 0 || len >= MAX_PATH) return FALSE;
    memcpy(buf, dir, (len + 1) * sizeof(WCHAR));
    for (size_t i = 0; i < len; ++i) {
        if (buf[i] == L'\\' && i > 2) {
            buf[i] = 0;
            if (!CreateDirectoryW(buf, NULL) && GetLastError() != ERROR_ALREADY_EXISTS)
                return FALSE;
            buf[i] = L'\\';
        }
    }
    return CreateDirectoryW(buf, NULL) || GetLastError() == ERROR_ALREADY_EXISTS;
}

static BOOL write_file_bytes(LPCWSTR path, const void *data, DWORD len) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_NEW,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = (len == 0) ? TRUE : WriteFile(f, data, len, &written, NULL);
    CloseHandle(f);
    return ok && written == len;
}

static BOOL file_exists(LPCWSTR path) {
    DWORD attr = GetFileAttributesW(path);
    return attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY) == 0;
}

static BOOL reg_set_dword(HKEY key, LPCWSTR name, DWORD val) {
    return RegSetValueExW(key, name, 0, REG_DWORD, (const BYTE *)&val,
                          sizeof(val)) == ERROR_SUCCESS;
}

static BOOL reg_set_sz(HKEY key, LPCWSTR name, LPCWSTR val) {
    DWORD cb = (DWORD)((wcslen(val) + 1) * sizeof(WCHAR));
    return RegSetValueExW(key, name, 0, REG_SZ, (const BYTE *)val, cb) == ERROR_SUCCESS;
}

static BOOL reg_set_bin(HKEY key, LPCWSTR name, const void *data, DWORD cb) {
    return RegSetValueExW(key, name, 0, REG_BINARY, (const BYTE *)data, cb) == ERROR_SUCCESS;
}

static BOOL seed_entry(HKEY ni_parent, HKEY il_parent, LPCWSTR zap_dir,
                       LPCWSTR name, const WORD ver[4], DWORD idx,
                       const BYTE mvid[16], WCHAR out_manifest[MAX_PATH],
                       WCHAR out_mvid_dir[MAX_PATH], WCHAR out_asm_dir[MAX_PATH]) {
    DWORD h1 = 0, ni_h2 = 0, il_h2 = 0;
    compute_hashes(name, ver, kConfigStr, &h1, &ni_h2, &il_h2);

    WCHAR display[128];
    swprintf(display, 128, L"%ls,%u.%u.%u.%u,,", name, ver[0], ver[1], ver[2], ver[3]);

    WCHAR ni_sub[96];
    swprintf(ni_sub, 96, L"NI\\%lx\\%lx\\%lx", h1, ni_h2, idx);
    HKEY ni_key = NULL;
    if (RegCreateKeyExW(ni_parent, ni_sub, 0, NULL, 0, KEY_ALL_ACCESS,
                        NULL, &ni_key, NULL) != ERROR_SUCCESS)
        return FALSE;

    NgenDepBlob573 dep;
    dep.hash1 = h1;
    dep.hash2 = il_h2;
    dep.idx = idx;
    for (int i = 0; i < 4; ++i) dep.ver[i] = ver[i];

    BOOL ok = reg_set_sz(ni_key, L"DisplayName", display) &&
              reg_set_dword(ni_key, L"ConfigMask", 0) &&
              reg_set_sz(ni_key, L"ConfigString", kConfigStr) &&
              reg_set_bin(ni_key, L"MVID", mvid, 16) &&
              reg_set_dword(ni_key, L"Status", 0) &&
              reg_set_bin(ni_key, L"ILDependencies", &dep, sizeof(dep));
    RegCloseKey(ni_key);
    if (!ok) return FALSE;

    if (il_parent) {
        WCHAR il_sub[96];
        swprintf(il_sub, 96, L"IL\\%lx\\%lx\\%lx", h1, il_h2, idx);
        HKEY il_key = NULL;
        if (RegCreateKeyExW(il_parent, il_sub, 0, NULL, 0, KEY_ALL_ACCESS,
                            NULL, &il_key, NULL) != ERROR_SUCCESS)
            return FALSE;
        BYTE sig[24];
        memset(sig, 0, sizeof(sig));
        memcpy(sig, mvid, 16);
        BYTE mod_time[8] = {0};
        ok = reg_set_sz(il_key, L"DisplayName", display) &&
             reg_set_dword(il_key, L"Status", 0) &&
             reg_set_bin(il_key, L"SIG", sig, sizeof(sig)) &&
             reg_set_bin(il_key, L"LastModTime", mod_time, sizeof(mod_time));
        RegCloseKey(il_key);
        if (!ok) return FALSE;
    }

    WCHAR mvid_hex[33];
    bin_to_hex_lower(mvid, 16, mvid_hex);
    swprintf(out_asm_dir, MAX_PATH, L"%ls\\%ls", zap_dir, name);
    swprintf(out_mvid_dir, MAX_PATH, L"%ls\\%ls", out_asm_dir, mvid_hex);
    swprintf(out_manifest, MAX_PATH, L"%ls\\%ls.ni.dll", out_mvid_dir, name);
    if (!ensure_dir_tree(out_mvid_dir)) return FALSE;
    static const BYTE stub_ni[8] = {'M', 'Z', 0, 0, 'N', 'I', 0, 0};
    return write_file_bytes(out_manifest, stub_ni, sizeof(stub_ni));
}

static BOOL read_latest_mask(DWORD *out_latest, BYTE *mask, DWORD *inout_len) {
    HKEY root = NULL;
    if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, kIndexRoot, 0, KEY_READ, &root) != ERROR_SUCCESS)
        return FALSE;
    DWORD type = 0, cb = sizeof(DWORD), latest = 0;
    LONG rc = RegQueryValueExW(root, L"LatestIndex", NULL, &type, (BYTE *)&latest, &cb);
    if (rc != ERROR_SUCCESS || type != REG_DWORD || cb != sizeof(DWORD)) {
        RegCloseKey(root);
        return FALSE;
    }
    WCHAR idx_sub[32];
    swprintf(idx_sub, 32, L"index%lx", latest);
    HKEY idx_key = NULL;
    rc = RegOpenKeyExW(root, idx_sub, 0, KEY_READ, &idx_key);
    RegCloseKey(root);
    if (rc != ERROR_SUCCESS) return FALSE;
    type = 0;
    rc = RegQueryValueExW(idx_key, L"NIUsageMask", NULL, &type, mask, inout_len);
    RegCloseKey(idx_key);
    if (rc != ERROR_SUCCESS || type != REG_BINARY) return FALSE;
    *out_latest = latest;
    return TRUE;
}

static BOOL mask_bit_set(const BYTE *mask, DWORD len, DWORD idx) {
    if (idx == 0) return FALSE;
    DWORD bit = idx - 1;
    DWORD byte_idx = bit >> 3;
    if (byte_idx >= len) return FALSE;
    return (mask[byte_idx] & (BYTE)(1u << (bit & 7u))) != 0;
}

static void cleanup_manifest(LPCWSTR manifest, LPCWSTR mvid_dir, LPCWSTR asm_dir) {
    SetFileAttributesW(manifest, FILE_ATTRIBUTE_NORMAL);
    DeleteFileW(manifest);
    RemoveDirectoryW(mvid_dir);
    RemoveDirectoryW(asm_dir);
}

int main(void) {
    // Independent sanity check of mscorwks!HashString + CAssemblyName::GetHash.
    const WORD sample_ver[4] = {1, 2, 3, 4};
    const WORD keep_ver[4] = {2, 0, 0, 0};
    const WORD inactive_ver[4] = {3, 0, 0, 0};
    const WORD wrong_ver[4] = {4, 0, 0, 0};
    DWORD h1 = 0, ni_h2 = 0, il_h2 = 0;
    compute_hashes(L"Sample", sample_ver, kConfigStr, &h1, &ni_h2, &il_h2);
    CHECK(h1 == 0x3979736bu && ni_h2 == 0x6edea41du && il_h2 == 0x5b7f06e1u);

    HMODULE core = LoadLibraryW(L"mscorwks.dll");
    CHECK(core != NULL);

    create_zapper_fn create_zapper =
        (create_zapper_fn)(void *)GetProcAddress(core, "LegacyNGenCreateZapper");
    free_zapper_fn free_zapper =
        (free_zapper_fn)(void *)GetProcAddress(core, "LegacyNGenFreeZapper");
    try_enum_fn try_enum =
        (try_enum_fn)(void *)GetProcAddress(core, "LegacyNGenTryEnumerateFusionCache");
    CHECK(create_zapper && free_zapper && try_enum);

    NGenOptions573 opts;
    memset(&opts, 0, sizeof(opts));
    opts.dwSize = sizeof(opts);
    CHECK(opts.dwSize == 0x38u);

    // 1. Parameter and handle validation: E_POINTER / E_HANDLE.
    CHECK(create_zapper(NULL, &opts) == E_POINTER);
    CHECK(free_zapper(NULL) == E_HANDLE);
    CHECK(free_zapper(INVALID_HANDLE_VALUE) == E_HANDLE);
    CHECK(try_enum(NULL, L"Sample", 0, 0) == E_HANDLE);
    CHECK(try_enum(INVALID_HANDLE_VALUE, L"Sample", 0, 0) == E_HANDLE);
    CHECK(try_enum(NULL, NULL, 0, 0) == E_HANDLE);

    HANDLE zap = NULL;
    CHECK(SetEnvironmentVariableW(L"BindingConfiguration", L"custom-store.xml"));
    CHECK(create_zapper(&zap, &opts) == E_NOTIMPL && !zap);
    CHECK(SetEnvironmentVariableW(L"BindingConfiguration", NULL));
    CHECK(create_zapper(&zap, &opts) == S_OK && zap != NULL && zap != INVALID_HANDLE_VALUE);

    // 2. Verify fresh isolated guest registry has no preexisting NativeImagesIndex.
    HKEY existing = NULL;
    LONG open_rc = RegOpenKeyExW(HKEY_LOCAL_MACHINE, kIndexRoot, 0, KEY_READ, &existing);
    if (open_rc == ERROR_SUCCESS) {
        RegCloseKey(existing);
        CHECK(!"Preexisting NativeImagesIndex key found; refusing destructive overwrite");
    }
    CHECK(open_rc == ERROR_FILE_NOT_FOUND || open_rc == ERROR_PATH_NOT_FOUND);

    // 3. Empty cache returns S_FALSE.
    CHECK(try_enum(zap, NULL, 0, 0) == S_FALSE);
    CHECK(SetEnvironmentVariableW(L"BindingConfiguration", L"changed-store.xml"));
    CHECK(try_enum(zap, NULL, 0, 0) == E_NOTIMPL);
    CHECK(SetEnvironmentVariableW(L"BindingConfiguration", NULL));
    CHECK(try_enum(zap, L"Sample", 0, 0) == S_FALSE);
    CHECK(try_enum(zap, L"Sample, Version=1.2.3.4, Culture=neutral, PublicKeyToken=null", 0, 0) == S_FALSE);
    CHECK(try_enum(zap, L"Sample", 0, 1) == E_NOTIMPL);

    // 4. Construct isolated zap directory paths under <WinDir>\assembly\NativeImages_v2.0.50727_64.
    WCHAR win_dir[MAX_PATH];
    UINT win_len = GetWindowsDirectoryW(win_dir, MAX_PATH);
    CHECK(win_len > 0 && win_len < MAX_PATH);
    while (win_len > 0 && win_dir[win_len - 1] == L'\\') win_dir[--win_len] = 0;

    WCHAR zap_dir[MAX_PATH];
    swprintf(zap_dir, MAX_PATH, L"%ls\\assembly\\NativeImages_v2.0.50727_64", win_dir);
    CHECK(ensure_dir_tree(zap_dir));

    const DWORD initial_idx = 0x1au;
    WCHAR idx_dat[MAX_PATH];
    swprintf(idx_dat, MAX_PATH, L"%ls\\index%lx.dat", zap_dir, initial_idx);
    CHECK(!file_exists(idx_dat));

    // Seed HKLM\Software\Microsoft\Fusion\NativeImagesIndex\v2.0.50727_64.
    // Active bits in NIUsageMask: idx=1 (bit 0 -> 0x01) and idx=0xa (bit 9 -> mask[1]=0x02).
    // idx=2 (Inactive) has bit 1 cleared in NIUsageMask.
    HKEY root = NULL, idx_key = NULL;
    CHECK(RegCreateKeyExW(HKEY_LOCAL_MACHINE, kIndexRoot, 0, NULL, 0, KEY_ALL_ACCESS,
                          NULL, &root, NULL) == ERROR_SUCCESS);
    WCHAR idx_sub[32];
    swprintf(idx_sub, 32, L"index%lx", initial_idx);
    CHECK(RegCreateKeyExW(root, idx_sub, 0, NULL, 0, KEY_ALL_ACCESS,
                          NULL, &idx_key, NULL) == ERROR_SUCCESS);

    BYTE init_mask[2] = {0x01, 0x02};
    CHECK(reg_set_dword(root, L"LatestIndex", initial_idx));
    CHECK(reg_set_bin(root, L"NIUsageMask", init_mask, sizeof(init_mask)));
    CHECK(reg_set_bin(root, L"ILUsageMask", init_mask, sizeof(init_mask)));
    CHECK(reg_set_bin(idx_key, L"NIUsageMask", init_mask, sizeof(init_mask)));
    CHECK(reg_set_bin(idx_key, L"ILUsageMask", init_mask, sizeof(init_mask)));

    static const BYTE mvid_sample[16] = {
        0x01,0x23,0x45,0x67,0x89,0xab,0xcd,0xef, 0x10,0x32,0x54,0x76,0x98,0xba,0xdc,0xfe
    };
    static const BYTE mvid_keep[16] = {
        0xfe,0xdc,0xba,0x98,0x76,0x54,0x32,0x10, 0xef,0xcd,0xab,0x89,0x67,0x45,0x23,0x01
    };
    static const BYTE mvid_inactive[16] = {
        0x11,0x22,0x33,0x44,0x55,0x66,0x77,0x88, 0x99,0xaa,0xbb,0xcc,0xdd,0xee,0xff,0x00
    };
    static const BYTE mvid_wrong[16] = {
        0xa1,0xb2,0xc3,0xd4,0xe5,0xf6,0x07,0x18, 0x29,0x3a,0x4b,0x5c,0x6d,0x7e,0x8f,0x90
    };

    WCHAR sample_ni[MAX_PATH], sample_mvid_dir[MAX_PATH], sample_asm_dir[MAX_PATH];
    WCHAR keep_ni[MAX_PATH], keep_mvid_dir[MAX_PATH], keep_asm_dir[MAX_PATH];
    WCHAR inactive_ni[MAX_PATH], inactive_mvid_dir[MAX_PATH], inactive_asm_dir[MAX_PATH];
    WCHAR wrong_ni[MAX_PATH], wrong_mvid_dir[MAX_PATH], wrong_asm_dir[MAX_PATH];

    // Real entries live under root v2.0.50727_64\NI\<h1>\<h2>\<idx>, not under index%x\NI.
    CHECK(seed_entry(root, root, zap_dir, L"Sample", sample_ver, 1, mvid_sample,
                     sample_ni, sample_mvid_dir, sample_asm_dir));
    CHECK(seed_entry(root, root, zap_dir, L"Keep", keep_ver, 0xa, mvid_keep,
                     keep_ni, keep_mvid_dir, keep_asm_dir));
    CHECK(seed_entry(root, root, zap_dir, L"Inactive", inactive_ver, 2, mvid_inactive,
                     inactive_ni, inactive_mvid_dir, inactive_asm_dir));
    // Decoy entry under index%x\NI with active idx=1 must NOT be matched.
    CHECK(seed_entry(idx_key, NULL, zap_dir, L"WrongPlace", wrong_ver, 1, mvid_wrong,
                     wrong_ni, wrong_mvid_dir, wrong_asm_dir));

    RegCloseKey(idx_key);
    RegCloseKey(root);

    CHECK(file_exists(sample_ni));
    CHECK(file_exists(keep_ni));
    CHECK(file_exists(inactive_ni));
    CHECK(file_exists(wrong_ni));

    // 5. Missing index%x.dat lock file prevents opening the index -> S_FALSE.
    CHECK(try_enum(zap, L"Sample", 0, 0) == S_FALSE);

    // Create the actual expected index%x.dat file.
    CHECK(write_file_bytes(idx_dat, NULL, 0));
    CHECK(file_exists(idx_dat));
    HANDLE writer = CreateFileW(idx_dat, GENERIC_WRITE, FILE_SHARE_READ, NULL,
                                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(writer != INVALID_HANDLE_VALUE);
    CHECK(try_enum(zap, L"Sample", 0, 0) == HRESULT_FROM_WIN32(ERROR_SHARING_VIOLATION));
    CHECK(CloseHandle(writer));
    HANDLE reader = CreateFileW(idx_dat, GENERIC_READ, FILE_SHARE_READ, NULL,
                                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(reader != INVALID_HANDLE_VALUE);
    CHECK(try_enum(zap, L"Sample", 0, 0) == S_OK);
    CHECK(CloseHandle(reader));

    // 6. Matching queries with preexisting index and manifest files -> S_OK.
    CHECK(try_enum(zap, L"Sample", 0, 0) == S_OK);
    CHECK(try_enum(zap, L"sample", 0, 0) == S_OK);
    CHECK(try_enum(zap, L"Sample, Version=1.2.3.4, Culture=neutral, PublicKeyToken=null", 0, 0) == S_OK);
    CHECK(try_enum(zap, L"Keep", 0, 0) == S_OK);
    CHECK(try_enum(zap, NULL, 0, 0) == S_OK);

    // 7. Unmatched queries -> S_FALSE (unknown name, wrong version, inactive mask bit, wrong NI root).
    CHECK(try_enum(zap, L"UnmatchedZap573", 0, 0) == S_FALSE);
    CHECK(try_enum(zap, L"Sample, Version=9.9.9.9, Culture=neutral, PublicKeyToken=null", 0, 0) == S_FALSE);
    CHECK(try_enum(zap, L"Inactive", 0, 0) == S_FALSE);
    CHECK(try_enum(zap, L"WrongPlace", 0, 0) == S_FALSE);
    CHECK(try_enum(zap, L"UnmatchedZap573", 0, 1) == E_NOTIMPL);
    CHECK(try_enum(zap, L"Sample", 0, 0) == S_OK);

    // 8. Read-only enumeration never changes the cache. Retail counts the
    // active entry before probing the manifest, even when the file is gone.
    CHECK(try_enum(zap, L"Sample", 0, 1) == E_NOTIMPL);
    CHECK(try_enum(zap, L"Sample", 1, 0) == E_NOTIMPL);
    CHECK(DeleteFileW(sample_ni));
    CHECK(try_enum(zap, L"Sample", 0, 0) == S_OK);
    CHECK(try_enum(zap, L"Keep", 0, 0) == S_OK);
    CHECK(try_enum(zap, NULL, 0, 0) == S_OK);
    CHECK(file_exists(keep_ni));

    DWORD latest = 0;
    BYTE mask_buf[16];
    DWORD mask_len = sizeof(mask_buf);
    CHECK(read_latest_mask(&latest, mask_buf, &mask_len));
    CHECK(latest == initial_idx);
    CHECK(mask_bit_set(mask_buf, mask_len, 1));
    CHECK(mask_bit_set(mask_buf, mask_len, 0xa));
    WCHAR latest_dat[MAX_PATH];
    swprintf(latest_dat, MAX_PATH, L"%ls\\index%lx.dat", zap_dir, latest);
    CHECK(file_exists(latest_dat));

    // 9. Change the guest mask. A live Zapper must read a fresh snapshot.
    CHECK(RegOpenKeyExW(HKEY_LOCAL_MACHINE, kIndexRoot, 0, KEY_READ, &root) == ERROR_SUCCESS);
    CHECK(RegOpenKeyExW(root, idx_sub, 0, KEY_SET_VALUE, &idx_key) == ERROR_SUCCESS);
    init_mask[0] = 0;
    CHECK(reg_set_bin(idx_key, L"NIUsageMask", init_mask, sizeof(init_mask)));
    CHECK(try_enum(zap, L"Sample", 0, 0) == S_FALSE);
    CHECK(try_enum(zap, L"Keep", 0, 0) == S_OK);
    init_mask[1] = 0;
    CHECK(reg_set_bin(idx_key, L"NIUsageMask", init_mask, sizeof(init_mask)));
    RegCloseKey(idx_key);
    RegCloseKey(root);
    CHECK(try_enum(zap, L"Keep", 0, 0) == S_FALSE);
    CHECK(try_enum(zap, NULL, 0, 0) == S_FALSE);

    DWORD latest2 = 0;
    mask_len = sizeof(mask_buf);
    CHECK(read_latest_mask(&latest2, mask_buf, &mask_len));
    CHECK(latest2 == latest);
    CHECK(!mask_bit_set(mask_buf, mask_len, 1));
    CHECK(!mask_bit_set(mask_buf, mask_len, 0xa));

    // 10. Free Zapper handle.
    CHECK(free_zapper(zap) == S_OK);
    CHECK(try_enum(zap, NULL, 0, 0) == E_HANDLE);
    CHECK(free_zapper(zap) == E_HANDLE);

    // Clean up only the isolated test artifacts created by this guest.
    RegDeleteTreeW(HKEY_LOCAL_MACHINE, kIndexRoot);
    cleanup_manifest(sample_ni, sample_mvid_dir, sample_asm_dir);
    cleanup_manifest(keep_ni, keep_mvid_dir, keep_asm_dir);
    cleanup_manifest(inactive_ni, inactive_mvid_dir, inactive_asm_dir);
    cleanup_manifest(wrong_ni, wrong_mvid_dir, wrong_asm_dir);
    CHECK(DeleteFileW(idx_dat));
    RemoveDirectoryW(zap_dir);

    puts("PASS zero_zap573");
    return 0;
}
