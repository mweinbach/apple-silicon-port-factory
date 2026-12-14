// Win64 guest test for D3DXCreateCompressedAnimationSet (d3dx9_24..43)
// and D3DXGatherFragments{,FromFileA,FromFileW,FromResourceA,FromResourceW}
// + ID3DXFragmentLinker collection round-trips (d3dx9_24..41).
#undef _WIN32_WINNT
#include "check.h"
#include <math.h>

#define INVALIDCALL ((HRESULT)0x8876086c)
#define INVALIDDATA ((HRESULT)0x88760b59)
#define NOTFOUND    ((HRESULT)0x88760866)
#define METHOD(obj, slot, type) ((type)(*(void ***)(obj))[slot])

typedef struct {
    float Time;
    void *pCallbackData;
} D3DXKEY_CALLBACK_T;

typedef struct {
    float x, y, z;
} vec3_t;

typedef struct {
    float x, y, z, w;
} quat_t;

typedef struct {
    const char *Name;
    const char *Definition;
} D3DXMACRO_T;

typedef struct {
    const char *Name;
    DWORD Target;
} D3DXFRAGMENT_DESC_T;

typedef HRESULT (WINAPI *create_buffer_fn)(DWORD, void **);
typedef HRESULT (WINAPI *create_compressed_fn)(
    const char *, double, DWORD, void *, UINT, const D3DXKEY_CALLBACK_T *, void **);
typedef HRESULT (WINAPI *create_ctrl_fn)(UINT, UINT, UINT, UINT, void **);
typedef HRESULT (WINAPI *create_linker_fn)(void *, UINT, void **);
typedef HRESULT (WINAPI *create_linker_ex_fn)(void *, UINT, DWORD, void **);
typedef HRESULT (WINAPI *gather_fn)(
    const char *, UINT, const D3DXMACRO_T *, void *, DWORD, void **, void **);
typedef HRESULT (WINAPI *gather_file_a_fn)(
    const char *, const D3DXMACRO_T *, void *, DWORD, void **, void **);
typedef HRESULT (WINAPI *gather_file_w_fn)(
    const WCHAR *, const D3DXMACRO_T *, void *, DWORD, void **, void **);
typedef HRESULT (WINAPI *gather_res_a_fn)(
    HMODULE, const char *, const D3DXMACRO_T *, void *, DWORD, void **, void **);
typedef HRESULT (WINAPI *gather_res_w_fn)(
    HMODULE, const WCHAR *, const D3DXMACRO_T *, void *, DWORD, void **, void **);

typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *ref_fn)(void *);
typedef const char *(WINAPI *cstr_fn)(void *);
typedef double  (WINAPI *dbl_fn)(void *);
typedef double  (WINAPI *dbl1_fn)(void *, double);
typedef UINT    (WINAPI *uint_fn)(void *);
typedef DWORD   (WINAPI *dword_fn)(void *);
typedef void   *(WINAPI *ptr_fn)(void *);
typedef HRESULT (WINAPI *out_ptr_fn)(void *, void **);
typedef HRESULT (WINAPI *name_by_idx_fn)(void *, UINT, const char **);
typedef HRESULT (WINAPI *idx_by_name_fn)(void *, const char *, UINT *);
typedef HRESULT (WINAPI *get_srt_fn)(void *, double, UINT, vec3_t *, quat_t *, vec3_t *);
typedef HRESULT (WINAPI *get_cb_fn)(void *, double, DWORD, double *, void **);
typedef HRESULT (WINAPI *get_cb_keys_fn)(void *, D3DXKEY_CALLBACK_T *);
typedef HRESULT (WINAPI *reg_set_fn)(void *, void *);
typedef HRESULT (WINAPI *get_set_name_fn)(void *, const char *, void **);
typedef HRESULT (WINAPI *set_track_set_fn)(void *, UINT, void *);
typedef HRESULT (WINAPI *set_track_en_fn)(void *, UINT, BOOL);
typedef HRESULT (WINAPI *advance_fn)(void *, double, void *);

typedef const char *(WINAPI *frag_by_idx_fn)(void *, UINT);
typedef const char *(WINAPI *frag_by_name_fn)(void *, const char *);
typedef HRESULT (WINAPI *frag_desc_fn)(void *, const char *, D3DXFRAGMENT_DESC_T *);
typedef HRESULT (WINAPI *frag_add_fn)(void *, const DWORD *);
typedef HRESULT (WINAPI *frag_get_fn)(void *, const char *, void **);
typedef HRESULT (WINAPI *frag_link_fn)(void *, const char *, DWORD, const char *const *, UINT, void **, void **);
typedef HRESULT (WINAPI *simple_fn)(void *);

typedef HANDLE (WINAPI *begin_res_fn)(LPCWSTR, BOOL);
typedef BOOL   (WINAPI *update_res_a_fn)(HANDLE, LPCSTR, LPCSTR, WORD, void *, DWORD);
typedef BOOL   (WINAPI *end_res_fn)(HANDLE, BOOL);

static const GUID IID_UNKNOWN_G = {
    0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID IID_ANIM_SET = {
    0x698cfb3f, 0x9289, 0x4d95, {0x9a, 0x57, 0x33, 0xa9, 0x4b, 0x5a, 0x65, 0xf9}
};
static const GUID IID_COMPRESSED_SET = {
    0x6cc2480d, 0x3808, 0x4739, {0x9f, 0x88, 0xde, 0x49, 0xfa, 0xcd, 0x8d, 0x4c}
};
static const GUID IID_BOGUS = {
    0x11111111, 0x2222, 0x3333, {0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb}
};

// Mock guest ID3DXBuffer to verify COM dispatch on caller-provided buffers.
typedef struct {
    void **vt;
    ULONG refs;
    const BYTE *data;
    DWORD size;
    DWORD ptr_calls;
    DWORD size_calls;
} mock_buf_t;

static ULONG WINAPI mb_add(mock_buf_t *b) { return ++b->refs; }
static ULONG WINAPI mb_rel(mock_buf_t *b) { return --b->refs; }
static void *WINAPI mb_ptr(mock_buf_t *b) { b->ptr_calls++; return (void *)b->data; }
static DWORD WINAPI mb_size(mock_buf_t *b) { b->size_calls++; return b->size; }

// Mock ID3DXAnimationCallbackHandler.
typedef struct {
    void **vt;
    UINT count;
    UINT last_track;
    void *last_data;
} mock_cb_handler_t;

static HRESULT WINAPI cb_handle(mock_cb_handler_t *h, UINT track, void *data) {
    h->count++;
    h->last_track = track;
    h->last_data = data;
    return S_OK;
}

// Mock IDirect3DDevice9 for ID3DXFragmentLinker.
typedef struct {
    void **vt;
    ULONG refs;
} mock_dev_t;

static ULONG WINAPI dev_add(mock_dev_t *d) { return ++d->refs; }
static ULONG WINAPI dev_rel(mock_dev_t *d) { return --d->refs; }

// Mock ID3DXInclude for D3DXGatherFragments.
typedef struct {
    void **vt;
    UINT open_calls;
    UINT close_calls;
} mock_include_t;

static const char INC_HLSL[] =
    "float4 ShadePS(float4 c : COLOR0) : COLOR0 { return c; }\n"
    "pixelfragment ShadeFrag = compile_fragment ps_2_0 ShadePS();\n";

static HRESULT WINAPI inc_open(
    mock_include_t *inc,
    DWORD include_type,
    const char *filename,
    const void *parent_data,
    const void **out_data,
    UINT *out_bytes)
{
    (void)include_type;
    (void)parent_data;
    if (!filename || strcmp(filename, "inc_frag.hlsl") != 0) return E_FAIL;
    inc->open_calls++;
    *out_data = INC_HLSL;
    *out_bytes = (UINT)(sizeof(INC_HLSL) - 1);
    return S_OK;
}

static HRESULT WINAPI inc_close(mock_include_t *inc, const void *data) {
    if (data != INC_HLSL) return E_FAIL;
    inc->close_calls++;
    return S_OK;
}

static void put16(BYTE *p, WORD w) { memcpy(p, &w, 2); }
static void put32(BYTE *p, DWORD d) { memcpy(p, &d, 4); }

static int test_compressed_animation_set(void) {
    create_compressed_fn create_comp = NULL;
    create_buffer_fn create_buf = NULL;
    create_ctrl_fn create_ctrl = NULL;

    BYTE payload[11] = {0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb};
    void *mb_vt[5] = {NULL, (void *)mb_add, (void *)mb_rel, (void *)mb_ptr, (void *)mb_size};
    mock_buf_t guest_buf = {mb_vt, 1, payload, sizeof(payload), 0, 0};
    mock_buf_t empty_buf = {mb_vt, 1, payload, 0, 0, 0};

    // Exercise each versioned forward, including the mixed float/integer ABI.
    for (int sdk = 24; sdk <= 43; sdk++) {
        char dll[] = "d3dx9_00.dll";
        dll[6] = '0' + sdk / 10;
        dll[7] = '0' + sdk % 10;
        HMODULE mod = LoadLibraryA(dll);
        CHECK(mod != NULL);
        create_compressed_fn fn = (create_compressed_fn)(void *)GetProcAddress(mod, "D3DXCreateCompressedAnimationSet");
        CHECK(fn != NULL);
        void *tmp = NULL;
        CHECK(fn("Smoke", 30.0, 0, &guest_buf, 0, NULL, &tmp) == S_OK && tmp != NULL);
        CHECK(strcmp(METHOD(tmp, 3, cstr_fn)(tmp), "Smoke") == 0);
        CHECK(METHOD(tmp, 2, ref_fn)(tmp) == 0);
        if (sdk == 43) {
            create_comp = fn;
            create_buf = (create_buffer_fn)(void *)GetProcAddress(mod, "D3DXCreateBuffer");
            create_ctrl = (create_ctrl_fn)(void *)GetProcAddress(mod, "D3DXCreateAnimationController");
        }
    }
    CHECK(create_comp && create_buf && create_ctrl);
    CHECK(guest_buf.ptr_calls == 20 && guest_buf.size_calls == 20 && guest_buf.refs == 1);

    // Negative factory checks.
    void *set = (void *)0xdead;
    CHECK(create_comp("A", 10.0, 0, &guest_buf, 0, NULL, NULL) == INVALIDCALL);
    CHECK(create_comp(NULL, 10.0, 0, &guest_buf, 0, NULL, &set) == INVALIDCALL && set == NULL);
    CHECK(create_comp("A", 0.0, 0, &guest_buf, 0, NULL, &set) == INVALIDCALL && set == NULL);
    CHECK(create_comp("A", -5.0, 0, &guest_buf, 0, NULL, &set) == INVALIDCALL && set == NULL);
    CHECK(create_comp("A", (double)NAN, 0, &guest_buf, 0, NULL, &set) == INVALIDCALL && set == NULL);
    CHECK(create_comp("A", 10.0, 3, &guest_buf, 0, NULL, &set) == INVALIDCALL && set == NULL);
    CHECK(create_comp("A", 10.0, 0, NULL, 0, NULL, &set) == INVALIDCALL && set == NULL);
    CHECK(create_comp("A", 10.0, 0, &empty_buf, 0, NULL, &set) == INVALIDCALL && set == NULL);
    CHECK(create_comp("A", 10.0, 0, &guest_buf, 1, NULL, &set) == INVALIDCALL && set == NULL);

    // Create via native D3DXCreateBuffer with callbacks and unaligned output pointer.
    void *d3dx_buf = NULL;
    CHECK(create_buf(sizeof(payload), &d3dx_buf) == S_OK && d3dx_buf != NULL);
    BYTE *dst_p = (BYTE *)METHOD(d3dx_buf, 3, ptr_fn)(d3dx_buf);
    CHECK(dst_p != NULL && METHOD(d3dx_buf, 4, dword_fn)(d3dx_buf) == sizeof(payload));
    memcpy(dst_p, payload, sizeof(payload));

    char mutable_name[16] = "WalkClip";
    D3DXKEY_CALLBACK_T keys[2] = {
        {5.0f,  (void *)(uintptr_t)0x1111222233334444ULL},
        {20.0f, (void *)(uintptr_t)0x5555666677778888ULL},
    };
    BYTE out_raw[16];
    memset(out_raw, 0xaa, sizeof(out_raw));
    void **unaligned_out = (void **)(out_raw + 1);
    CHECK(create_comp(mutable_name, 10.0, 2, d3dx_buf, 2, keys, unaligned_out) == S_OK);
    CHECK(out_raw[0] == 0xaa && out_raw[9] == 0xaa);
    memcpy(&set, unaligned_out, sizeof(set));
    CHECK(set != NULL);

    // Mutate and release inputs after creation; owned data must remain intact.
    memset(mutable_name, 0, sizeof(mutable_name));
    memset(keys, 0, sizeof(keys));
    memset(dst_p, 0, sizeof(payload));
    CHECK(METHOD(d3dx_buf, 2, ref_fn)(d3dx_buf) == 0);

    // QueryInterface chain.
    void *qi = NULL;
    CHECK(METHOD(set, 0, qi_fn)(set, &IID_UNKNOWN_G, &qi) == S_OK && qi == set);
    CHECK(METHOD(qi, 2, ref_fn)(qi) == 1);
    CHECK(METHOD(set, 0, qi_fn)(set, &IID_ANIM_SET, &qi) == S_OK && qi == set);
    CHECK(METHOD(qi, 2, ref_fn)(qi) == 1);
    CHECK(METHOD(set, 0, qi_fn)(set, &IID_COMPRESSED_SET, &qi) == S_OK && qi == set);
    CHECK(METHOD(qi, 2, ref_fn)(qi) == 1);
    CHECK(METHOD(set, 0, qi_fn)(set, &IID_BOGUS, &qi) == E_NOINTERFACE && qi == NULL);
    CHECK(METHOD(set, 0, qi_fn)(set, &IID_COMPRESSED_SET, NULL) == E_POINTER);

    // Name, timing, playback type, periodic position.
    CHECK(strcmp(METHOD(set, 3, cstr_fn)(set), "WalkClip") == 0);
    CHECK(fabs(METHOD(set, 4, dbl_fn)(set) - 2.0) < 1e-9);
    CHECK(fabs(METHOD(set, 5, dbl1_fn)(set, 2.5) - 1.5) < 1e-9);
    CHECK(METHOD(set, 5, dbl1_fn)(set, (double)NAN) == 0.0);
    CHECK(METHOD(set, 6, uint_fn)(set) == 0);
    CHECK(METHOD(set, 11, dword_fn)(set) == 2);
    CHECK(fabs(METHOD(set, 12, dbl_fn)(set) - 10.0) < 1e-9);

    // GetCompressedData round-trip into unaligned out pointer.
    CHECK(METHOD(set, 13, out_ptr_fn)(set, NULL) == INVALIDCALL);
    memset(out_raw, 0xbb, sizeof(out_raw));
    CHECK(METHOD(set, 13, out_ptr_fn)(set, unaligned_out) == S_OK);
    CHECK(out_raw[0] == 0xbb && out_raw[9] == 0xbb);
    void *got_buf = NULL;
    memcpy(&got_buf, unaligned_out, sizeof(got_buf));
    CHECK(got_buf != NULL);
    CHECK(METHOD(got_buf, 4, dword_fn)(got_buf) == sizeof(payload));
    CHECK(memcmp(METHOD(got_buf, 3, ptr_fn)(got_buf), payload, sizeof(payload)) == 0);
    CHECK(METHOD(got_buf, 2, ref_fn)(got_buf) == 0);

    // Callback keys (unaligned buffer preserving 4-byte Win64 padding).
    CHECK(METHOD(set, 14, uint_fn)(set) == 2);
    BYTE key_raw[36];
    memset(key_raw, 0xcc, sizeof(key_raw));
    CHECK(METHOD(set, 15, get_cb_keys_fn)(set, (D3DXKEY_CALLBACK_T *)(key_raw + 1)) == S_OK);
    D3DXKEY_CALLBACK_T k0, k1;
    memcpy(&k0, key_raw + 1, sizeof(k0));
    memcpy(&k1, key_raw + 1 + sizeof(k0), sizeof(k1));
    CHECK(k0.Time == 5.0f && (uintptr_t)k0.pCallbackData == 0x1111222233334444ULL);
    CHECK(k1.Time == 20.0f && (uintptr_t)k1.pCallbackData == 0x5555666677778888ULL);
    CHECK(key_raw[0] == 0xcc && key_raw[5] == 0xcc && key_raw[6] == 0xcc && key_raw[7] == 0xcc && key_raw[8] == 0xcc);
    CHECK(key_raw[33] == 0xcc);

    // GetCallback forward, reflected pingpong, reverse, and invalid flags.
    double cb_pos = -1.0;
    void *cb_data = NULL;
    CHECK(METHOD(set, 10, get_cb_fn)(set, 0.0, 0, &cb_pos, &cb_data) == S_OK);
    CHECK(fabs(cb_pos - 0.5) < 1e-9 && (uintptr_t)cb_data == 0x1111222233334444ULL);
    CHECK(METHOD(set, 10, get_cb_fn)(set, 2.0, 1, &cb_pos, &cb_data) == S_OK);
    CHECK(fabs(cb_pos - 3.5) < 1e-9 && (uintptr_t)cb_data == 0x1111222233334444ULL);
    CHECK(METHOD(set, 10, get_cb_fn)(set, 2.0, 3, &cb_pos, &cb_data) == S_OK);
    CHECK(fabs(cb_pos - 0.5) < 1e-9 && (uintptr_t)cb_data == 0x1111222233334444ULL);
    CHECK(METHOD(set, 10, get_cb_fn)(set, 0.0, 0x80, &cb_pos, &cb_data) == INVALIDCALL);

    // Animation track queries and honest E_NOTIMPL on GetSRT.
    const char *aname = NULL;
    UINT aidx = 99;
    vec3_t s, t;
    quat_t r;
    CHECK(METHOD(set, 7, name_by_idx_fn)(set, 0, &aname) == INVALIDCALL);
    CHECK(METHOD(set, 8, idx_by_name_fn)(set, "Bone0", &aidx) == NOTFOUND);
    CHECK(METHOD(set, 8, idx_by_name_fn)(set, NULL, &aidx) == INVALIDCALL);
    CHECK(METHOD(set, 9, get_srt_fn)(set, (double)NAN, 0, &s, &r, &t) == INVALIDCALL);
    CHECK(METHOD(set, 9, get_srt_fn)(set, 0.5, 0, NULL, &r, &t) == INVALIDCALL);
    CHECK(METHOD(set, 9, get_srt_fn)(set, 0.5, 0, &s, &r, &t) == E_NOTIMPL);

    // Controller integration + AdvanceTime callback dispatch.
    void *ctrl = NULL;
    CHECK(create_ctrl(4, 4, 2, 8, &ctrl) == S_OK && ctrl != NULL);
    CHECK(METHOD(ctrl, 8, reg_set_fn)(ctrl, set) == S_OK);
    CHECK(METHOD(ctrl, 10, uint_fn)(ctrl) == 1);
    void *found_set = NULL;
    CHECK(METHOD(ctrl, 12, get_set_name_fn)(ctrl, "WalkClip", &found_set) == S_OK && found_set == set);
    CHECK(METHOD(found_set, 2, ref_fn)(found_set) == 2);
    CHECK(METHOD(ctrl, 16, set_track_set_fn)(ctrl, 0, set) == S_OK);
    CHECK(METHOD(ctrl, 22, set_track_en_fn)(ctrl, 0, TRUE) == S_OK);

    void *cb_vt[1] = {(void *)cb_handle};
    mock_cb_handler_t handler = {cb_vt, 0, 99, NULL};
    CHECK(METHOD(ctrl, 13, advance_fn)(ctrl, 1.0, &handler) == S_OK);
    CHECK(handler.count == 1 && handler.last_track == 0 && (uintptr_t)handler.last_data == 0x1111222233334444ULL);

    CHECK(METHOD(ctrl, 9, reg_set_fn)(ctrl, set) == S_OK);
    CHECK(METHOD(ctrl, 2, ref_fn)(ctrl) == 0);
    CHECK(METHOD(set, 2, ref_fn)(set) == 0);
    return 0;
}

static int test_gather_fragments_and_linker(void) {
    // Verify SDK 24..41 availability and SDK 42..43 absence for all 5 gather exports.
    const char *present_dlls[] = {"d3dx9_24.dll", "d3dx9_36.dll", "d3dx9_41.dll"};
    const char *absent_dlls[] = {"d3dx9_42.dll", "d3dx9_43.dll"};
    const char *names[5] = {
        "D3DXGatherFragments",
        "D3DXGatherFragmentsFromFileA",
        "D3DXGatherFragmentsFromFileW",
        "D3DXGatherFragmentsFromResourceA",
        "D3DXGatherFragmentsFromResourceW",
    };

    HMODULE m41 = NULL;
    for (int i = 0; i < 3; i++) {
        HMODULE mod = LoadLibraryA(present_dlls[i]);
        CHECK(mod != NULL);
        for (int j = 0; j < 5; j++) {
            CHECK(GetProcAddress(mod, names[j]) != NULL);
        }
        if (i == 2) m41 = mod;
    }
    for (int i = 0; i < 2; i++) {
        HMODULE mod = LoadLibraryA(absent_dlls[i]);
        CHECK(mod != NULL);
        for (int j = 0; j < 5; j++) {
            CHECK(GetProcAddress(mod, names[j]) == NULL);
        }
    }

    gather_fn gather = (gather_fn)(void *)GetProcAddress(m41, "D3DXGatherFragments");
    gather_file_a_fn gather_fa = (gather_file_a_fn)(void *)GetProcAddress(m41, "D3DXGatherFragmentsFromFileA");
    gather_file_w_fn gather_fw = (gather_file_w_fn)(void *)GetProcAddress(m41, "D3DXGatherFragmentsFromFileW");
    gather_res_a_fn gather_ra = (gather_res_a_fn)(void *)GetProcAddress(m41, "D3DXGatherFragmentsFromResourceA");
    gather_res_w_fn gather_rw = (gather_res_w_fn)(void *)GetProcAddress(m41, "D3DXGatherFragmentsFromResourceW");
    create_linker_fn create_linker = (create_linker_fn)(void *)GetProcAddress(m41, "D3DXCreateFragmentLinker");
    create_linker_ex_fn create_linker_ex = (create_linker_ex_fn)(void *)GetProcAddress(m41, "D3DXCreateFragmentLinkerEx");
    CHECK(gather && gather_fa && gather_fw && gather_ra && gather_rw && create_linker && create_linker_ex);

    // Negative gather calls across all 5 entry points.
    void *buf = (void *)0x1234, *err = (void *)0x5678;
    CHECK(gather(NULL, 10, NULL, NULL, 0, &buf, &err) == INVALIDCALL && buf == NULL && err == NULL);
    CHECK(gather("x", 0, NULL, NULL, 0, &buf, &err) == INVALIDCALL);
    CHECK(gather("x", 1, NULL, NULL, 0, NULL, &err) == INVALIDCALL);
    CHECK(gather_fa(NULL, NULL, NULL, 0, &buf, &err) == INVALIDCALL);
    CHECK(gather_fw(NULL, NULL, NULL, 0, &buf, &err) == INVALIDCALL);
    CHECK(gather_ra(NULL, NULL, NULL, NULL, 0, &buf, &err) == INVALIDCALL);
    CHECK(gather_rw(NULL, NULL, NULL, NULL, 0, &buf, &err) == INVALIDCALL);
    CHECK(gather_fa("C:\\nonexistent_d3dx_frag_file.hlsl", NULL, NULL, 0, &buf, &err) == INVALIDDATA);
    CHECK(gather_fw(L"C:\\nonexistent_d3dx_frag_file.hlsl", NULL, NULL, 0, &buf, &err) == INVALIDDATA);
    CHECK(gather_ra(NULL, "NO_SUCH_FRAG_RES", NULL, NULL, 0, &buf, &err) == INVALIDDATA);
    CHECK(gather_rw(NULL, L"NO_SUCH_FRAG_RES", NULL, NULL, 0, &buf, &err) == INVALIDDATA);

    const char bad_src[] = "float4 F() : COLOR0 { return 0; }\nvertexfragment Bad = compile_fragment ps_2_0 F();";
    CHECK(gather(bad_src, (UINT)(sizeof(bad_src) - 1), NULL, NULL, 0, &buf, &err) == E_FAIL);
    CHECK(buf == NULL && err != NULL);
    CHECK(METHOD(err, 2, ref_fn)(err) == 0);
    err = NULL;

    // Positive D3DXGatherFragments with D3DXMACRO defines and guest ID3DXInclude callbacks.
    const char main_src[] =
        "#ifdef USE_INCLUDE\n"
        "#include \"inc_frag.hlsl\"\n"
        "#endif\n"
        "float4 TransformVS(float4 p : POSITION) : POSITION { return p; }\n"
        "vertexfragment TransformFrag = compile_fragment vs_2_0 TransformVS();\n";
    D3DXMACRO_T defines[2] = {
        {"USE_INCLUDE", "1"},
        {NULL, NULL},
    };
    void *inc_vt[2] = {(void *)inc_open, (void *)inc_close};
    mock_include_t inc = {inc_vt, 0, 0};

    BYTE out_raw[16];
    memset(out_raw, 0xdd, sizeof(out_raw));
    void **unaligned_out = (void **)(out_raw + 1);
    CHECK(gather(main_src, (UINT)(sizeof(main_src) - 1), defines, &inc, 0x4, unaligned_out, &err) == S_OK);
    CHECK(out_raw[0] == 0xdd && out_raw[9] == 0xdd && err == NULL);
    CHECK(inc.open_calls == 1 && inc.close_calls == 1);
    memcpy(&buf, unaligned_out, sizeof(buf));
    CHECK(buf != NULL);

    const DWORD *stream = (const DWORD *)METHOD(buf, 3, ptr_fn)(buf);
    DWORD stream_bytes = METHOD(buf, 4, dword_fn)(buf);
    CHECK(stream != NULL && stream_bytes >= 20 && (stream_bytes % 4) == 0);

    // Exercise ID3DXFragmentLinker collection methods with gathered buffer.
    void *dev_vt[3] = {NULL, (void *)dev_add, (void *)dev_rel};
    mock_dev_t dev = {dev_vt, 1};
    void *linker = NULL;
    CHECK(create_linker_ex(&dev, 512, 0, &linker) == S_OK && linker != NULL && dev.refs == 2);

    // Reject unknown external legacy stream with E_NOTIMPL and corrupt stream with D3DXERR_INVALIDDATA.
    DWORD foreign[4] = {0xffff0200u, 0x0000ffffu, 0, 0};
    CHECK(METHOD(linker, 8, frag_add_fn)(linker, foreign) == E_NOTIMPL);
    CHECK(METHOD(linker, 4, uint_fn)(linker) == 0);

    DWORD copy[1024];
    CHECK(stream_bytes <= sizeof(copy));
    memcpy(copy, stream, stream_bytes);
    CHECK(METHOD(linker, 8, frag_add_fn)(linker, copy) == E_NOTIMPL);
    BYTE *live = (BYTE *)stream;
    live[0] ^= 1;
    CHECK(METHOD(linker, 8, frag_add_fn)(linker, stream) == INVALIDDATA);
    live[0] ^= 1;
    CHECK(METHOD(linker, 4, uint_fn)(linker) == 0);

    // Add valid gathered fragments.
    CHECK(METHOD(linker, 8, frag_add_fn)(linker, stream) == S_OK);
    CHECK(METHOD(linker, 4, uint_fn)(linker) == 2);
    CHECK(METHOD(linker, 8, frag_add_fn)(linker, stream) == INVALIDDATA);
    CHECK(METHOD(linker, 4, uint_fn)(linker) == 2);

    const char *h0 = METHOD(linker, 5, frag_by_idx_fn)(linker, 0);
    const char *h1 = METHOD(linker, 5, frag_by_idx_fn)(linker, 1);
    CHECK(h0 && h1 && METHOD(linker, 5, frag_by_idx_fn)(linker, 2) == NULL);
    CHECK(METHOD(linker, 6, frag_by_name_fn)(linker, "ShadeFrag") == h0);
    CHECK(METHOD(linker, 6, frag_by_name_fn)(linker, "TransformFrag") == h1);
    CHECK(METHOD(linker, 6, frag_by_name_fn)(linker, "NoSuchFrag") == NULL);

    // GetFragmentDesc into unaligned buffer preserving trailing padding.
    BYTE desc_raw[20];
    memset(desc_raw, 0xee, sizeof(desc_raw));
    CHECK(METHOD(linker, 7, frag_desc_fn)(linker, h1, (D3DXFRAGMENT_DESC_T *)(desc_raw + 1)) == S_OK);
    D3DXFRAGMENT_DESC_T d1;
    memcpy(&d1, desc_raw + 1, sizeof(d1));
    CHECK(d1.Name == h1 && strcmp(d1.Name, "TransformFrag") == 0 && d1.Target == 0xfffe0200u);
    CHECK(desc_raw[0] == 0xee && desc_raw[13] == 0xee && desc_raw[14] == 0xee && desc_raw[15] == 0xee && desc_raw[16] == 0xee);
    CHECK(desc_raw[17] == 0xee);

    // GetFragment and GetAllFragments round-trip into a second linker.
    void *one_buf = NULL, *all_buf = NULL, *linker2 = NULL;
    CHECK(METHOD(linker, 10, frag_get_fn)(linker, h0, &one_buf) == S_OK && one_buf != NULL);
    CHECK(METHOD(linker, 9, out_ptr_fn)(linker, &all_buf) == S_OK && all_buf != NULL);
    CHECK(create_linker(&dev, 256, &linker2) == S_OK && linker2 != NULL);
    CHECK(METHOD(linker2, 8, frag_add_fn)(linker2, (const DWORD *)METHOD(one_buf, 3, ptr_fn)(one_buf)) == S_OK);
    CHECK(METHOD(linker2, 4, uint_fn)(linker2) == 1);
    const char *h2 = METHOD(linker2, 6, frag_by_name_fn)(linker2, "ShadeFrag");
    CHECK(h2 != NULL);
    D3DXFRAGMENT_DESC_T d0;
    CHECK(METHOD(linker2, 7, frag_desc_fn)(linker2, h2, &d0) == S_OK && d0.Target == 0xffff0200u);

    // ClearCache preserves registered fragments.
    CHECK(METHOD(linker, 14, simple_fn)(linker) == S_OK);
    CHECK(METHOD(linker, 4, uint_fn)(linker) == 2);

    // LinkVertexShader rejects stage mismatch and returns E_NOTIMPL + diagnostic on valid vertex handle.
    void *linked = NULL, *link_err = NULL;
    CHECK(METHOD(linker, 12, frag_link_fn)(linker, "vs_2_0", 0, &h0, 1, &linked, &link_err) == INVALIDCALL);
    if (link_err) { CHECK(METHOD(link_err, 2, ref_fn)(link_err) == 0); link_err = NULL; }
    CHECK(METHOD(linker, 12, frag_link_fn)(linker, "vs_2_0", 0, &h1, 1, &linked, &link_err) == E_NOTIMPL);
    CHECK(linked == NULL && link_err != NULL);
    CHECK(METHOD(link_err, 2, ref_fn)(link_err) == 0);

    CHECK(METHOD(one_buf, 2, ref_fn)(one_buf) == 0);
    CHECK(METHOD(all_buf, 2, ref_fn)(all_buf) == 0);
    CHECK(METHOD(buf, 2, ref_fn)(buf) == 0);
    CHECK(METHOD(linker2, 2, ref_fn)(linker2) == 0);
    CHECK(METHOD(linker, 2, ref_fn)(linker) == 0);

    // Positive D3DXGatherFragmentsFromFileA and D3DXGatherFragmentsFromFileW.
    const char file_src[] =
        "float4 FileVS(float4 p : POSITION) : POSITION { return p; }\n"
        "vertexfragment FileFrag = compile_fragment vs_3_0 FileVS();\n";
    char dir_a[MAX_PATH], path_a[MAX_PATH];
    WCHAR path_w[MAX_PATH];
    DWORD n = GetTempPathA(MAX_PATH, dir_a);
    CHECK(n && n < MAX_PATH && GetTempFileNameA(dir_a, "d9f", 0, path_a));
    HANDLE fh = CreateFileA(path_a, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD written = 0;
    CHECK(fh != INVALID_HANDLE_VALUE && WriteFile(fh, file_src, (DWORD)(sizeof(file_src) - 1), &written, NULL));
    CHECK(written == sizeof(file_src) - 1 && CloseHandle(fh));
    for (size_t i = 0; ; i++) {
        path_w[i] = (WCHAR)(unsigned char)path_a[i];
        if (!path_a[i]) break;
    }

    void *fbuf_a = NULL, *fbuf_w = NULL;
    CHECK(gather_fa(path_a, NULL, NULL, 0, &fbuf_a, &err) == S_OK && fbuf_a && !err);
    CHECK(gather_fw(path_w, NULL, NULL, 0, &fbuf_w, &err) == S_OK && fbuf_w && !err);
    CHECK(DeleteFileA(path_a));

    void *flinker = NULL;
    CHECK(create_linker(&dev, 128, &flinker) == S_OK);
    CHECK(METHOD(flinker, 8, frag_add_fn)(flinker, (const DWORD *)METHOD(fbuf_a, 3, ptr_fn)(fbuf_a)) == S_OK);
    D3DXFRAGMENT_DESC_T df;
    CHECK(METHOD(flinker, 7, frag_desc_fn)(flinker, "FileFrag", &df) == S_OK && df.Target == 0xfffe0300u);
    CHECK(METHOD(fbuf_a, 2, ref_fn)(fbuf_a) == 0);
    CHECK(METHOD(fbuf_w, 2, ref_fn)(fbuf_w) == 0);
    CHECK(METHOD(flinker, 2, ref_fn)(flinker) == 0);

    // Positive D3DXGatherFragmentsFromResourceA and D3DXGatherFragmentsFromResourceW
    // via a temporary PE32+ datafile with RT_RCDATA resources.
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    begin_res_fn begin_res = (begin_res_fn)(void *)GetProcAddress(k32, "BeginUpdateResourceW");
    update_res_a_fn update_res = (update_res_a_fn)(void *)GetProcAddress(k32, "UpdateResourceA");
    end_res_fn end_res = (end_res_fn)(void *)GetProcAddress(k32, "EndUpdateResourceA");
    CHECK(begin_res && update_res && end_res);

    BYTE image[1024];
    memset(image, 0, sizeof(image));
    image[0] = 'M'; image[1] = 'Z';
    put32(image + 60, 0x80);
    BYTE *nt = image + 0x80; // Leave room for a DOS stub.
    nt[0] = 'P'; nt[1] = 'E';
    put16(nt + 4, 0x8664); put16(nt + 6, 1);
    put16(nt + 20, 240); put16(nt + 22, 0x2002); put16(nt + 24, 0x20b);
    put32(nt + 32, 512); put32(nt + 56, 4096); put32(nt + 60, 512);
    put32(nt + 80, 8192); put32(nt + 84, 512); put32(nt + 132, 16);
    BYTE *section = nt + 264;
    memcpy(section, ".data", 5);
    put32(section + 8, 512); put32(section + 12, 4096);
    put32(section + 16, 512); put32(section + 20, 512); put32(section + 36, 0x40000040);

    WCHAR pe_dir[MAX_PATH], pe_path[MAX_PATH];
    DWORD wn = GetTempPathW(MAX_PATH, pe_dir);
    CHECK(wn && wn < MAX_PATH && GetTempFileNameW(pe_dir, L"d9r", 0, pe_path));
    HANDLE pf = CreateFileW(pe_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(pf != INVALID_HANDLE_VALUE && WriteFile(pf, image, sizeof(image), &written, NULL));
    CHECK(written == sizeof(image) && CloseHandle(pf));

    const char res_src[] =
        "float4 ResPS(float4 c : COLOR0) : COLOR0 { return c; }\n"
        "pixelfragment ResFrag = compile_fragment ps_3_0 ResPS();\n";
    HANDLE upd = begin_res(pe_path, TRUE);
    CHECK(upd != NULL);
    CHECK(update_res(upd, MAKEINTRESOURCEA(10), "FRAGRES", 0, (void *)res_src, (DWORD)(sizeof(res_src) - 1)));
    CHECK(update_res(upd, MAKEINTRESOURCEA(10), MAKEINTRESOURCEA(7), 0, (void *)res_src, (DWORD)(sizeof(res_src) - 1)));
    CHECK(end_res(upd, FALSE));

    HMODULE rmod = LoadLibraryExW(pe_path, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(rmod != NULL);
    void *rbuf_a = NULL, *rbuf_w = NULL;
    CHECK(gather_ra(rmod, "FRAGRES", NULL, NULL, 0, &rbuf_a, &err) == S_OK && rbuf_a && !err);
    CHECK(gather_rw(rmod, MAKEINTRESOURCEW(7), NULL, NULL, 0, &rbuf_w, &err) == S_OK && rbuf_w && !err);

    void *rlinker = NULL;
    CHECK(create_linker(&dev, 128, &rlinker) == S_OK);
    CHECK(METHOD(rlinker, 8, frag_add_fn)(rlinker, (const DWORD *)METHOD(rbuf_w, 3, ptr_fn)(rbuf_w)) == S_OK);
    D3DXFRAGMENT_DESC_T dr;
    CHECK(METHOD(rlinker, 7, frag_desc_fn)(rlinker, "ResFrag", &dr) == S_OK && dr.Target == 0xffff0300u);

    CHECK(METHOD(rbuf_a, 2, ref_fn)(rbuf_a) == 0);
    CHECK(METHOD(rbuf_w, 2, ref_fn)(rbuf_w) == 0);
    CHECK(METHOD(rlinker, 2, ref_fn)(rlinker) == 0);
    CHECK(FreeLibrary(rmod));
    CHECK(DeleteFileW(pe_path));
    CHECK(dev.refs == 1);
    return 0;
}

int main(void) {
    if (test_compressed_animation_set() != 0) return 1;
    if (test_gather_fragments_and_linker() != 0) return 1;
    puts("PASS zero_d3dxmore");
    return 0;
}
