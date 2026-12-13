// WDDM mode negotiation, display-DC transfer function, dirty color fill.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
typedef LONG (WINAPI *Kmt)(void *);
#define BIND(name) Kmt name = (Kmt)(void *)GetProcAddress(nt, "NtGdiDdDDI" #name); CHECK(name)
#define INVALID ((LONG)0xc000000d)
typedef struct { UINT handle; LUID luid; UINT sources; BOOL precise; } Info;
typedef struct { UINT count; Info *items; } List;
typedef struct { UINT adapter, pad, flags, device; UINT64 rest[6]; } Create;
#define OPEN_DEVICE() \
    BIND(EnumAdapters2); BIND(CloseAdapter); BIND(CreateDevice); BIND(DestroyDevice); \
    Info info = {0}; List list = {1,&info}; Create c = {0}; \
    CHECK(EnumAdapters2(&list) == 0 && list.count <= 1); \
    if (list.count != 0) { \
        c.adapter = info.handle; CHECK(CreateDevice(&c)==0 && c.device); \
    } else { \
        CHECK(CreateDevice(&c) == INVALID && !c.device); \
    }
#define CLOSE_DEVICE() do { CHECK(DestroyDevice(&c.device)==0); CHECK(CloseAdapter(&info.handle)==0); } while(0)
typedef struct { UINT width,height,format,hz,num,den,scan,orientation,fixed,flags[2]; } Mode;
typedef struct { UINT adapter,source; Mode *modes; UINT count; } Modes;
typedef struct { UINT adapter,source,width,height,format; UINT (*methods)[3]; UINT count; } Samples;
typedef struct { UINT device; UINT *types,*sources; UINT count; } Owner;
typedef struct { UINT device,source,kind; WORD *curve; UINT size; } Gamma;
typedef struct {
    UINT device; HWND window; UINT sourceID,source,destination,color;
    RECT dst,src; UINT count; RECT *rects; UINT queued,interval,flags,n,contexts[64];
    HANDLE semaphore; UINT64 history[128];
} PresentPacket;
_Static_assert(sizeof(Mode)==44 && sizeof(Modes)==24 && sizeof(Samples)==40, "mode layout");
_Static_assert(sizeof(Gamma)==32 && offsetof(PresentPacket,semaphore)==352, "present layout");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt=LoadLibraryW(L"win32u.dll");
    CHECK(nt);
    BIND(GetDisplayModeList); BIND(GetMultisampleMethodList);
    BIND(GetSharedPrimaryHandle); BIND(SetGammaRamp); BIND(SetVidPnSourceOwner); BIND(Present);
    CHECK(Present(NULL)==INVALID && SetGammaRamp(NULL)==INVALID);
    Modes modes={0}; modes.count=0x5151;
    CHECK(GetDisplayModeList(&modes)==INVALID && modes.count==0x5151);
    CHECK(GetMultisampleMethodList(NULL)==INVALID);
    OPEN_DEVICE();
    if (list.count) {
        modes.adapter=info.handle; modes.count=0;
        CHECK(GetDisplayModeList(&modes)==0 && modes.count);
        UINT n=modes.count;
        modes.modes=HeapAlloc(GetProcessHeap(),HEAP_ZERO_MEMORY,n*sizeof(Mode));
        CHECK(modes.modes);
        modes.count=n-1;
        CHECK(GetDisplayModeList(&modes)==(LONG)0xc0000023 && modes.count==n && !modes.modes->width);
        CHECK(GetDisplayModeList(&modes)==0 && modes.count==n);
        for(UINT i=0;i<n;i++) {
            Mode *m=modes.modes+i;
            CHECK(m->width && m->height && m->format==22 && m->num && m->den && m->hz);
        }
        CHECK(HeapFree(GetProcessHeap(),0,modes.modes));
        Samples ms={info.handle,0,640,480,22,NULL,0};
        CHECK(GetMultisampleMethodList(&ms)==0 && ms.count<=4);
        UINT methods[4][3]={{0}};
        ms.methods=methods;
        CHECK(GetMultisampleMethodList(&ms)==0);
        for(UINT i=0;i<ms.count;i++) {
            CHECK(methods[i][0]>=2 && methods[i][1]==1 && !methods[i][2]);
        }
        UINT primary[]={info.handle,0,0x5151};
        CHECK(GetSharedPrimaryHandle(primary)==0 && !primary[2]);
        UINT type=2, id=0;
        Owner own={c.device,&type,&id,1};
        WORD curve[768], result[768];
        for(UINT i=0;i<768;i++) curve[i]=(i%256)*97;
        Gamma gamma={c.device,0,2,curve,sizeof(curve)};
        CHECK(SetGammaRamp(&gamma)==(LONG)0xc0000022);
        CHECK(SetVidPnSourceOwner(&own)==0 && SetGammaRamp(&gamma)==0);
        HDC display=CreateDCW(L"DISPLAY",NULL,NULL,NULL);
        CHECK(display && GetDeviceGammaRamp(display,result) && !memcmp(curve,result,sizeof(curve)));
        curve[0]=0xffff;
        CHECK(SetGammaRamp(&gamma)==INVALID);
        type=0;
        CHECK(SetVidPnSourceOwner(&own)==0);
        CHECK(GetDeviceGammaRamp(display,result) && result[1]==256);
        CHECK(DeleteDC(display));
        HWND hwnd=CreateWindowExW(0,L"STATIC",NULL,WS_POPUP,0,0,96,80,NULL,NULL,NULL,NULL);
        CHECK(hwnd);
        HDC dc=GetDC(hwnd);
        CHECK(dc);
        COLORREF old=GetPixel(dc,1,1);
        PresentPacket fill={0};
        fill.device=c.device; fill.window=hwnd; fill.color=0xff123456;
        fill.flags=2;
        CHECK(Present(&fill)==INVALID);
        RECT dirty[]={{2,2,12,12},{30,30,35,35}};
        fill.count=2; fill.rects=dirty;
        CHECK(Present(&fill)==0);
        CHECK(GetPixel(dc,5,5)==RGB(0x12,0x34,0x56));
        CHECK(GetPixel(dc,31,31)==RGB(0x12,0x34,0x56) && GetPixel(dc,1,1)==old);
        CHECK(ReleaseDC(hwnd,dc) && DestroyWindow(hwnd));
        CLOSE_DEVICE();
    }
    puts("PASS win32u_display");
    return 0;
}
