// Dynamic Win64 guest regression for historical Windows NT 4.0 / Windows 2000
// shell32.dll change-notification receiver exports backed by
// crates/win32-rt/src/misc/shell32/shell196.rs:
//   #643 SHChangeNotifyReceive
//   #646 SHChangeRegistrationReceive
// Exercises named + ordinal resolution, genuine SHAllocShared CHANGEREGISTRATION
// packets (uCmd=1 register with inline PIDL at standard 0x20, odd-aligned 0x21,
// and wildcard uidl=0; uCmd=2 deregister), old-delivery and SHCNRF_NewDelivery
// (SHChangeNotification_Lock / Unlock) dispatch through the live notification
// table, SHChangeNotifySuspendResume interoperability, reentrant callback
// deregistration + DestroyWindow revalidation, malformed shared packets,
// unaligned guest PIDLs, and 0x4000-stride guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

#define GUARD_STRIDE             0x4000u
#define MSG_OLD                  0x8621u
#define MSG_NEW                  0x8622u

#define SHCR_REGISTER            1u
#define SHCR_DEREGISTER          2u

#define SHCNRF_SHELLLEVEL        0x0002
#define SHCNRF_NEWDELIVERY       0x8000

#define SHCNE_RENAMEITEM         0x00000001L
#define SHCNE_CREATE             0x00000002L
#define SHCNE_DELETE             0x00000004L
#define SHCNE_UPDATEITEM         0x00002000L
#define SHCNE_UPDATEIMAGE        0x00008000L
#define SHCNE_ASSOCCHANGED       0x08000000L

#define SHCNF_IDLIST             0x0000u
#define SHCNF_DWORD              0x0003u
#define SHCNF_PATHW              0x0005u
#define SHCNF_FLUSH              0x1000u
#define SHCNF_NO_CLIENTS         0x8000u

typedef struct {
    DWORD uCmd;
    DWORD ulID;
    DWORD hwnd;
    DWORD uMsg;
    LONG  fSources;
    LONG  lEvents;
    BOOL  fRecursive;
    DWORD uidl;
} TEST_CHANGEREGISTRATION;

_Static_assert(sizeof(TEST_CHANGEREGISTRATION) == 0x20, "CHANGEREGISTRATION size");
_Static_assert(offsetof(TEST_CHANGEREGISTRATION, uCmd) == 0x00, "uCmd offset");
_Static_assert(offsetof(TEST_CHANGEREGISTRATION, ulID) == 0x04, "ulID offset");
_Static_assert(offsetof(TEST_CHANGEREGISTRATION, hwnd) == 0x08, "hwnd offset");
_Static_assert(offsetof(TEST_CHANGEREGISTRATION, uMsg) == 0x0c, "uMsg offset");
_Static_assert(offsetof(TEST_CHANGEREGISTRATION, fSources) == 0x10, "fSources offset");
_Static_assert(offsetof(TEST_CHANGEREGISTRATION, lEvents) == 0x14, "lEvents offset");
_Static_assert(offsetof(TEST_CHANGEREGISTRATION, fRecursive) == 0x18, "fRecursive offset");
_Static_assert(offsetof(TEST_CHANGEREGISTRATION, uidl) == 0x1c, "uidl offset");

typedef void   (WINAPI *fn_SHChangeNotifyReceive)(LONG, UINT, const void *, const void *);
typedef BOOL   (WINAPI *fn_SHChangeRegistrationReceive)(HANDLE, DWORD);
typedef HANDLE (WINAPI *fn_SHChangeNotification_Lock)(HANDLE, DWORD, void ***, LONG *);
typedef BOOL   (WINAPI *fn_SHChangeNotification_Unlock)(HANDLE);
typedef BOOL   (WINAPI *fn_SHChangeNotifyDeregister)(ULONG);
typedef BOOL   (WINAPI *fn_SHChangeNotifySuspendResume)(BOOL, const void *, BOOL, DWORD);
typedef void  *(WINAPI *fn_SHSimpleIDListFromPath)(LPCWSTR);
typedef BOOL   (WINAPI *fn_SHGetPathFromIDListW)(const void *, LPWSTR);
typedef UINT   (WINAPI *fn_ILGetSize)(const void *);
typedef void   (WINAPI *fn_ILFree)(void *);

typedef HANDLE (WINAPI *fn_SHAllocShared)(const void *, DWORD, DWORD);
typedef void  *(WINAPI *fn_SHLockShared)(HANDLE, DWORD);
typedef BOOL   (WINAPI *fn_SHUnlockShared)(void *);
typedef BOOL   (WINAPI *fn_SHFreeShared)(HANDLE, DWORD);

typedef ATOM    (WINAPI *fn_RegisterClassW)(const WNDCLASSW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static fn_SHChangeRegistrationReceive g_reg_receive = NULL;
static fn_SHChangeNotification_Lock   g_lock = NULL;
static fn_SHChangeNotification_Unlock g_unlock = NULL;
static fn_SHGetPathFromIDListW        g_get_path = NULL;
static fn_ILGetSize                   g_il_size = NULL;
static fn_SHAllocShared               g_alloc_shared = NULL;
static fn_SHLockShared                g_lock_shared = NULL;
static fn_SHUnlockShared              g_unlock_shared = NULL;
static fn_SHFreeShared                g_free_shared = NULL;
static fn_DestroyWindow               g_destroy_window = NULL;
static fn_DefWindowProcW              g_def_wndproc = NULL;

typedef struct {
    HWND    hwnd;
    UINT    msg;
    LONG    event;
    BOOL    has_path0;
    BOOL    has_path1;
    wchar_t path0[MAX_PATH];
    wchar_t path1[MAX_PATH];
    UINT    raw0_size;
    DWORD   raw0_dword;
} SEEN_EVENT;

static SEEN_EVENT g_seen[16];
static int        g_seen_count = 0;
static DWORD      g_reentrant_dereg_id = 0;
static HWND       g_reentrant_destroy_hwnd = NULL;
static BOOL       g_reentrant_dereg_ok = FALSE;

static void reset_seen(void) {
    memset(g_seen, 0, sizeof(g_seen));
    g_seen_count = 0;
}

static HANDLE make_reg_packet(
    DWORD uCmd,
    DWORD ulID,
    HWND hwnd,
    DWORD uMsg,
    LONG fSources,
    LONG lEvents,
    BOOL fRecursive,
    DWORD uidl,
    const BYTE *pidl,
    UINT pidl_len,
    DWORD pid
) {
    DWORD total = 0x20u;
    if (pidl != NULL && pidl_len > 0 && uidl >= 0x20u) {
        total = uidl + pidl_len;
    }
    BYTE *buf = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, total);
    if (!buf) {
        return NULL;
    }
    TEST_CHANGEREGISTRATION hdr;
    hdr.uCmd = uCmd;
    hdr.ulID = ulID;
    hdr.hwnd = (DWORD)(uintptr_t)hwnd;
    hdr.uMsg = uMsg;
    hdr.fSources = fSources;
    hdr.lEvents = lEvents;
    hdr.fRecursive = fRecursive;
    hdr.uidl = uidl;
    memcpy(buf, &hdr, sizeof(hdr));
    if (pidl != NULL && pidl_len > 0 && uidl >= 0x20u) {
        memcpy(buf + uidl, pidl, pidl_len);
    }
    HANDLE h = g_alloc_shared(buf, total, pid);
    HeapFree(GetProcessHeap(), 0, buf);
    return h;
}

static DWORD read_packet_ulid(HANDLE h, DWORD pid) {
    BYTE *p = (BYTE *)g_lock_shared(h, pid);
    if (!p) {
        return 0xFFFFFFFFu;
    }
    DWORD id = 0;
    memcpy(&id, p + 4, sizeof(id));
    g_unlock_shared(p);
    return id;
}

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg != MSG_OLD && msg != MSG_NEW) {
        return g_def_wndproc(hwnd, msg, wp, lp);
    }

    LONG event = (LONG)lp;
    void **pair = (void **)(uintptr_t)wp;
    HANDLE hlock = NULL;
    if (msg == MSG_NEW) {
        pair = NULL;
        hlock = g_lock((HANDLE)(uintptr_t)wp, (DWORD)lp, &pair, &event);
    }

    if (pair != NULL && g_seen_count < (int)(sizeof(g_seen) / sizeof(g_seen[0]))) {
        SEEN_EVENT *slot = &g_seen[g_seen_count++];
        slot->hwnd = hwnd;
        slot->msg = msg;
        slot->event = event;
        if (pair[0] != NULL) {
            slot->raw0_size = g_il_size(pair[0]);
            if (slot->raw0_size >= 6u) {
                memcpy(&slot->raw0_dword, ((const BYTE *)pair[0]) + 2, sizeof(DWORD));
            }
            slot->has_path0 = g_get_path(pair[0], slot->path0);
        }
        if (pair[1] != NULL) {
            slot->has_path1 = g_get_path(pair[1], slot->path1);
        }
    }

    if (hlock != NULL) {
        g_unlock(hlock);
    }

    if (g_reentrant_dereg_id != 0) {
        DWORD id = g_reentrant_dereg_id;
        g_reentrant_dereg_id = 0;
        DWORD pid = GetCurrentProcessId();
        HANDLE pkt = make_reg_packet(SHCR_DEREGISTER, id, NULL, 0, 0, 0, FALSE, 0, NULL, 0, pid);
        if (pkt != NULL) {
            g_reentrant_dereg_ok = g_reg_receive(pkt, pid);
            g_free_shared(pkt, pid);
        }
    }
    if (g_reentrant_destroy_hwnd != NULL) {
        HWND victim = g_reentrant_destroy_hwnd;
        g_reentrant_destroy_hwnd = NULL;
        g_destroy_window(victim);
    }
    return 0;
}

int main(void) {
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(shell32 != NULL && shlwapi != NULL && user32 != NULL);

    BIND(shell32, fn_SHChangeNotifyReceive, SHChangeNotifyReceive);
    BIND(shell32, fn_SHChangeRegistrationReceive, SHChangeRegistrationReceive);
    void *ord643 = (void *)GetProcAddress(shell32, MAKEINTRESOURCEA(643));
    void *ord646 = (void *)GetProcAddress(shell32, MAKEINTRESOURCEA(646));
    CHECK(ord643 == (void *)p_SHChangeNotifyReceive);
    CHECK(ord646 == (void *)p_SHChangeRegistrationReceive);

    BIND(shell32, fn_SHChangeNotification_Lock, SHChangeNotification_Lock);
    BIND(shell32, fn_SHChangeNotification_Unlock, SHChangeNotification_Unlock);
    BIND(shell32, fn_SHChangeNotifyDeregister, SHChangeNotifyDeregister);
    BIND(shell32, fn_SHChangeNotifySuspendResume, SHChangeNotifySuspendResume);
    BIND(shell32, fn_SHSimpleIDListFromPath, SHSimpleIDListFromPath);
    BIND(shell32, fn_SHGetPathFromIDListW, SHGetPathFromIDListW);
    BIND(shell32, fn_ILGetSize, ILGetSize);
    BIND(shell32, fn_ILFree, ILFree);

    BIND(shlwapi, fn_SHAllocShared, SHAllocShared);
    BIND(shlwapi, fn_SHLockShared, SHLockShared);
    BIND(shlwapi, fn_SHUnlockShared, SHUnlockShared);
    BIND(shlwapi, fn_SHFreeShared, SHFreeShared);

    BIND(user32, fn_RegisterClassW, RegisterClassW);
    BIND(user32, fn_UnregisterClassW, UnregisterClassW);
    BIND(user32, fn_CreateWindowExW, CreateWindowExW);
    BIND(user32, fn_DestroyWindow, DestroyWindow);
    BIND(user32, fn_DefWindowProcW, DefWindowProcW);

    g_reg_receive = p_SHChangeRegistrationReceive;
    g_lock = p_SHChangeNotification_Lock;
    g_unlock = p_SHChangeNotification_Unlock;
    g_get_path = p_SHGetPathFromIDListW;
    g_il_size = p_ILGetSize;
    g_alloc_shared = p_SHAllocShared;
    g_lock_shared = p_SHLockShared;
    g_unlock_shared = p_SHUnlockShared;
    g_free_shared = p_SHFreeShared;
    g_destroy_window = p_DestroyWindow;
    g_def_wndproc = p_DefWindowProcW;

    const wchar_t *cls = L"ZeroShell196NotifyWnd";
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = cls;
    CHECK(p_RegisterClassW(&wc) != 0);

    HWND hwnd_a = p_CreateWindowExW(
        0, cls, L"a", WS_POPUP, 0, 0, 16, 16, NULL, NULL, wc.hInstance, NULL);
    HWND hwnd_b = p_CreateWindowExW(
        0, cls, L"b", WS_POPUP, 0, 0, 16, 16, NULL, NULL, wc.hInstance, NULL);
    CHECK(hwnd_a != NULL && hwnd_b != NULL);

    // Synthesize in-memory PIDLs without touching host VFS.
    void *root_pidl = p_SHSimpleIDListFromPath(L"C:\\shell196_guest");
    void *deep_pidl = p_SHSimpleIDListFromPath(L"C:\\shell196_guest\\sub\\one.txt");
    void *direct_pidl = p_SHSimpleIDListFromPath(L"C:\\shell196_guest\\direct.txt");
    void *renamed_pidl = p_SHSimpleIDListFromPath(L"C:\\shell196_guest\\sub\\two.txt");
    void *outside_pidl = p_SHSimpleIDListFromPath(L"C:\\other196\\x.txt");
    CHECK(root_pidl && deep_pidl && direct_pidl && renamed_pidl && outside_pidl);

    UINT root_sz = p_ILGetSize(root_pidl);
    UINT deep_sz = p_ILGetSize(deep_pidl);
    CHECK(root_sz >= 2u && deep_sz >= 2u);

    DWORD pid = GetCurrentProcessId();

    // 1. Register recursive SHCNRF_NewDelivery watch via genuine SHAllocShared packet (uidl = 0x20).
    HANDLE reg_new = make_reg_packet(
        SHCR_REGISTER,
        0,
        hwnd_a,
        MSG_NEW,
        SHCNRF_SHELLLEVEL | SHCNRF_NEWDELIVERY,
        SHCNE_CREATE | SHCNE_RENAMEITEM | SHCNE_UPDATEIMAGE | SHCNE_ASSOCCHANGED,
        TRUE,
        0x20u,
        (const BYTE *)root_pidl,
        root_sz,
        pid);
    CHECK(reg_new != NULL);
    CHECK(p_SHChangeRegistrationReceive(reg_new, pid) == TRUE);
    DWORD id_new = read_packet_ulid(reg_new, pid);
    CHECK(id_new != 0 && id_new != 0xFFFFFFFFu);
    CHECK(p_SHFreeShared(reg_new, pid) == TRUE);

    // 2. Register non-recursive old-delivery watch with odd-aligned inline PIDL (uidl = 0x21).
    HANDLE reg_old = make_reg_packet(
        SHCR_REGISTER,
        0,
        hwnd_a,
        MSG_OLD,
        SHCNRF_SHELLLEVEL,
        SHCNE_CREATE | SHCNE_DELETE,
        FALSE,
        0x21u,
        (const BYTE *)root_pidl,
        root_sz,
        pid);
    CHECK(reg_old != NULL);
    CHECK(p_SHChangeRegistrationReceive(reg_old, pid) == TRUE);
    DWORD id_old = read_packet_ulid(reg_old, pid);
    CHECK(id_old != 0 && id_old != 0xFFFFFFFFu && id_old != id_new);
    CHECK(p_SHFreeShared(reg_old, pid) == TRUE);

    // 3. Deliver recursive create with odd-aligned (+1 byte) PIDL and legacy SHCNF_PATHW | SHCNF_FLUSH.
    reset_seen();
    BYTE *odd_buf = (BYTE *)HeapAlloc(GetProcessHeap(), 0, deep_sz + 2u);
    CHECK(odd_buf != NULL);
    odd_buf[0] = 0xA5;
    memcpy(odd_buf + 1u, deep_pidl, deep_sz);
    odd_buf[1u + deep_sz] = 0x5A;
    p_SHChangeNotifyReceive(SHCNE_CREATE, SHCNF_PATHW | SHCNF_FLUSH, odd_buf + 1u, NULL);
    HeapFree(GetProcessHeap(), 0, odd_buf);

    // Outside path & SHCNF_NO_CLIENTS must not deliver.
    p_SHChangeNotifyReceive(SHCNE_CREATE, SHCNF_IDLIST | SHCNF_FLUSH, outside_pidl, NULL);
    p_SHChangeNotifyReceive(SHCNE_CREATE, SHCNF_NO_CLIENTS, deep_pidl, NULL);

    // Rename (outside -> inside).
    p_SHChangeNotifyReceive(SHCNE_RENAMEITEM, SHCNF_IDLIST | SHCNF_FLUSH, outside_pidl, renamed_pidl);

    // SHCNE_UPDATEIMAGE with packed SHChangeDWORDAsIDList PIDL + SHCNF_DWORD | SHCNF_FLUSH.
    BYTE img_pidl[12];
    memset(img_pidl, 0, sizeof(img_pidl));
    img_pidl[0] = 10;
    DWORD img_idx = 0x0000002Au;
    memcpy(img_pidl + 2, &img_idx, sizeof(img_idx));
    p_SHChangeNotifyReceive(SHCNE_UPDATEIMAGE, SHCNF_DWORD | SHCNF_FLUSH, img_pidl, NULL);

    // SHCNE_ASSOCCHANGED with NULL PIDLs.
    p_SHChangeNotifyReceive(SHCNE_ASSOCCHANGED, SHCNF_IDLIST | SHCNF_FLUSH, NULL, NULL);

    CHECK(g_seen_count == 4);
    CHECK(g_seen[0].hwnd == hwnd_a && g_seen[0].msg == MSG_NEW && g_seen[0].event == SHCNE_CREATE);
    CHECK(g_seen[0].has_path0 && _wcsicmp(g_seen[0].path0, L"C:\\shell196_guest\\sub\\one.txt") == 0);
    CHECK(!g_seen[0].has_path1);

    CHECK(g_seen[1].hwnd == hwnd_a && g_seen[1].msg == MSG_NEW && g_seen[1].event == SHCNE_RENAMEITEM);
    CHECK(g_seen[1].has_path0 && _wcsicmp(g_seen[1].path0, L"C:\\other196\\x.txt") == 0);
    CHECK(g_seen[1].has_path1 && _wcsicmp(g_seen[1].path1, L"C:\\shell196_guest\\sub\\two.txt") == 0);

    CHECK(g_seen[2].hwnd == hwnd_a && g_seen[2].msg == MSG_NEW && g_seen[2].event == SHCNE_UPDATEIMAGE);
    CHECK(g_seen[2].raw0_size == 12u && g_seen[2].raw0_dword == img_idx);

    CHECK(g_seen[3].hwnd == hwnd_a && g_seen[3].msg == MSG_NEW && g_seen[3].event == SHCNE_ASSOCCHANGED);

    // Direct child fires both new-delivery and old-delivery watches.
    reset_seen();
    p_SHChangeNotifyReceive(SHCNE_CREATE, SHCNF_IDLIST, direct_pidl, NULL);
    CHECK(g_seen_count == 2);

    // 4. Interop with SHChangeNotifySuspendResume on registrations created via SHChangeRegistrationReceive.
    CHECK(p_SHChangeNotifySuspendResume(TRUE, root_pidl, TRUE, 0) == TRUE);
    reset_seen();
    p_SHChangeNotifyReceive(SHCNE_CREATE, SHCNF_IDLIST, direct_pidl, NULL);
    CHECK(g_seen_count == 0);
    CHECK(p_SHChangeNotifySuspendResume(FALSE, root_pidl, TRUE, 0) == TRUE);
    p_SHChangeNotifyReceive(SHCNE_CREATE, SHCNF_IDLIST, direct_pidl, NULL);
    CHECK(g_seen_count == 2);

    // 5. Deregister both IDs via uCmd = 2 and verify double-deregister returns FALSE.
    DWORD ids[2] = { id_new, id_old };
    for (int i = 0; i < 2; i++) {
        HANDLE dereg = make_reg_packet(SHCR_DEREGISTER, ids[i], NULL, 0, 0, 0, FALSE, 0, NULL, 0, pid);
        CHECK(dereg != NULL);
        CHECK(p_SHChangeRegistrationReceive(dereg, pid) == TRUE);
        CHECK(p_SHChangeRegistrationReceive(dereg, pid) == FALSE);
        CHECK(p_SHFreeShared(dereg, pid) == TRUE);
    }
    reset_seen();
    p_SHChangeNotifyReceive(SHCNE_CREATE, SHCNF_IDLIST, direct_pidl, NULL);
    CHECK(g_seen_count == 0);

    // 6. Callback revalidation: wildcard watches (uidl = 0) on hwnd_a and hwnd_b.
    // During hwnd_a's callback, deregister hwnd_a via SHChangeRegistrationReceive(uCmd=2)
    // and destroy hwnd_b before hwnd_b can be delivered.
    HANDLE wild_a = make_reg_packet(
        SHCR_REGISTER, 0, hwnd_a, MSG_NEW, SHCNRF_SHELLLEVEL | SHCNRF_NEWDELIVERY,
        SHCNE_UPDATEITEM, TRUE, 0u, NULL, 0u, pid);
    HANDLE wild_b = make_reg_packet(
        SHCR_REGISTER, 0, hwnd_b, MSG_OLD, SHCNRF_SHELLLEVEL,
        SHCNE_UPDATEITEM, TRUE, 0u, NULL, 0u, pid);
    CHECK(wild_a != NULL && wild_b != NULL);
    CHECK(p_SHChangeRegistrationReceive(wild_a, pid) == TRUE);
    CHECK(p_SHChangeRegistrationReceive(wild_b, pid) == TRUE);
    DWORD wild_id_a = read_packet_ulid(wild_a, pid);
    DWORD wild_id_b = read_packet_ulid(wild_b, pid);
    CHECK(wild_id_a != 0 && wild_id_b != 0 && wild_id_a != wild_id_b);
    CHECK(p_SHFreeShared(wild_a, pid) == TRUE);
    CHECK(p_SHFreeShared(wild_b, pid) == TRUE);

    reset_seen();
    g_reentrant_dereg_id = wild_id_a;
    g_reentrant_destroy_hwnd = hwnd_b;
    g_reentrant_dereg_ok = FALSE;
    p_SHChangeNotifyReceive(SHCNE_UPDATEITEM, SHCNF_IDLIST | SHCNF_FLUSH, direct_pidl, NULL);
    CHECK(g_reentrant_dereg_ok == TRUE);
    CHECK(g_seen_count == 1 && g_seen[0].hwnd == hwnd_a);
    hwnd_b = NULL; // destroyed inside callback

    reset_seen();
    p_SHChangeNotifyReceive(SHCNE_UPDATEITEM, SHCNF_IDLIST | SHCNF_FLUSH, direct_pidl, NULL);
    CHECK(g_seen_count == 0);
    CHECK(p_SHChangeNotifyDeregister(wild_id_a) == FALSE);
    CHECK(p_SHChangeNotifyDeregister(wild_id_b) == FALSE);

    // 7. Negative handles, foreign PIDs, malformed shared packets, and invalid HWND.
    SetLastError(0);
    CHECK(p_SHChangeRegistrationReceive(NULL, pid) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(p_SHChangeRegistrationReceive(ev, pid) == FALSE);
    CHECK(CloseHandle(ev));

    BYTE tiny[16];
    memset(tiny, 0, sizeof(tiny));
    HANDLE h_tiny = p_SHAllocShared(tiny, sizeof(tiny), pid);
    CHECK(h_tiny != NULL);
    CHECK(p_SHChangeRegistrationReceive(h_tiny, pid) == FALSE);
    CHECK(p_SHChangeRegistrationReceive(h_tiny, 0) == FALSE);
    CHECK(p_SHChangeRegistrationReceive(h_tiny, pid ^ 0x5555u) == FALSE);
    CHECK(p_SHFreeShared(h_tiny, pid) == TRUE);

    // Unknown uCmd preserves ulID and returns FALSE.
    HANDLE h_bad_cmd = make_reg_packet(
        99u, 0xCAFEBABEu, hwnd_a, MSG_OLD, SHCNRF_SHELLLEVEL, SHCNE_CREATE, FALSE, 0u, NULL, 0u, pid);
    CHECK(h_bad_cmd != NULL);
    CHECK(p_SHChangeRegistrationReceive(h_bad_cmd, pid) == FALSE);
    CHECK(read_packet_ulid(h_bad_cmd, pid) == 0xCAFEBABEu);
    CHECK(p_SHFreeShared(h_bad_cmd, pid) == TRUE);

    // Overlapping uidl (< 0x20), out-of-bounds uidl, malformed inline PIDLs.
    static const BYTE bad_cb1[4] = { 1, 0, 0, 0 };
    static const BYTE bad_unterm[4] = { 4, 0, 0xAA, 0xBB };
    HANDLE bad_pkts[4] = {
        make_reg_packet(SHCR_REGISTER, 0x11223344u, hwnd_a, MSG_OLD, SHCNRF_SHELLLEVEL, SHCNE_CREATE, FALSE, 0x10u, NULL, 0u, pid),
        make_reg_packet(SHCR_REGISTER, 0x11223344u, hwnd_a, MSG_OLD, SHCNRF_SHELLLEVEL, SHCNE_CREATE, FALSE, 0x40u, NULL, 0u, pid),
        make_reg_packet(SHCR_REGISTER, 0x11223344u, hwnd_a, MSG_OLD, SHCNRF_SHELLLEVEL, SHCNE_CREATE, FALSE, 0x20u, bad_cb1, sizeof(bad_cb1), pid),
        make_reg_packet(SHCR_REGISTER, 0x11223344u, hwnd_a, MSG_OLD, SHCNRF_SHELLLEVEL, SHCNE_CREATE, FALSE, 0x20u, bad_unterm, sizeof(bad_unterm), pid),
    };
    for (int i = 0; i < 4; i++) {
        CHECK(bad_pkts[i] != NULL);
        CHECK(p_SHChangeRegistrationReceive(bad_pkts[i], pid) == FALSE);
        CHECK(read_packet_ulid(bad_pkts[i], pid) == 0x11223344u);
        CHECK(p_SHFreeShared(bad_pkts[i], pid) == TRUE);
    }

    // Valid uCmd == 1 with invalid HWND writes ulID = 0 and returns TRUE.
    HANDLE h_bad_hwnd = make_reg_packet(
        SHCR_REGISTER, 0xDEADBEEFu, (HWND)(uintptr_t)0x4, MSG_OLD,
        SHCNRF_SHELLLEVEL, SHCNE_CREATE, FALSE, 0u, NULL, 0u, pid);
    CHECK(h_bad_hwnd != NULL);
    CHECK(p_SHChangeRegistrationReceive(h_bad_hwnd, pid) == TRUE);
    CHECK(read_packet_ulid(h_bad_hwnd, pid) == 0u);
    CHECK(p_SHFreeShared(h_bad_hwnd, pid) == TRUE);

    // 8. 0x4000-stride guard page checks for SHChangeNotifyReceive (exact abutment vs 1-byte straddle).
    HANDLE guard_reg = make_reg_packet(
        SHCR_REGISTER, 0, hwnd_a, MSG_NEW, SHCNRF_SHELLLEVEL | SHCNRF_NEWDELIVERY,
        SHCNE_CREATE | SHCNE_RENAMEITEM, TRUE, 0u, NULL, 0u, pid);
    CHECK(guard_reg != NULL);
    CHECK(p_SHChangeRegistrationReceive(guard_reg, pid) == TRUE);
    DWORD guard_reg_id = read_packet_ulid(guard_reg, pid);
    CHECK(guard_reg_id != 0);
    CHECK(p_SHFreeShared(guard_reg, pid) == TRUE);

    BYTE *guard_region = (BYTE *)VirtualAlloc(
        NULL, GUARD_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_region != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_region + GUARD_STRIDE, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *boundary = guard_region + GUARD_STRIDE;

    // Exact PIDL abutment ending at guard boundary succeeds.
    reset_seen();
    BYTE *exact_pidl = boundary - deep_sz;
    memcpy(exact_pidl, deep_pidl, deep_sz);
    p_SHChangeNotifyReceive(SHCNE_CREATE, SHCNF_IDLIST | SHCNF_FLUSH, exact_pidl, NULL);
    CHECK(g_seen_count == 1 && g_seen[0].event == SHCNE_CREATE);

    // 1-byte straddle into PAGE_NOACCESS (pidl1, pidl2, and event == 0) must not fault or deliver.
    reset_seen();
    BYTE *straddle_pidl = boundary - (deep_sz - 1u);
    memcpy(straddle_pidl, deep_pidl, deep_sz - 1u);
    p_SHChangeNotifyReceive(SHCNE_CREATE, SHCNF_IDLIST | SHCNF_FLUSH, straddle_pidl, NULL);
    p_SHChangeNotifyReceive(SHCNE_RENAMEITEM, SHCNF_IDLIST | SHCNF_FLUSH, exact_pidl, straddle_pidl);
    p_SHChangeNotifyReceive(0, SHCNF_IDLIST | SHCNF_FLUSH, boundary, boundary);
    CHECK(g_seen_count == 0);

    CHECK(VirtualFree(guard_region, 0, MEM_RELEASE));
    CHECK(p_SHChangeNotifyDeregister(guard_reg_id) == TRUE);

    p_ILFree(outside_pidl);
    p_ILFree(renamed_pidl);
    p_ILFree(direct_pidl);
    p_ILFree(deep_pidl);
    p_ILFree(root_pidl);

    CHECK(p_DestroyWindow(hwnd_a));
    CHECK(p_UnregisterClassW(cls, wc.hInstance));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(shlwapi));
    CHECK(FreeLibrary(shell32));

    puts("PASS zero_shell196");
    return 0;
}
