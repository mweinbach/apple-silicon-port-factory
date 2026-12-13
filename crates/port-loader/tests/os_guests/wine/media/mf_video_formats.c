#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfapi.h>

typedef HRESULT(WINAPI *ToHalf)(WORD *, const float *, DWORD);
typedef HRESULT(WINAPI *FromHalf)(float *, const WORD *, DWORD);
typedef HRESULT(WINAPI *CalcBitmap)(const BITMAPINFOHEADER *, UINT32, UINT32 *, BOOL *);
typedef HRESULT(WINAPI *Validate)(GUID, UINT8 *, UINT32);
typedef HRESULT(WINAPI *FromDXVA)(MFVIDEOFORMAT *, DWORD);
typedef HRESULT(WINAPI *MakeBitmap)(const BITMAPINFOHEADER *, UINT32, DWORD, DWORD, MFVideoInterlaceMode,
                                    UINT64, DWORD, DWORD, DWORD, IMFVideoMediaType **);

int main(void) {
    HMODULE mf = LoadLibraryA("mfplat.dll");
    HMODULE evr = LoadLibraryA("evr.dll");
    CHECK(mf && evr);
    ToHalf to_half = (ToHalf)GetProcAddress(evr, "MFConvertToFP16Array");
    FromHalf from_half = (FromHalf)GetProcAddress(mf, "MFConvertFromFP16Array");
    CalcBitmap calc = (CalcBitmap)GetProcAddress(mf, "MFCalculateBitmapImageSize");
    Validate validate = (Validate)GetProcAddress(mf, "MFValidateMediaTypeSize");
    FromDXVA unpack = (FromDXVA)GetProcAddress(evr, "MFConvertColorInfoFromDXVA");
    MakeBitmap bitmap = (MakeBitmap)GetProcAddress(mf, "MFCreateVideoMediaTypeFromBitMapInfoHeaderEx");
    CHECK(to_half && from_half && calc && validate && unpack && bitmap);

    const float values[] = {1.0f, -0.0f, 65504.0f, -2.0f};
    WORD halves[4];
    float output[4];
    CHECK(to_half(halves, values, 4) == S_OK);
    CHECK(halves[0] == 0x3c00 && halves[1] == 0x8000 && halves[2] == 0x7bff && halves[3] == 0xc000);
    CHECK(from_half(output, halves, 4) == S_OK);
    CHECK(memcmp(values, output, sizeof(values)) == 0);

    MFVIDEOFORMAT fmt = {0};
    fmt.videoInfo.InterlaceMode = MFVideoInterlace_Progressive;
    CHECK(unpack(&fmt, 0x388810ff) == S_OK);
    CHECK(fmt.videoInfo.InterlaceMode == MFVideoInterlace_Progressive);
    CHECK(fmt.videoInfo.ColorPrimaries == 2 && fmt.videoInfo.TransferFunction == 7);

    GUID dv = {0x05589f84, 0xc356, 0x11ce, {0xbf, 0x01, 0, 0xaa, 0, 0x55, 0x59, 0x5a}};
    BYTE bytes[33] = {0};
    CHECK(validate(dv, bytes + 1, 32) == S_OK);
    CHECK(validate(dv, bytes + 1, 31) == (HRESULT)0xc00d36b4);

    BITMAPINFOHEADER bmi = {0};
    bmi.biSize = sizeof(bmi);
    bmi.biWidth = 17;
    bmi.biHeight = -3;
    bmi.biPlanes = 1;
    bmi.biBitCount = 24;
    UINT32 size = 0;
    BOOL known = FALSE;
    CHECK(calc(&bmi, 40, &size, &known) == S_OK);
    CHECK(size == 156 && known);
    CHECK(calc(&bmi, 39, &size, NULL) == E_INVALIDARG);

    IMFVideoMediaType *type = NULL;
    CHECK(bitmap(&bmi, 40, 4, 3, MFVideoInterlace_Progressive, 0x45, 30000, 1001, 123456, &type) == S_OK);
    CHECK(type);
    const MFVIDEOFORMAT *result = IMFVideoMediaType_GetVideoFormat(type);
    CHECK(result && result->dwSize >= sizeof(*result));
    CHECK(result->videoInfo.dwWidth == 17 && result->videoInfo.dwHeight == 3);
    CHECK(result->videoInfo.PixelAspectRatio.Numerator == 4);
    CHECK(result->videoInfo.PixelAspectRatio.Denominator == 3);
    CHECK(result->videoInfo.FramesPerSecond.Numerator == 30000);
    CHECK(result->videoInfo.FramesPerSecond.Denominator == 1001);
    CHECK(result->compressedInfo.AvgBitrate == 123456);
    CHECK(IMFVideoMediaType_Release(type) == 0);
    puts("PASS mf_video_formats");
    return 0;
}
