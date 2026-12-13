// Runtime-only Win64 guest. Never create or change real registry keys. No
// modules are installed or loaded, no files are created and audio stays idle.
#undef _WIN32_WINNT
#include "check.h"
#include <mmsystem.h>
#include <mmddk.h>
#include <stddef.h>

#define BIND(name)                                                  \
    __typeof__(&name) p_##name = (void *)GetProcAddress(mm, #name); \
    CHECK(p_##name)
#define MCI_PATH L"Software\\Microsoft\\Windows NT\\CurrentVersion\\MCI"
#define MISSING L"open pf_missing_568_8191.pfmci12ext alias mapped"
#define ARR_LEN(a) (sizeof(a) / sizeof((a)[0]))
_Static_assert(sizeof(MCI_BREAK_PARMS) == 20 && offsetof(MCI_BREAK_PARMS, hwndBreak) == 12,
               "Win64 MCI_BREAK_PARMS");
_Static_assert(sizeof(MCI_WAVE_SET_PARMS) == 48 && offsetof(MCI_WAVE_SET_PARMS, wOutput) == 20,
               "Win64 MCI_WAVE_SET_PARMS");

static BOOL synthetic(HMODULE lib) {
    const IMAGE_DOS_HEADER *dos = (const void *)lib;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew != 0x80)
        return FALSE;
    const IMAGE_NT_HEADERS64 *nt = (void *)((BYTE *)lib + dos->e_lfanew);
    const IMAGE_SECTION_HEADER *sections = IMAGE_FIRST_SECTION(nt);
    return nt->Signature == IMAGE_NT_SIGNATURE && nt->FileHeader.NumberOfSections == 2 &&
           nt->OptionalHeader.FileAlignment == 4096 && nt->OptionalHeader.AddressOfEntryPoint == 0 &&
           !memcmp(sections[0].Name, ".rdata", 6) && !memcmp(sections[1].Name, ".text", 5);
}

static int inventory(HMODULE mm, DWORD *count, BOOL configured) {
    BIND(mciSendCommandW);
    BIND(mciSendStringW);
    BIND(mciSendStringA);
    BIND(mciGetDeviceIDA);
    MCI_SYSINFO_PARMSW p = {0};
    BYTE bytes[6] = {0x5a, 0, 0, 0, 0, 0x5a};
    p.lpstrReturn = (LPWSTR)(bytes + 1);
    p.dwRetSize = sizeof(DWORD);
    CHECK(!p_mciSendCommandW(MCI_ALL_DEVICE_ID, MCI_SYSINFO, MCI_SYSINFO_QUANTITY, (DWORD_PTR)&p));
    CHECK(bytes[0] == 0x5a && bytes[5] == 0x5a);
    memcpy(count, bytes + 1, sizeof(*count));
    CHECK(*count >= 1);
    p.dwRetSize = 3;
    CHECK(p_mciSendCommandW(MCI_ALL_DEVICE_ID, MCI_SYSINFO, MCI_SYSINFO_QUANTITY, (DWORD_PTR)&p) ==
          MCIERR_PARAM_OVERFLOW);
    char name[80] = {0};
    CHECK(!p_mciSendStringA("sysinfo all name 1", name, sizeof(name), NULL));
    CHECK(!strcmp(name, "waveaudio"));
    if (configured) {
        CHECK(!p_mciSendStringA("sysinfo all name 2", name, sizeof(name), NULL));
        CHECK(!strcmp(name, "PFMci12InventoryOnly"));
        CHECK(!GetModuleHandleW(L"wine12_no_such_mci_module_8191.drv"));
    }
    CHECK(p_mciSendStringW(MISSING, NULL, 0, NULL) ==
          (configured ? MCIERR_FILE_NOT_FOUND : MCIERR_EXTENSION_NOT_FOUND));
    CHECK(!p_mciGetDeviceIDA("mapped"));
    return 0;
}

static int command_limits(HMODULE mm, MCIDEVICEID id) {
    BIND(mciSendCommandW);
    BIND(mciSendStringW);
    BIND(mciSendStringA);
    BIND(mciGetDeviceIDA);
    BIND(mciGetYieldProc);
    CHECK(!p_mciGetDeviceIDA((LPCSTR)UINTPTR_MAX));
    CHECK(p_mciSendCommandW(id, MCI_STATUS, MCI_STATUS_ITEM, UINTPTR_MAX) == MCIERR_NULL_PARAMETER_BLOCK);
    WCHAR text[64] = L"status limits mode";
    CHECK(!p_mciSendStringW(text, text, ARR_LEN(text), NULL));
    CHECK(!wcscmp(text, L"stopped"));
    CHECK(!p_mciSendStringW(L"status limits output", text, ARR_LEN(text), NULL));
    CHECK(!wcscmp(text, L"mapper"));
    CHECK(!p_mciSendStringA("set limits audio left off", NULL, 0, NULL));
    CHECK(!p_mciSendStringA("set limits any output audio all on", NULL, 0, NULL));
    CHECK(p_mciSendStringA("set limits audio 3 off", NULL, 0, NULL) == MCIERR_OUTOFRANGE);
    CHECK(p_mciSendStringA("record limits", NULL, 0, NULL) == MCIERR_UNSUPPORTED_FUNCTION);
    MCI_BREAK_PARMS b = {0};
    b.nVirtKey = VK_F2;
    b.hwndBreak = (HWND)(UINT_PTR)0x200004321ULL;
    BYTE storage[sizeof(b) + 2];
    memset(storage, 0xcc, sizeof(storage));
    memcpy(storage + 1, &b, sizeof(b));
    CHECK(!p_mciSendCommandW(id, MCI_BREAK, MCI_BREAK_KEY | MCI_BREAK_HWND | MCI_NOTIFY,
                             (DWORD_PTR)(storage + 1)));
    CHECK(storage[0] == 0xcc && storage[sizeof(storage) - 1] == 0xcc);
    MSG msg;
    CHECK(PeekMessageW(&msg, NULL, MM_MCINOTIFY, MM_MCINOTIFY, PM_REMOVE));
    CHECK(msg.wParam == MCI_NOTIFY_SUCCESSFUL && msg.lParam == (LPARAM)id);
    CHECK(!PeekMessageW(&msg, NULL, MM_MCINOTIFY, MM_MCINOTIFY, PM_REMOVE));
    DWORD data = 0;
    YIELDPROC proc = p_mciGetYieldProc(id, &data);
    CHECK(proc && data == (0x43210000u | VK_F2));
    CHECK(!p_mciSendStringA("break limits off", NULL, 0, NULL));
    CHECK(p_mciGetYieldProc(id, &data) == proc && !data);
    CHECK(p_mciSendStringW(L"break limits on 256", NULL, 0, NULL) == MCIERR_OUTOFRANGE);
    CHECK(p_mciGetYieldProc(id, &data) == proc && !data);
    return 0;
}

struct setting {
    LPCWSTR key;
    LPCWSTR value;
    LPCWSTR data;
    HKEY handle;
    BOOL created;
    BOOL set;
};

static int setup(struct setting *s) {
    DWORD disp = 0;
    CHECK(!RegCreateKeyExW(HKEY_LOCAL_MACHINE, s->key, 0, NULL, REG_OPTION_VOLATILE, KEY_SET_VALUE, NULL,
                           &s->handle, &disp));
    CHECK(disp == REG_CREATED_NEW_KEY);
    s->created = TRUE;
    CHECK(!RegSetValueExW(s->handle, s->value, 0, REG_SZ, (const BYTE *)s->data,
                          (DWORD)((wcslen(s->data) + 1) * sizeof(WCHAR))));
    s->set = TRUE;
    return 0;
}

static int cleanup(struct setting *s) {
    int result = 0;
    if (s->set && RegDeleteValueW(s->handle, s->value))
        result = 1;
    if (s->handle && RegCloseKey(s->handle))
        result = 1;
    if (s->created && RegDeleteKeyW(HKEY_LOCAL_MACHINE, s->key))
        result = 1;
    return result;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE mm = LoadLibraryW(L"winmm.dll");
    CHECK(mm && synthetic(mm));
    BIND(mciSendStringW);
    BIND(mciGetDeviceIDW);
    struct setting entries[] = {
        {MCI_PATH, L"PFMci12InventoryOnly", L"wine12_no_such_mci_module_8191.drv", NULL, FALSE, FALSE},
        {MCI_PATH L" Extensions", L"pfmci12ext", L"waveaudio", NULL, FALSE, FALSE}};
    for (size_t i = 0; i < ARR_LEN(entries); ++i) {
        HKEY key = NULL;
        LSTATUS found = RegOpenKeyExW(HKEY_LOCAL_MACHINE, entries[i].key, 0, KEY_QUERY_VALUE, &key);
        if (found == ERROR_SUCCESS)
            RegCloseKey(key);
        CHECK(found == ERROR_FILE_NOT_FOUND);
    }
    DWORD before = 0, during = 0, after = 0;
    CHECK(!inventory(mm, &before, FALSE));
    int result = setup(&entries[0]) || setup(&entries[1]) || inventory(mm, &during, TRUE);
    for (size_t i = ARR_LEN(entries); i > 0; --i)
        result |= cleanup(&entries[i - 1]);
    CHECK(!result && during == before + 1);
    CHECK(!inventory(mm, &after, FALSE) && after == before);
    CHECK(!p_mciSendStringW(L"open waveaudio alias limits", NULL, 0, NULL));
    MCIDEVICEID id = p_mciGetDeviceIDW(L"LiMiTs");
    result = !id || command_limits(mm, id);
    CHECK(!p_mciSendStringW(L"close limits", NULL, 0, NULL));
    CHECK(!result && !p_mciGetDeviceIDW(L"limits"));
    puts("winmm_mci_limits OK");
    puts("PASS winmm_mci_limits");
    return 0;
}
