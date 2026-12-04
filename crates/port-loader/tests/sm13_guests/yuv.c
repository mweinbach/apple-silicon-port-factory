// The harness prepends device9.h and the three user-supplied FXC arrays.
// Compute expected RGB independently in byte units, allowing one UNORM step.
static const DWORD vs[] = {
    0xfffe0200,
    0x0200001f, 0x80000000, 0x900f0000, // dcl_position v0
    0x0200001f, 0x80000005, 0x900f0001, // dcl_texcoord v1
    0x02000001, 0xc00f0000, 0x90e40000,
    0x02000001, 0xe0030000, 0x90e40001,
    0x02000001, 0xd00f0000, 0xa0e40000, // mov oD0, c0
    0xffff
};
static const BYTE planes[3][4] = {
    {110, 160, 70, 203}, {74, 100, 150, 190}, {158, 90, 200, 111}
};
static int unorm(double value) {
    return value <= 0 ? 0 : value >= 255 ? 255 : (int)(value + 0.5);
}
static void verify(IDirect3DDevice9 *d, int mode) {
    // JPEG full range, BT.601 studio range, BT.709 studio range.
    const double coefficients[][5] = {
        {1, 1.402, -0.3441, -0.7141, 1.772},
        {1.1644, 1.596, -0.3918, -0.813, 2.0172},
        {1.1644, 1.7927, -0.2132, -0.5329, 2.1124}
    };
    const double *c = coefficients[mode];
    D3DLOCKED_RECT lock;
    IDirect3DSurface9 *cpu = readback(d, &lock);
    for (int y = 0; y < SIDE; ++y) {
        for (int x = 0; x < SIDE; ++x) {
            int i = (x >= 4) + 2 * (y >= 4);
            double l = c[0] * (planes[0][i] - (mode ? 16 : 0));
            double u = planes[1][i] - 128, v = planes[2][i] - 128;
            int r = unorm(l + c[1] * v), g = unorm(l + c[2] * u + c[3] * v);
            int b = unorm(l + c[4] * u);
            const BYTE *p = (const BYTE *)lock.pBits + y * lock.Pitch + 4 * x;
            if (abs(p[0] - b) > 1 || abs(p[1] - g) > 1 || abs(p[2] - r) > 1 || p[3] != 255) {
                pixel(&lock, x, y, D3DCOLOR_ARGB(255, r, g, b));
            }
        }
    }
    OK(CALL(cpu, UnlockRect));
    CALL(cpu, Release);
}
int main(void) {
    IDirect3DDevice9 *d = device();
    IDirect3DVertexShader9 *v;
    OK(CALL(d, CreateVertexShader, vs, &v));
    OK(CALL(d, SetVertexShader, v));
    CALL(v, Release);
    const float white[] = {1, 1, 1, 1};
    OK(CALL(d, SetVertexShaderConstantF, 0, white, 1));
    OK(CALL(d, SetFVF, D3DFVF_XYZ | D3DFVF_TEX1));
    for (int slot = 0; slot < 3; ++slot) {
        IDirect3DTexture9 *tex;
        OK(CALL(d, CreateTexture, 2, 2, 1, 0, D3DFMT_L8, D3DPOOL_MANAGED, &tex, NULL));
        D3DLOCKED_RECT lock;
        OK(CALL(tex, LockRect, 0, &lock, NULL, 0));
        memcpy(lock.pBits, planes[slot], 2);
        memcpy((BYTE *)lock.pBits + lock.Pitch, planes[slot] + 2, 2);
        OK(CALL(tex, UnlockRect, 0));
        OK(CALL(d, SetTexture, slot, (IDirect3DBaseTexture9 *)tex));
        CALL(tex, Release);
    }
    const float vertices[][5] = {
        {-1, 1, 0, 0.0625f, 0.0625f}, {3, 1, 0, 2.0625f, 0.0625f},
        {-1, -3, 0, 0.0625f, 2.0625f}
    };
    const DWORD *shaders[] = {ps0, ps1, ps2};
    for (int mode = 0; mode < 3; ++mode) {
        IDirect3DPixelShader9 *ps;
        OK(CALL(d, CreatePixelShader, shaders[mode], &ps));
        OK(CALL(d, SetPixelShader, ps));
        CALL(ps, Release);
        OK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET, CLEAR_COLOR, 1.0f, 0));
        OK(CALL(d, BeginScene));
        OK(CALL(d, DrawPrimitiveUP, D3DPT_TRIANGLELIST, 1, vertices, sizeof(vertices[0])));
        OK(CALL(d, EndScene));
        verify(d, mode);
    }
    CALL(d, Release);
    puts("SM13 YUV PASS");
    return 0;
}
