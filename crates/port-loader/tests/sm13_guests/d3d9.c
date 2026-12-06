#include "device9.h"

static const DWORD vs2[] = {
    0xfffe0200,
    0x0200001f, 0x80000000, 0x900f000b, // dcl_position v11
    0x0200001f, 0x8000000a, 0x900f000e, // dcl_color v14
    0x02000001, 0xc00f0000, 0x90e4000b, // mov oPos, v11
    0x02000001, 0xd00f0000, 0x90e4000e, // mov oD0, v14
    0xffff
};
static const DWORD ps2[] = {
    0xffff0200, 0x0002fffe, 0xffff, 0x12345678,
    0x0200001f, 0x80000000, 0x900f0000, // dcl v0
    0x03000005, 0x800f0000, 0x90e40000, 0xa0e40002, // mul r0, v0, c2
    0x02000001, 0x800f0800, 0x80e40000, 0xffff
};
static const DWORD vs3[] = {
    0xfffe0300,
    0x0200001f, 0x80000000, 0x900f000b, // dcl_position v11
    0x0200001f, 0x8000000a, 0x900f000e, // dcl_color v14
    0x0200001f, 0x80000000, 0xe00f0005, // dcl_position o5
    0x0200001f, 0x80020005, 0xe00f0007, // dcl_texcoord2 o7
    0x0200001f, 0x90000000, 0xa00f0802, // dcl_2d s2 (vertex texture)
    0x05000051, 0xa00f0004, 0x3f000000, 0x3f000000, 0, 0,
    0x02000001, 0xe00f0005, 0x90e4000b,
    0x02000001, 0x800f0001, 0xa0e40004,
    0x0300005f, 0x800f0000, 0x80e40001, 0xa0e40802, // texldl r0, r1, s2
    0x03000005, 0x800f0000, 0x90e4000e, 0x80e40000,
    0x03000005, 0xe00f0007, 0x80e40000, 0xa0e40003,
    0xffff
};
static const DWORD ps3[] = {
    0xffff0300,
    0x0200001f, 0x80020005, 0x900f0004, // dcl_texcoord2 v4
    0x0200001f, 0x80000000, 0x90031000, // dcl vPos.xy
    0x0200001f, 0x80000000, 0x90011001, // dcl vFace
    0x05000051, 0xa00f0004, 0, 0xffff, 0, 0, // def c4 with embedded END
    0x02000001, 0x800f0000, 0x90e40004, // mov r0, v4
    0x03000005, 0x80030000, 0x90e41000, 0xa0e40000, // mul r0.xy, vPos, c0
    0x02040029, 0x90001001, 0xa0000004, // if_lt vFace, c4.x
    0x02000001, 0x80040000, 0xa0e40001, // mov r0.z, c1.z
    43,
    0x01000028, 0xe0e40801, // if b1
    0x02000001, 0x80080000, 0xa0e40001, // mov r0.w, c1.w
    43,
    0x02000001, 0x800f0800, 0x80e40000, 0xffff
};

struct Vertex { float x, y, z; DWORD color; };
static const struct Vertex vertices[] = {
    {0}, {0}, {-1, 1, 0, 0xffc08040}, {3, 1, 0, 0xffc08040}, {-1, -3, 0, 0xffc08040}
};
static const DWORD indices[] = {999, 2, 3, 4};

static void verify(IDirect3DDevice9 *d, int model, int back) {
    D3DLOCKED_RECT lock;
    IDirect3DSurface9 *cpu = readback(d, &lock);
    for (int y = 0; y < SIDE; ++y) {
        for (int x = 0; x < SIDE; ++x) {
            DWORD want = CLEAR_COLOR;
            if (model == 2) {
                want = 0xff608000; // D3DCOLOR multiplied by c2
            } else if (x >= 1 && x < 7 && y >= 2 && y < 6) {
                // Absolute integer pixel centers, winding and a changed BOOL.
                want = D3DCOLOR_ARGB(back ? 96 : 255, 32 * x, 16 * y, back ? 204 : 16);
            }
            pixel(&lock, x, y, want);
        }
    }
    OK(CALL(cpu, UnlockRect));
    CALL(cpu, Release);
}

// Clear only the intersection of the current viewport, scissor and two
// target-space rectangles. The additive draw changes just the blue channel.
static void redraw(IDirect3DDevice9 *d) {
    const D3DRECT rects[] = {{0, 0, 3, 4}, {4, 5, SIDE, SIDE}};
    OK(CALL(d, SetRenderState, D3DRS_COLORWRITEENABLE, D3DCOLORWRITEENABLE_BLUE));
    OK(CALL(d, Clear, 2, rects, D3DCLEAR_TARGET, 0x375fa120, 1.0f, 0));
    OK(CALL(d, SetRenderState, D3DRS_SRCBLEND, D3DBLEND_ONE));
    OK(CALL(d, SetRenderState, D3DRS_DESTBLEND, D3DBLEND_ONE));
    OK(CALL(d, SetRenderState, D3DRS_ALPHABLENDENABLE, TRUE));
    OK(CALL(d, BeginScene));
    OK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 2, sizeof(struct Vertex)));
    OK(CALL(d, EndScene));
    D3DLOCKED_RECT lock;
    IDirect3DSurface9 *cpu = readback(d, &lock);
    for (int y = 0; y < SIDE; ++y) {
        for (int x = 0; x < SIDE; ++x) {
            DWORD want = CLEAR_COLOR;
            if (x >= 1 && x < 7 && y >= 2 && y < 6) {
                int cleared = (x < 3 && y < 4) || (x >= 4 && y >= 5);
                want = cleared ? 0x375fa130 : D3DCOLOR_ARGB(255, 32 * x, 16 * y, 32);
            }
            pixel(&lock, x, y, want);
        }
    }
    OK(CALL(cpu, UnlockRect));
    CALL(cpu, Release);
    OK(CALL(d, SetRenderState, D3DRS_ALPHABLENDENABLE, FALSE));
    OK(CALL(d, SetRenderState, D3DRS_COLORWRITEENABLE, 15));
    puts("SM13 D3D9 clipped clears and additive redraw verified");
}

// D3D9 VS 1.1 carries the input declarations inside the function. Render
// into a smaller texture, then sample it through PS 1.1 on the backbuffer.
static void legacy_multipass(IDirect3DDevice9 *d) {
    const DWORD vs[] = {
        0xfffe0101, 31, 0x80000000, 0x900f0000, 31, 0x8000000a, 0x900f0001,
        1, 0xc00f0000, 0x90e40000, 1, 0xd00f0000, 0x90e40001,
        1, 0xe0030000, 0xa0e40000, 0xffff
    };
    const DWORD tint[] = {0xffff0101, 5, 0x800f0000, 0x90e40000, 0xa0e40002, 0xffff};
    const DWORD sample[] = {0xffff0101, 66, 0xb00f0000, 1, 0x800f0000, 0xb0e40000, 0xffff};
    IDirect3DVertexShader9 *v;
    IDirect3DPixelShader9 *a, *b;
    IDirect3DTexture9 *tex;
    IDirect3DSurface9 *back, *rt;
    OK(CALL(d, CreateVertexShader, vs, &v));
    OK(CALL(d, CreatePixelShader, tint, &a));
    OK(CALL(d, CreatePixelShader, sample, &b));
    OK(CALL(d, SetVertexShader, v));
    OK(CALL(d, SetPixelShader, a));
    const float uv[4] = {0.5f, 0.5f, 0, 1};
    OK(CALL(d, SetVertexShaderConstantF, 0, uv, 1));
    OK(CALL(d, GetRenderTarget, 0, &back));
    OK(CALL(d, CreateTexture, 2, 2, 1, D3DUSAGE_RENDERTARGET,
            D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &tex, NULL));
    OK(CALL(tex, GetSurfaceLevel, 0, &rt));
    OK(CALL(d, SetRenderTarget, 0, rt));
    OK(CALL(d, BeginScene));
    OK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 2, sizeof(struct Vertex)));
    OK(CALL(d, SetPixelShader, b));
    OK(CALL(d, SetTexture, 0, (IDirect3DBaseTexture9 *)tex));
    CHECK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 2,
               sizeof(struct Vertex)) == D3DERR_INVALIDCALL);
    OK(CALL(d, SetRenderTarget, 0, back));
    OK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET, CLEAR_COLOR, 1.0f, 0));
    OK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 2, sizeof(struct Vertex)));
    OK(CALL(d, EndScene));
    verify(d, 2, 0); // same color as the SM2 path, via the intermediate surface
    OK(CALL(d, SetTexture, 0, NULL));
    CALL(rt, Release);
    CALL(back, Release);
    CALL(tex, Release);
    CALL(v, Release);
    CALL(a, Release);
    CALL(b, Release);
}

int main(void) {
    IDirect3DDevice9 *d = device();
    IDirect3DVertexDeclaration9 *decl;
    const D3DVERTEXELEMENT9 elements[] = {
        {0, 0, D3DDECLTYPE_FLOAT3, D3DDECLMETHOD_DEFAULT, D3DDECLUSAGE_POSITION, 0},
        {0, 12, D3DDECLTYPE_D3DCOLOR, D3DDECLMETHOD_DEFAULT, D3DDECLUSAGE_COLOR, 0},
        D3DDECL_END()
    };
    OK(CALL(d, CreateVertexDeclaration, elements, &decl));
    OK(CALL(d, SetVertexDeclaration, decl));
    IDirect3DVertexShader9 *v2, *v3;
    IDirect3DPixelShader9 *p2, *p3, *bad = (void *)1;
    const DWORD invalid[] = {0xffff0300, 0xffff};
    CHECK(CALL(d, CreatePixelShader, invalid, &bad) == D3DERR_INVALIDCALL && !bad);
    OK(CALL(d, CreateVertexShader, vs2, &v2));
    OK(CALL(d, CreatePixelShader, ps2, &p2));
    OK(CALL(d, CreateVertexShader, vs3, &v3));
    OK(CALL(d, CreatePixelShader, ps3, &p3));
    UINT size = 0;
    DWORD copy[128];
    OK(CALL(p2, GetFunction, NULL, &size));
    CHECK(size == sizeof(ps2));
    size--;
    CHECK(CALL(p2, GetFunction, copy, &size) == D3DERR_MOREDATA);
    OK(CALL(p2, GetFunction, copy, &size));
    CHECK(size == sizeof(ps2) && !memcmp(copy, ps2, size));
    size = sizeof(copy);
    OK(CALL(p3, GetFunction, copy, &size));
    CHECK(size == sizeof(ps3) && !memcmp(copy, ps3, size));
    size = sizeof(copy);
    OK(CALL(v3, GetFunction, copy, &size));
    CHECK(size == sizeof(vs3) && !memcmp(copy, vs3, size));

    IDirect3DVertexBuffer9 *vb;
    IDirect3DIndexBuffer9 *ib;
    void *data;
    OK(CALL(d, CreateVertexBuffer, sizeof(vertices), 0, 0, D3DPOOL_MANAGED, &vb, NULL));
    OK(CALL(vb, Lock, 0, 0, &data, 0));
    memcpy(data, vertices, sizeof(vertices));
    OK(CALL(vb, Unlock));
    OK(CALL(d, CreateIndexBuffer, sizeof(indices), 0, D3DFMT_INDEX32, D3DPOOL_MANAGED, &ib, NULL));
    OK(CALL(ib, Lock, 0, 0, &data, 0));
    memcpy(data, indices, sizeof(indices));
    OK(CALL(ib, Unlock));
    UINT stride = sizeof(struct Vertex);
    OK(CALL(d, SetStreamSource, 0, vb, stride, stride));
    OK(CALL(d, SetIndices, ib));
    OK(CALL(d, SetVertexShader, v2));
    OK(CALL(d, SetPixelShader, p2));
    const float tint[] = {0.5f, 1, 0, 1};
    OK(CALL(d, SetPixelShaderConstantF, 2, tint, 1));
    for (int indexed = 0; indexed <= 1; ++indexed) {
        OK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET, CLEAR_COLOR, 1.0f, 0));
        OK(CALL(d, BeginScene));
        if (indexed) {
            CHECK(CALL(d, DrawIndexedPrimitive, D3DPT_TRIANGLELIST, -1, 2, 2, 1, 1) == D3DERR_INVALIDCALL);
            OK(CALL(d, DrawIndexedPrimitive, D3DPT_TRIANGLELIST, -1, 2, 3, 1, 1));
        } else {
            OK(CALL(d, DrawPrimitive, D3DPT_TRIANGLELIST, 1, 1));
        }
        OK(CALL(d, EndScene));
        verify(d, 2, 0);
    }

    legacy_multipass(d);
    OK(CALL(d, SetVertexShader, v3));
    OK(CALL(d, SetPixelShader, p3));
    IDirect3DTexture9 *tex;
    D3DLOCKED_RECT lock;
    DWORD value = 0xffffff80;
    OK(CALL(d, CreateTexture, 1, 1, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, &tex, NULL));
    OK(CALL(tex, LockRect, 0, &lock, NULL, 0));
    memcpy(lock.pBits, &value, 4);
    OK(CALL(tex, UnlockRect, 0));
    OK(CALL(d, SetTexture, D3DVERTEXTEXTURESAMPLER2, (IDirect3DBaseTexture9 *)tex));
    CALL(tex, Release);
    OK(CALL(d, SetFVF, D3DFVF_XYZ | D3DFVF_DIFFUSE));
    OK(CALL(d, SetStreamSource, 0, vb, stride, stride));
    OK(CALL(d, SetRenderState, D3DRS_CULLMODE, D3DCULL_NONE));
    OK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET, CLEAR_COLOR, 1.0f, 0));
    const D3DVIEWPORT9 vp = {1, 1, 6, 6, 0, 1};
    const RECT scissor = {1, 2, 7, 6};
    OK(CALL(d, SetViewport, &vp));
    OK(CALL(d, SetScissorRect, &scissor));
    OK(CALL(d, SetRenderState, D3DRS_SCISSORTESTENABLE, TRUE));
    const float scale[] = {1, 1, 0.5f, 1};
    const float params[] = {32.0f / 255, 16.0f / 255, 0, 0, 0, 0, 0.8f, 96.0f / 255};
    OK(CALL(d, SetVertexShaderConstantF, 3, scale, 1));
    OK(CALL(d, SetPixelShaderConstantF, 0, params, 2));
    for (BOOL back = FALSE; back <= TRUE; ++back) {
        OK(CALL(d, SetPixelShaderConstantB, 1, &back, 1));
        OK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET, CLEAR_COLOR, 1.0f, 0));
        OK(CALL(d, BeginScene));
        if (back) {
            const WORD reverse[] = {0, 2, 1};
            OK(CALL(d, DrawIndexedPrimitiveUP, D3DPT_TRIANGLELIST, 0, 3, 1,
                    reverse, D3DFMT_INDEX16, vertices + 2, stride));
            IDirect3DIndexBuffer9 *bound;
            OK(CALL(d, GetIndices, &bound));
            CHECK(!bound);
        } else {
            OK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 2, stride));
            IDirect3DVertexBuffer9 *bound;
            UINT offset, step;
            OK(CALL(d, GetStreamSource, 0, &bound, &offset, &step));
            CHECK(!bound);
        }
        OK(CALL(d, EndScene));
        verify(d, 3, back);
        if (!back) redraw(d);
    }
    OK(CALL(d, BeginScene));
    CHECK(CALL(d, ProcessVertices, 0, 0, 1, vb, decl, 0) == D3DERR_INVALIDCALL);
    CHECK(CALL(d, DrawRectPatch, 0, NULL, NULL) == D3DERR_INVALIDCALL);
    OK(CALL(d, SetStreamSourceFreq, 0, D3DSTREAMSOURCE_INDEXEDDATA | 2));
    CHECK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 2, stride) == D3DERR_INVALIDCALL);
    UINT freq;
    OK(CALL(d, GetStreamSourceFreq, 0, &freq));
    CHECK(freq == (D3DSTREAMSOURCE_INDEXEDDATA | 2));
    OK(CALL(d, SetStreamSourceFreq, 0, 1));
    OK(CALL(d, SetRenderState, D3DRS_ZENABLE, TRUE));
    CHECK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 2, stride) == D3DERR_INVALIDCALL);
    OK(CALL(d, SetRenderState, D3DRS_ZENABLE, FALSE));
    OK(CALL(d, SetVertexShader, v2));
    CHECK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices + 2, stride) == D3DERR_INVALIDCALL);
    OK(CALL(d, EndScene));
    CHECK(CALL(d, Clear, 1, NULL, D3DCLEAR_TARGET, 0, 1.0f, 0) == D3DERR_INVALIDCALL);
    CHECK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET | D3DCLEAR_ZBUFFER, 0, 1.0f, 0) == D3DERR_INVALIDCALL);
    verify(d, 3, 1);
    OK(CALL(d, SetVertexShader, NULL));
    OK(CALL(d, SetPixelShader, NULL));
    OK(CALL(d, SetTexture, D3DVERTEXTEXTURESAMPLER2, NULL));
    OK(CALL(d, SetVertexDeclaration, NULL));
    CALL(vb, Release);
    CALL(ib, Release);
    CALL(decl, Release);
    CALL(p2, Release);
    CALL(p3, Release);
    CALL(v2, Release);
    CALL(v3, Release);
    CALL(d, Release);
    puts("SM13 D3D9 PASS");
    return 0;
}
