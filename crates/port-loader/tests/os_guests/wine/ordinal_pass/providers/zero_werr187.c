// Dynamic Win64 guest test for verified guest-local wer.dll AppCompat XML
// attachment export:
//   WerpAddAppCompatData
// Also verifies WerpRestartApplication remains withheld (requires process
// termination and external process launch).
// Strictly guest-local: isolates TMP/TEMP inside a private directory under
// guest GetTempPathW, writes minimal synthetic PE64 files, verifies attached
// AppCompat.txt XML content and extraction, tests unaligned and guard-page
// inputs, and cleans up all created files, directories, and env vars.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name != NULL)

#define PAGE_STRIDE 0x4000u

#define HR_OK          ((HRESULT)0x00000000L)
#define HR_INVALIDARG  ((HRESULT)0x80070057L)

#define WER_REP_APP_CRASH          2u
#define WER_FILE_OTHER             5u
#define WER_EXPECTED_APPCOMPAT_FLG 0x01010003u

typedef HRESULT (WINAPI *fn_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpAddAppCompatData)(HANDLE, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerpGetNumFiles)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetFileByIndex)(
    HANDLE, DWORD, DWORD *, DWORD *, LPCWSTR *, LPCWSTR *, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetFilePathByIndex)(HANDLE, DWORD, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpExtractReportFiles)(HANDLE, LPCWSTR, HANDLE);

static void join_w(WCHAR *dst, size_t cap, const WCHAR *dir, const WCHAR *leaf) {
    size_t dlen = wcslen(dir);
    size_t llen = wcslen(leaf);
    while (dlen > 0 && (dir[dlen - 1] == L'\\' || dir[dlen - 1] == L'/')) {
        dlen--;
    }
    if (dlen + 1 + llen + 1 > cap) {
        dst[0] = L'\0';
        return;
    }
    memcpy(dst, dir, dlen * sizeof(WCHAR));
    dst[dlen++] = L'\\';
    memcpy(dst + dlen, leaf, (llen + 1) * sizeof(WCHAR));
}

static void format_hex8_w(WCHAR *dst, DWORD v) {
    static const WCHAR hex[16] = {
        L'0', L'1', L'2', L'3', L'4', L'5', L'6', L'7',
        L'8', L'9', L'A', L'B', L'C', L'D', L'E', L'F'
    };
    for (int i = 7; i >= 0; i--) {
        dst[7 - i] = hex[(v >> (i * 4)) & 0xFu];
    }
    dst[8] = L'\0';
}

static void put_le16(BYTE *p, uint16_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put_le32(BYTE *p, uint32_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
    p[2] = (BYTE)((v >> 16) & 0xFFu);
    p[3] = (BYTE)((v >> 24) & 0xFFu);
}

static int write_minimal_pe64(LPCWSTR path, uint32_t timestamp, uint32_t pe_checksum) {
    BYTE img[512];
    memset(img, 0, sizeof(img));
    img[0] = 'M';
    img[1] = 'Z';
    put_le32(img + 0x3c, 0x80u);
    img[0x80] = 'P';
    img[0x81] = 'E';
    img[0x82] = 0;
    img[0x83] = 0;
    put_le16(img + 0x84, 0x8664u);
    put_le32(img + 0x88, timestamp);
    put_le16(img + 0x94, 0x00F0u);
    put_le16(img + 0x98, 0x020Bu);
    put_le16(img + 0x98 + 44, 14u);
    put_le16(img + 0x98 + 46, 30u);
    put_le32(img + 0x98 + 64, pe_checksum);

    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(fh, img, (DWORD)sizeof(img), &written, NULL)
              && written == (DWORD)sizeof(img);
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

static int write_ascii_file(LPCWSTR path, const char *text) {
    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    DWORD len = (DWORD)strlen(text);
    DWORD written = 0;
    BOOL ok = (len == 0) || (WriteFile(fh, text, len, &written, NULL) && written == len);
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

static int read_entire_file(LPCWSTR path, BYTE *buf, DWORD cap, DWORD *out_len) {
    HANDLE fh = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    DWORD total = 0;
    while (total < cap) {
        DWORD got = 0;
        if (!ReadFile(fh, buf + total, cap - total, &got, NULL)) {
            CloseHandle(fh);
            return 0;
        }
        if (got == 0) break;
        total += got;
    }
    if (!CloseHandle(fh)) return 0;
    *out_len = total;
    return 1;
}

static int ends_with_icase_w(const WCHAR *s, const WCHAR *suffix) {
    size_t slen = wcslen(s);
    size_t xlen = wcslen(suffix);
    if (slen < xlen) return 0;
    const WCHAR *tail = s + (slen - xlen);
    for (size_t i = 0; i < xlen; i++) {
        WCHAR a = tail[i];
        WCHAR b = suffix[i];
        if (a >= L'A' && a <= L'Z') a = (WCHAR)(a + 32);
        if (b >= L'A' && b <= L'Z') b = (WCHAR)(b + 32);
        if (a != b) return 0;
    }
    return 1;
}

static int utf16le_contains_w(const BYTE *raw, DWORD raw_len, const WCHAR *needle) {
    if (raw_len < 2 || (raw_len & 1u) != 0) return 0;
    size_t nlen = wcslen(needle);
    if (nlen == 0) return 1;
    size_t units = (size_t)(raw_len / 2u);
    if (units < nlen) return 0;
    for (size_t i = 0; i + nlen <= units; i++) {
        size_t j = 0;
        for (; j < nlen; j++) {
            size_t off = (i + j) * 2u;
            WCHAR c = (WCHAR)((uint16_t)raw[off] | ((uint16_t)raw[off + 1] << 8));
            if (c != needle[j]) break;
        }
        if (j == nlen) return 1;
    }
    return 0;
}

static int count_bom_units(const BYTE *raw, DWORD raw_len) {
    int count = 0;
    for (DWORD off = 0; off + 1 < raw_len; off += 2) {
        if (raw[off] == 0xFFu && raw[off + 1] == 0xFEu) {
            count++;
        }
    }
    return count;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    CHECK(k32 != NULL && wer != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(wer));

    BIND(wer, WerReportCreate, fn_WerReportCreate);
    BIND(wer, WerReportCloseHandle, fn_WerReportCloseHandle);
    BIND(wer, WerpAddAppCompatData, fn_WerpAddAppCompatData);
    BIND(wer, WerpGetNumFiles, fn_WerpGetNumFiles);
    BIND(wer, WerpGetFileByIndex, fn_WerpGetFileByIndex);
    BIND(wer, WerpGetFilePathByIndex, fn_WerpGetFilePathByIndex);
    BIND(wer, WerpExtractReportFiles, fn_WerpExtractReportFiles);

    // The unresolved export keeps its exception thunk.
    CHECK(GetProcAddress(wer, "WerpRestartApplication") != NULL);

    // Save original TMP / TEMP and construct a private guest sandbox.
    WCHAR orig_tmp[MAX_PATH], orig_temp[MAX_PATH];
    DWORD orig_tmp_len = GetEnvironmentVariableW(L"TMP", orig_tmp, MAX_PATH);
    DWORD orig_temp_len = GetEnvironmentVariableW(L"TEMP", orig_temp, MAX_PATH);

    WCHAR base_tmp[MAX_PATH];
    DWORD bt_len = GetTempPathW(MAX_PATH, base_tmp);
    CHECK(bt_len > 0 && bt_len < MAX_PATH - 48);

    WCHAR tag_hex[12];
    format_hex8_w(tag_hex, GetCurrentProcessId() ^ (GetTickCount() << 16));
    WCHAR root_leaf[32];
    wcscpy(root_leaf, L"werr187_");
    wcscat(root_leaf, tag_hex);

    WCHAR sandbox[MAX_PATH];
    join_w(sandbox, MAX_PATH, base_tmp, root_leaf);
    CHECK(CreateDirectoryW(sandbox, NULL));

    WCHAR dir_tmp[MAX_PATH], dir_app[MAX_PATH], dir_sub[MAX_PATH],
          dir_mods[MAX_PATH], dir_ext[MAX_PATH];
    join_w(dir_tmp, MAX_PATH, sandbox, L"tmp");
    join_w(dir_app, MAX_PATH, sandbox, L"app");
    join_w(dir_sub, MAX_PATH, dir_app, L"sub");
    join_w(dir_mods, MAX_PATH, sandbox, L"mods");
    join_w(dir_ext, MAX_PATH, sandbox, L"ext");
    CHECK(CreateDirectoryW(dir_tmp, NULL));
    CHECK(CreateDirectoryW(dir_app, NULL));
    CHECK(CreateDirectoryW(dir_sub, NULL));
    CHECK(CreateDirectoryW(dir_mods, NULL));
    CHECK(CreateDirectoryW(dir_ext, NULL));

    CHECK(SetEnvironmentVariableW(L"TMP", dir_tmp));
    CHECK(SetEnvironmentVariableW(L"TEMP", dir_tmp));

    WCHAR app_exe[MAX_PATH], sib_dll[MAX_PATH], sib_txt[MAX_PATH],
          sub_dll[MAX_PATH], mod_dll[MAX_PATH], missing_exe[MAX_PATH];
    join_w(app_exe, MAX_PATH, dir_app, L"app&test.exe");
    join_w(sib_dll, MAX_PATH, dir_app, L"aux_mod.dll");
    join_w(sib_txt, MAX_PATH, dir_app, L"notes.txt");
    join_w(sub_dll, MAX_PATH, dir_sub, L"deep.dll");
    join_w(mod_dll, MAX_PATH, dir_mods, L"crash.dll");
    join_w(missing_exe, MAX_PATH, dir_app, L"missing.exe");

    CHECK(write_minimal_pe64(app_exe, 0x65000000u, 0x12345678u));
    CHECK(write_minimal_pe64(sib_dll, 0x65000100u, 0x22223333u));
    CHECK(write_ascii_file(sib_txt, "privacy filter ignores non-binary files"));
    CHECK(write_minimal_pe64(sub_dll, 0x65000200u, 0x44445555u));
    CHECK(write_minimal_pe64(mod_dll, 0x65000300u, 0x66667777u));

    HANDLE h = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, NULL, &h) == HR_OK);
    CHECK(h != NULL);

    // 1. Negative validation: NULL / bogus handle, NULL app path, guard-page strings.
    CHECK(p_WerpAddAppCompatData(NULL, app_exe, NULL) == HR_INVALIDARG);
    CHECK(p_WerpAddAppCompatData((HANDLE)(uintptr_t)0x57459999u, app_exe, NULL) == HR_INVALIDARG);
    CHECK(p_WerpAddAppCompatData(h, NULL, NULL) == HR_INVALIDARG);

    {
        BYTE *region = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u,
                                            MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(region != NULL);
        BYTE *guard = region + PAGE_STRIDE;
        DWORD old_prot = 0;
        CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

        WCHAR *unterm = (WCHAR *)(void *)(guard - 4);
        unterm[0] = L'C';
        unterm[1] = L':';
        CHECK(p_WerpAddAppCompatData(h, (LPCWSTR)(const void *)guard, NULL) == HR_INVALIDARG);
        CHECK(p_WerpAddAppCompatData(h, unterm, NULL) == HR_INVALIDARG);
        CHECK(p_WerpAddAppCompatData(h, app_exe, (LPCWSTR)(const void *)guard) == HR_INVALIDARG);
        CHECK(p_WerpAddAppCompatData(h, app_exe, unterm) == HR_INVALIDARG);

        CHECK(VirtualFree(region, 0, MEM_RELEASE));
    }

    DWORD nfiles = 0xDEADu;
    CHECK(p_WerpGetNumFiles(h, &nfiles) == HR_OK && nfiles == 0u);

    // Track attached temp files for deterministic cleanup.
    WCHAR attached0[MAX_PATH] = {0};
    WCHAR attached1[MAX_PATH] = {0};
    WCHAR attached2[MAX_PATH] = {0};

    static BYTE xml_buf[65536];
    static BYTE ext_buf[65536];

    // 2. Positive single-app flow (pwzModPath == NULL) + extraction verification.
    CHECK(p_WerpAddAppCompatData(h, app_exe, NULL) == HR_OK);
    CHECK(p_WerpGetNumFiles(h, &nfiles) == HR_OK && nfiles == 1u);

    {
        DWORD ftype = 0, fflags = 0;
        LPCWSTR disp = NULL, fpath = NULL, cab = NULL, fpath_alt = NULL;
        CHECK(p_WerpGetFileByIndex(h, 0, &ftype, &fflags, &disp, &fpath, &cab) == HR_OK);
        CHECK(ftype == WER_FILE_OTHER);
        CHECK(fflags == WER_EXPECTED_APPCOMPAT_FLG);
        CHECK(disp != NULL && wcscmp(disp, L"AppCompat.txt") == 0);
        CHECK(fpath != NULL && ends_with_icase_w(fpath, L".appcompat.txt"));
        CHECK(p_WerpGetFilePathByIndex(h, 0, &fpath_alt) == HR_OK);
        CHECK(fpath_alt != NULL && wcscmp(fpath_alt, fpath) == 0);
        CHECK(wcslen(fpath) < MAX_PATH);
        wcscpy(attached0, fpath);

        DWORD raw_len = 0;
        CHECK(read_entire_file(attached0, xml_buf, (DWORD)sizeof(xml_buf), &raw_len));
        CHECK(raw_len >= 64u && (raw_len & 1u) == 0u);
        CHECK(xml_buf[0] == 0xFFu && xml_buf[1] == 0xFEu);
        CHECK(count_bom_units(xml_buf, raw_len) == 1);
        CHECK(utf16le_contains_w(xml_buf, raw_len,
                                 L"<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<DATABASE>\r\n"));
        CHECK(utf16le_contains_w(xml_buf, raw_len,
                                 L"<EXE NAME=\"app&amp;test.exe\" FILTER=\"CMI_FILTER_PRIVACY\">\r\n"));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"<MATCHING_FILE NAME=\"app&amp;test.exe\" "));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"SIZE=\"0x200\""));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"MODULE_TYPE=\"0x3\""));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"PE_CHECKSUM=\"0x12345678\""));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"LINK_DATE=\""));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"<MATCHING_FILE NAME=\"aux_mod.dll\" "));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"<MATCHING_FILE NAME=\"sub\\deep.dll\" "));
        CHECK(!utf16le_contains_w(xml_buf, raw_len, L"notes.txt"));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"</EXE>\r\n"));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"</DATABASE>\r\n"));

        // Extract via WerpExtractReportFiles and compare byte-for-byte.
        CHECK(p_WerpExtractReportFiles(h, dir_ext, NULL) == HR_OK);
        WCHAR ext_file[MAX_PATH];
        join_w(ext_file, MAX_PATH, dir_ext, L"AppCompat.txt");
        DWORD ext_len = 0;
        CHECK(read_entire_file(ext_file, ext_buf, (DWORD)sizeof(ext_buf), &ext_len));
        CHECK(ext_len == raw_len && memcmp(ext_buf, xml_buf, raw_len) == 0);
        CHECK(DeleteFileW(ext_file));
    }

    // 3. Positive dual app + module flow using odd-byte unaligned UTF-16 pointers.
    {
        BYTE raw_app[MAX_PATH * 2 + 8];
        BYTE raw_mod[MAX_PATH * 2 + 8];
        memset(raw_app, 0, sizeof(raw_app));
        memset(raw_mod, 0, sizeof(raw_mod));
        size_t app_bytes = (wcslen(app_exe) + 1) * sizeof(WCHAR);
        size_t mod_bytes = (wcslen(mod_dll) + 1) * sizeof(WCHAR);
        memcpy(raw_app + 1, app_exe, app_bytes);
        memcpy(raw_mod + 3, mod_dll, mod_bytes);

        CHECK(p_WerpAddAppCompatData(
            h,
            (LPCWSTR)(const void *)(raw_app + 1),
            (LPCWSTR)(const void *)(raw_mod + 3)) == HR_OK);
        CHECK(p_WerpGetNumFiles(h, &nfiles) == HR_OK && nfiles == 2u);

        LPCWSTR fpath = NULL;
        CHECK(p_WerpGetFilePathByIndex(h, 1, &fpath) == HR_OK && fpath != NULL);
        CHECK(wcslen(fpath) < MAX_PATH);
        wcscpy(attached1, fpath);

        DWORD raw_len = 0;
        CHECK(read_entire_file(attached1, xml_buf, (DWORD)sizeof(xml_buf), &raw_len));
        CHECK(xml_buf[0] == 0xFFu && xml_buf[1] == 0xFEu);
        CHECK(count_bom_units(xml_buf, raw_len) == 1);
        CHECK(utf16le_contains_w(xml_buf, raw_len,
                                 L"<EXE NAME=\"app&amp;test.exe\" FILTER=\"CMI_FILTER_PRIVACY\">"));
        CHECK(utf16le_contains_w(xml_buf, raw_len,
                                 L"<EXE NAME=\"crash.dll\" FILTER=\"CMI_FILTER_THISFILEONLY\">"));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"<MATCHING_FILE NAME=\"crash.dll\" "));
        CHECK(utf16le_contains_w(xml_buf, raw_len, L"PE_CHECKSUM=\"0x66667777\""));
    }

    // 4. Missing app path + valid module path: pass 1 skipped, pass 2 writes BOM + header.
    {
        CHECK(p_WerpAddAppCompatData(h, missing_exe, mod_dll) == HR_OK);
        CHECK(p_WerpGetNumFiles(h, &nfiles) == HR_OK && nfiles == 3u);

        LPCWSTR fpath = NULL;
        CHECK(p_WerpGetFilePathByIndex(h, 2, &fpath) == HR_OK && fpath != NULL);
        CHECK(wcslen(fpath) < MAX_PATH);
        wcscpy(attached2, fpath);

        DWORD raw_len = 0;
        CHECK(read_entire_file(attached2, xml_buf, (DWORD)sizeof(xml_buf), &raw_len));
        CHECK(xml_buf[0] == 0xFFu && xml_buf[1] == 0xFEu);
        CHECK(count_bom_units(xml_buf, raw_len) == 1);
        CHECK(utf16le_contains_w(xml_buf, raw_len,
                                 L"<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<DATABASE>\r\n"));
        CHECK(utf16le_contains_w(xml_buf, raw_len,
                                 L"<EXE NAME=\"crash.dll\" FILTER=\"CMI_FILTER_THISFILEONLY\">"));
    }

    // 5. Close report handle and confirm closed-handle rejection.
    CHECK(p_WerReportCloseHandle(h) == HR_OK);
    CHECK(p_WerpAddAppCompatData(h, app_exe, NULL) == HR_INVALIDARG);

    // Cleanup all created files & directories and restore TMP / TEMP.
    if (attached0[0]) (void)DeleteFileW(attached0);
    if (attached1[0]) (void)DeleteFileW(attached1);
    if (attached2[0]) (void)DeleteFileW(attached2);
    (void)DeleteFileW(app_exe);
    (void)DeleteFileW(sib_dll);
    (void)DeleteFileW(sib_txt);
    (void)DeleteFileW(sub_dll);
    (void)DeleteFileW(mod_dll);
    (void)RemoveDirectoryW(dir_sub);
    (void)RemoveDirectoryW(dir_app);
    (void)RemoveDirectoryW(dir_mods);
    (void)RemoveDirectoryW(dir_ext);
    (void)RemoveDirectoryW(dir_tmp);
    (void)RemoveDirectoryW(sandbox);

    if (orig_tmp_len > 0 && orig_tmp_len < MAX_PATH) {
        (void)SetEnvironmentVariableW(L"TMP", orig_tmp);
    } else {
        (void)SetEnvironmentVariableW(L"TMP", NULL);
    }
    if (orig_temp_len > 0 && orig_temp_len < MAX_PATH) {
        (void)SetEnvironmentVariableW(L"TEMP", orig_temp);
    } else {
        (void)SetEnvironmentVariableW(L"TEMP", NULL);
    }

    CHECK(FreeLibrary(wer));
    puts("PASS zero_werr187");
    return 0;
}
