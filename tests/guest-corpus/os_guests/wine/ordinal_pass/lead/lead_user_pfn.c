// Verify Win64 USER procedure table layout, copied callbacks and re-entrant reset.
#undef _WIN32_WINNT
#include "check.h"

typedef LONG (WINAPI *get_fn)(const WNDPROC **, const WNDPROC **, const WNDPROC **);
typedef LONG (WINAPI *init_fn)(const void *, ULONG, const void *, ULONG, const void *, ULONG);
typedef LONG (WINAPI *reset_fn)(void);
typedef LONG (WINAPI *return_fn)(void *, ULONG, LONG);
typedef BOOL (WINAPI *opted_fn)(void);
typedef HANDLE (WINAPI *start_fn)(const GUID *, DWORD, DWORD);
typedef LONG (WINAPI *end_fn)(HANDLE);
typedef LRESULT (WINAPI *call_fn)(WNDPROC, HWND, UINT, WPARAM, LPARAM);
#define INVALID_PARAM ((LONG)0xc000000d)
#define LOAD(type, var, sym) type var = (type)(void *)GetProcAddress(nt, #sym); CHECK(var)

static reset_fn reset;
static LONG nested = -1;

static LRESULT CALLBACK ansi_proc(HWND h, UINT msg, WPARAM w, LPARAM l) {
    return (LRESULT)((UINT_PTR)h ^ w ^ (UINT_PTR)l ^ msg);
}

static LRESULT CALLBACK wide_proc(HWND h, UINT msg, WPARAM w, LPARAM l) {
    if (msg == WM_APP + 1) nested = reset();
    return ~ansi_proc(h, msg, w, l);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    LOAD(get_fn, get, RtlRetrieveNtUserPfn);
    LOAD(init_fn, init, RtlInitializeNtUserPfn);
    LOAD(reset_fn, drop, RtlResetNtUserPfn);
    reset = drop;
    LOAD(return_fn, ret, NtCallbackReturn);
    LOAD(opted_fn, opted, WinSqmIsOptedIn);
    LOAD(start_fn, start, WinSqmStartSession);
    LOAD(end_fn, end, WinSqmEndSession);
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(is_port_builtin(user));
    call_fn call = (call_fn)(void *)GetProcAddress(user, "CallWindowProcW");
    CHECK(call && !opted());
    CHECK(start(NULL, 11, 0) == INVALID_HANDLE_VALUE);
    CHECK(end(INVALID_HANDLE_VALUE) == (LONG)0xc0000002);
    CHECK(ret((void *)1, 32, 0) == (LONG)0xc0000258);

    const WNDPROC *a, *w, *workers;
    WNDPROC input[17], copy[17];
    CHECK(get(&a, &w, &workers) == 0);
    CHECK((uintptr_t)w - (uintptr_t)a == sizeof(input));
    CHECK((uintptr_t)workers - (uintptr_t)w == sizeof(input));
    CHECK(a[4] == (WNDPROC)GetProcAddress(nt, "NtdllDefWindowProc_A"));
    CHECK(w[4] == (WNDPROC)GetProcAddress(nt, "NtdllDefWindowProc_W"));
    CHECK(a[10] == (WNDPROC)GetProcAddress(nt, "NtdllDialogWndProc_A"));
    CHECK(w[10] == (WNDPROC)GetProcAddress(nt, "NtdllDialogWndProc_W"));
    CHECK(!a[6] && !w[6] && !workers[10]);
    memcpy(copy, a, sizeof(copy));
    CHECK(init(NULL, 0, NULL, 0, NULL, 0) == INVALID_PARAM);
    CHECK(!reset() && reset() == INVALID_PARAM);
    CHECK(get(&a, &w, &workers) == INVALID_PARAM);
    CHECK(!memcmp(a, copy, sizeof(copy)));

    CHECK(init(NULL, 1, NULL, 0, NULL, 0) == INVALID_PARAM);
    CHECK(init(input, sizeof(input) + 8, NULL, 0, NULL, 0) == INVALID_PARAM);
    CHECK(init(NULL, 0, NULL, 0, input, 96) == INVALID_PARAM);
    CHECK(init((void *)1, 8, NULL, 0, NULL, 0) == (LONG)0xc0000005);
    BYTE bytes[1 + sizeof(input)];
    WNDPROC wide[17];
    for (int i = 0; i < 17; i++) {
        input[i] = ansi_proc;
        wide[i] = wide_proc;
    }
    memcpy(bytes + 1, input, sizeof(input));
    CHECK(!init(bytes + 1, sizeof(input), wide, sizeof(wide), input, 88));
    memset(bytes, 0, sizeof(bytes));
    memset(wide, 0, sizeof(wide));
    const WNDPROC *prev = a;
    CHECK(!get(&a, &w, &workers) && a == prev && !memcmp(copy, a, sizeof(copy)));
    CHECK(!workers[0] && !workers[10]);

    HWND h = (HWND)(UINT_PTR)0x2456;
    WPARAM wp = 0x0123456789abcdefULL;
    LPARAM lp = (LPARAM)0xfedcba1098765432ULL;
    for (int i = 0; i < 17; i++) {
        if (i == 6) continue;
        CHECK(a[i] && w[i]);
        CHECK(a[i](h, WM_APP, wp, lp) == ansi_proc(h, WM_APP, wp, lp));
        CHECK(w[i](h, WM_APP, wp, lp) == wide_proc(h, WM_APP, wp, lp));
    }
    CHECK(call(w[10], h, WM_APP, wp, lp) == wide_proc(h, WM_APP, wp, lp));
    CHECK(w[4](h, WM_APP + 1, wp, lp) == ~ansi_proc(h, WM_APP + 1, wp, lp));
    CHECK(nested == 0 && reset() == INVALID_PARAM);
    CHECK(!init(NULL, 0, NULL, 0, NULL, 0));
    CHECK(!a[4](h, WM_APP, wp, lp) && !w[10](h, WM_APP, wp, lp));
    puts("PASS lead_user_pfn");
    return 0;
}
