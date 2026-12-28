// Dynamic Win64 guest test for verified guest-local shdocvw.dll retail exports:
//   #228 (SafeOpenPromptForShellExec, ordinal-only per Wine 12 spec)
//   DllRegisterWindowClasses (named @ export per Wine 12 spec)
#undef _WIN32_WINNT
#include "check.h"

typedef DWORD (WINAPI *safe_open_prompt_fn)(HWND, LPCWSTR, LPCWSTR, DWORD, void *);
typedef BOOL  (WINAPI *dll_reg_wnd_classes_fn)(const void *);

#define ERR_SUCCESS           0u
#define ERR_INVALID_PARAMETER 87u
#define ERR_CANCELLED         1223u

#define HR_OK                 ((HRESULT)0x00000000L)
#define HR_POINTER            ((HRESULT)0x80004003L)
#define HR_NOINTERFACE        ((HRESULT)0x80004002L)

#define PROC_ATTR_SAFE_OPEN_ORIGIN_CLAIM 0x00020011u
#define SAFE_OPEN_CLAIM_SIZE             0x20Cu

static const GUID IID_PROCESS_CREATION_PROPERTIES = {
    0xa8cfdc36u, 0x0812u, 0x41e8u,
    { 0x82, 0x2a, 0x0b, 0x69, 0xe4, 0x30, 0xa4, 0x12 }
};

typedef struct MockAttrVtbl MockAttrVtbl;

typedef struct MockAttrObj {
    const MockAttrVtbl *lpVtbl;
    LONG refs;
    int qi_calls;
    int update_calls;
    int release_calls;
    BOOL accept_iid;
    DWORD_PTR last_attr;
    DWORD last_size;
    DWORD last_flags;
    WCHAR last_path[260];
} MockAttrObj;

struct MockAttrVtbl {
    HRESULT (WINAPI *QueryInterface)(MockAttrObj *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(MockAttrObj *);
    ULONG   (WINAPI *Release)(MockAttrObj *);
    HRESULT (WINAPI *slot3)(MockAttrObj *);
    HRESULT (WINAPI *slot4)(MockAttrObj *);
    HRESULT (WINAPI *slot5)(MockAttrObj *);
    HRESULT (WINAPI *slot6)(MockAttrObj *);
    HRESULT (WINAPI *slot7)(MockAttrObj *);
    HRESULT (WINAPI *slot8)(MockAttrObj *);
    HRESULT (WINAPI *slot9)(MockAttrObj *);
    HRESULT (WINAPI *UpdateProcThreadAttribute)(MockAttrObj *, DWORD_PTR, const void *, DWORD);
};

static HRESULT WINAPI mock_qi(MockAttrObj *self, const GUID *riid, void **ppv) {
    self->qi_calls++;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid || !self->accept_iid) return HR_NOINTERFACE;
    if (memcmp(riid, &IID_PROCESS_CREATION_PROPERTIES, sizeof(GUID)) == 0) {
        self->refs++;
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI mock_addref(MockAttrObj *self) {
    return (ULONG)(++self->refs);
}

static ULONG WINAPI mock_release(MockAttrObj *self) {
    self->release_calls++;
    return (ULONG)(--self->refs);
}

static HRESULT WINAPI mock_noop(MockAttrObj *self) {
    (void)self;
    return HR_OK;
}

static HRESULT WINAPI mock_update_attr(
    MockAttrObj *self,
    DWORD_PTR attr,
    const void *value,
    DWORD cb_size
) {
    self->update_calls++;
    self->last_attr = attr;
    self->last_size = cb_size;
    self->last_flags = 0;
    memset(self->last_path, 0, sizeof(self->last_path));
    if (value && cb_size == SAFE_OPEN_CLAIM_SIZE) {
        memcpy(&self->last_flags, value, sizeof(DWORD));
        memcpy(self->last_path, (const BYTE *)value + 4, sizeof(self->last_path));
    }
    return HR_OK;
}

static const MockAttrVtbl g_mock_vtbl = {
    mock_qi,
    mock_addref,
    mock_release,
    mock_noop,
    mock_noop,
    mock_noop,
    mock_noop,
    mock_noop,
    mock_noop,
    mock_noop,
    mock_update_attr
};

static void reset_mock(MockAttrObj *obj, BOOL accept_iid) {
    memset(obj, 0, sizeof(*obj));
    obj->lpVtbl = &g_mock_vtbl;
    obj->refs = 1;
    obj->accept_iid = accept_iid;
}

static BOOL write_temp_file(LPCWSTR path, const char *bytes, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, bytes, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    CHECK(k32 != NULL && shdocvw != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(shdocvw));

    // Verify Wine 12 export visibility: #228 ordinal-only, DllRegisterWindowClasses named-only.
    safe_open_prompt_fn p_safe_open =
        (safe_open_prompt_fn)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(228));
    CHECK(p_safe_open != NULL);
    CHECK(GetProcAddress(shdocvw, "SafeOpenPromptForShellExec") == NULL);
    CHECK(GetProcAddress(shdocvw, "#228") == NULL);

    dll_reg_wnd_classes_fn p_reg_classes =
        (dll_reg_wnd_classes_fn)(void *)GetProcAddress(shdocvw, "DllRegisterWindowClasses");
    CHECK(p_reg_classes != NULL);
    CHECK(GetProcAddress(shdocvw, MAKEINTRESOURCEA(112)) == NULL);

    // Prepare guest-local temp files for #228 SafeOpenPromptForShellExec.
    WCHAR temp_dir[MAX_PATH];
    WCHAR seed_file[MAX_PATH];
    WCHAR exe_path[MAX_PATH];
    WCHAR txt_path[MAX_PATH];
    WCHAR missing_exe[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);
    CHECK(GetTempFileNameW(temp_dir, L"sdr", 0, seed_file));
    CHECK(DeleteFileW(seed_file));
    CHECK(wcslen(seed_file) + 16 < MAX_PATH);
    wcscpy(exe_path, seed_file);
    wcscat(exe_path, L".exe");
    wcscpy(txt_path, seed_file);
    wcscat(txt_path, L".txt");
    wcscpy(missing_exe, seed_file);
    wcscat(missing_exe, L"_absent.exe");
    CHECK(write_temp_file(exe_path, "MZ", 2));
    CHECK(write_temp_file(txt_path, "ok", 2));

    // 1. #228 SafeOpenPromptForShellExec: negative pointer checks.
    CHECK(p_safe_open(NULL, (LPCWSTR)(uintptr_t)0x1234, NULL, 0, NULL) == ERR_INVALID_PARAMETER);
    CHECK(p_safe_open(NULL, NULL, (LPCWSTR)(uintptr_t)0x1234, 0, NULL) == ERR_INVALID_PARAMETER);
    CHECK(p_safe_open(NULL, NULL, NULL, 0, (void *)(uintptr_t)0x1234) == ERR_INVALID_PARAMETER);

    MockAttrObj site;
    reset_mock(&site, TRUE);

    // 2. dwFlags bit 0x2 clear: bypasses prompt even on existing .exe, delivers claim_flags = 0x01.
    CHECK(p_safe_open(NULL, exe_path, NULL, 0, &site) == ERR_SUCCESS);
    CHECK(site.qi_calls == 1 && site.update_calls == 1 && site.release_calls == 1 && site.refs == 1);
    CHECK(site.last_attr == PROC_ATTR_SAFE_OPEN_ORIGIN_CLAIM);
    CHECK(site.last_size == SAFE_OPEN_CLAIM_SIZE);
    CHECK(site.last_flags == 0x01u);
    CHECK(wcscmp(site.last_path, txt_path) != 0 && wcscmp(site.last_path, exe_path) == 0);

    // 3. dwFlags = 0x2 on existing dangerous .exe: cancels non-interactively without notifying site.
    reset_mock(&site, TRUE);
    CHECK(p_safe_open(NULL, exe_path, NULL, 0x2, &site) == ERR_CANCELLED);
    CHECK(site.qi_calls == 0 && site.update_calls == 0 && site.release_calls == 0 && site.refs == 1);

    // 4. dwFlags = 0x2 on existing benign .txt via unaligned odd-offset wide buffer -> 0x81.
    reset_mock(&site, TRUE);
    size_t txt_bytes = (wcslen(txt_path) + 1) * sizeof(WCHAR);
    BYTE unaligned_path[MAX_PATH * sizeof(WCHAR) + 4];
    memset(unaligned_path, 0x5A, sizeof(unaligned_path));
    memcpy(unaligned_path + 1, txt_path, txt_bytes);
    CHECK(p_safe_open(NULL, (LPCWSTR)(const void *)(unaligned_path + 1), NULL, 0x2, &site) == ERR_SUCCESS);
    CHECK(unaligned_path[0] == 0x5A && unaligned_path[1 + txt_bytes] == 0x5A);
    CHECK(site.qi_calls == 1 && site.update_calls == 1 && site.release_calls == 1 && site.refs == 1);
    CHECK(site.last_flags == 0x81u && wcscmp(site.last_path, txt_path) == 0);

    // 5. dwFlags = 0x2 on absent dangerous .exe -> WTGetSignatureInfo fallback returns 0, claim_flags = 0x85.
    reset_mock(&site, TRUE);
    CHECK(p_safe_open(NULL, missing_exe, NULL, 0x2, &site) == ERR_SUCCESS);
    CHECK(site.update_calls == 1 && site.last_flags == 0x85u);
    CHECK(wcscmp(site.last_path, missing_exe) == 0);

    // 6. Overlong path (> 260 WCHARs) truncates to 259 WCHARs + NUL terminator.
    reset_mock(&site, TRUE);
    WCHAR long_path[300];
    for (int i = 0; i < 276; ++i) long_path[i] = L'x';
    wcscpy(long_path + 276, L".txt");
    CHECK(p_safe_open(NULL, long_path, NULL, 0x2, &site) == ERR_SUCCESS);
    CHECK(site.update_calls == 1 && site.last_flags == 0x81u);
    CHECK(site.last_path[259] == 0 && wcslen(site.last_path) == 259);
    CHECK(wcsncmp(site.last_path, long_path, 259) == 0);

    // 7. NULL file with dwFlags = 0x2 delivers claim_flags = 0x81 and empty path.
    reset_mock(&site, TRUE);
    CHECK(p_safe_open(NULL, NULL, NULL, 0x2, &site) == ERR_SUCCESS);
    CHECK(site.update_calls == 1 && site.last_flags == 0x81u && site.last_path[0] == 0);

    // 8. Site declining IID still succeeds cleanly without calling slot 10 or Release.
    reset_mock(&site, FALSE);
    CHECK(p_safe_open(NULL, txt_path, NULL, 0x2, &site) == ERR_SUCCESS);
    CHECK(site.qi_calls == 1 && site.update_calls == 0 && site.release_calls == 0 && site.refs == 1);

    CHECK(DeleteFileW(exe_path));
    CHECK(DeleteFileW(txt_path));

    // 9. DllRegisterWindowClasses: descriptor validation, unaligned read, OCHost class & window.
    UnregisterClassW(L"OCHost", shdocvw);
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));

    CHECK(!p_reg_classes(NULL));
    CHECK(!p_reg_classes((const void *)(uintptr_t)0x1234));
    DWORD bad_size[2] = { 4u, 1u };
    DWORD bad_icc0[2] = { 8u, 0u };
    DWORD bad_icc2[2] = { 8u, 2u };
    CHECK(!p_reg_classes(bad_size));
    CHECK(!p_reg_classes(bad_icc0));
    CHECK(!p_reg_classes(bad_icc2));
    CHECK(!GetClassInfoW(shdocvw, L"OCHost", &wc));

    BYTE desc_raw[10];
    memset(desc_raw, 0xA5, sizeof(desc_raw));
    DWORD valid_size = 8u;
    DWORD valid_icc = 1u;
    memcpy(desc_raw + 1, &valid_size, 4);
    memcpy(desc_raw + 5, &valid_icc, 4);
    CHECK(p_reg_classes(desc_raw + 1));
    CHECK(desc_raw[0] == 0xA5 && desc_raw[9] == 0xA5);
    // Repeat call remains TRUE (idempotent).
    CHECK(p_reg_classes(desc_raw + 1));

    CHECK(GetClassInfoW(shdocvw, L"OCHost", &wc));
    CHECK(wc.style == CS_GLOBALCLASS);
    CHECK(wc.cbClsExtra == 0 && wc.cbWndExtra == (int)sizeof(void *));
    CHECK(wc.hbrBackground == (HBRUSH)(uintptr_t)2);
    CHECK(wc.lpfnWndProc != NULL && wc.hCursor != NULL);

    HWND hwnd = CreateWindowExW(
        0, L"OCHost", L"", WS_POPUP, 0, 0, 16, 16, NULL, NULL, shdocvw, NULL);
    CHECK(hwnd != NULL);
    SetWindowLongPtrW(hwnd, 0, (LONG_PTR)0x12345678);
    CHECK(GetWindowLongPtrW(hwnd, 0) == (LONG_PTR)0x12345678);
    CHECK(DestroyWindow(hwnd));
    CHECK(UnregisterClassW(L"OCHost", shdocvw));

    CHECK(FreeLibrary(shdocvw));
    puts("PASS zero_shdocvw_retail");
    return 0;
}
