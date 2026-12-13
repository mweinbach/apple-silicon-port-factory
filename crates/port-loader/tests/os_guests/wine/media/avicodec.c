/* VfW MRLE writer, decoder and OLE apartment regression. No devices or display. */
#undef _WIN32_WINNT
#include "check.h"
#include <vfw.h>

#define IMPORT(dll, f)                                             \
    __typeof__(&f) p##f = (__typeof__(&f))GetProcAddress(dll, #f); \
    CHECK(p##f)
struct indexed_format {
    BITMAPINFOHEADER header;
    RGBQUAD colors[4];
};
_Static_assert(sizeof(struct indexed_format) == 56, "bitmap ABI");

int main(void) {
    HMODULE dll = LoadLibraryA("avifil32.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(dll && ole);
    IMPORT(ole, CoInitializeEx);
    IMPORT(ole, CoUninitialize);
    IMPORT(dll, AVIFileInit);
    IMPORT(dll, AVIFileExit);
    IMPORT(dll, AVIFileOpenW);
    IMPORT(dll, AVIMakeCompressedStream);
    IMPORT(dll, AVIStreamGetFrameOpen);
    IMPORT(dll, AVIStreamGetFrame);
    IMPORT(dll, AVIStreamGetFrameClose);

    CHECK(pCoInitializeEx(NULL, COINIT_MULTITHREADED) == S_OK);
    pAVIFileInit();
    CHECK(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == RPC_E_CHANGED_MODE);
    pAVIFileExit();
    CHECK(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == RPC_E_CHANGED_MODE);
    pCoUninitialize();
    pAVIFileInit();
    pAVIFileInit();
    pAVIFileExit();
    CHECK(pCoInitializeEx(NULL, COINIT_MULTITHREADED) == RPC_E_CHANGED_MODE);

    for (WORD depth = 4; depth <= 8; depth *= 2) {
        WCHAR dir[MAX_PATH], file_name[MAX_PATH];
        CHECK(GetTempPathW(MAX_PATH, dir));
        CHECK(GetTempFileNameW(dir, L"rle", 0, file_name));
        PAVIFILE file = NULL;
        CHECK(pAVIFileOpenW(&file, file_name, OF_CREATE | OF_WRITE, NULL) == S_OK);
        AVISTREAMINFOW info = {0};
        info.fccType = streamtypeVIDEO;
        info.dwScale = 1;
        info.dwRate = 25;
        PAVISTREAM source = NULL, writer = NULL;
        CHECK(file->lpVtbl->CreateStream(file, &source, &info) == S_OK);
        AVICOMPRESSOPTIONS opts = {0};
        opts.fccType = streamtypeVIDEO;
        opts.fccHandler = mmioFOURCC('m', 'r', 'l', 'e');
        opts.dwQuality = (DWORD)-1;
        opts.dwFlags = AVICOMPRESSF_KEYFRAMES;
        opts.dwKeyFrameEvery = 1;
        BYTE unaligned[1 + sizeof(opts)];
        memcpy(unaligned + 1, &opts, sizeof(opts));
        CHECK(pAVIMakeCompressedStream(&writer, source, (AVICOMPRESSOPTIONS *)(unaligned + 1), NULL) == S_OK);
        CHECK(writer != source && source->lpVtbl->Release(source) == 1);
        CHECK(writer->lpVtbl->Info(writer, &info, sizeof(info)) == S_OK);
        CHECK(info.fccHandler == opts.fccHandler && info.dwQuality == 8500);
        struct indexed_format format = {0};
        format.header.biSize = sizeof(BITMAPINFOHEADER);
        format.header.biPlanes = 1;
        format.header.biWidth = 5;
        format.header.biHeight = 2;
        format.header.biBitCount = depth;
        format.header.biClrUsed = 4;
        for (int i = 0; i < 4; i++) {
            format.colors[i].rgbBlue = (BYTE)i;
            format.colors[i].rgbGreen = (BYTE)(i + 10);
            format.colors[i].rgbRed = (BYTE)(i + 20);
        }
        CHECK(writer->lpVtbl->SetFormat(writer, 0, &format, sizeof(format)) == S_OK);
        BYTE four[] = {1, 0x23, 0x10, 0, 0x22, 0x22, 0x20, 0};
        BYTE eight[] = {0, 1, 2, 3, 1, 0, 0, 0, 2, 2, 2, 2, 2, 0, 0, 0};
        BYTE *bits = depth == 4 ? four : eight;
        LONG length = depth == 4 ? sizeof(four) : sizeof(eight);
        LONG samples = 7, bytes = 7;
        CHECK(writer->lpVtbl->Write(writer, -1, 1, bits, length - 1, 0, &samples, &bytes) == AVIERR_BADSIZE);
        CHECK(samples == 0 && bytes == 0);
        CHECK(writer->lpVtbl->Write(writer, -1, 1, bits, length, 0, &samples, &bytes) == S_OK);
        CHECK(samples == 1 && bytes == (depth == 4 ? 12 : 14));
        format.colors[1].rgbBlue = 41;
        CHECK(writer->lpVtbl->SetFormat(writer, 1, &format, sizeof(format)) == S_OK);
        CHECK(writer->lpVtbl->Write(writer, -1, 1, bits, length, 0, &samples, &bytes) == S_OK);
        CHECK(writer->lpVtbl->Release(writer) == 0);
        CHECK(file->lpVtbl->Release(file) == 0);
        CHECK(pAVIFileOpenW(&file, file_name, OF_READ | OF_PARSE, NULL) == S_OK);
        CHECK(file->lpVtbl->GetStream(file, &source, streamtypeVIDEO, 0) == S_OK);
        CHECK(file->lpVtbl->Release(file) == 0);
        LONG size = sizeof(format);
        CHECK(source->lpVtbl->ReadFormat(source, 1, &format, &size) == S_OK && size == sizeof(format));
        CHECK(format.header.biCompression == (depth == 4 ? BI_RLE4 : BI_RLE8));
        CHECK(format.colors[1].rgbBlue == 41);
        BITMAPINFOHEADER request = {0};
        request.biSize = sizeof(request);
        request.biPlanes = 1;
        request.biHeight = -2;
        request.biBitCount = 24;
        PGETFRAME reader = pAVIStreamGetFrameOpen(source, &request);
        CHECK(reader && source->lpVtbl->Release(source) == 1);
        for (int sample = 1; sample >= 0; --sample) {
            BYTE *frame = pAVIStreamGetFrame(reader, sample);
            CHECK(frame && ((BITMAPINFOHEADER *)frame)->biSizeImage == 32);
            BYTE *pixel = frame + sizeof(BITMAPINFOHEADER);
            CHECK(pixel[0] == 2 && pixel[1] == 12 && pixel[2] == 22 && pixel[15] == 0);
            CHECK(pixel[19] == (sample ? 41 : 1) && pixel[20] == 11 && pixel[21] == 21);
        }
        CHECK(!pAVIStreamGetFrame(reader, 2));
        CHECK(pAVIStreamGetFrameClose(reader) == S_OK);
        CHECK(DeleteFileW(file_name));
    }
    pAVIFileExit();
    CHECK(pCoInitializeEx(NULL, COINIT_MULTITHREADED) == S_OK);
    pCoUninitialize();
    puts("avifil32 MRLE and apartments OK");
    puts("PASS avicodec");
    return 0;
}
