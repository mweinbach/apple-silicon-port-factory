// Dynamic Win64 guest checks for historical Windows NT 4.0 / Windows 2000
// shell32.dll shell-link extra-data and PIDL pseudo-name exports backed by
// crates/win32-rt/src/misc/shell32/shlink124.rs:
//   #187 ILGetPseudoNameW
//   #206 Link_AddExtraDataSection
//   #207 Link_ReadExtraDataSection
//   #208 Link_RemoveExtraDataSection
// Exercises real CLSID_ShellLink COM activation (CoCreateInstance +
// DllGetClassObject), IShellLinkW / IShellLinkA / IShellLinkDataList /
// IPersistStream / IPersistFile, custom guest IShellLinkDataList COM reentrancy,
// LocalAlloc/LocalFree ownership, unaligned buffers, and 0x4000-stride guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <guiddef.h>
#include <stddef.h>

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

#define GUARD_STRIDE             0x4000u
#define CLSCTX_INPROC_SERVER_V   0x1u
#define CLASS_E_NOAGGREGATION_V  ((HRESULT)0x80040110L)
#define E_NOINTERFACE_V          ((HRESULT)0x80004002L)
#define E_POINTER_V              ((HRESULT)0x80004003L)
#define E_FAIL_V                 ((HRESULT)0x80004005L)
#define E_UNEXPECTED_V           ((HRESULT)0x8000FFFFL)
#define E_INVALIDARG_V           ((HRESULT)0x80070057L)
#define STG_E_READFAULT_V        ((HRESULT)0x8003001EL)
#define STG_E_INVALIDFLAG_V      ((HRESULT)0x800300FFL)
#define HR_SHARING_VIOLATION_V   ((HRESULT)0x80070020L)
#define STGM_SHARE_EXCLUSIVE_V   0x00000010u
#define S_OK_V                   ((HRESULT)0x00000000L)
#define S_FALSE_V                ((HRESULT)0x00000001L)

typedef struct {
    DWORD cbSize;
    DWORD dwSignature;
} TEST_DATABLOCK_HEADER;

_Static_assert(sizeof(TEST_DATABLOCK_HEADER) == 8, "DATABLOCK_HEADER size");
_Static_assert(offsetof(TEST_DATABLOCK_HEADER, cbSize) == 0, "cbSize offset");
_Static_assert(offsetof(TEST_DATABLOCK_HEADER, dwSignature) == 4, "dwSignature offset");

static const GUID k_CLSID_ShellLink = {
    0x00021401, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_IID_IUnknown = {
    0x00000000, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_IID_IClassFactory = {
    0x00000001, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_IID_IShellLinkA = {
    0x000214EE, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_IID_IShellLinkW = {
    0x000214F9, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_IID_IShellLinkDataList = {
    0x45E2B4AE, 0xB1C3, 0x11D0, {0xB9, 0x2F, 0x00, 0xA0, 0xC9, 0x03, 0x12, 0xE1}
};
static const GUID k_IID_IPersistStream = {
    0x00000109, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_IID_IPersistFile = {
    0x0000010B, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};

// Minimal explicit Win64 COM vtable definitions (exact SDK slot order).
typedef struct IUnknownVtbl_ {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
} IUnknownVtbl_;

typedef struct IClassFactoryVtbl_ {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *CreateInstance)(void *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(void *, BOOL);
} IClassFactoryVtbl_;

typedef struct IShellLinkWVtbl_ {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetPath)(void *, LPWSTR, int, void *, DWORD);
    HRESULT (WINAPI *GetIDList)(void *, void **);
    HRESULT (WINAPI *SetIDList)(void *, const void *);
    HRESULT (WINAPI *GetDescription)(void *, LPWSTR, int);
    HRESULT (WINAPI *SetDescription)(void *, LPCWSTR);
    HRESULT (WINAPI *GetWorkingDirectory)(void *, LPWSTR, int);
    HRESULT (WINAPI *SetWorkingDirectory)(void *, LPCWSTR);
    HRESULT (WINAPI *GetArguments)(void *, LPWSTR, int);
    HRESULT (WINAPI *SetArguments)(void *, LPCWSTR);
    HRESULT (WINAPI *GetHotkey)(void *, WORD *);
    HRESULT (WINAPI *SetHotkey)(void *, WORD);
    HRESULT (WINAPI *GetShowCmd)(void *, int *);
    HRESULT (WINAPI *SetShowCmd)(void *, int);
    HRESULT (WINAPI *GetIconLocation)(void *, LPWSTR, int, int *);
    HRESULT (WINAPI *SetIconLocation)(void *, LPCWSTR, int);
    HRESULT (WINAPI *SetRelativePath)(void *, LPCWSTR, DWORD);
    HRESULT (WINAPI *Resolve)(void *, HWND, DWORD);
    HRESULT (WINAPI *SetPath)(void *, LPCWSTR);
} IShellLinkWVtbl_;

typedef struct IShellLinkAVtbl_ {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetPath)(void *, LPSTR, int, void *, DWORD);
    HRESULT (WINAPI *GetIDList)(void *, void **);
    HRESULT (WINAPI *SetIDList)(void *, const void *);
    HRESULT (WINAPI *GetDescription)(void *, LPSTR, int);
    HRESULT (WINAPI *SetDescription)(void *, LPCSTR);
    HRESULT (WINAPI *GetWorkingDirectory)(void *, LPSTR, int);
    HRESULT (WINAPI *SetWorkingDirectory)(void *, LPCSTR);
    HRESULT (WINAPI *GetArguments)(void *, LPSTR, int);
    HRESULT (WINAPI *SetArguments)(void *, LPCSTR);
    HRESULT (WINAPI *GetHotkey)(void *, WORD *);
    HRESULT (WINAPI *SetHotkey)(void *, WORD);
    HRESULT (WINAPI *GetShowCmd)(void *, int *);
    HRESULT (WINAPI *SetShowCmd)(void *, int);
    HRESULT (WINAPI *GetIconLocation)(void *, LPSTR, int, int *);
    HRESULT (WINAPI *SetIconLocation)(void *, LPCSTR, int);
    HRESULT (WINAPI *SetRelativePath)(void *, LPCSTR, DWORD);
    HRESULT (WINAPI *Resolve)(void *, HWND, DWORD);
    HRESULT (WINAPI *SetPath)(void *, LPCSTR);
} IShellLinkAVtbl_;

typedef struct IShellLinkDataListVtbl_ {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *AddDataBlock)(void *, void *);
    HRESULT (WINAPI *CopyDataBlock)(void *, DWORD, void **);
    HRESULT (WINAPI *RemoveDataBlock)(void *, DWORD);
    HRESULT (WINAPI *GetFlags)(void *, DWORD *);
    HRESULT (WINAPI *SetFlags)(void *, DWORD);
} IShellLinkDataListVtbl_;

typedef struct IPersistStreamVtbl_ {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetClassID)(void *, GUID *);
    HRESULT (WINAPI *IsDirty)(void *);
    HRESULT (WINAPI *Load)(void *, void *);
    HRESULT (WINAPI *Save)(void *, void *, BOOL);
    HRESULT (WINAPI *GetSizeMax)(void *, uint64_t *);
} IPersistStreamVtbl_;

typedef struct IPersistFileVtbl_ {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetClassID)(void *, GUID *);
    HRESULT (WINAPI *IsDirty)(void *);
    HRESULT (WINAPI *Load)(void *, LPCWSTR, DWORD);
    HRESULT (WINAPI *Save)(void *, LPCWSTR, BOOL);
    HRESULT (WINAPI *SaveCompleted)(void *, LPCWSTR);
    HRESULT (WINAPI *GetCurFile)(void *, LPWSTR *);
} IPersistFileVtbl_;

typedef struct IStreamVtbl_ {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Read)(void *, void *, ULONG, ULONG *);
    HRESULT (WINAPI *Write)(void *, const void *, ULONG, ULONG *);
    HRESULT (WINAPI *Seek)(void *, int64_t, DWORD, uint64_t *);
} IStreamVtbl_;

#define VT(obj, T) (*(T **)(obj))

typedef BOOL   (WINAPI *link_add_fn)(void *, const void *);
typedef void * (WINAPI *link_read_fn)(void *, DWORD);
typedef BOOL   (WINAPI *link_remove_fn)(void *, DWORD);
typedef BOOL   (WINAPI *il_get_pseudo_name_w_fn)(const void *, int, LPWSTR, int);

typedef HRESULT (WINAPI *co_create_instance_fn)(const GUID *, void *, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *create_stream_on_hglobal_fn)(HGLOBAL, BOOL, void **);
typedef void    (WINAPI *cotask_free_fn)(void *);
typedef HRESULT (WINAPI *dll_get_class_object_fn)(const GUID *, const GUID *, void **);
typedef BOOL    (WINAPI *sh_get_special_folder_path_w_fn)(HWND, LPWSTR, int, BOOL);
typedef void *  (WINAPI *sh_simple_idlist_from_path_fn)(LPCWSTR);
typedef UINT    (WINAPI *il_get_size_fn)(const void *);
typedef void    (WINAPI *il_free_fn)(void *);

static void wr32(BYTE *p, size_t off, DWORD v) { memcpy(p + off, &v, sizeof(v)); }
static DWORD rd32(const BYTE *p, size_t off) { DWORD v = 0; memcpy(&v, p + off, sizeof(v)); return v; }

static size_t build_block(BYTE *dst, DWORD sig, const void *payload, size_t payload_len) {
    DWORD total = (DWORD)(8u + payload_len);
    wr32(dst, 0u, total);
    wr32(dst, 4u, sig);
    if (payload_len > 0u) {
        memcpy(dst + 8u, payload, payload_len);
    }
    return (size_t)total;
}

// ---------------------------------------------------------------------------
// Custom guest COM objects (reentrant IShellLinkDataList + non-DataList)
// ---------------------------------------------------------------------------

static link_read_fn   g_link_read = NULL;
static link_remove_fn g_link_remove = NULL;

typedef struct GuestDataList {
    IShellLinkDataListVtbl_ *vtbl;
    LONG  refs;
    DWORD add_calls;
    DWORD copy_calls;
    DWORD remove_calls;
    DWORD reentered;
    BYTE  stored[64];
    DWORD stored_len;
    DWORD stored_sig;
    BOOL  has_stored;
    void *real_link;
} GuestDataList;

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT WINAPI gdl_qi(void *self, const GUID *riid, void **ppv) {
    GuestDataList *g = (GuestDataList *)self;
    if (!ppv) return E_POINTER_V;
    *ppv = NULL;
    if (guid_eq(riid, &k_IID_IUnknown) || guid_eq(riid, &k_IID_IShellLinkDataList)) {
        InterlockedIncrement(&g->refs);
        *ppv = g;
        return S_OK_V;
    }
    return E_NOINTERFACE_V;
}

static ULONG WINAPI gdl_add_ref(void *self) {
    GuestDataList *g = (GuestDataList *)self;
    return (ULONG)InterlockedIncrement(&g->refs);
}

static ULONG WINAPI gdl_release(void *self) {
    GuestDataList *g = (GuestDataList *)self;
    return (ULONG)InterlockedDecrement(&g->refs);
}

static HRESULT WINAPI gdl_add_block(void *self, void *pDataBlock) {
    GuestDataList *g = (GuestDataList *)self;
    g->add_calls++;
    DWORD cb = rd32((const BYTE *)pDataBlock, 0u);
    DWORD sig = rd32((const BYTE *)pDataBlock, 4u);
    if (cb < 8u || cb > sizeof(g->stored)) {
        return E_FAIL_V;
    }
    memcpy(g->stored, pDataBlock, cb);
    g->stored_len = cb;
    g->stored_sig = sig;
    g->has_stored = TRUE;

    // Reentrantly call back into shell32 Link_ReadExtraDataSection on BOTH this
    // guest COM object and the real CLSID_ShellLink object!
    if (g->add_calls == 1u && g_link_read != NULL) {
        void *copy = g_link_read(g, sig);
        if (copy != NULL && LocalSize(copy) == cb && memcmp(copy, g->stored, cb) == 0) {
            if (LocalFree(copy) == NULL) {
                g->reentered++;
            }
        }
        if (g->real_link != NULL) {
            void *rcopy = g_link_read(g->real_link, 0xA000000Bu);
            if (rcopy != NULL && LocalFree(rcopy) == NULL) {
                g->reentered++;
            }
            if (g_link_remove != NULL && g_link_remove(g->real_link, 0xA0000099u) == FALSE) {
                g->reentered++;
            }
        }
    }
    return S_OK_V;
}

static HRESULT WINAPI gdl_copy_block(void *self, DWORD sig, void **ppOut) {
    GuestDataList *g = (GuestDataList *)self;
    g->copy_calls++;
    if (!ppOut) return E_POINTER_V;
    if (g->has_stored && g->stored_sig == sig) {
        void *buf = LocalAlloc(LPTR, g->stored_len);
        if (!buf) {
            *ppOut = NULL;
            return E_FAIL_V;
        }
        memcpy(buf, g->stored, g->stored_len);
        *ppOut = buf;
        return S_OK_V;
    }
    // Deliberately write non-NULL garbage on failure; Link_ReadExtraDataSection must return NULL.
    *ppOut = (void *)(uintptr_t)0xDEADBEEFu;
    return E_FAIL_V;
}

static HRESULT WINAPI gdl_remove_block(void *self, DWORD sig) {
    GuestDataList *g = (GuestDataList *)self;
    g->remove_calls++;
    if (g->has_stored && g->stored_sig == sig) {
        g->has_stored = FALSE;
        g->stored_len = 0u;
        g->stored_sig = 0u;
        return S_OK_V;
    }
    return S_FALSE_V;
}

static HRESULT WINAPI gdl_get_flags(void *self, DWORD *pdw) {
    (void)self;
    if (!pdw) return E_POINTER_V;
    *pdw = 0u;
    return S_OK_V;
}

static HRESULT WINAPI gdl_set_flags(void *self, DWORD dw) {
    (void)self;
    (void)dw;
    return S_OK_V;
}

static IShellLinkDataListVtbl_ g_guest_dl_vtbl = {
    gdl_qi, gdl_add_ref, gdl_release,
    gdl_add_block, gdl_copy_block, gdl_remove_block,
    gdl_get_flags, gdl_set_flags
};

typedef struct PlainUnknown {
    IUnknownVtbl_ *vtbl;
    LONG refs;
} PlainUnknown;

static HRESULT WINAPI plain_qi(void *self, const GUID *riid, void **ppv) {
    PlainUnknown *p = (PlainUnknown *)self;
    if (!ppv) return E_POINTER_V;
    *ppv = NULL;
    if (guid_eq(riid, &k_IID_IUnknown)) {
        InterlockedIncrement(&p->refs);
        *ppv = p;
        return S_OK_V;
    }
    return E_NOINTERFACE_V;
}
static ULONG WINAPI plain_add_ref(void *self) { return (ULONG)InterlockedIncrement(&((PlainUnknown *)self)->refs); }
static ULONG WINAPI plain_release(void *self) { return (ULONG)InterlockedDecrement(&((PlainUnknown *)self)->refs); }

static IUnknownVtbl_ g_plain_vtbl = { plain_qi, plain_add_ref, plain_release };

#define GCS_MODE_CHUNKED          0u
#define GCS_MODE_RELEASE_ON_READ  1u
#define GCS_MODE_MUTATE_ON_READ   2u
#define GCS_MODE_MUTATE_ON_WRITE  3u
#define GCS_MODE_RELEASE_ON_WRITE 4u
#define GCS_MODE_LIE_READ_COUNT   5u

typedef struct GuestCallbackStream {
    IStreamVtbl_ *vtbl;
    LONG   refs;
    const BYTE *src;
    size_t src_len;
    size_t pos;
    BYTE   dst[2048];
    size_t dst_len;
    size_t max_chunk;
    DWORD  mode;
    BOOL   fired;
    void  *target_ps;
    void  *target_slw;
} GuestCallbackStream;

static HRESULT WINAPI gcs_qi(void *self, const GUID *riid, void **ppv) {
    GuestCallbackStream *s = (GuestCallbackStream *)self;
    if (!ppv) return E_POINTER_V;
    *ppv = NULL;
    if (guid_eq(riid, &k_IID_IUnknown)) {
        InterlockedIncrement(&s->refs);
        *ppv = s;
        return S_OK_V;
    }
    return E_NOINTERFACE_V;
}

static ULONG WINAPI gcs_add_ref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestCallbackStream *)self)->refs);
}

static ULONG WINAPI gcs_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GuestCallbackStream *)self)->refs);
}

static HRESULT WINAPI gcs_read(void *self, void *pv, ULONG cb, ULONG *pcbRead) {
    GuestCallbackStream *s = (GuestCallbackStream *)self;
    if (s->mode == GCS_MODE_LIE_READ_COUNT) {
        if (pcbRead) *pcbRead = cb + 16u;
        return S_OK_V;
    }
    if (!s->fired) {
        s->fired = TRUE;
        if (s->mode == GCS_MODE_RELEASE_ON_READ && s->target_ps != NULL) {
            VT(s->target_ps, IPersistStreamVtbl_)->Release(s->target_ps);
        } else if (s->mode == GCS_MODE_MUTATE_ON_READ && s->target_slw != NULL) {
            VT(s->target_slw, IShellLinkWVtbl_)->SetDescription(s->target_slw, L"guest_winner");
        }
    }
    size_t avail = (s->pos < s->src_len) ? (s->src_len - s->pos) : 0u;
    size_t n = avail;
    if (n > (size_t)cb) n = (size_t)cb;
    if (s->max_chunk > 0u && n > s->max_chunk) n = s->max_chunk;
    if (n > 0u) {
        memcpy(pv, s->src + s->pos, n);
        s->pos += n;
    }
    if (pcbRead) *pcbRead = (ULONG)n;
    return (n == (size_t)cb) ? S_OK_V : S_FALSE_V;
}

static HRESULT WINAPI gcs_write(void *self, const void *pv, ULONG cb, ULONG *pcbWritten) {
    GuestCallbackStream *s = (GuestCallbackStream *)self;
    if (!s->fired) {
        s->fired = TRUE;
        if (s->mode == GCS_MODE_MUTATE_ON_WRITE && s->target_slw != NULL) {
            VT(s->target_slw, IShellLinkWVtbl_)->SetDescription(s->target_slw, L"guest_mid_save");
        } else if (s->mode == GCS_MODE_RELEASE_ON_WRITE && s->target_ps != NULL) {
            VT(s->target_ps, IPersistStreamVtbl_)->Release(s->target_ps);
        }
    }
    size_t room = (s->dst_len < sizeof(s->dst)) ? (sizeof(s->dst) - s->dst_len) : 0u;
    size_t n = (size_t)cb;
    if (s->max_chunk > 0u && n > s->max_chunk) n = s->max_chunk;
    if (n > room) n = room;
    if (n > 0u) {
        memcpy(s->dst + s->dst_len, pv, n);
        s->dst_len += n;
    }
    if (pcbWritten) *pcbWritten = (ULONG)n;
    return S_OK_V;
}

static HRESULT WINAPI gcs_seek(void *self, int64_t move, DWORD origin, uint64_t *newPos) {
    (void)self;
    (void)move;
    (void)origin;
    if (newPos) *newPos = 0;
    return E_FAIL_V;
}

static IStreamVtbl_ g_guest_cb_stream_vtbl = {
    gcs_qi, gcs_add_ref, gcs_release, gcs_read, gcs_write, gcs_seek
};

static void read_unaligned_wide(const BYTE *src, wchar_t *dst, size_t max_chars) {
    for (size_t i = 0; i + 1u < max_chars; ++i) {
        wchar_t ch = 0;
        memcpy(&ch, src + i * 2u, 2u);
        dst[i] = ch;
        if (ch == 0) {
            return;
        }
    }
    dst[max_chars - 1u] = 0;
}

int main(void) {
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(shell32 != NULL && ole32 != NULL);

    // 1. Verify named and exact ordinal resolution (#187, #206, #207, #208).
    BIND(shell32, il_get_pseudo_name_w_fn, ILGetPseudoNameW);
    BIND(shell32, link_add_fn, Link_AddExtraDataSection);
    CHECK(p_Link_AddExtraDataSection(NULL, NULL) == FALSE);
    BIND(shell32, link_read_fn, Link_ReadExtraDataSection);
    BIND(shell32, link_remove_fn, Link_RemoveExtraDataSection);

    CHECK(GetProcAddress(shell32, MAKEINTRESOURCEA(187)) == (FARPROC)p_ILGetPseudoNameW);
    CHECK(GetProcAddress(shell32, MAKEINTRESOURCEA(206)) == (FARPROC)p_Link_AddExtraDataSection);
    CHECK(GetProcAddress(shell32, MAKEINTRESOURCEA(207)) == (FARPROC)p_Link_ReadExtraDataSection);
    CHECK(GetProcAddress(shell32, MAKEINTRESOURCEA(208)) == (FARPROC)p_Link_RemoveExtraDataSection);

    g_link_read = p_Link_ReadExtraDataSection;
    g_link_remove = p_Link_RemoveExtraDataSection;

    BIND(ole32, co_create_instance_fn, CoCreateInstance);
    BIND(ole32, create_stream_on_hglobal_fn, CreateStreamOnHGlobal);
    BIND(ole32, cotask_free_fn, CoTaskMemFree);
    BIND(shell32, dll_get_class_object_fn, DllGetClassObject);
    BIND(shell32, sh_get_special_folder_path_w_fn, SHGetSpecialFolderPathW);
    BIND(shell32, sh_simple_idlist_from_path_fn, SHSimpleIDListFromPath);
    BIND(shell32, il_get_size_fn, ILGetSize);
    BIND(shell32, il_free_fn, ILFree);

    // Allocate 0x4000-stride guard-page pair (RW + NOACCESS) and RO page.
    BYTE *guard_base = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_base != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_base + GUARD_STRIDE, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *guard_boundary = guard_base + GUARD_STRIDE;

    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    CHECK(VirtualProtect(ro_page, GUARD_STRIDE, PAGE_READONLY, &old_prot));

    // -----------------------------------------------------------------------
    // 2. Real CLSID_ShellLink activation (CoCreateInstance + DllGetClassObject)
    // -----------------------------------------------------------------------
    void *slw = NULL;
    CHECK(p_CoCreateInstance(&k_CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER_V, &k_IID_IShellLinkW, &slw) == S_OK_V);
    CHECK(slw != NULL);

    // Class factory path via shell32!DllGetClassObject + aggregation refusal.
    void *cf = NULL;
    CHECK(p_DllGetClassObject(&k_CLSID_ShellLink, &k_IID_IClassFactory, &cf) == S_OK_V);
    CHECK(cf != NULL);
    void *agg_out = (void *)(uintptr_t)0x1u;
    CHECK(VT(cf, IClassFactoryVtbl_)->CreateInstance(cf, slw, &k_IID_IUnknown, &agg_out) == CLASS_E_NOAGGREGATION_V);
    CHECK(agg_out == NULL);
    void *cf_sla = NULL;
    CHECK(VT(cf, IClassFactoryVtbl_)->CreateInstance(cf, NULL, &k_IID_IShellLinkA, &cf_sla) == S_OK_V);
    CHECK(cf_sla != NULL);
    CHECK(VT(cf_sla, IShellLinkAVtbl_)->Release(cf_sla) == 0u);
    CHECK(VT(cf, IClassFactoryVtbl_)->Release(cf) == 0u);

    // Query secondary interfaces and check canonical IUnknown identity.
    void *sla = NULL, *dl = NULL, *ps = NULL, *pf = NULL;
    CHECK(VT(slw, IShellLinkWVtbl_)->QueryInterface(slw, &k_IID_IShellLinkA, &sla) == S_OK_V);
    CHECK(VT(slw, IShellLinkWVtbl_)->QueryInterface(slw, &k_IID_IShellLinkDataList, &dl) == S_OK_V);
    CHECK(VT(slw, IShellLinkWVtbl_)->QueryInterface(slw, &k_IID_IPersistStream, &ps) == S_OK_V);
    CHECK(VT(slw, IShellLinkWVtbl_)->QueryInterface(slw, &k_IID_IPersistFile, &pf) == S_OK_V);

    void *u1 = NULL, *u2 = NULL, *u3 = NULL;
    CHECK(VT(slw, IShellLinkWVtbl_)->QueryInterface(slw, &k_IID_IUnknown, &u1) == S_OK_V);
    CHECK(VT(dl, IShellLinkDataListVtbl_)->QueryInterface(dl, &k_IID_IUnknown, &u2) == S_OK_V);
    CHECK(VT(pf, IPersistFileVtbl_)->QueryInterface(pf, &k_IID_IUnknown, &u3) == S_OK_V);
    CHECK(u1 == u2 && u1 == u3);
    VT(u1, IUnknownVtbl_)->Release(u1);
    VT(u2, IUnknownVtbl_)->Release(u2);
    VT(u3, IUnknownVtbl_)->Release(u3);

    // Initially clean.
    CHECK(VT(ps, IPersistStreamVtbl_)->IsDirty(ps) == S_FALSE_V);
    CHECK(VT(pf, IPersistFileVtbl_)->IsDirty(pf) == S_FALSE_V);

    // Exercise IShellLinkW -> IShellLinkA cross-interface state sharing.
    CHECK(VT(slw, IShellLinkWVtbl_)->SetDescription(slw, L"ShLink124 Desc") == S_OK_V);
    CHECK(VT(slw, IShellLinkWVtbl_)->SetArguments(slw, L"--check=124") == S_OK_V);
    CHECK(VT(slw, IShellLinkWVtbl_)->SetHotkey(slw, 0x0242u) == S_OK_V);
    CHECK(VT(slw, IShellLinkWVtbl_)->SetShowCmd(slw, 3) == S_OK_V);
    char desc_a[64] = {0};
    CHECK(VT(sla, IShellLinkAVtbl_)->GetDescription(sla, desc_a, 64) == S_OK_V);
    CHECK(strcmp(desc_a, "ShLink124 Desc") == 0);
    CHECK(VT(ps, IPersistStreamVtbl_)->IsDirty(ps) == S_OK_V);

    // -----------------------------------------------------------------------
    // 3. Link_AddExtraDataSection / Link_ReadExtraDataSection / Link_RemoveExtraDataSection
    // -----------------------------------------------------------------------
    BYTE blk1[32], blk2[32], blk_dup_a[32], blk_dup_b[32];
    size_t len1 = build_block(blk1, 0xA0000002u, "ConsoleBlock", 12u);   // 20 bytes
    size_t len2 = build_block(blk2, 0xA000000Bu, "Odd5!", 5u);           // 13 bytes (non-DWORD multiple)
    size_t len_da = build_block(blk_dup_a, 0xA0000009u, "First!", 6u);   // 14 bytes
    size_t len_db = build_block(blk_dup_b, 0xA0000009u, "Second!!", 8u); // 16 bytes

    // Add via IShellLinkW* and via odd-aligned buffer through IShellLinkA*.
    CHECK(p_Link_AddExtraDataSection(slw, blk1) == TRUE);

    BYTE odd_blk2[40];
    memset(odd_blk2, 0xCC, sizeof(odd_blk2));
    memcpy(odd_blk2 + 1u, blk2, len2);
    CHECK(p_Link_AddExtraDataSection(sla, odd_blk2 + 1u) == TRUE);

    // Duplicate signatures preserve FIFO order (matching shlwapi!SHAddDataBlock).
    CHECK(p_Link_AddExtraDataSection(pf, blk_dup_a) == TRUE);
    CHECK(p_Link_AddExtraDataSection(dl, blk_dup_b) == TRUE);

    // Read via different interface pointers; verify LocalAlloc ownership & exact bytes.
    void *got1 = p_Link_ReadExtraDataSection(pf, 0xA0000002u);
    CHECK(got1 != NULL);
    CHECK(LocalSize(got1) == len1);
    CHECK(memcmp(got1, blk1, len1) == 0);
    CHECK(LocalFree(got1) == NULL);

    void *got2 = p_Link_ReadExtraDataSection(slw, 0xA000000Bu);
    CHECK(got2 != NULL);
    CHECK(LocalSize(got2) == len2);
    CHECK(memcmp(got2, blk2, len2) == 0);
    CHECK(LocalFree(got2) == NULL);

    // FIFO duplicate read/remove sequence.
    void *got_da = p_Link_ReadExtraDataSection(sla, 0xA0000009u);
    CHECK(got_da != NULL && LocalSize(got_da) == len_da && memcmp(got_da, blk_dup_a, len_da) == 0);
    CHECK(LocalFree(got_da) == NULL);

    CHECK(p_Link_RemoveExtraDataSection(slw, 0xA0000009u) == TRUE);

    void *got_db = p_Link_ReadExtraDataSection(slw, 0xA0000009u);
    CHECK(got_db != NULL && LocalSize(got_db) == len_db && memcmp(got_db, blk_dup_b, len_db) == 0);
    CHECK(LocalFree(got_db) == NULL);

    CHECK(p_Link_RemoveExtraDataSection(dl, 0xA0000009u) == TRUE);
    CHECK(p_Link_ReadExtraDataSection(slw, 0xA0000009u) == NULL);
    CHECK(p_Link_RemoveExtraDataSection(slw, 0xA0000009u) == FALSE);

    // IShellLinkDataList::GetFlags / SetFlags with unaligned output.
    BYTE flags_raw[12];
    memset(flags_raw, 0xA5, sizeof(flags_raw));
    CHECK(VT(dl, IShellLinkDataListVtbl_)->GetFlags(dl, (DWORD *)(flags_raw + 1u)) == S_OK_V);
    CHECK(rd32(flags_raw, 1u) == 0u);
    CHECK(VT(dl, IShellLinkDataListVtbl_)->SetFlags(dl, 0x00002000u) == S_OK_V);
    CHECK(VT(dl, IShellLinkDataListVtbl_)->SetFlags(dl, 0x00002000u) == S_FALSE_V);
    CHECK(VT(dl, IShellLinkDataListVtbl_)->GetFlags(dl, (DWORD *)(flags_raw + 1u)) == S_OK_V);
    CHECK(rd32(flags_raw, 1u) == 0x00002000u);
    CHECK(flags_raw[0] == 0xA5 && flags_raw[5] == 0xA5);

    // -----------------------------------------------------------------------
    // 4. Persistence round-trip via IPersistStream (bounded) & IPersistFile (staged)
    // -----------------------------------------------------------------------
    void *stm = NULL;
    CHECK(p_CreateStreamOnHGlobal(NULL, TRUE, &stm) == S_OK_V);
    CHECK(VT(ps, IPersistStreamVtbl_)->Save(ps, stm, TRUE) == S_OK_V);
    CHECK(VT(ps, IPersistStreamVtbl_)->IsDirty(ps) == S_FALSE_V);

    // Save a second distinct link back-to-back into the same stream + trailing sentinel.
    void *sl_seq_w = NULL, *sl_seq_ps = NULL;
    CHECK(p_CoCreateInstance(&k_CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER_V, &k_IID_IShellLinkW, &sl_seq_w) == S_OK_V);
    CHECK(VT(sl_seq_w, IShellLinkWVtbl_)->SetDescription(sl_seq_w, L"SecondInStream") == S_OK_V);
    CHECK(VT(sl_seq_w, IShellLinkWVtbl_)->QueryInterface(sl_seq_w, &k_IID_IPersistStream, &sl_seq_ps) == S_OK_V);
    CHECK(VT(sl_seq_ps, IPersistStreamVtbl_)->Save(sl_seq_ps, stm, TRUE) == S_OK_V);
    DWORD tail_sentinel = 0xCAFEBABEu;
    ULONG tail_written = 0;
    CHECK(VT(stm, IStreamVtbl_)->Write(stm, &tail_sentinel, 4u, &tail_written) == S_OK_V && tail_written == 4u);
    VT(sl_seq_ps, IPersistStreamVtbl_)->Release(sl_seq_ps);
    CHECK(VT(sl_seq_w, IShellLinkWVtbl_)->Release(sl_seq_w) == 0u);

    uint64_t pos = 0;
    CHECK(VT(stm, IStreamVtbl_)->Seek(stm, 0, 0, &pos) == S_OK_V && pos == 0);

    void *sl2_ps = NULL;
    CHECK(p_CoCreateInstance(&k_CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER_V, &k_IID_IPersistStream, &sl2_ps) == S_OK_V);
    CHECK(VT(sl2_ps, IPersistStreamVtbl_)->Load(sl2_ps, stm) == S_OK_V);
    void *rel_b2 = p_Link_ReadExtraDataSection(sl2_ps, 0xA000000Bu);
    CHECK(rel_b2 != NULL && LocalSize(rel_b2) == len2 && memcmp(rel_b2, blk2, len2) == 0);
    CHECK(LocalFree(rel_b2) == NULL);
    void *sl2_w = NULL;
    CHECK(VT(sl2_ps, IPersistStreamVtbl_)->QueryInterface(sl2_ps, &k_IID_IShellLinkW, &sl2_w) == S_OK_V);
    wchar_t args_w[64] = {0};
    CHECK(VT(sl2_w, IShellLinkWVtbl_)->GetArguments(sl2_w, args_w, 64) == S_OK_V);
    CHECK(wcscmp(args_w, L"--check=124") == 0);
    VT(sl2_w, IShellLinkWVtbl_)->Release(sl2_w);
    CHECK(VT(sl2_ps, IPersistStreamVtbl_)->Release(sl2_ps) == 0u);

    // Without seeking, load the second link and verify the trailing sentinel remains unread.
    void *sl2b_ps = NULL, *sl2b_w = NULL;
    CHECK(p_CoCreateInstance(&k_CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER_V, &k_IID_IPersistStream, &sl2b_ps) == S_OK_V);
    CHECK(VT(sl2b_ps, IPersistStreamVtbl_)->Load(sl2b_ps, stm) == S_OK_V);
    CHECK(VT(sl2b_ps, IPersistStreamVtbl_)->QueryInterface(sl2b_ps, &k_IID_IShellLinkW, &sl2b_w) == S_OK_V);
    wchar_t desc2_w[64] = {0};
    CHECK(VT(sl2b_w, IShellLinkWVtbl_)->GetDescription(sl2b_w, desc2_w, 64) == S_OK_V);
    CHECK(wcscmp(desc2_w, L"SecondInStream") == 0);
    DWORD got_sentinel = 0;
    ULONG got_tail_len = 0;
    CHECK(VT(stm, IStreamVtbl_)->Read(stm, &got_sentinel, 4u, &got_tail_len) == S_OK_V);
    CHECK(got_tail_len == 4u && got_sentinel == tail_sentinel);
    VT(sl2b_w, IShellLinkWVtbl_)->Release(sl2b_w);
    CHECK(VT(sl2b_ps, IPersistStreamVtbl_)->Release(sl2b_ps) == 0u);
    CHECK(VT(stm, IStreamVtbl_)->Release(stm) == 0u);

    // Operation pins + revision validation + short/lying reads via custom guest IStream.
    GuestCallbackStream gcs;
    memset(&gcs, 0, sizeof(gcs));
    gcs.vtbl = &g_guest_cb_stream_vtbl;
    gcs.refs = 1;
    gcs.max_chunk = 32u;
    gcs.mode = GCS_MODE_CHUNKED;
    CHECK(VT(ps, IPersistStreamVtbl_)->Save(ps, &gcs, FALSE) == S_OK_V);
    CHECK(gcs.dst_len >= 0x50u && gcs.refs == 1);

    // (a) Reentrant final Release() inside Load: pinned across callback, returns E_UNEXPECTED.
    void *pin_ps = NULL;
    CHECK(p_CoCreateInstance(&k_CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER_V, &k_IID_IPersistStream, &pin_ps) == S_OK_V);
    GuestCallbackStream gcs_rel;
    memset(&gcs_rel, 0, sizeof(gcs_rel));
    gcs_rel.vtbl = &g_guest_cb_stream_vtbl;
    gcs_rel.refs = 1;
    gcs_rel.src = gcs.dst;
    gcs_rel.src_len = gcs.dst_len;
    gcs_rel.max_chunk = 48u;
    gcs_rel.mode = GCS_MODE_RELEASE_ON_READ;
    gcs_rel.target_ps = pin_ps;
    CHECK(VT(pin_ps, IPersistStreamVtbl_)->Load(pin_ps, &gcs_rel) == E_UNEXPECTED_V);
    CHECK(gcs_rel.fired == TRUE && gcs_rel.refs == 1);

    // (b) Reentrant mutation inside Load: revision mismatch keeps guest_winner.
    void *mut_slw = NULL, *mut_ps = NULL;
    CHECK(p_CoCreateInstance(&k_CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER_V, &k_IID_IShellLinkW, &mut_slw) == S_OK_V);
    CHECK(VT(mut_slw, IShellLinkWVtbl_)->QueryInterface(mut_slw, &k_IID_IPersistStream, &mut_ps) == S_OK_V);
    GuestCallbackStream gcs_mut;
    memset(&gcs_mut, 0, sizeof(gcs_mut));
    gcs_mut.vtbl = &g_guest_cb_stream_vtbl;
    gcs_mut.refs = 1;
    gcs_mut.src = gcs.dst;
    gcs_mut.src_len = gcs.dst_len;
    gcs_mut.max_chunk = 48u;
    gcs_mut.mode = GCS_MODE_MUTATE_ON_READ;
    gcs_mut.target_slw = mut_slw;
    CHECK(VT(mut_ps, IPersistStreamVtbl_)->Load(mut_ps, &gcs_mut) == E_UNEXPECTED_V);
    wchar_t mut_desc[64] = {0};
    CHECK(VT(mut_slw, IShellLinkWVtbl_)->GetDescription(mut_slw, mut_desc, 64) == S_OK_V);
    CHECK(wcscmp(mut_desc, L"guest_winner") == 0);
    CHECK(gcs_mut.refs == 1);

    // (c) Reentrant mutation inside Save(TRUE): Save succeeds and IsDirty remains S_OK.
    GuestCallbackStream gcs_wmut;
    memset(&gcs_wmut, 0, sizeof(gcs_wmut));
    gcs_wmut.vtbl = &g_guest_cb_stream_vtbl;
    gcs_wmut.refs = 1;
    gcs_wmut.max_chunk = 24u;
    gcs_wmut.mode = GCS_MODE_MUTATE_ON_WRITE;
    gcs_wmut.target_slw = mut_slw;
    CHECK(VT(mut_ps, IPersistStreamVtbl_)->Save(mut_ps, &gcs_wmut, TRUE) == S_OK_V);
    CHECK(VT(mut_ps, IPersistStreamVtbl_)->IsDirty(mut_ps) == S_OK_V);
    CHECK(gcs_wmut.refs == 1);

    // (d) Short 3-byte chunked Read succeeds; lying Read count fails with STG_E_READFAULT.
    GuestCallbackStream gcs_short;
    memset(&gcs_short, 0, sizeof(gcs_short));
    gcs_short.vtbl = &g_guest_cb_stream_vtbl;
    gcs_short.refs = 1;
    gcs_short.src = gcs.dst;
    gcs_short.src_len = gcs.dst_len;
    gcs_short.max_chunk = 3u;
    gcs_short.mode = GCS_MODE_CHUNKED;
    CHECK(VT(mut_ps, IPersistStreamVtbl_)->Load(mut_ps, &gcs_short) == S_OK_V);
    CHECK(VT(mut_slw, IShellLinkWVtbl_)->GetDescription(mut_slw, mut_desc, 64) == S_OK_V);
    CHECK(wcscmp(mut_desc, L"ShLink124 Desc") == 0);

    GuestCallbackStream gcs_lie;
    memset(&gcs_lie, 0, sizeof(gcs_lie));
    gcs_lie.vtbl = &g_guest_cb_stream_vtbl;
    gcs_lie.refs = 1;
    gcs_lie.mode = GCS_MODE_LIE_READ_COUNT;
    CHECK(VT(mut_ps, IPersistStreamVtbl_)->Load(mut_ps, &gcs_lie) == STG_E_READFAULT_V);
    CHECK(VT(mut_slw, IShellLinkWVtbl_)->GetDescription(mut_slw, mut_desc, 64) == S_OK_V);
    CHECK(wcscmp(mut_desc, L"ShLink124 Desc") == 0);
    VT(mut_ps, IPersistStreamVtbl_)->Release(mut_ps);
    CHECK(VT(mut_slw, IShellLinkWVtbl_)->Release(mut_slw) == 0u);

    // (e) Reentrant final Release() inside Save(TRUE): pinned across callback, no UAF.
    void *pin_save_ps = NULL;
    CHECK(p_CoCreateInstance(&k_CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER_V, &k_IID_IPersistStream, &pin_save_ps) == S_OK_V);
    GuestCallbackStream gcs_wrel;
    memset(&gcs_wrel, 0, sizeof(gcs_wrel));
    gcs_wrel.vtbl = &g_guest_cb_stream_vtbl;
    gcs_wrel.refs = 1;
    gcs_wrel.max_chunk = 24u;
    gcs_wrel.mode = GCS_MODE_RELEASE_ON_WRITE;
    gcs_wrel.target_ps = pin_save_ps;
    CHECK(VT(pin_save_ps, IPersistStreamVtbl_)->Save(pin_save_ps, &gcs_wrel, TRUE) == S_OK_V);
    CHECK(gcs_wrel.fired == TRUE && gcs_wrel.dst_len >= 0x50u && gcs_wrel.refs == 1);

    // Isolated temp directory for staged sharing-aware IPersistFile save/load round-trip.
    wchar_t temp_root[MAX_PATH] = {0};
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0u && tlen < MAX_PATH - 64u);
    wchar_t work_dir[MAX_PATH] = {0};
    swprintf(work_dir, MAX_PATH, L"%lszero_shlink124_%lu", temp_root, GetCurrentProcessId());
    CHECK(CreateDirectoryW(work_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    wchar_t lnk_path[MAX_PATH] = {0};
    swprintf(lnk_path, MAX_PATH, L"%ls\\test.lnk", work_dir);

    CHECK(VT(pf, IPersistFileVtbl_)->Save(pf, lnk_path, TRUE) == S_OK_V);
    LPWSTR cur_file = NULL;
    CHECK(VT(pf, IPersistFileVtbl_)->GetCurFile(pf, &cur_file) == S_OK_V && cur_file != NULL);
    CHECK(wcscmp(cur_file, lnk_path) == 0);
    p_CoTaskMemFree(cur_file);

    // Lock test.lnk without FILE_SHARE_DELETE: staged overwrite must fail with
    // ERROR_SHARING_VIOLATION and preserve the original v1 file completely intact!
    HANDLE lock_h = CreateFileW(lnk_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(lock_h != INVALID_HANDLE_VALUE);
    CHECK(VT(slw, IShellLinkWVtbl_)->SetDescription(slw, L"ShLink124 V2") == S_OK_V);
    CHECK(VT(pf, IPersistFileVtbl_)->Save(pf, lnk_path, TRUE) == HR_SHARING_VIOLATION_V);
    CHECK(VT(pf, IPersistFileVtbl_)->IsDirty(pf) == S_OK_V);

    void *sl3_pf = NULL;
    CHECK(p_CoCreateInstance(&k_CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER_V, &k_IID_IPersistFile, &sl3_pf) == S_OK_V);
    CHECK(VT(sl3_pf, IPersistFileVtbl_)->Load(sl3_pf, lnk_path, STGM_SHARE_EXCLUSIVE_V) == HR_SHARING_VIOLATION_V);
    CHECK(VT(sl3_pf, IPersistFileVtbl_)->Load(sl3_pf, lnk_path, 0x70u) == STG_E_INVALIDFLAG_V);
    CHECK(VT(sl3_pf, IPersistFileVtbl_)->Load(sl3_pf, lnk_path, 0u) == S_OK_V);
    void *file_b1 = p_Link_ReadExtraDataSection(sl3_pf, 0xA0000002u);
    CHECK(file_b1 != NULL && LocalSize(file_b1) == len1 && memcmp(file_b1, blk1, len1) == 0);
    CHECK(LocalFree(file_b1) == NULL);
    void *sl3_w = NULL;
    CHECK(VT(sl3_pf, IPersistFileVtbl_)->QueryInterface(sl3_pf, &k_IID_IShellLinkW, &sl3_w) == S_OK_V);
    wchar_t v1_check[64] = {0};
    CHECK(VT(sl3_w, IShellLinkWVtbl_)->GetDescription(sl3_w, v1_check, 64) == S_OK_V);
    CHECK(wcscmp(v1_check, L"ShLink124 Desc") == 0);

    // Close reader lock; staged replace now succeeds atomically with zero leftover temp files.
    CHECK(CloseHandle(lock_h));
    CHECK(VT(pf, IPersistFileVtbl_)->Save(pf, lnk_path, TRUE) == S_OK_V);
    CHECK(VT(pf, IPersistFileVtbl_)->IsDirty(pf) == S_FALSE_V);
    CHECK(VT(sl3_pf, IPersistFileVtbl_)->Load(sl3_pf, lnk_path, 0u) == S_OK_V);
    CHECK(VT(sl3_w, IShellLinkWVtbl_)->GetDescription(sl3_w, v1_check, 64) == S_OK_V);
    CHECK(wcscmp(v1_check, L"ShLink124 V2") == 0);
    VT(sl3_w, IShellLinkWVtbl_)->Release(sl3_w);
    CHECK(VT(sl3_pf, IPersistFileVtbl_)->Release(sl3_pf) == 0u);
    CHECK(DeleteFileW(lnk_path));
    CHECK(RemoveDirectoryW(work_dir));

    // -----------------------------------------------------------------------
    // 5. Custom guest COM object implementing IShellLinkDataList + reentrancy
    // -----------------------------------------------------------------------
    GuestDataList guest_dl;
    memset(&guest_dl, 0, sizeof(guest_dl));
    guest_dl.vtbl = &g_guest_dl_vtbl;
    guest_dl.refs = 1;
    guest_dl.real_link = slw;

    BYTE gblk[32];
    size_t glen = build_block(gblk, 0xA0000055u, "GuestCOM", 8u);
    CHECK(p_Link_AddExtraDataSection(&guest_dl, gblk) == TRUE);
    CHECK(guest_dl.add_calls == 1u);
    CHECK(guest_dl.copy_calls == 1u);
    CHECK(guest_dl.reentered == 3u);
    CHECK(guest_dl.refs == 1);

    // Failed CopyDataBlock with garbage out-ptr must yield NULL.
    CHECK(p_Link_ReadExtraDataSection(&guest_dl, 0xA0000099u) == NULL);
    CHECK(guest_dl.refs == 1);

    CHECK(p_Link_RemoveExtraDataSection(&guest_dl, 0xA0000055u) == TRUE);
    CHECK(p_Link_RemoveExtraDataSection(&guest_dl, 0xA0000055u) == FALSE);
    CHECK(guest_dl.remove_calls == 2u);
    CHECK(guest_dl.refs == 1);

    // Object without IShellLinkDataList fails cleanly with balanced refcount.
    PlainUnknown plain = { &g_plain_vtbl, 1 };
    CHECK(p_Link_AddExtraDataSection(&plain, blk1) == FALSE);
    CHECK(p_Link_ReadExtraDataSection(&plain, 0xA0000002u) == NULL);
    CHECK(p_Link_RemoveExtraDataSection(&plain, 0xA0000002u) == FALSE);
    CHECK(plain.refs == 1);

    // -----------------------------------------------------------------------
    // 6. 0x4000-stride guard pages & negative validation for Link_* APIs
    // -----------------------------------------------------------------------
    BYTE blk3[32];
    size_t len3 = build_block(blk3, 0xA0000007u, "GuardEdge!", 10u);
    BYTE *exact_blk = guard_boundary - len3;
    memcpy(exact_blk, blk3, len3);
    CHECK(p_Link_AddExtraDataSection(slw, exact_blk) == TRUE);
    void *got3 = p_Link_ReadExtraDataSection(slw, 0xA0000007u);
    CHECK(got3 != NULL && LocalSize(got3) == len3 && memcmp(got3, blk3, len3) == 0);
    CHECK(LocalFree(got3) == NULL);

    // 1-byte straddle & header straddle fail cleanly.
    BYTE *straddle_blk = guard_boundary - (len3 - 1u);
    memcpy(straddle_blk, blk3, len3 - 1u);
    CHECK(p_Link_AddExtraDataSection(slw, straddle_blk) == FALSE);
    CHECK(p_Link_AddExtraDataSection(slw, guard_boundary - 4u) == FALSE);

    // Invalid headers, reserved container signature, NULL pointers, RO CopyDataBlock output.
    BYTE bad_small[8];
    wr32(bad_small, 0u, 7u);
    wr32(bad_small, 4u, 0xA0000001u);
    CHECK(p_Link_AddExtraDataSection(slw, bad_small) == FALSE);

    BYTE bad_sig[16];
    build_block(bad_sig, 0xFFFFFFFFu, "bad!", 4u);
    CHECK(p_Link_AddExtraDataSection(slw, bad_sig) == FALSE);
    CHECK(p_Link_AddExtraDataSection(NULL, blk1) == FALSE);
    CHECK(p_Link_AddExtraDataSection(slw, NULL) == FALSE);
    CHECK(p_Link_ReadExtraDataSection(NULL, 0xA0000002u) == NULL);
    CHECK(p_Link_RemoveExtraDataSection(NULL, 0xA0000002u) == FALSE);
    CHECK(VT(dl, IShellLinkDataListVtbl_)->CopyDataBlock(dl, 0xA0000002u, (void **)ro_page) == E_POINTER_V);

    // Forged stack copy of ShellLink vtable stub is rejected by the private registry.
    void *forged_stub[5];
    memcpy(forged_stub, slw, sizeof(forged_stub));
    wchar_t forged_buf[32] = {0};
    CHECK(VT(forged_stub, IShellLinkWVtbl_)->GetDescription(forged_stub, forged_buf, 32) == E_INVALIDARG_V);
    CHECK(VT(forged_stub, IShellLinkWVtbl_)->Release(forged_stub) == 0u);

    // Non-executable RW vtable target (guard_base) is rejected without jumping to data.
    memset(guard_base, 0xC3, 32u);
    void *bad_vtbl[8];
    for (int bi = 0; bi < 8; ++bi) {
        bad_vtbl[bi] = (void *)guard_base;
    }
    struct { void **vtbl; } bad_com = { bad_vtbl };
    CHECK(p_Link_AddExtraDataSection(&bad_com, blk1) == FALSE);
    CHECK(p_Link_ReadExtraDataSection(&bad_com, 0xA0000002u) == NULL);
    CHECK(p_Link_RemoveExtraDataSection(&bad_com, 0xA0000002u) == FALSE);
    CHECK(VT(ps, IPersistStreamVtbl_)->Load(ps, &bad_com) == E_POINTER_V);
    CHECK(VT(ps, IPersistStreamVtbl_)->Save(ps, &bad_com, FALSE) == E_POINTER_V);

    // Release all real ShellLink interfaces cleanly.
    VT(pf, IPersistFileVtbl_)->Release(pf);
    VT(ps, IPersistStreamVtbl_)->Release(ps);
    VT(dl, IShellLinkDataListVtbl_)->Release(dl);
    VT(sla, IShellLinkAVtbl_)->Release(sla);
    CHECK(VT(slw, IShellLinkWVtbl_)->Release(slw) == 0u);

    // -----------------------------------------------------------------------
    // 7. ILGetPseudoNameW (#187): positive CSIDL match, fallback, unaligned, guard pages
    // -----------------------------------------------------------------------
    wchar_t desktop[MAX_PATH] = {0};
    CHECK(p_SHGetSpecialFolderPathW(NULL, desktop, 0 /* CSIDL_DESKTOP */, FALSE));
    CHECK(desktop[0] != 0);

    wchar_t child_path[MAX_PATH] = {0};
    swprintf(child_path, MAX_PATH, L"%ls\\Folder\\sample.txt", desktop);

    void *child_pidl = p_SHSimpleIDListFromPath(child_path);
    void *exact_pidl = p_SHSimpleIDListFromPath(desktop);
    void *win_child_pidl = p_SHSimpleIDListFromPath(L"c:\\windows\\system32\\notepad.exe");
    void *win_extra_pidl = p_SHSimpleIDListFromPath(L"C:\\WindowsExtra\\item.txt");
    CHECK(child_pidl && exact_pidl && win_child_pidl && win_extra_pidl);

    wchar_t pseudo[MAX_PATH] = {0};
    // Matching child under CSIDL_DESKTOP (0) -> "%csidl0%\\Folder\\sample.txt"
    CHECK(p_ILGetPseudoNameW(child_pidl, 0, pseudo, 0) == TRUE);
    CHECK(wcscmp(pseudo, L"%csidl0%\\Folder\\sample.txt") == 0);

    // Exact special-folder match -> "%csidl0%"
    CHECK(p_ILGetPseudoNameW(exact_pidl, 0, pseudo, 0) == TRUE);
    CHECK(wcscmp(pseudo, L"%csidl0%") == 0);

    // Case-insensitive match under CSIDL_WINDOWS (36 = 0x24).
    CHECK(p_ILGetPseudoNameW(win_child_pidl, 36, pseudo, 42) == TRUE);
    CHECK(wcscmp(pseudo, L"%csidl36%\\system32\\notepad.exe") == 0);

    // Component-boundary non-match returns full parsing path verbatim.
    CHECK(p_ILGetPseudoNameW(win_extra_pidl, 36, pseudo, 0) == TRUE);
    CHECK(wcscmp(pseudo, L"C:\\WindowsExtra\\item.txt") == 0);

    // Unknown CSIDL (0x7FFF) falls back to full parsing path verbatim.
    CHECK(p_ILGetPseudoNameW(child_pidl, 0x7FFF, pseudo, 0) == TRUE);
    CHECK(wcscmp(pseudo, child_path) == 0);

    // Unaligned input PIDL & unaligned output buffer.
    UINT pidl_sz = p_ILGetSize(child_pidl);
    CHECK(pidl_sz >= 4u && pidl_sz < 4096u);
    BYTE odd_pidl[4104];
    memset(odd_pidl, 0xEE, sizeof(odd_pidl));
    memcpy(odd_pidl + 1u, child_pidl, pidl_sz);

    BYTE odd_out[MAX_PATH * 2 + 8];
    memset(odd_out, 0xAA, sizeof(odd_out));
    CHECK(p_ILGetPseudoNameW(odd_pidl + 1u, 0, (LPWSTR)(odd_out + 1u), 0) == TRUE);
    CHECK(odd_out[0] == 0xAA);
    wchar_t decoded[MAX_PATH] = {0};
    read_unaligned_wide(odd_out + 1u, decoded, MAX_PATH);
    CHECK(wcscmp(decoded, L"%csidl0%\\Folder\\sample.txt") == 0);

    // 0x4000-stride guard pages: exact PIDL abutment succeeds, 1-byte straddle fails.
    BYTE *exact_pidl_g = guard_boundary - pidl_sz;
    memcpy(exact_pidl_g, child_pidl, pidl_sz);
    CHECK(p_ILGetPseudoNameW(exact_pidl_g, 0, pseudo, 0) == TRUE);
    CHECK(wcscmp(pseudo, L"%csidl0%\\Folder\\sample.txt") == 0);

    BYTE *straddle_pidl_g = guard_boundary - (pidl_sz - 1u);
    memcpy(straddle_pidl_g, child_pidl, pidl_sz - 1u);
    CHECK(p_ILGetPseudoNameW(straddle_pidl_g, 0, pseudo, 0) == FALSE);

    // Exact output buffer abutment succeeds; 2-byte straddle and RO page fail cleanly.
    const wchar_t *expect_str = L"%csidl0%\\Folder\\sample.txt";
    size_t expect_bytes = (wcslen(expect_str) + 1u) * sizeof(wchar_t);
    LPWSTR exact_out_g = (LPWSTR)(guard_boundary - expect_bytes);
    CHECK(p_ILGetPseudoNameW(child_pidl, 0, exact_out_g, 0) == TRUE);
    CHECK(wcscmp(exact_out_g, expect_str) == 0);

    LPWSTR straddle_out_g = (LPWSTR)(guard_boundary - (expect_bytes - 2u));
    CHECK(p_ILGetPseudoNameW(child_pidl, 0, straddle_out_g, 0) == FALSE);
    CHECK(p_ILGetPseudoNameW(child_pidl, 0, (LPWSTR)ro_page, 0) == FALSE);
    CHECK(p_ILGetPseudoNameW(NULL, 0, pseudo, 0) == FALSE);
    CHECK(p_ILGetPseudoNameW(child_pidl, 0, NULL, 0) == FALSE);

    // Safe unaligned & guard-page PIDL handling in IShellLinkW::SetIDList / GetIDList / GetPath.
    void *pidl_slw = NULL;
    CHECK(p_CoCreateInstance(&k_CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER_V, &k_IID_IShellLinkW, &pidl_slw) == S_OK_V);
    CHECK(VT(pidl_slw, IShellLinkWVtbl_)->SetIDList(pidl_slw, odd_pidl + 1u) == S_OK_V);
    void *got_pidl_out = NULL;
    CHECK(VT(pidl_slw, IShellLinkWVtbl_)->GetIDList(pidl_slw, &got_pidl_out) == S_OK_V && got_pidl_out != NULL);
    CHECK(p_ILGetSize(got_pidl_out) == pidl_sz && memcmp(got_pidl_out, child_pidl, pidl_sz) == 0);
    p_ILFree(got_pidl_out);
    wchar_t pidl_path_out[MAX_PATH] = {0};
    CHECK(VT(pidl_slw, IShellLinkWVtbl_)->GetPath(pidl_slw, pidl_path_out, MAX_PATH, NULL, 0u) == S_OK_V);
    CHECK(wcscmp(pidl_path_out, child_path) == 0);
    memcpy(straddle_pidl_g, child_pidl, pidl_sz - 1u);
    CHECK(VT(pidl_slw, IShellLinkWVtbl_)->SetIDList(pidl_slw, straddle_pidl_g) == E_INVALIDARG_V);
    CHECK(VT(pidl_slw, IShellLinkWVtbl_)->GetPath(pidl_slw, pidl_path_out, MAX_PATH, NULL, 0u) == S_OK_V);
    CHECK(wcscmp(pidl_path_out, child_path) == 0);
    CHECK(VT(pidl_slw, IShellLinkWVtbl_)->SetIDList(pidl_slw, NULL) == S_OK_V);
    CHECK(VT(pidl_slw, IShellLinkWVtbl_)->GetPath(pidl_slw, pidl_path_out, MAX_PATH, NULL, 0u) == S_FALSE_V);
    CHECK(VT(pidl_slw, IShellLinkWVtbl_)->Release(pidl_slw) == 0u);

    p_ILFree(win_extra_pidl);
    p_ILFree(win_child_pidl);
    p_ILFree(exact_pidl);
    p_ILFree(child_pidl);

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(guard_base, 0, MEM_RELEASE));
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(shell32));

    puts("PASS zero_shlink124");
    return 0;
}
