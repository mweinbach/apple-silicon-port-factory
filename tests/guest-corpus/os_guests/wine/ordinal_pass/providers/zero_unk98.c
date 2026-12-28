// Dynamic Win64 guest checks for MAPI32 / MAPISTUB utility and UNKOBJ exports:
//   #127 FtDivFtBogus@20
//   #156 UNKOBJ_ScAllocate@12
//   #157 UNKOBJ_ScAllocateMore@16
//   #158 UNKOBJ_Free@8
//   #159 UNKOBJ_FreeRows@8
//   #160 UNKOBJ_ScCOAllocate@12
//   #161 UNKOBJ_ScCOReallocate@12
//   #162 UNKOBJ_COFree@8
//   #163 UNKOBJ_ScSzFromIdsAlloc@20
//   #204 EncodeID@12
//   #205 FDecodeID@12
//   #206 CchOfEncoding@4
// Strictly guest-local; no external mail servers, network, or host paths.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#ifndef LOAD_LIBRARY_AS_DATAFILE
#define LOAD_LIBRARY_AS_DATAFILE 0x00000002u
#endif

#define MAPI_UNICODE_FLAG      0x80000000u
#define MAPI_E_INVALID_PARAM   ((HRESULT)0x80070057u)
#define MAPI_E_OOM             ((HRESULT)0x8007000Eu)

typedef ULONG   (WINAPI *cch_encoding_fn)(ULONG cb);
typedef ULONG   (WINAPI *cb_encoded_fn)(LPCSTR lpsz);
typedef void    (WINAPI *encode_id_fn)(const BYTE *lpb, ULONG cb, LPSTR lpsz);
typedef BOOL    (WINAPI *decode_id_fn)(LPCSTR lpsz, BYTE *lpb, ULONG *lpcb);
typedef UINT64  (WINAPI *ft_div_bogus_fn)(UINT64 ft1, UINT64 ft2, ULONG shift);

typedef HRESULT (WINAPI *mapi_alloc_fn)(ULONG cb, LPVOID *lppv);
typedef HRESULT (WINAPI *mapi_alloc_more_fn)(ULONG cb, LPVOID orig, LPVOID *lppv);
typedef ULONG   (WINAPI *mapi_free_fn)(LPVOID pv);

typedef HRESULT (WINAPI *unkobj_alloc_fn)(LPVOID unkobj, ULONG cb, LPVOID *lppv);
typedef HRESULT (WINAPI *unkobj_alloc_more_fn)(LPVOID unkobj, ULONG cb, LPVOID orig, LPVOID *lppv);
typedef void    (WINAPI *unkobj_free_fn)(LPVOID unkobj, LPVOID pv);
typedef void    (WINAPI *unkobj_free_rows_fn)(LPVOID unkobj, LPVOID rows);
typedef HRESULT (WINAPI *unkobj_co_alloc_fn)(LPVOID unkobj, ULONG cb, LPVOID *lppv);
typedef HRESULT (WINAPI *unkobj_co_realloc_fn)(LPVOID unkobj, ULONG cb, LPVOID *lppv);
typedef void    (WINAPI *unkobj_co_free_fn)(LPVOID unkobj, LPVOID pv);
typedef HRESULT (WINAPI *unkobj_sz_ids_fn)(LPVOID unkobj, ULONG ids, ULONG flags, ULONG cb, LPVOID *lppsz);

typedef HANDLE  (WINAPI *begin_res_fn)(LPCWSTR, BOOL);
typedef BOOL    (WINAPI *update_res_fn)(HANDLE, LPCWSTR, LPCWSTR, WORD, LPVOID, DWORD);
typedef BOOL    (WINAPI *end_res_fn)(HANDLE, BOOL);

typedef struct {
    LPVOID alloc;
    LPVOID alloc_more;
    LPVOID free;
    LPVOID malloc_obj;
    HINSTANCE hinst;
} GuestUnkInst;

typedef struct {
    uintptr_t vtbl;
    BYTE header[0x40];
    GuestUnkInst *punkinst;
    uintptr_t reserved;
    HANDLE h_heap;
} GuestUnkObj;

typedef struct {
    ULONG ulAdrEntryPad;
    ULONG cValues;
    LPVOID lpProps;
} GuestSRow;

_Static_assert(offsetof(GuestUnkObj, punkinst) == 0x48, "UNKOBJ.punkinst offset");
_Static_assert(offsetof(GuestUnkObj, h_heap) == 0x58, "UNKOBJ.hHeap offset");
_Static_assert(offsetof(GuestUnkInst, alloc) == 0x00, "UNKINST.alloc offset");
_Static_assert(offsetof(GuestUnkInst, alloc_more) == 0x08, "UNKINST.alloc_more offset");
_Static_assert(offsetof(GuestUnkInst, free) == 0x10, "UNKINST.free offset");
_Static_assert(offsetof(GuestUnkInst, hinst) == 0x20, "UNKINST.hInst offset");
_Static_assert(sizeof(GuestSRow) == 16, "SRow Win64 size");

static void wr16(BYTE *p, size_t off, WORD v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr32(BYTE *p, size_t off, DWORD v) {
    memcpy(p + off, &v, sizeof(v));
}

// Guest allocator callbacks for testing Win64 guest callback dispatch and
// revalidation.
static int g_alloc_calls = 0;
static int g_more_calls = 0;
static int g_free_calls = 0;
static LPVOID g_free_order[8];
static uintptr_t g_self_vtbl_seen = 0xFFFFFFFFu;
static GuestUnkInst *g_poison_inst = NULL;
static LPVOID g_poison_target = NULL;
static int g_poison_calls = 0;

static HRESULT WINAPI guest_alloc(ULONG cb, LPVOID *lppv) {
    g_alloc_calls++;
    if (!lppv) return MAPI_E_INVALID_PARAM;
    LPVOID p = HeapAlloc(GetProcessHeap(), 0, cb ? cb : 1);
    *lppv = p;
    return p ? S_OK : MAPI_E_OOM;
}

static HRESULT WINAPI guest_alloc_more(ULONG cb, LPVOID orig, LPVOID *lppv) {
    (void)orig;
    g_more_calls++;
    if (!lppv) return MAPI_E_INVALID_PARAM;
    LPVOID p = HeapAlloc(GetProcessHeap(), 0, cb ? cb : 1);
    *lppv = p;
    return p ? S_OK : MAPI_E_OOM;
}

static ULONG WINAPI guest_free_track(LPVOID pv) {
    if (g_free_calls < 8) {
        g_free_order[g_free_calls] = pv;
    }
    g_free_calls++;
    if (pv) {
        HeapFree(GetProcessHeap(), 0, pv);
    }
    return 0;
}

static ULONG WINAPI guest_self_free(LPVOID pv) {
    memcpy(&g_self_vtbl_seen, pv, sizeof(g_self_vtbl_seen));
    return 0;
}

static ULONG WINAPI guest_poison_free(LPVOID pv) {
    (void)pv;
    g_poison_calls++;
    if (g_poison_inst) {
        g_poison_inst->free = g_poison_target;
    }
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mapi = LoadLibraryA("mapi32.dll");
    HMODULE stub = LoadLibraryA("mapistub.dll");
    CHECK(k32 && mapi && stub);
    CHECK(is_port_builtin(k32) && is_port_builtin(mapi) && is_port_builtin(stub));

    // 1. Verify all 12 decorated names and ordinals in both mapi32 and mapistub.
    struct { WORD ord; const char *name; } slots[] = {
        { 127, "FtDivFtBogus@20" },
        { 156, "UNKOBJ_ScAllocate@12" },
        { 157, "UNKOBJ_ScAllocateMore@16" },
        { 158, "UNKOBJ_Free@8" },
        { 159, "UNKOBJ_FreeRows@8" },
        { 160, "UNKOBJ_ScCOAllocate@12" },
        { 161, "UNKOBJ_ScCOReallocate@12" },
        { 162, "UNKOBJ_COFree@8" },
        { 163, "UNKOBJ_ScSzFromIdsAlloc@20" },
        { 204, "EncodeID@12" },
        { 205, "FDecodeID@12" },
        { 206, "CchOfEncoding@4" },
    };
    for (size_t i = 0; i < sizeof(slots) / sizeof(slots[0]); i++) {
        void *m_name = (void *)GetProcAddress(mapi, slots[i].name);
        void *m_ord  = (void *)GetProcAddress(mapi, MAKEINTRESOURCEA(slots[i].ord));
        void *s_name = (void *)GetProcAddress(stub, slots[i].name);
        void *s_ord  = (void *)GetProcAddress(stub, MAKEINTRESOURCEA(slots[i].ord));
        CHECK(m_name && m_name == m_ord && s_name && s_name == s_ord);
    }

    ft_div_bogus_fn     pFtDiv      = (ft_div_bogus_fn)(void *)GetProcAddress(mapi, "FtDivFtBogus@20");
    unkobj_alloc_fn     pUnkAlloc   = (unkobj_alloc_fn)(void *)GetProcAddress(mapi, "UNKOBJ_ScAllocate@12");
    unkobj_alloc_more_fn pUnkMore   = (unkobj_alloc_more_fn)(void *)GetProcAddress(stub, "UNKOBJ_ScAllocateMore@16");
    unkobj_free_fn      pUnkFree    = (unkobj_free_fn)(void *)GetProcAddress(mapi, "UNKOBJ_Free@8");
    unkobj_free_rows_fn pUnkRows    = (unkobj_free_rows_fn)(void *)GetProcAddress(stub, "UNKOBJ_FreeRows@8");
    unkobj_co_alloc_fn  pCoAlloc    = (unkobj_co_alloc_fn)(void *)GetProcAddress(mapi, "UNKOBJ_ScCOAllocate@12");
    unkobj_co_realloc_fn pCoRealloc = (unkobj_co_realloc_fn)(void *)GetProcAddress(stub, "UNKOBJ_ScCOReallocate@12");
    unkobj_co_free_fn   pCoFree     = (unkobj_co_free_fn)(void *)GetProcAddress(mapi, "UNKOBJ_COFree@8");
    unkobj_sz_ids_fn    pSzIds      = (unkobj_sz_ids_fn)(void *)GetProcAddress(stub, "UNKOBJ_ScSzFromIdsAlloc@20");
    encode_id_fn        pEncodeID   = (encode_id_fn)(void *)GetProcAddress(mapi, "EncodeID@12");
    decode_id_fn        pDecodeID   = (decode_id_fn)(void *)GetProcAddress(stub, "FDecodeID@12");
    cch_encoding_fn     pCchEnc     = (cch_encoding_fn)(void *)GetProcAddress(mapi, "CchOfEncoding@4");
    cb_encoded_fn       pCbEnc      = (cb_encoded_fn)(void *)GetProcAddress(mapi, "CbOfEncoded@4");
    mapi_alloc_fn       pMapiAlloc  = (mapi_alloc_fn)(void *)GetProcAddress(mapi, "MAPIAllocateBuffer@8");
    mapi_alloc_more_fn  pMapiMore   = (mapi_alloc_more_fn)(void *)GetProcAddress(mapi, "MAPIAllocateMore@12");
    mapi_free_fn        pMapiFree   = (mapi_free_fn)(void *)GetProcAddress(mapi, "MAPIFreeBuffer@4");
    CHECK(pFtDiv && pUnkAlloc && pUnkMore && pUnkFree && pUnkRows);
    CHECK(pCoAlloc && pCoRealloc && pCoFree && pSzIds);
    CHECK(pEncodeID && pDecodeID && pCchEnc && pCbEnc);
    CHECK(pMapiAlloc && pMapiMore && pMapiFree);

    void *noaccess = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    CHECK(noaccess != NULL);

    // 2. CchOfEncoding@4, EncodeID@12, FDecodeID@12.
    CHECK(pCchEnc(0) == 2u);
    CHECK(pCchEnc(1) == 4u);
    CHECK(pCchEnc(2) == 5u);
    CHECK(pCchEnc(3) == 6u);
    CHECK(pCchEnc(45) == 63u);
    CHECK(pCchEnc(46) == 65u);

    BYTE zero_in[1] = { 0x00 };
    char enc_small[16];
    memset(enc_small, 0xAA, sizeof(enc_small));
    pEncodeID(zero_in, 1u, enc_small);
    CHECK(strcmp(enc_small, "!``") == 0);

    BYTE vec3[3] = { 0xFF, 0xAB, 0xCD };
    pEncodeID(vec3, 3u, enc_small);
    CHECK(strcmp(enc_small, "#_ZO-") == 0);

    // Round-trip boundary lengths with unaligned (+1) buffers and guard bytes.
    static const ULONG lens[] = { 0, 1, 2, 3, 4, 44, 45, 46, 90, 91, 256 };
    for (size_t li = 0; li < sizeof(lens) / sizeof(lens[0]); li++) {
        ULONG n = lens[li];
        BYTE src_raw[260];
        char enc_raw[512];
        BYTE dec_raw[260];
        BYTE cb_raw[8];
        memset(src_raw, 0x55, sizeof(src_raw));
        memset(enc_raw, 0xCC, sizeof(enc_raw));
        memset(dec_raw, 0xDD, sizeof(dec_raw));
        memset(cb_raw, 0xEE, sizeof(cb_raw));
        for (ULONG i = 0; i < n; i++) {
            src_raw[1 + i] = (BYTE)(i & 0xFFu);
        }
        ULONG cch = pCchEnc(n);
        CHECK(cch < sizeof(enc_raw) - 2);
        pEncodeID(src_raw + 1, n, enc_raw + 1);
        size_t slen = strlen(enc_raw + 1);
        CHECK(slen + 1 <= (size_t)cch);
        CHECK(pCbEnc(enc_raw + 1) >= n);

        ULONG *cb_unaligned = (ULONG *)(void *)(cb_raw + 1);
        BOOL ok = pDecodeID(enc_raw + 1, n ? (dec_raw + 1) : NULL, cb_unaligned);
        CHECK(ok == TRUE);
        ULONG got_cb = 0;
        memcpy(&got_cb, cb_unaligned, sizeof(got_cb));
        CHECK(got_cb == n);
        if (n > 0) {
            CHECK(memcmp(dec_raw + 1, src_raw + 1, n) == 0);
        }
        CHECK(dec_raw[0] == 0xDD && dec_raw[1 + n] == 0xDD);
    }

    // Overlapping in-place encode and decode.
    char overlap[64];
    memcpy(overlap, "MAPI-Overlap", 12);
    pEncodeID((const BYTE *)overlap, 12u, overlap);
    ULONG ov_cb = 0;
    CHECK(pDecodeID(overlap, (BYTE *)overlap, &ov_cb) == TRUE);
    CHECK(ov_cb == 12u && memcmp(overlap, "MAPI-Overlap", 12) == 0);

    // Invalid inputs and PAGE_NOACCESS buffers fail safely.
    BYTE untouched[8];
    memset(untouched, 0x77, sizeof(untouched));
    ULONG bad_cb = 99u;
    CHECK(pDecodeID("!\x7F`", untouched, &bad_cb) == FALSE && bad_cb == 0 && untouched[0] == 0x77);
    CHECK(pDecodeID("!\x01`", untouched, &bad_cb) == FALSE && bad_cb == 0);
    CHECK(pDecodeID("#AB", untouched, &bad_cb) == FALSE && bad_cb == 0);
    CHECK(pDecodeID("!``", (BYTE *)noaccess, &bad_cb) == FALSE && bad_cb == 0);
    CHECK(pDecodeID("!``", untouched, (ULONG *)noaccess) == FALSE);
    pEncodeID(vec3, 3u, (LPSTR)noaccess);

    // 3. FtDivFtBogus@20.
    const UINT64 recip_10m = UINT64_C(0xD6BF94D5E57A42BD);
    const UINT64 ticks = UINT64_C(10000) * UINT64_C(10000000);
    CHECK(pFtDiv(ticks, recip_10m, 23u) == UINT64_C(10000));
    CHECK(pFtDiv(ticks, recip_10m, 0xCAFEFF00u | 23u) == UINT64_C(10000));
    CHECK(pFtDiv(UINT64_MAX, UINT64_MAX, 1u) == UINT64_C(0x7FFFFFFFFFFFFFFF));
    CHECK(pFtDiv(UINT64_C(1) << 63, UINT64_C(1) << 33, 0u) == ((UINT64_C(1) << 32) | 1u));

    // 4. UNKOBJ_ScAllocate / ScAllocateMore / Free / FreeRows with builtin MAPI allocators.
    GuestUnkInst builtin_inst;
    memset(&builtin_inst, 0, sizeof(builtin_inst));
    builtin_inst.alloc = (LPVOID)(void *)pMapiAlloc;
    builtin_inst.alloc_more = (LPVOID)(void *)pMapiMore;
    builtin_inst.free = (LPVOID)(void *)pMapiFree;

    GuestUnkObj obj;
    memset(&obj, 0, sizeof(obj));
    obj.vtbl = 0xDEADBEEFu;
    obj.punkinst = &builtin_inst;

    LPVOID m_base = NULL, m_child = NULL, m_null_orig = NULL;
    CHECK(pUnkAlloc(&obj, 64u, &m_base) == S_OK && m_base != NULL);
    CHECK(pUnkMore(&obj, 32u, m_base, &m_child) == S_OK && m_child != NULL);
    CHECK(pUnkMore(&obj, 24u, NULL, &m_null_orig) == S_OK && m_null_orig != NULL);
    pUnkFree(&obj, m_base);
    pUnkFree(&obj, m_null_orig);
    pUnkFree(&obj, NULL);

    // 5. UNKOBJ_* with custom guest Win64 callbacks, self-free vtbl wipe,
    //    reverse-order FreeRows, and callback revalidation.
    GuestUnkInst guest_inst;
    memset(&guest_inst, 0, sizeof(guest_inst));
    guest_inst.alloc = (LPVOID)(void *)guest_alloc;
    guest_inst.alloc_more = (LPVOID)(void *)guest_alloc_more;
    guest_inst.free = (LPVOID)(void *)guest_free_track;
    obj.punkinst = &guest_inst;

    LPVOID g_a = NULL, g_b = NULL, g_c = NULL;
    CHECK(pUnkAlloc(&obj, 32u, &g_a) == S_OK && g_a != NULL && g_alloc_calls == 1);
    CHECK(pUnkMore(&obj, 16u, g_a, &g_b) == S_OK && g_b != NULL && g_more_calls == 1);
    CHECK(pUnkMore(&obj, 16u, NULL, &g_c) == S_OK && g_c != NULL && g_alloc_calls == 2);
    pUnkFree(&obj, g_c);
    CHECK(g_free_calls == 1 && g_free_order[0] == g_c);

    // Build an unaligned-safe 2-row SRowSet on the heap and free it via UNKOBJ_FreeRows.
    BYTE *rowset = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 8 + 2 * sizeof(GuestSRow));
    CHECK(rowset != NULL);
    wr32(rowset, 0, 2u);
    GuestSRow r0 = { 0, 1, g_a };
    GuestSRow r1 = { 0, 1, g_b };
    memcpy(rowset + 8, &r0, sizeof(r0));
    memcpy(rowset + 8 + sizeof(GuestSRow), &r1, sizeof(r1));
    g_free_calls = 0;
    pUnkRows(&obj, rowset);
    // Reverse order: row 1 (g_b), row 0 (g_a), then rowset itself.
    CHECK(g_free_calls == 3 && g_free_order[0] == g_b && g_free_order[1] == g_a && g_free_order[2] == rowset);

    // Self-free clears lpVtbl (+0x00) before invoking lpfFreeBuffer.
    guest_inst.free = (LPVOID)(void *)guest_self_free;
    obj.vtbl = 0x12345678u;
    g_self_vtbl_seen = 0xFFFFFFFFu;
    pUnkFree(&obj, &obj);
    CHECK(obj.vtbl == 0 && g_self_vtbl_seen == 0);

    // Callback revalidation in UNKOBJ_FreeRows stops when callback poisons inst.free
    // to non-executable stack data.
    BYTE stack_trap[16];
    memset(stack_trap, 0x90, sizeof(stack_trap));
    g_poison_inst = &guest_inst;
    g_poison_target = stack_trap;
    g_poison_calls = 0;
    guest_inst.free = (LPVOID)(void *)guest_poison_free;
    BYTE fake_rows[8 + 2 * sizeof(GuestSRow)];
    memset(fake_rows, 0, sizeof(fake_rows));
    wr32(fake_rows, 0, 2u);
    UINT64 d0 = 1, d1 = 2;
    GuestSRow fr0 = { 0, 1, &d0 };
    GuestSRow fr1 = { 0, 1, &d1 };
    memcpy(fake_rows + 8, &fr0, sizeof(fr0));
    memcpy(fake_rows + 8 + sizeof(GuestSRow), &fr1, sizeof(fr1));
    pUnkRows(&obj, fake_rows);
    CHECK(g_poison_calls == 1);

    // Non-executable callback rejected cleanly on UNKOBJ_ScAllocate.
    guest_inst.alloc = stack_trap;
    LPVOID bad_out = (LPVOID)(uintptr_t)0x1111;
    CHECK(pUnkAlloc(&obj, 16u, &bad_out) == MAPI_E_INVALID_PARAM && bad_out == NULL);
    CHECK(pUnkAlloc(&obj, 16u, (LPVOID *)noaccess) == MAPI_E_INVALID_PARAM);

    // 6. UNKOBJ_ScCOAllocate / ScCOReallocate / COFree.
    obj.h_heap = NULL;
    LPVOID co = (LPVOID)(uintptr_t)0x2222;
    CHECK(pCoAlloc(&obj, 0u, &co) == S_OK && co == NULL && obj.h_heap == NULL);
    CHECK(pCoAlloc(&obj, 16u, &co) == S_OK && co != NULL && obj.h_heap != NULL);
    memcpy(co, "0123456789ABCDEF", 16);
    CHECK(pCoRealloc(&obj, 48u, &co) == S_OK && co != NULL);
    CHECK(memcmp(co, "0123456789ABCDEF", 16) == 0);

    // Failed reallocate preserves *lppv.
    HANDLE saved_heap = obj.h_heap;
    LPVOID saved_co = co;
    obj.h_heap = (HANDLE)(uintptr_t)0xDEAD0000u;
    CHECK(pCoRealloc(&obj, 64u, &co) == MAPI_E_OOM && co == saved_co);
    obj.h_heap = saved_heap;
    pCoFree(&obj, co);

    // Custom private heap + NULL *lppv reallocate.
    HANDLE priv_heap = HeapCreate(0, 0, 0);
    CHECK(priv_heap != NULL);
    obj.h_heap = priv_heap;
    LPVOID co2 = NULL;
    CHECK(pCoRealloc(&obj, 32u, &co2) == S_OK && co2 != NULL);
    CHECK(HeapSize(priv_heap, 0, co2) == 32u);
    pCoFree(&obj, co2);
    CHECK(HeapDestroy(priv_heap) == TRUE);
    obj.h_heap = NULL;

    // 7. UNKOBJ_ScSzFromIdsAlloc@20 (5th Win64 stack argument) against a
    //    real guest-local RT_STRING resource DLL loaded as datafile.
    begin_res_fn  pBeginRes  = (begin_res_fn)(void *)GetProcAddress(k32, "BeginUpdateResourceW");
    update_res_fn pUpdateRes = (update_res_fn)(void *)GetProcAddress(k32, "UpdateResourceW");
    end_res_fn    pEndRes    = (end_res_fn)(void *)GetProcAddress(k32, "EndUpdateResourceW");
    CHECK(pBeginRes && pUpdateRes && pEndRes);

    WCHAR temp_dir[MAX_PATH], pe_path[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48 && GetTempFileNameW(temp_dir, L"u98", 0, pe_path));

    BYTE pe[1024];
    memset(pe, 0, sizeof(pe));
    pe[0] = 'M'; pe[1] = 'Z';
    wr32(pe, 60, 0x80u);
    BYTE *hdr = pe + 0x80;
    hdr[0] = 'P'; hdr[1] = 'E';
    wr16(hdr, 4, 0x8664u); wr16(hdr, 6, 1u);
    wr16(hdr, 20, 240u); wr16(hdr, 22, 0x2002u); wr16(hdr, 24, 0x020bu);
    wr32(hdr, 32, 512u); wr32(hdr, 56, 4096u); wr32(hdr, 60, 512u);
    wr32(hdr, 80, 8192u); wr32(hdr, 84, 512u); wr32(hdr, 132, 16u);
    BYTE *sec = hdr + 264;
    memcpy(sec, ".data", 5);
    wr32(sec, 8, 512u); wr32(sec, 12, 4096u);
    wr32(sec, 16, 512u); wr32(sec, 20, 512u); wr32(sec, 36, 0x40000040u);

    HANDLE fh = CreateFileW(pe_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD written = 0;
    CHECK(fh != INVALID_HANDLE_VALUE && WriteFile(fh, pe, sizeof(pe), &written, NULL) &&
          written == sizeof(pe) && CloseHandle(fh));

    // Build RT_STRING block 1 (IDs 0..=15): ID 3 = "Hello MAPI", ID 7 = L"Wide\x00E9Text".
    WORD str_block[128];
    memset(str_block, 0, sizeof(str_block));
    size_t pos = 0;
    for (int id = 0; id < 16; id++) {
        if (id == 3) {
            const WCHAR s3[] = L"Hello MAPI";
            size_t len = (sizeof(s3) / sizeof(WCHAR)) - 1;
            str_block[pos++] = (WORD)len;
            memcpy(&str_block[pos], s3, len * sizeof(WCHAR));
            pos += len;
        } else if (id == 7) {
            const WCHAR s7[] = { 'W', 'i', 'd', 'e', 0x00E9, 'T', 'e', 'x', 't' };
            size_t len = sizeof(s7) / sizeof(WCHAR);
            str_block[pos++] = (WORD)len;
            memcpy(&str_block[pos], s7, len * sizeof(WCHAR));
            pos += len;
        } else {
            str_block[pos++] = 0;
        }
    }

    HANDLE upd = pBeginRes(pe_path, TRUE);
    CHECK(upd != NULL);
    CHECK(pUpdateRes(upd, MAKEINTRESOURCEW(6), MAKEINTRESOURCEW(1), 0x0409u,
                     str_block, (DWORD)(pos * sizeof(WORD))) == TRUE);
    CHECK(pEndRes(upd, FALSE) == TRUE);

    HMODULE rmod = LoadLibraryExW(pe_path, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(rmod != NULL);

    builtin_inst.hinst = rmod;
    obj.punkinst = &builtin_inst;

    LPVOID sz_ansi = NULL;
    CHECK(pSzIds(&obj, 3u, 0u, 32u, &sz_ansi) == S_OK && sz_ansi != NULL);
    CHECK(strcmp((const char *)sz_ansi, "Hello MAPI") == 0);
    pUnkFree(&obj, sz_ansi);

    LPVOID sz_wide = NULL;
    const WCHAR exp_wide[] = { 'W', 'i', 'd', 'e', 0x00E9, 'T', 'e', 'x', 't', 0 };
    CHECK(pSzIds(&obj, 7u, MAPI_UNICODE_FLAG, 64u, &sz_wide) == S_OK && sz_wide != NULL);
    CHECK(wcscmp((const WCHAR *)sz_wide, exp_wide) == 0);
    pUnkFree(&obj, sz_wide);

    // Small Unicode byte budget truncates cleanly to (cb/2 - 1) WCHARs + NUL.
    LPVOID sz_trunc = NULL;
    CHECK(pSzIds(&obj, 3u, MAPI_UNICODE_FLAG, 8u, &sz_trunc) == S_OK && sz_trunc != NULL);
    CHECK(wcscmp((const WCHAR *)sz_trunc, L"Hel") == 0);
    pUnkFree(&obj, sz_trunc);

    // Missing resource ID yields empty string + S_OK.
    LPVOID sz_miss = NULL;
    CHECK(pSzIds(&obj, 12u, 0u, 16u, &sz_miss) == S_OK && sz_miss != NULL);
    CHECK(((const char *)sz_miss)[0] == '\0');
    pUnkFree(&obj, sz_miss);

    // Zero / undersized byte budgets fail with MAPI_E_INVALID_PARAMETER.
    LPVOID sz_bad = (LPVOID)(uintptr_t)0x3333;
    CHECK(pSzIds(&obj, 3u, 0u, 0u, &sz_bad) == MAPI_E_INVALID_PARAM && sz_bad == NULL);
    sz_bad = (LPVOID)(uintptr_t)0x4444;
    CHECK(pSzIds(&obj, 3u, MAPI_UNICODE_FLAG, 1u, &sz_bad) == MAPI_E_INVALID_PARAM && sz_bad == NULL);
    CHECK(pSzIds(&obj, 3u, 0u, 16u, (LPVOID *)noaccess) == MAPI_E_INVALID_PARAM);

    CHECK(FreeLibrary(rmod) == TRUE);
    CHECK(DeleteFileW(pe_path) == TRUE);
    CHECK(VirtualFree(noaccess, 0, MEM_RELEASE) == TRUE);

    puts("PASS zero_unk98");
    return 0;
}
