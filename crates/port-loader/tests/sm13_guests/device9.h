#include <d3d9.h>
#include "check.h"

static IDirect3DDevice9 *device(void) {
    IDirect3D9 *api = Direct3DCreate9(D3D_SDK_VERSION);
    CHECK(api);
    D3DPRESENT_PARAMETERS pp = {0};
    pp.Windowed = TRUE;
    pp.SwapEffect = D3DSWAPEFFECT_DISCARD;
    pp.BackBufferWidth = pp.BackBufferHeight = SIDE;
    pp.BackBufferFormat = D3DFMT_A8R8G8B8;
    IDirect3DDevice9 *d;
    OK(CALL(api, CreateDevice, 0, D3DDEVTYPE_HAL, NULL,
            D3DCREATE_HARDWARE_VERTEXPROCESSING, &pp, &d));
    CALL(api, Release);
    return d;
}

static IDirect3DSurface9 *readback(IDirect3DDevice9 *d, D3DLOCKED_RECT *lock) {
    IDirect3DSurface9 *rt, *cpu;
    OK(CALL(d, GetRenderTarget, 0, &rt));
    OK(CALL(d, CreateOffscreenPlainSurface, SIDE, SIDE, D3DFMT_A8R8G8B8,
            D3DPOOL_SYSTEMMEM, &cpu, NULL));
    OK(CALL(d, GetRenderTargetData, rt, cpu));
    CALL(rt, Release);
    OK(CALL(cpu, LockRect, lock, NULL, D3DLOCK_READONLY));
    return cpu;
}
