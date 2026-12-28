#undef _WIN32_WINNT
#include "check.h"

/* A missing control aborts both creation paths before WM_INITDIALOG. The
 * documented opt-in keeps the other controls, including a resource icon. */
#define LOAD(name)                                                                      \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(user, #name); \
    CHECK(p##name != NULL)

static HWND initialized, destroyed;
static INT_PTR CALLBACK observe(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    (void)wp;
    (void)lp;
    if (msg == WM_INITDIALOG)
        initialized = hwnd;
    if (msg == WM_DESTROY)
        destroyed = hwnd;
    return FALSE;
}

static WORD *align4(WORD *p) {
    return (WORD *)(((uintptr_t)p + 3) & ~(uintptr_t)3);
}

static WORD *item(WORD *p, DWORD style, WORD id, const WCHAR *missing, WORD icon) {
    p = align4(p);
    DLGITEMTEMPLATE child = {0};
    child.style = WS_CHILD | style;
    child.x = child.y = 3;
    child.cx = child.cy = 16;
    child.id = id;
    memcpy(p, &child, sizeof(child));
    p += sizeof(child) / sizeof(*p);
    if (missing) {
        do {
            *p++ = *missing;
        } while (*missing++);
    } else {
        *p++ = 0xffff;
        *p++ = 0x82;
    }
    if (icon) {
        *p++ = 0xffff;
        *p++ = icon;
    } else
        *p++ = 0;
    *p++ = 0;
    return p;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(user);
    LOAD(CreateWindowExW);
    LOAD(DestroyWindow);
    LOAD(IsWindow);
    LOAD(IsWindowEnabled);
    LOAD(CreateDialogIndirectParamW);
    LOAD(DialogBoxIndirectParamW);
    LOAD(GetDlgItem);
    LOAD(SendMessageW);
    DWORD storage[128] = {0};
    DLGTEMPLATE *tmpl = (DLGTEMPLATE *)storage;
    tmpl->style = WS_POPUP;
    tmpl->cx = 100;
    tmpl->cy = 70;
    tmpl->cdit = 3;
    WORD *p = (WORD *)(tmpl + 1) + 3;
    p = item(p, SS_LEFT, 91, NULL, 0);
    p = item(p, SS_LEFT, 92, L"MissingDialogClassForProbe", 0);
    p = item(p, SS_ICON, 93, NULL, 32513);
    CHECK((BYTE *)p <= (BYTE *)(storage + 128));
    HWND parent = pCreateWindowExW(0, L"Static", NULL, WS_POPUP, 0, 0, 110, 100, NULL, NULL, NULL, NULL);
    CHECK(parent && pIsWindowEnabled(parent));
    HWND dlg = pCreateDialogIndirectParamW(NULL, tmpl, parent, observe, 0);
    CHECK(!dlg && !initialized && destroyed && !pIsWindow(destroyed));
    destroyed = NULL;
    CHECK(pDialogBoxIndirectParamW(NULL, tmpl, parent, observe, 0) == -1);
    CHECK(!initialized && destroyed && !pIsWindow(destroyed));
    CHECK(pIsWindowEnabled(parent));
    tmpl->style |= DS_NOFAILCREATE;
    dlg = pCreateDialogIndirectParamW(NULL, tmpl, parent, observe, 0);
    CHECK(dlg && initialized == dlg && pIsWindow(dlg));
    CHECK(pGetDlgItem(dlg, 91) && !pGetDlgItem(dlg, 92));
    HWND icon = pGetDlgItem(dlg, 93);
    CHECK(icon && pSendMessageW(icon, STM_GETICON, 0, 0));
    CHECK(pDestroyWindow(dlg) && pDestroyWindow(parent));
    puts("PASS user32_dialog_failure");
    return 0;
}
