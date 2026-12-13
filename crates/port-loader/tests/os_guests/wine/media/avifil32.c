/* Self-contained Win64 VfW probe. It only uses temporary files. */
#undef _WIN32_WINNT
#include "check.h"
#include <vfw.h>
#include <stddef.h>

#define IMPORT(f)                                                  \
    __typeof__(&f) p##f = (__typeof__(&f))GetProcAddress(dll, #f); \
    CHECK(p##f)
_Static_assert(sizeof(AVISTREAMINFOW) == 204 && offsetof(AVISTREAMINFOW, szName) == 76, "stream ABI");
_Static_assert(sizeof(AVICOMPRESSOPTIONS) == 56 && offsetof(AVICOMPRESSOPTIONS, lpParms) == 40,
               "options ABI");

static PAVISTREAM source;
static int last, bad;
static BOOL CALLBACK report(int done) {
    AVISTREAMINFOW info;
    if (done < last || done > 100 || source->lpVtbl->Info(source, &info, sizeof(info)) != S_OK ||
        info.dwLength != 5)
        bad = 1;
    last = done;
    return FALSE;
}

int main(void) {
    HMODULE dll = LoadLibraryA("avifil32.dll");
    CHECK(dll);
    IMPORT(AVIFileOpenW);
    IMPORT(AVIFileWriteData);
    IMPORT(AVIFileReadData);
    IMPORT(AVIStreamWriteData);
    IMPORT(AVIStreamReadData);
    IMPORT(AVIFileEndRecord);
    IMPORT(AVIStreamBeginStreaming);
    IMPORT(AVIStreamEndStreaming);
    IMPORT(AVIBuildFilterA);
    IMPORT(CreateEditableStream);
    IMPORT(EditStreamSetNameA);
    IMPORT(EditStreamCut);
    IMPORT(EditStreamPaste);
    IMPORT(AVIMakeFileFromStreams);
    IMPORT(AVISaveA);
    IMPORT(AVISaveW);
    IMPORT(AVISaveVA);
    CHECK(GetProcAddress(dll, "AVISave"));
    CHECK(GetProcAddress(dll, "AVISaveV"));
    CHECK(GetProcAddress(dll, "EditStreamSetName"));
    __typeof__(&AVIBuildFilterA) build_alias =
        (__typeof__(&AVIBuildFilterA))GetProcAddress(dll, "AVIBuildFilter");
    CHECK(build_alias);
    const GUID *iid = (const GUID *)GetProcAddress(dll, "IID_IAVIEditStream");
    CHECK(iid && iid->Data1 == 0x20024 && iid->Data4[0] == 0xc0 && iid->Data4[7] == 0x46);
    char filter[256] = {0}, alias[256] = {0};
    CHECK(pAVIBuildFilterA(filter, sizeof(filter), FALSE) == S_OK);
    const char *patterns = filter + strlen(filter) + 1;
    CHECK(!strncmp(patterns, "*.avi", 5) && (patterns[5] == 0 || patterns[5] == ';'));
    CHECK(build_alias(alias, sizeof(alias), FALSE) == S_OK);
    CHECK(!memcmp(alias, filter, sizeof(filter)));

    WCHAR dir[MAX_PATH], in[MAX_PATH], out[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir));
    CHECK(GetTempFileNameW(dir, L"av1", 0, in));
    CHECK(GetTempFileNameW(dir, L"av2", 0, out));
    PAVIFILE file = NULL;
    CHECK(pAVIFileOpenW(&file, in, OF_CREATE | OF_WRITE, NULL) == S_OK);
    DWORD tag = mmioFOURCC('t', 'e', 's', 't');
    CHECK(pAVIFileWriteData(file, tag, "odd", 3) == S_OK);
    AVISTREAMINFOW fields = {0};
    fields.fccType = streamtypeAUDIO;
    fields.dwScale = 1;
    fields.dwRate = 8000;
    CHECK(file->lpVtbl->CreateStream(file, &source, &fields) == S_OK);
    WAVEFORMATEX fmt = {WAVE_FORMAT_PCM, 1, 8000, 8000, 1, 8, 0};
    CHECK(source->lpVtbl->SetFormat(source, 0, &fmt, sizeof(fmt)) == S_OK);
    CHECK(pAVIStreamWriteData(source, tag, "abcd", 4) == S_OK);
    LONG samples, bytes;
    CHECK(pAVIFileEndRecord(file) == S_OK);
    CHECK(source->lpVtbl->Write(source, -1, 5, "12345", 5, AVIIF_KEYFRAME, &samples, &bytes) == S_OK);
    CHECK(samples == 5 && bytes == 5);
    CHECK(pAVIFileEndRecord(file) == S_OK);
    CHECK(source->lpVtbl->Release(source) == 0);
    CHECK(file->lpVtbl->Release(file) == 0);
    CHECK(pAVIFileOpenW(&file, in, OF_READ, NULL) == S_OK);
    CHECK(file->lpVtbl->GetStream(file, &source, streamtypeAUDIO, 0) == S_OK);
    char data[8] = {0};
    bytes = sizeof(data);
    CHECK(pAVIFileReadData(file, tag, data, &bytes) == S_OK && bytes == 3 && !memcmp(data, "odd", 3));
    CHECK(pAVIStreamReadData(source, tag, data, &bytes) == S_OK && bytes == 4 && !memcmp(data, "abc", 3));
    CHECK(pAVIFileWriteData(file, tag, "x", 1) == AVIERR_READONLY);
    CHECK(file->lpVtbl->Release(file) == 0);
    CHECK(pAVIStreamBeginStreaming(source, 0, -1, 1000) == S_OK);
    CHECK(source->lpVtbl->Read(source, 1, 3, data, sizeof(data), &bytes, &samples) == S_OK);
    CHECK(bytes == 3 && samples == 3 && !memcmp(data, "234", 3));
    CHECK(pAVIStreamEndStreaming(source) == S_OK);

    PAVISTREAM editable, cut, lookup;
    CHECK(pCreateEditableStream(&editable, source) == S_OK);
    CHECK(pEditStreamSetNameA(editable, "probe") == S_OK);
    PAVIEDITSTREAM iface = NULL;
    CHECK(editable->lpVtbl->QueryInterface(editable, iid, (void **)&iface) == S_OK);
    CHECK(iface->lpVtbl->Release(iface) == 1);
    LONG pos = 1, len = 2;
    CHECK(pEditStreamCut(editable, &pos, &len, &cut) == S_OK);
    pos = 3;
    CHECK(pEditStreamPaste(editable, &pos, &len, cut, 0, -1) == S_OK && len == 2);
    CHECK(editable->lpVtbl->Read(editable, 0, 5, data, sizeof(data), &bytes, &samples) == S_OK);
    CHECK(bytes == 5 && !memcmp(data, "14523", 5));
    CHECK(pAVIMakeFileFromStreams(&file, 1, &editable) == S_OK);
    CHECK(file->lpVtbl->GetStream(file, &lookup, 0, 0) == S_OK && lookup == editable);
    CHECK(lookup->lpVtbl->Release(lookup) == 2);
    CHECK(file->lpVtbl->Release(file) == 0);

    /* Four fixed slots plus five pointer pairs. The last pair is beyond the
       twelve slots of the ARM64 adapter's direct native fallback. */
    CHECK(pAVISaveW(out, NULL, report, 5, source, NULL, source, NULL, source, NULL, source, NULL, editable,
                    NULL) == S_OK);
    CHECK(last == 100 && !bad);
    CHECK(pAVIFileOpenW(&file, out, OF_READ, NULL) == S_OK);
    CHECK(file->lpVtbl->GetStream(file, &lookup, streamtypeAUDIO, 4) == S_OK);
    CHECK(lookup->lpVtbl->Info(lookup, &fields, sizeof(fields)) == S_OK && !wcscmp(fields.szName, L"probe"));
    CHECK(lookup->lpVtbl->Read(lookup, 0, 5, data, sizeof(data), &bytes, &samples) == S_OK &&
          !memcmp(data, "14523", 5));
    CHECK(lookup->lpVtbl->Release(lookup) == 0);
    CHECK(file->lpVtbl->Release(file) == 0);
    CHECK(cut->lpVtbl->Release(cut) == 0);
    CHECK(editable->lpVtbl->Release(editable) == 0);
    CHECK(source->lpVtbl->Release(source) == 0);
    CHECK(DeleteFileW(in));
    CHECK(DeleteFileW(out));
    puts("avifil32 Win64 OK");
    puts("PASS avifil32");
    return 0;
}
