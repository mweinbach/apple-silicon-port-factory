// Dynamic Win64 guest test for windows.storage.dll Wine 12 ordinal-only export:
//   - #910 CreateDateGroupDescription (5-arg Win64 ABI -> CDateGroupingDescription)
//
// Exercises:
//   - Ordinal-only export lookup on windows.storage.dll (#910 present, named absent)
//   - Real UTC calendar dates via SystemTimeToFileTime / FileTimeToSystemTime
//   - 32-bit DATE_TIME_UNIT ABI truncation (upper 32 bits of rcx/rdx ignored)
//   - IDateGroupingDescription::GetDateUnitAndInterval and SetDateUnitAndInterval
//     (including independently optional NULL pftStart / pftEnd and atomic failure guard)
//   - COM identity across offset 0 (IDateGroupingDescription / IUnknown) and
//     offset +8 (IPersistStream / IPersist), shared refcount, and E_NOINTERFACE
//   - IPersistStream::GetClassID / IsDirty / GetSizeMax returning E_NOTIMPL untouched
//   - Exact 3-call (4 + 8 + 8 byte) little-endian Save/Load framing on guest IStream
//     plus real shlwapi!SHCreateMemStream + IStream_Reset round-trip
//   - Unaligned pointers + 0x4000 PAGE_NOACCESS / PAGE_READONLY guards + page straddling
//   - Mid-operation guest IStream vtable tampering (callback revalidation), short
//     reads/writes, HRESULT propagation, and reentrant GetDateUnitAndInterval / Release
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE          0x4000u
#define HR_STG_E_READFAULT   ((HRESULT)0x8003001EL)
#define HR_STG_E_MEDIUMFULL  ((HRESULT)0x80030070L)

#define DATE_UNIT_YEAR       0u
#define DATE_UNIT_MONTH      1u
#define DATE_UNIT_DAY        2u
#define DATE_UNIT_CUSTOM     8u

// Typed with uint64_t for unit so the guest can verify upper-32-bit truncation.
typedef HRESULT (WINAPI *pfn_create_date_group_desc)(
    uint64_t unit_raw,
    const FILETIME *pftStart,
    const FILETIME *pftEnd,
    const GUID *riid,
    void **ppv);

typedef void * (WINAPI *pfn_sh_create_mem_stream)(const BYTE *pInit, UINT cbInit);
typedef HRESULT (WINAPI *pfn_istream_reset)(void *pstm);

typedef HRESULT (WINAPI *pfn_com_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_com_addref)(void *);
typedef ULONG   (WINAPI *pfn_com_release)(void *);

typedef HRESULT (WINAPI *pfn_date_get)(void *, DWORD *, FILETIME *, FILETIME *);
typedef HRESULT (WINAPI *pfn_date_set)(void *, uint64_t, const FILETIME *, const FILETIME *);

typedef HRESULT (WINAPI *pfn_ps_get_class_id)(void *, GUID *);
typedef HRESULT (WINAPI *pfn_ps_is_dirty)(void *);
typedef HRESULT (WINAPI *pfn_ps_load)(void *, void *);
typedef HRESULT (WINAPI *pfn_ps_save)(void *, void *, BOOL);
typedef HRESULT (WINAPI *pfn_ps_get_size_max)(void *, uint64_t *);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_istream = {
    0x0000000Cu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist_stream = {
    0x00000109u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist = {
    0x0000010Cu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_date_grouping_desc = {
    0x67BA1597u, 0xEDA6u, 0x4554u, {0x96, 0xA0, 0x2E, 0x5A, 0x00, 0x89, 0x16, 0xF7}};

static DWORD g_non_exec_data = 0xDEADBEEFu;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static uint64_t ft_to_u64(FILETIME ft) {
    return ((uint64_t)ft.dwLowDateTime) | (((uint64_t)ft.dwHighDateTime) << 32);
}

static FILETIME make_utc_ft(WORD year, WORD month, WORD day, WORD hour, WORD min, WORD sec) {
    SYSTEMTIME st;
    FILETIME ft;
    memset(&st, 0, sizeof(st));
    st.wYear = year;
    st.wMonth = month;
    st.wDay = day;
    st.wHour = hour;
    st.wMinute = min;
    st.wSecond = sec;
    ft.dwLowDateTime = 0;
    ft.dwHighDateTime = 0;
    SystemTimeToFileTime(&st, &ft);
    return ft;
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    void **vt = *(void ***)obj;
    return ((pfn_com_qi)vt[0])(obj, iid, out);
}

static ULONG com_addref(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_com_addref)vt[1])(obj);
}

static ULONG com_release(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_com_release)vt[2])(obj);
}

static HRESULT date_get(void *obj, DWORD *pUnit, FILETIME *pStart, FILETIME *pEnd) {
    void **vt = *(void ***)obj;
    return ((pfn_date_get)vt[3])(obj, pUnit, pStart, pEnd);
}

static HRESULT date_set(void *obj, uint64_t unit_raw, const FILETIME *pStart, const FILETIME *pEnd) {
    void **vt = *(void ***)obj;
    return ((pfn_date_set)vt[4])(obj, unit_raw, pStart, pEnd);
}

static HRESULT ps_get_class_id(void *obj, GUID *out) {
    void **vt = *(void ***)obj;
    return ((pfn_ps_get_class_id)vt[3])(obj, out);
}

static HRESULT ps_is_dirty(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_ps_is_dirty)vt[4])(obj);
}

static HRESULT ps_load(void *obj, void *pstm) {
    void **vt = *(void ***)obj;
    return ((pfn_ps_load)vt[5])(obj, pstm);
}

static HRESULT ps_save(void *obj, void *pstm, BOOL clear_dirty) {
    void **vt = *(void ***)obj;
    return ((pfn_ps_save)vt[6])(obj, pstm, clear_dirty);
}

static HRESULT ps_get_size_max(void *obj, uint64_t *out) {
    void **vt = *(void ***)obj;
    return ((pfn_ps_get_size_max)vt[7])(obj, out);
}

// --- Guest Win64 IStream implementation for framing, tampering & reentrancy ---

typedef struct {
    void **vtbl;
    LONG refs;
    BYTE read_buf[64];
    size_t read_len;
    size_t read_pos;
    BYTE write_buf[64];
    size_t write_len;
    DWORD read_sizes[8];
    int read_calls;
    DWORD write_sizes[8];
    int write_calls;
    int fail_read_call;
    HRESULT fail_read_hr;
    int fail_write_call;
    HRESULT fail_write_hr;
    int short_read_call;
    DWORD short_read_cb;
    HRESULT short_read_hr;
    int short_write_call;
    DWORD short_write_cb;
    HRESULT short_write_hr;
    int tamper_read_after;
    int tamper_write_after;
    void *tampered_vtbl[5];
    void *reentrant_target;
    int reentrant_get_on_write;
    int reentrant_release_on_read;
    int reentrant_get_ok;
    DWORD reentrant_unit;
    FILETIME reentrant_start;
    FILETIME reentrant_end;
} guest_stream;

static HRESULT WINAPI gstm_qi(guest_stream *self, const GUID *iid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!iid) return E_POINTER;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_istream)) {
        InterlockedIncrement(&self->refs);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gstm_addref(guest_stream *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI gstm_release(guest_stream *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI gstm_read(guest_stream *self, void *pv, ULONG cb, ULONG *pcbRead) {
    int idx = ++self->read_calls;
    if (idx <= 8) self->read_sizes[idx - 1] = cb;

    if (self->reentrant_release_on_read == idx && self->reentrant_target) {
        com_release(self->reentrant_target);
        self->reentrant_target = NULL;
    }

    if (self->fail_read_call == idx) {
        if (pcbRead) *pcbRead = 0;
        return self->fail_read_hr;
    }

    if (self->short_read_call == idx) {
        size_t avail = (self->read_pos < self->read_len) ? (self->read_len - self->read_pos) : 0;
        size_t copy = self->short_read_cb;
        if (copy > cb) copy = cb;
        if (copy > avail) copy = avail;
        if (copy > 0) {
            memcpy(pv, self->read_buf + self->read_pos, copy);
            self->read_pos += copy;
        }
        if (pcbRead) *pcbRead = (ULONG)copy;
        return self->short_read_hr;
    }

    size_t avail = (self->read_pos < self->read_len) ? (self->read_len - self->read_pos) : 0;
    size_t copy = cb < avail ? cb : avail;
    if (copy > 0) {
        memcpy(pv, self->read_buf + self->read_pos, copy);
        self->read_pos += copy;
    }
    if (pcbRead) *pcbRead = (ULONG)copy;

    if (self->tamper_read_after == idx) {
        self->tampered_vtbl[3] = (void *)&g_non_exec_data;
        self->vtbl = self->tampered_vtbl;
    }
    return (copy == cb) ? S_OK : S_FALSE;
}

static HRESULT WINAPI gstm_write(guest_stream *self, const void *pv, ULONG cb, ULONG *pcbWritten) {
    int idx = ++self->write_calls;
    if (idx <= 8) self->write_sizes[idx - 1] = cb;

    if (self->reentrant_get_on_write == idx && self->reentrant_target) {
        HRESULT rhr = date_get(
            self->reentrant_target,
            &self->reentrant_unit,
            &self->reentrant_start,
            &self->reentrant_end);
        self->reentrant_get_ok = (rhr == S_OK);
    }

    if (self->fail_write_call == idx) {
        if (pcbWritten) *pcbWritten = 0;
        return self->fail_write_hr;
    }

    if (self->short_write_call == idx) {
        size_t copy = self->short_write_cb < cb ? self->short_write_cb : cb;
        if (self->write_len + copy <= sizeof(self->write_buf)) {
            memcpy(self->write_buf + self->write_len, pv, copy);
            self->write_len += copy;
        }
        if (pcbWritten) *pcbWritten = (ULONG)copy;
        return self->short_write_hr;
    }

    if (self->write_len + cb <= sizeof(self->write_buf)) {
        memcpy(self->write_buf + self->write_len, pv, cb);
        self->write_len += cb;
    }
    if (pcbWritten) *pcbWritten = cb;

    if (self->tamper_write_after == idx) {
        self->tampered_vtbl[4] = (void *)&g_non_exec_data;
        self->vtbl = self->tampered_vtbl;
    }
    return S_OK;
}

static void *g_stream_vtbl[5] = {
    (void *)gstm_qi,
    (void *)gstm_addref,
    (void *)gstm_release,
    (void *)gstm_read,
    (void *)gstm_write,
};

static void init_guest_stream(guest_stream *s, const BYTE *data, size_t len) {
    memset(s, 0, sizeof(*s));
    s->vtbl = g_stream_vtbl;
    s->refs = 1;
    memcpy(s->tampered_vtbl, g_stream_vtbl, sizeof(g_stream_vtbl));
    if (data && len > 0 && len <= sizeof(s->read_buf)) {
        memcpy(s->read_buf, data, len);
        s->read_len = len;
    }
}

int main(void) {
    HMODULE hws = LoadLibraryW(L"windows.storage.dll");
    CHECK(hws != NULL);

    // 1. Ordinal-only check: #910 present, named export absent.
    pfn_create_date_group_desc p910 =
        (pfn_create_date_group_desc)GetProcAddress(hws, MAKEINTRESOURCEA(910));
    CHECK(p910 != NULL);
    CHECK(GetProcAddress(hws, "CreateDateGroupDescription") == NULL);

    HMODULE hshlw = LoadLibraryW(L"shlwapi.dll");
    CHECK(hshlw != NULL);
    pfn_sh_create_mem_stream pCreateMemStream =
        (pfn_sh_create_mem_stream)GetProcAddress(hshlw, "SHCreateMemStream");
    pfn_istream_reset pStreamReset =
        (pfn_istream_reset)GetProcAddress(hshlw, "IStream_Reset");
    CHECK(pCreateMemStream != NULL);
    CHECK(pStreamReset != NULL);

    // 2. Real UTC calendar dates via SystemTimeToFileTime.
    FILETIME ft_2024_start = make_utc_ft(2024, 1, 1, 0, 0, 0);
    FILETIME ft_2024_end   = make_utc_ft(2024, 12, 31, 23, 59, 59);
    FILETIME ft_2025_mid   = make_utc_ft(2025, 6, 15, 12, 30, 0);
    FILETIME ft_2026_end   = make_utc_ft(2026, 3, 1, 8, 15, 30);
    CHECK(ft_to_u64(ft_2024_start) != 0);
    CHECK(ft_to_u64(ft_2024_end) > ft_to_u64(ft_2024_start));
    CHECK(ft_to_u64(ft_2025_mid) > ft_to_u64(ft_2024_end));
    CHECK(ft_to_u64(ft_2026_end) > ft_to_u64(ft_2025_mid));

    // 3. Create with upper-32-bit garbage in unit -> truncated to 32-bit DATE_UNIT_MONTH (1).
    void *date_obj = NULL;
    CHECK(p910(0xDEAD000000000000ULL | DATE_UNIT_MONTH, &ft_2024_start, &ft_2024_end,
               &k_iid_date_grouping_desc, &date_obj) == S_OK);
    CHECK(date_obj != NULL);

    DWORD got_unit = 0xFFFFFFFFu;
    FILETIME got_start = {0, 0}, got_end = {0, 0};
    CHECK(date_get(date_obj, &got_unit, &got_start, &got_end) == S_OK);
    CHECK(got_unit == DATE_UNIT_MONTH);
    CHECK(ft_to_u64(got_start) == ft_to_u64(ft_2024_start));
    CHECK(ft_to_u64(got_end) == ft_to_u64(ft_2024_end));

    SYSTEMTIME st_check;
    memset(&st_check, 0, sizeof(st_check));
    CHECK(FileTimeToSystemTime(&got_start, &st_check) != 0);
    CHECK(st_check.wYear == 2024 && st_check.wMonth == 1 && st_check.wDay == 1);

    // 4. SetDateUnitAndInterval: optional NULL start/end + upper-32-bit truncation.
    CHECK(date_set(date_obj, 0xBEEF000000000000ULL | DATE_UNIT_YEAR, NULL, &ft_2025_mid) == S_OK);
    CHECK(date_get(date_obj, &got_unit, &got_start, &got_end) == S_OK);
    CHECK(got_unit == DATE_UNIT_YEAR);
    CHECK(ft_to_u64(got_start) == ft_to_u64(ft_2024_start));
    CHECK(ft_to_u64(got_end) == ft_to_u64(ft_2025_mid));

    CHECK(date_set(date_obj, DATE_UNIT_CUSTOM, &ft_2025_mid, NULL) == S_OK);
    CHECK(date_get(date_obj, &got_unit, &got_start, &got_end) == S_OK);
    CHECK(got_unit == DATE_UNIT_CUSTOM);
    CHECK(ft_to_u64(got_start) == ft_to_u64(ft_2025_mid));
    CHECK(ft_to_u64(got_end) == ft_to_u64(ft_2025_mid));

    CHECK(date_set(date_obj, DATE_UNIT_DAY, NULL, NULL) == S_OK);
    CHECK(date_get(date_obj, &got_unit, &got_start, &got_end) == S_OK);
    CHECK(got_unit == DATE_UNIT_DAY);
    CHECK(ft_to_u64(got_start) == ft_to_u64(ft_2025_mid));
    CHECK(ft_to_u64(got_end) == ft_to_u64(ft_2025_mid));

    // Restore clean 2024 range for persistence checks.
    CHECK(date_set(date_obj, DATE_UNIT_YEAR, &ft_2024_start, &ft_2024_end) == S_OK);

    // 5. COM identity & shared refcount across offset 0 and offset +8 interfaces.
    void *ps_obj = NULL;
    void *p_obj = NULL;
    void *unk_from_date = NULL;
    void *unk_from_ps = NULL;
    void *date_from_ps = NULL;
    void *bad_iface = (void *)(uintptr_t)0x1234u;

    CHECK(com_qi(date_obj, &k_iid_ipersist_stream, &ps_obj) == S_OK);
    CHECK(com_qi(date_obj, &k_iid_ipersist, &p_obj) == S_OK);
    CHECK(ps_obj != NULL && ps_obj != date_obj && ps_obj == p_obj);

    CHECK(com_qi(date_obj, &k_iid_iunknown, &unk_from_date) == S_OK);
    CHECK(com_qi(ps_obj, &k_iid_iunknown, &unk_from_ps) == S_OK);
    CHECK(unk_from_date == date_obj && unk_from_ps == date_obj);

    CHECK(com_qi(ps_obj, &k_iid_date_grouping_desc, &date_from_ps) == S_OK);
    CHECK(date_from_ps == date_obj);

    CHECK(com_qi(ps_obj, &k_iid_istream, &bad_iface) == E_NOINTERFACE);
    CHECK(bad_iface == NULL);

    CHECK(com_addref(ps_obj) == 7u);
    CHECK(com_release(date_from_ps) == 6u);
    CHECK(com_release(unk_from_ps) == 5u);
    CHECK(com_release(unk_from_date) == 4u);
    CHECK(com_release(p_obj) == 3u);
    CHECK(com_release(ps_obj) == 2u); // still have date_obj + 1 extra ref -> balance below

    // Create directly for IID_IPersistStream and IID_IPersist and IID_IUnknown.
    void *direct_ps = NULL, *direct_p = NULL, *direct_unk = NULL;
    CHECK(p910(DATE_UNIT_MONTH, &ft_2024_start, &ft_2024_end, &k_iid_ipersist_stream, &direct_ps) == S_OK);
    CHECK(direct_ps != NULL);
    CHECK(p910(DATE_UNIT_MONTH, &ft_2024_start, &ft_2024_end, &k_iid_ipersist, &direct_p) == S_OK);
    CHECK(direct_p != NULL);
    CHECK(p910(DATE_UNIT_MONTH, &ft_2024_start, &ft_2024_end, &k_iid_iunknown, &direct_unk) == S_OK);
    CHECK(direct_unk != NULL);
    CHECK(com_release(direct_ps) == 0u);
    CHECK(com_release(direct_p) == 0u);
    CHECK(com_release(direct_unk) == 0u);

    // 6. IPersistStream::GetClassID / IsDirty / GetSizeMax -> E_NOTIMPL, outputs untouched.
    GUID sentinel_clsid = {0x11223344u, 0x5566u, 0x7788u, {1, 2, 3, 4, 5, 6, 7, 8}};
    GUID clsid_copy = sentinel_clsid;
    uint64_t max_sz = 0x5555666677778888ULL;
    CHECK(ps_get_class_id(ps_obj, &clsid_copy) == E_NOTIMPL);
    CHECK(ps_get_class_id(ps_obj, NULL) == E_NOTIMPL);
    CHECK(guid_eq(&clsid_copy, &sentinel_clsid));
    CHECK(ps_is_dirty(ps_obj) == E_NOTIMPL);
    CHECK(ps_get_size_max(ps_obj, &max_sz) == E_NOTIMPL);
    CHECK(ps_get_size_max(ps_obj, NULL) == E_NOTIMPL);
    CHECK(max_sz == 0x5555666677778888ULL);

    // 7. Exact 3-call (4 + 8 + 8) Save framing on guest IStream + real SHCreateMemStream round-trip.
    guest_stream gs_save;
    init_guest_stream(&gs_save, NULL, 0);
    CHECK(ps_save(ps_obj, &gs_save, TRUE) == S_OK);
    CHECK(gs_save.write_calls == 3);
    CHECK(gs_save.write_sizes[0] == 4u && gs_save.write_sizes[1] == 8u && gs_save.write_sizes[2] == 8u);
    CHECK(gs_save.write_len == 20u);

    DWORD wire_unit = 0;
    FILETIME wire_start = {0, 0}, wire_end = {0, 0};
    memcpy(&wire_unit, gs_save.write_buf + 0, 4);
    memcpy(&wire_start, gs_save.write_buf + 4, 8);
    memcpy(&wire_end, gs_save.write_buf + 12, 8);
    CHECK(wire_unit == DATE_UNIT_YEAR);
    CHECK(ft_to_u64(wire_start) == ft_to_u64(ft_2024_start));
    CHECK(ft_to_u64(wire_end) == ft_to_u64(ft_2024_end));

    // Real shlwapi!SHCreateMemStream round-trip into a fresh CDateGroupingDescription.
    void *mem_stm = pCreateMemStream(NULL, 0);
    CHECK(mem_stm != NULL);
    CHECK(ps_save(ps_obj, mem_stm, FALSE) == S_OK);
    CHECK(pStreamReset(mem_stm) == S_OK);

    FILETIME ft_zero = {0, 0};
    void *date_obj2 = NULL, *ps_obj2 = NULL;
    CHECK(p910(99u, &ft_zero, &ft_zero, &k_iid_date_grouping_desc, &date_obj2) == S_OK);
    CHECK(com_qi(date_obj2, &k_iid_ipersist_stream, &ps_obj2) == S_OK);
    CHECK(ps_load(ps_obj2, mem_stm) == S_OK);
    CHECK(date_get(date_obj2, &got_unit, &got_start, &got_end) == S_OK);
    CHECK(got_unit == DATE_UNIT_YEAR);
    CHECK(ft_to_u64(got_start) == ft_to_u64(ft_2024_start));
    CHECK(ft_to_u64(got_end) == ft_to_u64(ft_2024_end));
    CHECK(com_release(mem_stm) == 0u);
    CHECK(com_release(ps_obj2) == 1u);
    CHECK(com_release(date_obj2) == 0u);

    // 8. Exact 3-call (4 + 8 + 8) Load framing + positive update on guest IStream.
    BYTE payload20[20];
    DWORD new_unit = DATE_UNIT_CUSTOM;
    memcpy(payload20 + 0, &new_unit, 4);
    memcpy(payload20 + 4, &ft_2025_mid, 8);
    memcpy(payload20 + 12, &ft_2026_end, 8);

    guest_stream gs_load;
    init_guest_stream(&gs_load, payload20, sizeof(payload20));
    CHECK(ps_load(ps_obj, &gs_load) == S_OK);
    CHECK(gs_load.read_calls == 3);
    CHECK(gs_load.read_sizes[0] == 4u && gs_load.read_sizes[1] == 8u && gs_load.read_sizes[2] == 8u);
    CHECK(date_get(date_obj, &got_unit, &got_start, &got_end) == S_OK);
    CHECK(got_unit == DATE_UNIT_CUSTOM);
    CHECK(ft_to_u64(got_start) == ft_to_u64(ft_2025_mid));
    CHECK(ft_to_u64(got_end) == ft_to_u64(ft_2026_end));

    // 9. Negative guards, unaligned pointers, and 0x4000 PAGE_NOACCESS / PAGE_READONLY boundaries.
    BYTE *region = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 3, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(region != NULL);
    BYTE *guard_page = region + PAGE_STRIDE;
    BYTE *ro_page = region + PAGE_STRIDE * 2;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot) != 0);

    // Null / RO / NOACCESS / straddling guards on CreateDateGroupDescription.
    CHECK(p910(0, &ft_2024_start, &ft_2024_end, &k_iid_date_grouping_desc, NULL) == E_POINTER);
    CHECK(p910(0, &ft_2024_start, &ft_2024_end, &k_iid_date_grouping_desc, (void **)ro_page) == E_POINTER);
    CHECK(p910(0, &ft_2024_start, &ft_2024_end, &k_iid_date_grouping_desc, (void **)(guard_page - 4)) == E_POINTER);

    void *out_ptr = (void *)(uintptr_t)0x1234u;
    CHECK(p910(0, NULL, &ft_2024_end, &k_iid_date_grouping_desc, &out_ptr) == E_POINTER && out_ptr == NULL);
    out_ptr = (void *)(uintptr_t)0x1234u;
    CHECK(p910(0, &ft_2024_start, NULL, &k_iid_date_grouping_desc, &out_ptr) == E_POINTER && out_ptr == NULL);
    out_ptr = (void *)(uintptr_t)0x1234u;
    CHECK(p910(0, &ft_2024_start, &ft_2024_end, NULL, &out_ptr) == E_POINTER && out_ptr == NULL);
    out_ptr = (void *)(uintptr_t)0x1234u;
    CHECK(p910(0, (const FILETIME *)(guard_page - 4), &ft_2024_end, &k_iid_date_grouping_desc, &out_ptr) == E_POINTER && out_ptr == NULL);
    out_ptr = (void *)(uintptr_t)0x1234u;
    CHECK(p910(0, &ft_2024_start, &ft_2024_end, (const GUID *)(guard_page - 8), &out_ptr) == E_POINTER && out_ptr == NULL);
    out_ptr = (void *)(uintptr_t)0x1234u;
    CHECK(p910(0, &ft_2024_start, &ft_2024_end, &k_iid_istream, &out_ptr) == E_NOINTERFACE && out_ptr == NULL);

    // Unaligned Create / Get / Set at odd byte offsets.
    memcpy(region + 1, &ft_2024_start, 8);
    memcpy(region + 11, &ft_2024_end, 8);
    memcpy(region + 21, &k_iid_date_grouping_desc, 16);
    CHECK(p910(DATE_UNIT_DAY,
               (const FILETIME *)(region + 1),
               (const FILETIME *)(region + 11),
               (const GUID *)(region + 21),
               (void **)(region + 41)) == S_OK);
    void *unaligned_obj = NULL;
    memcpy(&unaligned_obj, region + 41, sizeof(void *));
    CHECK(unaligned_obj != NULL);

    CHECK(date_get(unaligned_obj,
                   (DWORD *)(region + 61),
                   (FILETIME *)(region + 67),
                   (FILETIME *)(region + 77)) == S_OK);
    DWORD ua_u = 0;
    FILETIME ua_s = {0, 0}, ua_e = {0, 0};
    memcpy(&ua_u, region + 61, 4);
    memcpy(&ua_s, region + 67, 8);
    memcpy(&ua_e, region + 77, 8);
    CHECK(ua_u == DATE_UNIT_DAY);
    CHECK(ft_to_u64(ua_s) == ft_to_u64(ft_2024_start));
    CHECK(ft_to_u64(ua_e) == ft_to_u64(ft_2024_end));

    // GetDateUnitAndInterval: invalid out pointer must not partially write valid slots.
    DWORD sentinel_u = 0xCAFEBABEu;
    FILETIME sentinel_ft = {0x11112222u, 0x33334444u};
    CHECK(date_get(unaligned_obj, &sentinel_u, &sentinel_ft, (FILETIME *)ro_page) == E_POINTER);
    CHECK(sentinel_u == 0xCAFEBABEu && sentinel_ft.dwLowDateTime == 0x11112222u && sentinel_ft.dwHighDateTime == 0x33334444u);
    CHECK(date_get(unaligned_obj, NULL, &sentinel_ft, &got_end) == E_POINTER);
    CHECK(date_get(unaligned_obj, &sentinel_u, NULL, &got_end) == E_POINTER);
    CHECK(date_get(unaligned_obj, &sentinel_u, &sentinel_ft, NULL) == E_POINTER);
    CHECK(date_get(unaligned_obj, &sentinel_u, &sentinel_ft, &sentinel_ft) == E_POINTER);
    CHECK(date_get(unaligned_obj, &sentinel_ft.dwHighDateTime, &sentinel_ft, &got_end) == E_POINTER);
    CHECK(date_get(unaligned_obj, (DWORD *)unaligned_obj, &sentinel_ft, &got_end) == E_POINTER);
    CHECK(sentinel_u == 0xCAFEBABEu && sentinel_ft.dwHighDateTime == 0x33334444u);

    // SetDateUnitAndInterval: invalid pftEnd must leave unit and ftStart unchanged.
    CHECK(date_set(unaligned_obj, DATE_UNIT_CUSTOM, &ft_2025_mid, (const FILETIME *)guard_page) == E_POINTER);
    CHECK(date_get(unaligned_obj, &got_unit, &got_start, &got_end) == S_OK);
    CHECK(got_unit == DATE_UNIT_DAY);
    CHECK(ft_to_u64(got_start) == ft_to_u64(ft_2024_start));
    CHECK(ft_to_u64(got_end) == ft_to_u64(ft_2024_end));
    CHECK(com_release(unaligned_obj) == 0u);

    // 10. Guest IStream negative guards, short transfers, errors, tampering, and reentrancy.
    CHECK(ps_load(ps_obj, NULL) == E_POINTER);
    CHECK(ps_save(ps_obj, NULL, FALSE) == E_POINTER);
    CHECK(ps_load(ps_obj, guard_page) == E_POINTER);
    CHECK(ps_save(ps_obj, guard_page, FALSE) == E_POINTER);

    void *null_vtbl[5] = {NULL, NULL, NULL, NULL, NULL};
    void *null_slot_stm = (void *)null_vtbl;
    CHECK(ps_load(ps_obj, &null_slot_stm) == E_NOTIMPL);
    CHECK(ps_save(ps_obj, &null_slot_stm, FALSE) == E_NOTIMPL);

    void *bad_vtbl[5] = {NULL, NULL, NULL, (void *)&g_non_exec_data, (void *)&g_non_exec_data};
    void *bad_slot_stm = (void *)bad_vtbl;
    CHECK(ps_load(ps_obj, &bad_slot_stm) == E_POINTER);
    CHECK(ps_save(ps_obj, &bad_slot_stm, FALSE) == E_POINTER);

    // Prepare payload with distinct 2024 dates to confirm failed Loads leave (CUSTOM, 2025, 2026) intact.
    BYTE payload_alt[20];
    DWORD alt_unit = DATE_UNIT_YEAR;
    memcpy(payload_alt + 0, &alt_unit, 4);
    memcpy(payload_alt + 4, &ft_2024_start, 8);
    memcpy(payload_alt + 12, &ft_2024_end, 8);

    // Short read on call #2 -> E_FAIL, stops before call #3, state intact.
    guest_stream gs_short_r;
    init_guest_stream(&gs_short_r, payload_alt, sizeof(payload_alt));
    gs_short_r.short_read_call = 2;
    gs_short_r.short_read_cb = 4;
    gs_short_r.short_read_hr = S_OK;
    CHECK(ps_load(ps_obj, &gs_short_r) == E_FAIL);
    CHECK(gs_short_r.read_calls == 2);

    // Read error on call #3 -> STG_E_READFAULT propagated, state intact.
    guest_stream gs_err_r;
    init_guest_stream(&gs_err_r, payload_alt, sizeof(payload_alt));
    gs_err_r.fail_read_call = 3;
    gs_err_r.fail_read_hr = HR_STG_E_READFAULT;
    CHECK(ps_load(ps_obj, &gs_err_r) == HR_STG_E_READFAULT);
    CHECK(gs_err_r.read_calls == 3);

    // Mid-Load vtable tampering after call #1 -> caught before call #2 with E_POINTER, state intact.
    guest_stream gs_tamper_r;
    init_guest_stream(&gs_tamper_r, payload_alt, sizeof(payload_alt));
    gs_tamper_r.tamper_read_after = 1;
    CHECK(ps_load(ps_obj, &gs_tamper_r) == E_POINTER);
    CHECK(gs_tamper_r.read_calls == 1);

    CHECK(date_get(date_obj, &got_unit, &got_start, &got_end) == S_OK);
    CHECK(got_unit == DATE_UNIT_CUSTOM);
    CHECK(ft_to_u64(got_start) == ft_to_u64(ft_2025_mid));
    CHECK(ft_to_u64(got_end) == ft_to_u64(ft_2026_end));

    // Short write, write error, and mid-Save vtable tampering.
    guest_stream gs_short_w;
    init_guest_stream(&gs_short_w, NULL, 0);
    gs_short_w.short_write_call = 2;
    gs_short_w.short_write_cb = 3;
    gs_short_w.short_write_hr = S_OK;
    CHECK(ps_save(ps_obj, &gs_short_w, FALSE) == E_FAIL);
    CHECK(gs_short_w.write_calls == 2);

    guest_stream gs_err_w;
    init_guest_stream(&gs_err_w, NULL, 0);
    gs_err_w.fail_write_call = 3;
    gs_err_w.fail_write_hr = HR_STG_E_MEDIUMFULL;
    CHECK(ps_save(ps_obj, &gs_err_w, FALSE) == HR_STG_E_MEDIUMFULL);
    CHECK(gs_err_w.write_calls == 3);

    guest_stream gs_tamper_w;
    init_guest_stream(&gs_tamper_w, NULL, 0);
    gs_tamper_w.tamper_write_after = 1;
    CHECK(ps_save(ps_obj, &gs_tamper_w, FALSE) == E_POINTER);
    CHECK(gs_tamper_w.write_calls == 1);

    // Reentrant GetDateUnitAndInterval inside guest IStream::Write -> no deadlock.
    guest_stream gs_re_save;
    init_guest_stream(&gs_re_save, NULL, 0);
    gs_re_save.reentrant_target = date_obj;
    gs_re_save.reentrant_get_on_write = 2;
    CHECK(ps_save(ps_obj, &gs_re_save, FALSE) == S_OK);
    CHECK(gs_re_save.reentrant_get_ok == 1);
    CHECK(gs_re_save.reentrant_unit == DATE_UNIT_CUSTOM);
    CHECK(ft_to_u64(gs_re_save.reentrant_start) == ft_to_u64(ft_2025_mid));
    CHECK(ft_to_u64(gs_re_save.reentrant_end) == ft_to_u64(ft_2026_end));

    // Reentrant Release dropping caller's last external reference during Load -> no UAF.
    CHECK(com_release(date_obj) == 1u); // only 1 ref left (held via ps_obj)
    guest_stream gs_re_load;
    init_guest_stream(&gs_re_load, payload_alt, sizeof(payload_alt));
    gs_re_load.reentrant_target = ps_obj;
    gs_re_load.reentrant_release_on_read = 2;
    CHECK(ps_load(ps_obj, &gs_re_load) == S_OK);
    CHECK(gs_re_load.read_calls == 3);
    // The callback released the last external reference. Load pinned the
    // private state until the final transfer finished.

    CHECK(VirtualFree(region, 0, MEM_RELEASE) != 0);
    puts("PASS zero_date226");
    return 0;
}
