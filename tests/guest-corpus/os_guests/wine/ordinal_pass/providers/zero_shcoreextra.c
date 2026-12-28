// Dynamic Win64 guest checks for newly verified shcore.dll private stream
// export: #106 (StreamCopyTo, ordinal-only; Microsoft Windows 10 SDK
// mmos/wpcoreutil.h and COM objidl.h IStream::CopyTo).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#ifndef STG_E_ACCESSDENIED
#define STG_E_ACCESSDENIED ((HRESULT)0x80030005L)
#endif
#ifndef STG_E_WRITEFAULT
#define STG_E_WRITEFAULT ((HRESULT)0x8003001DL)
#endif
#ifndef STG_E_READFAULT
#define STG_E_READFAULT ((HRESULT)0x8003001EL)
#endif
#ifndef STG_E_MEDIUMFULL
#define STG_E_MEDIUMFULL ((HRESULT)0x80030070L)
#endif

typedef HRESULT (WINAPI *stream_copy_to_fn)(
    void *pstmFrom,
    void *pstmTo,
    ULARGE_INTEGER cb,
    ULARGE_INTEGER *pcbRead,
    ULARGE_INTEGER *pcbWritten
);
typedef void *(WINAPI *create_mem_stream_fn)(const BYTE *, UINT);
typedef HRESULT (WINAPI *create_file_stream_ex_fn)(LPCWSTR, DWORD, DWORD, BOOL, void *, void **);
typedef HRESULT (WINAPI *istream_read_fn)(void *, void *, ULONG);
typedef HRESULT (WINAPI *istream_write_fn)(void *, const void *, ULONG);
typedef HRESULT (WINAPI *istream_reset_fn)(void *);
typedef HRESULT (WINAPI *istream_size_fn)(void *, ULARGE_INTEGER *);
typedef ULONG (WINAPI *com_release_fn)(void *);
typedef HRESULT (WINAPI *com_copy_to_fn)(void *, void *, ULARGE_INTEGER, ULARGE_INTEGER *, ULARGE_INTEGER *);

typedef struct com_obj {
    void **vt;
} com_obj;

static stream_copy_to_fn g_stream_copy_to = NULL;

static const GUID k_iid_iunknown = {
    0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_iid_seq_stream = {
    0x0c733a30, 0x2a1c, 0x11ce, {0xad, 0xe5, 0x00, 0xaa, 0x00, 0x44, 0x77, 0x3d}
};
static const GUID k_iid_istream = {
    0x0000000c, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};

typedef struct guest_stream {
    void **vt;
    LONG refs;
    BYTE *buf;
    ULONG len;
    ULONG cap;
    ULONG pos;
    ULONG max_read;
    ULONG max_write;
    BOOL fail_read;
    ULONG fail_read_at;
    HRESULT read_err;
    BOOL fail_write;
    ULONG fail_write_at;
    HRESULT write_err;
    BOOL stall_write;
    ULONG copy_to_calls;
} guest_stream;

static HRESULT WINAPI gs_qi(guest_stream *self, const GUID *riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!riid) return E_INVALIDARG;
    if (!memcmp(riid, &k_iid_iunknown, sizeof(GUID)) ||
        !memcmp(riid, &k_iid_seq_stream, sizeof(GUID)) ||
        !memcmp(riid, &k_iid_istream, sizeof(GUID))) {
        self->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gs_addref(guest_stream *self) {
    return (ULONG)(++self->refs);
}

static ULONG WINAPI gs_release(guest_stream *self) {
    return (ULONG)(--self->refs);
}

static HRESULT WINAPI gs_read(guest_stream *self, void *pv, ULONG cb, ULONG *pcb_read) {
    if (self->fail_read && self->pos >= self->fail_read_at) {
        if (pcb_read) *pcb_read = 0;
        return self->read_err;
    }
    ULONG avail = self->pos < self->len ? self->len - self->pos : 0;
    ULONG take = cb < avail ? cb : avail;
    if (self->max_read && take > self->max_read) {
        take = self->max_read;
    }
    if (take) {
        memcpy(pv, self->buf + self->pos, take);
        self->pos += take;
    }
    if (pcb_read) *pcb_read = take;
    return (take == 0 && cb != 0) ? S_FALSE : S_OK;
}

static HRESULT WINAPI gs_write(guest_stream *self, const void *pv, ULONG cb, ULONG *pcb_written) {
    if (self->stall_write) {
        if (pcb_written) *pcb_written = 0;
        return S_OK;
    }
    if (self->fail_write) {
        ULONG room = self->pos < self->fail_write_at ? self->fail_write_at - self->pos : 0;
        ULONG take = cb < room ? cb : room;
        if (take > self->cap - self->pos) take = self->cap - self->pos;
        if (take) {
            memcpy(self->buf + self->pos, pv, take);
            self->pos += take;
            if (self->pos > self->len) self->len = self->pos;
        }
        if (pcb_written) *pcb_written = take;
        if (take < cb || self->pos >= self->fail_write_at) {
            return self->write_err;
        }
        return S_OK;
    }
    ULONG room = self->pos < self->cap ? self->cap - self->pos : 0;
    ULONG take = cb < room ? cb : room;
    if (self->max_write && take > self->max_write) {
        take = self->max_write;
    }
    if (take) {
        memcpy(self->buf + self->pos, pv, take);
        self->pos += take;
        if (self->pos > self->len) self->len = self->pos;
    }
    if (pcb_written) *pcb_written = take;
    return S_OK;
}

static HRESULT WINAPI gs_copy_to(
    guest_stream *self,
    void *pstm,
    ULARGE_INTEGER cb,
    ULARGE_INTEGER *pcb_read,
    ULARGE_INTEGER *pcb_written
) {
    self->copy_to_calls++;
    return g_stream_copy_to(self, pstm, cb, pcb_read, pcb_written);
}

static void *gs_vtable[8] = {
    (void *)gs_qi,
    (void *)gs_addref,
    (void *)gs_release,
    (void *)gs_read,
    (void *)gs_write,
    NULL,
    NULL,
    (void *)gs_copy_to,
};

static void *empty_vtable[8] = {
    (void *)gs_qi,
    (void *)gs_addref,
    (void *)gs_release,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
};

static ULONG release_obj(void *obj) {
    return ((com_release_fn)((com_obj *)obj)->vt[2])(obj);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE shcore = LoadLibraryW(L"shcore.dll");
    CHECK(shcore != NULL && is_port_builtin(shcore));

    // Verify ordinal-only visibility for SHCORE #106 (StreamCopyTo).
    g_stream_copy_to = (stream_copy_to_fn)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(106));
    CHECK(g_stream_copy_to != NULL);
    CHECK(GetProcAddress(shcore, "StreamCopyTo") == NULL);
    CHECK(GetProcAddress(shcore, "#106") == NULL);

    create_mem_stream_fn p_mem = (create_mem_stream_fn)(void *)GetProcAddress(shcore, "SHCreateMemStream");
    create_file_stream_ex_fn p_file_ex = (create_file_stream_ex_fn)(void *)GetProcAddress(shcore, "SHCreateStreamOnFileEx");
    istream_read_fn p_read = (istream_read_fn)(void *)GetProcAddress(shcore, "IStream_Read");
    istream_write_fn p_write = (istream_write_fn)(void *)GetProcAddress(shcore, "IStream_Write");
    istream_reset_fn p_reset = (istream_reset_fn)(void *)GetProcAddress(shcore, "IStream_Reset");
    istream_size_fn p_size = (istream_size_fn)(void *)GetProcAddress(shcore, "IStream_Size");
    CHECK(p_mem && p_file_ex && p_read && p_write && p_reset && p_size);

    // 1. Positive multi-chunk copy (> 4096 bytes), cursor preservation, unaligned outputs, EOF.
    static BYTE payload[9001];
    for (size_t i = 0; i < sizeof(payload); ++i) {
        payload[i] = (BYTE)((i * 37u + 11u) % 251u);
    }
    void *src = p_mem(payload, (UINT)sizeof(payload));
    void *dst = p_mem(NULL, 0);
    CHECK(src && dst);

    BYTE first = 0;
    CHECK(p_read(src, &first, 1) == S_OK && first == payload[0]);
    const BYTE prefix = 'Z';
    CHECK(p_write(dst, &prefix, 1) == S_OK);

    BYTE read_raw[10];
    BYTE write_raw[10];
    memset(read_raw, 0xaa, sizeof(read_raw));
    memset(write_raw, 0xbb, sizeof(write_raw));
    ULARGE_INTEGER *u_read = (ULARGE_INTEGER *)(read_raw + 1);
    ULARGE_INTEGER *u_write = (ULARGE_INTEGER *)(write_raw + 1);

    ULARGE_INTEGER cb;
    cb.QuadPart = 0;
    ULONGLONG seed = 0x1122334455667788ULL;
    memcpy(u_read, &seed, sizeof(seed));
    memcpy(u_write, &seed, sizeof(seed));
    CHECK(g_stream_copy_to(src, dst, cb, u_read, u_write) == S_OK);
    ULONGLONG got_r = 1, got_w = 1;
    memcpy(&got_r, u_read, sizeof(got_r));
    memcpy(&got_w, u_write, sizeof(got_w));
    CHECK(got_r == 0 && got_w == 0);
    CHECK(read_raw[0] == 0xaa && read_raw[9] == 0xaa);
    CHECK(write_raw[0] == 0xbb && write_raw[9] == 0xbb);

    cb.QuadPart = 5000;
    CHECK(g_stream_copy_to(src, dst, cb, u_read, u_write) == S_OK);
    memcpy(&got_r, u_read, sizeof(got_r));
    memcpy(&got_w, u_write, sizeof(got_w));
    CHECK(got_r == 5000 && got_w == 5000);
    CHECK(read_raw[0] == 0xaa && read_raw[9] == 0xaa);
    CHECK(write_raw[0] == 0xbb && write_raw[9] == 0xbb);

    cb.QuadPart = ~0ULL;
    CHECK(g_stream_copy_to(src, dst, cb, u_read, u_write) == S_OK);
    memcpy(&got_r, u_read, sizeof(got_r));
    memcpy(&got_w, u_write, sizeof(got_w));
    CHECK(got_r == 4000 && got_w == 4000);

    cb.QuadPart = 64;
    CHECK(g_stream_copy_to(src, dst, cb, u_read, u_write) == S_OK);
    memcpy(&got_r, u_read, sizeof(got_r));
    memcpy(&got_w, u_write, sizeof(got_w));
    CHECK(got_r == 0 && got_w == 0);

    ULARGE_INTEGER dst_size;
    dst_size.QuadPart = 0;
    CHECK(p_size(dst, &dst_size) == S_OK && dst_size.QuadPart == sizeof(payload));
    CHECK(p_reset(dst) == S_OK);
    static BYTE verify_buf[9001];
    memset(verify_buf, 0, sizeof(verify_buf));
    CHECK(p_read(dst, verify_buf, (ULONG)sizeof(verify_buf)) == S_OK);
    CHECK(verify_buf[0] == 'Z');
    CHECK(memcmp(verify_buf + 1, payload + 1, sizeof(payload) - 1) == 0);

    // Optional NULL pcbRead / pcbWritten combinations.
    CHECK(p_reset(src) == S_OK);
    void *dst2 = p_mem(NULL, 0);
    CHECK(dst2 != NULL);
    cb.QuadPart = 10;
    CHECK(g_stream_copy_to(src, dst2, cb, NULL, NULL) == S_OK);
    cb.QuadPart = 15;
    ULARGE_INTEGER only_r, only_w;
    only_r.QuadPart = 0;
    only_w.QuadPart = 0;
    CHECK(g_stream_copy_to(src, dst2, cb, &only_r, NULL) == S_OK && only_r.QuadPart == 15);
    cb.QuadPart = 20;
    CHECK(g_stream_copy_to(src, dst2, cb, NULL, &only_w) == S_OK && only_w.QuadPart == 20);
    CHECK(p_size(dst2, &dst_size) == S_OK && dst_size.QuadPart == 45);
    CHECK(release_obj(dst2) == 0);

    // 2. Guest COM IStream delegating CopyTo -> SHCORE #106 without recursion,
    //    with partial chunked reads (5 bytes) and writes (3 bytes).
    BYTE gsrc_data[32] = "0123456789abcdefXYZ";
    BYTE gdst_data[32];
    memset(gdst_data, 0, sizeof(gdst_data));
    guest_stream gsrc;
    memset(&gsrc, 0, sizeof(gsrc));
    gsrc.vt = gs_vtable;
    gsrc.refs = 1;
    gsrc.buf = gsrc_data;
    gsrc.len = 19;
    gsrc.cap = sizeof(gsrc_data);
    gsrc.max_read = 5;

    guest_stream gdst;
    memset(&gdst, 0, sizeof(gdst));
    gdst.vt = gs_vtable;
    gdst.refs = 1;
    gdst.buf = gdst_data;
    gdst.cap = sizeof(gdst_data);
    gdst.max_write = 3;

    cb.QuadPart = ~0ULL;
    only_r.QuadPart = 99;
    only_w.QuadPart = 99;
    CHECK(((com_copy_to_fn)gsrc.vt[7])(&gsrc, &gdst, cb, &only_r, &only_w) == S_OK);
    CHECK(gsrc.copy_to_calls == 1);
    CHECK(only_r.QuadPart == 19 && only_w.QuadPart == 19);
    CHECK(gdst.len == 19 && memcmp(gdst_data, "0123456789abcdefXYZ", 19) == 0);

    // 3. Negative checks: NULL / invalid pointers, E_NOTIMPL slots, read/write/stall errors.
    cb.QuadPart = 3;
    only_r.QuadPart = 77;
    only_w.QuadPart = 88;
    CHECK(g_stream_copy_to(NULL, dst, cb, &only_r, &only_w) == E_POINTER);
    CHECK(only_r.QuadPart == 0 && only_w.QuadPart == 0);

    cb.QuadPart = 0;
    only_r.QuadPart = 77;
    only_w.QuadPart = 88;
    CHECK(g_stream_copy_to(src, NULL, cb, &only_r, &only_w) == E_POINTER);
    CHECK(only_r.QuadPart == 0 && only_w.QuadPart == 0);

    cb.QuadPart = 3;
    CHECK(g_stream_copy_to((void *)(uintptr_t)1, dst, cb, &only_r, &only_w) == E_POINTER);
    CHECK(g_stream_copy_to(src, (void *)(uintptr_t)1, cb, &only_r, &only_w) == E_POINTER);

    // Invalid pcbWritten leaves valid pcbRead untouched.
    only_r.QuadPart = 55;
    CHECK(g_stream_copy_to(src, dst, cb, &only_r, (ULARGE_INTEGER *)(uintptr_t)1) == E_POINTER);
    CHECK(only_r.QuadPart == 55);
    CHECK(g_stream_copy_to(src, dst, cb, (ULARGE_INTEGER *)(uintptr_t)1, &only_w) == E_POINTER);

    com_obj empty_obj;
    empty_obj.vt = empty_vtable;
    only_r.QuadPart = 12;
    only_w.QuadPart = 34;
    CHECK(g_stream_copy_to(&empty_obj, dst, cb, &only_r, &only_w) == E_NOTIMPL);
    CHECK(only_r.QuadPart == 0 && only_w.QuadPart == 0);
    only_r.QuadPart = 12;
    only_w.QuadPart = 34;
    CHECK(g_stream_copy_to(src, &empty_obj, cb, &only_r, &only_w) == E_NOTIMPL);
    CHECK(only_r.QuadPart == 0 && only_w.QuadPart == 0);

    // Mid-read failure preserves exact HRESULT and bytes already copied.
    gsrc.pos = 0;
    gsrc.max_read = 4;
    gsrc.fail_read = TRUE;
    gsrc.fail_read_at = 4;
    gsrc.read_err = STG_E_READFAULT;
    gdst.pos = 0;
    gdst.len = 0;
    gdst.max_write = 16;
    cb.QuadPart = 10;
    CHECK(g_stream_copy_to(&gsrc, &gdst, cb, &only_r, &only_w) == STG_E_READFAULT);
    CHECK(only_r.QuadPart == 4 && only_w.QuadPart == 4);
    CHECK(gdst.len == 4 && memcmp(gdst_data, "0123", 4) == 0);

    // Mid-write failure after partial bytes preserves HRESULT and separate read/write counts.
    gsrc.pos = 0;
    gsrc.fail_read = FALSE;
    gsrc.max_read = 10;
    gdst.pos = 0;
    gdst.len = 0;
    gdst.fail_write = TRUE;
    gdst.fail_write_at = 5;
    gdst.write_err = STG_E_MEDIUMFULL;
    cb.QuadPart = 10;
    CHECK(g_stream_copy_to(&gsrc, &gdst, cb, &only_r, &only_w) == STG_E_MEDIUMFULL);
    CHECK(only_r.QuadPart == 10 && only_w.QuadPart == 5);
    CHECK(gdst.len == 5 && memcmp(gdst_data, "01234", 5) == 0);

    // Zero-progress Write fails cleanly with STG_E_WRITEFAULT.
    gsrc.pos = 0;
    gdst.fail_write = FALSE;
    gdst.stall_write = TRUE;
    cb.QuadPart = 4;
    CHECK(g_stream_copy_to(&gsrc, &gdst, cb, &only_r, &only_w) == STG_E_WRITEFAULT);
    CHECK(only_r.QuadPart == 4 && only_w.QuadPart == 0);

    // Read-only file stream rejects writes with STG_E_ACCESSDENIED (isolated temp dir).
    WCHAR temp_dir[MAX_PATH], temp_file[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 32 && GetTempFileNameW(temp_dir, L"shc", 0, temp_file));
    void *ro_file = NULL;
    CHECK(p_file_ex(temp_file, 0 /* STGM_READ */, 0, FALSE, NULL, &ro_file) == S_OK && ro_file != NULL);
    CHECK(p_reset(src) == S_OK);
    cb.QuadPart = 8;
    CHECK(g_stream_copy_to(src, ro_file, cb, &only_r, &only_w) == STG_E_ACCESSDENIED);
    CHECK(only_r.QuadPart == 8 && only_w.QuadPart == 0);
    CHECK(release_obj(ro_file) == 0);
    CHECK(DeleteFileW(temp_file));

    CHECK(release_obj(dst) == 0);
    CHECK(release_obj(src) == 0);
    CHECK(FreeLibrary(shcore));

    puts("PASS zero_shcoreextra");
    return 0;
}
