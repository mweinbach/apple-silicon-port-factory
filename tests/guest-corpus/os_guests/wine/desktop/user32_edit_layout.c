#undef _WIN32_WINNT
#include "check.h"

/* Wrapped EDIT lines use the guest hook. Reentry into a layout query, replacement
 * of all text, and destruction of the control must be safe inside WB_LEFT. */
#define LOAD(name)                                                                      \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(user, #name); \
    CHECK(p##name != NULL)

static HWND edit;
static __typeof__(&SendMessageW) send;
static __typeof__(&DestroyWindow) destroy;
static int calls, failure, reentered, phase;
static const WCHAR source[] = L"WWWWWWWWWWWWWWWWWWWWWWWW";

static int CALLBACK wrap_w(LPWSTR p, int at, int count, int code) {
    calls++;
    if (code != WB_LEFT || at < 1 || at >= count || p[0] != L'W')
        failure = 1;
    if (reentered) {
        failure = 2;
        return 0;
    }
    reentered = 1;
    if (phase == 1) {
        phase = 0;
        if (!send(edit, WM_SETTEXT, 0, (LPARAM)L"q"))
            failure = 3;
    } else if (phase == 2) {
        phase = 0;
        if (!destroy(edit))
            failure = 4;
    } else if (send(edit, EM_GETLINECOUNT, 0, 0) < 2) {
        failure = 5;
    }
    reentered = 0;
    return at > 2 ? 2 : 0;
}

static int CALLBACK wrap_a(LPSTR p, int at, int count, int code) {
    if (code != WB_LEFT || at < 1 || at >= count)
        failure = 6;
    if ((BYTE)p[0] == 0xc3 && (BYTE)p[1] == 0xa9) {
        if (count != 10)
            failure = 7;
        calls++;
        return 2;
    }
    return 0;
}

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(user);
    LOAD(CreateWindowExW);
    LOAD(DestroyWindow);
    LOAD(SendMessageW);
    LOAD(GetWindowTextW);
    LOAD(IsWindow);
    WNDPROC edit_a = (WNDPROC)(void *)GetProcAddress(user, "EditWndProc");
    CHECK(edit_a);
    send = pSendMessageW;
    destroy = pDestroyWindow;
    HWND parent = pCreateWindowExW(0, L"Static", NULL, WS_POPUP, 0, 0, 660, 280, NULL, NULL, NULL, NULL);
    CHECK(parent);
    edit = pCreateWindowExW(0, L"Edit", source, WS_CHILD | ES_MULTILINE, 0, 0, 620, 220, parent, (HMENU)1,
                            NULL, NULL);
    CHECK(edit);
    RECT format = {0, 0, (LONG)LOWORD(send(edit, EM_POSFROMCHAR, 4, 0)), 200};
    CHECK(format.right > 10 && format.right < 600);
    send(edit, EM_SETRECTNP, 0, (LPARAM)&format);
    CHECK(send(edit, EM_LINEINDEX, 1, 0) == 4);
    send(edit, EM_SETWORDBREAKPROC, 0, (LPARAM)wrap_w);
    CHECK(send(edit, EM_LINEINDEX, 1, 0) == 2 && calls && !failure);
    CHECK(send(edit, EM_LINELENGTH, 0, 0) == 2);
    phase = 1;
    send(edit, EM_GETLINECOUNT, 0, 0);
    WCHAR text[8];
    CHECK(!phase && !failure && pGetWindowTextW(edit, text, 8) == 1 && text[0] == L'q');
    CHECK(send(edit, EM_GETLINECOUNT, 0, 0) == 1);
    calls = 0;
    edit_a(edit, EM_SETWORDBREAKPROC, 0, (LPARAM)wrap_a);
    CHECK(send(edit, WM_SETTEXT, 0, (LPARAM)L"\u00e9WWWWWWWW"));
    CHECK(send(edit, EM_LINEINDEX, 1, 0) == 1 && calls && !failure);
    send(edit, EM_SETWORDBREAKPROC, 0, 0);
    CHECK(send(edit, WM_SETTEXT, 0, (LPARAM)source));
    phase = 2;
    send(edit, EM_SETWORDBREAKPROC, 0, (LPARAM)wrap_w);
    CHECK(!phase && !failure && !pIsWindow(edit));
    CHECK(destroy(parent));
    puts("PASS user32_edit_layout");
    return 0;
}
