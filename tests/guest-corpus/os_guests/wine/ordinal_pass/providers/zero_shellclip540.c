// Verified Win64 dynamic guest test for shell cursor clip state:
//   - win32u!NtSetShellCursorState(UINT rotation, const RECT *rects, UINT count) -> BOOL
//
// Primary binary references (win32kbase.sys 10.0.26100.863, ImageBase 0x1c0000000):
//   - NtSetShellCursorState (RVA 0x195830):
//     * Gate: IsShellProcess (RVA 0x16b2c4) -> FALSE + ERROR_ACCESS_DENIED (5)
//       before rotation/count/buffer validation.
//     * Rotation: (rotation - 1) <= 3 (DISPLAYCONFIG_ROTATION 1..=4); 0/5 ->
//       FALSE + ERROR_INVALID_PARAMETER (87).
//     * Count == 0: rects != NULL -> FALSE + ERROR_INVALID_PARAMETER (87);
//       rects == NULL -> clears shell clip via CCursorClip::SetShellClip(NULL, 0)
//       without warping cursor, preserves LastError.
//     * Count > 0: byte_len = (uint64_t)count * 16; > UINT_MAX (count >= 0x10000000) ->
//       ERROR_INVALID_PARAMETER (87); >= 0x2710000 (count >= 0x271000) ->
//       ERROR_NOT_ENOUGH_MEMORY (8); ProbeForRead + memcpy SEH filter (RVA 0x255274)
//       -> SetLastNtError -> ERROR_NOACCESS (998).
//   - CCursorClip::SetShellClip (RVA 0x195a98): replaces shell clip array and,
//     when count > 0, calls EnsureValidCursorPosition (RVA 0x9dd78) to clip the
//     live cursor position immediately without touching the app ClipCursor rect
//     read by CCursorClip::GetClip (RVA 0x157a0).
//   - CCursorClip::BoundPoint (RVA 0x16270): PtInRect (RVA 0x105838, right/bottom
//     exclusive); otherwise picks first rect with minimal Manhattan distance to
//     inclusive [left, right - 1] x [top, bottom - 1] (strict `<`, first wins tie)
//     and clips via CCursorClip::ClipPointToRect (RVA 0x14b18).
//
// Links user32; registers a hidden guest shell window via SetShellWindow and
// restores initial cursor position and window/memory state on exit.
#include "check.h"

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED     5u
#endif
#ifndef ERROR_NOT_ENOUGH_MEMORY
#define ERROR_NOT_ENOUGH_MEMORY 8u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS          998u
#endif

#define SHELLCLIP_PAGE_STRIDE     0x4000u
#define SHELLCLIP_CAP_LIMIT_COUNT 0x271000u   // 0x271000 * 16 == 0x2710000
#define SHELLCLIP_OVERFLOW_COUNT  0x10000000u // 0x10000000 * 16 > UINT_MAX

typedef BOOL (WINAPI *PFN_NtSetShellCursorState)(UINT, const RECT *, UINT);
typedef BOOL (WINAPI *PFN_SetShellWindow)(HWND);

static int rect_eq(const RECT *a, const RECT *b) {
    return a->left == b->left && a->top == b->top &&
           a->right == b->right && a->bottom == b->bottom;
}

static int check_cursor_pos(LONG want_x, LONG want_y) {
    POINT pt;
    pt.x = -77777;
    pt.y = -77777;
    if (!GetCursorPos(&pt)) {
        return 0;
    }
    return pt.x == want_x && pt.y == want_y;
}

static int set_and_check_cursor(int set_x, int set_y, LONG want_x, LONG want_y) {
    if (!SetCursorPos(set_x, set_y)) {
        return 0;
    }
    return check_cursor_pos(want_x, want_y);
}

static int check_clip_unchanged(const RECT *orig_clip) {
    RECT cur;
    memset(&cur, 0, sizeof(cur));
    if (!GetClipCursor(&cur)) {
        return 0;
    }
    return rect_eq(&cur, orig_clip);
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE u32  = LoadLibraryW(L"user32.dll");
    CHECK(w32u != NULL && u32 != NULL);

    PFN_NtSetShellCursorState pNtSetShellCursorState =
        (PFN_NtSetShellCursorState)(void *)GetProcAddress(w32u, "NtSetShellCursorState");
    PFN_SetShellWindow pSetShellWindow =
        (PFN_SetShellWindow)(void *)GetProcAddress(u32, "SetShellWindow");
    CHECK(pNtSetShellCursorState != NULL && pSetShellWindow != NULL);
    PFN_NtSetShellCursorState set_by_slot =
        (PFN_NtSetShellCursorState)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2637));
    CHECK(set_by_slot != NULL && !GetProcAddress(u32, "SetShellCursorState"));
    CHECK(!GetProcAddress(u32, "NtSetShellCursorState"));

    // Baseline actual screen geometry and saved cursor / clip state.
    CHECK(GetSystemMetrics(SM_CXSCREEN) >= 300);
    CHECK(GetSystemMetrics(SM_CYSCREEN) >= 250);

    RECT orig_clip;
    memset(&orig_clip, 0, sizeof(orig_clip));
    CHECK(GetClipCursor(&orig_clip) == TRUE);
    CHECK(orig_clip.left <= 0 && orig_clip.top <= 0 &&
          orig_clip.right >= 300 && orig_clip.bottom >= 250);

    POINT saved_pos;
    saved_pos.x = 0;
    saved_pos.y = 0;
    CHECK(GetCursorPos(&saved_pos) == TRUE);

    // Two nonoverlapping RECT regions strictly within the first 300x250 screen:
    //   R0 = [40, 100) x [40, 100)   -> inclusive pixels [40..99]  x [40..99]
    //   R1 = [180, 260) x [120, 200) -> inclusive pixels [180..259] x [120..199]
    // All probe points also stay strictly inside [0, 300) x [0, 250).
    const RECT rects_ab[2] = {
        { 40,  40,  100, 100 },
        { 180, 120, 260, 200 },
    };
    const RECT rects_ba[2] = {
        { 180, 120, 260, 200 },
        { 40,  40,  100, 100 },
    };

    // 16 KiB RW page followed by 16 KiB PAGE_NOACCESS guard page.
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, SHELLCLIP_PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    uint8_t *guard_noaccess = guard_pair + SHELLCLIP_PAGE_STRIDE;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard_noaccess, SHELLCLIP_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    // 1. Pre-shell calls fail with ERROR_ACCESS_DENIED (before rotation/count validation).
    CHECK(GetShellWindow() == NULL);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, rects_ab, 2u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, NULL, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(0u, NULL, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(set_and_check_cursor(150, 110, 150, 110));
    CHECK(check_clip_unchanged(&orig_clip));

    // 2. Register a hidden guest shell window via SetShellWindow (no visible UI).
    HINSTANCE hinst = GetModuleHandleW(NULL);
    static const WCHAR kClass[] = L"ZeroShellClip540Class";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = (UINT)sizeof(wc);
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(RegisterClassExW(&wc) != 0);

    HWND shell_w = CreateWindowExW(
        0u, kClass, L"", WS_POPUP,
        0, 0, 32, 32, NULL, NULL, hinst, NULL);
    CHECK(shell_w != NULL);
    CHECK(pSetShellWindow(shell_w) == TRUE);
    CHECK(GetShellWindow() == shell_w);

    // 3. Valid shell rotation=1 with 2 nonoverlapping RECTs clips GetCursorPos
    //    immediately (EnsureValidCursorPosition) without affecting GetClipCursor.
    //    (280, 220): L1(R0) = (280-99)+(220-99) = 302, L1(R1) = (280-259)+(220-199) = 42.
    //    Nearest is R1 -> right/bottom exclusive clamp to (259, 199).
    CHECK(set_and_check_cursor(280, 220, 280, 220));

    SetLastError(0x54000001u);
    CHECK(pNtSetShellCursorState(1u, rects_ab, 2u) == TRUE);
    CHECK(GetLastError() == 0x54000001u);
    CHECK(check_cursor_pos(259, 199));
    CHECK(check_clip_unchanged(&orig_clip));

    // 4. SetCursorPos clipping under rects_ab = { R0, R1 }:
    //    a) Interior and inclusive boundary pixels remain unchanged.
    CHECK(set_and_check_cursor(40,  40,  40,  40));
    CHECK(set_and_check_cursor(70,  65,  70,  65));
    CHECK(set_and_check_cursor(99,  99,  99,  99));
    CHECK(set_and_check_cursor(180, 120, 180, 120));
    CHECK(set_and_check_cursor(220, 160, 220, 160));
    CHECK(set_and_check_cursor(259, 199, 259, 199));

    //    b) Exclusive right/bottom edges clamp to right-1 / bottom-1.
    CHECK(set_and_check_cursor(100, 70,  99,  70));
    CHECK(set_and_check_cursor(70,  100, 70,  99));
    CHECK(set_and_check_cursor(100, 100, 99,  99));
    CHECK(set_and_check_cursor(260, 160, 259, 160));
    CHECK(set_and_check_cursor(220, 200, 220, 199));
    CHECK(set_and_check_cursor(260, 200, 259, 199));

    //    c) Outside points clip to Manhattan-nearest rect:
    //       - (10, 10): L1(R0) = 60 < L1(R1) = 280 -> R0 (40, 40).
    //       - (280, 220): L1(R1) = 42 < L1(R0) = 302 -> R1 (259, 199).
    //       - (131, 131): Manhattan vs Euclidean discriminator!
    //         L1(R0) = 32 + 32 = 64, L1(R1) = 49 + 0 = 49 (Manhattan picks R1 -> (180, 131)),
    //         whereas L2^2(R0) = 2048 < L2^2(R1) = 2401.
    //       - (140, 108): L1(R0) = 41 + 9 = 50 < L1(R1) = 40 + 12 = 52 -> R0 (99, 99).
    //       - (140, 110): L1(R0) = 41 + 11 = 52 > L1(R1) = 40 + 10 = 50 -> R1 (180, 120).
    CHECK(set_and_check_cursor(10,  10,  40,  40));
    CHECK(set_and_check_cursor(280, 220, 259, 199));
    CHECK(set_and_check_cursor(131, 131, 180, 131));
    CHECK(set_and_check_cursor(140, 108, 99,  99));
    CHECK(set_and_check_cursor(140, 110, 180, 120));

    //    d) Exact Manhattan tie at (140, 109):
    //       L1(R0) = (140 - 100 + 1) + (109 - 100 + 1) = 41 + 10 = 51
    //       L1(R1) = (180 - 140) + (120 - 109)         = 40 + 11 = 51
    //       First rect in array wins the tie: R0 under rects_ab -> (99, 99).
    CHECK(set_and_check_cursor(140, 109, 99, 99));

    //       Reverse order to rects_ba = { R1, R0 }: now R1 is first and wins the
    //       exact same tie -> (180, 120) (also proves exclusive +1 in L1 distance).
    CHECK(set_by_slot(1u, rects_ba, 2u) == TRUE);
    CHECK(set_and_check_cursor(140, 109, 180, 120));
    CHECK(set_and_check_cursor(131, 131, 180, 131));
    CHECK(set_and_check_cursor(140, 108, 99,  99));

    // Restore { R0, R1 } and verify GetClipCursor is still unaffected.
    CHECK(pNtSetShellCursorState(1u, rects_ab, 2u) == TRUE);
    CHECK(check_clip_unchanged(&orig_clip));

    // 5. Invalid rotation, zero-count/non-NULL, bounded count, and bad pointer checks.
    //    None of these failed calls may clear or corrupt the active { R0, R1 } clip.
    SetLastError(0u);
    CHECK(pNtSetShellCursorState(0u, rects_ab, 2u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(set_by_slot(5u, rects_ab, 2u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(0u, NULL, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(5u, NULL, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(0xFFFFFFFFu, rects_ab, 2u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // count == 0 requires rects == NULL (win32kbase+0x195993).
    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, rects_ab, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Bounded count checks: (u64)count * 16 > UINT_MAX -> 87; >= 0x2710000 -> 8.
    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, rects_ab, SHELLCLIP_OVERFLOW_COUNT) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, rects_ab, 0xFFFFFFFFu) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, rects_ab, SHELLCLIP_CAP_LIMIT_COUNT) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_ENOUGH_MEMORY);

    // Bad pointer probes (SEH filter RVA 0x255274 -> SetLastNtError -> ERROR_NOACCESS).
    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, NULL, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, (const RECT *)(const void *)guard_noaccess, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // 4-byte aligned single RECT straddling into PAGE_NOACCESS.
    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, (const RECT *)(const void *)(guard_noaccess - 8u), 1u) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // 2 valid RECTs immediately before PAGE_NOACCESS, 3rd RECT inside PAGE_NOACCESS.
    uint8_t *exact_two = guard_noaccess - 2u * sizeof(RECT);
    memcpy(exact_two, rects_ba, sizeof(rects_ba));
    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, (const RECT *)(const void *)exact_two, 3u) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Kernel-space address fails ProbeForRead cleanly.
    SetLastError(0u);
    CHECK(pNtSetShellCursorState(
        1u, (const RECT *)(uintptr_t)0xFFFF800000000000ULL, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Active { R0, R1 } clip survived every failed call above.
    CHECK(set_and_check_cursor(140, 109, 99,  99));
    CHECK(set_and_check_cursor(280, 220, 259, 199));
    CHECK(check_clip_unchanged(&orig_clip));

    // Exact bounded read of 2 RECTs ending right before PAGE_NOACCESS succeeds (no over-read).
    SetLastError(0x54000002u);
    CHECK(pNtSetShellCursorState(1u, (const RECT *)(const void *)exact_two, 2u) == TRUE);
    CHECK(GetLastError() == 0x54000002u);
    CHECK(set_and_check_cursor(140, 109, 180, 120));

    // Application clipping precedes shell clipping and clearing it leaves
    // the shell regions active. Injected motion must use the same geometry.
    RECT app = { 48, 48, 70, 70 };
    CHECK(ClipCursor(&app));
    CHECK(check_cursor_pos(69, 69));
    CHECK(check_clip_unchanged(&app));
    CHECK(ClipCursor(NULL));
    CHECK(check_clip_unchanged(&orig_clip));
    INPUT motion = {0};
    motion.type = INPUT_MOUSE;
    motion.mi.dwFlags = MOUSEEVENTF_MOVE;
    motion.mi.dx = 62;
    motion.mi.dy = 62;
    CHECK(SendInput(1, &motion, sizeof(motion)) == 1);
    CHECK(check_cursor_pos(180, 131));
    // Rotation applies to relative mouse input, never to SetCursorPos.
    const POINT expected[] = { {74,72}, {68,74}, {66,68}, {72,66} };
    motion.mi.dx = 4;
    motion.mi.dy = 2;
    for (UINT rotation = 1; rotation <= 4; ++rotation) {
        CHECK(pNtSetShellCursorState(rotation, rects_ab, 2u) == TRUE);
        CHECK(set_and_check_cursor(70, 70, 70, 70));
        CHECK(SendInput(1, &motion, sizeof(motion)) == 1);
        CHECK(check_cursor_pos(expected[rotation-1].x, expected[rotation-1].y));
    }
    CHECK(pNtSetShellCursorState(1u, rects_ab, 2u) == TRUE);
    CHECK(set_and_check_cursor(150, 110, 180, 120));

    // 6. Clear shell clip via (1, NULL, 0): succeeds, preserves LastError, does not
    //    warp cursor, leaves GetClipCursor untouched, and removes shell clipping.
    SetLastError(0x54000003u);
    CHECK(pNtSetShellCursorState(1u, NULL, 0u) == TRUE);
    CHECK(GetLastError() == 0x54000003u);
    CHECK(check_cursor_pos(180, 120));
    CHECK(check_clip_unchanged(&orig_clip));

    CHECK(set_and_check_cursor(150, 110, 150, 110));
    CHECK(set_and_check_cursor(280, 220, 280, 220));
    CHECK(set_and_check_cursor(10,  10,  10,  10));

    // 7. Re-arm shell clip from (10, 10) -> immediately clips to R0 (40, 40), then
    //    destroy the shell window without calling (1, NULL, 0): destroy must release
    //    the shell clip and revoke shell caller access.
    CHECK(pNtSetShellCursorState(1u, rects_ab, 2u) == TRUE);
    CHECK(check_cursor_pos(40, 40));
    CHECK(set_and_check_cursor(150, 110, 180, 120));

    CHECK(DestroyWindow(shell_w) == TRUE);
    CHECK(GetShellWindow() == NULL);

    CHECK(set_and_check_cursor(150, 110, 150, 110));
    CHECK(set_and_check_cursor(280, 220, 280, 220));
    CHECK(set_and_check_cursor(10,  10,  10,  10));
    CHECK(check_clip_unchanged(&orig_clip));

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, rects_ab, 2u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(1u, NULL, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pNtSetShellCursorState(0u, NULL, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // 8. Clean teardown: restore initial cursor position and release resources.
    CHECK(SetCursorPos(saved_pos.x, saved_pos.y) == TRUE);
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE) == TRUE);
    CHECK(UnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_shellclip540");
    return 0;
}
