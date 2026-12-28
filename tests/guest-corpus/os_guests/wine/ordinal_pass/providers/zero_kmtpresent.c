// Win64 guest test for win32u display power, multiplane overlay capability and
// support, post-composition capability, and GDI display name VidPN queries.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);

#define INVALID_PARAM ((LONG)0xc000000d)
#define INVALID_SOURCE ((LONG)0xc01e0304)
#define DEVICE_POWERED_OFF ((LONG)0x8000000f)

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} AdapterInfo;

typedef struct {
    UINT count;
    AdapterInfo *items;
} EnumAdapters2Desc;

typedef struct {
    union {
        UINT adapter;
        void *pointer;
    };
    UINT flags;
    UINT device;
    void *commands;
    UINT size;
    void *allocations;
    UINT count;
    void *patches;
    UINT entries;
} CreateDeviceDesc;

typedef struct {
    UINT hAdapter;
    UINT VidPnSourceId;
} CheckMonitorPowerStateDesc;

typedef struct {
    UINT hAdapter;
    UINT VidPnSourceId;
    UINT MaxPlanes;
    UINT MaxRGBPlanes;
    UINT MaxYUVPlanes;
    UINT OverlayCaps;
    float MaxStretchFactor;
    float MaxShrinkFactor;
} GetMpoCapsDesc;

typedef struct {
    UINT hAdapter;
    UINT VidPnSourceId;
    float MaxStretchFactor;
    float MaxShrinkFactor;
} GetPostCompCapsDesc;

typedef struct {
    WCHAR DeviceName[32];
    UINT VidPnSourceId;
} QueryRemoteVidPnDesc;

typedef struct {
    UINT Flags;
    RECT SrcRect;
    RECT DstRect;
    RECT ClipRect;
    UINT Rotation;
    UINT Blend;
    UINT DirtyRectCount;
    RECT *pDirtyRects;
    UINT VideoFrameFormat;
    UINT YCbCrFlags;
    UINT StereoFormat;
    BOOL StereoLeftViewFrame0;
    BOOL StereoBaseViewFrame0;
    UINT StereoFlipMode;
    UINT StretchQuality;
} MpoAttrs1;

typedef struct {
    UINT hResource;
    LUID CompSurfaceLuid;
    UINT VidPnSourceId;
    MpoAttrs1 PlaneAttributes;
} MpoPlane1;

typedef struct {
    UINT hDevice;
    UINT PlaneCount;
    MpoPlane1 *pOverlayPlanes;
    BOOL Supported;
    UINT ReturnInfo;
} CheckMpoSupport1Desc;

typedef struct {
    UINT Flags;
    RECT SrcRect;
    RECT DstRect;
    RECT ClipRect;
    UINT Rotation;
    UINT Blend;
    UINT DirtyRectCount;
    RECT *pDirtyRects;
    UINT VideoFrameFormat;
    UINT ColorSpace;
    UINT StereoFormat;
    BOOL StereoLeftViewFrame0;
    BOOL StereoBaseViewFrame0;
    UINT StereoFlipMode;
    UINT StretchQuality;
    UINT Reserved1;
} MpoAttrs2;

typedef struct {
    UINT LayerIndex;
    UINT hResource;
    LUID CompSurfaceLuid;
    UINT VidPnSourceId;
    MpoAttrs2 PlaneAttributes;
} MpoPlane2;

typedef struct {
    UINT hAdapter;
    UINT hDevice;
    UINT PlaneCount;
    MpoPlane2 *pOverlayPlanes;
    BOOL Supported;
    UINT ReturnInfo;
} CheckMpoSupport2Desc;

typedef struct {
    UINT Flags;
    RECT SrcRect;
    RECT DstRect;
    RECT ClipRect;
    UINT Rotation;
    UINT Blend;
    UINT DirtyRectCount;
    RECT *pDirtyRects;
    UINT ColorSpace;
    UINT StretchQuality;
    UINT SDRWhiteLevel;
} MpoAttrs3;

typedef struct {
    UINT LayerIndex;
    UINT hResource;
    LUID CompSurfaceLuid;
    UINT VidPnSourceId;
    MpoAttrs3 *pPlaneAttributes;
} MpoPlane3;

typedef struct {
    UINT VidPnSourceId;
    UINT Flags;
    RECT SrcRect;
    RECT DstRect;
    UINT Rotation;
} PostCompWithSource;

typedef struct {
    UINT hAdapter;
    UINT hDevice;
    UINT PlaneCount;
    MpoPlane3 **ppOverlayPlanes;
    UINT PostCompositionCount;
    PostCompWithSource **ppPostComposition;
    BOOL Supported;
    UINT ReturnInfo;
} CheckMpoSupport3Desc;

_Static_assert(sizeof(CheckMonitorPowerStateDesc) == 8, "CheckMonitorPowerState size");
_Static_assert(sizeof(GetMpoCapsDesc) == 32, "GetMpoCaps size");
_Static_assert(offsetof(GetMpoCapsDesc, MaxStretchFactor) == 24, "GetMpoCaps stretch offset");
_Static_assert(sizeof(GetPostCompCapsDesc) == 16, "GetPostCompCaps size");
_Static_assert(sizeof(QueryRemoteVidPnDesc) == 68, "QueryRemoteVidPn size");
_Static_assert(offsetof(QueryRemoteVidPnDesc, VidPnSourceId) == 64, "QueryRemoteVidPn out offset");
_Static_assert(sizeof(MpoAttrs1) == 104 && sizeof(MpoPlane1) == 120, "MPO v1 plane size");
_Static_assert(offsetof(MpoPlane1, PlaneAttributes) == 16, "MPO v1 attrs offset");
_Static_assert(offsetof(MpoPlane1, PlaneAttributes) + offsetof(MpoAttrs1, DirtyRectCount) == 76, "MPO v1 dirty count offset");
_Static_assert(offsetof(MpoPlane1, PlaneAttributes) + offsetof(MpoAttrs1, pDirtyRects) == 80, "MPO v1 dirty ptr offset");
_Static_assert(sizeof(CheckMpoSupport1Desc) == 24, "CheckMpoSupport1 size");
_Static_assert(sizeof(MpoAttrs2) == 104 && sizeof(MpoPlane2) == 128, "MPO v2 plane size");
_Static_assert(offsetof(MpoPlane2, PlaneAttributes) == 24, "MPO v2 attrs offset");
_Static_assert(offsetof(MpoPlane2, PlaneAttributes) + offsetof(MpoAttrs2, DirtyRectCount) == 84, "MPO v2 dirty count offset");
_Static_assert(offsetof(MpoPlane2, PlaneAttributes) + offsetof(MpoAttrs2, pDirtyRects) == 88, "MPO v2 dirty ptr offset");
_Static_assert(sizeof(CheckMpoSupport2Desc) == 32, "CheckMpoSupport2 size");
_Static_assert(sizeof(MpoAttrs3) == 88 && offsetof(MpoAttrs3, SDRWhiteLevel) == 80, "MPO v3 attrs size");
_Static_assert(sizeof(MpoPlane3) == 32 && offsetof(MpoPlane3, pPlaneAttributes) == 24, "MPO v3 plane size");
_Static_assert(sizeof(PostCompWithSource) == 44, "PostCompWithSource size");
_Static_assert(sizeof(CheckMpoSupport3Desc) == 48, "CheckMpoSupport3 size");
_Static_assert(offsetof(CheckMpoSupport3Desc, Supported) == 40, "CheckMpoSupport3 Supported offset");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u);

    KmtFn enum2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIEnumAdapters2");
    KmtFn close_adapter = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICloseAdapter");
    KmtFn create_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateDevice");
    KmtFn destroy_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyDevice");

    KmtFn check_power = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICheckMonitorPowerState");
    KmtFn get_mpo_caps = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIGetMultiPlaneOverlayCaps");
    KmtFn get_pc_caps = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIGetPostCompositionCaps");
    KmtFn check_mpo1 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICheckMultiPlaneOverlaySupport");
    KmtFn check_mpo2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICheckMultiPlaneOverlaySupport2");
    KmtFn check_mpo3 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICheckMultiPlaneOverlaySupport3");
    KmtFn query_remote_vidpn =
        (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName");

    CHECK(enum2 && close_adapter && create_device && destroy_device);
    CHECK(check_power && get_mpo_caps && get_pc_caps && check_mpo1 && check_mpo2 && check_mpo3 && query_remote_vidpn);

    SetLastError(0x7474);

    // Null pointer rejection across all 7 exports.
    CHECK(check_power(NULL) == INVALID_PARAM);
    CHECK(get_mpo_caps(NULL) == INVALID_PARAM);
    CHECK(get_pc_caps(NULL) == INVALID_PARAM);
    CHECK(check_mpo1(NULL) == INVALID_PARAM);
    CHECK(check_mpo2(NULL) == INVALID_PARAM);
    CHECK(check_mpo3(NULL) == INVALID_PARAM);
    CHECK(query_remote_vidpn(NULL) == INVALID_PARAM);

    // QueryRemoteVidPnSourceFromGdiDisplayName negative & positive unaligned checks.
    BYTE rv_raw[sizeof(QueryRemoteVidPnDesc) + 2];
    memset(rv_raw, 0x5c, sizeof(rv_raw));
    QueryRemoteVidPnDesc rv;
    memset(&rv, 0, sizeof(rv));
    for (int i = 0; i < 32; i++) {
        rv.DeviceName[i] = L'X'; // unterminated
    }
    rv.VidPnSourceId = 0x11223344;
    memcpy(rv_raw + 1, &rv, sizeof(rv));
    CHECK(query_remote_vidpn(rv_raw + 1) == INVALID_PARAM);
    memcpy(&rv, rv_raw + 1, sizeof(rv));
    CHECK(rv.VidPnSourceId == 0x11223344);

    memset(&rv, 0, sizeof(rv));
    rv.VidPnSourceId = 0x11223344;
    memcpy(rv_raw + 1, &rv, sizeof(rv));
    CHECK(query_remote_vidpn(rv_raw + 1) == INVALID_PARAM);

    wcscpy(rv.DeviceName, L"\\\\.\\DISPLAY999");
    memcpy(rv_raw + 1, &rv, sizeof(rv));
    CHECK(query_remote_vidpn(rv_raw + 1) == INVALID_PARAM);
    memcpy(&rv, rv_raw + 1, sizeof(rv));
    CHECK(rv.VidPnSourceId == 0x11223344);
    CHECK(rv_raw[0] == 0x5c && rv_raw[sizeof(rv_raw) - 1] == 0x5c);

    // Enumerate the guest adapter.
    AdapterInfo info = {0};
    EnumAdapters2Desc enum_desc = {1, &info};
    LONG enum_st = enum2(&enum_desc);
    CHECK(enum_st == 0);

    if (enum_desc.count > 0 && info.handle != 0) {
        UINT h_adapter = info.handle;
        UINT sources = info.sources;

        // 1. CheckMonitorPowerState (unaligned).
        BYTE pwr_raw[sizeof(CheckMonitorPowerStateDesc) + 2];
        memset(pwr_raw, 0xa1, sizeof(pwr_raw));
        CheckMonitorPowerStateDesc pwr = {0xdeadbeefu, 0};
        memcpy(pwr_raw + 1, &pwr, sizeof(pwr));
        CHECK(check_power(pwr_raw + 1) == INVALID_PARAM);

        pwr.hAdapter = h_adapter;
        pwr.VidPnSourceId = sources;
        memcpy(pwr_raw + 1, &pwr, sizeof(pwr));
        CHECK(check_power(pwr_raw + 1) == INVALID_SOURCE);

        if (sources > 0) {
            pwr.VidPnSourceId = 0;
            memcpy(pwr_raw + 1, &pwr, sizeof(pwr));
            LONG pwr_st = check_power(pwr_raw + 1);
            CHECK(pwr_st == 0 || pwr_st == DEVICE_POWERED_OFF);

            // QueryRemoteVidPnSourceFromGdiDisplayName positive case-insensitive check.
            memset(&rv, 0, sizeof(rv));
            wcscpy(rv.DeviceName, L"\\\\.\\display1");
            rv.VidPnSourceId = 0xffffffffu;
            memcpy(rv_raw + 1, &rv, sizeof(rv));
            CHECK(query_remote_vidpn(rv_raw + 1) == 0);
            memcpy(&rv, rv_raw + 1, sizeof(rv));
            CHECK(rv.VidPnSourceId == 0);
            CHECK(rv_raw[0] == 0x5c && rv_raw[sizeof(rv_raw) - 1] == 0x5c);
        }
        CHECK(pwr_raw[0] == 0xa1 && pwr_raw[sizeof(pwr_raw) - 1] == 0xa1);

        // 2. GetMultiPlaneOverlayCaps (unaligned).
        BYTE caps_raw[sizeof(GetMpoCapsDesc) + 2];
        memset(caps_raw, 0x3d, sizeof(caps_raw));
        GetMpoCapsDesc caps;
        memset(&caps, 0x3d, sizeof(caps));
        caps.hAdapter = 0xdeadbeefu;
        caps.VidPnSourceId = 0;
        memcpy(caps_raw + 1, &caps, sizeof(caps));
        CHECK(get_mpo_caps(caps_raw + 1) == INVALID_PARAM);
        memcpy(&caps, caps_raw + 1, sizeof(caps));
        CHECK(caps.MaxPlanes == 0x3d3d3d3du);

        caps.hAdapter = h_adapter;
        caps.VidPnSourceId = sources;
        memcpy(caps_raw + 1, &caps, sizeof(caps));
        CHECK(get_mpo_caps(caps_raw + 1) == INVALID_SOURCE);

        if (sources > 0) {
            caps.VidPnSourceId = 0;
            memcpy(caps_raw + 1, &caps, sizeof(caps));
            CHECK(get_mpo_caps(caps_raw + 1) == 0);
            memcpy(&caps, caps_raw + 1, sizeof(caps));
            CHECK(caps.MaxPlanes == 1 && caps.MaxRGBPlanes == 1 && caps.MaxYUVPlanes == 0);
            CHECK(caps.OverlayCaps == 0);
            CHECK(caps.MaxStretchFactor == 1.0f && caps.MaxShrinkFactor == 1.0f);
        }
        CHECK(caps_raw[0] == 0x3d && caps_raw[sizeof(caps_raw) - 1] == 0x3d);

        // 3. GetPostCompositionCaps (unaligned).
        BYTE pc_raw[sizeof(GetPostCompCapsDesc) + 2];
        memset(pc_raw, 0x4e, sizeof(pc_raw));
        GetPostCompCapsDesc pc;
        memset(&pc, 0x4e, sizeof(pc));
        pc.hAdapter = h_adapter;
        pc.VidPnSourceId = sources;
        memcpy(pc_raw + 1, &pc, sizeof(pc));
        CHECK(get_pc_caps(pc_raw + 1) == INVALID_SOURCE);

        if (sources > 0) {
            pc.VidPnSourceId = 0;
            memcpy(pc_raw + 1, &pc, sizeof(pc));
            CHECK(get_pc_caps(pc_raw + 1) == 0);
            memcpy(&pc, pc_raw + 1, sizeof(pc));
            CHECK(pc.MaxStretchFactor == 1.0f && pc.MaxShrinkFactor == 1.0f);
        }
        CHECK(pc_raw[0] == 0x4e && pc_raw[sizeof(pc_raw) - 1] == 0x4e);

        // 4. CheckMultiPlaneOverlaySupport / 2 / 3.
        if (sources > 0) {
            CreateDeviceDesc dev = {0};
            dev.adapter = h_adapter;
            CHECK(create_device(&dev) == 0 && dev.device != 0);

            RECT dirty = {0, 0, 128, 128};

            // v1 (unaligned descriptor and plane).
            BYTE p1_raw[sizeof(MpoPlane1) + 2];
            memset(p1_raw, 0, sizeof(p1_raw));
            MpoPlane1 p1;
            memset(&p1, 0, sizeof(p1));
            p1.VidPnSourceId = 0;
            p1.PlaneAttributes.DirtyRectCount = 1;
            p1.PlaneAttributes.pDirtyRects = &dirty;
            memcpy(p1_raw + 1, &p1, sizeof(p1));

            BYTE c1_raw[sizeof(CheckMpoSupport1Desc) + 2];
            memset(c1_raw, 0x2a, sizeof(c1_raw));
            CheckMpoSupport1Desc c1 = {dev.device, 0, (MpoPlane1 *)(void *)(p1_raw + 1), TRUE, 9};
            memcpy(c1_raw + 1, &c1, sizeof(c1));
            CHECK(check_mpo1(c1_raw + 1) == INVALID_PARAM);
            memcpy(&c1, c1_raw + 1, sizeof(c1));
            CHECK(c1.Supported == TRUE && c1.ReturnInfo == 9);

            c1.PlaneCount = 1;
            memcpy(c1_raw + 1, &c1, sizeof(c1));
            CHECK(check_mpo1(c1_raw + 1) == 0);
            memcpy(&c1, c1_raw + 1, sizeof(c1));
            CHECK(c1.Supported == FALSE && c1.ReturnInfo == 0);
            CHECK(c1_raw[0] == 0x2a && c1_raw[sizeof(c1_raw) - 1] == 0x2a);

            // v2 (unaligned descriptor and plane).
            BYTE p2_raw[sizeof(MpoPlane2) + 2];
            memset(p2_raw, 0, sizeof(p2_raw));
            MpoPlane2 p2;
            memset(&p2, 0, sizeof(p2));
            p2.VidPnSourceId = sources;
            p2.PlaneAttributes.DirtyRectCount = 1;
            p2.PlaneAttributes.pDirtyRects = &dirty;
            memcpy(p2_raw + 1, &p2, sizeof(p2));

            BYTE c2_raw[sizeof(CheckMpoSupport2Desc) + 2];
            memset(c2_raw, 0x2b, sizeof(c2_raw));
            CheckMpoSupport2Desc c2 = {h_adapter, dev.device, 1, (MpoPlane2 *)(void *)(p2_raw + 1), TRUE, 7};
            memcpy(c2_raw + 1, &c2, sizeof(c2));
            CHECK(check_mpo2(c2_raw + 1) == INVALID_SOURCE);

            p2.VidPnSourceId = 0;
            memcpy(p2_raw + 1, &p2, sizeof(p2));
            CHECK(check_mpo2(c2_raw + 1) == 0);
            memcpy(&c2, c2_raw + 1, sizeof(c2));
            CHECK(c2.Supported == FALSE && c2.ReturnInfo == 0);
            CHECK(c2_raw[0] == 0x2b && c2_raw[sizeof(c2_raw) - 1] == 0x2b);

            // v3 (unaligned descriptor, pointer arrays, and post-composition entry).
            MpoAttrs3 a3;
            memset(&a3, 0, sizeof(a3));
            a3.DirtyRectCount = 1;
            a3.pDirtyRects = &dirty;
            MpoPlane3 p3;
            memset(&p3, 0, sizeof(p3));
            p3.VidPnSourceId = 0;
            p3.pPlaneAttributes = &a3;
            MpoPlane3 *p3_ptrs[1] = {&p3};

            PostCompWithSource pc3;
            memset(&pc3, 0, sizeof(pc3));
            pc3.VidPnSourceId = 0;
            pc3.Flags = 0x4; // reserved bit
            PostCompWithSource *pc3_ptrs[1] = {&pc3};

            BYTE c3_raw[sizeof(CheckMpoSupport3Desc) + 2];
            memset(c3_raw, 0x2c, sizeof(c3_raw));
            CheckMpoSupport3Desc c3 = {h_adapter, dev.device, 1, p3_ptrs, 1, pc3_ptrs, TRUE, 5};
            memcpy(c3_raw + 1, &c3, sizeof(c3));
            CHECK(check_mpo3(c3_raw + 1) == INVALID_PARAM);
            memcpy(&c3, c3_raw + 1, sizeof(c3));
            CHECK(c3.Supported == TRUE && c3.ReturnInfo == 5);

            pc3.Flags = 0x3; // VerticalFlip | HorizontalFlip
            CHECK(check_mpo3(c3_raw + 1) == 0);
            memcpy(&c3, c3_raw + 1, sizeof(c3));
            CHECK(c3.Supported == FALSE && c3.ReturnInfo == 0);
            CHECK(c3_raw[0] == 0x2c && c3_raw[sizeof(c3_raw) - 1] == 0x2c);

            CHECK(destroy_device(&dev.device) == 0);
            CHECK(check_mpo1(c1_raw + 1) == INVALID_PARAM);
            CHECK(check_mpo2(c2_raw + 1) == INVALID_PARAM);
            CHECK(check_mpo3(c3_raw + 1) == INVALID_PARAM);
        }

        CHECK(close_adapter(&h_adapter) == 0);
        pwr.hAdapter = h_adapter;
        pwr.VidPnSourceId = 0;
        memcpy(pwr_raw + 1, &pwr, sizeof(pwr));
        CHECK(check_power(pwr_raw + 1) == INVALID_PARAM);
    }

    CHECK(GetLastError() == 0x7474);
    puts("PASS zero_kmtpresent");
    return 0;
}
