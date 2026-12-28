// Dynamic lookup through SHLWAPI, including private-only ordinal identities.
#undef _WIN32_WINNT
#include "check.h"
#define SLOT(n, type) ((type)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(n)))
#define NAMED(key, type) ((type)(void *)GetProcAddress(lib, key))

typedef HRESULT (WINAPI *mark_fn)(HINSTANCE, LANGID);
typedef HRESULT (WINAPI *clear_fn)(HINSTANCE);
typedef BOOL (WINAPI *present_fn)(HINSTANCE);
typedef BOOL (WINAPI *query_a)(LPCSTR);
typedef BOOL (WINAPI *query_w)(LPCWSTR);
typedef DWORD (WINAPI *event_w)(DWORD, LPCWSTR, DWORD, DWORD, DWORD);
typedef DWORD (WINAPI *event_a)(DWORD, LPCSTR, DWORD, DWORD, DWORD);
typedef DWORD (WINAPI *dword_fn)(DWORD);
typedef DWORD (WINAPI *mode_fn)(void);
typedef DWORD (WINAPI *help_w)(HWND, LPCWSTR, DWORD, void *, DWORD);
typedef DWORD (WINAPI *help_a)(HWND, LPCSTR, DWORD, void *, DWORD);
typedef BOOL (WINAPI *viewer_fn)(HWND, LPCWSTR, UINT, ULONG_PTR);
typedef UINT (WINAPI *pane_fn)(HWND);
typedef BOOL (WINAPI *flush_fn)(void);
typedef INT (WINAPI *doc_fn)(HDC, const DOCINFOW *);
typedef HDC (WINAPI *metafile_fn)(LPCWSTR);
typedef HMETAFILE (WINAPI *close_fn)(HDC);
typedef BOOL (WINAPI *destroy_fn)(HMETAFILE);
typedef void *(WINAPI *browse_fn)(void *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"shlwapi.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(lib && gdi);
    present_fn present = SLOT(429, present_fn);
    mark_fn mark = SLOT(430, mark_fn);
    clear_fn clear = SLOT(431, clear_fn);
    CHECK(present && mark && clear);
    CHECK(!GetProcAddress(lib, "#430") && !GetProcAddress(lib, "MLSetMLHInstance"));
    HINSTANCE a = (HINSTANCE)(uintptr_t)0x123400001234ULL;
    HINSTANCE b = (HINSTANCE)(uintptr_t)0x432100001234ULL;
    CHECK(mark(NULL, 0x409) == E_OUTOFMEMORY);
    CHECK(!present(a) && mark(a, 0x409) == S_OK && mark(a, 0x411) == S_OK);
    CHECK(present(a) && !present(b));
    CHECK(clear(b) == S_OK && clear(a) == S_OK && present(a));
    CHECK(clear(a) == S_OK && !present(a) && clear(a) == S_OK);

    query_a spec_a = NAMED("PathIsFileSpecA", query_a);
    query_w spec_w = NAMED("PathIsFileSpecW", query_w);
    query_w danger = NAMED("AssocIsDangerous", query_w);
    query_a history_a = NAMED("UrlIsNoHistoryA", query_a);
    query_w history_w = NAMED("UrlIsNoHistoryW", query_w);
    CHECK(spec_a && spec_w && danger && history_a && history_w);
    CHECK(spec_a("*.txt") && !spec_a("c:note.txt") && !spec_w(L"docs\\note.txt"));
    CHECK(spec_w(L"docs/note.txt") && !spec_w(NULL));
    CHECK(danger(L".ExE") && danger(L"exefile") && !danger(L".tiny_test_94de"));
    CHECK(!history_w(L"https://example.invalid/") && history_a("mailto:example@example.invalid"));

    mode_fn mode = SLOT(241, mode_fn);
    mode_fn flush = SLOT(242, mode_fn);
    event_w wide = SLOT(244, event_w);
    event_a ansi = SLOT(243, event_a);
    dword_fn where = SLOT(252, dword_fn);
    CHECK(mode && flush && wide && ansi && where);
    CHECK((mode() & ~3u) == 0 && where(0x1234abcd) == 0x1234abcd);
    CHECK(wide(7, L"frame", 23, 0, 419) == ERROR_SUCCESS);
    CHECK(ansi(7, "frame", 23, 0, 425) == ERROR_SUCCESS && !flush());

    help_w helpw = SLOT(416, help_w);
    help_a helpa = SLOT(417, help_a);
    viewer_fn viewer = SLOT(149, viewer_fn);
    pane_fn pane = SLOT(382, pane_fn);
    flush_fn drop_cache = SLOT(419, flush_fn);
    browse_fn browse = SLOT(333, browse_fn);
    CHECK(helpw && helpa && viewer && pane && drop_cache && browse);
    CHECK(viewer(NULL, NULL, HELP_QUIT, 0));
    CHECK(helpw(NULL, NULL, HELP_QUIT, NULL, 0));
    CHECK(!helpa(NULL, NULL, HELP_QUIT, NULL, 1));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(pane(NULL) == 149 && drop_cache() && !browse(NULL));

    metafile_fn metafile = SLOT(304, metafile_fn);
    close_fn finish = (close_fn)(void *)GetProcAddress(gdi, "CloseMetaFile");
    destroy_fn destroy = (destroy_fn)(void *)GetProcAddress(gdi, "DeleteMetaFile");
    doc_fn start = SLOT(144, doc_fn);
    CHECK(start && metafile && finish && destroy);
    DOCINFOW info = {0};
    info.cbSize = sizeof(info);
    info.lpszDocName = L"invalid-hdc";
    CHECK(start(NULL, &info) == -1);
    HDC dc = metafile(NULL);
    CHECK(dc);
    HMETAFILE file = finish(dc);
    CHECK(file && destroy(file));
    puts("PASS light_shell");
    return 0;
}
