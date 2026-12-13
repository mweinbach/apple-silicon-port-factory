#undef _WIN32_WINNT
#include "check.h"

/* Native Win64 BUTTON/STATIC owner draws, clipping, state and borrowed bitmap
 * ownership. All pixels are in a caller-owned compatible memory DC. */
#define LOAD(module, name)                                                                \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

static WNDPROC fallback;
static __typeof__(&SendMessageW) send;
static __typeof__(&SetPixel) pixel;
static __typeof__(&DestroyWindow) destroy;
static HDC target;
static HWND button, label, discard;
static int failure, draws;

static LRESULT CALLBACK parent_proc(HWND wnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_CTLCOLORSTATIC && discard && (HWND)lp == discard) {
        destroy(discard);
        return 0;
    }
    if (msg == WM_DRAWITEM) {
        const DRAWITEMSTRUCT *draw = (const DRAWITEMSTRUCT *)lp;
        if (wp != draw->CtlID || draw->itemID || draw->itemData || draw->itemAction != ODA_DRAWENTIRE ||
            draw->hDC != target || draw->rcItem.left || draw->rcItem.top || draw->rcItem.right != 88 ||
            draw->rcItem.bottom != 24)
            failure = 1;
        if (draw->hwndItem == button) {
            if (draw->CtlType != ODT_BUTTON || draw->itemState != ODS_SELECTED ||
                !(send(button, BM_GETSTATE, 0, 0) & BST_PUSHED))
                failure = 2;
        } else if (draw->hwndItem == label) {
            if (draw->CtlType != ODT_STATIC || draw->itemState != ODS_DISABLED)
                failure = 3;
        } else
            failure = 4;
        draws++;
        pixel(draw->hDC, 4, 4, RGB(45, 169, 104));
        return TRUE;
    }
    return fallback(wnd, msg, wp, lp);
}

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll"), gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(user && gdi);
    LOAD(user, RegisterClassExW);
    LOAD(user, UnregisterClassW);
    LOAD(user, DefWindowProcW);
    LOAD(user, SendMessageW);
    LOAD(user, CreateWindowExW);
    LOAD(user, DestroyWindow);
    LOAD(user, IsWindow);
    LOAD(user, GetSysColor);
    LOAD(gdi, CreateCompatibleDC);
    LOAD(gdi, CreateCompatibleBitmap);
    LOAD(gdi, SelectObject);
    LOAD(gdi, DeleteDC);
    LOAD(gdi, DeleteObject);
    LOAD(gdi, SetPixel);
    LOAD(gdi, GetPixel);
    LOAD(gdi, GetObjectType);
    fallback = pDefWindowProcW;
    send = pSendMessageW;
    pixel = pSetPixel;
    destroy = pDestroyWindow;
    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpfnWndProc = parent_proc;
    wc.lpszClassName = L"ControlLabelsProbe";
    CHECK(pRegisterClassExW(&wc));
    HWND parent =
        pCreateWindowExW(0, wc.lpszClassName, L"", WS_POPUP, 0, 0, 300, 250, NULL, NULL, wc.hInstance, NULL);
    CHECK(parent);
#define CHILD(cls, style, id) \
    pCreateWindowExW(0, cls, NULL, WS_CHILD | (style), 0, 0, 88, 24, parent, (HMENU)(id), wc.hInstance, NULL)
    button = CHILD(L"Button", BS_OWNERDRAW, 11);
    label = CHILD(L"Static", SS_OWNERDRAW | WS_DISABLED, 12);
    HWND solid = CHILD(L"Static", SS_GRAYRECT, 13);
    HWND image = CHILD(L"Static", SS_BITMAP | SS_CENTERIMAGE, 14);
    CHECK(button && label && solid && image);
    target = pCreateCompatibleDC(NULL);
    HBITMAP bitmap = pCreateCompatibleBitmap(target, 96, 32);
    CHECK(target && bitmap);
    HGDIOBJ old = pSelectObject(target, bitmap);
    CHECK(old && old != HGDI_ERROR);
    pixel(target, 90, 26, RGB(19, 7, 25));
    send(solid, WM_PRINTCLIENT, (WPARAM)target, PRF_CLIENT);
    CHECK(pGetPixel(target, 30, 10) == pGetSysColor(COLOR_3DSHADOW));
    CHECK(pGetPixel(target, 90, 26) == RGB(19, 7, 25));
    send(button, BM_SETSTATE, TRUE, 0);
    send(button, WM_PRINTCLIENT, 1, PRF_CLIENT);
    CHECK(!draws);
    send(button, WM_PRINTCLIENT, (WPARAM)target, PRF_CLIENT);
    send(label, WM_PRINTCLIENT, (WPARAM)target, PRF_CLIENT);
    CHECK(draws == 2 && !failure);
    CHECK(pGetPixel(target, 4, 4) == RGB(45, 169, 104));
    discard = label;
    send(label, WM_PRINTCLIENT, (WPARAM)target, PRF_CLIENT);
    CHECK(!pIsWindow(label) && draws == 2);
    HBITMAP borrowed = pCreateCompatibleBitmap(target, 2, 2);
    CHECK(borrowed && !send(image, STM_SETIMAGE, IMAGE_BITMAP, (LPARAM)borrowed));
    CHECK(send(image, STM_GETIMAGE, IMAGE_BITMAP, 0) == (LRESULT)borrowed);
    CHECK(destroy(parent));
    CHECK(pGetObjectType(borrowed) == OBJ_BITMAP);
    CHECK(pDeleteObject(borrowed));
    CHECK(pSelectObject(target, old) == bitmap);
    CHECK(pDeleteObject(bitmap) && pDeleteDC(target));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    puts("PASS user32_labels");
    return 0;
}
