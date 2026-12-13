// Real SM5 compute dispatch, indirect dispatch, deferred recording, and
// zero-partial-write negative controls across WineD3D's Win64 ABI.
#undef _WIN32_WINNT
#include "check.h"
#define FN(type, name, ...) \
    type (__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(lib, "wined3d_" #name); \
    CHECK(name)
#define MAP_READ 0x80000000u
#define MAP_WRITE 0x40000000u

typedef struct { const DWORD *code; SIZE_T size; } shader_desc;
typedef struct { UINT row, slice; BYTE *data; } mapping;
typedef struct { const void *data; UINT row, slice; } initial_data;
typedef struct { void *buffer; UINT offset, size; } cb_range;

static SIZE_T pack_cs_dxbc(DWORD *out, const DWORD *body, UINT body_words) {
    UINT shex_words = body_words + 2;
    UINT shex_bytes = shex_words * 4;
    UINT total_bytes = 44 + shex_bytes;
    out[0] = 0x43425844u; /* "DXBC" */
    out[1] = 0; out[2] = 0; out[3] = 0; out[4] = 0;
    out[5] = 1;
    out[6] = total_bytes;
    out[7] = 1;
    out[8] = 36;
    out[9] = 0x58454853u; /* "SHEX" */
    out[10] = shex_bytes;
    out[11] = 0x00050050u; /* cs_5_0 */
    out[12] = shex_words;
    memcpy(out + 13, body, (SIZE_T)body_words * 4);
    return total_bytes;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"wined3d.dll");
    CHECK(lib);

    FN(void *, create, UINT);
    FN(void *, get_adapter, void *, UINT);
    FN(ULONG, decref, void *);
    FN(HRESULT, device_create, void *, void *, UINT, HWND, UINT, BYTE, const UINT *, UINT, void *, void **);
    FN(ULONG, device_decref, void *);
    FN(void *, device_get_immediate_context, void *);
    FN(HRESULT, deferred_context_create, void *, void **);
    FN(void, deferred_context_destroy, void *);
    FN(HRESULT, deferred_context_record_command_list, void *, BYTE, void **);
    FN(void, device_context_execute_command_list, void *, void *, BYTE);
    FN(ULONG, command_list_decref, void *);
    FN(HRESULT, buffer_create, void *, const UINT *, const initial_data *, void *, void *, void **);
    FN(ULONG, buffer_decref, void *);
    FN(void *, buffer_get_resource, void *);
    FN(HRESULT, resource_map, void *, UINT, mapping *, const UINT *, UINT);
    FN(HRESULT, resource_unmap, void *, UINT);
    FN(HRESULT, shader_create_cs, void *, const shader_desc *, void *, void *, void **);
    FN(ULONG, shader_decref, void *);
    FN(HRESULT, shader_resource_view_create, const UINT *, void *, void *, void *, void **);
    FN(ULONG, shader_resource_view_decref, void *);
    FN(HRESULT, unordered_access_view_create, const UINT *, void *, void *, void *, void **);
    FN(ULONG, unordered_access_view_decref, void *);
    FN(void, device_context_set_shader, void *, UINT, void *);
    FN(void, device_context_set_constant_buffers, void *, UINT, UINT, UINT, const cb_range *);
    FN(void, device_context_set_shader_resource_views, void *, UINT, UINT, UINT, void *const *);
    FN(void, device_context_set_unordered_access_views, void *, UINT, UINT, UINT, void *const *, const UINT *);
    FN(void, device_context_dispatch, void *, UINT, UINT, UINT);
    FN(void, device_context_dispatch_indirect, void *, void *, UINT);
    FN(void, device_context_reset_state, void *);
    FN(HRESULT, query_create, void *, UINT, void *, void *, void **);
    FN(HRESULT, query_issue, void *, UINT);
    FN(HRESULT, query_get_data, void *, void *, UINT, UINT);
    FN(ULONG, query_decref, void *);

    UINT level = 0x5000;
    void *root = create(2), *dev = NULL;
    CHECK(root && device_create(root, get_adapter(root, 0), 1, NULL, 0, 4, &level, 1, NULL, &dev) == S_OK);
    void *ctx = device_get_immediate_context(dev);
    CHECK(ctx && decref(root) == 1);

    /* 1. Direct dispatch: structured SRV + sub-range CB + structured UAV + stats. */
    static const DWORD affine_body[] = {
        0x0100086au,
        0x04000059u, 0x00208000u, 0, 2,
        0x040000a2u, 0x00107000u, 0, 8,
        0x0400009eu, 0x0011e000u, 0, 16,
        0x0200005fu, 0x00020032u,
        0x0200005fu, 0x00021032u,
        0x0200005fu, 0x00022032u,
        0x0200005fu, 0x00024001u,
        0x02000068u, 3,
        0x0400009bu, 2, 2, 1,
        0x08000023u, 0x00100012u, 0, 0x0002001au, 0x0020800au, 0, 0, 0x0002000au,
        0x090000a7u, 0x00100032u, 1, 0x0010000au, 0, 0x00004001u, 0, 0x00107e46u, 0,
        0x0a000023u, 0x00100012u, 2, 0x0010000au, 1, 0x0020801au, 0, 0, 0x0010001au, 1,
        0x0800001eu, 0x00100012u, 2, 0x0010000au, 2, 0x0020800au, 0, 1,
        0x08000057u, 0x00100022u, 0, 0x0010000au, 1, 0x0020802au, 0, 0,
        0x07000029u, 0x00100042u, 0, 0x0010000au, 0, 0x00004001u, 1,
        0x0700001eu, 0x00100022u, 2, 0x0010001au, 0, 0x0010002au, 0,
        0x06000029u, 0x00100082u, 0, 0x0002101au, 0x00004001u, 16,
        0x0600003cu, 0x00100042u, 2, 0x0010003au, 0, 0x0002100au,
        0x06000029u, 0x00100022u, 0, 0x00024001u, 0x00004001u, 8,
        0x06000029u, 0x00100042u, 0, 0x0002201au, 0x00004001u, 4,
        0x0700003cu, 0x00100022u, 0, 0x0010001au, 0, 0x0010002au, 0,
        0x0600003cu, 0x00100082u, 2, 0x0010001au, 0, 0x0002200au,
        0x090000a8u, 0x0011e0f2u, 0, 0x0010000au, 0, 0x00004001u, 0, 0x00100e46u, 2,
        0x0100003eu,
    };
    DWORD dxbc_buf[256];
    shader_desc sd = { dxbc_buf, pack_cs_dxbc(dxbc_buf, affine_body, (UINT)(sizeof(affine_body) / 4)) };
    void *cs_affine = NULL;
    CHECK(shader_create_cs(dev, &sd, NULL, NULL, &cs_affine) == S_OK && cs_affine);

    const UINT width = 4, scale = 5, mask = 0x3c5au, bias = 23;
    const UINT cb_words[16] = {
        888, 888, 888, 888,
        width, scale, mask, 0,
        bias, 0, 0, 0,
        777, 777, 777, 777,
    };
    const UINT cb_desc[6] = { sizeof(cb_words), 0, 4, 14, 0, 0 };
    const initial_data cb_init = { cb_words, 0, 0 };
    void *cb_buf = NULL;
    CHECK(buffer_create(dev, cb_desc, &cb_init, NULL, NULL, &cb_buf) == S_OK);

    UINT src_words[16 * 2];
    for (UINT i = 0; i < 16; ++i) {
        src_words[i * 2] = i * 11u + 7u;
        src_words[i * 2 + 1] = i * 3u + 13u;
    }
    const UINT src_desc[6] = { sizeof(src_words), 0, 8, 14, 0, 8 };
    const initial_data src_init = { src_words, 0, 0 };
    void *src_buf = NULL;
    CHECK(buffer_create(dev, src_desc, &src_init, NULL, NULL, &src_buf) == S_OK);

    UINT dst_seed[18 * 4];
    for (UINT i = 0; i < 18 * 4; ++i) dst_seed[i] = 0xbbbbbbbbu;
    const UINT dst_desc[6] = { sizeof(dst_seed), 0, 0x80, 14, 0, 16 };
    const initial_data dst_init = { dst_seed, 0, 0 };
    void *dst_buf = NULL;
    CHECK(buffer_create(dev, dst_desc, &dst_init, NULL, NULL, &dst_buf) == S_OK);

    const UINT srv_desc[6] = { 0, 0, 0, 16, 0, 0 };
    const UINT uav_desc[6] = { 0, 0, 1, 16, 0, 0 };
    void *srv = NULL, *uav = NULL;
    CHECK(shader_resource_view_create(srv_desc, buffer_get_resource(src_buf), NULL, NULL, &srv) == S_OK);
    CHECK(unordered_access_view_create(uav_desc, buffer_get_resource(dst_buf), NULL, NULL, &uav) == S_OK);

    cb_range cbr = { cb_buf, 16, 32 };
    device_context_set_shader(ctx, 5, cs_affine);
    device_context_set_constant_buffers(ctx, 5, 0, 1, &cbr);
    device_context_set_shader_resource_views(ctx, 5, 0, 1, &srv);
    device_context_set_unordered_access_views(ctx, 1, 0, 1, &uav, NULL);

    void *stats_q = NULL;
    CHECK(query_create(dev, 20, NULL, NULL, &stats_q) == S_OK);
    CHECK(query_issue(stats_q, 2) == S_OK);
    device_context_dispatch(ctx, 2, 2, 1);
    CHECK(query_issue(stats_q, 1) == S_OK);
    uint64_t stats[11] = {0};
    CHECK(query_get_data(stats_q, stats, sizeof(stats), 0) == S_OK && stats[10] == 16);

    mapping m = {0};
    CHECK(resource_map(buffer_get_resource(dst_buf), 0, &m, NULL, MAP_READ) == S_OK);
    UINT got[18 * 4];
    memcpy(got, m.data, sizeof(got));
    CHECK(resource_unmap(buffer_get_resource(dst_buf), 0) == S_OK);
    for (UINT i = 0; i < 4; ++i) {
        CHECK(got[i] == 0xbbbbbbbbu && got[17 * 4 + i] == 0xbbbbbbbbu);
    }
    for (UINT gy = 0; gy < 2; ++gy) {
        for (UINT gx = 0; gx < 2; ++gx) {
            for (UINT ty = 0; ty < 2; ++ty) {
                for (UINT tx = 0; tx < 2; ++tx) {
                    UINT x = gx * 2 + tx, y = gy * 2 + ty;
                    UINT idx = y * width + x;
                    UINT a = src_words[idx * 2], b = src_words[idx * 2 + 1];
                    UINT flat = ty * 2 + tx;
                    UINT base = (idx + 1) * 4;
                    CHECK(got[base + 0] == a * scale + b + bias);
                    CHECK(got[base + 1] == (a ^ mask) + (idx << 1));
                    CHECK(got[base + 2] == ((gy << 16) | gx));
                    CHECK(got[base + 3] == ((flat << 8) | (ty << 4) | tx));
                }
            }
        }
    }
    device_context_reset_state(ctx);
    CHECK(unordered_access_view_decref(uav) == 0 && shader_resource_view_decref(srv) == 0);
    CHECK(buffer_decref(dst_buf) == 0 && buffer_decref(src_buf) == 0 && buffer_decref(cb_buf) == 0);
    CHECK(shader_decref(cs_affine) == 0);

    /* 2. Deferred indirect dispatch with TGSM + atomic_iadd + sync_g_t. */
    static const DWORD tgsm_body[] = {
        0x0100086au,
        0x030000a1u, 0x00107000u, 0,
        0x0300009du, 0x0011e000u, 0,
        0x0400009fu, 0x0011f000u, 0, 20,
        0x0200005fu, 0x00020012u,
        0x0200005fu, 0x00024001u,
        0x02000068u, 2,
        0x0400009bu, 4, 1, 1,
        0x06000029u, 0x00100012u, 0, 0x0002000au, 0x00004001u, 2,
        0x070000a5u, 0x00100022u, 0, 0x0010000au, 0, 0x0010700au, 0,
        0x06000029u, 0x00100042u, 0, 0x00024001u, 0x00004001u, 2,
        0x070000a6u, 0x0011f012u, 0, 0x0010002au, 0, 0x0010001au, 0,
        0x070000adu, 0x0011f000u, 0, 0x00004001u, 16, 0x0010001au, 0,
        0x010018beu,
        0x04000028u, 0x00100082u, 0, 0x00024001u,
        0x0700001eu, 0x00100082u, 0, 0x0010003au, 0, 0x00004001u, 3,
        0x07000029u, 0x00100082u, 0, 0x0010003au, 0, 0x00004001u, 2,
        0x070000a5u, 0x00100012u, 1, 0x0010003au, 0, 0x0011f00au, 0,
        0x070000a5u, 0x00100022u, 1, 0x00004001u, 16, 0x0011f00au, 0,
        0x09000023u, 0x00100042u, 1, 0x0010000au, 1, 0x00004001u, 100, 0x0010001au, 1,
        0x070000a6u, 0x0011e012u, 0, 0x0010000au, 0, 0x0010002au, 1,
        0x0100003eu,
    };
    sd.size = pack_cs_dxbc(dxbc_buf, tgsm_body, (UINT)(sizeof(tgsm_body) / 4));
    void *cs_tgsm = NULL;
    CHECK(shader_create_cs(dev, &sd, NULL, NULL, &cs_tgsm) == S_OK && cs_tgsm);

    const UINT raw_in[8] = { 3, 5, 7, 11, 2, 4, 8, 16 };
    const UINT raw_src_desc[6] = { 32, 0, 8, 14, 0, 0 };
    const initial_data raw_in_init = { raw_in, 0, 0 };
    const UINT raw_dst_desc[6] = { 32, 0, 0x80, 14, 0, 0 };
    const UINT ind_desc[6] = { 24, 0, 0x100, 14, 0, 0 };
    const UINT ind_seed[6] = { 0, 0, 0, 1, 1, 1 };
    const initial_data ind_init = { ind_seed, 0, 0 };
    void *raw_src = NULL, *raw_dst = NULL, *ind_buf = NULL;
    CHECK(buffer_create(dev, raw_src_desc, &raw_in_init, NULL, NULL, &raw_src) == S_OK);
    CHECK(buffer_create(dev, raw_dst_desc, NULL, NULL, NULL, &raw_dst) == S_OK);
    CHECK(buffer_create(dev, ind_desc, &ind_init, NULL, NULL, &ind_buf) == S_OK);
    const UINT raw_view_desc[6] = { 69, 1, 0, 8, 0, 0 };
    void *raw_srv = NULL, *raw_uav = NULL;
    CHECK(shader_resource_view_create(raw_view_desc, buffer_get_resource(raw_src), NULL, NULL, &raw_srv) == S_OK);
    CHECK(unordered_access_view_create(raw_view_desc, buffer_get_resource(raw_dst), NULL, NULL, &raw_uav) == S_OK);

    void *deferred = NULL, *list = NULL;
    CHECK(deferred_context_create(dev, &deferred) == S_OK);
    device_context_set_shader(deferred, 5, cs_tgsm);
    device_context_set_shader_resource_views(deferred, 5, 0, 1, &raw_srv);
    device_context_set_unordered_access_views(deferred, 1, 0, 1, &raw_uav, NULL);
    device_context_dispatch_indirect(deferred, ind_buf, 12);
    CHECK(resource_map(buffer_get_resource(raw_dst), 0, &m, NULL, MAP_READ) == S_OK);
    UINT raw_out[8];
    memcpy(raw_out, m.data, sizeof(raw_out));
    CHECK(resource_unmap(buffer_get_resource(raw_dst), 0) == S_OK);
    for (UINT i = 0; i < 8; ++i) CHECK(raw_out[i] == 0);
    CHECK(deferred_context_record_command_list(deferred, 0, &list) == S_OK && list);
    deferred_context_destroy(deferred);
    CHECK(shader_decref(cs_tgsm) == 1);
    CHECK(shader_resource_view_decref(raw_srv) == 1);
    CHECK(unordered_access_view_decref(raw_uav) == 1);
    CHECK(buffer_decref(raw_src) == 1);

    /* Update indirect args to [2, 1, 1] after recording, before executing. */
    CHECK(resource_map(buffer_get_resource(ind_buf), 0, &m, NULL, MAP_WRITE) == S_OK);
    UINT two_groups[6] = { 0, 0, 0, 2, 1, 1 };
    memcpy(m.data, two_groups, sizeof(two_groups));
    CHECK(resource_unmap(buffer_get_resource(ind_buf), 0) == S_OK);

    device_context_execute_command_list(ctx, list, 1);
    CHECK(resource_map(buffer_get_resource(raw_dst), 0, &m, NULL, MAP_READ) == S_OK);
    memcpy(raw_out, m.data, sizeof(raw_out));
    CHECK(resource_unmap(buffer_get_resource(raw_dst), 0) == S_OK);
    for (UINT g = 0; g < 2; ++g) {
        UINT sum = raw_in[g * 4] + raw_in[g * 4 + 1] + raw_in[g * 4 + 2] + raw_in[g * 4 + 3];
        for (UINT t = 0; t < 4; ++t) {
            CHECK(raw_out[g * 4 + t] == raw_in[g * 4 + (3 - t)] * 100u + sum);
        }
    }

    /* Replay command list with [1, 1, 1] after clearing output. */
    CHECK(resource_map(buffer_get_resource(raw_dst), 0, &m, NULL, MAP_WRITE) == S_OK);
    memset(m.data, 0, 32);
    CHECK(resource_unmap(buffer_get_resource(raw_dst), 0) == S_OK);
    CHECK(resource_map(buffer_get_resource(ind_buf), 0, &m, NULL, MAP_WRITE) == S_OK);
    memcpy(m.data, ind_seed, sizeof(ind_seed));
    CHECK(resource_unmap(buffer_get_resource(ind_buf), 0) == S_OK);
    device_context_execute_command_list(ctx, list, 1);
    CHECK(resource_map(buffer_get_resource(raw_dst), 0, &m, NULL, MAP_READ) == S_OK);
    memcpy(raw_out, m.data, sizeof(raw_out));
    CHECK(resource_unmap(buffer_get_resource(raw_dst), 0) == S_OK);
    {
        UINT sum0 = raw_in[0] + raw_in[1] + raw_in[2] + raw_in[3];
        for (UINT t = 0; t < 4; ++t) CHECK(raw_out[t] == raw_in[3 - t] * 100u + sum0);
        for (UINT t = 4; t < 8; ++t) CHECK(raw_out[t] == 0);
    }
    CHECK(buffer_decref(ind_buf) == 1 && buffer_decref(raw_dst) == 1);
    CHECK(command_list_decref(list) == 0);

    /* 3. Negative controls: reject without partial writes or counted invocations. */
    static const DWORD write_body[] = {
        0x0100086au,
        0x0300009du, 0x0011e000u, 0,
        0x0400009bu, 1, 1, 1,
        0x070000a6u, 0x0011e012u, 0, 0x00004001u, 0, 0x00004001u, 0xdeadbeefu,
        0x0100003eu,
    };
    static const DWORD sample_body[] = {
        0x0100086au,
        0x04001858u, 0x00107000u, 0, 0x5555u,
        0x0300005au, 0x00106000u, 0,
        0x0300009du, 0x0011e000u, 0,
        0x02000068u, 1,
        0x0400009bu, 1, 1, 1,
        0x070000a6u, 0x0011e012u, 0, 0x00004001u, 0, 0x00004001u, 0xdeadbeefu,
        0x0e000048u, 0x001000f2u, 0, 0x00004002u, 0, 0, 0, 0, 0x00107e46u, 0, 0x00106000u, 0, 0x00004001u, 0,
        0x0100003eu,
    };
    static const DWORD non_uniform_body[] = {
        0x0100086au,
        0x0300009du, 0x0011e000u, 0,
        0x0200005fu, 0x00022012u,
        0x0400009bu, 2, 1, 1,
        0x0200001fu, 0x0002200au,
        0x070000a6u, 0x0011e012u, 0, 0x00004001u, 0, 0x00004001u, 0xdeadbeefu,
        0x0100003eu,
        0x01000015u,
        0x010018beu,
        0x0100003eu,
    };
    void *cs_write = NULL, *cs_sample = NULL, *cs_non_uniform = NULL;
    sd.size = pack_cs_dxbc(dxbc_buf, write_body, (UINT)(sizeof(write_body) / 4));
    CHECK(shader_create_cs(dev, &sd, NULL, NULL, &cs_write) == S_OK);
    sd.size = pack_cs_dxbc(dxbc_buf, sample_body, (UINT)(sizeof(sample_body) / 4));
    CHECK(shader_create_cs(dev, &sd, NULL, NULL, &cs_sample) == S_OK);
    sd.size = pack_cs_dxbc(dxbc_buf, non_uniform_body, (UINT)(sizeof(non_uniform_body) / 4));
    CHECK(shader_create_cs(dev, &sd, NULL, NULL, &cs_non_uniform) == S_OK);

    UINT sentinel[8];
    for (UINT i = 0; i < 8; ++i) sentinel[i] = 0x5a5a0000u + i;
    const initial_data s_init = { sentinel, 0, 0 };
    const UINT s_raw_desc[6] = { 32, 0, 0x80, 14, 0, 0 };
    const UINT s_str_desc[6] = { 32, 0, 0x80, 14, 0, 8 };
    const UINT bad_ind_desc[6] = { 16, 0, 0, 14, 0, 0 };
    const UINT ok_ind_desc[6] = { 16, 0, 0x100, 14, 0, 0 };
    const UINT ok_ind_words[4] = { 1, 1, 1, 0 };
    const initial_data ok_ind_init = { ok_ind_words, 0, 0 };
    void *s_raw = NULL, *s_str = NULL, *bad_ind = NULL, *ok_ind = NULL;
    CHECK(buffer_create(dev, s_raw_desc, &s_init, NULL, NULL, &s_raw) == S_OK);
    CHECK(buffer_create(dev, s_str_desc, &s_init, NULL, NULL, &s_str) == S_OK);
    CHECK(buffer_create(dev, bad_ind_desc, &ok_ind_init, NULL, NULL, &bad_ind) == S_OK);
    CHECK(buffer_create(dev, ok_ind_desc, &ok_ind_init, NULL, NULL, &ok_ind) == S_OK);
    const UINT str_uav_desc[6] = { 0, 0, 0, 4, 0, 0 };
    void *s_raw_uav = NULL, *s_str_uav = NULL;
    CHECK(unordered_access_view_create(raw_view_desc, buffer_get_resource(s_raw), NULL, NULL, &s_raw_uav) == S_OK);
    CHECK(unordered_access_view_create(str_uav_desc, buffer_get_resource(s_str), NULL, NULL, &s_str_uav) == S_OK);

    CHECK(query_issue(stats_q, 2) == S_OK);
    device_context_set_unordered_access_views(ctx, 1, 0, 1, &s_raw_uav, NULL);
    device_context_dispatch(ctx, 1, 1, 1); /* no CS bound */
    device_context_set_shader(ctx, 5, cs_write);
    device_context_dispatch(ctx, 0, 1, 1); /* zero dim */
    device_context_dispatch(ctx, 65536, 1, 1); /* exceeds 65535 */
    device_context_dispatch_indirect(ctx, bad_ind, 0); /* missing WINED3D_BIND_INDIRECT_BUFFER */
    device_context_dispatch_indirect(ctx, ok_ind, 2); /* unaligned offset */
    device_context_dispatch_indirect(ctx, ok_ind, 8); /* OOB offset */
    device_context_set_unordered_access_views(ctx, 1, 0, 1, &s_str_uav, NULL);
    device_context_dispatch(ctx, 1, 1, 1); /* structured UAV bound to raw UAV shader */
    device_context_set_unordered_access_views(ctx, 1, 0, 1, &s_raw_uav, NULL);
    device_context_set_shader(ctx, 5, cs_sample);
    device_context_dispatch(ctx, 1, 1, 1); /* unsupported sample_l after store_raw */
    device_context_set_shader(ctx, 5, cs_non_uniform);
    device_context_dispatch(ctx, 1, 1, 1); /* non-uniform sync_g_t after thread 0 store_raw */
    CHECK(query_issue(stats_q, 1) == S_OK);
    memset(stats, 0xff, sizeof(stats));
    CHECK(query_get_data(stats_q, stats, sizeof(stats), 0) == S_OK && stats[10] == 0);

    CHECK(resource_map(buffer_get_resource(s_raw), 0, &m, NULL, MAP_READ) == S_OK);
    CHECK(memcmp(m.data, sentinel, sizeof(sentinel)) == 0);
    CHECK(resource_unmap(buffer_get_resource(s_raw), 0) == S_OK);
    CHECK(resource_map(buffer_get_resource(s_str), 0, &m, NULL, MAP_READ) == S_OK);
    CHECK(memcmp(m.data, sentinel, sizeof(sentinel)) == 0);
    CHECK(resource_unmap(buffer_get_resource(s_str), 0) == S_OK);

    device_context_reset_state(ctx);
    CHECK(query_decref(stats_q) == 0);
    CHECK(unordered_access_view_decref(s_raw_uav) == 0 && unordered_access_view_decref(s_str_uav) == 0);
    CHECK(buffer_decref(s_raw) == 0 && buffer_decref(s_str) == 0);
    CHECK(buffer_decref(bad_ind) == 0 && buffer_decref(ok_ind) == 0);
    CHECK(shader_decref(cs_write) == 0 && shader_decref(cs_sample) == 0 && shader_decref(cs_non_uniform) == 0);
    CHECK(device_decref(dev) == 0);
    puts("PASS wined3d_compute");
    return 0;
}
