/* Only for the process-local, headless guest desktop. */
#undef _WIN32_WINNT
#include "check.h"

#define USE(name)                                                            \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(u, #name); \
    CHECK(p##name)
#define POP(code) CHECK(pPeekMessageW(&msg, h, code, code, PM_REMOVE) && msg.message == code)
static LRESULT(WINAPI *defproc)(HWND, UINT, WPARAM, LPARAM);

static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM wp, LPARAM lp) {
    if (m == WM_NCHITTEST)
        return HTCLIENT;
    return defproc(h, m, wp, lp);
}

static POINTER_TOUCH_INFO sample(UINT id, LONG x, POINTER_FLAGS flags) {
    POINTER_TOUCH_INFO t = {0};
    t.pointerInfo.pointerType = PT_TOUCH;
    t.pointerInfo.pointerId = id;
    t.pointerInfo.pointerFlags = flags;
    t.pointerInfo.ptPixelLocation = (POINT){x, 65};
    t.touchMask = TOUCH_MASK_PRESSURE | TOUCH_MASK_CONTACTAREA | TOUCH_MASK_ORIENTATION;
    t.rcContact = (RECT){x - 3, 61, x + 3, 69};
    t.pressure = 820;
    t.orientation = 90;
    return t;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll");
    CHECK(u);
    USE(RegisterClassW);
    USE(CreateWindowExW);
    USE(DestroyWindow);
    USE(DefWindowProcW);
    USE(UnregisterClassW);
    USE(GetSystemMetrics);
    USE(PeekMessageW);
    USE(DispatchMessageW);
    USE(GetQueueStatus);
    USE(GetCurrentInputMessageSource);
    USE(InitializeTouchInjection);
    USE(InjectTouchInput);
    USE(GetPointerInfo);
    USE(GetPointerType);
    USE(GetPointerFrameInfo);
    USE(GetPointerTouchInfo);
    USE(GetPointerTouchInfoHistory);
    USE(GetPointerFrameTouchInfo);
    USE(GetPointerFrameTouchInfoHistory);
    USE(CreateSyntheticPointerDevice);
    USE(InjectSyntheticPointerInput);
    USE(DestroySyntheticPointerDevice);
    USE(GetPointerPenInfo);
    USE(GetPointerPenInfoHistory);
    USE(GetPointerFramePenInfo);
    USE(GetPointerFramePenInfoHistory);
    USE(RegisterTouchWindow);
    USE(UnregisterTouchWindow);
    USE(IsTouchWindow);
    USE(GetTouchInputInfo);
    USE(CloseTouchInputHandle);
    USE(PostMessageA);
    USE(SendMessageTimeoutW);
    USE(SetGestureConfig);
    USE(GetGestureConfig);
    USE(GetGestureInfo);
    USE(CloseGestureInfoHandle);
    USE(ShutdownBlockReasonCreate);
    USE(ShutdownBlockReasonQuery);
    USE(ShutdownBlockReasonDestroy);
    USE(GetAutoRotationState);
    USE(GetDisplayAutoRotationPreferences);
    USE(SetDisplayAutoRotationPreferences);

    defproc = pDefWindowProcW;
    WNDCLASSW cls = {0};
    cls.lpfnWndProc = proc;
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpszClassName = L"VirtualContactsGuest";
    CHECK(pRegisterClassW(&cls));
    HWND h = pCreateWindowExW(0, cls.lpszClassName, L"", WS_POPUP | WS_VISIBLE, 20, 20, 400, 300, NULL, NULL,
                              cls.hInstance, NULL);
    CHECK(h);
    CHECK(sizeof(POINTER_TOUCH_INFO) == 144 && sizeof(POINTER_PEN_INFO) == 120);
    CHECK(sizeof(POINTER_TYPE_INFO) == 152 && sizeof(GESTUREINFO) == 56 && sizeof(TOUCHINPUT) == 48);
    CHECK(!pInitializeTouchInjection(257, TOUCH_FEEDBACK_NONE));
    CHECK(pInitializeTouchInjection(2, TOUCH_FEEDBACK_NONE));
    const POINTER_FLAGS down = POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
    POINTER_TOUCH_INFO t[2] = {sample(0, 55, down), sample(1, 80, down)};
    CHECK(pInjectTouchInput(2, t));
    CHECK(!pInjectTouchInput(2, t) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(HIWORD(pGetQueueStatus(QS_POINTER)) & QS_POINTER);
    MSG msg = {0};
    POP(WM_POINTERDOWN);
    DWORD id = GET_POINTERID_WPARAM(msg.wParam);
    POINTER_INPUT_TYPE kind = 0;
    CHECK(id > 1 && pGetPointerType(id, &kind) && kind == PT_TOUCH);
    INPUT_MESSAGE_SOURCE source = {0};
    CHECK(pGetCurrentInputMessageSource(&source));
    CHECK(source.deviceType == IMDT_TOUCH && source.originId == IMO_INJECTED);
    UINT32 rows = 0, n = 0;
    CHECK(pGetPointerFrameTouchInfoHistory(id, &rows, &n, NULL) && rows == 1 && n == 2);
    POINTER_TOUCH_INFO two[2];
    CHECK(pGetPointerFrameTouchInfoHistory(id, &rows, &n, two));
    CHECK(pGetPointerFrameTouchInfo(id, &n, two));
    CHECK(two[0].pointerInfo.frameId == two[1].pointerInfo.frameId);
    CHECK(two[0].pressure == 820 && two[1].pointerInfo.ptPixelLocation.x == 80);
    CHECK(pGetPointerTouchInfo(id, two) && pGetPointerTouchInfoHistory(id, &rows, two));
    CHECK(two[0].pointerInfo.pointerId == id && two[0].pointerInfo.hwndTarget == h);
    POINTER_INFO pointers[2];
    CHECK(pGetPointerFrameInfo(id, &n, pointers) && n == 2);
    POP(WM_POINTERDOWN);
    DWORD other = GET_POINTERID_WPARAM(msg.wParam);
    CHECK(other != id && pGetPointerInfo(other, pointers));
    CHECK(pointers[0].pointerId == other && pointers[0].ptPixelLocation.x == 80);
    HMODULE nt = LoadLibraryW(L"win32u.dll");
    CHECK(nt && is_port_builtin(nt));
    BOOL (WINAPI *discard)(UINT32) = (void *)GetProcAddress(nt, "NtUserDiscardPointerFrameMessages");
    CHECK(discard);
    t[0].pointerInfo.pointerFlags = t[1].pointerInfo.pointerFlags =
        POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
    CHECK(pInjectTouchInput(2, t));
    POP(WM_POINTERUPDATE);
    CHECK(!discard(0xffffffffu) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pPeekMessageW(&msg, h, WM_POINTERUPDATE, WM_POINTERUPDATE, PM_NOREMOVE));
    t[0].pointerInfo.pointerFlags = t[1].pointerInfo.pointerFlags = POINTER_FLAG_UP;
    CHECK(pInjectTouchInput(2, t));
    CHECK(discard(id) && discard(id));
    CHECK(!pPeekMessageW(&msg, h, WM_POINTERUPDATE, WM_POINTERUPDATE, PM_REMOVE));
    POP(WM_POINTERUP);
    POP(WM_POINTERUP);
    CHECK(FreeLibrary(nt));

    CHECK(pRegisterTouchWindow(h, TWF_FINETOUCH));
    ULONG flags = 0;
    CHECK(pIsTouchWindow(h, &flags) && flags == TWF_FINETOUCH);
    t[0] = sample(0, 55, down);
    CHECK(pInjectTouchInput(1, t));
    POP(WM_TOUCH);
    HTOUCHINPUT handle = (HTOUCHINPUT)msg.lParam;
    TOUCHINPUT rec = {0};
    CHECK(!pGetTouchInputInfo(handle, 1, &rec, 40));
    CHECK(pGetTouchInputInfo(handle, 1, &rec, sizeof(rec)));
    CHECK(rec.x == 5500 && rec.y == 6500 && rec.cxContact == 600 && rec.cyContact == 800);
    CHECK(rec.dwFlags & TOUCHEVENTF_DOWN);
    CHECK(pPostMessageA(h, WM_TOUCH, 1, (LPARAM)handle));
    CHECK(!pGetTouchInputInfo(handle, 1, &rec, sizeof(rec)) && GetLastError() == ERROR_INVALID_HANDLE);
    POP(WM_TOUCH);
    CHECK(msg.lParam != (LPARAM)handle);
    handle = (HTOUCHINPUT)msg.lParam;
    rec.x = rec.y = 0;
    CHECK(pGetTouchInputInfo(handle, 1, &rec, sizeof(rec)) && rec.x == 5500 && rec.y == 6500);
    CHECK(pCloseTouchInputHandle(handle) && !pCloseTouchInputHandle(handle));
    t[0].pointerInfo.pointerFlags = POINTER_FLAG_UP;
    CHECK(pInjectTouchInput(1, t));
    POP(WM_TOUCH);
    DWORD_PTR result = 42;
    CHECK(pSendMessageTimeoutW(h, WM_TOUCH, 1, msg.lParam, 0, 1000, &result) && !result);
    CHECK(!pCloseTouchInputHandle((HTOUCHINPUT)msg.lParam));
    CHECK(pUnregisterTouchWindow(h) && !pIsTouchWindow(h, NULL));

    GESTURECONFIG gc = {GID_PAN, 6, 8};
    CHECK(pSetGestureConfig(h, 0, 1, &gc, sizeof(gc)));
    gc.dwWant = 0;
    n = 1;
    CHECK(pGetGestureConfig(h, 0, 1, &n, &gc, sizeof(gc)) && gc.dwWant == 6 && gc.dwBlock == 8);
    t[0] = sample(0, 55, down);
    CHECK(pInjectTouchInput(1, t));
    t[0].pointerInfo.pointerFlags = POINTER_FLAG_UP;
    CHECK(pInjectTouchInput(1, t));
    UINT sequence[4] = {GID_BEGIN, GID_PAN, GID_PAN, GID_END};
    for (int i = 0; i < 4; i++) {
        POP(WM_GESTURE);
        GESTUREINFO info = {0};
        info.cbSize = sizeof(info);
        CHECK(pGetGestureInfo((HGESTUREINFO)msg.lParam, &info));
        CHECK(info.dwID == sequence[i] && info.hwndTarget == h);
        CHECK(pCloseGestureInfoHandle((HGESTUREINFO)msg.lParam));
    }

    HSYNTHETICPOINTERDEVICE pen = pCreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
    CHECK(pen);
    POINTER_TYPE_INFO pi = {0};
    pi.type = PT_PEN;
    pi.penInfo.pointerInfo.pointerType = PT_PEN;
    pi.penInfo.pointerInfo.pointerFlags = down;
    pi.penInfo.pointerInfo.ptPixelLocation =
        (POINT){65 - pGetSystemMetrics(SM_XVIRTUALSCREEN), 75 - pGetSystemMetrics(SM_YVIRTUALSCREEN)};
    pi.penInfo.penMask = PEN_MASK_PRESSURE | PEN_MASK_TILT_X;
    pi.penInfo.pressure = 412;
    pi.penInfo.tiltX = -5;
    CHECK(pInjectSyntheticPointerInput(pen, &pi, 1));
    POP(WM_POINTERDOWN);
    id = GET_POINTERID_WPARAM(msg.wParam);
    POINTER_PEN_INFO out = {0};
    n = rows = 1;
    CHECK(pGetPointerPenInfo(id, &out) && pGetPointerPenInfoHistory(id, &rows, &out));
    CHECK(pGetPointerFramePenInfo(id, &n, &out) && pGetPointerFramePenInfoHistory(id, &rows, &n, &out));
    CHECK(out.pressure == 412 && out.tiltX == -5);
    CHECK(!pGetPointerTouchInfo(id, two));
    pi.penInfo.pointerInfo.pointerFlags = POINTER_FLAG_UP;
    CHECK(pInjectSyntheticPointerInput(pen, &pi, 1));
    POP(WM_POINTERUP);
    pDestroySyntheticPointerDevice(pen);
    CHECK(!pInjectSyntheticPointerInput(pen, &pi, 1));

    CHECK(pShutdownBlockReasonCreate(h, L"save"));
    DWORD chars = 0;
    CHECK(pShutdownBlockReasonQuery(h, NULL, &chars) && chars == 5);
    WCHAR text[5] = {0};
    CHECK(pShutdownBlockReasonQuery(h, text, &chars) && !wcscmp(text, L"save"));
    CHECK(pShutdownBlockReasonDestroy(h));
    AR_STATE state = (AR_STATE)0;
    CHECK(pGetAutoRotationState(&state) && (state & AR_NOT_SUPPORTED));
    ORIENTATION_PREFERENCE old, current;
    CHECK(pGetDisplayAutoRotationPreferences(&old));
    CHECK(pSetDisplayAutoRotationPreferences(ORIENTATION_PREFERENCE_LANDSCAPE));
    CHECK(pGetDisplayAutoRotationPreferences(&current) && current == ORIENTATION_PREFERENCE_LANDSCAPE);
    CHECK(pSetDisplayAutoRotationPreferences(old));
    CHECK(pDestroyWindow(h) && pUnregisterClassW(cls.lpszClassName, cls.hInstance));
    puts("PASS user32_contacts");
    return 0;
}
