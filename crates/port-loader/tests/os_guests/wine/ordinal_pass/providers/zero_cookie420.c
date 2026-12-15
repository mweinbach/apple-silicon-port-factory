// Dynamic Win64 guest test for win32u!NtGdiInit2 cookie, region shared slots,
// GreEncodeUserModePointer RGNATTR decoding, live dirty edits, and metafile isolation.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#ifndef OBJ_METADC
#define OBJ_METADC 4u
#endif
#ifndef OBJ_REGION
#define OBJ_REGION 6u
#endif
#ifndef OBJ_METAFILE
#define OBJ_METAFILE 9u
#endif
#ifndef RGN_ERROR
#define RGN_ERROR 0
#endif
#ifndef NULLREGION
#define NULLREGION 1
#endif
#ifndef SIMPLEREGION
#define SIMPLEREGION 2
#endif
#ifndef COMPLEXREGION
#define COMPLEXREGION 3
#endif
#ifndef RGN_AND
#define RGN_AND 1
#endif
#ifndef RGN_OR
#define RGN_OR 2
#endif
#ifndef RGN_COPY
#define RGN_COPY 5
#endif
#ifndef ALTERNATE
#define ALTERNATE 1
#endif
#ifndef RDH_RECTANGLES
#define RDH_RECTANGLES 1u
#endif

#define ENTRY_FAILED ((LONG)0xc0000001)
#define PAGE_STRIDE 0x4000u
#define NTGDI_TYPE_MASK 0x7f0000u
#define NTGDI_OBJ_RGN 0x040000u
#define NTGDI_OBJ_METAFILE 0x260000u
#define NTGDI_OBJ_METADC 0x660000u
#define RGNATTR_VALID 0x10u
#define RGNATTR_DIRTY 0x20u
#define RGNATTR_CACHED 0x01u

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

typedef struct {
    uint64_t index;
    uint32_t owner;
    uint16_t unique;
    uint8_t  object_type;
    uint8_t  flags;
    uint64_t user;
} GdiEntry64;
_Static_assert(sizeof(GdiEntry64) == 24, "Win64 _ENTRY size");
_Static_assert(offsetof(GdiEntry64, owner) == 8, "_ENTRY.owner");
_Static_assert(offsetof(GdiEntry64, unique) == 12, "_ENTRY.unique");
_Static_assert(offsetof(GdiEntry64, object_type) == 14, "_ENTRY.object_type");
_Static_assert(offsetof(GdiEntry64, flags) == 15, "_ENTRY.flags");
_Static_assert(offsetof(GdiEntry64, user) == 16, "_ENTRY.user");

typedef struct {
    uint32_t flags;
    uint32_t complexity;
    RECT     rect;
} RgnAttr64;
_Static_assert(sizeof(RgnAttr64) == 24, "Win64 RGNATTR size");
_Static_assert(offsetof(RgnAttr64, complexity) == 4, "RGNATTR.complexity");
_Static_assert(offsetof(RgnAttr64, rect) == 8, "RGNATTR.rect");
_Static_assert(sizeof(RECT) == 16, "Win64 RECT size");

typedef struct {
    DWORD dwSize;
    DWORD iType;
    DWORD nCount;
    DWORD nRgnSize;
    RECT  rcBound;
} RgnDataHdr64;
_Static_assert(sizeof(RgnDataHdr64) == 32, "Win64 RGNDATAHEADER size");

typedef uint64_t  (WINAPI *NtGdiInit2Fn)(void);
typedef LONG      (WINAPI *NtGdiGetEntryFn)(UINT, void *);
typedef HGDIOBJ   (WINAPI *NtGdiCreateClientObjFn)(ULONG);
typedef BOOL      (WINAPI *NtGdiDeleteClientObjFn)(HGDIOBJ);
typedef BOOL      (WINAPI *NtGdiDeleteObjectAppFn)(HGDIOBJ);
typedef HRGN      (WINAPI *CreateRectRgnFn)(int, int, int, int);
typedef HRGN      (WINAPI *CreateRectRgnIndirectFn)(const RECT *);
typedef HRGN      (WINAPI *CreateEllipticRgnFn)(int, int, int, int);
typedef HRGN      (WINAPI *CreateRoundRectRgnFn)(int, int, int, int, int, int);
typedef HRGN      (WINAPI *CreatePolygonRgnFn)(const POINT *, int, int);
typedef HRGN      (WINAPI *ExtCreateRegionFn)(const void *, DWORD, const void *);
typedef BOOL      (WINAPI *SetRectRgnFn)(HRGN, int, int, int, int);
typedef int       (WINAPI *OffsetRgnFn)(HRGN, int, int);
typedef int       (WINAPI *CombineRgnFn)(HRGN, HRGN, HRGN, int);
typedef int       (WINAPI *GetRgnBoxFn)(HRGN, LPRECT);
typedef BOOL      (WINAPI *PtInRegionFn)(HRGN, int, int);
typedef BOOL      (WINAPI *RectInRegionFn)(HRGN, const RECT *);
typedef BOOL      (WINAPI *EqualRgnFn)(HRGN, HRGN);
typedef DWORD     (WINAPI *GetRegionDataFn)(HRGN, DWORD, void *);
typedef DWORD     (WINAPI *GetObjectTypeFn)(HGDIOBJ);
typedef BOOL      (WINAPI *DeleteObjectFn)(HGDIOBJ);
typedef HMETAFILE (WINAPI *SetMetaFileBitsExFn)(UINT, const BYTE *);
typedef UINT      (WINAPI *GetMetaFileBitsExFn)(HMETAFILE, UINT, void *);

typedef struct {
    NtGdiInit2Fn init2;
    uint64_t     cookie;
} CookieThreadCtx;

static DWORD WINAPI cookie_worker(LPVOID arg) {
    CookieThreadCtx *ctx = (CookieThreadCtx *)arg;
    ctx->cookie = ctx->init2();
    return 0;
}

static uint64_t encode_user_ptr(uint64_t ptr, uint64_t cookie) {
    unsigned r = (unsigned)(cookie & 63u);
    uint64_t x = ptr ^ cookie;
    return r ? ((x >> r) | (x << (64u - r))) : x;
}

static uint64_t decode_user_ptr(uint64_t encoded, uint64_t cookie) {
    unsigned r = (unsigned)(cookie & 63u);
    uint64_t unrot = r ? ((encoded << r) | (encoded >> (64u - r))) : encoded;
    return unrot ^ cookie;
}

static UINT handle_slot(HGDIOBJ h) {
    return (UINT)((uintptr_t)h & 0xffffu);
}

static UINT handle_full_index(HGDIOBJ h) {
    UINT v = (UINT)(uintptr_t)h;
    return (v & 0xffffu) | ((v >> 8) & 0xff0000u);
}

static int rect_eq(const RECT *rc, LONG l, LONG t, LONG r, LONG b) {
    return rc->left == l && rc->top == t && rc->right == r && rc->bottom == b;
}

static int attr_rect_eq(const volatile RgnAttr64 *a, LONG l, LONG t, LONG r, LONG b) {
    return a->rect.left == l && a->rect.top == t && a->rect.right == r && a->rect.bottom == b;
}

static void write_dirty_simple(volatile RgnAttr64 *a, LONG l, LONG t, LONG r, LONG b) {
    a->rect.left = l;
    a->rect.top = t;
    a->rect.right = r;
    a->rect.bottom = b;
    a->complexity = SIMPLEREGION;
    a->flags = RGNATTR_VALID | RGNATTR_DIRTY;
}

static int inspect_region_entry(
    NtGdiGetEntryFn pGetEntry,
    GetObjectTypeFn pGetObjectType,
    HRGN h,
    uint64_t cookie,
    DWORD expected_owner,
    GdiEntry64 *out_entry,
    volatile RgnAttr64 **out_attr
) {
    uintptr_t hv = (uintptr_t)h;
    if (!hv || (hv >> 32) != 0) return 0;
    if ((hv & NTGDI_TYPE_MASK) != NTGDI_OBJ_RGN) return 0;
    UINT gen = (UINT)((hv >> 24) & 0xffu);
    if (gen != 1u && gen != 2u) return 0;
    UINT slot = handle_slot(h);
    UINT full_idx = handle_full_index(h);
    if (slot == 0) return 0;
    if (pGetObjectType(h) != OBJ_REGION) return 0;

    BYTE raw[26];
    memset(raw, 0xcc, sizeof(raw));
    SetLastError(0x7711u);
    if (pGetEntry(full_idx, raw + 1) != 0 || GetLastError() != 0x7711u) return 0;
    if (raw[0] != 0xcc || raw[25] != 0xcc) return 0;

    GdiEntry64 e;
    memcpy(&e, raw + 1, sizeof(e));
    if (e.index != (0xff00000000000000ull | (uint64_t)full_idx)) return 0;
    if (e.owner != expected_owner) return 0;
    if (e.unique != (uint16_t)(hv >> 16)) return 0;
    if (e.object_type != 4u || e.flags != 0u || e.user == 0u) return 0;

    GdiEntry64 by_slot;
    memset(&by_slot, 0, sizeof(by_slot));
    if (pGetEntry(slot, &by_slot) != 0 || memcmp(&e, &by_slot, sizeof(e)) != 0) return 0;

    GdiEntry64 stale_gen;
    memset(&stale_gen, 0, sizeof(stale_gen));
    if (pGetEntry(full_idx ^ 0x30000u, &stale_gen) != 0 || memcmp(&e, &stale_gen, sizeof(e)) != 0) return 0;

    uint64_t decoded = decode_user_ptr(e.user, cookie);
    if (decoded == 0 || encode_user_ptr(decoded, cookie) != e.user) return 0;

    if (out_entry) *out_entry = e;
    if (out_attr) *out_attr = (volatile RgnAttr64 *)(uintptr_t)decoded;
    return 1;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE gdi  = LoadLibraryW(L"gdi32.dll");
    CHECK(w32u && gdi && is_port_builtin(w32u) && is_port_builtin(gdi));

    BIND(w32u, NtGdiInit2, NtGdiInit2Fn);
    BIND(w32u, NtGdiGetEntry, NtGdiGetEntryFn);
    BIND(w32u, NtGdiCreateClientObj, NtGdiCreateClientObjFn);
    BIND(w32u, NtGdiDeleteClientObj, NtGdiDeleteClientObjFn);
    BIND(w32u, NtGdiDeleteObjectApp, NtGdiDeleteObjectAppFn);
    BIND(w32u, NtGdiCreateRectRgn, CreateRectRgnFn);
    BIND(w32u, NtGdiSetRectRgn, SetRectRgnFn);
    BIND(w32u, NtGdiOffsetRgn, OffsetRgnFn);
    BIND(w32u, NtGdiCombineRgn, CombineRgnFn);
    BIND(w32u, NtGdiGetRgnBox, GetRgnBoxFn);
    BIND(w32u, NtGdiPtInRegion, PtInRegionFn);
    BIND(w32u, NtGdiRectInRegion, RectInRegionFn);
    BIND(w32u, NtGdiEqualRgn, EqualRgnFn);
    BIND(w32u, NtGdiGetRegionData, GetRegionDataFn);

    BIND(gdi, CreateRectRgn, CreateRectRgnFn);
    BIND(gdi, CreateRectRgnIndirect, CreateRectRgnIndirectFn);
    BIND(gdi, CreateEllipticRgn, CreateEllipticRgnFn);
    BIND(gdi, CreateRoundRectRgn, CreateRoundRectRgnFn);
    BIND(gdi, CreatePolygonRgn, CreatePolygonRgnFn);
    BIND(gdi, ExtCreateRegion, ExtCreateRegionFn);
    BIND(gdi, SetRectRgn, SetRectRgnFn);
    BIND(gdi, OffsetRgn, OffsetRgnFn);
    BIND(gdi, CombineRgn, CombineRgnFn);
    BIND(gdi, GetRgnBox, GetRgnBoxFn);
    BIND(gdi, PtInRegion, PtInRegionFn);
    BIND(gdi, RectInRegion, RectInRegionFn);
    BIND(gdi, EqualRgn, EqualRgnFn);
    BIND(gdi, GetRegionData, GetRegionDataFn);
    BIND(gdi, GetObjectType, GetObjectTypeFn);
    BIND(gdi, DeleteObject, DeleteObjectFn);
    BIND(gdi, SetMetaFileBitsEx, SetMetaFileBitsExFn);
    BIND(gdi, GetMetaFileBitsEx, GetMetaFileBitsExFn);

    const DWORD expected_owner = GetCurrentProcessId() & ~3u;

    // 1. Cookie stability (nonzero, repeatable, LastError-preserving, per-process across threads).
    SetLastError(0x13579u);
    uint64_t cookie = pNtGdiInit2();
    CHECK(cookie != 0 && GetLastError() == 0x13579u);
    for (int i = 0; i < 4; ++i) {
        SetLastError(0x24680u + (DWORD)i);
        CHECK(pNtGdiInit2() == cookie && GetLastError() == 0x24680u + (DWORD)i);
    }
    CookieThreadCtx tctx = { pNtGdiInit2, 0 };
    HANDLE th = CreateThread(NULL, 0, cookie_worker, &tctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 10000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(th));
    CHECK(tctx.cookie == cookie);

    // 2. Type/identity and RGNATTR decode across region creation APIs.
    CHECK(pNtGdiCreateClientObj(NTGDI_OBJ_RGN) == NULL);

    HRGN r_simple = pCreateRectRgn(10, 20, 50, 80);
    HRGN r_null   = pCreateRectRgn(5, 5, 5, 10);
    HRGN r_inv    = pCreateRectRgn(50, 80, 10, 20);
    HRGN r_nt     = pNtGdiCreateRectRgn(3, 4, 15, 16);
    RECT rc_ind   = { -12, -8, 18, 24 };
    HRGN r_ind    = pCreateRectRgnIndirect(&rc_ind);
    HRGN r_ell    = pCreateEllipticRgn(0, 0, 20, 20);
    HRGN r_rr     = pCreateRoundRectRgn(0, 0, 30, 30, 8, 8);
    POINT poly[3] = { { 0, 0 }, { 20, 0 }, { 10, 20 } };
    HRGN r_poly   = pCreatePolygonRgn(poly, 3, ALTERNATE);

    struct {
        RgnDataHdr64 hdr;
        RECT         rects[2];
    } ext_data;
    memset(&ext_data, 0, sizeof(ext_data));
    ext_data.hdr.dwSize = sizeof(RgnDataHdr64);
    ext_data.hdr.iType = RDH_RECTANGLES;
    ext_data.hdr.nCount = 2;
    ext_data.hdr.nRgnSize = 32;
    ext_data.hdr.rcBound.left = 0;
    ext_data.hdr.rcBound.top = 0;
    ext_data.hdr.rcBound.right = 15;
    ext_data.hdr.rcBound.bottom = 15;
    ext_data.rects[0].left = 0;  ext_data.rects[0].top = 0;
    ext_data.rects[0].right = 5; ext_data.rects[0].bottom = 5;
    ext_data.rects[1].left = 10; ext_data.rects[1].top = 10;
    ext_data.rects[1].right = 15; ext_data.rects[1].bottom = 15;
    HRGN r_ext = pExtCreateRegion(NULL, (DWORD)sizeof(ext_data), &ext_data);

    HRGN all_rgns[9] = { r_simple, r_null, r_inv, r_nt, r_ind, r_ell, r_rr, r_poly, r_ext };
    GdiEntry64 entries[9];
    volatile RgnAttr64 *attrs[9] = { 0 };
    memset(entries, 0, sizeof(entries));
    for (int i = 0; i < 9; ++i) {
        CHECK(all_rgns[i] != NULL);
        CHECK(inspect_region_entry(pNtGdiGetEntry, pGetObjectType, all_rgns[i], cookie, expected_owner, &entries[i], &attrs[i]));
        CHECK(attrs[i]->flags == RGNATTR_VALID);
        RECT box = { 0, 0, 0, 0 };
        int c = pGetRgnBox(all_rgns[i], &box);
        CHECK(c == NULLREGION || c == SIMPLEREGION || c == COMPLEXREGION);
        CHECK(attrs[i]->complexity == (uint32_t)c);
        CHECK(attr_rect_eq(attrs[i], box.left, box.top, box.right, box.bottom));
        for (int j = 0; j < i; ++j) {
            CHECK(all_rgns[i] != all_rgns[j]);
            CHECK(handle_slot(all_rgns[i]) != handle_slot(all_rgns[j]));
            CHECK(attrs[i] != attrs[j]);
        }
    }

    CHECK(attrs[0]->complexity == SIMPLEREGION && attr_rect_eq(attrs[0], 10, 20, 50, 80));
    CHECK(attrs[1]->complexity == NULLREGION   && attr_rect_eq(attrs[1], 0, 0, 0, 0));
    CHECK(attrs[2]->complexity == SIMPLEREGION && attr_rect_eq(attrs[2], 10, 20, 50, 80));
    CHECK(attrs[3]->complexity == SIMPLEREGION && attr_rect_eq(attrs[3], 3, 4, 15, 16));
    CHECK(attrs[4]->complexity == SIMPLEREGION && attr_rect_eq(attrs[4], -12, -8, 18, 24));
    CHECK(attrs[5]->complexity == COMPLEXREGION);
    CHECK(attrs[6]->complexity == COMPLEXREGION);
    CHECK(attrs[7]->complexity == COMPLEXREGION);
    CHECK(attrs[8]->complexity == COMPLEXREGION && attr_rect_eq(attrs[8], 0, 0, 15, 15));

    // NtGdiGetEntry boundary & guard-page checks on a region slot.
    GdiEntry64 probe_entry;
    memset(&probe_entry, 0x5a, sizeof(probe_entry));
    CHECK(pNtGdiGetEntry(0, &probe_entry) == ENTRY_FAILED);
    CHECK(((BYTE *)&probe_entry)[0] == 0x5a && ((BYTE *)&probe_entry)[23] == 0x5a);
    CHECK(pNtGdiGetEntry(handle_full_index(r_simple), NULL) == ENTRY_FAILED);
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    DWORD old_prot = 0;
    CHECK(pages != NULL && VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(pNtGdiGetEntry(handle_full_index(r_simple), pages + PAGE_STRIDE - 23) == ENTRY_FAILED);
    CHECK(pNtGdiGetEntry(handle_full_index(r_simple), pages + PAGE_STRIDE - 24) == 0);
    CHECK(memcmp(pages + PAGE_STRIDE - 24, &entries[0], sizeof(GdiEntry64)) == 0);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // Delete auxiliary creation-variety regions now; keep r_simple, r_null, r_nt, r_ext.
    CHECK(pDeleteObject(r_inv) && pDeleteObject(r_ind) && pDeleteObject(r_ell));
    CHECK(pDeleteObject(r_rr) && pDeleteObject(r_poly));

    // 3. Kernel -> User live updates (UpdateUserRgn 1ffa0).
    volatile RgnAttr64 *a_simple = attrs[0];
    volatile RgnAttr64 *a_null   = attrs[1];
    volatile RgnAttr64 *a_nt     = attrs[3];
    volatile RgnAttr64 *a_ext    = attrs[8];

    CHECK(pSetRectRgn(r_simple, 100, 200, 300, 400));
    CHECK(a_simple->flags == RGNATTR_VALID && a_simple->complexity == SIMPLEREGION);
    CHECK(attr_rect_eq(a_simple, 100, 200, 300, 400));

    CHECK(pOffsetRgn(r_simple, -50, 25) == SIMPLEREGION);
    CHECK(a_simple->flags == RGNATTR_VALID && a_simple->complexity == SIMPLEREGION);
    CHECK(attr_rect_eq(a_simple, 50, 225, 250, 425));

    CHECK(pNtGdiSetRectRgn(r_nt, 1, 2, 5, 6));
    CHECK(a_nt->flags == RGNATTR_VALID && a_nt->complexity == SIMPLEREGION);
    CHECK(attr_rect_eq(a_nt, 1, 2, 5, 6));

    CHECK(pNtGdiOffsetRgn(r_nt, 10, 20) == SIMPLEREGION);
    CHECK(a_nt->flags == RGNATTR_VALID && a_nt->complexity == SIMPLEREGION);
    CHECK(attr_rect_eq(a_nt, 11, 22, 15, 26));

    // CombineRgn -> complex, null, simple all update RGNATTR in place.
    CHECK(pCombineRgn(r_null, r_simple, r_nt, RGN_OR) == COMPLEXREGION);
    CHECK(a_null->flags == RGNATTR_VALID && a_null->complexity == COMPLEXREGION);
    CHECK(attr_rect_eq(a_null, 11, 22, 250, 425));

    CHECK(pNtGdiCombineRgn(r_null, r_simple, r_nt, RGN_AND) == NULLREGION);
    CHECK(a_null->flags == RGNATTR_VALID && a_null->complexity == NULLREGION);
    CHECK(attr_rect_eq(a_null, 0, 0, 0, 0));

    CHECK(pCombineRgn(r_null, r_nt, NULL, RGN_COPY) == SIMPLEREGION);
    CHECK(a_null->flags == RGNATTR_VALID && a_null->complexity == SIMPLEREGION);
    CHECK(attr_rect_eq(a_null, 11, 22, 15, 26));

    // Entry pointer stays stable across kernel mutations.
    volatile RgnAttr64 *a_simple_after = NULL;
    CHECK(inspect_region_entry(pNtGdiGetEntry, pGetObjectType, r_simple, cookie, expected_owner, NULL, &a_simple_after));
    CHECK(a_simple_after == a_simple);

    // 4. User -> Kernel dirty edits (RGNOBJAPI ctor 1eeed: (flags & 0x31) == 0x30).
    RECT rc = { 0, 0, 0, 0 };
    // 4a. Dirty simple edit consumed by GetRgnBox (including negative coords).
    write_dirty_simple(a_simple, -40, -30, 20, 10);
    CHECK(pGetRgnBox(r_simple, &rc) == SIMPLEREGION && rect_eq(&rc, -40, -30, 20, 10));
    CHECK((a_simple->flags & RGNATTR_DIRTY) == 0 && a_simple->flags == RGNATTR_VALID);
    CHECK(pPtInRegion(r_simple, -10, -10) && !pPtInRegion(r_simple, 25, 0));

    // 4b. Dirty simple edit on a complex region downgrades it cleanly to simple.
    CHECK(a_ext->complexity == COMPLEXREGION);
    write_dirty_simple(a_ext, 12, 34, 56, 78);
    CHECK(pNtGdiGetRgnBox(r_ext, &rc) == SIMPLEREGION && rect_eq(&rc, 12, 34, 56, 78));
    CHECK((a_ext->flags & RGNATTR_DIRTY) == 0 && a_ext->flags == RGNATTR_VALID);
    BYTE rgndata_buf[64];
    DWORD rgn_bytes = pGetRegionData(r_ext, sizeof(rgndata_buf), rgndata_buf);
    CHECK(rgn_bytes == sizeof(RgnDataHdr64) + sizeof(RECT));
    RgnDataHdr64 hdr;
    RECT first_rc;
    memcpy(&hdr, rgndata_buf, sizeof(hdr));
    memcpy(&first_rc, rgndata_buf + sizeof(hdr), sizeof(first_rc));
    CHECK(hdr.nCount == 1 && rect_eq(&hdr.rcBound, 12, 34, 56, 78) && rect_eq(&first_rc, 12, 34, 56, 78));

    // 4c. Dirty simple edits consumed first by PtInRegion, RectInRegion, EqualRgn, OffsetRgn, CombineRgn, GetRegionData.
    write_dirty_simple(a_simple, 100, 100, 140, 140);
    CHECK(pPtInRegion(r_simple, 120, 120) && !pPtInRegion(r_simple, 0, 0));
    CHECK((a_simple->flags & RGNATTR_DIRTY) == 0);
    CHECK(pGetRgnBox(r_simple, &rc) == SIMPLEREGION && rect_eq(&rc, 100, 100, 140, 140));

    write_dirty_simple(a_simple, 200, 210, 240, 260);
    RECT probe_in  = { 210, 220, 220, 230 };
    RECT probe_out = { 10, 10, 20, 20 };
    CHECK(pRectInRegion(r_simple, &probe_in) && !pRectInRegion(r_simple, &probe_out));
    CHECK((a_simple->flags & RGNATTR_DIRTY) == 0);

    HRGN r_ref = pCreateRectRgn(20, 30, 40, 50);
    CHECK(r_ref != NULL);
    write_dirty_simple(a_simple, 20, 30, 40, 50);
    CHECK(pEqualRgn(r_simple, r_ref));
    CHECK((a_simple->flags & RGNATTR_DIRTY) == 0);
    CHECK(pNtGdiEqualRgn(r_simple, r_ref));

    write_dirty_simple(a_simple, 10, 20, 30, 40);
    CHECK(pOffsetRgn(r_simple, 5, -5) == SIMPLEREGION);
    CHECK((a_simple->flags & RGNATTR_DIRTY) == 0 && a_simple->flags == RGNATTR_VALID);
    CHECK(attr_rect_eq(a_simple, 15, 15, 35, 35));
    CHECK(pGetRgnBox(r_simple, &rc) == SIMPLEREGION && rect_eq(&rc, 15, 15, 35, 35));

    write_dirty_simple(a_simple, 2, 4, 8, 12);
    CHECK(pCombineRgn(r_null, r_simple, NULL, RGN_COPY) == SIMPLEREGION);
    CHECK((a_simple->flags & RGNATTR_DIRTY) == 0);
    CHECK(pGetRgnBox(r_null, &rc) == SIMPLEREGION && rect_eq(&rc, 2, 4, 8, 12));
    CHECK(attr_rect_eq(a_null, 2, 4, 8, 12));

    write_dirty_simple(a_simple, 1, 3, 9, 11);
    rgn_bytes = pNtGdiGetRegionData(r_simple, sizeof(rgndata_buf), rgndata_buf);
    CHECK(rgn_bytes == sizeof(RgnDataHdr64) + sizeof(RECT));
    memcpy(&hdr, rgndata_buf, sizeof(hdr));
    CHECK((a_simple->flags & RGNATTR_DIRTY) == 0 && hdr.nCount == 1 && rect_eq(&hdr.rcBound, 1, 3, 9, 11));

    // 4d. Dirty null edit (complexity=1, flags=0x30) clears region to NULLREGION, ignoring stale rect.
    a_simple->rect.left = 123;
    a_simple->rect.top = 456;
    a_simple->rect.right = 789;
    a_simple->rect.bottom = 999;
    a_simple->complexity = NULLREGION;
    a_simple->flags = RGNATTR_VALID | RGNATTR_DIRTY;
    CHECK(pGetRgnBox(r_simple, &rc) == NULLREGION && rect_eq(&rc, 0, 0, 0, 0));
    CHECK((a_simple->flags & RGNATTR_DIRTY) == 0);
    CHECK(!pNtGdiPtInRegion(r_simple, 5, 5));
    CHECK(pGetRegionData(r_simple, sizeof(rgndata_buf), rgndata_buf) == sizeof(RgnDataHdr64));
    memcpy(&hdr, rgndata_buf, sizeof(hdr));
    CHECK(hdr.nCount == 0 && rect_eq(&hdr.rcBound, 0, 0, 0, 0));

    // Dirty edit followed by SetRectRgn clears dirty bit and publishes new rect.
    write_dirty_simple(a_simple, 9, 9, 19, 19);
    CHECK(pSetRectRgn(r_simple, 10, 20, 50, 80));
    CHECK(a_simple->flags == RGNATTR_VALID && a_simple->complexity == SIMPLEREGION);
    CHECK(attr_rect_eq(a_simple, 10, 20, 50, 80));

    // 4e. Non-consumed edits: clean write, bit 0x01 set (0x31), bit 0x10 clear (0x20), complexity=3.
    a_simple->rect.left = 99; a_simple->rect.top = 99;
    a_simple->rect.right = 199; a_simple->rect.bottom = 199;
    a_simple->flags = RGNATTR_VALID;
    CHECK(pGetRgnBox(r_simple, &rc) == SIMPLEREGION && rect_eq(&rc, 10, 20, 50, 80));

    a_simple->rect.left = 77; a_simple->rect.top = 77;
    a_simple->rect.right = 88; a_simple->rect.bottom = 88;
    a_simple->complexity = SIMPLEREGION;
    a_simple->flags = RGNATTR_VALID | RGNATTR_DIRTY | RGNATTR_CACHED;
    int c_cached = pGetRgnBox(r_simple, &rc);
    CHECK(c_cached == RGN_ERROR || (c_cached == SIMPLEREGION && rect_eq(&rc, 10, 20, 50, 80)));
    CHECK((a_simple->flags & RGNATTR_DIRTY) != 0);
    a_simple->flags = RGNATTR_VALID;
    CHECK(pGetRgnBox(r_simple, &rc) == SIMPLEREGION && rect_eq(&rc, 10, 20, 50, 80));

    a_simple->rect.left = 66; a_simple->rect.top = 66;
    a_simple->rect.right = 77; a_simple->rect.bottom = 77;
    a_simple->complexity = SIMPLEREGION;
    a_simple->flags = RGNATTR_DIRTY;
    int c_novalid = pGetRgnBox(r_simple, &rc);
    CHECK(c_novalid == RGN_ERROR || (c_novalid == SIMPLEREGION && rect_eq(&rc, 10, 20, 50, 80)));
    CHECK((a_simple->flags & RGNATTR_DIRTY) != 0);
    a_simple->flags = RGNATTR_VALID;
    CHECK(pGetRgnBox(r_simple, &rc) == SIMPLEREGION && rect_eq(&rc, 10, 20, 50, 80));

    a_simple->rect.left = 55; a_simple->rect.top = 55;
    a_simple->rect.right = 66; a_simple->rect.bottom = 66;
    a_simple->complexity = COMPLEXREGION;
    a_simple->flags = RGNATTR_VALID | RGNATTR_DIRTY;
    CHECK(pGetRgnBox(r_simple, &rc) == SIMPLEREGION && rect_eq(&rc, 10, 20, 50, 80));
    CHECK((a_simple->flags & RGNATTR_DIRTY) != 0);
    a_simple->flags = RGNATTR_VALID;
    CHECK(pOffsetRgn(r_simple, 0, 0) == SIMPLEREGION);
    CHECK(a_simple->flags == RGNATTR_VALID && a_simple->complexity == SIMPLEREGION);
    CHECK(attr_rect_eq(a_simple, 10, 20, 50, 80));

    // 5. No impact on classic metafiles / metafile DCs sharing client.rs slots.
    HGDIOBJ mf  = pNtGdiCreateClientObj(NTGDI_OBJ_METAFILE);
    HGDIOBJ mdc = pNtGdiCreateClientObj(NTGDI_OBJ_METADC);
    static const WORD eof_wmf[] = { 1, 9, 0x300, 12, 0, 0, 3, 0, 0, 3, 0, 0 };
    HMETAFILE backed = pSetMetaFileBitsEx(sizeof(eof_wmf), (const BYTE *)eof_wmf);
    CHECK(mf != NULL && mdc != NULL && backed != NULL);

    HGDIOBJ meta_objs[3] = { mf, mdc, (HGDIOBJ)backed };
    DWORD meta_types[3]  = { OBJ_METAFILE, OBJ_METADC, OBJ_METAFILE };
    UINT  meta_bits[3]   = { NTGDI_OBJ_METAFILE, NTGDI_OBJ_METADC, NTGDI_OBJ_METAFILE };
    for (int i = 0; i < 3; ++i) {
        CHECK(pGetObjectType(meta_objs[i]) == meta_types[i]);
        CHECK(((uintptr_t)meta_objs[i] & NTGDI_TYPE_MASK) == meta_bits[i]);
        CHECK(handle_slot(meta_objs[i]) != handle_slot(r_simple));
        CHECK(handle_slot(meta_objs[i]) != handle_slot(r_nt));
        GdiEntry64 me;
        UINT fidx = handle_full_index(meta_objs[i]);
        CHECK(pNtGdiGetEntry(fidx, &me) == 0);
        CHECK(me.index == (0xff00000000000000ull | (uint64_t)fidx));
        CHECK(me.owner == expected_owner);
        CHECK(me.unique == (uint16_t)((uintptr_t)meta_objs[i] >> 16));
        CHECK(me.object_type == 6u && me.flags == 0u && me.user == 0u);
    }

    BYTE wmf_out[sizeof(eof_wmf)];
    memset(wmf_out, 0, sizeof(wmf_out));
    CHECK(pGetMetaFileBitsEx(backed, 0, NULL) == sizeof(eof_wmf));
    CHECK(pGetMetaFileBitsEx(backed, sizeof(wmf_out), wmf_out) == sizeof(eof_wmf));
    CHECK(memcmp(wmf_out, eof_wmf, sizeof(eof_wmf)) == 0);

    // Cross-type deletion guards: DeleteObject rejects metafiles, NtGdiDeleteClientObj rejects regions.
    CHECK(!pDeleteObject(mf) && !pDeleteObject(mdc) && !pDeleteObject((HGDIOBJ)backed));
    CHECK(!pNtGdiDeleteClientObj(r_simple) && !pNtGdiDeleteClientObj(r_nt));
    CHECK(pGetObjectType(mf) == OBJ_METAFILE && pGetObjectType(mdc) == OBJ_METADC);
    CHECK(pGetObjectType(r_simple) == OBJ_REGION && pGetObjectType(r_nt) == OBJ_REGION);

    // 6. Deletion removes region entries cleanly without disturbing metafiles or surviving regions.
    UINT simple_slot = handle_slot(r_simple);
    UINT simple_fidx = handle_full_index(r_simple);
    CHECK(pDeleteObject(r_simple));
    CHECK(!pDeleteObject(r_simple));
    CHECK(pGetObjectType(r_simple) == 0);
    CHECK(pGetRgnBox(r_simple, &rc) == RGN_ERROR && !pPtInRegion(r_simple, 20, 30));
    CHECK(pNtGdiGetEntry(simple_fidx, &probe_entry) == ENTRY_FAILED);
    CHECK(pNtGdiGetEntry(simple_slot, &probe_entry) == ENTRY_FAILED);

    // Delete a region with dirty bit set via NtGdiDeleteObjectApp.
    UINT nt_slot = handle_slot(r_nt);
    UINT nt_fidx = handle_full_index(r_nt);
    write_dirty_simple(a_nt, 5, 6, 7, 8);
    CHECK(pNtGdiDeleteObjectApp(r_nt));
    CHECK(!pNtGdiDeleteObjectApp(r_nt));
    CHECK(pGetObjectType(r_nt) == 0);
    CHECK(pNtGdiGetEntry(nt_fidx, &probe_entry) == ENTRY_FAILED);
    CHECK(pNtGdiGetEntry(nt_slot, &probe_entry) == ENTRY_FAILED);

    // Metafiles and surviving regions remain completely intact after region deletions.
    for (int i = 0; i < 3; ++i) {
        GdiEntry64 me;
        CHECK(pNtGdiGetEntry(handle_slot(meta_objs[i]), &me) == 0);
        CHECK(me.object_type == 6u && me.user == 0u);
    }
    CHECK(pGetMetaFileBitsEx(backed, 0, NULL) == sizeof(eof_wmf));

    // Delete metafiles via NtGdiDeleteClientObj; surviving regions stay live and editable.
    for (int i = 0; i < 3; ++i) {
        UINT mslot = handle_slot(meta_objs[i]);
        CHECK(pNtGdiDeleteClientObj(meta_objs[i]));
        CHECK(!pNtGdiDeleteClientObj(meta_objs[i]));
        CHECK(pNtGdiGetEntry(mslot, &probe_entry) == ENTRY_FAILED);
    }
    CHECK(pGetMetaFileBitsEx(backed, 0, NULL) == 0);

    volatile RgnAttr64 *a_ext_live = NULL;
    CHECK(inspect_region_entry(pNtGdiGetEntry, pGetObjectType, r_ext, cookie, expected_owner, NULL, &a_ext_live));
    CHECK(a_ext_live == a_ext);
    write_dirty_simple(a_ext_live, 7, 8, 27, 28);
    CHECK(pGetRgnBox(r_ext, &rc) == SIMPLEREGION && rect_eq(&rc, 7, 8, 27, 28));
    CHECK(a_ext_live->flags == RGNATTR_VALID);

    // Post-deletion fresh region allocation and final cookie stability check.
    HRGN r_fresh = pCreateRectRgn(3, 6, 9, 12);
    CHECK(r_fresh != NULL);
    volatile RgnAttr64 *a_fresh = NULL;
    CHECK(inspect_region_entry(pNtGdiGetEntry, pGetObjectType, r_fresh, cookie, expected_owner, NULL, &a_fresh));
    CHECK(a_fresh->flags == RGNATTR_VALID && a_fresh->complexity == SIMPLEREGION);
    CHECK(attr_rect_eq(a_fresh, 3, 6, 9, 12));
    CHECK(pNtGdiInit2() == cookie);

    CHECK(pDeleteObject(r_fresh) && pDeleteObject(r_ext) && pDeleteObject(r_null) && pDeleteObject(r_ref));
    puts("PASS zero_cookie420");
    return 0;
}
