// Dynamic Win64 guest test for win32u!NtUserSetWindowMessageCapability and
// user32!SetWindowMessageCapability / #2673 (retail 26100 HWND capability ACEs).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(INT_PTR)-3)
#endif
#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef WM_APP
#define WM_APP 0x8000u
#endif

#define PAGE_STRIDE 0x4000u
#define MSG_APP     (WM_APP + 0x48u)

typedef BOOL (WINAPI *SetMsgCapFn)(HWND, UINT, const void *, BOOL);
typedef union { DWORD align; BYTE b[28]; } Sid28;
typedef union { DWORD align; BYTE b[12]; } Sid12;

// S-1-5-21-408-1-2-3 and S-1-5-21-408-1-2-4 (28 bytes, 4-byte aligned).
static const Sid28 kSidA = { .b = {
    1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0,
    0x98, 0x01, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0
} };
static const Sid28 kSidB = { .b = {
    1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0,
    0x98, 0x01, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 4, 0, 0, 0
} };
static const Sid12 kBadRev = { .b = { 2, 1, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0 } };
static const Sid12 kBadCnt = { .b = { 1, 16, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0 } };

static int g_seen = 0;

static LRESULT CALLBACK msg408_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == MSG_APP) {
        ++g_seen;
        return (LRESULT)(wp ^ (WPARAM)lp ^ (WPARAM)0x408u);
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

static BOOL bad_sid(SetMsgCapFn fn, HWND hwnd, UINT msg, const void *sid) {
    const DWORD kSent = 0x6789u;
    SetLastError(kSent);
    if (fn(hwnd, msg, sid, FALSE) || GetLastError() != kSent) return FALSE;
    SetLastError(kSent);
    return !fn(hwnd, msg, sid, TRUE) && GetLastError() == kSent;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE u32  = LoadLibraryW(L"user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    SetMsgCapFn pNt   = (SetMsgCapFn)(void *)GetProcAddress(w32u, "NtUserSetWindowMessageCapability");
    SetMsgCapFn pUser = (SetMsgCapFn)(void *)GetProcAddress(u32, "SetWindowMessageCapability");
    SetMsgCapFn pOrd  = (SetMsgCapFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2673));
    CHECK(pNt && pUser && pOrd && pOrd == pUser);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = msg408_proc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroMsg408Cls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND w1 = CreateWindowExW(0, wc.lpszClassName, L"", 0, 0, 0, 16, 16, HWND_MESSAGE, NULL, hinst, NULL);
    HWND w2 = CreateWindowExW(0, wc.lpszClassName, L"", 0, 0, 0, 16, 16, HWND_MESSAGE, NULL, hinst, NULL);
    HWND desk = GetDesktopWindow();
    CHECK(w1 && w2 && desk);

    const UINT m_lo = 0x0408u, m_hi = 0x00010408u, m_max = 0xFFFFFFFFu;

    // 1. HWND validation (invalid/bogus -> 1400, desktop -> ACCESS_DENIED).
    CHECK(!pNt(NULL, m_lo, kSidA.b, FALSE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pUser((HWND)(uintptr_t)0xDEADu, m_lo, kSidA.b, FALSE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pOrd((HWND)(uintptr_t)0xDEADu, m_lo, kSidA.b, TRUE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pNt(desk, m_lo, kSidA.b, FALSE) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!pUser(desk, m_lo, kSidA.b, TRUE) && GetLastError() == ERROR_ACCESS_DENIED);

    // 2. Observable add/remove state shared across win32u, user32 named, and #2673.
    CHECK(!pNt(w1, m_lo, kSidA.b, TRUE));
    CHECK(pNt(w1, m_lo, kSidA.b, FALSE) && pUser(w1, m_lo, kSidA.b, TRUE) && !pOrd(w1, m_lo, kSidA.b, TRUE));
    CHECK(pUser(w1, m_lo, kSidA.b, FALSE) && pNt(w1, m_lo, kSidA.b, TRUE) && !pUser(w1, m_lo, kSidA.b, TRUE));
    CHECK(pOrd(w1, m_lo, kSidA.b, FALSE) && pNt(w1, m_lo, kSidA.b, TRUE) && !pOrd(w1, m_lo, kSidA.b, TRUE));

    // 3. Wrong SID, wrong message, and per-HWND isolation.
    CHECK(pNt(w1, m_lo, kSidA.b, FALSE) && pUser(w2, m_lo, kSidA.b, FALSE));
    CHECK(!pNt(w1, m_lo, kSidB.b, TRUE) && !pUser(w1, m_lo + 1u, kSidA.b, TRUE));
    CHECK(pOrd(w1, m_lo, kSidA.b, TRUE) && !pNt(w1, m_lo, kSidA.b, TRUE));

    // 4. Duplicate grants are preserved (each remove deletes one matching ACE).
    CHECK(pNt(w1, m_lo, kSidA.b, FALSE) && pOrd(w1, m_lo, kSidA.b, FALSE));
    CHECK(pUser(w1, m_lo, kSidA.b, TRUE) && pNt(w1, m_lo, kSidA.b, TRUE) && !pOrd(w1, m_lo, kSidA.b, TRUE));

    // 5. Full u32 message key (no 16-bit truncation; 0 and UINT_MAX supported).
    CHECK(pNt(w1, m_lo, kSidA.b, FALSE) && pNt(w1, m_hi, kSidA.b, FALSE));
    CHECK(pUser(w1, m_max, kSidA.b, FALSE) && pOrd(w1, 0u, kSidA.b, FALSE));
    CHECK(pUser(w1, m_lo, kSidA.b, TRUE) && !pNt(w1, m_lo, kSidA.b, TRUE));
    CHECK(pOrd(w1, m_hi, kSidA.b, TRUE) && !pUser(w1, m_hi, kSidA.b, TRUE));
    CHECK(pNt(w1, m_max, kSidA.b, TRUE) && !pOrd(w1, m_max, kSidA.b, TRUE));
    CHECK(pUser(w1, 0u, kSidA.b, TRUE) && !pNt(w1, 0u, kSidA.b, TRUE));

    // 6. Same-process synchronous and posted sends remain unaffected.
    CHECK(SendMessageW(w1, MSG_APP, 0x11u, 0x22) == (LRESULT)(0x11u ^ 0x22u ^ 0x408u) && g_seen == 1);
    CHECK(pNt(w1, MSG_APP, kSidA.b, FALSE));
    CHECK(SendMessageW(w1, MSG_APP, 0x33u, 0x44) == (LRESULT)(0x33u ^ 0x44u ^ 0x408u) && g_seen == 2);
    CHECK(PostMessageW(w1, MSG_APP, 0x55u, 0x66));
    MSG msg;
    CHECK(PeekMessageW(&msg, w1, MSG_APP, MSG_APP, PM_REMOVE) && msg.wParam == 0x55u && msg.lParam == 0x66);
    CHECK(DispatchMessageW(&msg) == (LRESULT)(0x55u ^ 0x66u ^ 0x408u) && g_seen == 3);
    CHECK(pUser(w1, MSG_APP, kSidA.b, TRUE));
    CHECK(SendMessageW(w1, MSG_APP, 0x77u, 0x88) == (LRESULT)(0x77u ^ 0x88u ^ 0x408u) && g_seen == 4);

    // 7. UserCaptureSid validation: NULL, unaligned, bad header, and guard pages.
    CHECK(bad_sid(pNt, w1, m_lo, NULL) && bad_sid(pUser, w1, m_lo, (const void *)(uintptr_t)0x1000u));
    CHECK(bad_sid(pNt, w1, m_lo, kBadRev.b) && bad_sid(pOrd, w1, m_lo, kBadCnt.b));
    DWORD unaligned[10];
    for (size_t off = 1; off <= 3; ++off) {
        memcpy((BYTE *)unaligned + off, kSidA.b, sizeof(kSidA.b));
        CHECK(bad_sid(pNt, w1, m_lo, (BYTE *)unaligned + off));
    }
    BYTE *reg = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(reg != NULL);
    BYTE *guard = reg + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    memcpy(guard - 4, kSidA.b, 4);
    CHECK(bad_sid(pNt, w1, m_lo, guard) && bad_sid(pUser, w1, m_lo, guard - 4));
    memcpy(guard - 8, kSidA.b, 8);
    CHECK(bad_sid(pOrd, w1, m_lo, guard - 8));
    BYTE *flush = guard - sizeof(kSidA.b);
    memcpy(flush, kSidA.b, sizeof(kSidA.b));
    CHECK(pNt(w1, m_lo, flush, FALSE) && pUser(w1, m_lo, flush, TRUE) && !pOrd(w1, m_lo, flush, TRUE));
    CHECK(VirtualFree(reg, 0, MEM_RELEASE));

    // 8. HWND destruction invalidates the handle without disturbing surviving windows.
    CHECK(pNt(w1, m_lo, kSidA.b, FALSE) && DestroyWindow(w1));
    CHECK(!pNt(w1, m_lo, kSidA.b, FALSE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pUser(w1, m_lo, kSidA.b, TRUE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(pOrd(w2, m_lo, kSidA.b, TRUE) && !pNt(w2, m_lo, kSidA.b, TRUE));
    CHECK(DestroyWindow(w2) && UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_msg408");
    return 0;
}
