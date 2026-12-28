// Virtual injection only. Run under the headless x64 guest harness.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)
typedef struct {
    DWORD kind;
    union {
        POINTER_TOUCH_INFO touch;
        POINTER_PEN_INFO pen;
    };
} Synthetic;
_Static_assert(sizeof(Synthetic) == 152, "POINTER_TYPE_INFO");
_Static_assert(sizeof(POINTER_DEVICE_INFO) == 1080, "POINTER_DEVICE_INFO");
_Static_assert(sizeof(POINTER_DEVICE_PROPERTY) == 28, "POINTER_DEVICE_PROPERTY");

static LRESULT(WINAPI *defproc)(HWND, UINT, WPARAM, LPARAM);
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    return defproc(h, m, w, l);
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll"), nt = LoadLibraryW(L"win32u.dll");
    CHECK(u && nt);
    defproc = (void *)GetProcAddress(u, "DefWindowProcW");
    CHECK(defproc);
    BIND(u, ATOM, RegisterClassExW, const WNDCLASSEXW *);
    BIND(u, HWND, CreateWindowExW, DWORD, LPCWSTR, LPCWSTR, DWORD, INT, INT, INT, INT, HWND, HMENU, HINSTANCE,
         void *);
    BIND(u, BOOL, DestroyWindow, HWND);
    BIND(u, BOOL, PeekMessageW, MSG *, HWND, UINT, UINT, UINT);
    BIND(u, INT, GetSystemMetrics, INT);
    BIND(u, BOOL, GetPointerDevices, UINT32 *, POINTER_DEVICE_INFO *);
    BIND(u, BOOL, GetPointerDeviceProperties, HANDLE, UINT32 *, POINTER_DEVICE_PROPERTY *);
    BIND(u, BOOL, GetRawPointerDeviceData, UINT32, UINT32, UINT32, POINTER_DEVICE_PROPERTY *, LONG *);
    BIND(u, BOOL, RegisterPointerDeviceNotifications, HWND, BOOL);
    BIND(u, HANDLE, CreateSyntheticPointerDevice, UINT32, UINT32, UINT32);
    BIND(u, BOOL, InjectSyntheticPointerInput, HANDLE, const Synthetic *, UINT32);
    BIND(u, void, DestroySyntheticPointerDevice, HANDLE);
    BIND(nt, BOOL, NtUserGetPointerDeviceRects, HANDLE, RECT *, RECT *);
    BIND(nt, BOOL, NtUserGetPointerInfoList, UINT32, UINT32, UINT_PTR, UINT_PTR, SIZE_T, UINT32 *, UINT32 *,
         void *);
    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpfnWndProc = proc;
    wc.lpszClassName = L"VirtualPointerDevices";
    CHECK(RegisterClassExW(&wc));
    HWND h = CreateWindowExW(0, wc.lpszClassName, L"", WS_POPUP | WS_VISIBLE, 20, 20, 400, 300, NULL, NULL,
                             wc.hInstance, NULL);
    CHECK(h);
    MSG m;
    CHECK(!RegisterPointerDeviceNotifications(NULL, TRUE));
    CHECK(RegisterPointerDeviceNotifications(h, TRUE));
    UINT32 count = 0;
    CHECK(GetPointerDevices(&count, NULL) && !count);
    HANDLE d = CreateSyntheticPointerDevice(PT_PEN, 1, 3);
    CHECK(d);
    CHECK(PeekMessageW(&m, h, 0x238, 0x238, PM_REMOVE));
    CHECK(m.wParam == 1 && (HANDLE)m.lParam == d);
    POINTER_DEVICE_INFO info = {0};
    CHECK(!GetPointerDevices(&count, &info) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && count == 1);
    CHECK(GetPointerDevices(&count, &info) && count == 1);
    CHECK(info.device == d && !info.displayOrientation && info.maxActiveContacts == 1);
    CHECK(info.productString[0] && info.startingCursorId > 1);
    RECT units, screen;
    CHECK(NtUserGetPointerDeviceRects(d, &units, &screen));
    CHECK(units.right > 0 && units.bottom > 0 && screen.left == GetSystemMetrics(SM_XVIRTUALSCREEN));
    POINTER_DEVICE_PROPERTY properties[8];
    CHECK(GetPointerDeviceProperties(d, &count, NULL) && count == 8);
    CHECK(GetPointerDeviceProperties(d, &count, properties));
    CHECK(properties[0].usagePageId == 1 && properties[0].usageId == 0x30);
    CHECK(properties[2].usagePageId == 13 && properties[2].usageId == 0x30);
    Synthetic pen = {0};
    pen.kind = PT_PEN;
    pen.pen.pointerInfo.pointerType = PT_PEN;
    pen.pen.pointerInfo.pointerFlags = POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
    pen.pen.pointerInfo.ptPixelLocation.x = 55 - screen.left;
    pen.pen.pointerInfo.ptPixelLocation.y = 65 - screen.top;
    pen.pen.penFlags = 1;
    pen.pen.penMask = 15;
    pen.pen.pressure = 818;
    pen.pen.tiltX = 14;
    pen.pen.tiltY = -11;
    CHECK(InjectSyntheticPointerInput(d, &pen, 1));
    CHECK(PeekMessageW(&m, h, 0x239, 0x239, PM_REMOVE) && (HANDLE)m.lParam == d);
    CHECK(PeekMessageW(&m, h, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE));
    UINT32 id = LOWORD(m.wParam), one = 1;
    POINTER_PEN_INFO readback = {0};
    CHECK(NtUserGetPointerInfoList(id, PT_PEN, 0, 0, sizeof readback, &one, &one, &readback));
    CHECK(readback.pointerInfo.sourceDevice == d && readback.pressure == 818 && readback.tiltY == -11);
    BYTE raw[34];
    memset(raw, 0xba, sizeof raw);
    CHECK(!GetRawPointerDeviceData(id, 2, count, properties, (LONG *)(raw + 1)));
    CHECK(GetRawPointerDeviceData(id, 1, count, properties, (LONG *)(raw + 1)));
    LONG values[8];
    memcpy(values, raw + 1, sizeof values);
    CHECK(raw[0] == 0xba && raw[33] == 0xba && values[0] == 55 - screen.left && values[1] == 65 - screen.top);
    CHECK(values[2] == 818 && values[3] && values[4] && values[5] == 14 && values[6] == -11 && values[7]);
    pen.pen.pointerInfo.pointerFlags = POINTER_FLAG_UP;
    CHECK(InjectSyntheticPointerInput(d, &pen, 1));
    CHECK(PeekMessageW(&m, h, 0x23a, 0x23a, PM_REMOVE) && (HANDLE)m.lParam == d);
    CHECK(PeekMessageW(&m, h, WM_POINTERUP, WM_POINTERUP, PM_REMOVE) && LOWORD(m.wParam) == id);
    DestroySyntheticPointerDevice(d);
    CHECK(PeekMessageW(&m, h, 0x238, 0x238, PM_REMOVE) && m.wParam == 2 && (HANDLE)m.lParam == d);
    CHECK(GetPointerDevices(&count, NULL) && !count);
    CHECK(!GetPointerDeviceProperties(d, &count, NULL) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(DestroyWindow(h));
    puts("win32u_devices ok");
    puts("PASS win32u_devices");
    return 0;
}
