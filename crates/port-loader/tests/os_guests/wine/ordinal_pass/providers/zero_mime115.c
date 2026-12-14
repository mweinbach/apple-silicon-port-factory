// Dynamic Win64 guest test for historical inetcomm.dll exports:
//   HrAthGetFileName                (ord #28, RVA 0x8cc60)
//   HrAthGetFileNameW               (ord #29, RVA 0x8cd90)
//   MimeEditCreateMimeDocument      (ord #42, RVA 0x623d0)
//   MimeEditDocumentFromStream      (ord #43, RVA 0x624f0)
//   MimeEditGetBackgroundImageUrl   (ord #44, RVA 0x62510)
//   MimeEditIsSafeToRun             (ord #45, RVA 0x62590)
//   MimeEditViewSource              (ord #46, RVA 0x625f0)
// Exercises real guest-local MIME parsing, COM streams, HTML/MHTML packaging,
// live guest COM vtables and OFNHookProc callbacks, reentrancy, modeless
// RichEdit view-source dialog, attachment safety policy + registry EditFlags,
// unaligned spans, and 0x4000-stride guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define Z_S_OK                     ((HRESULT)0x00000000L)
#define Z_S_FALSE                  ((HRESULT)0x00000001L)
#define Z_MIMEEDIT_S_OPENFILE      ((HRESULT)0x000C1750L)
#define Z_MIMEEDIT_E_USERCANCEL    ((HRESULT)0x800C1703L)
#define Z_E_FAIL                   ((HRESULT)0x80004005L)
#define Z_E_NOINTERFACE            ((HRESULT)0x80004002L)
#define Z_E_POINTER                ((HRESULT)0x80004003L)
#define Z_E_INVALIDARG             ((HRESULT)0x80070057L)

#define Z_MHTML_HTML               0x00000001u
#define Z_MHTML_PLAIN              0x00000002u
#define Z_MHTML_IMAGES             0x00000004u

#define Z_OFN_NOCHANGEDIR          0x00000008u
#define Z_OFN_ENABLEHOOK           0x00000020u
#define Z_OFN_SIZE_MODERN          152u
#define Z_OFN_OFF_FILE             0x30u
#define Z_OFN_OFF_MAXFILE          0x38u
#define Z_OFN_OFF_INITIALDIR       0x50u
#define Z_OFN_OFF_FLAGS            0x60u
#define Z_OFN_OFF_HOOK             0x78u

#define Z_WM_INITDIALOG            0x0110u
#define Z_WM_COMMAND               0x0111u
#define Z_WM_SIZE                  0x0005u
#define Z_WM_CLOSE                 0x0010u
#define Z_EM_GETSEL                0x00B0u
#define Z_IDOK                     1u
#define Z_IDCANCEL                 2u
#define Z_IDC_VIEW_SOURCE_EDIT     0x64
#define Z_IDM_VIEW_SOURCE_SELALL   0x69u

#define Z_FTA_ALWAYS_UNSAFE        0x00020000u
#define Z_PAGE_STRIDE              0x4000u

static const GUID Z_IID_IUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID Z_IID_IStream =
    { 0x0000000c, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID Z_IID_IPersistStreamInit =
    { 0x7fd52380, 0x4e07, 0x101b, { 0xae, 0x2d, 0x08, 0x00, 0x2b, 0x2e, 0xc7, 0x13 } };
static const GUID Z_CLSID_HTMLDocument =
    { 0x25336920, 0x03f9, 0x11cf, { 0x8f, 0xd0, 0x00, 0xaa, 0x00, 0x68, 0x6f, 0x13 } };
static const GUID Z_IID_IHTMLDocument2 =
    { 0x332c4425, 0x26cb, 0x11d0, { 0xb4, 0x83, 0x00, 0xc0, 0x4f, 0xd9, 0x01, 0x19 } };
static const GUID Z_IID_IHTMLElement =
    { 0x3050f1ff, 0x98b5, 0x11cf, { 0xbb, 0x82, 0x00, 0xaa, 0x00, 0xbd, 0xce, 0x0b } };
static const GUID Z_IID_IHTMLBodyElement =
    { 0x3050f1d8, 0x98b5, 0x11cf, { 0xbb, 0x82, 0x00, 0xaa, 0x00, 0xbd, 0xce, 0x0b } };
static const GUID Z_IID_IMimeMessage =
    { 0xfd853cd5, 0x7f86, 0x11d0, { 0x82, 0x52, 0x00, 0xc0, 0x4f, 0xd8, 0x5a, 0xb4 } };

typedef HRESULT (WINAPI *fn_HrAthGetFileName)(void *, BOOL);
typedef HRESULT (WINAPI *fn_HrAthGetFileNameW)(void *, BOOL);
typedef HRESULT (WINAPI *fn_HrGetLastOpenFileDirectoryW)(int, LPWSTR);
typedef HRESULT (WINAPI *fn_MimeOleCreateMessage)(void *, void **);
typedef HRESULT (WINAPI *fn_MimeEditCreateMimeDocument)(void *, void *, DWORD, void **);
typedef HRESULT (WINAPI *fn_MimeEditDocumentFromStream)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_MimeEditGetBackgroundImageUrl)(void *, WCHAR **);
typedef HRESULT (WINAPI *fn_MimeEditIsSafeToRun)(HWND, LPCSTR);
typedef HRESULT (WINAPI *fn_MimeEditViewSource)(HWND, void *);

typedef WCHAR *(WINAPI *fn_SysAllocString)(const WCHAR *);
typedef void   (WINAPI *fn_SysFreeString)(WCHAR *);
typedef HWND   (WINAPI *fn_FindWindowW)(LPCWSTR, LPCWSTR);
typedef HWND   (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int    (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL   (WINAPI *fn_IsWindow)(HWND);
typedef LONG   (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, DWORD, void *, PHKEY, LPDWORD);
typedef LONG   (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG   (WINAPI *fn_RegCloseKey)(HKEY);
typedef LONG   (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);

static fn_SysAllocString g_SysAllocString = NULL;
static fn_SysFreeString g_SysFreeString = NULL;
static fn_SendMessageW g_SendMessageW = NULL;
static fn_MimeEditIsSafeToRun g_MimeEditIsSafeToRun = NULL;
static fn_HrGetLastOpenFileDirectoryW g_HrGetLastOpenFileDirectoryW = NULL;

static void wr32(BYTE *p, DWORD v) { memcpy(p, &v, sizeof(v)); }
static DWORD rd32(const BYTE *p) { DWORD v = 0; memcpy(&v, p, sizeof(v)); return v; }
static void wrptr(BYTE *p, void *v) { memcpy(p, &v, sizeof(v)); }
static void *rdptr(const BYTE *p) { void *v = NULL; memcpy(&v, p, sizeof(v)); return v; }

// Minimal COM vtable helpers for calling native COM objects from guest code
typedef struct ComUnkVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
} ComUnkVtbl;

typedef struct ComStreamVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Read)(void *, void *, ULONG, ULONG *);
    HRESULT (WINAPI *Write)(void *, const void *, ULONG, ULONG *);
    HRESULT (WINAPI *Seek)(void *, LARGE_INTEGER, DWORD, ULARGE_INTEGER *);
} ComStreamVtbl;

typedef struct ComPersistVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetClassID)(void *, GUID *);
    HRESULT (WINAPI *IsDirty)(void *);
    HRESULT (WINAPI *Load)(void *, void *);
    HRESULT (WINAPI *Save)(void *, void *, BOOL);
    HRESULT (WINAPI *GetSizeMax)(void *, ULARGE_INTEGER *);
    HRESULT (WINAPI *InitNew)(void *);
} ComPersistVtbl;

typedef struct ComIface {
    void **lpVtbl;
} ComIface;

// ---------------------------------------------------------------------------
// Guest-implemented IStream (tracks Read/Write/Seek & exercises reentrancy)
// ---------------------------------------------------------------------------

typedef struct GuestMemStream {
    const ComStreamVtbl *lpVtbl;
    LONG refs;
    int read_calls;
    int write_calls;
    int seek_calls;
    int reenter_safe_check;
    HRESULT reenter_hr;
    void *protect_ro_page;
    BYTE *buf;
    ULONG len;
    ULONG cap;
    ULONG pos;
} GuestMemStream;

static HRESULT WINAPI gms_qi(void *self, const GUID *riid, void **ppv) {
    GuestMemStream *s = (GuestMemStream *)self;
    if (!ppv) return Z_E_POINTER;
    *ppv = NULL;
    if (riid && (memcmp(riid, &Z_IID_IUnknown, sizeof(GUID)) == 0 ||
                 memcmp(riid, &Z_IID_IStream, sizeof(GUID)) == 0)) {
        s->refs++;
        *ppv = self;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}

static ULONG WINAPI gms_addref(void *self) {
    GuestMemStream *s = (GuestMemStream *)self;
    return (ULONG)(++s->refs);
}

static ULONG WINAPI gms_release(void *self) {
    GuestMemStream *s = (GuestMemStream *)self;
    return (ULONG)(--s->refs);
}

static HRESULT WINAPI gms_read(void *self, void *pv, ULONG cb, ULONG *pcbRead) {
    GuestMemStream *s = (GuestMemStream *)self;
    s->read_calls++;
    if (s->reenter_safe_check && s->read_calls == 1 && g_MimeEditIsSafeToRun) {
        s->reenter_hr = g_MimeEditIsSafeToRun(NULL, "reenter.txt");
    }
    if (s->protect_ro_page && s->read_calls == 1) {
        DWORD old_p = 0;
        VirtualProtect(s->protect_ro_page, Z_PAGE_STRIDE, PAGE_READONLY, &old_p);
    }
    ULONG avail = (s->pos < s->len) ? (s->len - s->pos) : 0u;
    ULONG n = (cb < avail) ? cb : avail;
    if (n > 0 && pv) {
        memcpy(pv, s->buf + s->pos, n);
        s->pos += n;
    }
    if (pcbRead) *pcbRead = n;
    return (n < cb) ? Z_S_FALSE : Z_S_OK;
}

static HRESULT WINAPI gms_write(void *self, const void *pv, ULONG cb, ULONG *pcbWritten) {
    GuestMemStream *s = (GuestMemStream *)self;
    s->write_calls++;
    ULONG avail = (s->pos < s->cap) ? (s->cap - s->pos) : 0u;
    ULONG n = (cb < avail) ? cb : avail;
    if (n > 0 && pv) {
        memcpy(s->buf + s->pos, pv, n);
        s->pos += n;
        if (s->pos > s->len) s->len = s->pos;
    }
    if (pcbWritten) *pcbWritten = n;
    return Z_S_OK;
}

static HRESULT WINAPI gms_seek(void *self, LARGE_INTEGER move, DWORD origin, ULARGE_INTEGER *newPos) {
    GuestMemStream *s = (GuestMemStream *)self;
    s->seek_calls++;
    int64_t base = 0;
    if (origin == 1) base = (int64_t)s->pos;
    else if (origin == 2) base = (int64_t)s->len;
    int64_t target = base + move.QuadPart;
    if (target < 0) target = 0;
    s->pos = (ULONG)target;
    if (newPos) newPos->QuadPart = (ULONGLONG)s->pos;
    return Z_S_OK;
}

static const ComStreamVtbl g_gms_vtbl = {
    gms_qi, gms_addref, gms_release, gms_read, gms_write, gms_seek
};

// ---------------------------------------------------------------------------
// Custom guest COM IHTMLDocument2 + IHTMLBodyElement (tests live guest COM)
// ---------------------------------------------------------------------------

typedef struct GuestBodyElem {
    void **lpVtbl;
    LONG refs;
    const WCHAR *bg_url;
} GuestBodyElem;

typedef struct GuestHtmlDoc {
    void **lpVtbl;
    LONG refs;
    GuestBodyElem *body;
    const WCHAR *doc_url;
} GuestHtmlDoc;

static HRESULT WINAPI gbody_qi(void *self, const GUID *riid, void **ppv) {
    GuestBodyElem *b = (GuestBodyElem *)self;
    if (!ppv) return Z_E_POINTER;
    *ppv = NULL;
    if (riid && (memcmp(riid, &Z_IID_IUnknown, sizeof(GUID)) == 0 ||
                 memcmp(riid, &Z_IID_IHTMLElement, sizeof(GUID)) == 0 ||
                 memcmp(riid, &Z_IID_IHTMLBodyElement, sizeof(GUID)) == 0)) {
        b->refs++;
        *ppv = self;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}
static ULONG WINAPI gbody_addref(void *self) { return (ULONG)(++((GuestBodyElem *)self)->refs); }
static ULONG WINAPI gbody_release(void *self) { return (ULONG)(--((GuestBodyElem *)self)->refs); }
static HRESULT WINAPI gbody_noop(void *self) { (void)self; return Z_E_FAIL; }
static HRESULT WINAPI gbody_get_bg(void *self, WCHAR **out) {
    GuestBodyElem *b = (GuestBodyElem *)self;
    if (!out) return Z_E_POINTER;
    *out = b->bg_url ? g_SysAllocString(b->bg_url) : NULL;
    return Z_S_OK;
}

static void *g_gbody_vtbl[16];

static HRESULT WINAPI gdoc_qi(void *self, const GUID *riid, void **ppv) {
    GuestHtmlDoc *d = (GuestHtmlDoc *)self;
    if (!ppv) return Z_E_POINTER;
    *ppv = NULL;
    if (riid && (memcmp(riid, &Z_IID_IUnknown, sizeof(GUID)) == 0 ||
                 memcmp(riid, &Z_IID_IHTMLDocument2, sizeof(GUID)) == 0)) {
        d->refs++;
        *ppv = self;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}
static ULONG WINAPI gdoc_addref(void *self) { return (ULONG)(++((GuestHtmlDoc *)self)->refs); }
static ULONG WINAPI gdoc_release(void *self) { return (ULONG)(--((GuestHtmlDoc *)self)->refs); }
static HRESULT WINAPI gdoc_noop(void *self) { (void)self; return Z_E_FAIL; }
static HRESULT WINAPI gdoc_get_body(void *self, void **out) {
    GuestHtmlDoc *d = (GuestHtmlDoc *)self;
    if (!out) return Z_E_POINTER;
    d->body->refs++;
    *out = d->body;
    return Z_S_OK;
}
static HRESULT WINAPI gdoc_get_url(void *self, WCHAR **out) {
    GuestHtmlDoc *d = (GuestHtmlDoc *)self;
    if (!out) return Z_E_POINTER;
    *out = d->doc_url ? g_SysAllocString(d->doc_url) : NULL;
    return Z_S_OK;
}

static void *g_gdoc_vtbl[64];

// ---------------------------------------------------------------------------
// Guest OFNHookProc callbacks for HrAthGetFileName / HrAthGetFileNameW
// ---------------------------------------------------------------------------

static volatile int g_hook_w_hits = 0;
static volatile int g_hook_w_saw_nochangedir = 0;
static volatile int g_hook_w_reenter_ok = 0;
static volatile int g_hook_a_hits = 0;
static volatile int g_hook_a_saw_initdir = 0;

static UINT_PTR WINAPI guest_ofn_hook_w(HWND hdlg, UINT msg, WPARAM wp, LPARAM lp) {
    (void)wp;
    if (msg == Z_WM_INITDIALOG && lp != 0) {
        const BYTE *ofn = (const BYTE *)(uintptr_t)lp;
        g_hook_w_hits++;
        if ((rd32(ofn + Z_OFN_OFF_FLAGS) & Z_OFN_NOCHANGEDIR) != 0u) {
            g_hook_w_saw_nochangedir = 1;
        }
        if (g_HrGetLastOpenFileDirectoryW) {
            WCHAR cur_dir[260];
            if (g_HrGetLastOpenFileDirectoryW(260, cur_dir) == Z_S_OK) {
                g_hook_w_reenter_ok = 1;
            }
        }
        g_SendMessageW(hdlg, Z_WM_COMMAND, Z_IDOK, 0);
        return 1;
    }
    return 0;
}

static UINT_PTR WINAPI guest_ofn_hook_a_cancel(HWND hdlg, UINT msg, WPARAM wp, LPARAM lp) {
    (void)wp;
    if (msg == Z_WM_INITDIALOG && lp != 0) {
        const BYTE *ofn = (const BYTE *)(uintptr_t)lp;
        g_hook_a_hits++;
        if (rdptr(ofn + Z_OFN_OFF_INITIALDIR) != NULL) {
            g_hook_a_saw_initdir = 1;
        }
        g_SendMessageW(hdlg, Z_WM_COMMAND, Z_IDCANCEL, 0);
        return 1;
    }
    return 0;
}

static int read_stream_bytes(void *stm, BYTE *out, ULONG cap, ULONG *out_len) {
    ComIface *ci = (ComIface *)stm;
    HRESULT (WINAPI *pRead)(void *, void *, ULONG, ULONG *) =
        (HRESULT (WINAPI *)(void *, void *, ULONG, ULONG *))ci->lpVtbl[3];
    HRESULT (WINAPI *pSeek)(void *, LARGE_INTEGER, DWORD, ULARGE_INTEGER *) =
        (HRESULT (WINAPI *)(void *, LARGE_INTEGER, DWORD, ULARGE_INTEGER *))ci->lpVtbl[5];
    LARGE_INTEGER z;
    z.QuadPart = 0;
    pSeek(stm, z, 0, NULL);
    ULONG total = 0;
    for (;;) {
        ULONG got = 0;
        ULONG space = (total < cap) ? (cap - total) : 0u;
        if (space == 0u) break;
        HRESULT hr = pRead(stm, out + total, space, &got);
        if (hr < 0) return 0;
        total += got;
        if (got == 0u || hr == Z_S_FALSE) break;
    }
    *out_len = total;
    return 1;
}

int main(void) {
    HMODULE h_inet = LoadLibraryA("inetcomm.dll");
    HMODULE h_oleaut = LoadLibraryA("oleaut32.dll");
    HMODULE h_user = LoadLibraryA("user32.dll");
    HMODULE h_adv = LoadLibraryA("advapi32.dll");
    CHECK(h_inet && h_oleaut && h_user && h_adv);

    GET(h_inet, fn_HrAthGetFileName, HrAthGetFileName);
    GET(h_inet, fn_HrAthGetFileNameW, HrAthGetFileNameW);
    GET(h_inet, fn_HrGetLastOpenFileDirectoryW, HrGetLastOpenFileDirectoryW);
    GET(h_inet, fn_MimeOleCreateMessage, MimeOleCreateMessage);
    GET(h_inet, fn_MimeEditCreateMimeDocument, MimeEditCreateMimeDocument);
    GET(h_inet, fn_MimeEditDocumentFromStream, MimeEditDocumentFromStream);
    GET(h_inet, fn_MimeEditGetBackgroundImageUrl, MimeEditGetBackgroundImageUrl);
    GET(h_inet, fn_MimeEditIsSafeToRun, MimeEditIsSafeToRun);
    GET(h_inet, fn_MimeEditViewSource, MimeEditViewSource);

    GET(h_oleaut, fn_SysAllocString, SysAllocString);
    GET(h_oleaut, fn_SysFreeString, SysFreeString);
    GET(h_user, fn_FindWindowW, FindWindowW);
    GET(h_user, fn_GetDlgItem, GetDlgItem);
    GET(h_user, fn_GetWindowTextW, GetWindowTextW);
    GET(h_user, fn_SendMessageW, SendMessageW);
    GET(h_user, fn_IsWindow, IsWindow);
    GET(h_adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(h_adv, fn_RegSetValueExW, RegSetValueExW);
    GET(h_adv, fn_RegCloseKey, RegCloseKey);
    GET(h_adv, fn_RegDeleteKeyW, RegDeleteKeyW);

    g_SysAllocString = pSysAllocString;
    g_SysFreeString = pSysFreeString;
    g_SendMessageW = pSendMessageW;
    g_MimeEditIsSafeToRun = pMimeEditIsSafeToRun;
    g_HrGetLastOpenFileDirectoryW = pHrGetLastOpenFileDirectoryW;

    // 0x4000-stride guard pages
    BYTE *noaccess = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *readonly = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    BYTE *straddle = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noaccess && readonly && straddle);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(straddle + Z_PAGE_STRIDE, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // =========================================================================
    // 1. MimeEditIsSafeToRun (safe, dangerous, normalization, registry EditFlags)
    // =========================================================================
    CHECK(pMimeEditIsSafeToRun(NULL, NULL) == Z_E_INVALIDARG);
    CHECK(pMimeEditIsSafeToRun(NULL, (LPCSTR)noaccess) == Z_E_INVALIDARG);
    CHECK(pMimeEditIsSafeToRun(NULL, "") == Z_E_FAIL);
    CHECK(pMimeEditIsSafeToRun(NULL, "bad*name.txt") == Z_E_FAIL);
    CHECK(pMimeEditIsSafeToRun(NULL, "readme.txt") == Z_MIMEEDIT_S_OPENFILE);
    CHECK(pMimeEditIsSafeToRun(NULL, "C:\\mail\\photo.png") == Z_MIMEEDIT_S_OPENFILE);
    CHECK(pMimeEditIsSafeToRun(NULL, "payload.exe") == Z_MIMEEDIT_E_USERCANCEL);
    CHECK(pMimeEditIsSafeToRun(NULL, "spoofed.exe. ") == Z_MIMEEDIT_E_USERCANCEL);
    CHECK(pMimeEditIsSafeToRun(NULL, "script.vbs") == Z_MIMEEDIT_E_USERCANCEL);
    CHECK(pMimeEditIsSafeToRun(NULL, "manual.chm") == Z_MIMEEDIT_E_USERCANCEL);

    // Unaligned ANSI string
    char unaligned_name[32];
    memset(unaligned_name, 0, sizeof(unaligned_name));
    memcpy(unaligned_name + 1, "notes.csv", 10);
    CHECK(pMimeEditIsSafeToRun(NULL, unaligned_name + 1) == Z_MIMEEDIT_S_OPENFILE);

    // Live guest registry EditFlags = FTA_ALWAYS_UNSAFE on custom extension
    CHECK(pMimeEditIsSafeToRun(NULL, "sample.z115x") == Z_MIMEEDIT_S_OPENFILE);
    HKEY h_ext = NULL;
    DWORD disp = 0;
    if (pRegCreateKeyExW(HKEY_CURRENT_USER, L"Software\\Classes\\.z115x", 0, NULL, 0,
                         KEY_ALL_ACCESS, NULL, &h_ext, &disp) == ERROR_SUCCESS) {
        DWORD flags = Z_FTA_ALWAYS_UNSAFE;
        CHECK(pRegSetValueExW(h_ext, L"EditFlags", 0, REG_DWORD, (const BYTE *)&flags, sizeof(flags)) == ERROR_SUCCESS);
        pRegCloseKey(h_ext);
        CHECK(pMimeEditIsSafeToRun(NULL, "sample.z115x") == Z_MIMEEDIT_E_USERCANCEL);
        pRegDeleteKeyW(HKEY_CURRENT_USER, L"Software\\Classes\\.z115x");
        CHECK(pMimeEditIsSafeToRun(NULL, "sample.z115x") == Z_MIMEEDIT_S_OPENFILE);
    }

    // =========================================================================
    // 2. MimeEditDocumentFromStream + MimeEditGetBackgroundImageUrl
    // =========================================================================
    // Prepare a temp guest VFS PNG file so MimeEditCreateMimeDocument can package file:// too
    WCHAR tmp_dir[260];
    DWORD tlen = GetTempPathW(260, tmp_dir);
    CHECK(tlen > 0 && tlen < 200);
    WCHAR work_dir[260];
    WCHAR png_path[260];
    WCHAR note_path[260];
    swprintf(work_dir, 260, L"%ls%ls", tmp_dir,
             (tmp_dir[tlen - 1] == L'\\') ? L"zero_mime115_dir" : L"\\zero_mime115_dir");
    CreateDirectoryW(work_dir, NULL);
    swprintf(png_path, 260, L"%ls\\pic.png", work_dir);
    swprintf(note_path, 260, L"%ls\\attach.txt", work_dir);

    static const BYTE kPngBytes[8] = { 0x89, 'P', 'N', 'G', 0x0D, 0x0A, 0x1A, 0x0A };
    HANDLE hf = CreateFileW(png_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD wr = 0;
    CHECK(WriteFile(hf, kPngBytes, sizeof(kPngBytes), &wr, NULL) && wr == sizeof(kPngBytes));
    CloseHandle(hf);

    hf = CreateFileW(note_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(hf, "mime115-note", 12, &wr, NULL) && wr == 12);
    CloseHandle(hf);

    // Build file:/// URL for pic.png
    char png_url[320];
    int n_u = WideCharToMultiByte(CP_UTF8, 0, png_path, -1, png_url, (int)sizeof(png_url), NULL, NULL);
    CHECK(n_u > 3);
    for (int i = 0; png_url[i]; ++i) {
        if (png_url[i] == '\\') png_url[i] = '/';
    }

    char html_doc[1024];
    snprintf(
        html_doc,
        sizeof(html_doc),
        "<html><head><title>Mime115 Guest</title><base href=\"https://example.invalid/mail/\"></head>"
        "<body background=\"bg/hero.png\"><p>Hello <b>Guest</b></p>"
        "<img src=\"cid:logo@local\"><img src=\"file:///%s\"></body></html>",
        png_url
    );

    GuestMemStream stm_in;
    memset(&stm_in, 0, sizeof(stm_in));
    stm_in.lpVtbl = &g_gms_vtbl;
    stm_in.refs = 1;
    stm_in.buf = (BYTE *)html_doc;
    stm_in.len = (ULONG)strlen(html_doc);
    stm_in.cap = stm_in.len;
    stm_in.pos = 7; // intentionally non-zero to verify rewind!
    stm_in.reenter_safe_check = 1;

    void *p_doc = NULL;
    CHECK(pMimeEditDocumentFromStream(NULL, &Z_IID_IHTMLDocument2, &p_doc) == Z_E_FAIL);
    CHECK(pMimeEditDocumentFromStream(&stm_in, &Z_IID_IHTMLDocument2, NULL) == Z_E_FAIL);
    CHECK(pMimeEditDocumentFromStream(&stm_in, &Z_IID_IHTMLDocument2, (void **)readonly) == Z_E_INVALIDARG);
    CHECK(pMimeEditDocumentFromStream(&stm_in, &Z_IID_IHTMLDocument2, (void **)(straddle + Z_PAGE_STRIDE - 4u)) == Z_E_INVALIDARG);
    CHECK(pMimeEditDocumentFromStream(&stm_in, (const GUID *)noaccess, &p_doc) == Z_E_INVALIDARG);
    CHECK(pMimeEditDocumentFromStream(&stm_in, &Z_IID_IStream, &p_doc) == Z_E_NOINTERFACE);
    CHECK(p_doc == NULL);

    // Forged non-executable COM vtable must be rejected safely
    void *forged_vtbl[8] = { readonly, readonly, readonly, readonly, readonly, readonly, readonly, readonly };
    ComIface forged_obj = { forged_vtbl };
    CHECK(pMimeEditDocumentFromStream(&forged_obj, &Z_IID_IHTMLDocument2, &p_doc) == Z_E_INVALIDARG);

    // Output revalidation after guest IStream::Read callback flips ppv page to PAGE_READONLY
    BYTE *reval_page = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(reval_page != NULL);
    GuestMemStream stm_reval;
    memset(&stm_reval, 0, sizeof(stm_reval));
    stm_reval.lpVtbl = &g_gms_vtbl;
    stm_reval.refs = 1;
    stm_reval.protect_ro_page = reval_page;
    stm_reval.buf = (BYTE *)html_doc;
    stm_reval.len = (ULONG)strlen(html_doc);
    stm_reval.cap = stm_reval.len;
    CHECK(pMimeEditDocumentFromStream(&stm_reval, &Z_IID_IHTMLDocument2, (void **)reval_page) == Z_E_INVALIDARG);
    CHECK(stm_reval.read_calls >= 1);
    CHECK(VirtualProtect(reval_page, Z_PAGE_STRIDE, PAGE_READWRITE, &old_prot));
    CHECK(VirtualFree(reval_page, 0, MEM_RELEASE));

    // Unaligned output pointer for MimeEditDocumentFromStream
    BYTE out_doc_raw[16];
    memset(out_doc_raw, 0, sizeof(out_doc_raw));
    CHECK(pMimeEditDocumentFromStream(&stm_in, &Z_IID_IHTMLDocument2, (void **)(out_doc_raw + 1)) == Z_S_OK);
    p_doc = rdptr(out_doc_raw + 1);
    CHECK(p_doc != NULL);
    CHECK(stm_in.seek_calls >= 1 && stm_in.read_calls >= 1);
    CHECK(stm_in.reenter_hr == Z_MIMEEDIT_S_OPENFILE);

    // Verify IPersistStreamInit on returned document (GetClassID + Save roundtrip)
    ComIface *doc_ci = (ComIface *)p_doc;
    HRESULT (WINAPI *pDocQI)(void *, const GUID *, void **) =
        (HRESULT (WINAPI *)(void *, const GUID *, void **))doc_ci->lpVtbl[0];
    ULONG (WINAPI *pDocRelease)(void *) = (ULONG (WINAPI *)(void *))doc_ci->lpVtbl[2];
    void *p_ps = NULL;
    CHECK(pDocQI(p_doc, &Z_IID_IPersistStreamInit, &p_ps) == Z_S_OK && p_ps != NULL);

    // Forged copies of native p_doc (guest stack + VirtualAlloc) & stolen native method vtable
    void *forged_doc_stack[2] = { doc_ci->lpVtbl, ((ComIface *)p_ps)->lpVtbl };
    void **forged_doc_vm = (void **)VirtualAlloc(NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(forged_doc_vm != NULL);
    forged_doc_vm[0] = doc_ci->lpVtbl;
    forged_doc_vm[1] = ((ComIface *)p_ps)->lpVtbl;
    void *stolen_vtbl[8] = {
        doc_ci->lpVtbl[0], doc_ci->lpVtbl[1], doc_ci->lpVtbl[2], doc_ci->lpVtbl[0],
        doc_ci->lpVtbl[0], doc_ci->lpVtbl[0], doc_ci->lpVtbl[0], doc_ci->lpVtbl[0]
    };
    ComIface stolen_obj = { stolen_vtbl };
    void *forged_qi_out = NULL;
    WCHAR *forged_bg_out = NULL;
    CHECK(pDocQI(forged_doc_stack, &Z_IID_IHTMLDocument2, &forged_qi_out) == Z_E_INVALIDARG);
    CHECK(pDocQI(forged_doc_vm, &Z_IID_IHTMLDocument2, &forged_qi_out) == Z_E_INVALIDARG);
    CHECK(pMimeEditGetBackgroundImageUrl(forged_doc_stack, &forged_bg_out) == Z_E_INVALIDARG);
    CHECK(pMimeEditGetBackgroundImageUrl(forged_doc_vm, &forged_bg_out) == Z_E_INVALIDARG);
    CHECK(pMimeEditGetBackgroundImageUrl(&stolen_obj, &forged_bg_out) == Z_E_INVALIDARG);
    // Output pointer aliasing live COM header must be rejected without mutating vtable
    void **saved_doc_vtbl = doc_ci->lpVtbl;
    CHECK(pMimeEditGetBackgroundImageUrl(p_doc, (WCHAR **)p_doc) == Z_E_INVALIDARG);
    CHECK(doc_ci->lpVtbl == saved_doc_vtbl);
    CHECK(VirtualFree(forged_doc_vm, 0, MEM_RELEASE));
    ComPersistVtbl *ps_vt = (ComPersistVtbl *)((ComIface *)p_ps)->lpVtbl;
    GUID got_clsid;
    memset(&got_clsid, 0, sizeof(got_clsid));
    CHECK(ps_vt->GetClassID(p_ps, &got_clsid) == Z_S_OK);
    CHECK(memcmp(&got_clsid, &Z_CLSID_HTMLDocument, sizeof(GUID)) == 0);

    BYTE saved_buf[2048];
    memset(saved_buf, 0, sizeof(saved_buf));
    GuestMemStream stm_save;
    memset(&stm_save, 0, sizeof(stm_save));
    stm_save.lpVtbl = &g_gms_vtbl;
    stm_save.refs = 1;
    stm_save.buf = saved_buf;
    stm_save.cap = sizeof(saved_buf) - 1;
    CHECK(ps_vt->Save(p_ps, &stm_save, FALSE) == Z_S_OK);
    CHECK(stm_save.len == stm_in.len && strstr((const char *)saved_buf, "Mime115 Guest") != NULL);
    ps_vt->Release(p_ps);

    // MimeEditGetBackgroundImageUrl on parsed doc (combines <base href> + <body background>)
    BYTE bstr_slot[16];
    memset(bstr_slot, 0, sizeof(bstr_slot));
    CHECK(pMimeEditGetBackgroundImageUrl(NULL, (WCHAR **)(bstr_slot + 1)) == Z_E_INVALIDARG);
    CHECK(pMimeEditGetBackgroundImageUrl(p_doc, NULL) == Z_E_INVALIDARG);
    CHECK(pMimeEditGetBackgroundImageUrl(p_doc, (WCHAR **)readonly) == Z_E_INVALIDARG);
    CHECK(pMimeEditGetBackgroundImageUrl(&forged_obj, (WCHAR **)(bstr_slot + 1)) == Z_E_INVALIDARG);
    CHECK(pMimeEditGetBackgroundImageUrl(p_doc, (WCHAR **)(bstr_slot + 1)) == Z_S_OK);
    WCHAR *bg_url = (WCHAR *)rdptr(bstr_slot + 1);
    CHECK(bg_url != NULL && wcscmp(bg_url, L"https://example.invalid/mail/bg/hero.png") == 0);
    pSysFreeString(bg_url);

    // Custom guest COM IHTMLDocument2 + IHTMLBodyElement
    for (int i = 0; i < 16; ++i) g_gbody_vtbl[i] = (void *)gbody_noop;
    g_gbody_vtbl[0] = (void *)gbody_qi;
    g_gbody_vtbl[1] = (void *)gbody_addref;
    g_gbody_vtbl[2] = (void *)gbody_release;
    g_gbody_vtbl[8] = (void *)gbody_get_bg;

    for (int i = 0; i < 64; ++i) g_gdoc_vtbl[i] = (void *)gdoc_noop;
    g_gdoc_vtbl[0] = (void *)gdoc_qi;
    g_gdoc_vtbl[1] = (void *)gdoc_addref;
    g_gdoc_vtbl[2] = (void *)gdoc_release;
    g_gdoc_vtbl[9] = (void *)gdoc_get_body;
    g_gdoc_vtbl[40] = (void *)gdoc_get_url;

    GuestBodyElem gbody = { g_gbody_vtbl, 1, L"images/paper.gif" };
    GuestHtmlDoc gdoc = { g_gdoc_vtbl, 1, &gbody, L"https://guest.invalid/dir/index.html" };
    WCHAR *guest_bg = NULL;
    CHECK(pMimeEditGetBackgroundImageUrl(&gdoc, &guest_bg) == Z_S_OK);
    CHECK(guest_bg != NULL && wcscmp(guest_bg, L"https://guest.invalid/dir/images/paper.gif") == 0);
    pSysFreeString(guest_bg);
    CHECK(gdoc.refs == 1 && gbody.refs == 1);

    // Non-HTML COM object returns E_NOINTERFACE
    WCHAR *no_iface_bg = NULL;
    CHECK(pMimeEditGetBackgroundImageUrl(&stm_in, &no_iface_bg) == Z_E_NOINTERFACE);

    // CSS inline style + no-background E_FAIL case
    static const char kCssHtml[] =
        "<html><body style=\"background-image: url('cid:css_bg@local')\">Hi</body></html>";
    GuestMemStream stm_css = { &g_gms_vtbl, 1, 0, 0, 0, 0, 0, NULL, (BYTE *)kCssHtml, (ULONG)strlen(kCssHtml), (ULONG)strlen(kCssHtml), 0 };
    void *p_css_doc = NULL;
    CHECK(pMimeEditDocumentFromStream(&stm_css, &Z_IID_IHTMLDocument2, &p_css_doc) == Z_S_OK);
    WCHAR *css_bg = NULL;
    CHECK(pMimeEditGetBackgroundImageUrl(p_css_doc, &css_bg) == Z_S_OK);
    CHECK(css_bg != NULL && wcscmp(css_bg, L"cid:css_bg@local") == 0);
    pSysFreeString(css_bg);
    ((ULONG (WINAPI *)(void *))((ComIface *)p_css_doc)->lpVtbl[2])(p_css_doc);

    static const char kNoBgHtml[] = "<html><body style=\"background-image: none\">None</body></html>";
    GuestMemStream stm_nobg = { &g_gms_vtbl, 1, 0, 0, 0, 0, 0, NULL, (BYTE *)kNoBgHtml, (ULONG)strlen(kNoBgHtml), (ULONG)strlen(kNoBgHtml), 0 };
    void *p_nobg_doc = NULL;
    CHECK(pMimeEditDocumentFromStream(&stm_nobg, &Z_IID_IHTMLDocument2, &p_nobg_doc) == Z_S_OK);
    WCHAR *empty_bg = (WCHAR *)(uintptr_t)0x1234;
    CHECK(pMimeEditGetBackgroundImageUrl(p_nobg_doc, &empty_bg) == Z_E_FAIL);
    CHECK(empty_bg == NULL);
    ((ULONG (WINAPI *)(void *))((ComIface *)p_nobg_doc)->lpVtbl[2])(p_nobg_doc);

    // =========================================================================
    // 3. MimeEditCreateMimeDocument (HTML + plain + cid from pMsgSrc + file://)
    // =========================================================================
    static const char kSrcMime[] =
        "MIME-Version: 1.0\r\n"
        "Content-Type: multipart/related; boundary=\"src_rel\"\r\n\r\n"
        "--src_rel\r\n"
        "Content-Type: text/html\r\n\r\n"
        "<p>source</p>\r\n"
        "--src_rel\r\n"
        "Content-Type: image/png\r\n"
        "Content-ID: <logo@local>\r\n"
        "Content-Transfer-Encoding: base64\r\n\r\n"
        "iVBORw0KGgo=\r\n"
        "--src_rel--\r\n";
    void *p_src_msg = NULL;
    CHECK(pMimeOleCreateMessage(NULL, &p_src_msg) == Z_S_OK && p_src_msg != NULL);
    GuestMemStream stm_src = { &g_gms_vtbl, 1, 0, 0, 0, 0, 0, NULL, (BYTE *)kSrcMime, (ULONG)strlen(kSrcMime), (ULONG)strlen(kSrcMime), 0 };
    HRESULT (WINAPI *pMsgLoad)(void *, void *) =
        (HRESULT (WINAPI *)(void *, void *))((ComIface *)p_src_msg)->lpVtbl[5];
    CHECK(pMsgLoad(p_src_msg, &stm_src) == Z_S_OK);

    void *p_out_msg = NULL;
    CHECK(pMimeEditCreateMimeDocument(NULL, NULL, Z_MHTML_HTML, &p_out_msg) == Z_E_INVALIDARG);
    CHECK(pMimeEditCreateMimeDocument(p_doc, NULL, Z_MHTML_HTML, NULL) == Z_E_INVALIDARG);
    CHECK(pMimeEditCreateMimeDocument(p_doc, NULL, Z_MHTML_HTML, (void **)readonly) == Z_E_INVALIDARG);
    CHECK(pMimeEditCreateMimeDocument(&forged_obj, NULL, Z_MHTML_HTML, &p_out_msg) == Z_E_INVALIDARG);
    CHECK(pMimeEditCreateMimeDocument(p_doc, &forged_obj, Z_MHTML_HTML, &p_out_msg) == Z_E_INVALIDARG);
    CHECK(pMimeEditCreateMimeDocument(p_doc, NULL, Z_MHTML_HTML, (void **)p_doc) == Z_E_INVALIDARG);
    CHECK(doc_ci->lpVtbl == saved_doc_vtbl);

    BYTE out_msg_raw[16];
    memset(out_msg_raw, 0, sizeof(out_msg_raw));
    CHECK(pMimeEditCreateMimeDocument(
              p_doc, p_src_msg, Z_MHTML_HTML | Z_MHTML_PLAIN | Z_MHTML_IMAGES,
              (void **)(out_msg_raw + 3)) == Z_S_OK);
    p_out_msg = rdptr(out_msg_raw + 3);
    CHECK(p_out_msg != NULL);

    // Inspect generated IMimeMessage via QI, CountBodies, GetTextBody, GetMessageSource
    ComIface *out_ci = (ComIface *)p_out_msg;
    void *p_mm = NULL;
    CHECK(((HRESULT (WINAPI *)(void *, const GUID *, void **))out_ci->lpVtbl[0])(
              p_out_msg, &Z_IID_IMimeMessage, &p_mm) == Z_S_OK && p_mm != NULL);
    ((ULONG (WINAPI *)(void *))((ComIface *)p_mm)->lpVtbl[2])(p_mm);

    ULONG body_count = 0;
    CHECK(((HRESULT (WINAPI *)(void *, HANDLE, BYTE, ULONG *))out_ci->lpVtbl[22])(
              p_out_msg, (HANDLE)(intptr_t)-1, 1u, &body_count) == Z_S_OK);
    CHECK(body_count >= 6u);

    void *p_html_stm = NULL;
    HANDLE h_html = NULL;
    CHECK(((HRESULT (WINAPI *)(void *, DWORD, DWORD, void **, HANDLE *))out_ci->lpVtbl[43])(
              p_out_msg, 2u, 6u, &p_html_stm, &h_html) == Z_S_OK && p_html_stm != NULL);
    BYTE body_bytes[2048];
    ULONG body_len = 0;
    CHECK(read_stream_bytes(p_html_stm, body_bytes, sizeof(body_bytes) - 1, &body_len));
    body_bytes[body_len] = 0;
    CHECK(strstr((const char *)body_bytes, "Hello <b>Guest</b>") != NULL);
    CHECK(strstr((const char *)body_bytes, "cid:logo@local") != NULL);
    ((ULONG (WINAPI *)(void *))((ComIface *)p_html_stm)->lpVtbl[2])(p_html_stm);

    void *p_plain_stm = NULL;
    HANDLE h_plain = NULL;
    CHECK(((HRESULT (WINAPI *)(void *, DWORD, DWORD, void **, HANDLE *))out_ci->lpVtbl[43])(
              p_out_msg, 1u, 6u, &p_plain_stm, &h_plain) == Z_S_OK && p_plain_stm != NULL);
    CHECK(read_stream_bytes(p_plain_stm, body_bytes, sizeof(body_bytes) - 1, &body_len));
    body_bytes[body_len] = 0;
    CHECK(strstr((const char *)body_bytes, "Hello Guest") != NULL);
    ((ULONG (WINAPI *)(void *))((ComIface *)p_plain_stm)->lpVtbl[2])(p_plain_stm);

    // =========================================================================
    // 4. MimeEditViewSource (modeless RichEdit dialog + control 0x64 + cleanup)
    // =========================================================================
    CHECK(pMimeEditViewSource((HWND)(uintptr_t)0xDEAD, p_out_msg) == Z_E_INVALIDARG);
    CHECK(pMimeEditViewSource(NULL, &forged_obj) == Z_E_INVALIDARG);
    // Non-IMimeMessage COM object must return E_NOINTERFACE
    CHECK(pMimeEditViewSource(NULL, p_doc) == Z_E_NOINTERFACE);
    // Forged copies of native IMimeMessage on guest stack and VirtualAlloc must be rejected
    void *forged_msg_stack[4] = { out_ci->lpVtbl, (void *)(uintptr_t)1, NULL, NULL };
    CHECK(pMimeEditViewSource(NULL, forged_msg_stack) == Z_E_INVALIDARG);
    void **forged_msg_vm = (void **)VirtualAlloc(NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(forged_msg_vm != NULL);
    forged_msg_vm[0] = out_ci->lpVtbl;
    forged_msg_vm[1] = (void *)(uintptr_t)1;
    CHECK(pMimeEditViewSource(NULL, forged_msg_vm) == Z_E_INVALIDARG);
    CHECK(VirtualFree(forged_msg_vm, 0, MEM_RELEASE));
    CHECK(pMimeEditViewSource(NULL, p_out_msg) == Z_S_OK);

    HWND hdlg = pFindWindowW(NULL, L"Message Source");
    CHECK(hdlg != NULL);
    HWND h_edit = pGetDlgItem(hdlg, Z_IDC_VIEW_SOURCE_EDIT);
    CHECK(h_edit != NULL);
    WCHAR src_text[4096];
    memset(src_text, 0, sizeof(src_text));
    int got_chars = pGetWindowTextW(h_edit, src_text, 4096);
    CHECK(got_chars > 20);
    CHECK(wcsstr(src_text, L"MIME-Version: 1.0") != NULL);
    CHECK(wcsstr(src_text, L"Subject: Mime115 Guest") != NULL);

    // Spurious WM_INITDIALOG on live modeless dialog must not wipe text
    pSendMessageW(hdlg, Z_WM_INITDIALOG, 0, 99999);
    WCHAR src_text_after[4096];
    memset(src_text_after, 0, sizeof(src_text_after));
    CHECK(pGetWindowTextW(h_edit, src_text_after, 4096) == got_chars);

    // Exercise WM_SIZE + IDM select-all (0x69) + EM_GETSEL + WM_CLOSE
    pSendMessageW(hdlg, Z_WM_SIZE, 0, (LPARAM)((240u << 16) | 360u));
    pSendMessageW(hdlg, Z_WM_COMMAND, Z_IDM_VIEW_SOURCE_SELALL, 0);
    DWORD sel_s = 999u, sel_e = 0u;
    pSendMessageW(h_edit, Z_EM_GETSEL, (WPARAM)&sel_s, (LPARAM)&sel_e);
    CHECK(sel_s == 0u && sel_e == (DWORD)got_chars);
    pSendMessageW(hdlg, Z_WM_CLOSE, 0, 0);
    CHECK(!pIsWindow(hdlg));

    // Modeless empty-source dialog closed via IDCANCEL
    CHECK(pMimeEditViewSource(NULL, NULL) == Z_S_OK);
    HWND hdlg2 = pFindWindowW(NULL, L"Message Source");
    CHECK(hdlg2 != NULL);
    pSendMessageW(hdlg2, Z_WM_COMMAND, Z_IDCANCEL, 0);
    CHECK(!pIsWindow(hdlg2));

    ((ULONG (WINAPI *)(void *))out_ci->lpVtbl[2])(p_out_msg);
    ((ULONG (WINAPI *)(void *))((ComIface *)p_src_msg)->lpVtbl[2])(p_src_msg);
    pDocRelease(p_doc);

    // =========================================================================
    // 5. HrAthGetFileName & HrAthGetFileNameW (unaligned, hooks, reentry, guards)
    // =========================================================================
    CHECK(pHrAthGetFileName(NULL, TRUE) == Z_E_INVALIDARG);
    CHECK(pHrAthGetFileNameW(NULL, TRUE) == Z_E_INVALIDARG);
    CHECK(pHrAthGetFileName(noaccess, TRUE) == Z_E_INVALIDARG);
    CHECK(pHrAthGetFileNameW(readonly, TRUE) == Z_E_INVALIDARG);
    CHECK(pHrAthGetFileNameW(straddle + Z_PAGE_STRIDE - 64u, TRUE) == Z_E_INVALIDARG);

    // Bad lStructSize must return E_FAIL without mutating Flags or lpstrInitialDir
    BYTE bad_ofn[Z_OFN_SIZE_MODERN];
    memset(bad_ofn, 0, sizeof(bad_ofn));
    void *sentinel_dir = (void *)(uintptr_t)0x12345678u;
    wr32(bad_ofn + 0x00u, 12u);
    wrptr(bad_ofn + Z_OFN_OFF_INITIALDIR, sentinel_dir);
    wr32(bad_ofn + Z_OFN_OFF_FLAGS, 0u);
    CHECK(pHrAthGetFileNameW(bad_ofn, TRUE) == Z_E_FAIL);
    CHECK(rd32(bad_ofn + Z_OFN_OFF_FLAGS) == 0u);
    CHECK(rdptr(bad_ofn + Z_OFN_OFF_INITIALDIR) == sentinel_dir);

    // Unaligned (+1) OPENFILENAMEW Open with live guest hook + reentrancy
    BYTE ofn_w_raw[Z_OFN_SIZE_MODERN + 8];
    memset(ofn_w_raw, 0, sizeof(ofn_w_raw));
    BYTE *ofn_w = ofn_w_raw + 1;
    WCHAR file_w_buf[260];
    memset(file_w_buf, 0, sizeof(file_w_buf));
    wcsncpy(file_w_buf, note_path, 259);

    wr32(ofn_w + 0x00u, Z_OFN_SIZE_MODERN);
    wrptr(ofn_w + Z_OFN_OFF_FILE, file_w_buf);
    wr32(ofn_w + Z_OFN_OFF_MAXFILE, 260u);
    wr32(ofn_w + Z_OFN_OFF_FLAGS, Z_OFN_ENABLEHOOK);
    wrptr(ofn_w + Z_OFN_OFF_HOOK, (void *)guest_ofn_hook_w);

    g_hook_w_hits = 0;
    g_hook_w_saw_nochangedir = 0;
    g_hook_w_reenter_ok = 0;
    CHECK(pHrAthGetFileNameW(ofn_w, TRUE) == Z_S_OK);
    CHECK(g_hook_w_hits == 1 && g_hook_w_saw_nochangedir == 1 && g_hook_w_reenter_ok == 1);
    CHECK(rdptr(ofn_w + Z_OFN_OFF_INITIALDIR) == NULL);

    WCHAR last_dir[260];
    memset(last_dir, 0, sizeof(last_dir));
    CHECK(pHrGetLastOpenFileDirectoryW(260, last_dir) == Z_S_OK);
    CHECK(_wcsicmp(last_dir, work_dir) == 0);

    // Unaligned (+3) OPENFILENAMEA Save with null lpstrInitialDir + cancel hook
    BYTE ofn_a_raw[Z_OFN_SIZE_MODERN + 8];
    memset(ofn_a_raw, 0, sizeof(ofn_a_raw));
    BYTE *ofn_a = ofn_a_raw + 3;
    char file_a_buf[260];
    memset(file_a_buf, 0, sizeof(file_a_buf));
    strcpy(file_a_buf, "attach.txt");

    wr32(ofn_a + 0x00u, Z_OFN_SIZE_MODERN);
    wrptr(ofn_a + Z_OFN_OFF_FILE, file_a_buf);
    wr32(ofn_a + Z_OFN_OFF_MAXFILE, 260u);
    wr32(ofn_a + Z_OFN_OFF_FLAGS, Z_OFN_ENABLEHOOK);
    wrptr(ofn_a + Z_OFN_OFF_HOOK, (void *)guest_ofn_hook_a_cancel);

    g_hook_a_hits = 0;
    g_hook_a_saw_initdir = 0;
    CHECK(pHrAthGetFileName(ofn_a, FALSE) == Z_E_FAIL);
    CHECK(g_hook_a_hits == 1 && g_hook_a_saw_initdir == 1);
    CHECK((rd32(ofn_a + Z_OFN_OFF_FLAGS) & Z_OFN_NOCHANGEDIR) != 0u);
    CHECK(rdptr(ofn_a + Z_OFN_OFF_INITIALDIR) == NULL);

    // Cleanup temp VFS files, guard pages, libraries
    DeleteFileW(png_path);
    DeleteFileW(note_path);
    RemoveDirectoryW(work_dir);

    CHECK(VirtualFree(straddle, 0, MEM_RELEASE));
    CHECK(VirtualFree(readonly, 0, MEM_RELEASE));
    CHECK(VirtualFree(noaccess, 0, MEM_RELEASE));
    CHECK(FreeLibrary(h_adv));
    CHECK(FreeLibrary(h_user));
    CHECK(FreeLibrary(h_oleaut));
    CHECK(FreeLibrary(h_inet));

    puts("PASS zero_mime115");
    return 0;
}
