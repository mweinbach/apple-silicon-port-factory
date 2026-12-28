// Dynamic Win64 guest test for mf.dll!MFCreateCacheManager
// (mfnetsrc.dll RVA 0x1e2b0, manager vt 0x12c128, IPropertyStore vt 0x12c0d0,
// LoadEntries 0x1be74).
//
// Exercises:
//   - Dynamic resolution from mf.dll, NULL / guard-page / file: / credential URL checks
//   - Real guest WinINet cache entry creation & verified binary playlist + entry readback
//   - URL normalization (http://host:port/path?q#frag -> mms://host/path)
//   - Unaligned output pointer handling, unknown seq (E_INVALIDARG), missing entry
//     cache label (MF_E_NET_NOCACHE), corrupt magic & incomplete flags (S_FALSE)
//   - Non-destructive slots 7..9: preserve E_INVALIDARG / E_FAIL validation, reject
//     applicable cache deletions with E_NOTIMPL, and verify original cache remains
//   - Canonical dual-interface COM identity (manager + IPropertyStore at +8)
//   - IPropertyStore GetCount/GetAt/GetValue/SetValue/Commit + re-entrant VT_UNKNOWN
//     AddRef/GetValue + self-cycle rejection
//   - Shutdown and clean release + WinINet test-entry cleanup.

#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((mod), #name);    \
    CHECK(p##name != NULL)

#define HR_OK                       ((HRESULT)0x00000000L)
#define HR_FALSE                    ((HRESULT)0x00000001L)
#define HR_NOTIMPL                  ((HRESULT)0x80004001L)
#define HR_NOINTERFACE              ((HRESULT)0x80004002L)
#define HR_POINTER                  ((HRESULT)0x80004003L)
#define HR_FAIL                     ((HRESULT)0x80004005L)
#define HR_INVALIDARG               ((HRESULT)0x80070057L)
#define HR_MF_PROPERTY_NOT_FOUND    ((HRESULT)0xC00D36BFL)
#define HR_MF_NET_NOCACHE           ((HRESULT)0xC00D4271L)

#define NORMAL_CACHE_ENTRY_VAL      0x00000001u
#define PLAYLIST_FLAG_COMPLETE_VAL  0x00000010u
#define ENTRY_FLAG_COMPLETE_VAL     0x00000002u
#define ENTRY_FLAG_HAS_GUID_VAL     0x00000008u

#define VT_UNKNOWN_VAL              13u
#define VT_UI4_VAL                  19u
#define VT_LPWSTR_VAL               31u

typedef struct {
    GUID  fmtid;
    DWORD pid;
} GuestPropKey;

typedef struct {
    uint16_t vt;
    uint16_t w1;
    uint16_t w2;
    uint16_t w3;
    uint64_t a;
    uint64_t b;
} GuestPropVar;

typedef char assert_pkey_size[sizeof(GuestPropKey) == 20 ? 1 : -1];
typedef char assert_pvar_size[sizeof(GuestPropVar) == 24 ? 1 : -1];

typedef HRESULT (WINAPI *PFN_MFCreateCacheManager)(LPCWSTR, void **);
typedef BOOL (WINAPI *PFN_CreateUrlCacheEntryW)(LPCWSTR, DWORD, LPCWSTR, LPWSTR, DWORD);
typedef BOOL (WINAPI *PFN_CommitUrlCacheEntryW)(
    LPCWSTR, LPCWSTR, FILETIME, FILETIME, DWORD, LPWSTR, DWORD, LPCWSTR, LPCWSTR);
typedef BOOL (WINAPI *PFN_DeleteUrlCacheEntryW)(LPCWSTR);
typedef HRESULT (WINAPI *PFN_PropVariantClear)(void *);

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetCacheLocation)(void *, LPCWSTR *);
    HRESULT (WINAPI *GetCacheEntryCount)(void *, DWORD *);
    HRESULT (WINAPI *GetCacheEntryGuid)(void *, DWORD, LPCWSTR *);
    HRESULT (WINAPI *GetCacheEntryLocation)(void *, DWORD, LPCWSTR *);
    HRESULT (WINAPI *DeleteCacheEntry)(void *, DWORD);
    HRESULT (WINAPI *DeleteAllCacheEntries)(void *);
    HRESULT (WINAPI *DeletePlaylistCache)(void *);
    HRESULT (WINAPI *Shutdown)(void *);
} CacheMgrVtbl;

typedef struct {
    const CacheMgrVtbl *lpVtbl;
} CacheMgr;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetCount)(void *, DWORD *);
    HRESULT (WINAPI *GetAt)(void *, DWORD, GuestPropKey *);
    HRESULT (WINAPI *GetValue)(void *, const GuestPropKey *, GuestPropVar *);
    HRESULT (WINAPI *SetValue)(void *, const GuestPropKey *, const GuestPropVar *);
    HRESULT (WINAPI *Commit)(void *);
} PropStoreVtbl;

typedef struct {
    const PropStoreVtbl *lpVtbl;
} PropStore;

static const GUID kIidUnknown = {
    0x00000000, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID kIidPropStore = {
    0x886d8eeb, 0x8cf2, 0x4446, {0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99}
};
static const GUID kTestFmtId = {
    0x22222222, 0x3333, 0x4444, {0x55, 0x55, 0x66, 0x66, 0x77, 0x77, 0x88, 0x88}
};

static const uint8_t kPlaylistMagic[16] = {
    0x88, 0x99, 0xea, 0x28, 0x69, 0x5f, 0x7f, 0x4e,
    0x9f, 0xee, 0x3c, 0x81, 0x52, 0x4a, 0xbc, 0x00
};

static void put_u32_le(uint8_t *dst, uint32_t v) {
    dst[0] = (uint8_t)(v & 0xffu);
    dst[1] = (uint8_t)((v >> 8) & 0xffu);
    dst[2] = (uint8_t)((v >> 16) & 0xffu);
    dst[3] = (uint8_t)((v >> 24) & 0xffu);
}

static BOOL commit_cache_blob(
    PFN_CreateUrlCacheEntryW create_fn,
    PFN_CommitUrlCacheEntryW commit_fn,
    LPCWSTR url,
    LPCWSTR ext,
    const uint8_t *data,
    DWORD len,
    WCHAR out_local[MAX_PATH]
) {
    FILETIME zero_ft = {0, 0};
    DWORD written = 0;
    HANDLE h;
    if (!create_fn(url, len, ext, out_local, 0)) return FALSE;
    h = CreateFileW(out_local, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    if (len > 0 && (!WriteFile(h, data, len, &written, NULL) || written != len)) {
        CloseHandle(h);
        return FALSE;
    }
    CloseHandle(h);
    return commit_fn(url, out_local, zero_ft, zero_ft, NORMAL_CACHE_ENTRY_VAL, NULL, 0, ext, NULL);
}

typedef struct {
    const void *lpVtbl;
    LONG refs;
    PropStore *ps;
    int reentered;
    DWORD seen_count;
} ReentrantUnk;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(ReentrantUnk *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(ReentrantUnk *);
    ULONG   (WINAPI *Release)(ReentrantUnk *);
} ReentrantUnkVtbl;

static HRESULT WINAPI ru_qi(ReentrantUnk *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0) {
        self->refs++;
        *ppv = self;
        return HR_OK;
    }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static ULONG WINAPI ru_add_ref(ReentrantUnk *self) {
    ULONG next = (ULONG)(++self->refs);
    if (self->ps && !self->reentered) {
        DWORD c = 0;
        self->reentered = 1;
        if (self->ps->lpVtbl->GetCount(self->ps, &c) == HR_OK) {
            self->seen_count = c;
        }
    }
    return next;
}

static ULONG WINAPI ru_release(ReentrantUnk *self) {
    return (ULONG)(--self->refs);
}

static const ReentrantUnkVtbl kRuVtbl = { ru_qi, ru_add_ref, ru_release };

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll");
    HMODULE wininet = LoadLibraryW(L"wininet.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(mf && wininet && ole32);

    BIND(mf, PFN_MFCreateCacheManager, MFCreateCacheManager);
    BIND(wininet, PFN_CreateUrlCacheEntryW, CreateUrlCacheEntryW);
    BIND(wininet, PFN_CommitUrlCacheEntryW, CommitUrlCacheEntryW);
    BIND(wininet, PFN_DeleteUrlCacheEntryW, DeleteUrlCacheEntryW);
    BIND(ole32, PFN_PropVariantClear, PropVariantClear);

    // 1. Parameter & security validation (null, guard page, file:, credentials).
    void *guard = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    CHECK(guard != NULL);
    CacheMgr *mgr = NULL;
    CHECK(pMFCreateCacheManager(L"http://guest440.local/none.wvx", NULL) == HR_POINTER);
    CHECK(pMFCreateCacheManager(L"http://guest440.local/none.wvx", (void **)guard) == HR_POINTER);
    CHECK(pMFCreateCacheManager((LPCWSTR)guard, (void **)&mgr) == HR_POINTER);
    CHECK(mgr == NULL);
    CHECK(pMFCreateCacheManager(NULL, (void **)&mgr) == HR_INVALIDARG);
    CHECK(pMFCreateCacheManager(L"file:///C:/temp/a.wvx", (void **)&mgr) == HR_INVALIDARG);
    CHECK(pMFCreateCacheManager(L"http://user:pw@guest440.local/a.wvx", (void **)&mgr) == HR_INVALIDARG);

    // 2. Cache miss -> S_FALSE with 0 entries and empty cache location.
    CHECK(pMFCreateCacheManager(L"http://guest440.local/missing.wvx", (void **)&mgr) == HR_FALSE);
    CHECK(mgr != NULL);
    LPCWSTR loc = NULL;
    DWORD count = 99;
    CHECK(mgr->lpVtbl->GetCacheLocation(mgr, &loc) == HR_OK);
    CHECK(loc != NULL && loc[0] == 0);
    CHECK(mgr->lpVtbl->GetCacheEntryCount(mgr, &count) == HR_OK);
    CHECK(count == 0);
    CHECK(mgr->lpVtbl->Release(mgr) == 0);
    mgr = NULL;

    // 3. Commit real guest WinINet entry files + verified binary playlist file.
    static const uint8_t hash1[20] = {
        0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xa9,
        0xba, 0xcb, 0xdc, 0xed, 0xfe, 0x0f, 0x11, 0x22, 0x33, 0x44
    };
    static const uint8_t hash2[20] = {
        0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01, 0x23, 0x45, 0x67,
        0x89, 0xab, 0xcd, 0xef, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60
    };
    LPCWSTR kEntryUrl1 = L"mms://102132435465768798a9bacbdcedfe0f11223344";
    LPCWSTR kEntryUrl2 = L"mms://aabbccddeeff0123456789abcdef102030405060";
    LPCWSTR kPlaylistUrl = L"mms://guest440.local/media/demo.wvx";
    static const uint8_t kPayload1[] = "GUEST_PLAYLIST440_MEDIA_ONE";
    static const uint8_t kPayload2[] = "GUEST_PLAYLIST440_MEDIA_TWO";

    WCHAR entry_local1[MAX_PATH] = {0};
    WCHAR entry_local2[MAX_PATH] = {0};
    WCHAR playlist_local[MAX_PATH] = {0};
    CHECK(commit_cache_blob(pCreateUrlCacheEntryW, pCommitUrlCacheEntryW,
                            kEntryUrl1, L"asf", kPayload1, sizeof(kPayload1) - 1, entry_local1));
    CHECK(commit_cache_blob(pCreateUrlCacheEntryW, pCommitUrlCacheEntryW,
                            kEntryUrl2, L"asf", kPayload2, sizeof(kPayload2) - 1, entry_local2));

    // Build 28-byte header + 8-byte UTF-16LE "http" + 2 * 28-byte entries = 92 bytes.
    uint8_t playlist_blob[28 + 8 + 28 * 2];
    memset(playlist_blob, 0, sizeof(playlist_blob));
    put_u32_le(playlist_blob + 0, 28 + 8);
    memcpy(playlist_blob + 4, kPlaylistMagic, 16);
    put_u32_le(playlist_blob + 20, PLAYLIST_FLAG_COMPLETE_VAL);
    put_u32_le(playlist_blob + 24, 2);
    playlist_blob[28] = 'h'; playlist_blob[30] = 't';
    playlist_blob[32] = 't'; playlist_blob[34] = 'p';
    // Entry 1
    put_u32_le(playlist_blob + 36, 1);
    put_u32_le(playlist_blob + 40, ENTRY_FLAG_COMPLETE_VAL | ENTRY_FLAG_HAS_GUID_VAL);
    memcpy(playlist_blob + 44, hash1, 20);
    // Entry 2
    put_u32_le(playlist_blob + 64, 2);
    put_u32_le(playlist_blob + 68, ENTRY_FLAG_COMPLETE_VAL | ENTRY_FLAG_HAS_GUID_VAL);
    memcpy(playlist_blob + 72, hash2, 20);

    CHECK(commit_cache_blob(pCreateUrlCacheEntryW, pCommitUrlCacheEntryW,
                            kPlaylistUrl, L"wvx", playlist_blob, sizeof(playlist_blob), playlist_local));

    // 4. Open via HTTP URL with port/query/fragment -> must resolve real WinINet playlist.
    CHECK(pMFCreateCacheManager(L"http://guest440.local:8080/media/demo.wvx?id=7#frag",
                                (void **)&mgr) == HR_OK);
    CHECK(mgr != NULL);

    // Unaligned output slot check on GetCacheLocation.
    uint8_t unaligned_buf[24];
    memset(unaligned_buf, 0, sizeof(unaligned_buf));
    LPCWSTR *unaligned_loc = (LPCWSTR *)(unaligned_buf + 1);
    CHECK(mgr->lpVtbl->GetCacheLocation(mgr, unaligned_loc) == HR_OK);
    LPCWSTR read_loc = NULL;
    memcpy(&read_loc, unaligned_loc, sizeof(read_loc));
    CHECK(read_loc != NULL && wcscmp(read_loc, playlist_local) == 0);

    CHECK(mgr->lpVtbl->GetCacheEntryCount(mgr, &count) == HR_OK);
    CHECK(count == 2);

    // Readback entry 1 GUID + local file path + actual file bytes.
    LPCWSTR g1 = NULL, l1 = NULL, g2 = NULL, l2 = NULL;
    CHECK(mgr->lpVtbl->GetCacheEntryGuid(mgr, 1, &g1) == HR_OK);
    CHECK(g1 != NULL && wcscmp(g1, kEntryUrl1) == 0);
    CHECK(mgr->lpVtbl->GetCacheEntryLocation(mgr, 1, &l1) == HR_OK);
    CHECK(l1 != NULL && wcscmp(l1, entry_local1) == 0);

    HANDLE fh = CreateFileW(l1, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, OPEN_EXISTING, 0, NULL);
    CHECK(fh != INVALID_HANDLE_VALUE);
    uint8_t file_buf[64];
    DWORD got = 0;
    CHECK(ReadFile(fh, file_buf, sizeof(kPayload1) - 1, &got, NULL));
    CloseHandle(fh);
    CHECK(got == sizeof(kPayload1) - 1 && memcmp(file_buf, kPayload1, got) == 0);

    // Non-destructive slots 7..9: preserve E_INVALIDARG / E_FAIL and reject deletion.
    CHECK(mgr->lpVtbl->DeleteCacheEntry(mgr, 99) == HR_INVALIDARG);
    CHECK(mgr->lpVtbl->DeleteCacheEntry(mgr, 2) == HR_FAIL);
    CHECK(mgr->lpVtbl->DeleteCacheEntry(mgr, 1) == HR_NOTIMPL);

    // Readback entry 2 & reject unknown seq.
    CHECK(mgr->lpVtbl->GetCacheEntryGuid(mgr, 2, &g2) == HR_OK);
    CHECK(g2 != NULL && wcscmp(g2, kEntryUrl2) == 0);
    CHECK(mgr->lpVtbl->GetCacheEntryLocation(mgr, 2, &l2) == HR_OK);
    CHECK(l2 != NULL && wcscmp(l2, entry_local2) == 0);
    LPCWSTR bad_out = NULL;
    CHECK(mgr->lpVtbl->GetCacheEntryLocation(mgr, 99, &bad_out) == HR_INVALIDARG);

    CHECK(mgr->lpVtbl->DeleteCacheEntry(mgr, 2) == HR_NOTIMPL);
    CHECK(mgr->lpVtbl->DeleteAllCacheEntries(mgr) == HR_NOTIMPL);
    CHECK(mgr->lpVtbl->DeletePlaylistCache(mgr) == HR_NOTIMPL);

    // Verify original guest WinINet playlist and entry caches remain intact.
    LPCWSTR loc_after = NULL, l1_after = NULL, l2_after = NULL;
    CHECK(mgr->lpVtbl->GetCacheLocation(mgr, &loc_after) == HR_OK);
    CHECK(loc_after != NULL && wcscmp(loc_after, playlist_local) == 0);
    CHECK(mgr->lpVtbl->GetCacheEntryCount(mgr, &count) == HR_OK && count == 2);
    CHECK(mgr->lpVtbl->GetCacheEntryLocation(mgr, 1, &l1_after) == HR_OK);
    CHECK(l1_after != NULL && wcscmp(l1_after, entry_local1) == 0);
    CHECK(mgr->lpVtbl->GetCacheEntryLocation(mgr, 2, &l2_after) == HR_OK);
    CHECK(l2_after != NULL && wcscmp(l2_after, entry_local2) == 0);

    CacheMgr *mgr2 = NULL;
    LPCWSTR loc2 = NULL, l1_fresh = NULL, l2_fresh = NULL;
    DWORD count2 = 0;
    CHECK(pMFCreateCacheManager(L"http://guest440.local:8080/media/demo.wvx?id=7#frag",
                                (void **)&mgr2) == HR_OK);
    CHECK(mgr2 != NULL);
    CHECK(mgr2->lpVtbl->GetCacheLocation(mgr2, &loc2) == HR_OK);
    CHECK(loc2 != NULL && wcscmp(loc2, playlist_local) == 0);
    CHECK(mgr2->lpVtbl->GetCacheEntryCount(mgr2, &count2) == HR_OK && count2 == 2);
    CHECK(mgr2->lpVtbl->GetCacheEntryLocation(mgr2, 1, &l1_fresh) == HR_OK);
    CHECK(l1_fresh != NULL && wcscmp(l1_fresh, entry_local1) == 0);
    CHECK(mgr2->lpVtbl->GetCacheEntryLocation(mgr2, 2, &l2_fresh) == HR_OK);
    CHECK(l2_fresh != NULL && wcscmp(l2_fresh, entry_local2) == 0);

    fh = CreateFileW(l1_fresh, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                     NULL, OPEN_EXISTING, 0, NULL);
    CHECK(fh != INVALID_HANDLE_VALUE);
    got = 0;
    memset(file_buf, 0, sizeof(file_buf));
    CHECK(ReadFile(fh, file_buf, sizeof(kPayload1) - 1, &got, NULL));
    CloseHandle(fh);
    CHECK(got == sizeof(kPayload1) - 1 && memcmp(file_buf, kPayload1, got) == 0);
    CHECK(mgr2->lpVtbl->Release(mgr2) == 0);
    mgr2 = NULL;

    // 5. IPropertyStore identity (+8), roundtrip, and re-entrant VT_UNKNOWN callback.
    PropStore *ps = NULL;
    CHECK(mgr->lpVtbl->QueryInterface(mgr, &kIidPropStore, (void **)&ps) == HR_OK);
    CHECK((uintptr_t)ps == (uintptr_t)mgr + sizeof(void *));
    void *unk = NULL;
    CHECK(ps->lpVtbl->QueryInterface(ps, &kIidUnknown, &unk) == HR_OK);
    CHECK(unk == (void *)mgr);
    CHECK(mgr->lpVtbl->Release(mgr) == 2);

    CHECK(ps->lpVtbl->GetCount(ps, NULL) == HR_INVALIDARG);
    DWORD pcount = 7;
    CHECK(ps->lpVtbl->GetCount(ps, &pcount) == HR_OK && pcount == 0);
    GuestPropKey k_out;
    CHECK(ps->lpVtbl->GetAt(ps, 0, &k_out) == HR_MF_PROPERTY_NOT_FOUND);

    GuestPropKey k1 = { kTestFmtId, 1 };
    GuestPropVar v1;
    memset(&v1, 0, sizeof(v1));
    v1.vt = VT_UI4_VAL;
    v1.a = 0x55aa1234u;
    CHECK(ps->lpVtbl->SetValue(ps, &k1, &v1) == HR_OK);

    GuestPropKey k2 = { kTestFmtId, 2 };
    GuestPropVar v2;
    memset(&v2, 0, sizeof(v2));
    v2.vt = VT_LPWSTR_VAL;
    v2.a = (uintptr_t)L"guest-playlist440";
    CHECK(ps->lpVtbl->SetValue(ps, &k2, &v2) == HR_OK);

    ReentrantUnk robj = { &kRuVtbl, 1, ps, 0, 999 };
    GuestPropKey k3 = { kTestFmtId, 3 };
    GuestPropVar v3;
    memset(&v3, 0, sizeof(v3));
    v3.vt = VT_UNKNOWN_VAL;
    v3.a = (uintptr_t)&robj;
    CHECK(ps->lpVtbl->SetValue(ps, &k3, &v3) == HR_OK);
    CHECK(robj.reentered == 1 && robj.seen_count == 2 && robj.refs == 2);

    // Reject self/manager references to prevent COM reference cycles.
    GuestPropKey k_self = { kTestFmtId, 4 };
    GuestPropVar v_self;
    memset(&v_self, 0, sizeof(v_self));
    v_self.vt = VT_UNKNOWN_VAL;
    v_self.a = (uintptr_t)mgr;
    CHECK(ps->lpVtbl->SetValue(ps, &k_self, &v_self) == HR_INVALIDARG);
    v_self.a = (uintptr_t)ps;
    CHECK(ps->lpVtbl->SetValue(ps, &k_self, &v_self) == HR_INVALIDARG);

    GuestPropVar v_read;
    memset(&v_read, 0, sizeof(v_read));
    CHECK(ps->lpVtbl->GetValue(ps, &k2, &v_read) == HR_OK);
    CHECK(v_read.vt == VT_LPWSTR_VAL && v_read.a != 0);
    CHECK(wcscmp((LPCWSTR)(uintptr_t)v_read.a, L"guest-playlist440") == 0);
    CHECK(pPropVariantClear(&v_read) == HR_OK);

    GuestPropVar v_unk_read;
    memset(&v_unk_read, 0, sizeof(v_unk_read));
    CHECK(ps->lpVtbl->GetValue(ps, &k3, &v_unk_read) == HR_OK);
    CHECK(v_unk_read.vt == VT_UNKNOWN_VAL && v_unk_read.a == (uintptr_t)&robj);
    CHECK(robj.refs == 3);
    CHECK(pPropVariantClear(&v_unk_read) == HR_OK);
    CHECK(robj.refs == 2);
    CHECK(ps->lpVtbl->Commit(ps) == HR_OK);

    // 6. Shutdown & release (drops stored VT_UNKNOWN cleanly).
    CHECK(mgr->lpVtbl->Shutdown(mgr) == HR_OK);
    CHECK(mgr->lpVtbl->GetCacheEntryCount(mgr, &count) == HR_OK && count == 0);
    CHECK(ps->lpVtbl->Release(ps) == 1);
    CHECK(mgr->lpVtbl->Release(mgr) == 0);
    CHECK(robj.refs == 1);

    // 7. Corrupt / incomplete playlist cache -> S_FALSE + MF_E_NET_NOCACHE on missing entry.
    LPCWSTR kIncUrl = L"mms://guest440.local/media/inc.wvx";
    WCHAR inc_local[MAX_PATH] = {0};
    uint8_t inc_blob[28 + 28];
    memset(inc_blob, 0, sizeof(inc_blob));
    put_u32_le(inc_blob + 0, 28);
    memcpy(inc_blob + 4, kPlaylistMagic, 16);
    put_u32_le(inc_blob + 20, PLAYLIST_FLAG_COMPLETE_VAL);
    put_u32_le(inc_blob + 24, 1);
    put_u32_le(inc_blob + 28, 1);
    put_u32_le(inc_blob + 32, ENTRY_FLAG_HAS_GUID_VAL); // missing ENTRY_FLAG_COMPLETE_VAL
    memset(inc_blob + 36, 0x77, 20);
    CHECK(commit_cache_blob(pCreateUrlCacheEntryW, pCommitUrlCacheEntryW,
                            kIncUrl, L"wvx", inc_blob, sizeof(inc_blob), inc_local));
    CHECK(pMFCreateCacheManager(L"http://guest440.local/media/inc.wvx", (void **)&mgr) == HR_FALSE);
    CHECK(mgr->lpVtbl->GetCacheEntryLocation(mgr, 1, &l1) == HR_MF_NET_NOCACHE);
    CHECK(mgr->lpVtbl->DeleteCacheEntry(mgr, 1) == HR_FAIL);
    CHECK(mgr->lpVtbl->Release(mgr) == 0);

    // Cleanup only our test-created guest WinINet cache entries and guard page.
    CHECK(pDeleteUrlCacheEntryW(kPlaylistUrl));
    CHECK(pDeleteUrlCacheEntryW(kEntryUrl1));
    CHECK(pDeleteUrlCacheEntryW(kEntryUrl2));
    CHECK(pDeleteUrlCacheEntryW(kIncUrl));
    CHECK(VirtualFree(guard, 0, MEM_RELEASE));

    puts("PASS zero_playlist440");
    return 0;
}
