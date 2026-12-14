// Win64 guest tests for newly implemented kernel32 & kernelbase helpers:
// heap tagging, virtual buffers, console NLS/cursor/palette/window/menu state,
// locale/eventlog/handle/file helpers, resource IDs, BEM references & ETW desc.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef struct {
    void *base;
    void *commit_limit;
    void *reserve_limit;
} virtual_buffer_t;

typedef struct {
    ULONG allocs;
    ULONG frees;
    SIZE_T bytes;
} heap_tag_info_t;

typedef struct {
    ULONGLONG ptr;
    ULONG size;
    ULONG reserved;
} event_data_desc_t;

static ULONG g_bem_freed = 0;
static void *g_bem_last_inst = NULL;
static void WINAPI on_bem_free(void *inst) {
    g_bem_freed += 1;
    g_bem_last_inst = inst;
}

#define LOAD_K(type, local, sym) type local = (type)(void *)GetProcAddress(k32, #sym); CHECK(local)
#define LOAD_KB(type, local, sym) type local = (type)(void *)GetProcAddress(kb, #sym); CHECK(local)

int main(void) {
    CHECK(GetModuleHandleA("kernel32.dll") != NULL);
    HMODULE k32 = LoadLibraryW(L"kernel32.dll");
    HMODULE kb = LoadLibraryW(L"kernelbase.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(k32 && kb && gdi);

    CHECK(sizeof(virtual_buffer_t) == 24 && sizeof(event_data_desc_t) == 16);

    typedef DWORD (WINAPI *heap_create_tags_t)(HANDLE, DWORD, LPCWSTR, LPCWSTR);
    typedef LPWSTR (WINAPI *heap_query_tag_t)(HANDLE, DWORD, WORD, BOOL, LPVOID);
    typedef BOOL (WINAPI *create_vb_t)(void *, SIZE_T, SIZE_T);
    typedef BOOL (WINAPI *extend_vb_t)(void *, void *);
    typedef BOOL (WINAPI *trim_vb_t)(void *);
    typedef BOOL (WINAPI *free_vb_t)(void *);
    typedef LONG (WINAPI *vb_handler_t)(DWORD, const void *, void *);
    typedef BOOL (WINAPI *get_nls_t)(HANDLE, DWORD *);
    typedef BOOL (WINAPI *set_nls_t)(HANDLE, DWORD);
    typedef int (WINAPI *show_cur_t)(HANDLE, BOOL);
    typedef BOOL (WINAPI *set_max_win_t)(HANDLE, COORD);
    typedef BOOL (WINAPI *set_pal_t)(HANDLE, HPALETTE, UINT);
    typedef BOOL (WINAPI *validate_loc_t)(LCID);
    typedef BOOL (WINAPI *q_ev_t)(HANDLE, DWORD *);
    typedef BOOL (WINAPI *close_sys_t)(HANDLE);
    typedef BOOL (WINAPI *priv_move_t)(LPCWSTR, LPCWSTR, DWORD);
    typedef ULONG_PTR (WINAPI *map_res_t)(LPCWSTR);
    typedef void (WINAPI *free_res_t)(ULONG_PTR);
    typedef HRESULT (WINAPI *bem_create_t)(const GUID *, void *, void (WINAPI *)(void *), void **);
    typedef HRESULT (WINAPI *bem_copy_t)(void *, void **);
    typedef void (WINAPI *bem_free_t)(void *);
    typedef void (WINAPI *etw_desc_t)(void *, const void *, ULONG);
    typedef HPALETTE (WINAPI *create_pal_t)(const LOGPALETTE *);
    typedef BOOL (WINAPI *del_obj_t)(HGDIOBJ);
    typedef BOOL (WINAPI *get_csbiex_t)(HANDLE, PCONSOLE_SCREEN_BUFFER_INFOEX);
    typedef BOOL (WINAPI *set_csbiex_t)(HANDLE, PCONSOLE_SCREEN_BUFFER_INFOEX);

    LOAD_K(heap_create_tags_t, pHeapCreateTags, HeapCreateTagsW);
    LOAD_K(heap_query_tag_t, pHeapQueryTag, HeapQueryTagW);
    LOAD_K(create_vb_t, pCreateVb, CreateVirtualBuffer);
    LOAD_K(extend_vb_t, pExtendVb, ExtendVirtualBuffer);
    LOAD_K(trim_vb_t, pTrimVb, TrimVirtualBuffer);
    LOAD_K(free_vb_t, pFreeVb, FreeVirtualBuffer);
    LOAD_K(vb_handler_t, pVbHandler, VirtualBufferExceptionHandler);
    LOAD_K(get_nls_t, pGetNls, GetConsoleNlsMode);
    LOAD_K(set_nls_t, pSetNls, SetConsoleNlsMode);
    LOAD_K(show_cur_t, pShowCur, ShowConsoleCursor);
    LOAD_K(set_max_win_t, pSetMaxWin, SetConsoleMaximumWindowSize);
    LOAD_K(set_pal_t, pSetPal, SetConsolePalette);
    LOAD_K(validate_loc_t, pValidateLoc, ValidateLocale);
    LOAD_K(q_ev_t, pQNumEv, QueryNumberOfEventLogRecords);
    LOAD_K(q_ev_t, pQOldEv, QueryOldestEventLogRecord);
    LOAD_K(close_sys_t, pCloseSys, CloseSystemHandle);
    LOAD_K(priv_move_t, pPrivMove, PrivMoveFileIdentityW);
    LOAD_K(get_csbiex_t, pGetCsbiEx, GetConsoleScreenBufferInfoEx);
    LOAD_K(set_csbiex_t, pSetCsbiEx, SetConsoleScreenBufferInfoEx);

    LOAD_KB(map_res_t, pMapRes, BaseDllMapResourceIdW);
    LOAD_KB(free_res_t, pFreeRes, BaseDllFreeResourceId);
    LOAD_KB(bem_create_t, pBemCreate, BemCreateReference);
    LOAD_KB(bem_copy_t, pBemCopy, BemCopyReference);
    LOAD_KB(bem_free_t, pBemFree, BemFreeReference);
    LOAD_KB(etw_desc_t, pEtwDesc, NlsEventDataDescCreate);

    create_pal_t pCreatePal = (create_pal_t)(void *)GetProcAddress(gdi, "CreatePalette");
    del_obj_t pDelObj = (del_obj_t)(void *)GetProcAddress(gdi, "DeleteObject");
    CHECK(pCreatePal && pDelObj);

    /* 1. HeapCreateTagsW / HeapQueryTagW */
    HANDLE h = HeapCreate(0, 0, 0);
    CHECK(h);
    CHECK(pHeapCreateTags(h, 0, L"K32!", L"X\0Y\0") == (1u << 18));
    CHECK(pHeapCreateTags(h, 0, L"!SUB_", L"Z\0") == (3u << 18));
    void *hp = HeapAlloc(h, 2u << 18, 48);
    CHECK(hp);
    hp = HeapReAlloc(h, 0, hp, 80);
    CHECK(hp);
    heap_tag_info_t tinfo = { 5, 5, 5 };
    LPWSTR tn = pHeapQueryTag(h, 0, 2, FALSE, &tinfo);
    CHECK(tn && wcscmp(tn, L"K32!Y") == 0 && tinfo.allocs == 1 && tinfo.frees == 0 && tinfo.bytes == 80);
    CHECK(HeapFree(h, 0, hp));
    tn = pHeapQueryTag(h, 0, 2, TRUE, &tinfo);
    CHECK(tn && tinfo.allocs == 1 && tinfo.frees == 1 && tinfo.bytes == 0);
    tn = pHeapQueryTag(h, 0, 2, FALSE, &tinfo);
    CHECK(tn && tinfo.allocs == 0 && tinfo.frees == 0 && tinfo.bytes == 0);
    LPWSTR tn3 = pHeapQueryTag(h, 0, 3, FALSE, NULL);
    CHECK(tn3 && wcscmp(tn3, L"!SUB_Z") == 0);
    CHECK(pHeapQueryTag(h, 0, 99, FALSE, NULL) == NULL && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pHeapCreateTags(NULL, 0, L"K_", L"A\0") == 0 && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(HeapDestroy(h));
    CHECK(pHeapQueryTag(h, 0, 1, FALSE, NULL) == NULL && GetLastError() == ERROR_INVALID_HANDLE);

    /* 2. VirtualBuffer family (unaligned descriptor) */
    BYTE vb_raw[sizeof(virtual_buffer_t) + 2];
    memset(vb_raw, 0xaa, sizeof(vb_raw));
    void *vb_ptr = vb_raw + 1;
    CHECK(pCreateVb(vb_ptr, 0x1000, 0x4000));
    CHECK(vb_raw[0] == 0xaa && vb_raw[sizeof(vb_raw) - 1] == 0xaa);
    virtual_buffer_t vb;
    memcpy(&vb, vb_ptr, sizeof(vb));
    CHECK(vb.base && (BYTE *)vb.commit_limit == (BYTE *)vb.base + 0x1000);
    CHECK((BYTE *)vb.reserve_limit == (BYTE *)vb.base + 0x4000);
    *(DWORD *)vb.base = 0x13572468u;
    CHECK(*(DWORD *)vb.base == 0x13572468u);
    BYTE *p2 = (BYTE *)vb.base + 0x2010;
    CHECK(pExtendVb(vb_ptr, p2));
    *p2 = 0x99;
    CHECK(*p2 == 0x99);
    EXCEPTION_RECORD rec;
    memset(&rec, 0, sizeof(rec));
    rec.ExceptionCode = EXCEPTION_ACCESS_VIOLATION;
    rec.NumberParameters = 2;
    rec.ExceptionInformation[1] = (ULONG_PTR)((BYTE *)vb.base + 0x3008);
    EXCEPTION_POINTERS ep = { &rec, NULL };
    CHECK(pVbHandler(EXCEPTION_ACCESS_VIOLATION, &ep, vb_ptr) == EXCEPTION_CONTINUE_EXECUTION);
    memcpy(&vb, vb_ptr, sizeof(vb));
    CHECK(vb.commit_limit == vb.reserve_limit);
    CHECK(pTrimVb(vb_ptr));
    memcpy(&vb, vb_ptr, sizeof(vb));
    CHECK(vb.commit_limit == vb.base);
    CHECK(pFreeVb(vb_ptr) && !pFreeVb(vb_ptr));

    /* 3. Console helpers */
    FreeConsole();
    CHECK(AllocConsole());
    HANDLE pri = GetStdHandle(STD_OUTPUT_HANDLE);
    CHECK(pri != NULL && pri != INVALID_HANDLE_VALUE);
    HANDLE scr = CreateConsoleScreenBuffer(GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                           NULL, CONSOLE_TEXTMODE_BUFFER, NULL);
    HANDLE scr2 = CreateConsoleScreenBuffer(GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                            NULL, CONSOLE_TEXTMODE_BUFFER, NULL);
    HANDLE ro = CreateConsoleScreenBuffer(GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                          NULL, CONSOLE_TEXTMODE_BUFFER, NULL);
    CHECK(scr != INVALID_HANDLE_VALUE && scr2 != INVALID_HANDLE_VALUE && ro != INVALID_HANDLE_VALUE);

    CHECK(!pSetNls(ro, 0x0013) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pSetNls(scr, 0x0013));
    BYTE nls_raw[6];
    memset(nls_raw, 0xee, sizeof(nls_raw));
    DWORD *odd_nls = (DWORD *)(nls_raw + 1);
    CHECK(pGetNls(ro, odd_nls));
    DWORD nls_val = 0;
    memcpy(&nls_val, odd_nls, 4);
    CHECK(nls_val == 0x0013 && nls_raw[0] == 0xee && nls_raw[5] == 0xee);
    CHECK(!pGetNls(scr, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

    CONSOLE_CURSOR_INFO cci = { 0, 0 };
    CHECK(GetConsoleCursorInfo(scr, &cci) && cci.bVisible);
    CHECK(pShowCur(scr, FALSE) == -1);
    CHECK(pShowCur(scr, FALSE) == -2);
    CHECK(GetConsoleCursorInfo(scr, &cci) && cci.bVisible);
    CONSOLE_CURSOR_INFO hide_caret = { 50, FALSE };
    CHECK(SetConsoleCursorInfo(scr, &hide_caret));
    CHECK(pShowCur(scr, TRUE) == -1);
    CHECK(GetConsoleCursorInfo(scr, &cci) && !cci.bVisible && cci.dwSize == 50);
    CHECK(pShowCur(scr2, TRUE) == 1);
    CHECK(pShowCur(scr, TRUE) == 0);
    CHECK(pShowCur(ro, TRUE) == -1 && GetLastError() == ERROR_ACCESS_DENIED);

    CONSOLE_SCREEN_BUFFER_INFOEX ex;
    memset(&ex, 0, sizeof(ex));
    ex.cbSize = sizeof(ex);
    CHECK(pGetCsbiEx(scr, &ex));
    CHECK(ex.dwSize.X >= 4 && ex.dwSize.Y >= 3);
    SHORT mw = (SHORT)(ex.dwSize.X - 2);
    SHORT mh = (SHORT)(ex.dwSize.Y - 1);
    COORD max_sz = { mw, mh };
    COORD bad_sz = { 0, 10 };
    CHECK(!pSetMaxWin(scr, bad_sz) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pSetMaxWin(scr, max_sz));
    COORD largest = GetLargestConsoleWindowSize(scr);
    CHECK(largest.X == mw && largest.Y == mh);
    memset(&ex, 0, sizeof(ex));
    ex.cbSize = sizeof(ex);
    CHECK(pGetCsbiEx(scr, &ex));
    CHECK(ex.dwMaximumWindowSize.X == mw && ex.dwMaximumWindowSize.Y == mh);
    CHECK(ex.srWindow.Right - ex.srWindow.Left + 1 == mw);
    CHECK(ex.srWindow.Bottom - ex.srWindow.Top + 1 == mh);
    SMALL_RECT too_wide = { 0, 0, mw, (SHORT)(mh - 1) };
    SMALL_RECT ok_win = { 0, 0, (SHORT)(mw - 1), (SHORT)(mh - 1) };
    CHECK(!SetConsoleWindowInfo(scr, TRUE, &too_wide) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(SetConsoleWindowInfo(scr, TRUE, &ok_win));

    BYTE pal_bytes[sizeof(LOGPALETTE) + sizeof(PALETTEENTRY)];
    memset(pal_bytes, 0, sizeof(pal_bytes));
    LOGPALETTE *lp = (LOGPALETTE *)pal_bytes;
    lp->palVersion = 0x0300;
    lp->palNumEntries = 2;
    lp->palPalEntry[0].peRed = 0x10; lp->palPalEntry[0].peGreen = 0x20; lp->palPalEntry[0].peBlue = 0x30;
    lp->palPalEntry[1].peRed = 0xAA; lp->palPalEntry[1].peGreen = 0xBB; lp->palPalEntry[1].peBlue = 0xCC;
    HPALETTE hpal = pCreatePal(lp);
    CHECK(hpal);

    CONSOLE_SCREEN_BUFFER_INFOEX pri_ex;
    memset(&pri_ex, 0, sizeof(pri_ex));
    pri_ex.cbSize = sizeof(pri_ex);
    CHECK(pGetCsbiEx(pri, &pri_ex));
    DWORD old_pri_c0 = pri_ex.ColorTable[0];
    CHECK(!pSetPal(pri, hpal, 1) && GetLastError() == ERROR_NOT_SUPPORTED);
    pri_ex.ColorTable[0] = old_pri_c0 ^ 0x00112233u;
    CHECK(!pSetCsbiEx(pri, &pri_ex) && GetLastError() == ERROR_NOT_SUPPORTED);
    pri_ex.cbSize = sizeof(pri_ex);
    CHECK(pGetCsbiEx(pri, &pri_ex) && pri_ex.ColorTable[0] == old_pri_c0);

    CHECK(!pSetPal(scr, hpal, 99) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pSetPal(ro, hpal, 1) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pSetPal(scr, hpal, 1));
    memset(&ex, 0, sizeof(ex));
    ex.cbSize = sizeof(ex);
    CHECK(pGetCsbiEx(scr, &ex));
    CHECK(ex.ColorTable[0] == 0x00302010u && ex.ColorTable[1] == 0x00CCBBAAu);
    CHECK(pDelObj(hpal));

    CHECK(CloseHandle(ro) && CloseHandle(scr2) && CloseHandle(scr));
    FreeConsole();

    /* 4. Locale, EventLog, CloseSystemHandle, PrivMoveFileIdentityW */
    CHECK(pValidateLoc(0x0409) && !pValidateLoc(0xFFFFFFFFu));
    DWORD ev_out = 0;
    CHECK(!pQNumEv(NULL, &ev_out) && !pQOldEv(NULL, &ev_out));
    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ev && pCloseSys(ev) && !pCloseSys(ev));

    {
        WCHAR dir[MAX_PATH], f1[MAX_PATH], f2[MAX_PATH], f3[MAX_PATH], fmiss[MAX_PATH];
        CHECK(GetTempPathW(MAX_PATH, dir) && GetTempFileNameW(dir, L"pm1", 0, f1));
        CHECK(GetTempFileNameW(dir, L"pm2", 0, f2));
        CHECK(GetTempFileNameW(dir, L"pm3", 0, f3));
        CHECK(GetTempFileNameW(dir, L"pm4", 0, fmiss) && DeleteFileW(fmiss));

        const char src_msg[] = "SRC_ID_PAYLOAD";
        const char dst2_msg[] = "DST_BYTES_PRESERVED_2";
        const char dst3_msg[] = "DST_BYTES_PRESERVED_3!";
        DWORD io = 0;
        FILETIME ft_old = { 0x69050000u, 0x01d5c036u }; /* 2020-01-01T00:00:00Z */
        FILETIME c1 = {0, 0}, c2 = {0, 0}, w2 = {0, 0}, c3 = {0, 0}, w3 = {0, 0};
        FILETIME ca = {0, 0}, wa = {0, 0};
        char rbuf[32];

        HANDLE hf = CreateFileW(f1, GENERIC_WRITE | FILE_WRITE_ATTRIBUTES, 0, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        CHECK(WriteFile(hf, src_msg, sizeof(src_msg) - 1, &io, NULL) && io == sizeof(src_msg) - 1);
        CHECK(SetFileTime(hf, NULL, NULL, &ft_old));
        CHECK(GetFileTime(hf, &c1, NULL, NULL));
        CHECK(c1.dwLowDateTime == ft_old.dwLowDateTime && c1.dwHighDateTime == ft_old.dwHighDateTime);
        CHECK(CloseHandle(hf));

        hf = CreateFileW(f2, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        CHECK(WriteFile(hf, dst2_msg, sizeof(dst2_msg) - 1, &io, NULL) && io == sizeof(dst2_msg) - 1);
        CHECK(GetFileTime(hf, &c2, NULL, &w2));
        CHECK(c2.dwLowDateTime != c1.dwLowDateTime || c2.dwHighDateTime != c1.dwHighDateTime);
        CHECK(CloseHandle(hf));

        hf = CreateFileW(f3, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        CHECK(WriteFile(hf, dst3_msg, sizeof(dst3_msg) - 1, &io, NULL) && io == sizeof(dst3_msg) - 1);
        CHECK(GetFileTime(hf, &c3, NULL, &w3));
        CHECK(c3.dwLowDateTime != c1.dwLowDateTime || c3.dwHighDateTime != c1.dwHighDateTime);
        CHECK(CloseHandle(hf));

        /* Negative cases must fail without mutating either file. */
        CHECK(!pPrivMove(NULL, f2, 2) && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!pPrivMove(f1, f2, 0x100) && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!pPrivMove(f1, f2, 0) && GetLastError() == ERROR_NOT_SUPPORTED);
        CHECK(!pPrivMove(f1, f2, 1) && GetLastError() == ERROR_NOT_SUPPORTED);
        CHECK(!pPrivMove(f1, f1, 3) && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!pPrivMove(dir, f2, 2) && GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(!pPrivMove(f1, fmiss, 2) && GetLastError() == ERROR_FILE_NOT_FOUND);
        CHECK(GetFileAttributesW(f1) != INVALID_FILE_ATTRIBUTES);

        hf = CreateFileW(f2, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                         NULL, OPEN_EXISTING, 0, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE && GetFileTime(hf, &ca, NULL, &wa));
        CHECK(ca.dwLowDateTime == c2.dwLowDateTime && ca.dwHighDateTime == c2.dwHighDateTime);
        CHECK(CloseHandle(hf));

        /* Flag 2 (PRIV_ALLOW_NON_TRACKABLE) with unaligned paths copies creation time only. */
        BYTE u1_raw[sizeof(f1) + 2], u2_raw[sizeof(f2) + 2];
        memset(u1_raw, 0xaa, sizeof(u1_raw));
        memset(u2_raw, 0xbb, sizeof(u2_raw));
        memcpy(u1_raw + 1, f1, (wcslen(f1) + 1) * sizeof(WCHAR));
        memcpy(u2_raw + 1, f2, (wcslen(f2) + 1) * sizeof(WCHAR));
        CHECK(pPrivMove((LPCWSTR)(u1_raw + 1), (LPCWSTR)(u2_raw + 1), 2));
        CHECK(GetFileAttributesW(f1) != INVALID_FILE_ATTRIBUTES);

        hf = CreateFileW(f2, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                         NULL, OPEN_EXISTING, 0, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE && GetFileTime(hf, &ca, NULL, &wa));
        CHECK(ca.dwLowDateTime == c1.dwLowDateTime && ca.dwHighDateTime == c1.dwHighDateTime);
        CHECK(wa.dwLowDateTime == w2.dwLowDateTime && wa.dwHighDateTime == w2.dwHighDateTime);
        CHECK(ReadFile(hf, rbuf, sizeof(rbuf), &io, NULL) && io == sizeof(dst2_msg) - 1);
        CHECK(memcmp(rbuf, dst2_msg, sizeof(dst2_msg) - 1) == 0);
        CHECK(CloseHandle(hf));

        /* Flag 3 (PRIV_ALLOW_NON_TRACKABLE | PRIV_DELETE_ON_SUCCESS): sharing lock blocks without mutation. */
        HANDLE lock_h = CreateFileW(f1, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(lock_h != INVALID_HANDLE_VALUE);
        CHECK(!pPrivMove(f1, f3, 3) && GetLastError() == ERROR_SHARING_VIOLATION);
        CHECK(GetFileAttributesW(f1) != INVALID_FILE_ATTRIBUTES);
        hf = CreateFileW(f3, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                         NULL, OPEN_EXISTING, 0, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE && GetFileTime(hf, &ca, NULL, NULL));
        CHECK(ca.dwLowDateTime == c3.dwLowDateTime && ca.dwHighDateTime == c3.dwHighDateTime);
        CHECK(CloseHandle(hf));
        CHECK(CloseHandle(lock_h));

        /* Flag 3 succeeds once unlocked: copies creation time, keeps f3 bytes, deletes f1. */
        CHECK(pPrivMove(f1, f3, 3));
        CHECK(GetFileAttributesW(f1) == INVALID_FILE_ATTRIBUTES);
        hf = CreateFileW(f3, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                         NULL, OPEN_EXISTING, 0, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE && GetFileTime(hf, &ca, NULL, &wa));
        CHECK(ca.dwLowDateTime == c1.dwLowDateTime && ca.dwHighDateTime == c1.dwHighDateTime);
        CHECK(wa.dwLowDateTime == w3.dwLowDateTime && wa.dwHighDateTime == w3.dwHighDateTime);
        CHECK(ReadFile(hf, rbuf, sizeof(rbuf), &io, NULL) && io == sizeof(dst3_msg) - 1);
        CHECK(memcmp(rbuf, dst3_msg, sizeof(dst3_msg) - 1) == 0);
        CHECK(CloseHandle(hf));

        CHECK(DeleteFileW(f2) && DeleteFileW(f3));
    }

    /* 5. BaseDllMapResourceIdW / BaseDllFreeResourceId */
    CHECK(pMapRes((LPCWSTR)(ULONG_PTR)77) == 77);
    pFreeRes(77);
    CHECK(pMapRes(L"#250") == 250);
    CHECK(pMapRes(L"#bad") == (ULONG_PTR)-1);
    ULONG_PTR mapped = pMapRes(L"res_Alpha");
    CHECK(mapped > 0xFFFF && mapped != (ULONG_PTR)-1 && wcscmp((LPCWSTR)mapped, L"RES_ALPHA") == 0);
    pFreeRes(mapped);

    /* 6. BEM references (unaligned out) */
    static const GUID bem_iid = { 0x11223344, 0x5566, 0x7788, { 1, 2, 3, 4, 5, 6, 7, 8 } };
    void *inst = (void *)(ULONG_PTR)0x43210;
    BYTE bem_raw[10];
    memset(bem_raw, 0xbb, sizeof(bem_raw));
    void **odd_ref = (void **)(bem_raw + 1);
    CHECK(pBemCreate(&bem_iid, inst, on_bem_free, odd_ref) == S_OK);
    void *r1 = NULL, *r2 = NULL;
    memcpy(&r1, odd_ref, sizeof(r1));
    CHECK(r1 && bem_raw[0] == 0xbb && bem_raw[9] == 0xbb);
    CHECK(pBemCopy(r1, &r2) == S_OK && r2 == r1);
    pBemFree(r2);
    CHECK(g_bem_freed == 0);
    pBemFree(r1);
    CHECK(g_bem_freed == 1 && g_bem_last_inst == inst);
    CHECK(pBemCopy(r1, &r2) == E_INVALIDARG && r2 == NULL);

    /* 7. NlsEventDataDescCreate (unaligned) */
    BYTE etw_raw[sizeof(event_data_desc_t) + 2];
    memset(etw_raw, 0xdd, sizeof(etw_raw));
    void *odd_desc = etw_raw + 1;
    DWORD sample = 0xABCD1234u;
    pEtwDesc(odd_desc, &sample, sizeof(sample));
    event_data_desc_t d;
    memcpy(&d, odd_desc, sizeof(d));
    CHECK(d.ptr == (ULONGLONG)(ULONG_PTR)&sample && d.size == 4 && d.reserved == 0);
    CHECK(etw_raw[0] == 0xdd && etw_raw[sizeof(etw_raw) - 1] == 0xdd);
    puts("PASS kernel");
    return 0;
}
