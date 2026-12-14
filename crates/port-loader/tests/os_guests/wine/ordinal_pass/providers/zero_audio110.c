// Verified Win64 dynamic guest test for win32u event-sound and session sound
// channel syscalls backed by win32u/audio110.rs:
//   NtUserDoSoundConnect,
//   NtUserDoSoundDisconnect,
//   NtUserPlayEventSound.
// Strictly guest-local: restores all temporary guest registry values, sound
// schemes, SoundSentry settings, WinEvent hooks, sound channel state, and
// temporary WAV files before exiting.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS             ((NTSTATUS)0x00000000L)
#define NT_STATUS_ACCESS_DENIED       ((NTSTATUS)0xC0000022L)
#define NT_STATUS_CANT_OPEN_ANONYMOUS ((NTSTATUS)0xC00000A6L)

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS 0u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif

#ifndef REG_SZ
#define REG_SZ 1u
#endif
#ifndef REG_EXPAND_SZ
#define REG_EXPAND_SZ 2u
#endif

#define SND_NOSTOP_FLAG 0x0010u

#define EVENT_SYSTEM_SOUND_ID 0x0001u
#define OBJID_SOUND_ID        (-11)

#define SOUND_SYSTEM_SHUTDOWN_ID    2
#define SOUND_SYSTEM_BEEP_ID        3
#define SOUND_SYSTEM_ERROR_ID       4
#define SOUND_SYSTEM_QUESTION_ID    5
#define SOUND_SYSTEM_WARNING_ID     6
#define SOUND_SYSTEM_INFORMATION_ID 7
#define SOUND_SYSTEM_MAXIMIZE_ID    8
#define SOUND_SYSTEM_MINIMIZE_ID    9
#define SOUND_SYSTEM_RESTOREUP_ID   10
#define SOUND_SYSTEM_RESTOREDOWN_ID 11
#define SOUND_SYSTEM_APPSTART_ID    12
#define SOUND_SYSTEM_MENUCOMMAND_ID 15
#define SOUND_SYSTEM_MENUPOPUP_ID   16

#define SPI_GETSOUNDSENTRY_ID 0x0040u
#define SPI_SETSOUNDSENTRY_ID 0x0041u
#define SSF_SOUNDSENTRYON_FL  0x0001u
#define SSF_AVAILABLE_FL      0x0002u
#define SSWF_TITLE_EFF        1u
#define SOUNDSENTRY_W64_SIZE  56u

#define GUARD_STRIDE 0x4000u

typedef NTSTATUS (WINAPI *PFN_NtUserDoSoundConnect)(VOID);
typedef NTSTATUS (WINAPI *PFN_NtUserDoSoundDisconnect)(VOID);
typedef BOOL     (WINAPI *PFN_NtUserPlayEventSound)(DWORD);

typedef NTSTATUS (WINAPI *PFN_NtImpersonateAnonymousToken)(HANDLE);
typedef BOOL     (WINAPI *PFN_RevertToSelf)(VOID);
typedef BOOL     (WINAPI *PFN_PlaySoundW)(LPCWSTR, HMODULE, DWORD);

typedef VOID (CALLBACK *PFN_WinEventProc)(
    HANDLE, DWORD, HWND, LONG, LONG, DWORD, DWORD
);
typedef HANDLE (WINAPI *PFN_SetWinEventHook)(
    DWORD, DWORD, HMODULE, PFN_WinEventProc, DWORD, DWORD, DWORD
);
typedef BOOL (WINAPI *PFN_UnhookWinEvent)(HANDLE);
typedef BOOL (WINAPI *PFN_SystemParametersInfoW)(UINT, UINT, PVOID, UINT);

typedef LONG (WINAPI *PFN_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LONG (WINAPI *PFN_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *PFN_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *PFN_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *PFN_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *PFN_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *PFN_RegCloseKey)(HKEY);

static PFN_NtUserDoSoundDisconnect g_disconnect_fn = NULL;
static volatile uint32_t g_event_count = 0;
static volatile DWORD    g_last_event  = 0;
static volatile HWND     g_last_hwnd   = (HWND)(uintptr_t)0xdeadbeefu;
static volatile LONG     g_last_obj    = 0;
static volatile LONG     g_last_child  = 0;
static volatile int      g_reentrant_disconnect = 0;
static volatile NTSTATUS g_reentrant_status     = -1;

static VOID CALLBACK sound_event_cb(
    HANDLE hook,
    DWORD event,
    HWND hwnd,
    LONG id_object,
    LONG id_child,
    DWORD tid,
    DWORD ms_time
) {
    (void)hook;
    (void)tid;
    (void)ms_time;
    g_event_count++;
    g_last_event = event;
    g_last_hwnd = hwnd;
    g_last_obj = id_object;
    g_last_child = id_child;
    if (g_reentrant_disconnect) {
        g_reentrant_disconnect = 0;
        g_reentrant_status = g_disconnect_fn();
    }
}

typedef struct {
    const WCHAR *subkey;
    const WCHAR *value_name;
    BOOL         had;
    DWORD        ty;
    BYTE         data[1024];
    DWORD        len;
} SavedRegSlot;

static void save_reg_slot(
    SavedRegSlot *slot,
    const WCHAR *subkey,
    const WCHAR *value_name,
    PFN_RegOpenKeyExW open_fn,
    PFN_RegQueryValueExW query_fn,
    PFN_RegCloseKey close_fn
) {
    memset(slot, 0, sizeof(*slot));
    slot->subkey = subkey;
    slot->value_name = value_name;
    slot->len = sizeof(slot->data);
    HKEY h = NULL;
    if (open_fn(HKEY_CURRENT_USER, subkey, 0, KEY_READ, &h) == ERROR_SUCCESS) {
        if (query_fn(h, value_name, NULL, &slot->ty, slot->data, &slot->len) == ERROR_SUCCESS) {
            slot->had = TRUE;
        }
        close_fn(h);
    }
}

static void restore_reg_slot(
    const SavedRegSlot *slot,
    PFN_RegCreateKeyExW create_fn,
    PFN_RegOpenKeyExW open_fn,
    PFN_RegSetValueExW set_fn,
    PFN_RegDeleteValueW del_val_fn,
    PFN_RegDeleteTreeW del_tree_fn,
    PFN_RegCloseKey close_fn
) {
    HKEY h = NULL;
    if (slot->had) {
        DWORD disp = 0;
        if (create_fn(HKEY_CURRENT_USER, slot->subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) == ERROR_SUCCESS) {
            (void)set_fn(h, slot->value_name, 0, slot->ty, slot->data, slot->len);
            close_fn(h);
        }
    } else if (slot->value_name != NULL) {
        if (open_fn(HKEY_CURRENT_USER, slot->subkey, 0, KEY_WRITE, &h) == ERROR_SUCCESS) {
            (void)del_val_fn(h, slot->value_name);
            close_fn(h);
        }
    } else {
        (void)del_tree_fn(HKEY_CURRENT_USER, slot->subkey);
    }
}

static int set_reg_wide_bytes(
    const WCHAR *subkey,
    const WCHAR *value_name,
    DWORD ty,
    const BYTE *raw_wide_bytes,
    DWORD byte_len,
    PFN_RegCreateKeyExW create_fn,
    PFN_RegSetValueExW set_fn,
    PFN_RegCloseKey close_fn
) {
    HKEY h = NULL;
    DWORD disp = 0;
    CHECK(create_fn(HKEY_CURRENT_USER, subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) == ERROR_SUCCESS);
    CHECK(set_fn(h, value_name, 0, ty, raw_wide_bytes, byte_len) == ERROR_SUCCESS);
    CHECK(close_fn(h) == ERROR_SUCCESS);
    return 0;
}

static void wr_u16(BYTE *p, size_t off, uint16_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u32(BYTE *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static uint32_t rd_u32(const BYTE *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static int write_silent_wav(const WCHAR *path, uint32_t frames) {
    const uint32_t data_bytes = frames * 4u; // 48 kHz, stereo, 16-bit PCM silence
    BYTE hdr[44];
    memset(hdr, 0, sizeof(hdr));
    memcpy(hdr + 0, "RIFF", 4);
    wr_u32(hdr, 4, 36u + data_bytes);
    memcpy(hdr + 8, "WAVE", 4);
    memcpy(hdr + 12, "fmt ", 4);
    wr_u32(hdr, 16, 16u);
    wr_u16(hdr, 20, 1u);
    wr_u16(hdr, 22, 2u);
    wr_u32(hdr, 24, 48000u);
    wr_u32(hdr, 28, 48000u * 4u);
    wr_u16(hdr, 32, 4u);
    wr_u16(hdr, 34, 16u);
    memcpy(hdr + 36, "data", 4);
    wr_u32(hdr, 40, data_bytes);

    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(h, hdr, sizeof(hdr), &written, NULL) && written == sizeof(hdr));

    BYTE zeros[4096];
    memset(zeros, 0, sizeof(zeros));
    uint32_t rem = data_bytes;
    while (rem > 0) {
        DWORD chunk = rem > sizeof(zeros) ? (DWORD)sizeof(zeros) : rem;
        CHECK(WriteFile(h, zeros, chunk, &written, NULL) && written == chunk);
        rem -= chunk;
    }
    CHECK(CloseHandle(h));
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE wmm  = LoadLibraryA("winmm.dll");
    HMODULE adv  = LoadLibraryA("advapi32.dll");
    HMODULE ntd  = GetModuleHandleA("ntdll.dll");
    CHECK(w32u && u32 && wmm && adv && ntd);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32) && is_port_builtin(wmm) && is_port_builtin(adv));

    BIND(w32u, NtUserDoSoundConnect, PFN_NtUserDoSoundConnect);
    BIND(w32u, NtUserDoSoundDisconnect, PFN_NtUserDoSoundDisconnect);
    BIND(w32u, NtUserPlayEventSound, PFN_NtUserPlayEventSound);
    g_disconnect_fn = pNtUserDoSoundDisconnect;

    BIND(ntd, NtImpersonateAnonymousToken, PFN_NtImpersonateAnonymousToken);
    BIND(adv, RevertToSelf, PFN_RevertToSelf);
    BIND(wmm, PlaySoundW, PFN_PlaySoundW);
    BIND(u32, SetWinEventHook, PFN_SetWinEventHook);
    BIND(u32, UnhookWinEvent, PFN_UnhookWinEvent);
    BIND(u32, SystemParametersInfoW, PFN_SystemParametersInfoW);

    BIND(adv, RegCreateKeyExW, PFN_RegCreateKeyExW);
    BIND(adv, RegOpenKeyExW, PFN_RegOpenKeyExW);
    BIND(adv, RegQueryValueExW, PFN_RegQueryValueExW);
    BIND(adv, RegSetValueExW, PFN_RegSetValueExW);
    BIND(adv, RegDeleteValueW, PFN_RegDeleteValueW);
    BIND(adv, RegDeleteTreeW, PFN_RegDeleteTreeW);
    BIND(adv, RegCloseKey, PFN_RegCloseKey);

    // Optional retail USER32 aliases (DoSoundConnect / DoSoundDisconnect) if wired.
    PFN_NtUserDoSoundConnect opt_u32_connect =
        (PFN_NtUserDoSoundConnect)(void *)GetProcAddress(u32, "DoSoundConnect");
    PFN_NtUserDoSoundDisconnect opt_u32_disconnect =
        (PFN_NtUserDoSoundDisconnect)(void *)GetProcAddress(u32, "DoSoundDisconnect");

    // Guard-page allocation with 0x4000 stride (page 0 RW, page 1 NOACCESS).
    BYTE *guard_base = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_base != NULL);
    BYTE *guard_boundary = guard_base + GUARD_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_boundary, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));

    // ------------------------------------------------------------------
    // 1. Connect / disconnect / double-disconnect / anonymous-token errors
    // ------------------------------------------------------------------
    (void)pNtUserDoSoundDisconnect();
    (void)pPlaySoundW(NULL, NULL, 0);

    SetLastError(0x1357u);
    CHECK(pNtUserDoSoundDisconnect() == NT_STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x1357u);

    CHECK(pNtUserDoSoundConnect() == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x1357u);

    // Reconnect while already connected tears down prior channel and succeeds.
    CHECK(pNtUserDoSoundConnect() == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x1357u);

    CHECK(pNtUserDoSoundDisconnect() == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x1357u);

    // Second disconnect fails with STATUS_ACCESS_DENIED.
    CHECK(pNtUserDoSoundDisconnect() == NT_STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x1357u);

    // Optional user32 DoSoundConnect/DoSoundDisconnect alias parity if present.
    if (opt_u32_connect && opt_u32_disconnect) {
        CHECK(opt_u32_disconnect() == NT_STATUS_ACCESS_DENIED);
        CHECK(opt_u32_connect() == NT_STATUS_SUCCESS);
        CHECK(pNtUserDoSoundDisconnect() == NT_STATUS_SUCCESS);
        CHECK(opt_u32_disconnect() == NT_STATUS_ACCESS_DENIED);
    }

    // Anonymous thread impersonation fails NtUserDoSoundConnect after disconnecting prior slot.
    CHECK(pNtUserDoSoundConnect() == NT_STATUS_SUCCESS);
    CHECK(pNtImpersonateAnonymousToken(GetCurrentThread()) == NT_STATUS_SUCCESS);
    SetLastError(0x2468u);
    CHECK(pNtUserDoSoundConnect() == NT_STATUS_CANT_OPEN_ANONYMOUS);
    CHECK(GetLastError() == 0x2468u);
    CHECK(pRevertToSelf());
    CHECK(pNtUserDoSoundDisconnect() == NT_STATUS_ACCESS_DENIED);

    // ------------------------------------------------------------------
    // 2. Guest sound scheme + real WAV output + unaligned/guard buffers
    // ------------------------------------------------------------------
    const WCHAR *k_sound_key = L"Control Panel\\Sound";
    const WCHAR *k_menu_cur  = L"AppEvents\\Schemes\\Apps\\.Default\\MenuPopup\\.Current";
    const WCHAR *k_menu_def  = L"AppEvents\\Schemes\\Apps\\.Default\\MenuPopup\\.Default";
    const WCHAR *k_open_cur  = L"AppEvents\\Schemes\\Apps\\.Default\\Open\\.Current";
    const WCHAR *k_open_def  = L"AppEvents\\Schemes\\Apps\\.Default\\Open\\.Default";

    SavedRegSlot saved_ext, saved_menu_cur, saved_menu_def, saved_open_cur, saved_open_def;
    save_reg_slot(&saved_ext, k_sound_key, L"ExtendedSounds", pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey);
    save_reg_slot(&saved_menu_cur, k_menu_cur, NULL, pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey);
    save_reg_slot(&saved_menu_def, k_menu_def, NULL, pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey);
    save_reg_slot(&saved_open_cur, k_open_cur, NULL, pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey);
    save_reg_slot(&saved_open_def, k_open_def, NULL, pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey);

    WCHAR temp_dir[260];
    memset(temp_dir, 0, sizeof(temp_dir));
    DWORD temp_len = GetTempPathW(260, temp_dir);
    CHECK(temp_len > 0 && temp_len < 220);

    WCHAR wav_path[300];
    wcscpy(wav_path, temp_dir);
    if (wav_path[wcslen(wav_path) - 1] != L'\\') {
        wcscat(wav_path, L"\\");
    }
    wcscat(wav_path, L"zero_audio110_menu.wav");
    CHECK(write_silent_wav(wav_path, 12000u) == 0);

    // Copy wav_path to an unaligned offset right up against the 0x4000 guard page.
    DWORD wav_bytes = (DWORD)((wcslen(wav_path) + 1u) * sizeof(WCHAR));
    CHECK(wav_bytes + 4u < GUARD_STRIDE);
    BYTE *unaligned_wav = guard_boundary - wav_bytes - 1u;
    memcpy(unaligned_wav, wav_path, wav_bytes);
    CHECK(set_reg_wide_bytes(k_menu_cur, NULL, REG_SZ, unaligned_wav, wav_bytes, pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey) == 0);
    CHECK(set_reg_wide_bytes(k_menu_def, NULL, REG_SZ, unaligned_wav, wav_bytes, pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey) == 0);

    // Populate Open\.Default with REG_EXPAND_SZ and remove Open\.Current to test fallback.
    const WCHAR *expand_wav = L"%TEMP%\\zero_audio110_menu.wav";
    DWORD exp_bytes = (DWORD)((wcslen(expand_wav) + 1u) * sizeof(WCHAR));
    BYTE *guard_exp = guard_boundary - exp_bytes;
    memcpy(guard_exp, expand_wav, exp_bytes);
    CHECK(set_reg_wide_bytes(k_open_def, NULL, REG_EXPAND_SZ, guard_exp, exp_bytes, pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey) == 0);
    (void)pRegDeleteTreeW(HKEY_CURRENT_USER, k_open_cur);

    // Enable ExtendedSounds using unaligned buffer near guard boundary.
    const WCHAR yes_str[] = L"yes";
    BYTE *unaligned_yes = guard_boundary - sizeof(yes_str) - 1u;
    memcpy(unaligned_yes, yes_str, sizeof(yes_str));
    CHECK(set_reg_wide_bytes(k_sound_key, L"ExtendedSounds", REG_SZ, unaligned_yes, (DWORD)sizeof(yes_str), pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey) == 0);

    // Subscribe to EVENT_SYSTEM_SOUND.
    HANDLE hook = pSetWinEventHook(
        EVENT_SYSTEM_SOUND_ID,
        EVENT_SYSTEM_SOUND_ID,
        NULL,
        sound_event_cb,
        0,
        GetCurrentThreadId(),
        0
    );
    CHECK(hook != NULL);

    // Disconnected: returns TRUE, no WinEvent callback, no audio playback started.
    g_event_count = 0;
    SetLastError(0x3141u);
    CHECK(pNtUserPlayEventSound(5u));
    CHECK(GetLastError() == 0x3141u);
    CHECK(g_event_count == 0u);
    CHECK(pPlaySoundW(NULL, NULL, SND_NOSTOP_FLAG));

    // Connected: MenuPopup (5) dispatches real WAV output + EVENT_SYSTEM_SOUND.
    CHECK(pNtUserDoSoundConnect() == NT_STATUS_SUCCESS);
    SetLastError(0x3141u);
    CHECK(pNtUserPlayEventSound(5u));
    CHECK(GetLastError() == 0x3141u);
    CHECK(g_event_count == 1u);
    CHECK(g_last_event == EVENT_SYSTEM_SOUND_ID);
    CHECK(g_last_hwnd == NULL);
    CHECK(g_last_obj == OBJID_SOUND_ID);
    CHECK(g_last_child == SOUND_SYSTEM_MENUPOPUP_ID);
    CHECK(!pPlaySoundW(NULL, NULL, SND_NOSTOP_FLAG));
    CHECK(pPlaySoundW(NULL, NULL, 0));
    CHECK(pPlaySoundW(NULL, NULL, SND_NOSTOP_FLAG));

    // Empty .Current explicitly disables sound even when .Default is set.
    const WCHAR empty_str[] = L"";
    BYTE *guard_empty = guard_boundary - sizeof(empty_str);
    memcpy(guard_empty, empty_str, sizeof(empty_str));
    CHECK(set_reg_wide_bytes(k_menu_cur, NULL, REG_SZ, guard_empty, (DWORD)sizeof(empty_str), pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey) == 0);
    CHECK(pNtUserPlayEventSound(5u));
    CHECK(g_event_count == 2u);
    CHECK(pPlaySoundW(NULL, NULL, SND_NOSTOP_FLAG));

    // Absent .Current falls back to .Default (with REG_EXPAND_SZ) for Open (7).
    CHECK(pNtUserPlayEventSound(7u));
    CHECK(g_event_count == 3u);
    CHECK(g_last_child == SOUND_SYSTEM_APPSTART_ID);
    CHECK(!pPlaySoundW(NULL, NULL, SND_NOSTOP_FLAG));
    CHECK(pPlaySoundW(NULL, NULL, 0));
    CHECK(pPlaySoundW(NULL, NULL, SND_NOSTOP_FLAG));

    // Verify all 14 retail playsndsrv event IDs (0..13), out-of-range clamp, and hi==1 a11y events.
    static const struct {
        DWORD id;
        LONG  expected_child;
    } k_routes[] = {
        { 0u,           SOUND_SYSTEM_BEEP_ID },
        { 1u,           SOUND_SYSTEM_ERROR_ID },
        { 2u,           SOUND_SYSTEM_QUESTION_ID },
        { 3u,           SOUND_SYSTEM_WARNING_ID },
        { 4u,           SOUND_SYSTEM_INFORMATION_ID },
        { 5u,           SOUND_SYSTEM_MENUPOPUP_ID },
        { 6u,           SOUND_SYSTEM_MENUCOMMAND_ID },
        { 8u,           SOUND_SYSTEM_SHUTDOWN_ID },
        { 9u,           SOUND_SYSTEM_RESTOREUP_ID },
        { 10u,          SOUND_SYSTEM_RESTOREDOWN_ID },
        { 11u,          SOUND_SYSTEM_MINIMIZE_ID },
        { 12u,          SOUND_SYSTEM_MAXIMIZE_ID },
        { 13u,          SOUND_SYSTEM_INFORMATION_ID },
        { 14u,          SOUND_SYSTEM_BEEP_ID },
        { 0x0002FFFFu,  SOUND_SYSTEM_BEEP_ID },
        { 0x00010000u,  SOUND_SYSTEM_BEEP_ID },
        { 0x00010005u,  SOUND_SYSTEM_BEEP_ID },
        { 0x00010099u,  SOUND_SYSTEM_BEEP_ID },
    };
    for (size_t i = 0; i < sizeof(k_routes) / sizeof(k_routes[0]); ++i) {
        uint32_t before = g_event_count;
        SetLastError(0x55AAu);
        CHECK(pNtUserPlayEventSound(k_routes[i].id));
        CHECK(GetLastError() == 0x55AAu);
        CHECK(g_event_count == before + 1u);
        CHECK(g_last_event == EVENT_SYSTEM_SOUND_ID);
        CHECK(g_last_hwnd == NULL);
        CHECK(g_last_obj == OBJID_SOUND_ID);
        CHECK(g_last_child == k_routes[i].expected_child);
    }
    (void)pPlaySoundW(NULL, NULL, 0);

    // ExtendedSounds = "no" suppresses both playback and WinEvent dispatch.
    const WCHAR no_str[] = L"no";
    BYTE *guard_no = guard_boundary - sizeof(no_str);
    memcpy(guard_no, no_str, sizeof(no_str));
    CHECK(set_reg_wide_bytes(k_sound_key, L"ExtendedSounds", REG_SZ, guard_no, (DWORD)sizeof(no_str), pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey) == 0);
    {
        uint32_t before = g_event_count;
        CHECK(pNtUserPlayEventSound(7u));
        CHECK(g_event_count == before);
        CHECK(pPlaySoundW(NULL, NULL, SND_NOSTOP_FLAG));
    }
    CHECK(set_reg_wide_bytes(k_sound_key, L"ExtendedSounds", REG_SZ, unaligned_yes, (DWORD)sizeof(yes_str), pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey) == 0);

    // ------------------------------------------------------------------
    // 3. SoundSentry integration with unaligned & 0x4000 guard-page checks
    // ------------------------------------------------------------------
    BYTE saved_ss[SOUNDSENTRY_W64_SIZE];
    memset(saved_ss, 0, sizeof(saved_ss));
    wr_u32(saved_ss, 0, SOUNDSENTRY_W64_SIZE);
    CHECK(pSystemParametersInfoW(SPI_GETSOUNDSENTRY_ID, SOUNDSENTRY_W64_SIZE, saved_ss, 0));

    // Unaligned SOUNDSENTRYW placed cleanly in page 0 (odd offset +1).
    BYTE *unaligned_ss = guard_base + 1u;
    memset(unaligned_ss, 0, SOUNDSENTRY_W64_SIZE);
    wr_u32(unaligned_ss, 0, SOUNDSENTRY_W64_SIZE);
    wr_u32(unaligned_ss, 4, SSF_SOUNDSENTRYON_FL | SSF_AVAILABLE_FL);
    wr_u32(unaligned_ss, 32, SSWF_TITLE_EFF);
    CHECK(pSystemParametersInfoW(SPI_SETSOUNDSENTRY_ID, SOUNDSENTRY_W64_SIZE, unaligned_ss, 0));

    // Exact end-of-page SOUNDSENTRYW abutting the 0x4000 NOACCESS guard page succeeds.
    BYTE *edge_ss = guard_boundary - SOUNDSENTRY_W64_SIZE;
    memset(edge_ss, 0, SOUNDSENTRY_W64_SIZE);
    wr_u32(edge_ss, 0, SOUNDSENTRY_W64_SIZE);
    CHECK(pSystemParametersInfoW(SPI_GETSOUNDSENTRY_ID, SOUNDSENTRY_W64_SIZE, edge_ss, 0));
    CHECK((rd_u32(edge_ss, 4) & SSF_SOUNDSENTRYON_FL) != 0u);
    CHECK(rd_u32(edge_ss, 32) == SSWF_TITLE_EFF);

    // Straddling the 0x4000 NOACCESS guard page fails cleanly without crashing.
    BYTE *straddle_ss = guard_boundary - 28u;
    wr_u32(straddle_ss, 0, SOUNDSENTRY_W64_SIZE);
    SetLastError(0);
    CHECK(!pSystemParametersInfoW(SPI_SETSOUNDSENTRY_ID, SOUNDSENTRY_W64_SIZE, straddle_ss, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!pSystemParametersInfoW(SPI_GETSOUNDSENTRY_ID, SOUNDSENTRY_W64_SIZE, straddle_ss, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // ------------------------------------------------------------------
    // 4. Re-entrant WinEvent hook calling NtUserDoSoundDisconnect (no deadlock)
    // ------------------------------------------------------------------
    g_reentrant_disconnect = 1;
    g_reentrant_status = -1;
    SetLastError(0x7777u);
    CHECK(pNtUserPlayEventSound(12u));
    CHECK(GetLastError() == 0x7777u);
    CHECK(g_last_child == SOUND_SYSTEM_MAXIMIZE_ID);
    CHECK(g_reentrant_status == NT_STATUS_SUCCESS);

    // Subsequent call after re-entrant disconnect delivers zero callbacks.
    {
        uint32_t before = g_event_count;
        CHECK(pNtUserPlayEventSound(12u));
        CHECK(g_event_count == before);
    }

    // ------------------------------------------------------------------
    // 5. Restore all guest-local state before exit
    // ------------------------------------------------------------------
    CHECK(pSystemParametersInfoW(SPI_SETSOUNDSENTRY_ID, SOUNDSENTRY_W64_SIZE, saved_ss, 0));
    CHECK(pUnhookWinEvent(hook));
    (void)pPlaySoundW(NULL, NULL, 0);
    (void)pNtUserDoSoundDisconnect();

    restore_reg_slot(&saved_ext, pRegCreateKeyExW, pRegOpenKeyExW, pRegSetValueExW, pRegDeleteValueW, pRegDeleteTreeW, pRegCloseKey);
    restore_reg_slot(&saved_menu_cur, pRegCreateKeyExW, pRegOpenKeyExW, pRegSetValueExW, pRegDeleteValueW, pRegDeleteTreeW, pRegCloseKey);
    restore_reg_slot(&saved_menu_def, pRegCreateKeyExW, pRegOpenKeyExW, pRegSetValueExW, pRegDeleteValueW, pRegDeleteTreeW, pRegCloseKey);
    restore_reg_slot(&saved_open_cur, pRegCreateKeyExW, pRegOpenKeyExW, pRegSetValueExW, pRegDeleteValueW, pRegDeleteTreeW, pRegCloseKey);
    restore_reg_slot(&saved_open_def, pRegCreateKeyExW, pRegOpenKeyExW, pRegSetValueExW, pRegDeleteValueW, pRegDeleteTreeW, pRegCloseKey);

    (void)DeleteFileW(wav_path);
    CHECK(VirtualFree(guard_base, 0, MEM_RELEASE));

    puts("PASS zero_audio110");
    return 0;
}
