// Win64 guest exercising verified NtGdi* syscalls in win32u.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    ULONG  Pad;
    PWSTR  Buffer;
} UnicodeStr64;
_Static_assert(sizeof(UnicodeStr64) == 16, "Win64 UNICODE_STRING");
_Static_assert(offsetof(UnicodeStr64, Buffer) == 8, "Win64 UNICODE_STRING.Buffer");

typedef struct __attribute__((packed)) {
    DWORD HorizontalFrequencyInHz;
    DWORD VerticalFrequencyInHz;
    BYTE  TimingStatusByte;
} TimingReport64;
_Static_assert(sizeof(TimingReport64) == 9, "Win64 MC_TIMING_REPORT");

typedef struct {
    ULONG ulVersion;
    ULONG ulTechnology;
    ULONG ulHorzSizeM;
    ULONG ulVertSizeM;
    ULONG ulHorzSize;
    ULONG ulVertSize;
    ULONG ulHorzRes;
    ULONG ulVertRes;
    ULONG ulBitsPixel;
    ULONG ulPlanes;
    ULONG ulNumPens;
    ULONG ulNumFonts;
    ULONG ulNumColors;
    ULONG ulRasterCaps;
    ULONG ulAspectX;
    ULONG ulAspectY;
    ULONG ulAspectXY;
    ULONG ulLogPixelsX;
    ULONG ulLogPixelsY;
    ULONG ulSizePalette;
    ULONG ulColorRes;
    ULONG ulPhysicalWidth;
    ULONG ulPhysicalHeight;
    ULONG ulPhysicalOffsetX;
    ULONG ulPhysicalOffsetY;
    ULONG ulTextCaps;
    ULONG ulVRefresh;
    ULONG ulDesktopHorzRes;
    ULONG ulDesktopVertRes;
    ULONG ulBltAlignment;
    ULONG ulReserved[4];
    ULONG ulShadeBlend;
    ULONG ulColorMgmtCaps;
} DevCaps64;
_Static_assert(sizeof(DevCaps64) == 144, "Win64 DEVCAPS");
_Static_assert(offsetof(DevCaps64, ulShadeBlend) == 136, "DEVCAPS.ulShadeBlend");

typedef struct {
    ULONG  iSolidColor;
    ULONG  pad0;
    void  *pvRbrush;
    ULONG  flColorType;
    ULONG  pad1;
} BrushObj64;
_Static_assert(sizeof(BrushObj64) == 24, "Win64 BRUSHOBJ");
_Static_assert(offsetof(BrushObj64, pvRbrush) == 8, "BRUSHOBJ.pvRbrush");

typedef struct {
    ULONG  iUniq;
    ULONG  flXlate;
    USHORT iSrcType;
    USHORT iDstType;
    ULONG  cEntries;
    ULONG *pulXlate;
} XlateObj64;
_Static_assert(sizeof(XlateObj64) == 24, "Win64 XLATEOBJ");

typedef struct {
    ULONG  hg;
    ULONG  pad;
    void  *pgdf;
    LONG   x;
    LONG   y;
} GlyphPos64;
_Static_assert(sizeof(GlyphPos64) == 24, "Win64 GLYPHPOS");
_Static_assert(offsetof(GlyphPos64, pgdf) == 8, "GLYPHPOS.pgdf");

typedef struct {
    ULONG cGlyphs;
    ULONG flAccel;
    ULONG ulCharInc;
    RECT  rclBkGround;
    ULONG pad;
    void *pgp;
    PWSTR pwszOrg;
} StrObj64;
_Static_assert(sizeof(StrObj64) == 48, "Win64 STROBJ");
_Static_assert(offsetof(StrObj64, pgp) == 32, "STROBJ.pgp");

typedef struct {
    LONG x;
    LONG y;
    USHORT Red;
    USHORT Green;
    USHORT Blue;
    USHORT Alpha;
} TriVertex64;
_Static_assert(sizeof(TriVertex64) == 16, "Win64 TRIVERTEX");

typedef struct {
    LONG x;
    LONG y;
} PointFix64;
typedef struct {
    LONG iStart;
    LONG iStop;
} Run64;
typedef struct {
    PointFix64 ptfxA;
    PointFix64 ptfxB;
    LONG       lStyleState;
    ULONG      c;
    Run64      arun[1];
} ClipLine64;
_Static_assert(sizeof(ClipLine64) == 32, "Win64 CLIPLINE");

typedef struct {
    LONG x;
    LONG y;
} SizeL64;

typedef LONG (WINAPI *GetNumPhysMonFn)(const void *, DWORD *);
typedef LONG (WINAPI *GetPhysMonsFn)(const void *, DWORD, DWORD *, HANDLE *);
typedef LONG (WINAPI *GetPhysMonDescFn)(HANDLE, DWORD, WCHAR *);
typedef LONG (WINAPI *DestroyPhysMonFn)(HANDLE);
typedef LONG (WINAPI *DdcciGetCapLenFn)(HANDLE, DWORD *);
typedef LONG (WINAPI *DdcciGetCapStrFn)(HANDLE, char *, DWORD);
typedef LONG (WINAPI *DdcciGetTimingFn)(HANDLE, void *);
typedef LONG (WINAPI *DdcciGetVcpFn)(HANDLE, DWORD, DWORD *, DWORD *, DWORD *);
typedef LONG (WINAPI *DdcciSetVcpFn)(HANDLE, DWORD, DWORD);

typedef BOOL (WINAPI *InitFn)(void);
typedef BOOL (WINAPI *GetDevCapsAllFn)(HDC, void *);
typedef LONG (WINAPI *GetDevWidthFn)(HDC);
typedef BOOL (WINAPI *MonoBmpFn)(HBITMAP);
typedef BOOL (WINAPI *MirrorOrgFn)(HDC);
typedef BOOL (WINAPI *UpdateXformFn)(HDC);
typedef BOOL (WINAPI *SetSizeDevFn)(HDC, int, int);
typedef ULONG (WINAPI *EnumObjsFn)(HDC, int, ULONG, void *);
typedef HBITMAP (WINAPI *BmpAttrFn)(HBITMAP, DWORD);
typedef HBRUSH (WINAPI *BrushAttrFn)(HBRUSH, DWORD);
typedef ULONG (WINAPI *VisRgnUniqFn)(void);

typedef HANDLE (WINAPI *CreateColorXformFn)(HDC, const void *, const void *, ULONG, const void *, ULONG, const void *, ULONG);
typedef BOOL (WINAPI *DeleteColorXformFn)(HDC, HANDLE);
typedef BOOL (WINAPI *CheckBitmapBitsFn)(HDC, HANDLE, const void *, ULONG, DWORD, DWORD, DWORD, BYTE *);

typedef LONG (WINAPI *HtFormatPalFn)(void *, USHORT, USHORT, USHORT);
typedef LONG (WINAPI *HtMaskPalFn)(void *, BOOL, BYTE, USHORT, USHORT, USHORT);

typedef void *(WINAPI *AllocRbrushFn)(void *, ULONG);
typedef void *(WINAPI *GetRbrushFn)(void *);
typedef ULONG (WINAPI *GetBrushColorFn)(const void *);
typedef BOOL (WINAPI *DeleteRbrushFn)(void *, void *);
typedef ULONG (WINAPI *XlateGetPalFn)(const void *, ULONG, ULONG, ULONG *);
typedef void *(WINAPI *ComputeGlyphSetFn)(int, int, int);
typedef BOOL (WINAPI *EngGradFillFn)(void *, const void *, const void *, const void *, ULONG, const void *, ULONG, const void *, const void *, ULONG);
typedef BOOL (WINAPI *EngPlgBltFn)(void *, const void *, const void *, const void *, const void *, const void *, const void *, const void *, const void *, const void *, ULONG);
typedef void (WINAPI *PathStartClipFn)(void *, const void *, const void *, const void *);
typedef BOOL (WINAPI *PathEnumClipFn)(void *, ULONG, void *);
typedef void (WINAPI *StrStartFn)(void *);
typedef BOOL (WINAPI *StrEnumFn)(void *, ULONG *, void **);
typedef DWORD (WINAPI *StrCodePageFn)(const void *);
typedef BOOL (WINAPI *StrAdvWidthsFn)(void *, ULONG, ULONG, void *);

typedef HANDLE (WINAPI *EngCreateBmpFn)(SizeL64, LONG, ULONG, ULONG, void *);
typedef void *(WINAPI *EngLockSurfFn)(HANDLE);
typedef void (WINAPI *EngUnlockSurfFn)(void *);
typedef BOOL (WINAPI *EngDelSurfFn)(HANDLE);
typedef void *(WINAPI *EngCreateClipFn)(void);
typedef void (WINAPI *EngDelClipFn)(void *);
typedef void *(WINAPI *ClipGetPathFn)(void *);
typedef void (WINAPI *EngDelPathFn)(void *);

typedef HDC (WINAPI *CreateCompatDcFn)(HDC);
typedef BOOL (WINAPI *DeleteDcFn)(HDC);
typedef HBITMAP (WINAPI *CreateBmpFn)(int, int, UINT, UINT, const void *);
typedef HBRUSH (WINAPI *CreateSolidBrushFn)(COLORREF);
typedef HGDIOBJ (WINAPI *SelectObjFn)(HDC, HGDIOBJ);
typedef BOOL (WINAPI *DeleteObjFn)(HGDIOBJ);
typedef DWORD (WINAPI *GetObjTypeFn)(HGDIOBJ);
typedef int (WINAPI *GetDevCapsFn)(HDC, int);
typedef DWORD (WINAPI *SetLayoutFn)(HDC, DWORD);

static int (*c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile DWORD exc_code, exc_flags;
static FARPROC selected_stub;
extern int invoke_ntgdi_stub(void);
__asm__(".text\n.p2align 4\n.globl invoke_ntgdi_stub\n.seh_proc invoke_ntgdi_stub\n"
        "invoke_ntgdi_stub:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_ntgdi_stub,@except,@unwind\n.seh_endprologue\n"
        "ntgdi_stub_begin:\n callq *selected_stub(%rip)\n nop\n"
        "ntgdi_stub_end:\n xorl %eax,%eax\n jmp ntgdi_stub_ret\n"
        "ntgdi_stub_caught:\n movl $1,%eax\n"
        "ntgdi_stub_ret:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva ntgdi_stub_begin,ntgdi_stub_end\n.long 1\n.rva ntgdi_stub_caught\n"
        ".text\n.seh_endproc\n");

__attribute__((used, noinline)) int inspect_ntgdi_stub(
    EXCEPTION_RECORD *rec, void *frame, CONTEXT *ctx, DISPATCHER_CONTEXT *dc
) {
    if (!(rec->ExceptionFlags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND))) {
        exc_code = rec->ExceptionCode;
        exc_flags = rec->ExceptionFlags;
    }
    return c_handler(rec, frame, ctx, dc);
}

int main(void) {
    HMODULE nt = LoadLibraryA("win32u.dll");
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    HMODULE ntdll = GetModuleHandleA("ntdll.dll");
    CHECK(nt && gdi && ntdll);
    c_handler = (int (*)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *))(void *)
        GetProcAddress(ntdll, "__C_specific_handler");
    CHECK(c_handler);

    BIND(nt, NtGdiGetNumberOfPhysicalMonitors, GetNumPhysMonFn);
    BIND(nt, NtGdiGetPhysicalMonitors, GetPhysMonsFn);
    BIND(nt, NtGdiGetPhysicalMonitorDescription, GetPhysMonDescFn);
    BIND(nt, NtGdiDestroyPhysicalMonitor, DestroyPhysMonFn);
    BIND(nt, NtGdiDDCCIGetCapabilitiesStringLength, DdcciGetCapLenFn);
    BIND(nt, NtGdiDDCCIGetCapabilitiesString, DdcciGetCapStrFn);
    BIND(nt, NtGdiDDCCIGetTimingReport, DdcciGetTimingFn);
    BIND(nt, NtGdiDDCCIGetVCPFeature, DdcciGetVcpFn);
    BIND(nt, NtGdiDDCCISetVCPFeature, DdcciSetVcpFn);

    BIND(nt, NtGdiInit, InitFn);
    BIND(nt, NtGdiGetDeviceCapsAll, GetDevCapsAllFn);
    BIND(nt, NtGdiGetDeviceWidth, GetDevWidthFn);
    BIND(nt, NtGdiMonoBitmap, MonoBmpFn);
    BIND(nt, NtGdiMirrorWindowOrg, MirrorOrgFn);
    BIND(nt, NtGdiUpdateTransform, UpdateXformFn);
    BIND(nt, NtGdiSetSizeDevice, SetSizeDevFn);
    BIND(nt, NtGdiEnumObjects, EnumObjsFn);
    BIND(nt, NtGdiSetBitmapAttributes, BmpAttrFn);
    BIND(nt, NtGdiClearBitmapAttributes, BmpAttrFn);
    BIND(nt, NtGdiSetBrushAttributes, BrushAttrFn);
    BIND(nt, NtGdiClearBrushAttributes, BrushAttrFn);
    BIND(nt, NtGdiDdQueryVisRgnUniqueness, VisRgnUniqFn);

    BIND(nt, NtGdiCreateColorTransform, CreateColorXformFn);
    BIND(nt, NtGdiDeleteColorTransform, DeleteColorXformFn);
    BIND(nt, NtGdiCheckBitmapBits, CheckBitmapBitsFn);

    BIND(nt, NtGdiHT_Get8BPPFormatPalette, HtFormatPalFn);
    BIND(nt, NtGdiHT_Get8BPPMaskPalette, HtMaskPalFn);

    BIND(nt, NtGdiBRUSHOBJ_pvAllocRbrush, AllocRbrushFn);
    BIND(nt, NtGdiBRUSHOBJ_pvGetRbrush, GetRbrushFn);
    BIND(nt, NtGdiBRUSHOBJ_ulGetBrushColor, GetBrushColorFn);
    BIND(nt, NtGdiBRUSHOBJ_DeleteRbrush, DeleteRbrushFn);
    BIND(nt, NtGdiXLATEOBJ_cGetPalette, XlateGetPalFn);
    BIND(nt, NtGdiEngComputeGlyphSet, ComputeGlyphSetFn);
    BIND(nt, NtGdiEngGradientFill, EngGradFillFn);
    BIND(nt, NtGdiEngPlgBlt, EngPlgBltFn);
    BIND(nt, NtGdiPATHOBJ_vEnumStartClipLines, PathStartClipFn);
    BIND(nt, NtGdiPATHOBJ_bEnumClipLines, PathEnumClipFn);
    BIND(nt, NtGdiSTROBJ_vEnumStart, StrStartFn);
    BIND(nt, NtGdiSTROBJ_bEnum, StrEnumFn);
    BIND(nt, NtGdiSTROBJ_bEnumPositionsOnly, StrEnumFn);
    BIND(nt, NtGdiSTROBJ_dwGetCodePage, StrCodePageFn);
    BIND(nt, NtGdiSTROBJ_bGetAdvanceWidths, StrAdvWidthsFn);

    BIND(nt, NtGdiEngCreateBitmap, EngCreateBmpFn);
    BIND(nt, NtGdiEngLockSurface, EngLockSurfFn);
    BIND(nt, NtGdiEngUnlockSurface, EngUnlockSurfFn);
    BIND(nt, NtGdiEngDeleteSurface, EngDelSurfFn);
    BIND(nt, NtGdiEngCreateClip, EngCreateClipFn);
    BIND(nt, NtGdiEngDeleteClip, EngDelClipFn);
    BIND(nt, NtGdiCLIPOBJ_ppoGetPath, ClipGetPathFn);
    BIND(nt, NtGdiEngDeletePath, EngDelPathFn);

    BIND(gdi, CreateCompatibleDC, CreateCompatDcFn);
    BIND(gdi, DeleteDC, DeleteDcFn);
    BIND(gdi, CreateBitmap, CreateBmpFn);
    BIND(gdi, CreateSolidBrush, CreateSolidBrushFn);
    BIND(gdi, SelectObject, SelectObjFn);
    BIND(gdi, DeleteObject, DeleteObjFn);
    BIND(gdi, GetObjectType, GetObjTypeFn);
    BIND(gdi, GetDeviceCaps, GetDevCapsFn);
    BIND(gdi, SetLayout, SetLayoutFn);

    // 1. Physical monitor enumeration & DDC/CI (preserving LastError + unaligned).
    WCHAR disp_name[] = L"\\\\.\\DISPLAY1";
    UnicodeStr64 us = { (USHORT)(wcslen(disp_name) * 2), (USHORT)sizeof(disp_name), 0, disp_name };
    SetLastError(0x4321);
    unsigned char raw_cnt[8];
    memset(raw_cnt, 0xaa, sizeof(raw_cnt));
    DWORD *unaligned_cnt = (DWORD *)(raw_cnt + 1);
    CHECK(NtGdiGetNumberOfPhysicalMonitors(&us, unaligned_cnt) == 0);
    DWORD mon_cnt = 0;
    memcpy(&mon_cnt, unaligned_cnt, sizeof(mon_cnt));
    CHECK(mon_cnt == 1);
    CHECK(GetLastError() == 0x4321);

    DWORD got = 0;
    HANDLE mon = NULL;
    CHECK(NtGdiGetPhysicalMonitors(&us, 0, &got, &mon) == (LONG)0xc0000023u && got == 1);
    CHECK(NtGdiGetPhysicalMonitors(&us, 1, &got, &mon) == 0 && got == 1 && mon != NULL);
    WCHAR desc[128] = {0};
    CHECK(NtGdiGetPhysicalMonitorDescription(mon, 1, desc) == (LONG)0xc0000023u);
    CHECK(NtGdiGetPhysicalMonitorDescription(mon, 128, desc) == 0 && desc[0] != 0);

    DWORD cap_len = 0;
    CHECK(NtGdiDDCCIGetCapabilitiesStringLength(mon, &cap_len) == 0 && cap_len > 1);
    char cap_buf[512] = {0};
    CHECK(cap_len <= sizeof(cap_buf));
    CHECK(NtGdiDDCCIGetCapabilitiesString(mon, cap_buf, cap_len) == 0 && cap_buf[cap_len - 1] == 0);

    unsigned char raw_timing[16] = {0};
    CHECK(NtGdiDDCCIGetTimingReport(mon, raw_timing + 1) == 0);
    TimingReport64 tr;
    memcpy(&tr, raw_timing + 1, sizeof(tr));
    CHECK(tr.VerticalFrequencyInHz >= 30);

    DWORD vct = 0, cur = 0, vmax = 0;
    CHECK(NtGdiDDCCIGetVCPFeature(mon, 0x10, &vct, &cur, &vmax) == 0 && vmax == 100);
    CHECK(NtGdiDDCCISetVCPFeature(mon, 0x10, 64) == 0);
    CHECK(NtGdiDDCCIGetVCPFeature(mon, 0x10, NULL, &cur, NULL) == 0 && cur == 64);
    CHECK(NtGdiDestroyPhysicalMonitor(mon) == 0);
    CHECK(NtGdiGetPhysicalMonitorDescription(mon, 128, desc) == (LONG)0xc0000008u);
    CHECK(NtGdiDDCCIGetVCPFeature(mon, 0x10, NULL, &cur, NULL) == (LONG)0xc0000008u);
    CHECK(GetLastError() == 0x4321);

    // 2. DC ops, DEVCAPS, MonoBitmap, EnumObjects, stock attributes.
    CHECK(NtGdiInit());
    CHECK(NtGdiDdQueryVisRgnUniqueness() >= 1);
    HDC dc = CreateCompatibleDC(NULL);
    CHECK(dc);
    unsigned char caps_raw[sizeof(DevCaps64) + 4];
    memset(caps_raw, 0x55, sizeof(caps_raw));
    CHECK(!NtGdiGetDeviceCapsAll(NULL, caps_raw + 1));
    CHECK(NtGdiGetDeviceCapsAll(dc, caps_raw + 1));
    DevCaps64 caps;
    memcpy(&caps, caps_raw + 1, sizeof(caps));
    CHECK(caps.ulVersion == (ULONG)GetDeviceCaps(dc, 0));
    CHECK(caps.ulHorzRes == (ULONG)GetDeviceCaps(dc, 8));
    CHECK(caps.ulBitsPixel == (ULONG)GetDeviceCaps(dc, 12));
    CHECK(caps_raw[0] == 0x55 && caps_raw[1 + sizeof(DevCaps64)] == 0x55);

    HBITMAP mono = CreateBitmap(10, 4, 1, 1, NULL);
    HBITMAP color = CreateBitmap(24, 6, 1, 32, NULL);
    CHECK(mono && color);
    CHECK(NtGdiMonoBitmap(mono) == TRUE);
    CHECK(NtGdiMonoBitmap(color) == FALSE);
    HGDIOBJ old = SelectObject(dc, color);
    CHECK(NtGdiGetDeviceWidth(dc) == 24);
    CHECK(SetLayout(dc, 1) == 0);
    CHECK(NtGdiMirrorWindowOrg(dc));
    CHECK(SetLayout(dc, 0) == 1);
    CHECK(NtGdiUpdateTransform(dc));
    CHECK(!NtGdiSetSizeDevice(dc, 0, 100));
    CHECK(NtGdiSetSizeDevice(dc, 300, 200));

    CHECK(NtGdiEnumObjects(dc, 1, 0, NULL) == 16);
    CHECK(NtGdiEnumObjects(dc, 2, 0, NULL) == 22);
    unsigned char pen_raw[16 * 16 + 2];
    CHECK(NtGdiEnumObjects(dc, 1, 16 * 16, pen_raw + 1) == 16);

    SelectObject(dc, old);
    CHECK(NtGdiSetBitmapAttributes(mono, 1) == mono);
    CHECK(DeleteObject(mono));
    CHECK(GetObjectType(mono) == 7);
    CHECK(NtGdiClearBitmapAttributes(mono, 1) == mono);
    CHECK(DeleteObject(mono) && GetObjectType(mono) == 0);

    HBRUSH br = CreateSolidBrush(0x00112233);
    CHECK(NtGdiSetBrushAttributes(br, 1) == br);
    CHECK(DeleteObject(br) && GetObjectType(br) == 2);
    CHECK(NtGdiClearBrushAttributes(br, 1) == br);
    CHECK(DeleteObject(br) && GetObjectType(br) == 0);

    // 3. ICM color transform and CheckBitmapBits.
    unsigned char lcs[588] = {0};
    DWORD sig = 0x50534f43u, ver = 0x400u, sz = 588u, cst = 0x73524742u;
    memcpy(lcs + 0, &sig, 4);
    memcpy(lcs + 4, &ver, 4);
    memcpy(lcs + 8, &sz, 4);
    memcpy(lcs + 12, &cst, 4);
    HANDLE xform = NtGdiCreateColorTransform(dc, lcs, NULL, 0, NULL, 0, NULL, 0);
    CHECK(xform);
    BYTE rgb[8] = {255, 0, 0, 0, 255, 0, 0, 0};
    BYTE res_buf[4] = {0xaa, 0xaa, 0xaa, 0xaa};
    CHECK(NtGdiCheckBitmapBits(dc, xform, rgb, 0x0002, 2, 1, 0, res_buf + 1));
    CHECK(res_buf[0] == 0xaa && res_buf[1] == 0 && res_buf[2] == 0 && res_buf[3] == 0xaa);
    CHECK(NtGdiDeleteColorTransform(dc, xform));
    CHECK(!NtGdiDeleteColorTransform(dc, xform));

    // 4. Halftone palettes.
    CHECK(NtGdiHT_Get8BPPFormatPalette(NULL, 10000, 10000, 10000) == 256);
    BYTE pal_raw[256 * 4 + 2];
    CHECK(NtGdiHT_Get8BPPFormatPalette(pal_raw + 1, 20000, 20000, 20000) == 256);
    CHECK(pal_raw[1] == 0 && pal_raw[1 + 255 * 4] == 255);
    CHECK(NtGdiHT_Get8BPPMaskPalette(NULL, TRUE, 0x92, 10000, 10000, 10000) == 32);
    CHECK(NtGdiHT_Get8BPPMaskPalette(NULL, TRUE, 0x20, 10000, 10000, 10000) == 0);

    // 5. DDI: BRUSHOBJ, XLATEOBJ, EngComputeGlyphSet, EngGradientFill, EngPlgBlt, PATHOBJ, STROBJ.
    BrushObj64 bo = { 0x00123456u, 0, NULL, 0, 0 };
    CHECK(NtGdiBRUSHOBJ_ulGetBrushColor(&bo) == 0x00123456u);
    void *rb = NtGdiBRUSHOBJ_pvAllocRbrush(&bo, 32);
    CHECK(rb && NtGdiBRUSHOBJ_pvGetRbrush(&bo) == rb);
    CHECK(NtGdiBRUSHOBJ_DeleteRbrush(&bo, NULL) && NtGdiBRUSHOBJ_pvGetRbrush(&bo) == NULL);

    ULONG xpal[2] = { 0x112233u, 0x445566u };
    XlateObj64 xlo = { 1, 2, 1, 4, 2, xpal };
    ULONG xout[3] = {0};
    CHECK(NtGdiXLATEOBJ_cGetPalette(&xlo, 1, 2, xout) == 2 && xout[1] == 0x445566u);
    CHECK(NtGdiXLATEOBJ_cGetPalette(&xlo, 5, 3, xout) == 3 && xout[0] == 0x000000ffu);

    BYTE *gs = (BYTE *)NtGdiEngComputeGlyphSet(1252, 'A', 4);
    CHECK(gs);
    ULONG gs_cnt = 0;
    memcpy(&gs_cnt, gs + 8, 4);
    CHECK(gs_cnt == 4);
    CHECK((BYTE *)NtGdiEngComputeGlyphSet(1252, 'A', 4) == gs);
    for (int first = 32; first < 96; ++first) {
        for (int cnt = 1; cnt <= 18; ++cnt) {
            BYTE *p = (BYTE *)NtGdiEngComputeGlyphSet(1252, first, cnt);
            CHECK(p != NULL);
            ULONG c = 0;
            memcpy(&c, p + 8, 4);
            CHECK(c == (ULONG)cnt);
        }
    }

    ULONG dst_px[16] = {0};
    SizeL64 sz4 = {4, 4};
    HANDLE h_dst = NtGdiEngCreateBitmap(sz4, 16, 6, 1, dst_px);
    void *p_dst = NtGdiEngLockSurface(h_dst);
    CHECK(p_dst);
    TriVertex64 tv[2] = { {0, 0, 0, 0, 0, 0}, {4, 4, 0xff00, 0, 0, 0} };
    ULONG rmesh[2] = {0, 1};
    RECT ext = {0, 0, 4, 4};
    CHECK(NtGdiEngGradientFill(p_dst, NULL, NULL, tv, 2, rmesh, 1, &ext, NULL, 0));
    CHECK(dst_px[0] == 0 && dst_px[3] > dst_px[1]);

    ULONG src_px[4] = { 0x00112233u, 0x00445566u, 0x00778899u, 0x00aabbccu };
    SizeL64 sz2 = {2, 2};
    HANDLE h_src = NtGdiEngCreateBitmap(sz2, 8, 6, 1, src_px);
    void *p_src = NtGdiEngLockSurface(h_src);
    CHECK(p_src);
    PointFix64 plg[3] = { {0, 0}, {64, 0}, {0, 64} };
    RECT srect = {0, 0, 2, 2};
    CHECK(NtGdiEngPlgBlt(p_dst, p_src, NULL, NULL, NULL, NULL, NULL, plg, &srect, NULL, 3));
    CHECK(dst_px[0] == 0x00112233u && dst_px[15] == 0x00aabbccu);

    BYTE *clip = (BYTE *)NtGdiEngCreateClip();
    CHECK(clip);
    RECT cb = {1, 1, 3, 3};
    memcpy(clip + 4, &cb, 16);
    clip[20] = 1; // DC_RECT
    void *path = NtGdiCLIPOBJ_ppoGetPath(clip);
    CHECK(path);
    NtGdiPATHOBJ_vEnumStartClipLines(path, clip, p_dst, NULL);
    ClipLine64 cl;
    int cl_count = 0;
    for (;;) {
        BOOL more = NtGdiPATHOBJ_bEnumClipLines(path, sizeof(cl), &cl);
        if (cl.c > 0) cl_count++;
        if (!more) break;
    }
    CHECK(cl_count == 4);
    CHECK(NtGdiPATHOBJ_bEnumClipLines(path, sizeof(cl), &cl) == FALSE && cl.c == 0);
    NtGdiEngDeletePath(path);
    NtGdiEngDeleteClip(clip);

    NtGdiEngUnlockSurface(p_src);
    NtGdiEngDeleteSurface(h_src);
    NtGdiEngUnlockSurface(p_dst);
    NtGdiEngDeleteSurface(h_dst);

    WCHAR str_txt[3] = { 'A', 'B', 'C' };
    StrObj64 st = { 3, 0, 10, {0, 0, 30, 12}, 0, NULL, str_txt };
    CHECK(NtGdiSTROBJ_dwGetCodePage(&st) != 0);
    NtGdiSTROBJ_vEnumStart(&st);
    ULONG n_g = 99;
    void *gp = NULL;
    // STROBJ_bEnum must fail with DDI_ERROR when pgp is NULL (cannot fabricate GLYPHDEF*).
    CHECK(NtGdiSTROBJ_bEnum(&st, &n_g, &gp) == -1);

    // STROBJ_bEnumPositionsOnly synthesizes positions into pointer-stable buffers.
    NtGdiSTROBJ_vEnumStart(&st);
    CHECK(NtGdiSTROBJ_bEnumPositionsOnly(&st, &n_g, &gp) == FALSE && n_g == 3 && gp != NULL);
    GlyphPos64 first_gp;
    memcpy(&first_gp, gp, sizeof(first_gp));
    CHECK(first_gp.hg == 'A' && first_gp.pgdf == NULL && first_gp.x == 0);
    void *gp_first = gp;

    WCHAR str_txt2[3] = { 'X', 'Y', 'Z' };
    st.pwszOrg = str_txt2;
    NtGdiSTROBJ_vEnumStart(&st);
    CHECK(NtGdiSTROBJ_bEnumPositionsOnly(&st, &n_g, &gp) == FALSE && n_g == 3 && gp != NULL && gp != gp_first);
    GlyphPos64 prev_gp, next_gp;
    memcpy(&prev_gp, gp_first, sizeof(prev_gp));
    memcpy(&next_gp, gp, sizeof(next_gp));
    CHECK(prev_gp.hg == 'A' && next_gp.hg == 'X');

    // STROBJ_bEnum rejects NULL pgdf entries and succeeds when caller supplies valid pgdf.
    BYTE dummy_gdf[16] = {0};
    GlyphPos64 gpos[3] = {
        { 'A', 0, dummy_gdf, 0, 0 },
        { 'B', 0, NULL, 10, 0 },
        { 'C', 0, dummy_gdf, 20, 0 },
    };
    st.pgp = gpos;
    NtGdiSTROBJ_vEnumStart(&st);
    CHECK(NtGdiSTROBJ_bEnum(&st, &n_g, &gp) == -1);
    gpos[1].pgdf = dummy_gdf;
    NtGdiSTROBJ_vEnumStart(&st);
    CHECK(NtGdiSTROBJ_bEnum(&st, &n_g, &gp) == FALSE && n_g == 3 && gp == gpos);
    CHECK(NtGdiSTROBJ_bEnum(&st, &n_g, &gp) == FALSE && n_g == 0 && gp == NULL);

    long long adv[6] = {0};
    CHECK(NtGdiSTROBJ_bGetAdvanceWidths(&st, 0, 3, adv) && adv[0] == (10LL << 28));

    CHECK(DeleteObject(color) && DeleteDC(dc));

    // 6. Confirm blocked & withheld syscalls still raise original noncontinuable Wine stub exception.
    selected_stub = GetProcAddress(nt, "NtGdiCreateOPMProtectedOutput");
    CHECK(selected_stub && invoke_ntgdi_stub() == 1);
    CHECK(exc_code == 0x80000100u && (exc_flags & EXCEPTION_NONCONTINUABLE));
    exc_code = 0; exc_flags = 0;
    selected_stub = GetProcAddress(nt, "NtGdiDDCCISaveCurrentSettings");
    CHECK(selected_stub && invoke_ntgdi_stub() == 1);
    CHECK(exc_code == 0x80000100u && (exc_flags & EXCEPTION_NONCONTINUABLE));

    puts("PASS ntgdi");
    return 0;
}
