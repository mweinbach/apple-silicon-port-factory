/* Test-only, self-contained guest System32 IME. Never register on the host. */
#undef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <imm.h>
#define ENTRY __declspec(dllexport)
static BOOL registered, selected;
static DWORD updated;
static HIMC active;
static const WCHAR reading[] = L"read", spelling[] = L"\x8a9e";
static BOOL equal(const WCHAR *p, const WCHAR *q) {
    if (!p || !q)
        return FALSE;
    while (*p && *p == *q) {
        p++;
        q++;
    }
    return *p == *q;
}
static void copy_text(WCHAR *p, const WCHAR *q) {
    while ((*p++ = *q++) != 0) {
    }
}
BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved) {
    (void)instance;
    (void)reason;
    (void)reserved;
    return TRUE;
}
ENTRY BOOL WINAPI ImeInquire(DWORD *info, WCHAR *name, DWORD flags) {
    if (flags || !info || !name)
        return FALSE;
    info[0] = 32;
    info[1] = 0x00090000;
    info[2] = 0x1d;
    info[3] = 2;
    info[4] = 0;
    info[5] = 1;
    info[6] = 1;
    copy_text(name, L"IMEFixture");
    return TRUE;
}
ENTRY BOOL WINAPI ImeDestroy(UINT reserved) {
    registered = FALSE;
    selected = FALSE;
    active = NULL;
    return reserved == 0;
}
ENTRY BOOL WINAPI ImeSelect(HIMC himc, BOOL value) {
    if (!himc)
        return FALSE;
    selected = value;
    return TRUE;
}
ENTRY BOOL WINAPI ImeSetActiveContext(HIMC himc, BOOL value) {
    if (!selected)
        return FALSE;
    active = value ? himc : NULL;
    return TRUE;
}
ENTRY BOOL WINAPI ImeRegisterWord(const WCHAR *r, DWORD style, const WCHAR *word) {
    if (style != 0x12345678 || !equal(r, reading) || !equal(word, spelling))
        return FALSE;
    registered = TRUE;
    return TRUE;
}
ENTRY BOOL WINAPI ImeUnregisterWord(const WCHAR *r, DWORD style, const WCHAR *word) {
    if (!registered || style != 0x12345678 || !equal(r, reading) || !equal(word, spelling))
        return FALSE;
    registered = FALSE;
    return TRUE;
}
ENTRY UINT WINAPI ImeEnumRegisterWord(REGISTERWORDENUMPROCW proc, const WCHAR *r, DWORD style,
                                      const WCHAR *word, LPVOID arg) {
    if (!proc || !registered || (r && !equal(r, reading)) || (word && !equal(word, spelling)) ||
        (style && style != 0x12345678))
        return 0;
    return (UINT)proc(reading, 0x12345678, spelling, arg);
}
ENTRY UINT WINAPI ImeGetRegisterWordStyle(UINT count, STYLEBUFW *items) {
    if (!count)
        return 2;
    if (!items)
        return 0;
    items[0].dwStyle = 0x12345678;
    copy_text(items[0].szDescription, L"Word");
    if (count == 1)
        return 1;
    items[1].dwStyle = 0x87654321;
    copy_text(items[1].szDescription, spelling);
    return 2;
}
ENTRY BOOL WINAPI ImeConfigure(HKL hkl, HWND hwnd, DWORD mode, LPVOID data) {
    REGISTERWORDW *item = (REGISTERWORDW *)data;
    return (((DWORD)(ULONG_PTR)hkl == 0xe7a00409 && !hwnd) ||
            ((DWORD)(ULONG_PTR)hkl == 0xe7a00411 && hwnd)) &&
           mode == 2 && item && equal(item->lpReading, reading) && equal(item->lpWord, spelling);
}
ENTRY LRESULT WINAPI ImeEscape(HIMC himc, UINT code, LPVOID data) {
    if (code == 3 && data)
        return *(UINT *)data == 0x1006;
    if (code == 0x1006 && data) {
        copy_text((WCHAR *)data, L"Fixture");
        return (LRESULT)0x1234567812345678ULL;
    }
    if (code == 0x0802)
        return (LRESULT)updated;
    if (code == 0x0801)
        return (LRESULT)himc == (LRESULT)active && active != NULL;
    return 0;
}
ENTRY DWORD WINAPI ImeConversionList(HIMC himc, const WCHAR *src, CANDIDATELIST *out, DWORD bytes,
                                     UINT flags) {
    (void)himc;
    if (flags == 3)
        return 10;
    if (flags != 1 || (!equal(src, reading) && !equal(src, L"bad")))
        return 0;
    if (!bytes)
        return 40;
    if (bytes < 40 || !out)
        return 0;
    out->dwSize = 40;
    out->dwStyle = 1;
    out->dwCount = 2;
    out->dwSelection = 1;
    out->dwPageStart = 0;
    out->dwPageSize = 2;
    DWORD *offset = (DWORD *)((BYTE *)out + 24);
    offset[0] = 32;
    offset[1] = equal(src, L"bad") ? 0xfffffff0u : 36;
    copy_text((WCHAR *)((BYTE *)out + 32), spelling);
    copy_text((WCHAR *)((BYTE *)out + 36), L"x");
    return 40;
}
ENTRY BOOL WINAPI ImeProcessKey(HIMC himc, UINT vk, LPARAM lp, const BYTE *state) {
    return selected && himc && state && vk == 'X' && (lp & 0xffff) == 1;
}
typedef struct {
    UINT msg;
    WPARAM wp;
    LPARAM lp;
} TRANS;
typedef struct {
    UINT count;
    TRANS records[1];
} TRANS_LIST;
ENTRY UINT WINAPI ImeToAsciiEx(UINT vk, UINT scan, const BYTE *state, TRANS_LIST *list, UINT flags,
                               HIMC himc) {
    if (!selected || !himc || vk != 'X' || scan != 0x2d || !state || flags || !list || !list->count)
        return 0;
    list->records[0].msg = WM_IME_CHAR;
    list->records[0].wp = 0x8a9e;
    list->records[0].lp = 1;
    return 1;
}
ENTRY BOOL WINAPI NotifyIME(HIMC himc, DWORD action, DWORD index, DWORD value) {
    if (selected && himc && action == 3) {
        updated = (index << 16) | value;
        return TRUE;
    }
    return selected && himc && action == 0x15 && index == 4 && !value;
}
ENTRY BOOL WINAPI ImeSetCompositionString(HIMC himc, DWORD index, LPCVOID comp, DWORD size, LPCVOID read,
                                          DWORD rsize) {
    return selected && himc && index == 9 && comp && size == 2 && !read && !rsize;
}
ENTRY DWORD WINAPI ImeGetImeMenuItems(HIMC himc, DWORD flags, DWORD type, IMEMENUITEMINFOW *parent,
                                      IMEMENUITEMINFOW *menu, DWORD bytes) {
    if (!selected || !himc || flags || type != 1 || parent)
        return 0;
    if (!menu)
        return 1;
    if (bytes < sizeof(*menu))
        return 0;
    menu->cbSize = sizeof(*menu);
    menu->wID = 99;
    menu->dwItemData = 0x12345678;
    copy_text(menu->szString, spelling);
    return 1;
}
