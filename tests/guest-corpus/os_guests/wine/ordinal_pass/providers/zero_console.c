// Win64 guest tests for kernel32 console exports:
// ConsoleMenuControl, SetConsoleMenuClose, GetConsoleHardwareState,
// SetConsoleHardwareState, RegisterConsoleIME, RegisterConsoleVDM,
// and VDMConsoleOperation.
#undef _WIN32_WINNT
#include "check.h"

#define LOAD(dll, type, local, sym) \
    type local = (type)(void *)GetProcAddress(dll, #sym); \
    CHECK(local != NULL)

int main(void) {
    HMODULE k32 = LoadLibraryA("kernel32.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(k32 && u32 && is_port_builtin(k32));

    typedef HMENU (WINAPI *menu_ctrl_t)(HANDLE, DWORD, DWORD);
    typedef BOOL (WINAPI *menu_close_t)(BOOL);
    typedef BOOL (WINAPI *get_hw_t)(HANDLE, DWORD *, DWORD *);
    typedef BOOL (WINAPI *set_hw_t)(HANDLE, DWORD, DWORD);
    typedef BOOL (WINAPI *reg_ime_t)(HWND, DWORD *);
    typedef BOOL (WINAPI *reg_vdm_t)(
        DWORD, HANDLE, HANDLE, HANDLE, DWORD, DWORD *, void **, void *, DWORD, COORD, void **);
    typedef BOOL (WINAPI *vdm_op_t)(DWORD, void *);

    typedef BOOL (WINAPI *is_menu_t)(HMENU);
    typedef UINT (WINAPI *get_menu_state_t)(HMENU, UINT, UINT);
    typedef BOOL (WINAPI *append_menu_w_t)(HMENU, UINT, UINT_PTR, LPCWSTR);
    typedef HWND (WINAPI *create_wnd_w_t)(
        DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
    typedef BOOL (WINAPI *destroy_wnd_t)(HWND);

    LOAD(k32, menu_ctrl_t, pConsoleMenuControl, ConsoleMenuControl);
    LOAD(k32, menu_close_t, pSetConsoleMenuClose, SetConsoleMenuClose);
    LOAD(k32, get_hw_t, pGetConsoleHardwareState, GetConsoleHardwareState);
    LOAD(k32, set_hw_t, pSetConsoleHardwareState, SetConsoleHardwareState);
    LOAD(k32, reg_ime_t, pRegisterConsoleIME, RegisterConsoleIME);
    LOAD(k32, reg_vdm_t, pRegisterConsoleVDM, RegisterConsoleVDM);
    LOAD(k32, vdm_op_t, pVDMConsoleOperation, VDMConsoleOperation);

    LOAD(u32, is_menu_t, pIsMenu, IsMenu);
    LOAD(u32, get_menu_state_t, pGetMenuState, GetMenuState);
    LOAD(u32, append_menu_w_t, pAppendMenuW, AppendMenuW);
    LOAD(u32, create_wnd_w_t, pCreateWindowExW, CreateWindowExW);
    LOAD(u32, destroy_wnd_t, pDestroyWindow, DestroyWindow);

    /* Unattached console checks */
    FreeConsole();
    CHECK(!pSetConsoleMenuClose(FALSE) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pVDMConsoleOperation(1, NULL) && GetLastError() == ERROR_INVALID_HANDLE);

    CHECK(AllocConsole());
    HANDLE scr = CreateConsoleScreenBuffer(
        GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CONSOLE_TEXTMODE_BUFFER, NULL);
    HANDLE ro = CreateConsoleScreenBuffer(
        GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CONSOLE_TEXTMODE_BUFFER, NULL);
    CHECK(scr != INVALID_HANDLE_VALUE && ro != INVALID_HANDLE_VALUE);

    /* 1. ConsoleMenuControl & SetConsoleMenuClose */
    CHECK(pConsoleMenuControl(ro, 0x100, 0x1FF) == NULL && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pSetConsoleMenuClose(FALSE));
    HMENU hmenu = pConsoleMenuControl(scr, 0x100, 0x1FF);
    CHECK(hmenu != NULL && pIsMenu(hmenu));
    CHECK((pGetMenuState(hmenu, 0xF060u, 0) & 3u) != 0);
    CHECK(pSetConsoleMenuClose(TRUE));
    CHECK((pGetMenuState(hmenu, 0xF060u, 0) & 3u) == 0);
    CHECK(pAppendMenuW(hmenu, 0, 0x142u, L"Custom"));
    CHECK(pConsoleMenuControl(scr, 0x100, 0x150) == hmenu);
    CHECK(pGetMenuState(hmenu, 0x142u, 0) == 0);

    /* 2. GetConsoleHardwareState & SetConsoleHardwareState (unaligned outputs) */
    BYTE hw_raw[10];
    memset(hw_raw, 0xCC, sizeof(hw_raw));
    DWORD *odd_flags = (DWORD *)(hw_raw + 1);
    DWORD *odd_state = (DWORD *)(hw_raw + 5);
    CHECK(pGetConsoleHardwareState(ro, odd_flags, odd_state));
    DWORD fval = 99, sval = 99;
    memcpy(&fval, odd_flags, 4);
    memcpy(&sval, odd_state, 4);
    CHECK(fval == 0 && sval == 0);
    CHECK(!pSetConsoleHardwareState(ro, 7, 0) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!pSetConsoleHardwareState(scr, 7, 1) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!pSetConsoleHardwareState(scr, 7, 9) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pSetConsoleHardwareState(scr, 0x1234u, 0));
    CHECK(pGetConsoleHardwareState(scr, odd_flags, odd_state));
    memcpy(&fval, odd_flags, 4);
    memcpy(&sval, odd_state, 4);
    CHECK(fval == 0x1234u && sval == 0 && hw_raw[0] == 0xCC && hw_raw[9] == 0xCC);
    CHECK(!pGetConsoleHardwareState(scr, NULL, odd_state) && GetLastError() == ERROR_INVALID_PARAMETER);

    /* 3. RegisterConsoleIME */
    CHECK(!pRegisterConsoleIME(NULL, NULL) && GetLastError() == 1400u);
    HWND hwnd1 = pCreateWindowExW(
        0, L"Static", NULL, 0x80000000u, 0, 0, 16, 16, NULL, NULL, NULL, NULL);
    HWND hwnd2 = pCreateWindowExW(
        0, L"Static", NULL, 0x80000000u, 0, 0, 16, 16, NULL, NULL, NULL, NULL);
    CHECK(hwnd1 != NULL && hwnd2 != NULL);
    BYTE tid_raw[6];
    memset(tid_raw, 0xBB, sizeof(tid_raw));
    DWORD *odd_tid = (DWORD *)(tid_raw + 1);
    CHECK(pRegisterConsoleIME(hwnd1, odd_tid));
    DWORD attach_tid = 0;
    memcpy(&attach_tid, odd_tid, 4);
    CHECK(attach_tid != 0 && tid_raw[0] == 0xBB && tid_raw[5] == 0xBB);
    CHECK(!pRegisterConsoleIME(hwnd2, NULL) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pDestroyWindow(hwnd1));
    CHECK(pRegisterConsoleIME(hwnd2, NULL));
    CHECK(pDestroyWindow(hwnd2));

    /* 4. RegisterConsoleVDM & VDMConsoleOperation */
    HANDLE ev_start = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_end = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev_start != NULL && ev_end != NULL);
    BYTE vlen_raw[6], vstate_raw[10], vbuf_raw[10];
    memset(vlen_raw, 0xDD, sizeof(vlen_raw));
    memset(vstate_raw, 0xEE, sizeof(vstate_raw));
    memset(vbuf_raw, 0xFF, sizeof(vbuf_raw));
    DWORD *odd_vlen = (DWORD *)(vlen_raw + 1);
    void **odd_vstate = (void **)(vstate_raw + 1);
    void **odd_vbuf = (void **)(vbuf_raw + 1);
    COORD vdm_sz = { 80, 25 };
    CHECK(pRegisterConsoleVDM(
        1, ev_start, ev_end, NULL, 0, odd_vlen, odd_vstate, NULL, 0, vdm_sz, odd_vbuf));
    DWORD vlen = 0;
    void *vstate = NULL, *vbuf = NULL;
    memcpy(&vlen, odd_vlen, 4);
    memcpy(&vstate, odd_vstate, sizeof(vstate));
    memcpy(&vbuf, odd_vbuf, sizeof(vbuf));
    CHECK(vlen == 4096u && vstate != NULL && vbuf != NULL);
    CHECK(vlen_raw[0] == 0xDD && vlen_raw[5] == 0xDD);
    CHECK(vstate_raw[0] == 0xEE && vstate_raw[9] == 0xEE);
    CHECK(vbuf_raw[0] == 0xFF && vbuf_raw[9] == 0xFF);
    *(DWORD *)vbuf = 0x00070041u;
    CHECK(*(DWORD *)vbuf == 0x00070041u);
    CHECK(!pRegisterConsoleVDM(
        1, ev_start, ev_end, NULL, 0, odd_vlen, odd_vstate, NULL, 0, vdm_sz, odd_vbuf)
        && GetLastError() == ERROR_ACCESS_DENIED);

    BOOL bflag = 99;
    CHECK(pVDMConsoleOperation(2, &bflag) && !bflag); /* VDM_IS_ICONIC */
    CHECK(pVDMConsoleOperation(6, &bflag) && !bflag); /* VDM_IS_HIDDEN */
    CHECK(pVDMConsoleOperation(1, NULL));             /* VDM_HIDE_WINDOW */
    CHECK(pVDMConsoleOperation(6, &bflag) && bflag);  /* VDM_IS_HIDDEN */
    RECT rc = { -1, -1, -1, -1 };
    CHECK(pVDMConsoleOperation(3, &rc) && rc.left == 0 && rc.top == 0 && rc.right > 0 && rc.bottom > 0);
    POINT pt = { 12, 34 };
    CHECK(pVDMConsoleOperation(4, &pt));
    CHECK(pVDMConsoleOperation(5, &pt) && pt.x == 12 && pt.y == 34);
    CHECK(!pVDMConsoleOperation(7, NULL) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!pVDMConsoleOperation(8, NULL) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!pVDMConsoleOperation(99, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pRegisterConsoleVDM(0, NULL, NULL, NULL, 0, NULL, NULL, NULL, 0, (COORD){0, 0}, NULL));
    CHECK(!pRegisterConsoleVDM(0, NULL, NULL, NULL, 0, NULL, NULL, NULL, 0, (COORD){0, 0}, NULL)
        && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(CloseHandle(ev_start) && CloseHandle(ev_end));
    CHECK(CloseHandle(ro) && CloseHandle(scr));
    FreeConsole();
    CHECK(!pIsMenu(hmenu));
    puts("PASS zero_console");
    return 0;
}
