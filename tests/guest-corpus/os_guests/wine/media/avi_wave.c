/* Guest memory and temporary files only. Never opens the system clipboard. */
#undef _WIN32_WINNT
#include "check.h"
#include <vfw.h>

#define IMPORT(f)                                                  \
    __typeof__(&f) p##f = (__typeof__(&f))GetProcAddress(dll, #f); \
    CHECK(p##f)
_Static_assert(sizeof(AVISTREAMINFOW) == 204, "stream header");
_Static_assert(sizeof(BITMAPINFOHEADER) == 40, "bitmap header");

int main(void) {
    HMODULE dll = LoadLibraryA("avifil32.dll");
    CHECK(dll);
    IMPORT(AVIFileOpenW);
    IMPORT(AVIStreamFindSample);
    IMPORT(AVIStreamOpenFromFileW);
    IMPORT(AVIStreamInfoW);
    IMPORT(AVIMakeStreamFromClipboard);
    IMPORT(AVIStreamGetFrameOpen);
    IMPORT(AVIStreamGetFrame);
    IMPORT(AVIStreamGetFrameClose);
    IMPORT(AVIStreamSampleToTime);
    IMPORT(EditStreamSetInfoW);
    IMPORT(EditStreamCut);
    IMPORT(CreateEditableStream);
    IMPORT(AVISaveVW);

    WCHAR dir[MAX_PATH], file1[MAX_PATH], file2[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir));
    CHECK(GetTempFileNameW(dir, L"wav", 0, file1));
    CHECK(GetTempFileNameW(dir, L"cop", 0, file2));
    CLSID wave = {0x00020003, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    PAVIFILE file;
    CHECK(pAVIFileOpenW(&file, file1, OF_WRITE | OF_CREATE, &wave) == S_OK);
    PAVISTREAM stream, edited;
    AVISTREAMINFOW info = {0};
    info.fccType = streamtypeAUDIO;
    CHECK(file->lpVtbl->CreateStream(file, &stream, &info) == S_OK);
    PCMWAVEFORMAT pcm = {{WAVE_FORMAT_PCM, 1, 8000, 8000, 1}, 8};
    CHECK(stream->lpVtbl->SetFormat(stream, 0, &pcm, sizeof(pcm)) == S_OK);
    LONG samples = 0, bytes = 0;
    CHECK(stream->lpVtbl->Write(stream, -1, 5, "12345", 5, 0, &samples, &bytes) == S_OK);
    CHECK(samples == 5 && bytes == 5);
    DWORD marker = mmioFOURCC('m', 'a', 'r', 'k');
    CHECK(file->lpVtbl->WriteData(file, marker, "odd", 3) == S_OK);
    CHECK(stream->lpVtbl->Release(stream) == 0 && file->lpVtbl->Release(file) == 0);
    CHECK(pAVIStreamOpenFromFileW(&stream, file1, streamtypeAUDIO, 0, OF_READ, &wave) == S_OK);
    CHECK(pAVIStreamFindSample(stream, 2, FIND_OFFSET) == 46);
    CHECK(stream->lpVtbl->Info(stream, &info, sizeof(info)) == S_OK);
    CHECK(info.dwRate == 8000 && info.dwScale == 1 && info.dwSampleSize == 1 && info.dwLength == 5);
    CHECK(pCreateEditableStream(&edited, stream) == S_OK);
    LONG first = 1, count = 2;
    CHECK(pEditStreamCut(edited, &first, &count, NULL) == S_OK && count == 2);
    LPAVICOMPRESSOPTIONS options[2] = {NULL, NULL};
    CHECK(pAVISaveVW(file2, &wave, NULL, 1, &edited, options) == S_OK);
    PAVISTREAM both[2] = {edited, stream};
    CHECK(pAVISaveVW(file2, &wave, NULL, 2, both, options) == AVIERR_UNSUPPORTED);
    CHECK(edited->lpVtbl->Release(edited) == 0 && stream->lpVtbl->Release(stream) == 0);
    HANDLE h = CreateFileW(file2, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    BYTE result[64] = {0};
    DWORD got = 0;
    CHECK(ReadFile(h, result, sizeof(result), &got, NULL) && got == 60);
    CHECK(!memcmp(result, "RIFF\x34\0\0\0WAVE", 12));
    CHECK(!memcmp(result + 36,
                  "data\x03\0\0\0"
                  "145\0mark\x03\0\0\0odd\0",
                  24));
    CHECK(CloseHandle(h) && DeleteFileW(file1) && DeleteFileW(file2));

    HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 52);
    CHECK(memory);
    BYTE *packed = GlobalLock(memory);
    CHECK(packed);
    BITMAPINFOHEADER *bi = (BITMAPINFOHEADER *)packed;
    bi->biSize = sizeof(*bi);
    bi->biWidth = 3;
    bi->biHeight = -1;
    bi->biBitCount = 8;
    bi->biPlanes = 1;
    bi->biClrUsed = 2;
    packed[44] = 255;
    packed[48] = 1;
    packed[50] = 1;
    CHECK(pAVIMakeStreamFromClipboard(CF_DIB, memory, &stream) == S_OK);
    bi->biClrUsed = 257;
    CHECK(pAVIMakeStreamFromClipboard(CF_DIB, memory, &edited) == AVIERR_BADFORMAT && !edited);
    CHECK((GlobalFlags(memory) & GMEM_LOCKCOUNT) == 1);
    GlobalUnlock(memory);
    CHECK(!GlobalFree(memory));
    BYTE odd[206];
    memset(odd, 0xcc, sizeof(odd));
    CHECK(pAVIStreamInfoW(stream, (AVISTREAMINFOW *)(odd + 1), sizeof(info)) == S_OK);
    memcpy(&info, odd + 1, sizeof(info));
    CHECK(odd[0] == 0xcc && odd[205] == 0xcc);
    CHECK(info.fccType == streamtypeVIDEO && info.dwLength == 1 && info.rcFrame.bottom == 1);
    CHECK(pAVIStreamSampleToTime(stream, 1) == -1);
    info.dwScale = 1;
    info.dwRate = 25;
    CHECK(pEditStreamSetInfoW(stream, &info, sizeof(info)) == S_OK);
    CHECK(pAVIStreamSampleToTime(stream, 1) == 40);
    PGETFRAME frame = pAVIStreamGetFrameOpen(stream, NULL);
    CHECK(frame && stream->lpVtbl->Release(stream) == 1);
    BYTE *image = (BYTE *)pAVIStreamGetFrame(frame, 0);
    CHECK(image && ((BITMAPINFOHEADER *)image)->biHeight == -1);
    CHECK(image[44] == 255 && image[48] == 1 && image[49] == 0 && image[50] == 1);
    CHECK(pAVIStreamGetFrame(frame, 1) == NULL);
    CHECK(pAVIStreamGetFrameClose(frame) == S_OK);
    puts("aviwave Win64 OK");
    puts("PASS avi_wave");
    return 0;
}
