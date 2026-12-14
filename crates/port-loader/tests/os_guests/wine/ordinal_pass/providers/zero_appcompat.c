// Win64 guest test for apphelp.dll layer lookup, DB registration, AppCompat data
// packing, and matching-info XML collection providers.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define GET(mod, type, name) type name = (type)(void *)GetProcAddress(mod, #name); CHECK(name)

typedef HANDLE (WINAPI *SdbCreateDbFn)(LPCWSTR, DWORD);
typedef void (WINAPI *SdbCloseDbFn)(HANDLE);
typedef HANDLE (WINAPI *SdbInitDbFn)(DWORD, LPCWSTR);
typedef DWORD (WINAPI *SdbBeginListFn)(HANDLE, WORD);
typedef BOOL (WINAPI *SdbEndListFn)(HANDLE, DWORD);
typedef BOOL (WINAPI *SdbWriteStrFn)(HANDLE, WORD, LPCWSTR);
typedef BOOL (WINAPI *SdbWriteBinFn)(HANDLE, WORD, const void *, DWORD);
typedef DWORD (WINAPI *SdbGetLayerTagRefFn)(HANDLE, LPCWSTR);
typedef BOOL (WINAPI *SdbRegisterDbFn)(LPCWSTR, DWORD);
typedef BOOL (WINAPI *SdbUnregisterDbFn)(const GUID *);
typedef BOOL (WINAPI *SdbPackFn)(HANDLE, const void *, void **, DWORD *);
typedef DWORD (WINAPI *SdbGetSizeFn)(const void *);
typedef BOOL (WINAPI *GrabMiFn)(LPCWSTR, DWORD, LPCWSTR);
typedef BOOL (WINAPI *GrabMiCallback)(void *, LPCWSTR, LPCWSTR, void *, LPWSTR);
typedef int (WINAPI *GrabMiExFn)(LPCWSTR, DWORD, LPCWSTR, GrabMiCallback, void *);

typedef LSTATUS (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

typedef struct {
    DWORD atrExes[16];
    DWORD adwExeFlags[16];
    DWORD atrLayers[8];
    DWORD dwLayerFlags;
    DWORD trApphelp;
    DWORD dwExeCount;
    DWORD dwLayerCount;
    GUID  guidID;
    DWORD dwFlags;
    DWORD dwCustomSDBMap;
    GUID  rgGuidDB[16];
} SdbQueryResult;

_Static_assert(sizeof(SdbQueryResult) == 456, "SDBQUERYRESULT size");
_Static_assert(offsetof(SdbQueryResult, atrLayers) == 128, "atrLayers offset");
_Static_assert(offsetof(SdbQueryResult, dwLayerCount) == 172, "dwLayerCount offset");

typedef struct {
    WORD  tAttrID;
    WORD  wReserved;
    DWORD dwFlags;
    ULONGLONG ullAttr;
} AttrInfo;

_Static_assert(sizeof(AttrInfo) == 16, "Win64 ATTRINFO size");

typedef struct {
    DWORD calls;
    BOOL  saw_relative;
    BOOL  saw_size_attr;
} CallbackCtx;

static BOOL WINAPI grab_callback(
    void *ctx_ptr,
    LPCWSTR full_name,
    LPCWSTR rel_name,
    void *attrs_ptr,
    LPWSTR xml_tag
) {
    CallbackCtx *ctx = (CallbackCtx *)ctx_ptr;
    if (!ctx || !full_name || !rel_name || !xml_tag) {
        return FALSE;
    }
    if (rel_name >= full_name && wcsstr(full_name, rel_name) != NULL) {
        ctx->saw_relative = TRUE;
    }
    if (attrs_ptr != NULL) {
        AttrInfo first;
        memcpy(&first, attrs_ptr, sizeof(first));
        if (first.tAttrID == 0x4001 && first.dwFlags == 1 && first.ullAttr > 0) {
            ctx->saw_size_attr = TRUE;
        }
    }
    ctx->calls++;
    if (ctx->calls == 1) {
        wcscpy(xml_tag, L"<MATCHING_FILE NAME=\"guest_edited.exe\" />");
        return TRUE;
    }
    return FALSE;
}

static BOOL write_bytes_file(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static BOOL read_utf16le_file(LPCWSTR path, WCHAR *out_chars, DWORD max_chars) {
    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    BYTE raw[16384];
    DWORD got = 0;
    BOOL ok = ReadFile(h, raw, sizeof(raw), &got, NULL);
    CloseHandle(h);
    if (!ok || got < 2 || raw[0] != 0xFF || raw[1] != 0xFE || ((got - 2) % 2) != 0) {
        return FALSE;
    }
    DWORD chars = (got - 2) / 2;
    if (chars >= max_chars) {
        chars = max_chars - 1;
    }
    memcpy(out_chars, raw + 2, chars * sizeof(WCHAR));
    out_chars[chars] = L'\0';
    return TRUE;
}

static void build_minimal_pe(BYTE *buf, DWORD timestamp, DWORD pe_checksum) {
    memset(buf, 0, 0x200);
    buf[0] = 'M';
    buf[1] = 'Z';
    DWORD pe_off = 0x80;
    memcpy(buf + 0x3C, &pe_off, 4);
    buf[0x80] = 'P';
    buf[0x81] = 'E';
    memcpy(buf + 0x88, &timestamp, 4);
    WORD opt_size = 0xF0;
    memcpy(buf + 0x94, &opt_size, 2);
    WORD magic = 0x020B;
    memcpy(buf + 0x98, &magic, 2);
    memcpy(buf + 0x98 + 64, &pe_checksum, 4);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE app = LoadLibraryA("apphelp.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(app != NULL && adv != NULL);

    GET(app, SdbCreateDbFn, SdbCreateDatabase);
    GET(app, SdbCloseDbFn, SdbCloseDatabaseWrite);
    GET(app, SdbInitDbFn, SdbInitDatabase);
    GET(app, SdbCloseDbFn, SdbReleaseDatabase);
    GET(app, SdbBeginListFn, SdbBeginWriteListTag);
    GET(app, SdbEndListFn, SdbEndWriteListTag);
    GET(app, SdbWriteStrFn, SdbWriteStringTag);
    GET(app, SdbWriteBinFn, SdbWriteBinaryTag);
    GET(app, SdbGetLayerTagRefFn, SdbGetLayerTagRef);
    GET(app, SdbRegisterDbFn, SdbRegisterDatabase);
    GET(app, SdbUnregisterDbFn, SdbUnregisterDatabase);
    GET(app, SdbPackFn, SdbPackAppCompatData);
    GET(app, SdbGetSizeFn, SdbGetAppCompatDataSize);
    GET(app, GrabMiFn, SdbGrabMatchingInfo);
    GET(app, GrabMiExFn, SdbGrabMatchingInfoEx);

    GET(adv, RegOpenKeyExWFn, RegOpenKeyExW);
    GET(adv, RegQueryValueExWFn, RegQueryValueExW);
    GET(adv, RegCloseKeyFn, RegCloseKey);

    WCHAR temp[MAX_PATH], sdb_file[MAX_PATH], noid_file[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp);
    CHECK(tlen > 0 && tlen < MAX_PATH);
    CHECK(GetTempFileNameW(temp, L"zac", 0, sdb_file));
    CHECK(DeleteFileW(sdb_file));
    CHECK(GetTempFileNameW(temp, L"zno", 0, noid_file));
    CHECK(DeleteFileW(noid_file));

    const WORD TAG_DATABASE = 0x7001;
    const WORD TAG_LAYER = 0x700B;
    const WORD TAG_NAME = 0x6001;
    const WORD TAG_DATABASE_ID = 0x9007;

    const GUID db_guid = {
        0x79dd75eb, 0xc098, 0x4757,
        { 0x99, 0x65, 0x9e, 0x83, 0xc4, 0xca, 0x9d, 0xa4 }
    };

    /* Create test SDB with DATABASE_ID, NAME, and two LAYER entries. */
    HANDLE w = SdbCreateDatabase(sdb_file, 0);
    CHECK(w != NULL);
    DWORD db = SdbBeginWriteListTag(w, TAG_DATABASE);
    CHECK(db >= 12);
    CHECK(SdbWriteStringTag(w, TAG_NAME, L"ZeroAppcompatDB"));
    CHECK(SdbWriteBinaryTag(w, TAG_DATABASE_ID, &db_guid, sizeof(db_guid)));
    DWORD l1 = SdbBeginWriteListTag(w, TAG_LAYER);
    CHECK(SdbWriteStringTag(w, TAG_NAME, L"WINXPSP3"));
    CHECK(SdbEndWriteListTag(w, l1));
    DWORD l2 = SdbBeginWriteListTag(w, TAG_LAYER);
    CHECK(SdbWriteStringTag(w, TAG_NAME, L"RUNASADMIN"));
    CHECK(SdbEndWriteListTag(w, l2));
    CHECK(SdbEndWriteListTag(w, db));
    SdbCloseDatabaseWrite(w);

    /* Create an SDB with no DATABASE_ID to verify SdbRegisterDatabase rejects it. */
    HANDLE w2 = SdbCreateDatabase(noid_file, 0);
    CHECK(w2 != NULL);
    DWORD db2 = SdbBeginWriteListTag(w2, TAG_DATABASE);
    CHECK(SdbWriteStringTag(w2, TAG_NAME, L"MissingGuidDB"));
    CHECK(SdbEndWriteListTag(w2, db2));
    SdbCloseDatabaseWrite(w2);

    /* 1. SdbGetLayerTagRef (case-insensitive, unaligned name, negative checks). */
    HANDLE hsdb = SdbInitDatabase(0x00000003u, sdb_file);
    CHECK(hsdb != NULL);
    WCHAR layer_src[] = L"winxpsp3";
    BYTE layer_raw[sizeof(layer_src) + 2];
    layer_raw[0] = 0x42;
    memcpy(layer_raw + 1, layer_src, sizeof(layer_src));
    DWORD tr_xp = SdbGetLayerTagRef(hsdb, (LPCWSTR)(const void *)(layer_raw + 1));
    DWORD tr_admin = SdbGetLayerTagRef(hsdb, L"RUNASADMIN");
    CHECK(tr_xp == l1 && tr_admin == l2 && tr_xp != tr_admin);
    CHECK(SdbGetLayerTagRef(hsdb, L"NoSuchLayer") == 0);
    CHECK(SdbGetLayerTagRef(hsdb, NULL) == 0);
    CHECK(SdbGetLayerTagRef(NULL, L"WINXPSP3") == 0);

    /* 2. SdbPackAppCompatData & SdbGetAppCompatDataSize (unaligned I/O, heap ownership). */
    SdbQueryResult qr;
    memset(&qr, 0, sizeof(qr));
    qr.atrLayers[0] = tr_xp;
    qr.atrLayers[1] = tr_admin;
    qr.dwLayerCount = 2;
    qr.dwCustomSDBMap = 1;
    qr.rgGuidDB[0] = db_guid;

    BYTE qr_raw[sizeof(qr) + 2];
    qr_raw[0] = 0xAA;
    qr_raw[sizeof(qr) + 1] = 0xBB;
    memcpy(qr_raw + 1, &qr, sizeof(qr));

    BYTE ptr_raw[10], sz_raw[6];
    memset(ptr_raw, 0x33, sizeof(ptr_raw));
    memset(sz_raw, 0x44, sizeof(sz_raw));

    CHECK(!SdbPackAppCompatData(hsdb, NULL, (void **)(void *)(ptr_raw + 1), (DWORD *)(void *)(sz_raw + 1)));
    CHECK(ptr_raw[1] == 0x33 && sz_raw[1] == 0x44);

    CHECK(SdbPackAppCompatData(
        hsdb,
        qr_raw + 1,
        (void **)(void *)(ptr_raw + 1),
        (DWORD *)(void *)(sz_raw + 1)
    ));
    void *packed = NULL;
    DWORD packed_size = 0;
    memcpy(&packed, ptr_raw + 1, sizeof(packed));
    memcpy(&packed_size, sz_raw + 1, sizeof(packed_size));
    CHECK(packed != NULL && packed_size == 1500);
    CHECK(ptr_raw[0] == 0x33 && ptr_raw[9] == 0x33 && sz_raw[0] == 0x44 && sz_raw[5] == 0x44);

    CHECK(SdbGetAppCompatDataSize(packed) == 1500);
    CHECK(SdbGetAppCompatDataSize(NULL) == 0);
    BYTE bogus[540];
    memset(bogus, 0, sizeof(bogus));
    CHECK(SdbGetAppCompatDataSize(bogus + 1) == 0);

    /* Verify embedded Query and resolved Win7 szLayer string. */
    CHECK(memcmp((const BYTE *)packed + 528, &qr, sizeof(qr)) == 0);
    WCHAR layer_out[64];
    memcpy(layer_out, (const BYTE *)packed + 984, sizeof(layer_out));
    CHECK(wcscmp(layer_out, L"WINXPSP3 RUNASADMIN") == 0);
    CHECK(HeapFree(GetProcessHeap(), 0, packed));

    SdbReleaseDatabase(hsdb);
    CHECK(SdbGetLayerTagRef(hsdb, L"WINXPSP3") == 0);

    /* 3. SdbRegisterDatabase & SdbUnregisterDatabase (guest virtual registry). */
    CHECK(!SdbUnregisterDatabase(&db_guid));
    CHECK(!SdbUnregisterDatabase(NULL));
    CHECK(!SdbRegisterDatabase(NULL, 0));
    CHECK(!SdbRegisterDatabase(noid_file, 0));
    CHECK(SdbRegisterDatabase(sdb_file, 0x00010000u));

    HKEY reg_key = NULL;
    CHECK(RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        L"Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\InstalledSDB\\{79dd75eb-c098-4757-9965-9e83c4ca9da4}",
        0,
        KEY_QUERY_VALUE,
        &reg_key
    ) == ERROR_SUCCESS);
    WCHAR desc_buf[64];
    DWORD reg_type = 0, desc_bytes = sizeof(desc_buf);
    CHECK(RegQueryValueExW(reg_key, L"DatabaseDescription", NULL, &reg_type, (LPBYTE)desc_buf, &desc_bytes) == ERROR_SUCCESS);
    CHECK(reg_type == REG_SZ && wcscmp(desc_buf, L"ZeroAppcompatDB") == 0);
    DWORD db_type_val = 0, db_type_bytes = sizeof(db_type_val);
    CHECK(RegQueryValueExW(reg_key, L"DatabaseType", NULL, &reg_type, (LPBYTE)&db_type_val, &db_type_bytes) == ERROR_SUCCESS);
    CHECK(reg_type == REG_DWORD && db_type_val == 0x00010000u);
    CHECK(RegCloseKey(reg_key) == ERROR_SUCCESS);

    /* Unregister via unaligned GUID pointer; second unregister fails. */
    BYTE unaligned_guid[18];
    unaligned_guid[0] = 0x55;
    unaligned_guid[17] = 0x66;
    memcpy(unaligned_guid + 1, &db_guid, sizeof(db_guid));
    CHECK(SdbUnregisterDatabase((const GUID *)(const void *)(unaligned_guid + 1)));
    CHECK(!SdbUnregisterDatabase(&db_guid));

    /* 4. SdbGrabMatchingInfo & SdbGrabMatchingInfoEx (filters, append, callback + abort). */
    WCHAR scan_dir[MAX_PATH], exe_path[MAX_PATH], dll_path[MAX_PATH], sys_path[MAX_PATH], txt_path[MAX_PATH];
    WCHAR xml_priv[MAX_PATH], xml_drv[MAX_PATH], xml_multi[MAX_PATH], xml_cb[MAX_PATH];
    swprintf(scan_dir, MAX_PATH, L"%szac_scan_%lu", temp, GetCurrentProcessId());
    CHECK(CreateDirectoryW(scan_dir, NULL));
    swprintf(exe_path, MAX_PATH, L"%s\\sample.exe", scan_dir);
    swprintf(dll_path, MAX_PATH, L"%s\\module.dll", scan_dir);
    swprintf(sys_path, MAX_PATH, L"%s\\drv.sys", scan_dir);
    swprintf(txt_path, MAX_PATH, L"%s\\notes.txt", scan_dir);
    swprintf(xml_priv, MAX_PATH, L"%s\\priv.xml", scan_dir);
    swprintf(xml_drv, MAX_PATH, L"%s\\drv.xml", scan_dir);
    swprintf(xml_multi, MAX_PATH, L"%s\\multi.xml", scan_dir);
    swprintf(xml_cb, MAX_PATH, L"%s\\cb.xml", scan_dir);

    BYTE pe_bytes[0x200];
    build_minimal_pe(pe_bytes, 0, 0x2468u);
    CHECK(write_bytes_file(exe_path, pe_bytes, sizeof(pe_bytes)));
    build_minimal_pe(pe_bytes, 86400u, 0x1357u);
    CHECK(write_bytes_file(dll_path, pe_bytes, sizeof(pe_bytes)));
    build_minimal_pe(pe_bytes, 172800u, 0x9999u);
    CHECK(write_bytes_file(sys_path, pe_bytes, sizeof(pe_bytes)));
    CHECK(write_bytes_file(txt_path, (const BYTE *)"plain text", 10));

    /* Negative checks: bad filter type, directory on THISFILEONLY, NULL output file. */
    CHECK(!SdbGrabMatchingInfo(exe_path, 99u, xml_priv));
    CHECK(!SdbGrabMatchingInfo(scan_dir, 5u, xml_priv));
    CHECK(!SdbGrabMatchingInfo(exe_path, 0u, NULL));

    /* PRIVACY filter (1) captures .exe/.dll with PE_CHECKSUM and skips .txt/.sys. */
    CHECK(SdbGrabMatchingInfo(exe_path, 1u, xml_priv));
    WCHAR xml_buf[8192];
    CHECK(read_utf16le_file(xml_priv, xml_buf, 8192));
    CHECK(wcsstr(xml_buf, L"<EXE NAME=\"sample.exe\" FILTER=\"GRABMI_FILTER_PRIVACY\">") != NULL);
    CHECK(wcsstr(xml_buf, L"NAME=\"sample.exe\"") != NULL);
    CHECK(wcsstr(xml_buf, L"PE_CHECKSUM=\"0x2468\"") != NULL);
    CHECK(wcsstr(xml_buf, L"NAME=\"module.dll\"") != NULL);
    CHECK(wcsstr(xml_buf, L"notes.txt") == NULL);
    CHECK(wcsstr(xml_buf, L"</DATABASE>") != NULL);

    /* DRIVERS filter (2) emits <SYS ... /> with LINK_DATE and without SIZE. */
    CHECK(SdbGrabMatchingInfo(exe_path, 2u | 0x80000000u, xml_drv));
    CHECK(read_utf16le_file(xml_drv, xml_buf, 8192));
    CHECK(wcsstr(xml_buf, L"<SYS NAME=\"drv.sys\"") != NULL);
    CHECK(wcsstr(xml_buf, L"LINK_DATE=\"01/03/1970 00:00:00\"") != NULL);
    CHECK(wcsstr(xml_buf, L"SIZE=") == NULL);

    /* Multi-call NO_CLOSE_DATABASE (0x10000000) + APPEND (0x20000000). */
    CHECK(SdbGrabMatchingInfo(exe_path, 5u | 0x10000000u, xml_multi));
    CHECK(read_utf16le_file(xml_multi, xml_buf, 8192));
    CHECK(wcsstr(xml_buf, L"</DATABASE>") == NULL);
    CHECK(SdbGrabMatchingInfo(dll_path, 5u | 0x20000000u, xml_multi));
    CHECK(read_utf16le_file(xml_multi, xml_buf, 8192));
    CHECK(wcsstr(xml_buf, L"NAME=\"sample.exe\"") != NULL);
    CHECK(wcsstr(xml_buf, L"NAME=\"module.dll\"") != NULL);
    CHECK(wcsstr(xml_buf, L"</DATABASE>") != NULL);

    /* SdbGrabMatchingInfoEx with guest callback editing first tag and aborting (-1) on second. */
    CallbackCtx cb_ctx;
    memset(&cb_ctx, 0, sizeof(cb_ctx));
    int ex_rc = SdbGrabMatchingInfoEx(exe_path, 1u, xml_cb, grab_callback, &cb_ctx);
    CHECK(ex_rc == -1);
    CHECK(cb_ctx.calls == 2 && cb_ctx.saw_relative && cb_ctx.saw_size_attr);
    CHECK(read_utf16le_file(xml_cb, xml_buf, 8192));
    CHECK(wcsstr(xml_buf, L"<MATCHING_FILE NAME=\"guest_edited.exe\" />") != NULL);

    /* Cleanup temp artifacts. */
    CHECK(DeleteFileW(xml_cb));
    CHECK(DeleteFileW(xml_multi));
    CHECK(DeleteFileW(xml_drv));
    CHECK(DeleteFileW(xml_priv));
    CHECK(DeleteFileW(txt_path));
    CHECK(DeleteFileW(sys_path));
    CHECK(DeleteFileW(dll_path));
    CHECK(DeleteFileW(exe_path));
    CHECK(RemoveDirectoryW(scan_dir));
    CHECK(DeleteFileW(sdb_file));
    CHECK(DeleteFileW(noid_file));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(app));

    puts("PASS zero_appcompat");
    return 0;
}
