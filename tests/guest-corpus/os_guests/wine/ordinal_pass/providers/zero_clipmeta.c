// Dynamic Win64 guest verification for clipboard metadata providers:
// - win32u.dll!NtUserGetClipboardMetadata
// - user32.dll!GetClipboardMetadata (named + ordinal #2668)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef ERROR_CLIPBOARD_NOT_OPEN
#define ERROR_CLIPBOARD_NOT_OPEN 1418u
#endif

#define WM_RENDERFORMAT_MSG 0x0305u

typedef struct {
    UINT Version;
    BOOL IsDelayRendered;
    BOOL IsSynthetic;
} GuestClipbMeta;

typedef char clipmeta_size_check[sizeof(GuestClipbMeta) == 12 ? 1 : -1];

typedef BOOL   (WINAPI *GetClipMetaFn)(UINT, GuestClipbMeta *);
typedef BOOL   (WINAPI *OpenClipFn)(HWND);
typedef BOOL   (WINAPI *CloseClipFn)(void);
typedef BOOL   (WINAPI *EmptyClipFn)(void);
typedef UINT   (WINAPI *RegClipFmtAFn)(LPCSTR);
typedef HANDLE (WINAPI *SetClipDataFn)(UINT, HANDLE);
typedef HANDLE (WINAPI *GetClipDataFn)(UINT);
typedef ATOM   (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL   (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND   (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL   (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);

static DefWinProcWFn g_def_proc = NULL;
static SetClipDataFn g_set_clip_data = NULL;
static volatile int g_render_count = 0;

static HGLOBAL alloc_hglobal_bytes(const void *src, size_t len) {
    HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, len);
    if (!h) return NULL;
    void *p = GlobalLock(h);
    if (!p) {
        GlobalFree(h);
        return NULL;
    }
    memcpy(p, src, len);
    GlobalUnlock(h);
    return h;
}

static LRESULT CALLBACK clipmeta_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_RENDERFORMAT_MSG && g_set_clip_data) {
        static const char kRendered[] = "guest-delayed-payload";
        g_render_count++;
        HGLOBAL h = alloc_hglobal_bytes(kRendered, sizeof(kRendered));
        if (h) {
            g_set_clip_data((UINT)wp, h);
        }
        return 0;
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserGetClipboardMetadata, GetClipMetaFn);
    BIND(u32,  GetClipboardMetadata,       GetClipMetaFn);
    GetClipMetaFn GetClipboardMetadataOrd =
        (GetClipMetaFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2668));
    CHECK(GetClipboardMetadataOrd != NULL);
    CHECK(GetClipboardMetadataOrd == GetClipboardMetadata);

    BIND(u32, OpenClipboard,            OpenClipFn);
    BIND(u32, CloseClipboard,           CloseClipFn);
    BIND(u32, EmptyClipboard,           EmptyClipFn);
    BIND(u32, RegisterClipboardFormatA, RegClipFmtAFn);
    BIND(u32, SetClipboardData,         SetClipDataFn);
    BIND(u32, GetClipboardData,         GetClipDataFn);
    BIND(u32, RegisterClassExW,         RegClassExWFn);
    BIND(u32, UnregisterClassW,         UnregClassWFn);
    BIND(u32, CreateWindowExW,          CreateWinExWFn);
    BIND(u32, DestroyWindow,            DestroyWinFn);
    BIND(u32, DefWindowProcW,           DefWinProcWFn);

    g_def_proc = DefWindowProcW;
    g_set_clip_data = SetClipboardData;

    UINT direct_fmt  = RegisterClipboardFormatA("GuestZeroClipMetaDirect");
    UINT delayed_fmt = RegisterClipboardFormatA("GuestZeroClipMetaDelayed");
    CHECK(direct_fmt >= 0xC000u && delayed_fmt >= 0xC000u && direct_fmt != delayed_fmt);

    // -----------------------------------------------------------------------
    // 1. Negative validation (NULL, unmapped, readonly, bad version, format 0,
    //    clipboard closed) via both win32u and user32 entry points.
    // -----------------------------------------------------------------------
    GetClipMetaFn fns[2] = { NtUserGetClipboardMetadata, GetClipboardMetadata };
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(ro_page != NULL);

    for (int i = 0; i < 2; ++i) {
        GetClipMetaFn fn = fns[i];
        GuestClipbMeta m;

        SetLastError(0);
        CHECK(!fn(direct_fmt, NULL));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(!fn(direct_fmt, (GuestClipbMeta *)(uintptr_t)0x1000u));
        CHECK(GetLastError() == ERROR_NOACCESS);

        SetLastError(0);
        CHECK(!fn(direct_fmt, (GuestClipbMeta *)ro_page));
        CHECK(GetLastError() == ERROR_NOACCESS);

        const UINT bad_versions[3] = { 0u, 2u, 0xFFFFFFFFu };
        for (int v = 0; v < 3; ++v) {
            m.Version = bad_versions[v];
            m.IsDelayRendered = 0x33;
            m.IsSynthetic = 0x44;
            SetLastError(0);
            CHECK(!fn(direct_fmt, &m));
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK(m.Version == bad_versions[v] && m.IsDelayRendered == 0x33 && m.IsSynthetic == 0x44);
        }

        m.Version = 1u;
        m.IsDelayRendered = 0x11;
        m.IsSynthetic = 0x22;
        SetLastError(0);
        CHECK(!fn(0u, &m));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(m.IsDelayRendered == 0x11 && m.IsSynthetic == 0x22);

        SetLastError(0);
        CHECK(!fn(direct_fmt, &m));
        CHECK(GetLastError() == ERROR_CLIPBOARD_NOT_OPEN);
        CHECK(m.IsDelayRendered == 0x11 && m.IsSynthetic == 0x22);
    }

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // -----------------------------------------------------------------------
    // 2. Owner window for delayed rendering + direct/delayed/unaligned checks.
    // -----------------------------------------------------------------------
    const WCHAR cls_name[] = L"ZeroClipMetaOwnerCls";
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = clipmeta_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = cls_name;
    CHECK(RegisterClassExW(&wc) != 0);

    HWND hwnd = CreateWindowExW(
        0, cls_name, L"ZeroClipMeta", 0,
        0, 0, 100, 100, NULL, NULL, hinst, NULL);
    CHECK(hwnd != NULL);

    CHECK(OpenClipboard(hwnd));
    CHECK(EmptyClipboard());

    // Missing format on open clipboard -> ERROR_NOT_FOUND.
    {
        GuestClipbMeta m = { 1u, 0x77, 0x88 };
        SetLastError(0);
        CHECK(!NtUserGetClipboardMetadata(direct_fmt, &m));
        CHECK(GetLastError() == ERROR_NOT_FOUND);
        CHECK(m.IsDelayRendered == 0x77 && m.IsSynthetic == 0x88);

        SetLastError(0);
        CHECK(!GetClipboardMetadata(direct_fmt, &m));
        CHECK(GetLastError() == ERROR_NOT_FOUND);
        CHECK(m.IsDelayRendered == 0x77 && m.IsSynthetic == 0x88);
    }

    // Publish direct binary format and delayed format.
    static const BYTE kDirectPayload[8] = { 1, 2, 3, 4, 5, 6, 7, 8 };
    HGLOBAL h_direct = alloc_hglobal_bytes(kDirectPayload, sizeof(kDirectPayload));
    CHECK(h_direct != NULL);
    CHECK(SetClipboardData(direct_fmt, h_direct) == h_direct);
    CHECK(SetClipboardData(delayed_fmt, NULL) == NULL);

    // Unaligned output buffer (offset +1) with sentinel guard bytes.
    {
        BYTE raw[15];
        memset(raw, 0xA5, sizeof(raw));
        GuestClipbMeta init = { 1u, 9, 9 };
        memcpy(raw + 1, &init, sizeof(init));

        SetLastError(4242u);
        CHECK(NtUserGetClipboardMetadata(direct_fmt, (GuestClipbMeta *)(raw + 1)));
        CHECK(GetLastError() == 4242u);

        GuestClipbMeta got;
        memcpy(&got, raw + 1, sizeof(got));
        CHECK(got.Version == 1u && got.IsDelayRendered == FALSE && got.IsSynthetic == FALSE);
        CHECK(raw[0] == 0xA5 && raw[13] == 0xA5 && raw[14] == 0xA5);

        memcpy(raw + 1, &init, sizeof(init));
        CHECK(GetClipboardMetadataOrd(direct_fmt, (GuestClipbMeta *)(raw + 1)));
        memcpy(&got, raw + 1, sizeof(got));
        CHECK(got.Version == 1u && got.IsDelayRendered == FALSE && got.IsSynthetic == FALSE);
        CHECK(raw[0] == 0xA5 && raw[13] == 0xA5 && raw[14] == 0xA5);
    }

    // Delayed format must report IsDelayRendered == TRUE without triggering WM_RENDERFORMAT.
    {
        GuestClipbMeta m = { 1u, FALSE, TRUE };
        CHECK(NtUserGetClipboardMetadata(delayed_fmt, &m));
        CHECK(m.Version == 1u && m.IsDelayRendered == TRUE && m.IsSynthetic == FALSE);
        CHECK(g_render_count == 0);

        m.Version = 1u;
        m.IsDelayRendered = FALSE;
        m.IsSynthetic = TRUE;
        CHECK(GetClipboardMetadata(delayed_fmt, &m));
        CHECK(m.Version == 1u && m.IsDelayRendered == TRUE && m.IsSynthetic == FALSE);
        CHECK(g_render_count == 0);

        // Materialize delayed format via GetClipboardData, then re-query metadata.
        HANDLE h_rendered = GetClipboardData(delayed_fmt);
        CHECK(h_rendered != NULL);
        CHECK(g_render_count == 1);

        m.Version = 1u;
        m.IsDelayRendered = TRUE;
        m.IsSynthetic = TRUE;
        CHECK(NtUserGetClipboardMetadata(delayed_fmt, &m));
        CHECK(m.Version == 1u && m.IsDelayRendered == FALSE && m.IsSynthetic == FALSE);

        m.Version = 1u;
        m.IsDelayRendered = TRUE;
        m.IsSynthetic = TRUE;
        CHECK(GetClipboardMetadata(delayed_fmt, &m));
        CHECK(m.Version == 1u && m.IsDelayRendered == FALSE && m.IsSynthetic == FALSE);
    }

    // -----------------------------------------------------------------------
    // 3. Synthesized text formats (CF_UNICODETEXT <-> CF_TEXT / CF_OEMTEXT).
    // -----------------------------------------------------------------------
    {
        CHECK(EmptyClipboard());
        const WCHAR wtext[] = L"ClipMetaWide";
        HGLOBAL h_w = alloc_hglobal_bytes(wtext, sizeof(wtext));
        CHECK(h_w != NULL);
        CHECK(SetClipboardData(CF_UNICODETEXT, h_w) == h_w);

        GuestClipbMeta m = { 1u, TRUE, TRUE };
        CHECK(NtUserGetClipboardMetadata(CF_UNICODETEXT, &m));
        CHECK(m.IsDelayRendered == FALSE && m.IsSynthetic == FALSE);

        m.Version = 1u; m.IsDelayRendered = TRUE; m.IsSynthetic = FALSE;
        CHECK(GetClipboardMetadata(CF_TEXT, &m));
        CHECK(m.IsDelayRendered == FALSE && m.IsSynthetic == TRUE);

        m.Version = 1u; m.IsDelayRendered = TRUE; m.IsSynthetic = FALSE;
        CHECK(NtUserGetClipboardMetadata(CF_OEMTEXT, &m));
        CHECK(m.IsDelayRendered == FALSE && m.IsSynthetic == TRUE);
    }

    {
        // Republish a synthesized slot without reordering the clipboard.
        const char atext[] = "ClipMetaAnsi";
        HGLOBAL h_a = alloc_hglobal_bytes(atext, sizeof(atext));
        CHECK(h_a != NULL);
        CHECK(SetClipboardData(CF_TEXT, h_a) == h_a);

        GuestClipbMeta m = { 1u, TRUE, TRUE };
        CHECK(GetClipboardMetadata(CF_TEXT, &m));
        CHECK(m.IsDelayRendered == FALSE && m.IsSynthetic == FALSE);

        m.Version = 1u; m.IsDelayRendered = TRUE; m.IsSynthetic = FALSE;
        CHECK(NtUserGetClipboardMetadata(CF_UNICODETEXT, &m));
        CHECK(m.IsDelayRendered == FALSE && m.IsSynthetic == TRUE);

        m.Version = 1u; m.IsDelayRendered = TRUE; m.IsSynthetic = FALSE;
        CHECK(GetClipboardMetadata(CF_OEMTEXT, &m));
        CHECK(m.IsDelayRendered == FALSE && m.IsSynthetic == TRUE);
    }

    // Delayed CF_UNICODETEXT does not synthesize CF_TEXT until rendered.
    {
        CHECK(EmptyClipboard());
        CHECK(SetClipboardData(CF_UNICODETEXT, NULL) == NULL);

        GuestClipbMeta m = { 1u, FALSE, TRUE };
        CHECK(GetClipboardMetadata(CF_UNICODETEXT, &m));
        CHECK(m.IsDelayRendered == TRUE && m.IsSynthetic == FALSE);

        SetLastError(0);
        CHECK(!NtUserGetClipboardMetadata(CF_TEXT, &m));
        CHECK(GetLastError() == ERROR_NOT_FOUND);
    }

    CHECK(EmptyClipboard());
    CHECK(CloseClipboard());
    CHECK(DestroyWindow(hwnd));
    CHECK(UnregisterClassW(cls_name, hinst));
    puts("PASS zero_clipmeta");
    return 0;
}
