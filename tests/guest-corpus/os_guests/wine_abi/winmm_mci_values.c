// Runtime-only Win64 guest. Requires synthetic WinMM and an absent MCI key.
// The temporary virtual registry alias is always removed. No audio or files.
#undef _WIN32_WINNT
#include "check.h"
#include <mmsystem.h>
#include <mmddk.h>
#include <stddef.h>

#define BIND(name)                                                  \
    __typeof__(&name) p_##name = (void *)GetProcAddress(mm, #name); \
    CHECK(p_##name)
static const WCHAR root[] = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\MCI";
static const WCHAR alias[] = L"PFMci12Values";
static const WCHAR dll[] = L"wine12_fixture_mci_values.dll";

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

static int pcm(HMODULE mm) {
    BIND(mciSendCommandW);
    BIND(mciSendStringA);
    BIND(mciGetDeviceIDA);
    CHECK(!p_mciSendStringA("open new type waveaudio alias prefs", NULL, 0, NULL));
    MCIDEVICEID id = p_mciGetDeviceIDA("prefs");
    CHECK(id);
    BYTE raw[sizeof(MCI_WAVE_SET_PARMS) + 2], before[sizeof(raw)];
    memset(raw, 0xcd, sizeof(raw));
    MCI_WAVE_SET_PARMS *p = (void *)(raw + 1);
    p->wFormatTag = WAVE_FORMAT_PCM;
    p->nChannels = 2;
    p->nSamplesPerSec = 48000;
    p->nAvgBytesPerSec = 288000;
    p->nBlockAlign = 6;
    p->wBitsPerSample = 24;
    memcpy(before, raw, sizeof(raw));
    const DWORD flags = MCI_WAVE_SET_FORMATTAG | MCI_WAVE_SET_CHANNELS | MCI_WAVE_SET_SAMPLESPERSEC |
                        MCI_WAVE_SET_AVGBYTESPERSEC | MCI_WAVE_SET_BLOCKALIGN | MCI_WAVE_SET_BITSPERSAMPLE;
    CHECK(!p_mciSendCommandW(id, MCI_SET, flags, (DWORD_PTR)p));
    CHECK(!memcmp(before, raw, sizeof(raw)));
    char out[32];
    CHECK(!p_mciSendStringA("status prefs bytespersec", out, sizeof(out), NULL));
    CHECK(!strcmp(out, "288000"));
    CHECK(p_mciSendStringA("set prefs channels 1 alignment 6", NULL, 0, NULL) == MCIERR_OUTOFRANGE);
    CHECK(!p_mciSendStringA("status prefs channels", out, sizeof(out), NULL));
    CHECK(!strcmp(out, "2"));
    CHECK(!p_mciSendStringA("set prefs channels 1 bitspersample 16", NULL, 0, NULL));
    CHECK(!p_mciSendStringA("status prefs bytespersec", out, sizeof(out), NULL));
    CHECK(!strcmp(out, "96000"));
    CHECK(!p_mciSendStringA("close prefs", NULL, 0, NULL));
    return 0;
}

static int exercise(HMODULE mm, HMODULE fixture) {
    BIND(mciSendStringA);
    BIND(mciSendStringW);
    BIND(mciGetDeviceIDW);
    typedef DWORD(WINAPI * state_fn)(void);
    state_fn state = (void *)GetProcAddress(fixture, "ProbeState");
    CHECK(state && !state());
    CHECK(!p_mciSendStringW(L"open PFMci12Values alias tokens wait", NULL, 0, NULL));
    MCIDEVICEID id = p_mciGetDeviceIDW(L"tokens");
    CHECK(id && state() == 0x01000000);
    char out[64];
    CHECK(
        !p_mciSendStringA("calculate tokens second 4 scale two first 1 negate wait", out, sizeof(out), NULL));
    CHECK(!strcmp(out, "-10"));
    CHECK(!p_mciSendStringA("calculate tokens second 7 notify", out, sizeof(out), NULL));
    CHECK(!strcmp(out, "7"));
    MSG msg;
    CHECK(PeekMessageW(&msg, NULL, MM_MCINOTIFY, MM_MCINOTIFY, PM_REMOVE));
    CHECK(msg.wParam == MCI_NOTIFY_SUCCESSFUL && msg.lParam == (LPARAM)id);
    CHECK(!PeekMessageW(&msg, NULL, MM_MCINOTIFY, MM_MCINOTIFY, PM_REMOVE));
    WCHAR large[32];
    CHECK(!p_mciSendStringW(L"extend tokens value 23", large, 32, NULL));
    CHECK(!wcscmp(large, L"4294967319"));
    CHECK(p_mciSendStringA("calculate tokens first", out, sizeof(out), NULL) == MCIERR_BAD_INTEGER);
    CHECK(p_mciSendStringA("pointer tokens window 99", out, sizeof(out), NULL) ==
          MCIERR_UNSUPPORTED_FUNCTION);
    CHECK(state() == 0x01000300);
    CHECK(!p_mciSendStringW(L"close tokens", NULL, 0, NULL));
    CHECK(state() == 0x01010300);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE mm = LoadLibraryW(L"winmm.dll");
    CHECK(mm && synthetic(mm));
    CHECK(!pcm(mm));
    HKEY key = NULL;
    CHECK(RegOpenKeyExW(HKEY_LOCAL_MACHINE, root, 0, KEY_QUERY_VALUE, &key) == ERROR_FILE_NOT_FOUND);
    HMODULE fixture = LoadLibraryW(dll);
    CHECK(fixture);
    DWORD disp = 0;
    int result = 1;
    if (!RegCreateKeyExW(HKEY_LOCAL_MACHINE, root, 0, NULL, REG_OPTION_VOLATILE, KEY_SET_VALUE, NULL, &key,
                         &disp)) {
        if (disp == REG_CREATED_NEW_KEY &&
            !RegSetValueExW(key, alias, 0, REG_SZ, (const BYTE *)dll, sizeof(dll))) {
            result = exercise(mm, fixture);
            if (RegDeleteValueW(key, alias))
                result = 1;
        }
        if (RegCloseKey(key))
            result = 1;
        if (disp == REG_CREATED_NEW_KEY && RegDeleteKeyW(HKEY_LOCAL_MACHINE, root))
            result = 1;
    }
    if (!FreeLibrary(fixture))
        result = 1;
    CHECK(!result);
    puts("winmm_mci_values OK");
    return 0;
}
