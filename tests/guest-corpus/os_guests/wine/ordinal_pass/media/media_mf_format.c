// SDK MFStandardVideoFormat and the Windows 7 EVR forward to MFPlat.
#undef _WIN32_WINNT
#include "check.h"
#include <mfobjects.h>
#include <string.h>
typedef HRESULT (WINAPI *init_video)(MFVIDEOFORMAT *, MFStandardVideoFormat);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mf = LoadLibraryW(L"mfplat.dll"), evr = LoadLibraryW(L"evr.dll");
    CHECK(mf && evr);
    init_video init = (void *)GetProcAddress(mf,"MFInitVideoFormat");
    init_video forwarded = (void *)GetProcAddress(evr,"MFInitVideoFormat");
    CHECK(init && forwarded);
    MFVIDEOFORMAT a, b;
    memset(&a, 0xca, sizeof(a));
    memcpy(&b, &a, sizeof(a));
    CHECK(FAILED(init(&a, MFStdVideoFormat_reserved)));
    CHECK(FAILED(forwarded(NULL, MFStdVideoFormat_NTSC)));
    CHECK(!memcmp(&a,&b,sizeof(a)));
    CHECK(init(&a, MFStdVideoFormat_ATSC_HD720p) == S_OK);
    CHECK(forwarded(&b, MFStdVideoFormat_ATSC_HD720p) == S_OK);
    CHECK(a.dwSize == sizeof(a) && !memcmp(&a,&b,sizeof(a)));
    CHECK(a.videoInfo.dwWidth == 1280 && a.videoInfo.dwHeight == 720);
    CHECK(a.videoInfo.InterlaceMode == MFVideoInterlace_Progressive);
    CHECK(a.videoInfo.PixelAspectRatio.Numerator == 1 && a.videoInfo.PixelAspectRatio.Denominator == 1);
    CHECK(forwarded(&b, MFStdVideoFormat_PAL) == S_OK);
    CHECK(b.videoInfo.dwWidth == 720 && b.videoInfo.dwHeight == 576);
    CHECK(b.videoInfo.FramesPerSecond.Numerator == 25 && b.videoInfo.FramesPerSecond.Denominator == 1);
    puts("PASS media_mf_format");
    return 0;
}
