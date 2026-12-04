// The Rust harness supplies one original blit vertex shader and seven pixel
// shaders. Compare each one with integer math, including zero source alpha.
// Multiples of six keep conversion with 1/3 and 2/3 alpha exact in UNORM8.
static DWORD texel(int x, int y, int mode) {
    int a = 85 * ((x + y) & 3);
    int rgb[3] = {6 * (x + 1), 6 * (y + 2), 6 * (x + y + 1)};
    if (mode >= 4) rgb[1] = rgb[2] = rgb[0];
    for (int i = 0; i < 3; ++i) {
        if (mode == 2 || mode == 5) rgb[i] = rgb[i] * a / 255;
        if ((mode == 3 || mode == 6) && a) rgb[i] = rgb[i] * 255 / a;
        if (rgb[i] > 255) rgb[i] = 255;
    }
    if (mode >= 1 && mode <= 3) rgb[1] = 255;
    return D3DCOLOR_ARGB(a, rgb[0], rgb[1], rgb[2]);
}

int main(void) {
    IDirect3DDevice9 *d = device();
    IDirect3DVertexShader9 *v;
    OK(CALL(d, CreateVertexShader, standardvs, &v));
    OK(CALL(d, SetVertexShader, v));
    CALL(v, Release);
    const D3DVERTEXELEMENT9 elements[] = {
        {0, 0, D3DDECLTYPE_FLOAT2, D3DDECLMETHOD_DEFAULT, D3DDECLUSAGE_POSITION, 0},
        D3DDECL_END()
    };
    IDirect3DVertexDeclaration9 *decl;
    OK(CALL(d, CreateVertexDeclaration, elements, &decl));
    OK(CALL(d, SetVertexDeclaration, decl));
    CALL(decl, Release);
    IDirect3DTexture9 *texture;
    D3DLOCKED_RECT lock;
    OK(CALL(d, CreateTexture, SIDE, SIDE, 1, 0, D3DFMT_A8R8G8B8,
            D3DPOOL_MANAGED, &texture, NULL));
    OK(CALL(texture, LockRect, 0, &lock, NULL, 0));
    for (int y = 0; y < SIDE; ++y) {
        for (int x = 0; x < SIDE; ++x) {
            DWORD color = texel(x, y, 0);
            memcpy((BYTE *)lock.pBits + y * lock.Pitch + 4 * x, &color, 4);
        }
    }
    OK(CALL(texture, UnlockRect, 0));
    OK(CALL(d, SetTexture, 0, (IDirect3DBaseTexture9 *)texture));
    CALL(texture, Release);
    OK(CALL(d, SetSamplerState, 0, D3DSAMP_MINFILTER, D3DTEXF_LINEAR));
    OK(CALL(d, SetSamplerState, 0, D3DSAMP_MAGFILTER, D3DTEXF_LINEAR));
    const float quad[][2] = {{-1, 1}, {1, 1}, {-1, -1}, {1, -1}};
    const DWORD *shaders[] = {
        passthroughps, componentmaskps, componentmaskpremultps, componentmaskunmultps,
        luminanceps, luminancepremultps, luminanceunmultps
    };
    for (int mode = 0; mode < 7; ++mode) {
        IDirect3DPixelShader9 *p;
        OK(CALL(d, CreatePixelShader, shaders[mode], &p));
        OK(CALL(d, SetPixelShader, p));
        CALL(p, Release);
        const int mask = mode >= 1 && mode <= 3;
        const float pc[] = {1, !mask, 1, 1, 0, mask, 0, 0};
        OK(CALL(d, SetPixelShaderConstantF, 0, pc, 2));
        for (int flip = 0; flip <= 1; ++flip) {
            // D3D9's own half-pixel correction puts the linearly filtered
            // sample at a texel center. A second correction changes pixels.
            const float vc[] = {-1.0f / SIDE, 1.0f / SIDE, 0, 0, 0, flip, 1, flip ? -1 : 1};
            OK(CALL(d, SetVertexShaderConstantF, 0, vc, 2));
            OK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET, CLEAR_COLOR, 1.0f, 0));
            OK(CALL(d, BeginScene));
            OK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLESTRIP, 2, quad, sizeof(quad[0])));
            OK(CALL(d, EndScene));
            IDirect3DSurface9 *cpu = readback(d, &lock);
            for (int y = 0; y < SIDE; ++y)
                for (int x = 0; x < SIDE; ++x)
                    pixel(&lock, x, y, texel(x, flip ? SIDE - 1 - y : y, mode));
            OK(CALL(cpu, UnlockRect));
            CALL(cpu, Release);
        }
    }
    CALL(d, Release);
    puts("SM13 BLIT PASS");
    return 0;
}
