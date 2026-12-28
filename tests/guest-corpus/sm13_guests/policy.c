// The harness sets EXPECT_NATIVE and EXPECT_SEALED for this invocation.
#include "device9.h"
int main(void) {
    IDirect3DDevice9 *d = device();
    // The inherited fixed-function path acknowledges draws and leaves pixels
    // unchanged. Opting in must not route these calls through a dummy shader.
    OK(CALL(d, Clear, 0, NULL, D3DCLEAR_TARGET, CLEAR_COLOR, 1.0f, 0));
    OK(CALL(d, BeginScene));
    OK(CALL(d, DrawPrimitive, D3DPT_TRIANGLELIST, 0, 1));
    OK(CALL(d, EndScene));
    D3DLOCKED_RECT lock;
    IDirect3DSurface9 *cpu = readback(d, &lock);
    for (int y = 0; y < SIDE; ++y)
        for (int x = 0; x < SIDE; ++x)
            pixel(&lock, x, y, CLEAR_COLOR);
    OK(CALL(cpu, UnlockRect));
    CALL(cpu, Release);

    const DWORD opaque[] = {0xffff0200, 0x0001fffe, 0xffff, 0xffff};
    const DWORD valid[] = {0xffff0200, 0x02000001, 0x800f0800, 0xa0e40000, 0xffff};
    IDirect3DPixelShader9 *ps;
    if (EXPECT_NATIVE) {
        CHECK(CALL(d, CreatePixelShader, opaque, &ps) == D3DERR_INVALIDCALL && !ps);
    } else {
        OK(CALL(d, CreatePixelShader, opaque, &ps));
        DWORD copy[4];
        UINT bytes = sizeof(copy);
        OK(CALL(ps, GetFunction, copy, &bytes));
        CHECK(bytes == sizeof(opaque) && !memcmp(copy, opaque, bytes));
        CALL(ps, Release);
    }
    if (EXPECT_NATIVE && EXPECT_SEALED) {
        CHECK(CALL(d, CreatePixelShader, valid, &ps) == D3DERR_INVALIDCALL && !ps);
    } else {
        OK(CALL(d, CreatePixelShader, valid, &ps));
        CALL(ps, Release);
    }
    CALL(d, Release);
    puts("SM13 POLICY PASS");
    return 0;
}
