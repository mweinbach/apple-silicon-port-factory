#include <d3d8.h>
#include "check.h"

// The skipped DWORD tests the declaration offset. The first CONST is used
// for position, the second has the same bits as the declaration terminator.
static const DWORD decl[] = {
    D3DVSD_STREAM(0), D3DVSD_REG(0, D3DVSDT_FLOAT2), D3DVSD_SKIP(1),
    D3DVSD_REG(7, D3DVSDT_FLOAT2), D3DVSD_CONST(1, 2),
    0x3f800000, 0x3f800000, 0x3f800000, 0x3f800000, 0xffffffff, 0, 0, 0, D3DVSD_END()
};
static const DWORD vertex[] = {
    0xfffe0101, 0x0001fffe, 0xffff, // COMMENT containing END
    5, 0xc00f0000, 0x90e40000, 0xa0e40001, // mul oPos, v0, c1
    1, 0xe0030000, 0x90e40007, // mov oT0.xy, v7
    0xffff
};
static const DWORD ps14[] = {
    0xffff0104, 66, 0x800f0000, 0xb0e40000, // texld r0, t0
    5, 0x800f0000, 0x80e40000, 0xa0e40000, 0xffff // mul r0, r0, c0
};
static const DWORD paired[] = {
    0xffff0103, 66, 0xb00f0000, // tex t0
    1, 0x800f0000, 0xb0e40000, // mov r0, t0
    5, 0x80070000, 0x80e40000, 0xa0e40000, // mul r0.rgb, r0, c0
    0x40000001, 0x80080000, 0x80aa0000, // +mov r0.a, r0.b (before MUL)
    0xffff
};
struct Vertex { float x, y, skip, u, v; };
static const struct Vertex vertices[] = {
    {0}, {-1, 1, 42, -0.0625f, -0.0625f}, {3, 1, 42, 1.9375f, -0.0625f},
    {-1, -3, 42, -0.0625f, 1.9375f}
};
static const DWORD texels[] = {0xff804020, 0xffa05030, 0xffc06040, 0xffe07050};

static void verify(IDirect3DDevice8 *d, int minor) {
    IDirect3DSurface8 *rt;
    D3DLOCKED_RECT lock;
    OK(CALL(d, GetRenderTarget, &rt));
    OK(CALL(rt, LockRect, &lock, NULL, D3DLOCK_READONLY));
    for (int y = 0; y < SIDE; ++y) {
        for (int x = 0; x < SIDE; ++x) {
            DWORD want = CLEAR_COLOR;
            if (x >= 2 && x < 6 && y >= 1 && y < 5) {
                DWORD t = texels[(x == 5) + 2 * (y == 4)];
                DWORD alpha = minor == 3 ? (t & 255) << 24 : 0xff000000;
                want = alpha | (t & 0xff00) | ((t & 0xff0000) >> (minor & 1));
            }
            pixel(&lock, x, y, want);
        }
    }
    OK(CALL(rt, UnlockRect));
    CALL(rt, Release);
}

// Preserve the PS 1.3 output between two disjoint clears, then replace only
// red. The clears are in target coordinates and clipped to the viewport.
static void redraw(IDirect3DDevice8 *d) {
    const D3DRECT rects[] = {{0, 0, 3, 3}, {4, 4, SIDE, SIDE}};
    const float tint[] = {0.25f, 0, 0, 0};
    OK(CALL(d, SetRenderState, D3DRS_COLORWRITEENABLE, D3DCOLORWRITEENABLE_RED));
    OK(CALL(d, Clear, 2, rects, D3DCLEAR_TARGET, 0x375fa1be, 1.0f, 0));
    OK(CALL(d, SetPixelShaderConstant, 0, tint, 1));
    OK(CALL(d, BeginScene));
    OK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 1, sizeof(struct Vertex)));
    OK(CALL(d, EndScene));
    IDirect3DSurface8 *rt;
    D3DLOCKED_RECT lock;
    OK(CALL(d, GetRenderTarget, &rt));
    OK(CALL(rt, LockRect, &lock, NULL, D3DLOCK_READONLY));
    for (int y = 0; y < SIDE; ++y) {
        for (int x = 0; x < SIDE; ++x) {
            DWORD want = CLEAR_COLOR;
            if (x >= 2 && x < 6 && y >= 1 && y < 5) {
                DWORD t = texels[(x == 5) + 2 * (y == 4)];
                int cleared = (x < 3 && y < 3) || (x >= 4 && y >= 4);
                want = (cleared ? 0x3700a1be : ((t & 255) << 24) | (t & 0xff00))
                     | ((t & 0xff0000) >> 2);
            }
            pixel(&lock, x, y, want);
        }
    }
    OK(CALL(rt, UnlockRect));
    CALL(rt, Release);
    OK(CALL(d, SetRenderState, D3DRS_COLORWRITEENABLE, 15));
    puts("SM13 D3D8 clipped clears and masked redraw verified");
}

int main(void) {
    // Some MinGW SDKs ship the header without an import library for d3d8.
    HMODULE dll = LoadLibraryA("d3d8.dll");
    CHECK(dll);
    IDirect3D8 *(WINAPI *create)(UINT) = (void *)GetProcAddress(dll, "Direct3DCreate8");
    CHECK(create);
    IDirect3D8 *api = create(D3D_SDK_VERSION);
    CHECK(api);
    D3DPRESENT_PARAMETERS pp = {0};
    pp.Windowed = TRUE;
    pp.SwapEffect = D3DSWAPEFFECT_DISCARD;
    pp.BackBufferWidth = pp.BackBufferHeight = SIDE;
    pp.BackBufferFormat = D3DFMT_A8R8G8B8;
    pp.Flags = D3DPRESENTFLAG_LOCKABLE_BACKBUFFER;
    IDirect3DDevice8 *d;
    OK(CALL(api, CreateDevice, 0, D3DDEVTYPE_HAL, NULL,
            D3DCREATE_HARDWARE_VERTEXPROCESSING, &pp, &d));

    DWORD vs, size = 0, copy[64];
    OK(CALL(d, CreateVertexShader, decl, vertex, &vs, 0));
    OK(CALL(d, GetVertexShaderFunction, vs, NULL, &size));
    CHECK(size == sizeof(vertex));
    size -= 4;
    CHECK(CALL(d, GetVertexShaderFunction, vs, copy, &size) == D3DERR_MOREDATA);
    OK(CALL(d, GetVertexShaderFunction, vs, copy, &size));
    CHECK(size == sizeof(vertex) && !memcmp(copy, vertex, size));
    size = sizeof(copy);
    OK(CALL(d, GetVertexShaderDeclaration, vs, copy, &size));
    CHECK(size == sizeof(decl) && !memcmp(copy, decl, size));
    DWORD vs10;
    memcpy(copy, vertex, sizeof(vertex));
    copy[0] = 0xfffe0100;
    OK(CALL(d, CreateVertexShader, decl, copy, &vs10, 0));
    OK(CALL(d, SetVertexShader, vs));
    const float zero[4] = {0};
    OK(CALL(d, SetVertexShaderConstant, 1, zero, 1));
    OK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET, CLEAR_COLOR, 1.0f, 0));
    const D3DVIEWPORT8 vp = {2, 1, 4, 4, 0, 1};
    OK(CALL(d, SetViewport, &vp));
    OK(CALL(d, SetRenderState, D3DRS_CULLMODE, D3DCULL_NONE));
    IDirect3DTexture8 *tex;
    OK(CALL(d, CreateTexture, 2, 2, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, &tex));
    D3DLOCKED_RECT lock;
    OK(CALL(tex, LockRect, 0, &lock, NULL, 0));
    memcpy(lock.pBits, texels, 8);
    memcpy((BYTE *)lock.pBits + lock.Pitch, texels + 2, 8);
    OK(CALL(tex, UnlockRect, 0));
    OK(CALL(d, SetTexture, 0, (IDirect3DBaseTexture8 *)tex));
    OK(CALL(d, SetTextureStageState, 0, D3DTSS_ADDRESSU, D3DTADDRESS_CLAMP));
    OK(CALL(d, SetTextureStageState, 0, D3DTSS_ADDRESSV, D3DTADDRESS_CLAMP));

    // Exercise SetIndices' unsigned base, then UP with a nonzero minimum.
    IDirect3DVertexBuffer8 *vb;
    IDirect3DIndexBuffer8 *ib;
    BYTE *data;
    const WORD ix[] = {0, 1, 2};
    const DWORD ix_up[] = {1, 2, 3};
    OK(CALL(d, CreateVertexBuffer, sizeof(vertices), 0, 0, D3DPOOL_MANAGED, &vb));
    OK(CALL(vb, Lock, 0, 0, &data, 0));
    memcpy(data, vertices, sizeof(vertices));
    OK(CALL(vb, Unlock));
    OK(CALL(d, CreateIndexBuffer, sizeof(ix), 0, D3DFMT_INDEX16, D3DPOOL_MANAGED, &ib));
    OK(CALL(ib, Lock, 0, 0, &data, 0));
    memcpy(data, ix, sizeof(ix));
    OK(CALL(ib, Unlock));
    OK(CALL(d, SetStreamSource, 0, vb, sizeof(struct Vertex)));
    OK(CALL(d, SetIndices, ib, 1));
    for (int minor = 0; minor <= 4; ++minor) {
        DWORD early[] = {
            0xffff0100u + minor, 66, 0xb00f0000, // tex t0
            5, 0x800f0000, 0xb0e40000, 0xa0e40000, 0xffff // mul r0, t0, c0
        };
        const DWORD *code = minor == 4 ? ps14 : minor == 3 ? paired : early;
        DWORD code_size = minor == 4 ? sizeof(ps14) : minor == 3 ? sizeof(paired) : sizeof(early);
        DWORD ps;
        OK(CALL(d, SetVertexShader, minor == 0 ? vs10 : vs));
        OK(CALL(d, CreatePixelShader, code, &ps));
        size = sizeof(copy);
        OK(CALL(d, GetPixelShaderFunction, ps, copy, &size));
        CHECK(size == code_size && !memcmp(copy, code, size));
        OK(CALL(d, SetPixelShader, ps));
        const float tint[] = {minor & 1 ? 0.5f : 1.0f, 1, 0, 1};
        OK(CALL(d, SetPixelShaderConstant, 0, tint, 1));
        OK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET, CLEAR_COLOR, 1.0f, 0));
        OK(CALL(d, BeginScene));
        if (minor == 0) {
            OK(CALL(d, DrawIndexedPrimitive, D3DPT_TRIANGLELIST, 0, 3, 0, 1));
        } else if (minor == 1) {
            OK(CALL(d, DrawPrimitive, D3DPT_TRIANGLESTRIP, 1, 1));
        } else if (minor == 2) {
            OK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLEFAN, 1, vertices + 1, sizeof(struct Vertex)));
        } else {
            OK(CALL(d, DrawIndexedPrimitiveUP, D3DPT_TRIANGLELIST, 1, 3, 1,
                    ix_up, D3DFMT_INDEX32, vertices, sizeof(struct Vertex)));
        }
        OK(CALL(d, EndScene));
        verify(d, minor);
        if (minor == 3) redraw(d);
        OK(CALL(d, SetPixelShader, 0));
        OK(CALL(d, DeletePixelShader, ps));
    }
    float got[4];
    OK(CALL(d, GetVertexShaderConstant, 1, got, 1));
    CHECK(!memcmp(got, zero, sizeof(got)));
    DWORD bad;
    CHECK(CALL(d, CreatePixelShader, vertex, &bad) == D3DERR_INVALIDCALL);
    // A single programmable stage must fail without modifying the surface.
    OK(CALL(d, BeginScene));
    CHECK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 1,
               sizeof(struct Vertex)) == D3DERR_INVALIDCALL);
    OK(CALL(d, EndScene));
    CHECK(CALL(d, Clear, 1, NULL, D3DCLEAR_TARGET, 0, 1.0f, 0) == D3DERR_INVALIDCALL);
    CHECK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET | D3DCLEAR_ZBUFFER, 0, 1.0f, 0) == D3DERR_INVALIDCALL);
    verify(d, 4);
    DWORD fixed;
    OK(CALL(d, CreateVertexShader, decl, NULL, &fixed, 0));
    OK(CALL(d, GetVertexShaderFunction, fixed, NULL, &size));
    CHECK(size == 0);
    OK(CALL(d, SetVertexShader, fixed));
    OK(CALL(d, BeginScene));
    OK(CALL(d, DrawPrimitive, D3DPT_TRIANGLELIST, 0, 1));
    OK(CALL(d, EndScene));
    verify(d, 4);
    OK(CALL(d, SetVertexShader, D3DFVF_XYZ));
    OK(CALL(d, DeleteVertexShader, fixed));
    OK(CALL(d, DeleteVertexShader, vs10));
    OK(CALL(d, DeleteVertexShader, vs));
    OK(CALL(d, SetTexture, 0, NULL));
    CALL(tex, Release);
    CALL(ib, Release);
    CALL(vb, Release);
    CALL(d, Release);
    CALL(api, Release);
    puts("SM13 D3D8 PASS");
    return 0;
}
