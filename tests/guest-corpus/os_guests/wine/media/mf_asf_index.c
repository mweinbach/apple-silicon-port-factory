// IMFASFIndexer through the exported Win64 interfaces, including loaded-index
// seeks and fragmented source-reader payloads. Only HGLOBAL buffers are used.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mferror.h>
#include <mfreadwrite.h>
#include <wmcontainer.h>
#define BIND(m, n)                                       \
    __typeof__(&n) p##n = (void *)GetProcAddress(m, #n); \
    CHECK(p##n)
#define OK(call) CHECK((call) == S_OK)
_Static_assert(sizeof(ASF_INDEX_DESCRIPTOR) == 92, "descriptor");
_Static_assert(offsetof(ASF_INDEX_DESCRIPTOR, dwInterval) == 88, "interval");
static const GUID data_object = {0x75b22636, 0x668e, 0x11cf, {0xa6, 0xd9, 0, 0xaa, 0, 0x62, 0xce, 0x6c}};
static const GUID index_object = {0xd6e229d3, 0x35da, 0x11d1, {0x90, 0x34, 0, 0xa0, 0xc9, 3, 0x49, 0xbe}};
static BYTE pcm[4000], packets[4 * 3200];

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll"), plat = LoadLibraryW(L"mfplat.dll");
    HMODULE rw = LoadLibraryW(L"mfreadwrite.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && plat && rw && ole);
    BIND(mf, MFCreateASFContentInfo);
    BIND(mf, MFCreateASFProfile);
    BIND(mf, MFCreateASFMultiplexer);
    BIND(mf, MFCreateASFIndexer);
    BIND(mf, MFCreateASFIndexerByteStream);
    BIND(plat, MFStartup);
    BIND(plat, MFShutdown);
    BIND(plat, MFCreateMediaType);
    BIND(plat, MFInitMediaTypeFromWaveFormatEx);
    BIND(plat, MFCreateSample);
    BIND(plat, MFCreateMemoryBuffer);
    BIND(ole, CreateStreamOnHGlobal);
    BIND(rw, MFCreateSourceReaderFromByteStream);
    HRESULT(WINAPI * wrap)(IStream *, IMFByteStream **) =
        (void *)GetProcAddress(plat, "MFCreateMFByteStreamOnStream");
    CHECK(wrap);
    OK(pMFStartup(MF_VERSION, MFSTARTUP_LITE));

    IMFASFContentInfo *info = NULL;
    IMFASFProfile *profile = NULL;
    IMFMediaType *mt = NULL;
    IMFASFStreamConfig *configuration = NULL;
    IMFASFMultiplexer *mux = NULL;
    IMFASFIndexer *writer = NULL, *reader = NULL;
    OK(pMFCreateASFContentInfo(&info));
    OK(pMFCreateASFProfile(&profile));
    OK(pMFCreateMediaType(&mt));
    WAVEFORMATEX wave = {1, 1, 8000, 16000, 2, 16, 0};
    OK(pMFInitMediaTypeFromWaveFormatEx(mt, &wave, sizeof wave));
    OK(IMFASFProfile_CreateStream(profile, mt, &configuration));
    OK(IMFASFStreamConfig_SetStreamNumber(configuration, 1));
    OK(IMFASFProfile_SetStream(profile, configuration));
    OK(IMFASFContentInfo_SetProfile(info, profile));
    DWORD initial_header = 0;
    OK(IMFASFContentInfo_GenerateHeader(info, NULL, &initial_header));
    IMFASFStreamConfig_Release(configuration);
    IMFMediaType_Release(mt);
    IMFASFProfile_Release(profile);
    OK(pMFCreateASFMultiplexer(&mux));
    OK(IMFASFMultiplexer_Initialize(mux, info));
    OK(pMFCreateASFIndexer(&writer));
    OK(IMFASFIndexer_SetFlags(writer, MFASF_INDEXER_WRITE_NEW_INDEX));
    OK(IMFASFIndexer_Initialize(writer, info));
    QWORD total = 123;
    CHECK(IMFASFIndexer_GetIndexWriteSpace(writer, &total) == MF_E_INDEX_NOT_COMMITTED && total == 123);

    ASF_INDEX_IDENTIFIER key = {.wStreamNumber = 1};
    BYTE raw[94];
    memset(raw, 0xee, sizeof raw);
    DWORD length = 91;
    BOOL indexed = FALSE;
    CHECK(IMFASFIndexer_GetIndexStatus(writer, &key, &indexed, raw + 1, &length) == MF_E_BUFFERTOOSMALL);
    CHECK(indexed && length == 92 && raw[1] == 0xee);
    OK(IMFASFIndexer_GetIndexStatus(writer, &key, &indexed, raw + 1, &length));
    ASF_INDEX_DESCRIPTOR desc;
    memcpy(&desc, raw + 1, sizeof desc);
    CHECK(raw[0] == 0xee && raw[93] == 0xee && desc.dwInterval == 1000 && desc.cPerEntryBytes == 4);

    IMFMediaBuffer *buffer = NULL;
    IMFSample *sample = NULL;
    BYTE *data = NULL;
    for (size_t j = 0; j < sizeof pcm; j++)
        pcm[j] = (BYTE)(11 + 13 * j);
    OK(pMFCreateMemoryBuffer(sizeof pcm, &buffer));
    OK(IMFMediaBuffer_Lock(buffer, &data, NULL, NULL));
    memcpy(data, pcm, sizeof pcm);
    OK(IMFMediaBuffer_Unlock(buffer));
    OK(IMFMediaBuffer_SetCurrentLength(buffer, sizeof pcm));
    OK(pMFCreateSample(&sample));
    OK(IMFSample_AddBuffer(sample, buffer));
    IMFMediaBuffer_Release(buffer);
    OK(IMFSample_SetSampleDuration(sample, 2500000));
    DWORD written = 0;
    for (int i = 0; i != 2; i++) {
        OK(IMFSample_SetSampleTime(sample, i * 10000000LL));
        OK(IMFASFMultiplexer_ProcessSample(mux, 1, sample, 0));
        DWORD status = 0;
        do {
            IMFSample *packet = NULL;
            OK(IMFASFMultiplexer_GetNextPacket(mux, &status, &packet));
            CHECK(packet);
            OK(IMFASFIndexer_GenerateIndexEntries(writer, packet));
            OK(IMFSample_ConvertToContiguousBuffer(packet, &buffer));
            OK(IMFMediaBuffer_Lock(buffer, &data, NULL, &length));
            CHECK(length == 3200 && written + length <= sizeof packets);
            memcpy(packets + written, data, length);
            written += length;
            OK(IMFMediaBuffer_Unlock(buffer));
            IMFMediaBuffer_Release(buffer);
            IMFSample_Release(packet);
        } while (status & ASF_STATUSFLAGS_INCOMPLETE);
    }
    CHECK(written == sizeof packets);
    IMFSample_Release(sample);
    OK(IMFASFMultiplexer_End(mux, info));
    IMFASFMultiplexer_Release(mux);
    OK(IMFASFIndexer_CommitIndex(writer, info));
    CHECK(IMFASFIndexer_CommitIndex(writer, info) == MF_E_INVALIDREQUEST);
    OK(IMFASFIndexer_GetIndexWriteSpace(writer, &total));
    CHECK(total == 58);

    IStream *mem = NULL;
    IMFByteStream *file = NULL, *suffix = NULL;
    OK(pCreateStreamOnHGlobal(NULL, TRUE, &mem));
    OK(wrap(mem, &file));
    IStream_Release(mem);
    DWORD header_size = 0;
    OK(IMFASFContentInfo_GenerateHeader(info, NULL, &header_size));
    CHECK(header_size > 212 && header_size < 4096 && header_size == initial_header);
    OK(pMFCreateMemoryBuffer(header_size, &buffer));
    OK(IMFASFContentInfo_GenerateHeader(info, buffer, &header_size));
    OK(IMFMediaBuffer_Lock(buffer, &data, NULL, &length));
    CHECK(length == header_size);
    OK(IMFByteStream_Write(file, data, length, &written));
    CHECK(length == written);
    BYTE prefix[50] = {0};
    QWORD span = sizeof packets + 50, count = 4;
    memcpy(prefix, &data_object, 16);
    memcpy(prefix + 16, &span, 8);
    memcpy(prefix + 24, data + 54, 16);
    memcpy(prefix + 40, &count, 8);
    prefix[48] = prefix[49] = 1;
    CHECK(!memcmp(data + header_size - sizeof prefix, prefix, sizeof prefix));
    QWORD declared = 0;
    memcpy(&declared, data + 16, 8);
    CHECK(declared + sizeof prefix == header_size);
    IMFMediaBuffer *tail = NULL;
    BYTE *rest = NULL;
    OK(pMFCreateMemoryBuffer(header_size - 30, &tail));
    OK(IMFMediaBuffer_Lock(tail, &rest, NULL, NULL));
    memcpy(rest, data + 30, header_size - 30);
    OK(IMFMediaBuffer_Unlock(tail));
    OK(IMFMediaBuffer_SetCurrentLength(tail, header_size - 30));
    OK(IMFMediaBuffer_Unlock(buffer));
    IMFASFContentInfo *parsed = NULL;
    OK(pMFCreateASFContentInfo(&parsed));
    OK(IMFMediaBuffer_SetCurrentLength(buffer, 24));
    QWORD first_byte = 0;
    OK(IMFASFContentInfo_GetHeaderSize(parsed, buffer, &first_byte));
    CHECK(first_byte == header_size);
    CHECK(IMFASFContentInfo_ParseHeader(parsed, buffer, 0) == MF_E_BUFFERTOOSMALL);
    OK(IMFMediaBuffer_SetCurrentLength(buffer, 30));
    CHECK(IMFASFContentInfo_ParseHeader(parsed, buffer, 0) == MF_S_ASF_PARSEINPROGRESS);
    CHECK(IMFMediaBuffer_Release(buffer) == 1);
    OK(IMFASFContentInfo_ParseHeader(parsed, tail, 30));
    CHECK(IMFMediaBuffer_Release(tail) == 0);
    OK(IMFByteStream_Write(file, packets, sizeof packets, &written));
    CHECK(written == sizeof packets);
    QWORD start = 0;
    OK(IMFASFIndexer_GetIndexPosition(writer, parsed, &start));
    CHECK(start == header_size + sizeof packets);
    OK(pMFCreateASFIndexerByteStream(file, start, &suffix));
    OK(pMFCreateMemoryBuffer(11, &buffer));
    BYTE index[58] = {0};
    for (QWORD off = 0; off < total;) {
        OK(IMFASFIndexer_GetCompletedIndex(writer, buffer, off));
        OK(IMFMediaBuffer_Lock(buffer, &data, NULL, &length));
        CHECK(length == ((total - off < 11) ? total - off : 11));
        memcpy(index + off, data, length);
        OK(IMFByteStream_Write(suffix, data, length, &written));
        CHECK(written == length);
        OK(IMFMediaBuffer_Unlock(buffer));
        off += length;
    }
    IMFMediaBuffer_Release(buffer);
    CHECK(!memcmp(index, &index_object, 16));
    DWORD delta;
    memcpy(&delta, index + 54, 4);
    CHECK(delta == 6400);
    IMFASFIndexer_Release(writer);

    OK(pMFCreateASFIndexer(&reader));
    OK(IMFASFIndexer_Initialize(reader, parsed));
    IMFASFContentInfo_Release(parsed);
    OK(IMFASFIndexer_SetIndexByteStreams(reader, &suffix, 1));
    QWORD current = 0;
    OK(IMFByteStream_GetCurrentPosition(suffix, &current));
    CHECK(current == 58);
    OK(IMFByteStream_GetCurrentPosition(file, &current));
    CHECK(current == start);
    PROPVARIANT value = {0};
    value.vt = VT_I8;
    value.hVal.QuadPart = 10000000;
    QWORD offset = 0;
    MFTIME approx = -1;
    DWORD payload = 123;
    OK(IMFASFIndexer_GetSeekPositionForValue(reader, &value, &key, &offset, &approx, &payload));
    CHECK(offset == 6400 && approx == 10000000 && payload == 0);
    value.vt = VT_UI4;
    CHECK(IMFASFIndexer_GetSeekPositionForValue(reader, &value, &key, &offset, &approx, &payload) ==
          E_INVALIDARG);
    CHECK(offset == 6400);
    IMFASFIndexer_Release(reader);
    IMFASFContentInfo_Release(info);
    IMFByteStream_Release(suffix);

    IMFSourceReader *source = NULL;
    OK(IMFByteStream_SetCurrentPosition(file, 0));
    OK(pMFCreateSourceReaderFromByteStream(file, NULL, &source));
    for (int i = 0; i != 2; i++) {
        DWORD flags = 0;
        LONGLONG pts = -1;
        sample = NULL;
        OK(IMFSourceReader_ReadSample(source, 0, 0, NULL, &flags, &pts, &sample));
        CHECK(sample && flags == 0 && pts == 10000000LL * i);
        OK(IMFSample_ConvertToContiguousBuffer(sample, &buffer));
        OK(IMFMediaBuffer_Lock(buffer, &data, NULL, &length));
        CHECK(length == sizeof pcm && !memcmp(data, pcm, length));
        OK(IMFMediaBuffer_Unlock(buffer));
        IMFMediaBuffer_Release(buffer);
        IMFSample_Release(sample);
    }
    IMFSourceReader_Release(source);
    IMFByteStream_Release(file);
    OK(pMFShutdown());
    puts("PASS mf_asf_index");
    return 0;
}
