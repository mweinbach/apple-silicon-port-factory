// Win64 guest verification for dcomp!CompileEffectDescription
// dcomp.dll 14393.1378 and wuceffects.dll 17763.9020 have distinct layouts.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

typedef HRESULT     (WINAPI *DeserializeEffectDescFn)(const void *, UINT32, void **);
typedef HRESULT     (WINAPI *CompileEffectDescFn)(const void *, void **);
typedef ULONG       (WINAPI *RefCountFn)(void *);
typedef UINT32      (WINAPI *CeCountFn)(void *);
typedef UINT32      (WINAPI *CeU32BySgFn)(void *, UINT32);
typedef UINT32      (WINAPI *CeGetInputMapFn)(void *, UINT32, UINT32, BYTE *);
typedef BYTE        (WINAPI *CeClampFn)(void *, UINT32, UINT32, BYTE *, BYTE *);
typedef BYTE        (WINAPI *CeDisplaceFn)(void *, UINT32, UINT32, float *, BYTE *, BYTE *, UINT32 *);
typedef const UINT32 *(WINAPI *CeStatsFn)(void *);
typedef const void *(WINAPI *CeGetBufFn)(void *, UINT32);

static const GUID kCLSID_GaussianBlur = {
    0x1feb6d69u, 0x2fe6u, 0x4ac9u, { 0x8cu, 0x58u, 0x1du, 0x7fu, 0x93u, 0xe7u, 0xa6u, 0xa5u }
};
static const GUID kCLSID_Grayscale = {
    0x36dde0ebu, 0x3725u, 0x42e0u, { 0x83u, 0x6du, 0x52u, 0xfbu, 0x20u, 0xaeu, 0xe6u, 0x44u }
};

typedef struct {
    BYTE buf[512];
    UINT32 len;
} WireBuf;

static void wb_bytes(WireBuf *w, const void *src, UINT32 n) {
    memcpy(w->buf + w->len, src, n);
    w->len += n;
}

static void wb_u8(WireBuf *w, BYTE v) {
    w->buf[w->len++] = v;
}

static void wb_u16(WireBuf *w, UINT16 v) {
    wb_bytes(w, &v, sizeof(v));
}

static void wb_u32(WireBuf *w, UINT32 v) {
    wb_bytes(w, &v, sizeof(v));
}

static void wb_f32(WireBuf *w, float v) {
    wb_bytes(w, &v, sizeof(v));
}

static void wb_named_input(WireBuf *w) {
    static const WCHAR kSrc[3] = { L'S', L'r', L'c' };
    wb_u32(w, 1u);             // named_input_count
    wb_u32(w, 3u);             // utf16 len("Src")
    wb_bytes(w, kSrc, 6u);     // UTF-16LE chars
    wb_u32(w, 0xFFFFFFFFu);    // transform_node_index = -1
    wb_u8(w, 0u);              // has_border = 0
}

// Verified 4-section wuceffects wire format for a chain of `sg_count`
// GaussianBlur-only subgraphs: sg0 takes named input 0 (type=2), each later sg
// takes previous sg (type=3), sg.inputs mirrors it, masks=0, border=0, stddev=3.
static void build_blur_chain_wire(WireBuf *w, UINT32 sg_count, int rs1) {
    w->len = 0u;
    wb_named_input(w);
    if (rs1) --w->len; // RS1 has no named-input border byte.

    // Section 2: EffectSubgraphs
    wb_u32(w, sg_count);
    for (UINT32 s = 0u; s < sg_count; ++s) {
        wb_u32(w, 1u);
        wb_u32(w, s);
        wb_u32(w, 1u);
        wb_u8(w, s == 0u ? 0u : 1u);
        wb_u8(w, 0u);
        wb_u8(w, 0u);
        wb_u8(w, 0u);
        wb_u32(w, s == 0u ? 0u : s - 1u);
        wb_u8(w, 1u); // has_gaussian_blur
    }

    // Section 3: EffectNodes
    wb_u32(w, sg_count);
    for (UINT32 s = 0u; s < sg_count; ++s) {
        wb_bytes(w, &kCLSID_GaussianBlur, sizeof(kCLSID_GaussianBlur));
        if (!rs1) wb_u32(w, s);
        wb_u32(w, 1u);
        wb_u32(w, s == 0u ? 2u : 3u);
        wb_u32(w, s == 0u ? 0u : s - 1u);
        wb_u16(w, 0u);
        wb_u16(w, 0u);
        wb_u16(w, 0u);
        wb_f32(w, 3.0f); // stddev = 3
        wb_u32(w, 0u);   // optimization = 0
        wb_u32(w, rs1 ? 1u : 0u); // RS1 requires a hard border.
    }

    // Section 4: AnimatableProperties
    wb_u32(w, 0u);
}

// Valid 1-subgraph non-blur (Grayscale) wire description; CompileEffectDescription
// must reject shader-backed graphs with E_NOTIMPL.
static void build_grayscale_wire(WireBuf *w) {
    w->len = 0u;
    wb_named_input(w);

    wb_u32(w, 1u); // sg_count
    wb_u32(w, 1u); // sg_node_count
    wb_u32(w, 0u); // node_indices[0]
    wb_u32(w, 1u); // sg_in_count
    wb_u8(w, 0u);  // is_subgraph = 0
    wb_u8(w, 0u);
    wb_u8(w, 0u);
    wb_u8(w, 0u);
    wb_u32(w, 0u); // named input 0
    wb_u8(w, 0u);  // has_gaussian_blur = 0

    wb_u32(w, 1u); // node_count
    wb_bytes(w, &kCLSID_Grayscale, sizeof(kCLSID_Grayscale));
    wb_u32(w, 0u); // subgraph_index
    wb_u32(w, 1u); // node_in_count
    wb_u32(w, 2u); // INPUT_TYPE_NAMED_INPUT
    wb_u32(w, 0u); // named input 0

    wb_u32(w, 0u); // anim_count
}

static ULONG desc_release(void *desc) {
    void **vt = *(void ***)desc;
    return ((RefCountFn)vt[1])(desc);
}

static int check_blur_chain(
    DeserializeEffectDescFn deser_fx,
    CompileEffectDescFn compile_fx,
    UINT32 sg_count
) {
    WireBuf wire;
    build_blur_chain_wire(&wire, sg_count, 0);
    CHECK(wire.len <= sizeof(wire.buf));

    void *desc = NULL;
    CHECK(deser_fx(wire.buf, wire.len, &desc) == S_OK && desc != NULL);

    // Odd-aligned (+1) output pointer with guard bytes.
    BYTE out_buf[sizeof(void *) + 2];
    memset(out_buf, 0xA5, sizeof(out_buf));
    CHECK(compile_fx(desc, (void **)(void *)(out_buf + 1)) == S_OK);
    CHECK(out_buf[0] == 0xA5 && out_buf[sizeof(out_buf) - 1] == 0xA5);

    void *compiled = NULL;
    memcpy(&compiled, out_buf + 1, sizeof(compiled));
    CHECK(compiled != NULL && compiled != desc);

    // No alias: output cannot overlap live description or compiled headers,
    // and repeated compilation yields distinct instances.
    void *desc_hdr = *(void **)desc;
    void *comp_hdr = *(void **)compiled;
    CHECK(compile_fx(desc, (void **)desc) == E_POINTER && *(void **)desc == desc_hdr);
    CHECK(compile_fx(desc, (void **)(void *)((BYTE *)desc + 4)) == E_POINTER
          && *(void **)desc == desc_hdr);
    CHECK(compile_fx(desc, (void **)compiled) == E_POINTER && *(void **)compiled == comp_hdr);
    CHECK(compile_fx(desc, (void **)(void *)((BYTE *)compiled + 4)) == E_POINTER
          && *(void **)compiled == comp_hdr);

    void *compiled2 = NULL;
    CHECK(compile_fx(desc, &compiled2) == S_OK && compiled2 != NULL && compiled2 != compiled);
    void **vt2 = *(void ***)compiled2;
    CHECK(((RefCountFn)vt2[1])(compiled2) == 0u);

    // Release description before querying compiled object, then reject stale desc.
    CHECK(desc_release(desc) == 0u);
    void *stale_out = (void *)(uintptr_t)0x5555ULL;
    CHECK(compile_fx(desc, &stale_out) == E_INVALIDARG && stale_out == NULL);

    // Slot 3 requires an actual shader blob. External subgraphs have none.
    void **vt = *(void ***)compiled;
    RefCountFn      ce_addref  = (RefCountFn)vt[0];
    RefCountFn      ce_release = (RefCountFn)vt[1];
    CeCountFn       ce_count   = (CeCountFn)vt[2];
    CeU32BySgFn     ce_incount = (CeU32BySgFn)vt[4];
    CeU32BySgFn     ce_flags   = (CeU32BySgFn)vt[5];
    CeGetInputMapFn ce_map     = (CeGetInputMapFn)vt[6];
    CeClampFn       ce_clamp   = (CeClampFn)vt[7];
    CeDisplaceFn    ce_disp    = (CeDisplaceFn)vt[8];
    CeU32BySgFn     ce_cbsize  = (CeU32BySgFn)vt[9];
    CeGetBufFn      ce_cbdata  = (CeGetBufFn)vt[10];
    CeStatsFn       ce_stats   = (CeStatsFn)vt[11];

    CHECK(ce_addref(compiled) == 2u);
    CHECK(ce_release(compiled) == 1u);
    CHECK(ce_count(compiled) == sg_count);
    const UINT32 *stats = ce_stats(compiled);
    CHECK(stats != NULL && stats == ce_stats(compiled));
    for (UINT32 i = 0; i < 3; ++i) {
        CHECK(stats[i] == 0 && stats[i + 3] == 0xffc00000u);
    }

    for (UINT32 sg = 0u; sg < sg_count; ++sg) {
        CHECK(ce_incount(compiled, sg) == 1u);
        CHECK(ce_flags(compiled, sg) == 1u);

        BYTE is_sg_buf[3] = { 0x5Au, 0xCCu, 0x5Au };
        UINT32 mapped = ce_map(compiled, sg, 0u, &is_sg_buf[1]);
        CHECK(is_sg_buf[0] == 0x5Au && is_sg_buf[2] == 0x5Au);
        if (sg == 0u) {
            CHECK(mapped == 0u && is_sg_buf[1] == 0u);
        } else {
            CHECK(mapped == sg - 1u && is_sg_buf[1] == 1u);
        }

        BYTE channels[4] = { 0x5a, 1, 2, 0xa5 };
        CHECK(!ce_clamp(compiled, sg, 0, &channels[1], &channels[2]));
        CHECK(!channels[1] && !channels[2]);
        channels[1] = channels[2] = 3;
        float scale = 2.0f;
        UINT32 source = 42;
        CHECK(!ce_disp(compiled, sg, 0, &scale, &channels[1], &channels[2], &source));
        CHECK(scale == 0.0f && source == 0 && !channels[1] && !channels[2]);
        CHECK(channels[0] == 0x5a && channels[3] == 0xa5);
        source = 13;
        CHECK(!ce_disp(compiled, sg, 0, NULL, NULL, NULL, &source) && source == 0);
        source = 17;
        CHECK(!ce_disp(compiled, sg, 0, NULL, (BYTE *)&source, NULL, &source) && source == 17);
        CHECK(ce_cbsize(compiled, sg) == 0u);
        CHECK(ce_cbdata(compiled, sg) == NULL);
    }

    // Out-of-range subgraph/input, null output, and header aliasing on GetInputMapping.
    CHECK(ce_incount(compiled, sg_count) == 0u);
    CHECK(ce_flags(compiled, sg_count) == 0u);

    BYTE untouched = 0x77u;
    CHECK(ce_map(compiled, 0u, 1u, &untouched) == 0u && untouched == 0x77u);
    CHECK(ce_map(compiled, sg_count, 0u, &untouched) == 0u && untouched == 0x77u);
    CHECK(ce_map(compiled, 0u, 0u, NULL) == 0u);

    UINT32 probe_sg = sg_count > 1u ? sg_count - 1u : 0u;
    CHECK(ce_map(compiled, probe_sg, 0u, (BYTE *)compiled) == 0u
          && *(void **)compiled == comp_hdr);
    CHECK(ce_map(compiled, probe_sg, 0u, (BYTE *)compiled + 7) == 0u
          && *(void **)compiled == comp_hdr);

    // Passing an ICompiledEffect where an IEffectDescription is expected fails.
    void *wrong_out = (void *)(uintptr_t)0x3333ULL;
    CHECK(compile_fx(compiled, &wrong_out) == E_INVALIDARG && wrong_out == NULL);

    CHECK(ce_release(compiled) == 0u);
    return 0;
}

static int check_rs1(DeserializeEffectDescFn deserialize, CompileEffectDescFn serialize,
                     CompileEffectDescFn compile, UINT32 count, BYTE *guard) {
    typedef void (WINAPI *Transform)(void *, UINT32, float *);
    typedef const char *(WINAPI *NodeName)(void *, UINT32);
    typedef BYTE (WINAPI *External)(void *, UINT32, GUID *);
    typedef const void *(WINAPI *Data)(void *);
    typedef HRESULT (WINAPI *Shader)(void *, UINT32, UINT32, const void *, void **);
    typedef void (WINAPI *Bindings)(void *, UINT32, UINT32, INT *, INT *);
    WireBuf wire;
    build_blur_chain_wire(&wire, count, 1);
    CHECK(wire.len == 30 + 67 * count);
    void *desc = NULL, *serialized = NULL, *compiled = NULL;
    CHECK(deserialize(wire.buf, wire.len, &desc) == S_OK && desc);
    void **d = *(void ***)desc;
    CHECK(((CeCountFn)d[7])(desc) == count && ((CeCountFn)d[16])(desc) == count);
    float mat[6] = {0};
    const float identity[] = {1,0,0,1,0,0};
    ((Transform)d[6])(desc, 0, mat);
    CHECK(!memcmp(mat, identity, sizeof(mat)));
    GUID clsid;
    CHECK(((External)d[14])(desc, count - 1, &clsid));
    CHECK(!memcmp(&clsid, &kCLSID_GaussianBlur, sizeof(clsid)));
    CHECK(!strcmp(((NodeName)d[17])(desc, count - 1), "GaussianBlur"));
    CHECK(serialize(desc, &serialized) == S_OK && serialized);
    void **s = *(void ***)serialized;
    CHECK(((CeCountFn)s[2])(serialized) == wire.len);
    CHECK(!memcmp(((Data)s[3])(serialized), wire.buf, wire.len));
    CHECK(desc_release(serialized) == 0);
    CHECK(compile(desc, &compiled) == S_OK && compiled);
    *(void ***)desc = NULL;
    void *other = (void *)1;
    CHECK(compile(desc, &other) == E_INVALIDARG && !other);
    CHECK(((RefCountFn)d[1])(desc) == 0);

    void **v = *(void ***)compiled;
    CHECK(((CeCountFn)v[3])(compiled) == count);
    void *blob = (void *)1;
    CHECK(((Shader)v[2])(compiled, count, 0, NULL, &blob) == E_INVALIDARG && blob == (void *)1);
    CHECK(((Shader)v[2])(compiled, 0, 0, NULL, &blob) == E_FAIL && !blob);
    CHECK(!((CeCountFn)v[8])(compiled) && !((Data)v[9])(compiled));
    const UINT32 *stats = ((CeStatsFn)v[10])(compiled);
    CHECK(stats && stats[0] == 0 && stats[5] == 0xffc00000u);
    for (UINT32 i = 0; i < count; ++i) {
        CHECK(((CeU32BySgFn)v[4])(compiled, i) == 1);
        CHECK(((CeU32BySgFn)v[5])(compiled, i) == 1);
        INT texture = 13, sampler = 42;
        ((Bindings)v[6])(compiled, i, 0, &texture, (INT *)(guard - 2));
        CHECK(texture == 13);
        ((Bindings)v[6])(compiled, i, 0, &texture, &texture);
        CHECK(texture == 13);
        ((Bindings)v[6])(compiled, i, 0, &texture, &sampler);
        CHECK(texture == -1 && sampler == -1);
        BYTE stage = 0xff;
        CHECK(((CeGetInputMapFn)v[7])(compiled, i, 0, &stage) == (i ? i - 1 : 0));
        CHECK(stage == (i != 0));
    }
    CHECK(desc_release(compiled) == 0);
    wire.buf[wire.len - 8] = 0; // Unsupported soft border, not a WUC stream.
    CHECK(deserialize(wire.buf, wire.len, &desc) == E_INVALIDARG && !desc);
    return 0;
}

int main(void) {
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    CHECK(dcomp != NULL && is_port_builtin(dcomp));

    DeserializeEffectDescFn deser_fx =
        (DeserializeEffectDescFn)(void *)GetProcAddress(dcomp, "DeserializeEffectDescription");
    CompileEffectDescFn compile_fx =
        (CompileEffectDescFn)(void *)GetProcAddress(dcomp, "CompileEffectDescription");
    CHECK(deser_fx != NULL && compile_fx != NULL);

    // 1. Null / bad output pointers -> E_POINTER; invalid descriptions -> E_INVALIDARG.
    BYTE *pair = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *ro = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old_prot = 0u;
    CHECK(pair != NULL && ro != NULL);
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    WireBuf blur1;
    build_blur_chain_wire(&blur1, 1u, 0);
    void *desc = NULL;
    CHECK(deser_fx(blur1.buf, blur1.len, &desc) == S_OK && desc != NULL);

    CHECK(compile_fx(NULL, NULL) == E_POINTER);
    CHECK(compile_fx(desc, NULL) == E_POINTER);
    CHECK(compile_fx(desc, (void **)(uintptr_t)0x1000u) == E_POINTER);
    CHECK(compile_fx(desc, (void **)(void *)ro) == E_POINTER);
    CHECK(compile_fx(desc, (void **)(void *)(pair + PAGE_STRIDE)) == E_POINTER);
    CHECK(compile_fx(desc, (void **)(void *)(pair + PAGE_STRIDE - 4u)) == E_POINTER);
    CHECK(desc_release(desc) == 0u);

    void *out = (void *)(uintptr_t)0xDEADBEEFULL;
    CHECK(compile_fx(NULL, &out) == E_INVALIDARG && out == NULL);
    out = (void *)(uintptr_t)0x1234ULL;
    CHECK(compile_fx((void *)(uintptr_t)0x40u, &out) == E_INVALIDARG && out == NULL);
    uintptr_t fake_desc = 0x1122334455667788ULL;
    out = (void *)(uintptr_t)0x5678ULL;
    CHECK(compile_fx(&fake_desc, &out) == E_INVALIDARG && out == NULL);

    // 2. Valid non-blur description -> E_NOTIMPL.
    WireBuf gray_wire;
    build_grayscale_wire(&gray_wire);
    void *gray_desc = NULL;
    CHECK(deser_fx(gray_wire.buf, gray_wire.len, &gray_desc) == S_OK && gray_desc != NULL);
    out = (void *)(uintptr_t)0x9999ULL;
    CHECK(compile_fx(gray_desc, &out) == E_NOTIMPL && out == NULL);
    CHECK(desc_release(gray_desc) == 0u);

    // 3. 1-subgraph and 5-subgraph GaussianBlur-only chains.
    CHECK(check_blur_chain(deser_fx, compile_fx, 1u) == 0);
    CHECK(check_blur_chain(deser_fx, compile_fx, 5u) == 0);
    CompileEffectDescFn serialize =
        (CompileEffectDescFn)(void *)GetProcAddress(dcomp, "SerializeEffectDescription");
    CHECK(serialize);
    CHECK(check_rs1(deser_fx, serialize, compile_fx, 1, pair + PAGE_STRIDE) == 0);
    CHECK(check_rs1(deser_fx, serialize, compile_fx, 5, pair + PAGE_STRIDE) == 0);

    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(dcomp));

    puts("PASS zero_effect647");
    return 0;
}
