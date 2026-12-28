#undef _WIN32_WINNT
#include "check.h"
/* Real message-only HWND. Neither the names in these PIDLs nor the folders
 * need to exist, as when a deleted item is reported to a Shell extension. */
typedef struct {
    const void *pidl;
    BOOL recursive;
} Watch;
typedef ULONG(WINAPI *Register)(HWND, int, LONG, UINT, int, const Watch *);
typedef BOOL(WINAPI *Unregister)(ULONG);
typedef void(WINAPI *Send)(LONG, UINT, const void *, const void *);
typedef HANDLE(WINAPI *Lock)(HANDLE, DWORD, void ***, LONG *);
typedef BOOL(WINAPI *Unlock)(HANDLE);
typedef BOOL(WINAPI *GetPidlPath)(const void *, WCHAR *);
typedef HWND(WINAPI *Worker)(WNDPROC, HWND, DWORD, DWORD, HMENU, LONG_PTR);
typedef void *(WINAPI *Simple)(LPCWSTR);
typedef void(WINAPI *FreePidl)(void *);
typedef BOOL(WINAPI *Parse)(LPCWSTR, GUID *);
static Lock lock;
static Unlock unlock;
static GetPidlPath get_path;
static WNDPROC def_proc;
static Unregister remove_nt;
static ULONG nt;
static int error_line, legacy_count, modern_count;
static void **pinned;
static HANDLE saved_lock, stale_section;
#define OLD (WM_APP + 71)
#define NEW (WM_APP + 72)
#define REQUIRE(x)                 \
    do {                           \
        if (!(x) && !error_line)   \
            error_line = __LINE__; \
    } while (0)
static int check_path(const void *item, const WCHAR *expected) {
    WCHAR path[MAX_PATH];
    return item && get_path(item, path) && !lstrcmpiW(path, expected);
}
static LRESULT CALLBACK client(HWND hwnd, UINT message, WPARAM wp, LPARAM lp) {
    if (message == OLD) {
        void **pair = (void **)wp;
        ++legacy_count;
        REQUIRE(lp == 1);
        REQUIRE(pair && check_path(pair[0], L"C:\\other\\old"));
        REQUIRE(pair && check_path(pair[1], L"C:\\watch\\moved"));
        return 0;
    }
    if (message == NEW) {
        ++modern_count;
        REQUIRE((DWORD)lp == GetCurrentProcessId());
        unsigned char unaligned[15];
        memset(unaligned, 0x5a, sizeof unaligned);
        void ***out = (void ***)(unaligned + 1);
        LONG *event = (LONG *)(unaligned + 9);
        REQUIRE(lock((HANDLE)wp, 0, out, event) == NULL);
        saved_lock = lock((HANDLE)wp, (DWORD)lp, out, event);
        REQUIRE(saved_lock != NULL);
        if (!saved_lock)
            return 0;
        LONG kind = 0;
        memcpy(&pinned, unaligned + 1, sizeof pinned);
        memcpy(&kind, unaligned + 9, sizeof kind);
        REQUIRE(unaligned[0] == 0x5a && unaligned[13] == 0x5a && kind == 2);
        REQUIRE(pinned && check_path(pinned[0], L"C:\\watch\\sub\\file"));
        REQUIRE(pinned && !pinned[1]);
        HANDLE other = lock((HANDLE)wp, (DWORD)lp, NULL, NULL);
        REQUIRE(other && other != saved_lock && unlock(other) && !unlock(other));
        REQUIRE(remove_nt(nt));
        stale_section = (HANDLE)wp;
        return 0;
    }
    return def_proc(hwnd, message, wp, lp);
}
int main(void) {
    HMODULE sh = LoadLibraryA("shell32.dll");
    HMODULE lw = LoadLibraryA("shlwapi.dll");
    HMODULE st = LoadLibraryA("windows.storage.dll");
    HMODULE user = LoadLibraryA("user32.dll");
    CHECK(sh && lw && st && user);
    def_proc = (void *)GetProcAddress(user, "DefWindowProcW");
    LONG_PTR(WINAPI * get_extra)(HWND, int) = (void *)GetProcAddress(user, "GetWindowLongPtrW");
    BOOL(WINAPI * destroy)(HWND) = (void *)GetProcAddress(user, "DestroyWindow");
    CHECK(def_proc && get_extra && destroy);
#define SLOT(module, n) ((void *)GetProcAddress(module, MAKEINTRESOURCEA(n)))
    Worker worker = SLOT(lw, 278);
    Register reg = SLOT(sh, 2);
    Register ntreg = SLOT(sh, 640);
    remove_nt = SLOT(sh, 641);
    Unregister dereg = SLOT(st, 4);
    Send notify = SLOT(lw, 394);
    lock = SLOT(st, 644);
    unlock = SLOT(sh, 645);
    get_path = (void *)GetProcAddress(sh, "SHGetPathFromIDListW");
    Simple simple = (void *)GetProcAddress(sh, "SHSimpleIDListFromPath");
    FreePidl free_pidl = (void *)GetProcAddress(sh, "ILFree");
    Parse parse = SLOT(sh, 704);
    CHECK(worker && reg && ntreg && remove_nt && dereg && notify && lock && unlock && get_path && simple &&
          free_pidl && parse);
    CHECK(!GetProcAddress(sh, "#640") && !GetProcAddress(sh, "NTSHChangeNotifyRegister"));
    CHECK(!GetProcAddress(lw, "SHChangeNotifyWrap") && !GetProcAddress(sh, "GUIDFromStringW"));
    GUID g = {0};
    CHECK(parse(L"{00112233-4455-6677-8899-AABBCCDDEEFF}", &g));
    CHECK(g.Data1 == 0x00112233 && g.Data2 == 0x4455 && g.Data4[7] == 0xff);
    CHECK(!parse(L"Class.ProgId", &g));
    HWND hwnd = worker(client, HWND_MESSAGE, 0, 0, NULL, 0x123456789abcdefLL);
    CHECK(hwnd && get_extra(hwnd, 0) == 0x123456789abcdefLL);
    void *root = simple(L"C:\\watch");
    CHECK(root);
    Watch watch = {root, FALSE};
    CHECK(!reg(hwnd, 2, 3, OLD, 0, &watch));
    ULONG old = reg(hwnd, 2, 3, OLD, 1, &watch);
    watch.recursive = TRUE;
    nt = ntreg(hwnd, 2, 3, NEW, 1, &watch);
    CHECK(old && nt && old != nt);
    free_pidl(root);
    notify(4, 0x1005, L"C:\\watch\\sub\\file", NULL);
    CHECK(!modern_count && !legacy_count);
    notify(2, 0x1005, L"C:\\watch\\sub\\file", NULL);
    if (error_line)
        fprintf(stderr, "callback assertion at %d\n", error_line);
    CHECK(!error_line && modern_count == 1 && !legacy_count);
    CHECK(!lock(stale_section, GetCurrentProcessId(), NULL, NULL));
    CHECK(check_path(pinned[0], L"C:\\watch\\sub\\file") && unlock(saved_lock) && !unlock(saved_lock));
    CHECK(!remove_nt(nt));
    notify(1, 0x1001, "C:\\other\\old", "C:\\watch\\moved");
    if (error_line)
        fprintf(stderr, "callback assertion at %d\n", error_line);
    CHECK(!error_line && modern_count == 1 && legacy_count == 1);
    CHECK(dereg(old) && !dereg(old));
    CHECK(destroy(hwnd));
    puts("PASS shell_notify");
    return 0;
}
