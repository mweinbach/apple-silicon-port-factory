// Positive and negative Win64 guest checks for the 10 verified NT 4.0
// ntdll.dll property-set handle APIs (propapi.h / propset.h / propstm.hxx):
// RtlCreatePropertySet, RtlClosePropertySet, RtlFlushPropertySet,
// RtlQueryPropertySet, RtlSetPropertySetClassId, RtlSetProperties,
// RtlQueryProperties, RtlEnumerateProperties, RtlQueryPropertyNames,
// RtlSetPropertyNames.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <propidl.h>
#include <stddef.h>

typedef LONG NTSTATUS_T;

#define ST_SUCCESS                 ((NTSTATUS_T)0x00000000L)
#define ST_INVALID_HANDLE          ((NTSTATUS_T)0xC0000008L)
#define ST_INVALID_PARAMETER       ((NTSTATUS_T)0xC000000DL)
#define ST_ACCESS_DENIED           ((NTSTATUS_T)0xC0000022L)
#define ST_INSUFFICIENT_RESOURCES  ((NTSTATUS_T)0xC000009AL)
#define ST_INTERNAL_DB_CORRUPTION  ((NTSTATUS_T)0xC00000E4L)
#define ST_PROPSET_NOT_FOUND       ((NTSTATUS_T)0xC0000230L)

#define CREATEPROP_READ            0x0000
#define CREATEPROP_WRITE           0x0001
#define CREATEPROP_CREATE          0x0002
#define CREATEPROP_CREATEIF        0x0003
#define CREATEPROP_DELETE          0x0004
#define CREATEPROP_NONSIMPLE       0x0010

#define ENUMPROP_NONAMES           0x00000001UL

#define PID_DICTIONARY_NT          0UL
#define PID_CODEPAGE_NT            1UL
#define PID_LOCALE_NT              0x80000000UL
#define MAXULONG_NT                0xFFFFFFFFUL

#define CP_WINUNICODE_NT           1200
#define CP_UTF8_NT                 65001
#ifndef PROPSETFLAG_NONSIMPLE
#define PROPSETFLAG_NONSIMPLE      0x00000001UL
#endif

typedef struct {
    ULONG Index;
    ULONG Pad0;
    LPWSTR poszName;
} INDIRECTPROPERTY_NT;

typedef struct {
    WORD vt;
    WORD wReserved1;
    WORD wReserved2;
    WORD wReserved3;
    union {
        SHORT iVal;
        ULONG ulVal;
        LPSTR pszVal;
        LPWSTR pwszVal;
        BSTR bstrVal;
        struct {
            ULONG cElems;
            ULONG pad;
            void *pElems;
        } vec;
    } u;
} PV24;

_Static_assert(sizeof(PROPSPEC) == 16, "Win64 PROPSPEC size");
_Static_assert(sizeof(PROPVARIANT) == 24, "Win64 PROPVARIANT size");
_Static_assert(sizeof(PV24) == 24, "Win64 PV24 size");
_Static_assert(sizeof(STATPROPSTG) == 16, "Win64 STATPROPSTG size");
_Static_assert(sizeof(STATPROPSETSTG) == 64, "Win64 STATPROPSETSTG size");
_Static_assert(sizeof(INDIRECTPROPERTY_NT) == 16, "Win64 INDIRECTPROPERTY size");

typedef NTSTATUS_T (WINAPI *create_ps_fn)(
    void *, USHORT, const GUID *, const GUID *, void *, ULONG, ULONG *, USHORT *, void **);
typedef NTSTATUS_T (WINAPI *close_ps_fn)(void *);
typedef NTSTATUS_T (WINAPI *flush_ps_fn)(void *);
typedef NTSTATUS_T (WINAPI *query_ps_fn)(void *, STATPROPSETSTG *);
typedef NTSTATUS_T (WINAPI *set_clsid_fn)(void *, const GUID *);
typedef NTSTATUS_T (WINAPI *set_props_fn)(
    void *, ULONG, PROPID, const PROPSPEC *, PROPID *, INDIRECTPROPERTY_NT **, const void *);
typedef NTSTATUS_T (WINAPI *query_props_fn)(
    void *, ULONG, const PROPSPEC *, PROPID *, INDIRECTPROPERTY_NT **, void *, ULONG *);
typedef NTSTATUS_T (WINAPI *enum_props_fn)(
    void *, ULONG, ULONG *, ULONG *, PROPSPEC *, STATPROPSTG *);
typedef NTSTATUS_T (WINAPI *query_names_fn)(void *, ULONG, const PROPID *, LPWSTR *);
typedef NTSTATUS_T (WINAPI *set_names_fn)(void *, ULONG, const PROPID *, const LPCWSTR *);
typedef BOOLEAN (WINAPI *rtl_free_heap_fn)(HANDLE, ULONG, void *);
typedef BSTR (WINAPI *sys_alloc_str_fn)(const OLECHAR *);
typedef void (WINAPI *sys_free_str_fn)(BSTR);

// ---------------------------------------------------------------------------
// Guest PMemoryAllocator (2-slot C++ interface: Allocate, Free)
// ---------------------------------------------------------------------------

typedef struct {
    void *const *vtable;
    ULONG allocs;
    ULONG frees;
    ULONG fail_at;
    void *alias_ptr;
} GuestAlloc;

static void *WINAPI ga_allocate(GuestAlloc *self, ULONG cb) {
    self->allocs++;
    if (self->fail_at && self->allocs == self->fail_at) {
        return NULL;
    }
    if (self->alias_ptr) {
        return self->alias_ptr;
    }
    return HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, cb ? cb : 1);
}

static void WINAPI ga_free(GuestAlloc *self, void *p) {
    self->frees++;
    if (!self->alias_ptr && p) {
        HeapFree(GetProcessHeap(), 0, p);
    }
}

static void *const g_alloc_vtbl[2] = {
    (void *)ga_allocate,
    (void *)ga_free,
};

static void ga_init(GuestAlloc *a, ULONG fail_at, void *alias_ptr) {
    memset(a, 0, sizeof(*a));
    a->vtable = g_alloc_vtbl;
    a->fail_at = fail_at;
    a->alias_ptr = alias_ptr;
}

// ---------------------------------------------------------------------------
// Guest CMappedStream (18-slot C++ interface from propstm.hxx)
// ---------------------------------------------------------------------------

typedef struct {
    BYTE *data;
    ULONG size;
    ULONG cap;
} StreamBuf;

typedef struct {
    void *const *vtable;
    StreamBuf *buf;
    BOOLEAN writeable;
    BOOLEAN modified;
    ULONG opens;
    ULONG closes;
    ULONG flushes;
    LONG locks;
    FILETIME mtime;
    FILETIME ctime;
    FILETIME atime;
} GuestStream;

static void WINAPI gs_open(GuestStream *s, void *np, LONG *phr) {
    (void)np;
    s->opens++;
    *phr = 0;
}

static void WINAPI gs_close(GuestStream *s, LONG *phr) {
    s->closes++;
    *phr = 0;
}

static void WINAPI gs_reopen(GuestStream *s, void **ppv, LONG *phr) {
    *ppv = s->buf->size ? s->buf->data : NULL;
    *phr = 0;
}

static void WINAPI gs_quiesce(GuestStream *s) {
    (void)s;
}

static void WINAPI gs_map(GuestStream *s, BOOLEAN create, void **ppv) {
    (void)create;
    *ppv = s->buf->size ? s->buf->data : NULL;
}

static void WINAPI gs_unmap(GuestStream *s, BOOLEAN flush, void **ppv) {
    (void)s;
    (void)flush;
    *ppv = NULL;
}

static void WINAPI gs_flush(GuestStream *s, LONG *phr) {
    s->flushes++;
    s->modified = FALSE;
    *phr = 0;
}

static ULONG WINAPI gs_get_size(GuestStream *s, LONG *phr) {
    *phr = 0;
    return s->buf->size;
}

static void WINAPI gs_set_size(GuestStream *s, ULONG cb, BOOLEAN persistent, void **ppv, LONG *phr) {
    (void)persistent;
    if (cb > s->buf->cap) {
        ULONG new_cap = cb < 256 ? 256 : cb;
        BYTE *next = s->buf->data
            ? (BYTE *)HeapReAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, s->buf->data, new_cap)
            : (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, new_cap);
        if (!next) {
            *phr = ST_INSUFFICIENT_RESOURCES;
            return;
        }
        s->buf->data = next;
        s->buf->cap = new_cap;
    }
    s->buf->size = cb;
    *ppv = cb ? s->buf->data : NULL;
    *phr = 0;
}

static NTSTATUS_T WINAPI gs_lock(GuestStream *s, BOOLEAN excl) {
    (void)excl;
    s->locks++;
    return ST_SUCCESS;
}

static NTSTATUS_T WINAPI gs_unlock(GuestStream *s) {
    s->locks--;
    return ST_SUCCESS;
}

static void WINAPI gs_query_timestamps(GuestStream *s, STATPROPSETSTG *pspss, BOOLEAN non_simple) {
    (void)non_simple;
    pspss->mtime = s->mtime;
    pspss->ctime = s->ctime;
    pspss->atime = s->atime;
}

static BOOLEAN WINAPI gs_query_mtime(GuestStream *s, LONGLONG *pll) {
    (void)s;
    (void)pll;
    return FALSE;
}

static BOOLEAN WINAPI gs_query_sec(GuestStream *s, ULONG *pul) {
    (void)s;
    (void)pul;
    return FALSE;
}

static BOOLEAN WINAPI gs_is_writeable(GuestStream *s) {
    return s->writeable;
}

static BOOLEAN WINAPI gs_is_modified(GuestStream *s) {
    return s->modified;
}

static void WINAPI gs_set_modified(GuestStream *s) {
    s->modified = TRUE;
}

static HANDLE WINAPI gs_get_handle(GuestStream *s) {
    (void)s;
    return NULL;
}

static void *const g_stream_vtbl[18] = {
    (void *)gs_open,
    (void *)gs_close,
    (void *)gs_reopen,
    (void *)gs_quiesce,
    (void *)gs_map,
    (void *)gs_unmap,
    (void *)gs_flush,
    (void *)gs_get_size,
    (void *)gs_set_size,
    (void *)gs_lock,
    (void *)gs_unlock,
    (void *)gs_query_timestamps,
    (void *)gs_query_mtime,
    (void *)gs_query_sec,
    (void *)gs_is_writeable,
    (void *)gs_is_modified,
    (void *)gs_set_modified,
    (void *)gs_get_handle,
};

static void gs_init(GuestStream *s, StreamBuf *buf, BOOLEAN writeable) {
    memset(s, 0, sizeof(*s));
    s->vtable = g_stream_vtbl;
    s->buf = buf;
    s->writeable = writeable;
    s->mtime.dwLowDateTime = 0x11111111;
    s->mtime.dwHighDateTime = 0x01D00001;
    s->ctime.dwLowDateTime = 0x22222222;
    s->ctime.dwHighDateTime = 0x01D00002;
    s->atime.dwLowDateTime = 0x33333333;
    s->atime.dwHighDateTime = 0x01D00003;
}

static const GUID k_fmtid_docsum = {
    0xd5cdd502, 0x2e9c, 0x101b, {0x93, 0x97, 0x08, 0x00, 0x2b, 0x2c, 0xf9, 0xae}
};
static const GUID k_fmtid_userdef = {
    0xd5cdd505, 0x2e9c, 0x101b, {0x93, 0x97, 0x08, 0x00, 0x2b, 0x2c, 0xf9, 0xae}
};
static const GUID k_clsid_1 = {
    0x11223344, 0x5566, 0x7788, {0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01}
};
static const GUID k_clsid_2 = {
    0x22334455, 0x6677, 0x8899, {0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x02}
};

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE oa = LoadLibraryW(L"oleaut32.dll");
    CHECK(nt && oa);

    create_ps_fn pCreate = (create_ps_fn)(void *)GetProcAddress(nt, "RtlCreatePropertySet");
    close_ps_fn pClose = (close_ps_fn)(void *)GetProcAddress(nt, "RtlClosePropertySet");
    flush_ps_fn pFlush = (flush_ps_fn)(void *)GetProcAddress(nt, "RtlFlushPropertySet");
    query_ps_fn pQuerySet = (query_ps_fn)(void *)GetProcAddress(nt, "RtlQueryPropertySet");
    set_clsid_fn pSetClsid = (set_clsid_fn)(void *)GetProcAddress(nt, "RtlSetPropertySetClassId");
    set_props_fn pSetProps = (set_props_fn)(void *)GetProcAddress(nt, "RtlSetProperties");
    query_props_fn pQueryProps = (query_props_fn)(void *)GetProcAddress(nt, "RtlQueryProperties");
    enum_props_fn pEnumProps = (enum_props_fn)(void *)GetProcAddress(nt, "RtlEnumerateProperties");
    query_names_fn pQueryNames = (query_names_fn)(void *)GetProcAddress(nt, "RtlQueryPropertyNames");
    set_names_fn pSetNames = (set_names_fn)(void *)GetProcAddress(nt, "RtlSetPropertyNames");
    rtl_free_heap_fn pRtlFreeHeap = (rtl_free_heap_fn)(void *)GetProcAddress(nt, "RtlFreeHeap");
    sys_alloc_str_fn pSysAllocString = (sys_alloc_str_fn)(void *)GetProcAddress(oa, "SysAllocString");
    sys_free_str_fn pSysFreeString = (sys_free_str_fn)(void *)GetProcAddress(oa, "SysFreeString");
    CHECK(pCreate && pClose && pFlush && pQuerySet && pSetClsid);
    CHECK(pSetProps && pQueryProps && pEnumProps && pQueryNames && pSetNames);
    CHECK(pRtlFreeHeap && pSysAllocString && pSysFreeString);

    StreamBuf backing;
    memset(&backing, 0, sizeof(backing));
    GuestStream ms;
    GuestAlloc ma;
    gs_init(&ms, &backing, TRUE);
    ga_init(&ma, 0, NULL);

    // Unaligned output slots for RtlCreatePropertySet.
    BYTE raw_os[6], raw_cp[4], raw_np[10];
    memset(raw_os, 0x55, sizeof(raw_os));
    memset(raw_cp, 0x66, sizeof(raw_cp));
    memset(raw_np, 0x77, sizeof(raw_np));
    USHORT init_cp = CP_WINUNICODE_NT;
    memcpy(raw_cp + 1, &init_cp, sizeof(init_cp));

    CHECK(pCreate(&ms, CREATEPROP_CREATE | CREATEPROP_NONSIMPLE, &k_fmtid_docsum, &k_clsid_1,
                  &ma, 0x0409, (ULONG *)(raw_os + 1), (USHORT *)(raw_cp + 1),
                  (void **)(raw_np + 1)) == ST_SUCCESS);
    CHECK(raw_os[0] == 0x55 && raw_os[5] == 0x55);
    CHECK(raw_cp[0] == 0x66 && raw_cp[3] == 0x66);
    CHECK(raw_np[0] == 0x77 && raw_np[9] == 0x77);

    void *np = NULL;
    ULONG os_ver = 0;
    USHORT out_cp = 0;
    memcpy(&np, raw_np + 1, sizeof(np));
    memcpy(&os_ver, raw_os + 1, sizeof(os_ver));
    memcpy(&out_cp, raw_cp + 1, sizeof(out_cp));
    CHECK(np != NULL && out_cp == CP_WINUNICODE_NT && os_ver == 0x00020004UL);

    // Verify valid MS-OLEPS stream byte-order header (0xFFFE) was written.
    CHECK(backing.size >= 48 && backing.data[0] == 0xFE && backing.data[1] == 0xFF);

    // Write numeric VT_UI4, named VT_LPWSTR, named VT_BSTR, VT_BLOB, VT_VECTOR|VT_I4, and indirect VT_STREAM.
    BYTE blob_data[5] = {0x10, 0x20, 0x30, 0x40, 0x50};
    LONG vec_i4[3] = {11, -22, 33};
    BSTR bstr_in = pSysAllocString(L"BstrGuest");
    CHECK(bstr_in != NULL);

    PROPSPEC specs[6];
    memset(specs, 0, sizeof(specs));
    specs[0].ulKind = PRSPEC_PROPID; specs[0].propid = 7;
    specs[1].ulKind = PRSPEC_LPWSTR; specs[1].lpwstr = (LPOLESTR)L"Title";
    specs[2].ulKind = PRSPEC_LPWSTR; specs[2].lpwstr = (LPOLESTR)L"Note";
    specs[3].ulKind = PRSPEC_PROPID; specs[3].propid = 8;
    specs[4].ulKind = PRSPEC_PROPID; specs[4].propid = 9;
    specs[5].ulKind = PRSPEC_PROPID; specs[5].propid = 10;

    PV24 vars[6];
    memset(vars, 0, sizeof(vars));
    vars[0].vt = VT_UI4; vars[0].u.ulVal = 0xCAFEBABEUL;
    vars[1].vt = VT_LPWSTR; vars[1].u.pwszVal = (LPWSTR)L"Hello Guest";
    vars[2].vt = VT_BSTR; vars[2].u.bstrVal = bstr_in;
    vars[3].vt = VT_BLOB; vars[3].u.vec.cElems = sizeof(blob_data); vars[3].u.vec.pElems = blob_data;
    vars[4].vt = VT_VECTOR | VT_I4; vars[4].u.vec.cElems = 3; vars[4].u.vec.pElems = vec_i4;
    vars[5].vt = VT_STREAM;

    PROPID out_pids[6] = {0};
    INDIRECTPROPERTY_NT *pip = NULL;
    CHECK(pSetProps(np, 6, 100, specs, out_pids, &pip, vars) == ST_SUCCESS);
    pSysFreeString(bstr_in);
    CHECK(out_pids[0] == 7 && out_pids[1] == 100 && out_pids[2] == 101 && out_pids[5] == 10);
    CHECK(pip != NULL && pip[0].Index == 5 && pip[0].poszName == NULL && pip[1].Index == MAXULONG_NT);
    CHECK(pRtlFreeHeap(GetProcessHeap(), 0, pip));

    // Bind explicit name for PID 7 and query names.
    PROPID bind_id = 7;
    LPCWSTR bind_name = L"Counter";
    CHECK(pSetNames(np, 1, &bind_id, &bind_name) == ST_SUCCESS);

    PROPID q_ids[3] = {7, 100, 999};
    LPWSTR q_names[3] = {(LPWSTR)1, (LPWSTR)1, (LPWSTR)1};
    CHECK(pQueryNames(np, 3, q_ids, q_names) == ST_SUCCESS);
    CHECK(q_names[0] && wcscmp(q_names[0], L"Counter") == 0);
    CHECK(q_names[1] && wcscmp(q_names[1], L"Title") == 0);
    CHECK(q_names[2] == NULL);
    ga_free(&ma, q_names[0]);
    ga_free(&ma, q_names[1]);

    // Update CLSID, query STATPROPSETSTG (unaligned), and flush.
    CHECK(pSetClsid(np, &k_clsid_2) == ST_SUCCESS);
    BYTE raw_stat[sizeof(STATPROPSETSTG) + 2];
    memset(raw_stat, 0xAA, sizeof(raw_stat));
    CHECK(pQuerySet(np, (STATPROPSETSTG *)(raw_stat + 1)) == ST_SUCCESS);
    CHECK(raw_stat[0] == 0xAA && raw_stat[sizeof(raw_stat) - 1] == 0xAA);
    STATPROPSETSTG stat;
    memcpy(&stat, raw_stat + 1, sizeof(stat));
    CHECK(memcmp(&stat.fmtid, &k_fmtid_docsum, sizeof(GUID)) == 0);
    CHECK(memcmp(&stat.clsid, &k_clsid_2, sizeof(GUID)) == 0);
    CHECK(stat.grfFlags == PROPSETFLAG_NONSIMPLE);
    CHECK(stat.mtime.dwLowDateTime == 0x11111111 && stat.ctime.dwLowDateTime == 0x22222222);

    // Paginated RtlEnumerateProperties (with names + ENUMPROP_NONAMES).
    ULONG key = 0, count = 3;
    STATPROPSTG st_page[3];
    PROPSPEC sp_page[3];
    CHECK(pEnumProps(np, 0, &key, &count, sp_page, st_page) == ST_SUCCESS);
    CHECK(key == 3 && count == 3 && st_page[0].propid == 7 && st_page[0].vt == VT_UI4);
    CHECK(st_page[0].lpwstrName && wcscmp(st_page[0].lpwstrName, L"Counter") == 0);
    CHECK(sp_page[0].ulKind == PRSPEC_LPWSTR && wcscmp(sp_page[0].lpwstr, L"Counter") == 0);
    for (ULONG i = 0; i < count; i++) {
        if (st_page[i].lpwstrName) ga_free(&ma, st_page[i].lpwstrName);
        if (sp_page[i].ulKind == PRSPEC_LPWSTR && sp_page[i].lpwstr) ga_free(&ma, sp_page[i].lpwstr);
    }
    count = 10;
    CHECK(pEnumProps(np, ENUMPROP_NONAMES, &key, &count, NULL, st_page) == ST_SUCCESS);
    CHECK(key == 6 && count == 3 && st_page[0].lpwstrName == NULL);

    CHECK(pFlush(np) == ST_SUCCESS);
    CHECK(ms.flushes == 1);
    CHECK(pClose(np) == ST_SUCCESS);
    CHECK(ms.opens == 1 && ms.closes == 1 && ms.locks == 0);

    // Reopen read-only from the serialized stream buffer and query everything back.
    GuestStream ms_ro;
    gs_init(&ms_ro, &backing, FALSE);
    USHORT ro_cp = 0;
    void *np_ro = NULL;
    CHECK(pCreate(&ms_ro, CREATEPROP_READ, &k_fmtid_docsum, NULL, &ma, 0, NULL, &ro_cp, &np_ro) == ST_SUCCESS);
    CHECK(ro_cp == CP_WINUNICODE_NT && np_ro != NULL);

    PROPSPEC q_specs[6];
    memset(q_specs, 0, sizeof(q_specs));
    q_specs[0].ulKind = PRSPEC_LPWSTR; q_specs[0].lpwstr = (LPOLESTR)L"title"; // case-insensitive
    q_specs[1].ulKind = PRSPEC_PROPID; q_specs[1].propid = 7;
    q_specs[2].ulKind = PRSPEC_PROPID; q_specs[2].propid = PID_CODEPAGE_NT;
    q_specs[3].ulKind = PRSPEC_PROPID; q_specs[3].propid = PID_LOCALE_NT;
    q_specs[4].ulKind = PRSPEC_PROPID; q_specs[4].propid = 10;
    q_specs[5].ulKind = PRSPEC_PROPID; q_specs[5].propid = 404;

    PV24 q_vars[6];
    PROPID q_out_pids[6] = {0};
    INDIRECTPROPERTY_NT *q_pip = NULL;
    ULONG found = 0;
    CHECK(pQueryProps(np_ro, 6, q_specs, q_out_pids, &q_pip, q_vars, &found) == ST_SUCCESS);
    CHECK(found == 5);
    CHECK(q_out_pids[0] == 100 && q_out_pids[1] == 7 && q_out_pids[4] == 10);
    CHECK(q_vars[0].vt == VT_LPWSTR && wcscmp(q_vars[0].u.pwszVal, L"Hello Guest") == 0);
    CHECK(q_vars[1].vt == VT_UI4 && q_vars[1].u.ulVal == 0xCAFEBABEUL);
    CHECK(q_vars[2].vt == VT_I2 && q_vars[2].u.iVal == CP_WINUNICODE_NT);
    CHECK(q_vars[3].vt == VT_UI4 && q_vars[3].u.ulVal == 0x0409UL);
    CHECK(q_vars[4].vt == VT_STREAM && wcscmp(q_vars[4].u.pwszVal, L"prop10") == 0);
    CHECK(q_vars[5].vt == VT_EMPTY);
    CHECK(q_pip != NULL && q_pip[0].Index == 4 && q_pip[1].Index == MAXULONG_NT);
    ga_free(&ma, q_vars[0].u.pwszVal);
    ga_free(&ma, q_vars[4].u.pwszVal);
    CHECK(pRtlFreeHeap(GetProcessHeap(), 0, q_pip));

    // Read-only handle rejects all mutating operations.
    CHECK(pSetClsid(np_ro, &k_clsid_1) == ST_ACCESS_DENIED);
    CHECK(pSetNames(np_ro, 1, &bind_id, NULL) == ST_ACCESS_DENIED);
    CHECK(pSetProps(np_ro, 1, 2, q_specs, NULL, NULL, NULL) == ST_ACCESS_DENIED);
    CHECK(pClose(np_ro) == ST_SUCCESS);
    CHECK(pClose(np_ro) == ST_INVALID_HANDLE);

    // Add second section (UserDefinedProperties, UTF-8) to the same stream, then delete only it.
    GuestStream ms_ud;
    gs_init(&ms_ud, &backing, TRUE);
    USHORT ud_cp = CP_UTF8_NT;
    void *np_ud = NULL;
    CHECK(pCreate(&ms_ud, CREATEPROP_CREATEIF, &k_fmtid_userdef, NULL, &ma, 0, NULL, &ud_cp, &np_ud) == ST_SUCCESS);
    CHECK(ud_cp == CP_UTF8_NT);

    PROPSPEC ud_spec;
    ud_spec.ulKind = PRSPEC_LPWSTR;
    ud_spec.lpwstr = (LPOLESTR)L"CustomKey";
    PV24 ud_var;
    memset(&ud_var, 0, sizeof(ud_var));
    ud_var.vt = VT_LPSTR;
    ud_var.u.pszVal = (LPSTR)"ansi-ok";
    CHECK(pSetProps(np_ud, 1, 2, &ud_spec, NULL, NULL, &ud_var) == ST_SUCCESS);
    CHECK(pFlush(np_ud) == ST_SUCCESS);
    CHECK(pClose(np_ud) == ST_SUCCESS);

    GuestStream ms_del;
    gs_init(&ms_del, &backing, TRUE);
    void *np_del = (void *)1;
    CHECK(pCreate(&ms_del, CREATEPROP_DELETE, &k_fmtid_userdef, NULL, &ma, 0, NULL, NULL, &np_del) == ST_SUCCESS);
    CHECK(np_del == NULL);

    // UserDefinedProperties is gone, DocSummaryInformation survives.
    GuestStream ms_chk;
    gs_init(&ms_chk, &backing, FALSE);
    CHECK(pCreate(&ms_chk, CREATEPROP_READ, &k_fmtid_userdef, NULL, &ma, 0, NULL, &ro_cp, &np_ro) == ST_PROPSET_NOT_FOUND);
    CHECK(pCreate(&ms_chk, CREATEPROP_READ, &k_fmtid_docsum, NULL, &ma, 0, NULL, &ro_cp, &np_ro) == ST_SUCCESS);
    CHECK(pClose(np_ro) == ST_SUCCESS);

    // Negative checks: invalid flags, forged handle, reserved PID, corrupt stream, OOM rollback, alias rejection.
    CHECK(pCreate(&ms_del, 0x0080, &k_fmtid_docsum, NULL, &ma, 0, NULL, &ro_cp, &np_ro) == ST_INVALID_PARAMETER);
    CHECK(pCreate(&ms_del, CREATEPROP_CREATE, NULL, NULL, &ma, 0, NULL, &ro_cp, &np_ro) == ST_INVALID_PARAMETER);
    CHECK(pClose((void *)0xDEADBEEF) == ST_INVALID_HANDLE);
    CHECK(pFlush((void *)0xDEADBEEF) == ST_INVALID_HANDLE);

    // Allocator OOM rollback on 2nd name allocation.
    GuestAlloc ma_oom;
    ga_init(&ma_oom, 2, NULL);
    CHECK(pCreate(&ms_chk, CREATEPROP_READ, &k_fmtid_docsum, NULL, &ma_oom, 0, NULL, &ro_cp, &np_ro) == ST_SUCCESS);
    PROPID oom_ids[2] = {7, 100};
    LPWSTR oom_out[2] = {(LPWSTR)0x55, (LPWSTR)0x55};
    CHECK(pQueryNames(np_ro, 2, oom_ids, oom_out) == ST_INSUFFICIENT_RESOURCES);
    CHECK(ma_oom.allocs == 2 && ma_oom.frees == 1);
    CHECK(oom_out[0] == (LPWSTR)0x55 && oom_out[1] == (LPWSTR)0x55);
    CHECK(pClose(np_ro) == ST_SUCCESS);

    // Allocator aliasing rejection (no double free, scratch untouched).
    BYTE scratch[64];
    memset(scratch, 0xA5, sizeof(scratch));
    GuestAlloc ma_alias;
    ga_init(&ma_alias, 0, scratch);
    CHECK(pCreate(&ms_chk, CREATEPROP_READ, &k_fmtid_docsum, NULL, &ma_alias, 0, NULL, &ro_cp, &np_ro) == ST_SUCCESS);
    CHECK(pQueryNames(np_ro, 2, oom_ids, oom_out) == ST_INVALID_PARAMETER);
    CHECK(ma_alias.frees == 1 && scratch[0] == 0xA5 && scratch[63] == 0xA5);
    CHECK(pClose(np_ro) == ST_SUCCESS);

    // Corrupt stream buffer rejected.
    BYTE bad_bytes[32];
    memset(bad_bytes, 0, sizeof(bad_bytes));
    StreamBuf bad_buf = {bad_bytes, sizeof(bad_bytes), sizeof(bad_bytes)};
    GuestStream ms_bad;
    gs_init(&ms_bad, &bad_buf, FALSE);
    CHECK(pCreate(&ms_bad, CREATEPROP_READ, &k_fmtid_docsum, NULL, &ma, 0, NULL, &ro_cp, &np_ro) == ST_INTERNAL_DB_CORRUPTION);

    // Reserved PID rejected on write.
    GuestStream ms_rw;
    gs_init(&ms_rw, &backing, TRUE);
    CHECK(pCreate(&ms_rw, CREATEPROP_WRITE, &k_fmtid_docsum, NULL, &ma, 0, NULL, &ro_cp, &np_ro) == ST_SUCCESS);
    PROPID bad_pid = PID_DICTIONARY_NT;
    CHECK(pSetNames(np_ro, 1, &bad_pid, &bind_name) == ST_INVALID_PARAMETER);
    // Deleting property name via aposz = NULL succeeds.
    CHECK(pSetNames(np_ro, 1, &bind_id, NULL) == ST_SUCCESS);
    LPWSTR deleted_name = (LPWSTR)1;
    CHECK(pQueryNames(np_ro, 1, &bind_id, &deleted_name) == ST_SUCCESS && deleted_name == NULL);
    CHECK(pClose(np_ro) == ST_SUCCESS);

    if (backing.data) {
        HeapFree(GetProcessHeap(), 0, backing.data);
    }

    puts("PASS zero_propertysets");
    return 0;
}
