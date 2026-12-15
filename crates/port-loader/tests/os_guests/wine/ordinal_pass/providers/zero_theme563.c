// Win64 dynamic guest test fixture installing an active private v4 .msstyles
// (PACKTHEM_VERSION=4, CMAP/CMAP, AMAP/AMAP) for DWM tab-switch (storyboard 93,
// target 1) animation duration lookup (max(0+150, 100+900) = 1000 ms).
#undef _WIN32_WINNT
#include "check.h"

#define PACKTHEM_VERSION_V4        4u
#define TMT_ANIMATION_SYMBOL       20000u
#define TMT_ANIMATIONDATA_TYPE     241u
#define STORYBOARD_TAB_SWITCH      93u
#define TARGET_TAB_SWITCH          1u
#define TATT_OPACITY               2u

#define VSRECORD_HEADER_BYTES      32u
#define PAYLOAD_HEADER_BYTES       12u
#define ANIMATION_PROPS_BYTES      36u
#define TRANSFORM_OPACITY_BYTES    28u
#define TRANSFORM_OPACITY_STRIDE   32u
#define ANIMATION_PAYLOAD_BYTES    (PAYLOAD_HEADER_BYTES + ANIMATION_PROPS_BYTES + 2u * TRANSFORM_OPACITY_STRIDE)
#define AMAP_RECORD_BYTES          (VSRECORD_HEADER_BYTES + ANIMATION_PAYLOAD_BYTES)

#define FLOAT_BITS_ZERO            0x00000000u
#define FLOAT_BITS_ONE             0x3F800000u

typedef LONG (WINAPI *PFN_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *PFN_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *PFN_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *PFN_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *PFN_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *PFN_RegCloseKey)(HKEY);

static const WCHAR kThemeManagerKey[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\ThemeManager";
static WCHAR g_theme_path[MAX_PATH];

static void put16(BYTE *base, DWORD off, WORD value) {
    memcpy(base + off, &value, sizeof(value));
}

static void put32(BYTE *base, DWORD off, DWORD value) {
    memcpy(base + off, &value, sizeof(value));
}

static DWORD align8(DWORD n) {
    return (n + 7u) & ~7u;
}

static DWORD add_res_name(BYTE *dir, DWORD *cursor, LPCWSTR text) {
    DWORD start = *cursor;
    WORD len = (WORD)wcslen(text);
    put16(dir, start, len);
    memcpy(dir + start + 2u, text, (size_t)len * sizeof(WCHAR));
    *cursor = (start + 2u + (DWORD)len * 2u + 3u) & ~3u;
    return start | 0x80000000u;
}

static int add_res_entry(
    BYTE *dir,
    DWORD *cursor,
    DWORD index,
    LPCWSTR kind,
    LPCWSTR entry,
    const void *payload,
    DWORD size
) {
    DWORD type_id = add_res_name(dir, cursor, kind);
    DWORD name_id = entry ? add_res_name(dir, cursor, entry) : 1u;
    DWORD node = *cursor;
    DWORD lang = node + 24u;
    DWORD data_off = align8(lang + 40u);
    if (data_off + size > 0x1000u) {
        return 0;
    }

    /* Root directory entry (named type). */
    put32(dir, 16u + index * 8u, type_id);
    put32(dir, 20u + index * 8u, node | 0x80000000u);

    /* Second-level directory: 1 named entry or 1 integer ID entry (#1). */
    put32(dir, node + 12u, entry ? 1u : 0x00010000u);
    put32(dir, node + 16u, name_id);
    put32(dir, node + 20u, lang | 0x80000000u);

    /* Third-level (language) directory: 1 ID entry (LANG_NEUTRAL = 0). */
    put32(dir, lang + 12u, 0x00010000u);
    put32(dir, lang + 16u, 0u);
    put32(dir, lang + 20u, lang + 24u);

    /* IMAGE_RESOURCE_DATA_ENTRY pointing into .rsrc (RVA 0x1000). */
    put32(dir, lang + 24u, 0x1000u + data_off);
    put32(dir, lang + 28u, size);

    memcpy(dir + data_off, payload, size);
    *cursor = align8(data_off + size);
    return 1;
}

static int write_msstyles_fixture(LPCWSTR path) {
    /* CMAP/CMAP: NUL-terminated UTF-16LE class names, each entry 8-byte aligned.
     *   index 0: L"Globals"    -> 16 bytes (aligned8 -> 16)
     *   index 1: L"Animations" -> 22 bytes (aligned8 -> 24)
     */
    static const WCHAR class0[] = L"Globals";
    static const WCHAR class1[] = L"Animations";
    BYTE cmap[40];
    memset(cmap, 0, sizeof(cmap));
    DWORD cmap_pos = 0u;
    memcpy(cmap + cmap_pos, class0, sizeof(class0));
    cmap_pos += align8((DWORD)sizeof(class0));
    memcpy(cmap + cmap_pos, class1, sizeof(class1));
    cmap_pos += align8((DWORD)sizeof(class1));
    if (cmap_pos != (DWORD)sizeof(cmap)) {
        return 0;
    }

    /* Animation payload (112 bytes, 8-byte aligned):
     *   +0x00: cbTotal       = 112
     *   +0x04: offProp       = 12
     *   +0x08: offTransforms = 48 (12 + 36)
     *   +0x0C: 36-byte properties block; +4 (offset 16) = TAP_TRANSFORMCOUNT = 2
     *   +0x30: transform[0] (28-byte TA_TRANSFORM_OPACITY, aligned8 stride 32):
     *          type=2, timing=0, start=0, duration=150 -> end = 150 ms
     *   +0x50: transform[1] (28-byte TA_TRANSFORM_OPACITY, aligned8 stride 32):
     *          type=2, timing=0, start=100, duration=900 -> end = 1000 ms
     */
    BYTE payload[ANIMATION_PAYLOAD_BYTES];
    _Static_assert(sizeof(payload) == 112u, "animation payload must be 112 bytes");
    memset(payload, 0, sizeof(payload));
    put32(payload, 0u, (DWORD)sizeof(payload));
    put32(payload, 4u, PAYLOAD_HEADER_BYTES);
    put32(payload, 8u, PAYLOAD_HEADER_BYTES + ANIMATION_PROPS_BYTES);
    put32(payload, PAYLOAD_HEADER_BYTES + 4u, 2u);

    const DWORD t0 = PAYLOAD_HEADER_BYTES + ANIMATION_PROPS_BYTES;
    put32(payload, t0 + 0u, TATT_OPACITY);
    put32(payload, t0 + 4u, 0u);              /* dwTimingFunctionId */
    put32(payload, t0 + 8u, 0u);              /* dwStartTime = 0 ms */
    put32(payload, t0 + 12u, 150u);           /* dwDurationTime = 150 ms */
    put32(payload, t0 + 16u, 0u);             /* eFlags */
    put32(payload, t0 + 20u, FLOAT_BITS_ONE); /* rOpacity = 1.0f */
    put32(payload, t0 + 24u, FLOAT_BITS_ZERO);/* rInitialOpacity = 0.0f */

    const DWORD t1 = t0 + TRANSFORM_OPACITY_STRIDE;
    put32(payload, t1 + 0u, TATT_OPACITY);
    put32(payload, t1 + 4u, 0u);              /* dwTimingFunctionId */
    put32(payload, t1 + 8u, 100u);            /* dwStartTime = 100 ms */
    put32(payload, t1 + 12u, 900u);           /* dwDurationTime = 900 ms */
    put32(payload, t1 + 16u, 0u);             /* eFlags */
    put32(payload, t1 + 20u, FLOAT_BITS_ZERO);/* rOpacity = 0.0f */
    put32(payload, t1 + 24u, FLOAT_BITS_ONE); /* rInitialOpacity = 1.0f */

    /* AMAP/AMAP inline _VSRECORD (32-byte header + 112-byte payload = 144 bytes):
     *   [20000, 241, classIdx=1 ("Animations"), part=93, state=1, resID=0, reserved=0, len=112]
     */
    BYTE amap[AMAP_RECORD_BYTES];
    _Static_assert(sizeof(amap) == 144u && (sizeof(amap) % 8u) == 0u, "AMAP record must be 8-byte aligned");
    memset(amap, 0, sizeof(amap));
    put32(amap, 0u, TMT_ANIMATION_SYMBOL);
    put32(amap, 4u, TMT_ANIMATIONDATA_TYPE);
    put32(amap, 8u, 1u);                      /* classIdx = 1 ("Animations") */
    put32(amap, 12u, STORYBOARD_TAB_SWITCH);  /* part = 93 (CTabSwitch) */
    put32(amap, 16u, TARGET_TAB_SWITCH);      /* state = 1 */
    put32(amap, 20u, 0u);                     /* resID = 0 (inline) */
    put32(amap, 24u, 0u);                     /* reserved = 0 */
    put32(amap, 28u, (DWORD)sizeof(payload)); /* len = 112 */
    memcpy(amap + VSRECORD_HEADER_BYTES, payload, sizeof(payload));

    /* Minimal resource-only PE32+ image (headers + single .rsrc section at 0x1000). */
    static ULONGLONG image[0x2000 / 8];
    memset(image, 0, sizeof(image));
    BYTE *bytes = (BYTE *)image;
    BYTE *dir = bytes + 0x1000;
    DWORD cursor = 16u + 3u * 8u;

    IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)bytes;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;

    IMAGE_NT_HEADERS64 *nt = (IMAGE_NT_HEADERS64 *)(bytes + dos->e_lfanew);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.Characteristics =
        IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_DLL | IMAGE_FILE_LARGE_ADDRESS_AWARE;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);

    IMAGE_OPTIONAL_HEADER64 *opt = &nt->OptionalHeader;
    opt->Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    opt->ImageBase = 0x180000000ULL;
    opt->SectionAlignment = 0x1000;
    opt->FileAlignment = opt->SizeOfHeaders = 0x200;
    opt->SizeOfImage = (DWORD)sizeof(image);
    opt->SizeOfInitializedData = 0x1000;
    opt->MajorOperatingSystemVersion = opt->MajorSubsystemVersion = 6;
    opt->Subsystem = IMAGE_SUBSYSTEM_WINDOWS_GUI;
    opt->NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    opt->DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].VirtualAddress = 0x1000;
    opt->DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].Size = 0x1000;

    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    memcpy(sec->Name, ".rsrc", 5);
    sec->VirtualAddress = sec->PointerToRawData = sec->SizeOfRawData = sec->Misc.VirtualSize = 0x1000;
    sec->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;

    /* Root directory entries sorted alphabetically: AMAP, CMAP, PACKTHEM_VERSION. */
    const WORD version = (WORD)PACKTHEM_VERSION_V4;
    put32(dir, 12u, 3u);
    if (!add_res_entry(dir, &cursor, 0u, L"AMAP", L"AMAP", amap, (DWORD)sizeof(amap))) {
        return 0;
    }
    if (!add_res_entry(dir, &cursor, 1u, L"CMAP", L"CMAP", cmap, (DWORD)sizeof(cmap))) {
        return 0;
    }
    if (!add_res_entry(dir, &cursor, 2u, L"PACKTHEM_VERSION", NULL, &version, (DWORD)sizeof(version))) {
        return 0;
    }
    if (cursor > 0x1000u) {
        return 0;
    }

    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0u;
    BOOL ok = WriteFile(f, image, (DWORD)sizeof(image), &written, NULL);
    BOOL closed = CloseHandle(f);
    return (ok && closed && written == (DWORD)sizeof(image)) ? 1 : 0;
}

static int install_theme(void) {
    WCHAR tmp[MAX_PATH];
    WCHAR base[MAX_PATH];
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp);
    if (tmp_len == 0u || tmp_len >= MAX_PATH) {
        return 0;
    }
    if (GetTempFileNameW(tmp, L"t56", 0u, base) == 0u) {
        return 0;
    }

    static const WCHAR ext[] = L".msstyles";
    size_t base_len = wcslen(base);
    size_t ext_len = (sizeof(ext) / sizeof(ext[0])) - 1u;
    if (base_len + ext_len + 1u > MAX_PATH) {
        DeleteFileW(base);
        return 0;
    }
    DeleteFileW(base);
    memcpy(g_theme_path, base, base_len * sizeof(WCHAR));
    memcpy(g_theme_path + base_len, ext, (ext_len + 1u) * sizeof(WCHAR));

    if (!write_msstyles_fixture(g_theme_path)) {
        DeleteFileW(g_theme_path);
        g_theme_path[0] = L'\0';
        return 0;
    }

    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    if (!adv) {
        return 0;
    }
    PFN_RegCreateKeyExW pRegCreateKeyExW =
        (PFN_RegCreateKeyExW)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    PFN_RegSetValueExW pRegSetValueExW =
        (PFN_RegSetValueExW)(void *)GetProcAddress(adv, "RegSetValueExW");
    PFN_RegCloseKey pRegCloseKey =
        (PFN_RegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");
    if (!pRegCreateKeyExW || !pRegSetValueExW || !pRegCloseKey) {
        FreeLibrary(adv);
        return 0;
    }

    HKEY key = NULL;
    LONG rc = pRegCreateKeyExW(
        HKEY_CURRENT_USER,
        kThemeManagerKey,
        0u,
        NULL,
        0u,
        KEY_SET_VALUE | KEY_QUERY_VALUE,
        NULL,
        &key,
        NULL);
    if (rc != ERROR_SUCCESS || !key) {
        FreeLibrary(adv);
        return 0;
    }

    static const WCHAR active_val[] = L"1";
    DWORD dll_bytes = (DWORD)((wcslen(g_theme_path) + 1u) * sizeof(WCHAR));
    LONG rc_active = pRegSetValueExW(
        key, L"ThemeActive", 0u, REG_SZ, (const BYTE *)active_val, (DWORD)sizeof(active_val));
    LONG rc_dll = pRegSetValueExW(
        key, L"DllName", 0u, REG_SZ, (const BYTE *)g_theme_path, dll_bytes);
    pRegCloseKey(key);
    FreeLibrary(adv);
    return (rc_active == ERROR_SUCCESS && rc_dll == ERROR_SUCCESS) ? 1 : 0;
}

static void cleanup_theme(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    if (adv) {
        PFN_RegOpenKeyExW pRegOpenKeyExW =
            (PFN_RegOpenKeyExW)(void *)GetProcAddress(adv, "RegOpenKeyExW");
        PFN_RegDeleteValueW pRegDeleteValueW =
            (PFN_RegDeleteValueW)(void *)GetProcAddress(adv, "RegDeleteValueW");
        PFN_RegCloseKey pRegCloseKey =
            (PFN_RegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");
        HKEY key = NULL;
        if (pRegOpenKeyExW && pRegDeleteValueW && pRegCloseKey &&
            pRegOpenKeyExW(HKEY_CURRENT_USER, kThemeManagerKey, 0u, KEY_SET_VALUE, &key) == ERROR_SUCCESS &&
            key) {
            pRegDeleteValueW(key, L"ThemeActive");
            pRegDeleteValueW(key, L"DllName");
            pRegCloseKey(key);
        }
        FreeLibrary(adv);
    }
    if (g_theme_path[0] != L'\0') {
        DeleteFileW(g_theme_path);
        g_theme_path[0] = L'\0';
    }
}

int main(void) {
    CHECK(install_theme() == 1);

    /* Verify the private .msstyles PE resources load cleanly as a data file. */
    HMODULE mod = LoadLibraryExW(g_theme_path, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(mod != NULL);
    HRSRC r_ver = FindResourceW(mod, MAKEINTRESOURCEW(1), L"PACKTHEM_VERSION");
    CHECK(r_ver != NULL && SizeofResource(mod, r_ver) == 2u);
    HGLOBAL g_ver = LoadResource(mod, r_ver);
    const BYTE *p_ver = (const BYTE *)LockResource(g_ver);
    CHECK(p_ver != NULL && p_ver[0] == (BYTE)PACKTHEM_VERSION_V4 && p_ver[1] == 0u);

    HRSRC r_cmap = FindResourceW(mod, L"CMAP", L"CMAP");
    CHECK(r_cmap != NULL && SizeofResource(mod, r_cmap) == 40u);

    HRSRC r_amap = FindResourceW(mod, L"AMAP", L"AMAP");
    CHECK(r_amap != NULL && SizeofResource(mod, r_amap) == AMAP_RECORD_BYTES);
    CHECK(FreeLibrary(mod));

    /* Verify HKCU ThemeManager values point to the active private fixture. */
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv != NULL);
    PFN_RegOpenKeyExW pRegOpenKeyExW =
        (PFN_RegOpenKeyExW)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    PFN_RegQueryValueExW pRegQueryValueExW =
        (PFN_RegQueryValueExW)(void *)GetProcAddress(adv, "RegQueryValueExW");
    PFN_RegCloseKey pRegCloseKey =
        (PFN_RegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(pRegOpenKeyExW && pRegQueryValueExW && pRegCloseKey);

    HKEY key = NULL;
    CHECK(pRegOpenKeyExW(HKEY_CURRENT_USER, kThemeManagerKey, 0u, KEY_READ, &key) == ERROR_SUCCESS);
    WCHAR qbuf[MAX_PATH];
    DWORD qty = 0u;
    DWORD qcb = (DWORD)sizeof(qbuf);
    CHECK(pRegQueryValueExW(key, L"ThemeActive", NULL, &qty, (LPBYTE)qbuf, &qcb) == ERROR_SUCCESS);
    CHECK(qty == REG_SZ && wcscmp(qbuf, L"1") == 0);
    qcb = (DWORD)sizeof(qbuf);
    CHECK(pRegQueryValueExW(key, L"DllName", NULL, &qty, (LPBYTE)qbuf, &qcb) == ERROR_SUCCESS);
    CHECK(qty == REG_SZ && wcscmp(qbuf, g_theme_path) == 0);
    CHECK(pRegCloseKey(key) == ERROR_SUCCESS);
    CHECK(FreeLibrary(adv));

    typedef HRESULT (WINAPI *Begin)(int, const GUID *, GUID *);
    typedef HRESULT (WINAPI *End)(int);
    typedef HRESULT (WINAPI *Set)(HWND, DWORD);
    typedef HRESULT (WINAPI *GetTime)(const GUID *, DWORD, LONGLONG *);
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    CHECK(dwm != NULL);
    Begin begin = (Begin)GetProcAddress(dwm, MAKEINTRESOURCEA(148));
    End end = (End)GetProcAddress(dwm, MAKEINTRESOURCEA(140));
    Set set = (Set)GetProcAddress(dwm, MAKEINTRESOURCEA(139));
    GetTime query = (GetTime)GetProcAddress(dwm, MAKEINTRESOURCEA(153));
    CHECK(begin && end && set && query);
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"theme563";
    CHECK(RegisterClassW(&wc));
    HWND w = CreateWindowExW(0,wc.lpszClassName,L"",WS_POPUP,0,0,64,64,NULL,NULL,wc.hInstance,NULL);
    CHECK(w != NULL);
    const HRESULT invalid = (HRESULT)0x8007139f;
    GUID id;
    LONGLONG t = -1, observed = -1;
    LARGE_INTEGER before, after;
    CHECK(begin(93,NULL,&id)==S_OK && set(w,3)==S_OK);
    CHECK(QueryPerformanceCounter(&before));
    CHECK(end(93)==S_OK);
    CHECK(QueryPerformanceCounter(&after));
    CHECK(query(&id,0,&t)==S_OK && before.QuadPart<=t && t<=after.QuadPart);
    CHECK(query(&id,1,&observed)==invalid && observed==-1);
    Sleep(250); // past both the first transform and the creation timeout
    CHECK(query(&id,0,&observed)==S_OK && observed==t);
    Sleep(810); // beyond the longest transform, before expiry
    CHECK(query(&id,0,&observed)==invalid && query(&id,1,&observed)==invalid);
    CHECK(begin(93,NULL,&id)==S_OK && set(w,2)==S_OK);
    Sleep(240); // no End: CTabSwitch times out and abandons
    CHECK(query(&id,1,&observed)==S_OK && observed>t);
    CHECK(end(93)==S_OK);
    CHECK(begin(93,NULL,&id)==S_OK && end(93)==S_OK);
    CHECK(query(&id,1,&t)==S_OK); // timeout retired the previous target
    cleanup_theme();
    CHECK(begin(93,NULL,&id)==S_OK && set(w,3)==S_OK && end(93)==S_OK);
    CHECK(query(&id,0,&t)==invalid && query(&id,1,&t)==invalid);
    CHECK(DestroyWindow(w));
    CHECK(UnregisterClassW(wc.lpszClassName,wc.hInstance));
    puts("PASS zero_theme563");
    return 0;
}
