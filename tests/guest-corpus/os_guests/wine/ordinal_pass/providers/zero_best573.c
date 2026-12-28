// Verified Win64 dynamic guest test for tdh.dll!TdhpGetBestTraceEventInfoWBEM:
//   LONG WINAPI TdhpGetBestTraceEventInfoWBEM(
//       const void *mof, UCHAR opcode, UCHAR version)
//
// Retail AMD64 tdh.dll reference:
//   - 10.0.18362.329 RVA 0x8230 / 10.0.26100 RVA 0xf740:
//     Indexes the caller-owned version slot at mof + 0x18 + 24 * (size_t)version
//     (events pointer array at +0x00, DWORD count at +0x08), scans i = 0..count-1
//     in order, and returns the first index whose TRACE_EVENT_INFO.EventDescriptor
//     .Opcode byte (+0x25) equals opcode, or -1 if no entry matches (or count == 0).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define Z_PAGE_STRIDE           0x4000u
#define Z_MOF_SLOTS_OFFSET      0x18u
#define Z_MOF_SLOT_SIZE         24u
#define Z_MOF_VERSION_COUNT     256u
#define Z_MOF_FULL_SIZE         (Z_MOF_SLOTS_OFFSET + Z_MOF_VERSION_COUNT * Z_MOF_SLOT_SIZE)
#define Z_TEI_OPCODE_OFFSET     0x25u
#define Z_TEI_HEADER_SIZE       112u
#define Z_REAL_TEI_CAP          2048u

#define Z_OP_ALPHA              17u
#define Z_OP_BETA               203u
#define Z_OP_ZERO               0u

typedef struct {
    USHORT    Id;
    UCHAR     Version;
    UCHAR     Channel;
    UCHAR     Level;
    UCHAR     Opcode;
    USHORT    Task;
    ULONGLONG Keyword;
} Z_EVENT_DESCRIPTOR;

typedef struct {
    USHORT             Size;
    USHORT             HeaderType;
    USHORT             Flags;
    USHORT             EventProperty;
    ULONG              ThreadId;
    ULONG              ProcessId;
    LONGLONG           TimeStamp;
    GUID               ProviderId;
    Z_EVENT_DESCRIPTOR EventDescriptor;
    ULONG              KernelTime;
    ULONG              UserTime;
    GUID               ActivityId;
} Z_EVENT_HEADER;

typedef struct {
    UCHAR  ProcessorNumber;
    UCHAR  Alignment;
    USHORT LoggerId;
} Z_ETW_BUFFER_CONTEXT;

typedef struct {
    Z_EVENT_HEADER       EventHeader;
    Z_ETW_BUFFER_CONTEXT BufferContext;
    USHORT               ExtendedDataCount;
    USHORT               UserDataLength;
    void                *ExtendedData;
    void                *UserData;
    void                *UserContext;
} Z_EVENT_RECORD;

typedef struct {
    GUID               ProviderGuid;
    GUID               EventGuid;
    Z_EVENT_DESCRIPTOR EventDescriptor;
    ULONG              DecodingSource;
    ULONG              ProviderNameOffset;
    ULONG              LevelNameOffset;
    ULONG              ChannelNameOffset;
    ULONG              KeywordsNameOffset;
    ULONG              TaskNameOffset;
    ULONG              OpcodeNameOffset;
    ULONG              EventMessageOffset;
    ULONG              ProviderMessageOffset;
    ULONG              BinaryXMLOffset;
    ULONG              BinaryXMLSize;
    ULONG              EventNameOffset;
    ULONG              EventAttributesOffset;
    ULONG              PropertyCount;
    ULONG              TopLevelPropertyCount;
    ULONG              Flags;
} Z_TRACE_EVENT_INFO_HDR;

typedef struct {
    const void *const *Events;
    DWORD              Count;
    DWORD              BufferSize;
    ULONGLONG          Reserved;
} Z_MOF_VERSION_SLOT;

_Static_assert(sizeof(Z_EVENT_DESCRIPTOR) == 16u, "EVENT_DESCRIPTOR size");
_Static_assert(offsetof(Z_EVENT_DESCRIPTOR, Opcode) == 5u, "Opcode offset");
_Static_assert(sizeof(Z_EVENT_HEADER) == 80u, "EVENT_HEADER size");
_Static_assert(offsetof(Z_EVENT_HEADER, ProviderId) == 24u, "ProviderId offset");
_Static_assert(offsetof(Z_EVENT_HEADER, EventDescriptor) == 40u, "EventDescriptor offset");
_Static_assert(offsetof(Z_EVENT_HEADER, ActivityId) == 64u, "ActivityId offset");
_Static_assert(sizeof(Z_ETW_BUFFER_CONTEXT) == 4u, "ETW_BUFFER_CONTEXT size");
_Static_assert(sizeof(Z_EVENT_RECORD) == 112u, "EVENT_RECORD size");
_Static_assert(offsetof(Z_EVENT_RECORD, UserData) == 96u, "UserData offset");
_Static_assert(sizeof(Z_TRACE_EVENT_INFO_HDR) == Z_TEI_HEADER_SIZE, "TRACE_EVENT_INFO header size");
_Static_assert(offsetof(Z_TRACE_EVENT_INFO_HDR, EventDescriptor) == 0x20u, "TEI EventDescriptor offset");
_Static_assert(
    offsetof(Z_TRACE_EVENT_INFO_HDR, EventDescriptor) + offsetof(Z_EVENT_DESCRIPTOR, Opcode) == Z_TEI_OPCODE_OFFSET,
    "TRACE_EVENT_INFO.EventDescriptor.Opcode offset must be 0x25");
_Static_assert(sizeof(Z_MOF_VERSION_SLOT) == Z_MOF_SLOT_SIZE, "MOF slot size");
_Static_assert(offsetof(Z_MOF_VERSION_SLOT, Events) == 0u, "MOF slot Events offset");
_Static_assert(offsetof(Z_MOF_VERSION_SLOT, Count) == 8u, "MOF slot Count offset");
_Static_assert(offsetof(Z_MOF_VERSION_SLOT, BufferSize) == 12u, "MOF slot BufferSize offset");
_Static_assert(Z_MOF_FULL_SIZE == 0x1818u, "Full 256-version MOF size");

typedef LONG (WINAPI *PFN_TdhpGetBestTraceEventInfoWBEM)(
    const void *mof, UCHAR opcode, UCHAR version);
typedef LONG (WINAPI *PFN_TdhpGetBestTraceEventInfoWBEM_Wide)(
    const void *mof, ULONGLONG opcode_wide, ULONGLONG version_wide);
typedef ULONG (WINAPI *PFN_TdhLoadManifest)(LPWSTR manifest);
typedef ULONG (WINAPI *PFN_TdhUnloadManifest)(LPWSTR manifest);
typedef ULONG (WINAPI *PFN_TdhGetEventInformation)(
    const Z_EVENT_RECORD *event,
    ULONG tdh_context_count,
    const void *tdh_context,
    void *buffer,
    ULONG *buffer_size);

static const GUID kProvGuid = {
    0x5730A1B2u, 0x1122u, 0x3344u,
    { 0x55u, 0x66u, 0x77u, 0x88u, 0x99u, 0xAAu, 0xBBu, 0xCCu }
};

static const char kManifestXml[] =
    "<instrumentationManifest xmlns=\"http://schemas.microsoft.com/win/2004/08/events\""
    " xmlns:win=\"http://manifests.microsoft.com/win/2004/08/windows/eventlog\">\n"
    "  <instrumentation>\n"
    "    <events>\n"
    "      <provider name=\"ZeroBest573-Provider\" guid=\"{5730A1B2-1122-3344-5566-778899AABBCC}\""
    " symbol=\"ZeroBest573Prov\" resourceFileName=\"zero_best573.exe\" messageFileName=\"zero_best573.exe\">\n"
    "        <opcodes>\n"
    "          <opcode name=\"OpAlpha\" value=\"17\" message=\"$(string.op_alpha)\"/>\n"
    "          <opcode name=\"OpBeta\" value=\"203\" message=\"$(string.op_beta)\"/>\n"
    "          <opcode name=\"OpZero\" value=\"0\" message=\"$(string.op_zero)\"/>\n"
    "        </opcodes>\n"
    "        <templates>\n"
    "          <template tid=\"T_Best573\">\n"
    "            <data name=\"Code\" inType=\"win:UInt32\"/>\n"
    "          </template>\n"
    "        </templates>\n"
    "        <events>\n"
    "          <event value=\"10\" version=\"2\" opcode=\"OpAlpha\" symbol=\"EvtAlpha\" template=\"T_Best573\" message=\"$(string.ev_alpha)\"/>\n"
    "          <event value=\"11\" version=\"2\" opcode=\"OpBeta\" symbol=\"EvtBeta\" template=\"T_Best573\" message=\"$(string.ev_beta)\"/>\n"
    "          <event value=\"12\" version=\"5\" opcode=\"OpZero\" symbol=\"EvtZero\" template=\"T_Best573\" message=\"$(string.ev_zero)\"/>\n"
    "        </events>\n"
    "      </provider>\n"
    "    </events>\n"
    "  </instrumentation>\n"
    "  <localization>\n"
    "    <resources culture=\"en-US\">\n"
    "      <stringTable>\n"
    "        <string id=\"op_alpha\" value=\"Alpha Opcode\"/>\n"
    "        <string id=\"op_beta\" value=\"Beta Opcode\"/>\n"
    "        <string id=\"op_zero\" value=\"Zero Opcode\"/>\n"
    "        <string id=\"ev_alpha\" value=\"Alpha event\"/>\n"
    "        <string id=\"ev_beta\" value=\"Beta event\"/>\n"
    "        <string id=\"ev_zero\" value=\"Zero event\"/>\n"
    "      </stringTable>\n"
    "    </resources>\n"
    "  </localization>\n"
    "</instrumentationManifest>\n";

static void wr_ptr(void *dst, const void *ptr) {
    memcpy(dst, &ptr, sizeof(ptr));
}

static void wr_u32(void *dst, DWORD val) {
    memcpy(dst, &val, sizeof(val));
}

static void set_mof_slot_raw(
    BYTE *mof_base,
    UCHAR version,
    const void *events_ptr,
    DWORD count,
    DWORD tail_seed
) {
    BYTE *slot = mof_base + Z_MOF_SLOTS_OFFSET + (size_t)version * Z_MOF_SLOT_SIZE;
    wr_ptr(slot + 0u, events_ptr);
    wr_u32(slot + 8u, count);
    wr_u32(slot + 12u, tail_seed);
    wr_u32(slot + 16u, tail_seed ^ 0x5A5A5A5Au);
    wr_u32(slot + 20u, tail_seed ^ 0xA5A5A5A5u);
}

static void init_synthetic_tei(
    BYTE dst[Z_TEI_HEADER_SIZE],
    USHORT id,
    UCHAR ver,
    UCHAR channel,
    UCHAR level,
    UCHAR opcode,
    USHORT task,
    BYTE fill_byte
) {
    memset(dst, fill_byte, Z_TEI_HEADER_SIZE);
    Z_TRACE_EVENT_INFO_HDR hdr;
    memset(&hdr, fill_byte, sizeof(hdr));
    hdr.ProviderGuid = kProvGuid;
    hdr.EventDescriptor.Id = id;
    hdr.EventDescriptor.Version = ver;
    hdr.EventDescriptor.Channel = channel;
    hdr.EventDescriptor.Level = level;
    hdr.EventDescriptor.Opcode = opcode;
    hdr.EventDescriptor.Task = task;
    hdr.EventDescriptor.Keyword = 0x0102030405060708ULL;
    hdr.DecodingSource = 0u;
    hdr.PropertyCount = 0u;
    hdr.TopLevelPropertyCount = 0u;
    hdr.Flags = 0u;
    memcpy(dst, &hdr, sizeof(hdr));
}

static int fetch_real_tei(
    PFN_TdhGetEventInformation pGetEventInfo,
    USHORT event_id,
    UCHAR event_version,
    UCHAR expected_opcode,
    BYTE out_buf[Z_REAL_TEI_CAP],
    ULONG *out_size
) {
    DWORD payload = 0x57300000u | (DWORD)event_id;
    Z_EVENT_RECORD rec;
    memset(&rec, 0, sizeof(rec));
    rec.EventHeader.Size = (USHORT)sizeof(Z_EVENT_HEADER);
    rec.EventHeader.Flags = 0x0040u; /* EVENT_HEADER_FLAG_64_BIT_HEADER */
    rec.EventHeader.ProviderId = kProvGuid;
    rec.EventHeader.EventDescriptor.Id = event_id;
    rec.EventHeader.EventDescriptor.Version = event_version;
    rec.EventHeader.EventDescriptor.Opcode = expected_opcode;
    rec.UserDataLength = (USHORT)sizeof(payload);
    rec.UserData = &payload;

    ULONG needed = 0u;
    ULONG st = pGetEventInfo(&rec, 0u, NULL, NULL, &needed);
    if (st != ERROR_INSUFFICIENT_BUFFER || needed < Z_TEI_HEADER_SIZE || needed > Z_REAL_TEI_CAP) {
        return 0;
    }

    memset(out_buf, 0xCC, Z_REAL_TEI_CAP);
    ULONG cap = needed;
    st = pGetEventInfo(&rec, 0u, NULL, out_buf, &cap);
    if (st != ERROR_SUCCESS || cap != needed) {
        return 0;
    }

    Z_TRACE_EVENT_INFO_HDR hdr;
    memcpy(&hdr, out_buf, sizeof(hdr));
    if (memcmp(&hdr.ProviderGuid, &kProvGuid, sizeof(GUID)) != 0 ||
        hdr.EventDescriptor.Id != event_id ||
        hdr.EventDescriptor.Version != event_version ||
        hdr.EventDescriptor.Opcode != expected_opcode ||
        out_buf[Z_TEI_OPCODE_OFFSET] != expected_opcode ||
        hdr.PropertyCount != 1u) {
        return 0;
    }

    *out_size = needed;
    return 1;
}

static int verify_canary_fill(const BYTE *buf, size_t len, BYTE expected) {
    for (size_t i = 0u; i < len; i++) {
        if (buf[i] != expected) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    CHECK(sizeof(void *) == 8u && sizeof(LONG) == 4u && sizeof(DWORD) == 4u);

    HMODULE tdh = LoadLibraryW(L"tdh.dll");
    CHECK(tdh != NULL);

    PFN_TdhpGetBestTraceEventInfoWBEM pBest =
        (PFN_TdhpGetBestTraceEventInfoWBEM)(void *)GetProcAddress(tdh, "TdhpGetBestTraceEventInfoWBEM");
    PFN_TdhLoadManifest pLoadManifest =
        (PFN_TdhLoadManifest)(void *)GetProcAddress(tdh, "TdhLoadManifest");
    PFN_TdhUnloadManifest pUnloadManifest =
        (PFN_TdhUnloadManifest)(void *)GetProcAddress(tdh, "TdhUnloadManifest");
    PFN_TdhGetEventInformation pGetEventInfo =
        (PFN_TdhGetEventInformation)(void *)GetProcAddress(tdh, "TdhGetEventInformation");
    CHECK(pBest != NULL && pLoadManifest != NULL && pUnloadManifest != NULL && pGetEventInfo != NULL);
    CHECK((void *)pBest != (void *)pLoadManifest &&
          (void *)pBest != (void *)pUnloadManifest &&
          (void *)pBest != (void *)pGetEventInfo);

    PFN_TdhpGetBestTraceEventInfoWBEM_Wide pBestWide =
        (PFN_TdhpGetBestTraceEventInfoWBEM_Wide)(void *)pBest;

    /* 1. Produce real TRACE_EVENT_INFO blobs via TdhLoadManifest + TdhGetEventInformation. */
    WCHAR manifest_path[MAX_PATH];
    DWORD tmp_len = GetTempPathW(MAX_PATH, manifest_path);
    CHECK(tmp_len > 0u && tmp_len + 32u < MAX_PATH);
    if (manifest_path[tmp_len - 1u] != L'\\') {
        manifest_path[tmp_len++] = L'\\';
        manifest_path[tmp_len] = L'\0';
    }
    wcscpy(manifest_path + tmp_len, L"zero_best573.man");

    HANDLE mf = CreateFileW(
        manifest_path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(mf != INVALID_HANDLE_VALUE);
    DWORD xml_len = (DWORD)strlen(kManifestXml);
    DWORD written = 0u;
    CHECK(WriteFile(mf, kManifestXml, xml_len, &written, NULL) != FALSE && written == xml_len);
    CHECK(CloseHandle(mf) != FALSE);

    CHECK(pLoadManifest(manifest_path) == ERROR_SUCCESS);

    static BYTE real_alpha[Z_REAL_TEI_CAP];
    static BYTE real_beta[Z_REAL_TEI_CAP];
    static BYTE real_zero[Z_REAL_TEI_CAP];
    static BYTE real_alpha_snap[Z_REAL_TEI_CAP];
    static BYTE real_beta_snap[Z_REAL_TEI_CAP];
    static BYTE real_zero_snap[Z_REAL_TEI_CAP];
    ULONG real_alpha_sz = 0u, real_beta_sz = 0u, real_zero_sz = 0u;

    CHECK(fetch_real_tei(pGetEventInfo, 10u, 2u, Z_OP_ALPHA, real_alpha, &real_alpha_sz));
    CHECK(fetch_real_tei(pGetEventInfo, 11u, 2u, Z_OP_BETA, real_beta, &real_beta_sz));
    CHECK(fetch_real_tei(pGetEventInfo, 12u, 5u, Z_OP_ZERO, real_zero, &real_zero_sz));

    memcpy(real_alpha_snap, real_alpha, sizeof(real_alpha));
    memcpy(real_beta_snap, real_beta, sizeof(real_beta));
    memcpy(real_zero_snap, real_zero, sizeof(real_zero));

    /* Synthetic TRACE_EVENT_INFO records covering edge opcodes & decoy neighbors. */
    BYTE syn_01[Z_TEI_HEADER_SIZE];
    BYTE syn_7f[Z_TEI_HEADER_SIZE];
    BYTE syn_80[Z_TEI_HEADER_SIZE];
    BYTE syn_ff[Z_TEI_HEADER_SIZE];
    BYTE syn_decoy[Z_TEI_HEADER_SIZE];

    init_synthetic_tei(syn_01, 101u, 0u, 1u, 2u, 0x01u, 0x0010u, 0x11u);
    init_synthetic_tei(syn_7f, 102u, 1u, 2u, 3u, 0x7Fu, 0x0020u, 0x22u);
    init_synthetic_tei(syn_80, 103u, 127u, 3u, 4u, 0x80u, 0x0030u, 0x33u);
    init_synthetic_tei(syn_ff, 104u, 255u, 4u, 5u, 0xFFu, 0x0040u, 0x44u);
    /* Decoy: Version=0x11, Channel=0x11, Level=0x11, Task=0x1111, but Opcode=0x55 (!= 0x11). */
    init_synthetic_tei(syn_decoy, 0x1111u, 0x11u, 0x11u, 0x11u, 0x55u, 0x1111u, 0x66u);

    BYTE syn_decoy_snap[Z_TEI_HEADER_SIZE];
    memcpy(syn_decoy_snap, syn_decoy, sizeof(syn_decoy));

    /* 2. Multi-version MOF (versions 0, 1, 2, 127, 128, 255) with surrounding canaries,
     *    real TRACE_EVENT_INFO entries, duplicates, decoy neighbors, and empty slots. */
    static _Alignas(16) BYTE mof_wrapped[32u + Z_MOF_FULL_SIZE + 32u];
    static BYTE mof_snap[sizeof(mof_wrapped)];
    memset(mof_wrapped, 0xA5, sizeof(mof_wrapped));
    BYTE *mof = mof_wrapped + 32u;

    /* Slot 0: real TdhGetEventInformation blobs + synthetic decoy. */
    const void *v0_events[] = { syn_decoy, real_alpha, real_beta, real_zero };
    /* Slot 1: duplicates (first index must win for 0xCB and 0x11). */
    const void *v1_events[] = { syn_01, real_beta, real_alpha, real_beta, real_alpha };
    /* Slot 2: high-bit opcodes (0x7F, 0x80, 0xFF) + real_alpha at index 3. */
    const void *v2_events[] = { syn_7f, syn_80, syn_ff, real_alpha };
    /* Slot 3: explicitly empty (count = 0, events = NULL). */
    /* Slot 127: single entry with opcode 0x00 (real_zero). */
    const void *v127_events[] = { real_zero };
    /* Slot 128: tests unsigned version (128 must not sign-extend to -128). */
    const void *v128_events[] = { syn_ff, syn_01, real_beta };
    /* Slot 255: maximum UCHAR version (offset 0x18 + 24*255 = 0x1800). */
    const void *v255_events[] = { syn_80, syn_7f, real_zero, real_alpha, syn_ff };

    set_mof_slot_raw(mof, 0u, v0_events, 4u, 0x57300000u);
    set_mof_slot_raw(mof, 1u, v1_events, 5u, 0x57300001u);
    set_mof_slot_raw(mof, 2u, v2_events, 4u, 0x57300002u);
    set_mof_slot_raw(mof, 3u, NULL, 0u, 0x57300003u);
    set_mof_slot_raw(mof, 4u, v0_events, 0u, 0x57300004u);
    set_mof_slot_raw(mof, 127u, v127_events, 1u, 0x5730007Fu);
    set_mof_slot_raw(mof, 128u, v128_events, 3u, 0x57300080u);
    set_mof_slot_raw(mof, 255u, v255_events, 5u, 0x573000FFu);

    memcpy(mof_snap, mof_wrapped, sizeof(mof_wrapped));

    /* Version 0: decoy skipped (byte +0x24/+0x26 == 0x11 must not match opcode 0x11). */
    SetLastError(0x57301001u);
    CHECK(pBest(mof, 0x55u, 0u) == 0L);
    CHECK(GetLastError() == 0x57301001u);
    CHECK(pBest(mof, Z_OP_ALPHA, 0u) == 1L);
    CHECK(pBest(mof, Z_OP_BETA, 0u) == 2L);
    CHECK(pBest(mof, Z_OP_ZERO, 0u) == 3L);
    SetLastError(0x57301002u);
    CHECK(pBest(mof, 0xFEu, 0u) == -1L);
    CHECK(GetLastError() == 0x57301002u);

    /* Version 1: duplicate matches return first index (1 for beta, 2 for alpha). */
    CHECK(pBest(mof, 0x01u, 1u) == 0L);
    CHECK(pBest(mof, Z_OP_BETA, 1u) == 1L);
    CHECK(pBest(mof, Z_OP_ALPHA, 1u) == 2L);
    CHECK(pBest(mof, Z_OP_ZERO, 1u) == -1L);

    /* Version 2: signed/unsigned boundary opcodes 0x7F, 0x80, 0xFF and real_alpha. */
    CHECK(pBest(mof, 0x7Fu, 2u) == 0L);
    CHECK(pBest(mof, 0x80u, 2u) == 1L);
    CHECK(pBest(mof, 0xFFu, 2u) == 2L);
    CHECK(pBest(mof, Z_OP_ALPHA, 2u) == 3L);
    CHECK(pBest(mof, 0x00u, 2u) == -1L);

    /* Versions 3 & 4: count == 0 -> -1 regardless of events pointer. */
    CHECK(pBest(mof, Z_OP_ALPHA, 3u) == -1L);
    CHECK(pBest(mof, 0x00u, 3u) == -1L);
    CHECK(pBest(mof, Z_OP_ALPHA, 4u) == -1L);
    CHECK(pBest(mof, 0x55u, 4u) == -1L);

    /* Version 127, 128, 255: unsigned version indexing (0x18 + 24*version). */
    CHECK(pBest(mof, Z_OP_ZERO, 127u) == 0L);
    CHECK(pBest(mof, Z_OP_ALPHA, 127u) == -1L);
    CHECK(pBest(mof, 0xFFu, 128u) == 0L);
    CHECK(pBest(mof, 0x01u, 128u) == 1L);
    CHECK(pBest(mof, Z_OP_BETA, 128u) == 2L);
    CHECK(pBest(mof, Z_OP_ALPHA, 128u) == -1L);
    CHECK(pBest(mof, 0x80u, 255u) == 0L);
    CHECK(pBest(mof, 0x7Fu, 255u) == 1L);
    CHECK(pBest(mof, Z_OP_ZERO, 255u) == 2L);
    CHECK(pBest(mof, Z_OP_ALPHA, 255u) == 3L);
    CHECK(pBest(mof, 0xFFu, 255u) == 4L);
    CHECK(pBest(mof, 0x01u, 255u) == -1L);

    /* Win64 high register garbage bits in rdx (opcode) and r8 (version) must be ignored. */
    CHECK(pBestWide(mof, 0xDEADBEEF12345600ULL | Z_OP_BETA, 0xCAFEBABE99887700ULL | 128u) == 2L);
    CHECK(pBestWide(mof, 0xFFFFFFFFFFFFFF00ULL | Z_OP_ALPHA, 0xABCDEF0123456700ULL | 255u) == 3L);
    CHECK(pBestWide(mof, 0x1122334455667700ULL | 0x99u, 0x8899AABBCCDDEE00ULL | 255u) == -1L);

    /* Verify complete immutability of MOF, canaries, and real/synthetic TRACE_EVENT_INFO. */
    CHECK(memcmp(mof_wrapped, mof_snap, sizeof(mof_wrapped)) == 0);
    CHECK(verify_canary_fill(mof_wrapped, 32u, 0xA5u));
    CHECK(verify_canary_fill(mof + Z_MOF_FULL_SIZE, 32u, 0xA5u));
    CHECK(memcmp(real_alpha, real_alpha_snap, sizeof(real_alpha)) == 0);
    CHECK(memcmp(real_beta, real_beta_snap, sizeof(real_beta)) == 0);
    CHECK(memcmp(real_zero, real_zero_snap, sizeof(real_zero)) == 0);
    CHECK(memcmp(syn_decoy, syn_decoy_snap, sizeof(syn_decoy)) == 0);

    /* 3. Unaligned (+1, +3, +5) MOF, events pointer array, and TRACE_EVENT_INFO buffers
     *    with leading & trailing byte canaries. */
    {
        static _Alignas(16) BYTE odd_mof_buf[16u + 1u + Z_MOF_FULL_SIZE + 16u];
        _Alignas(16) BYTE odd_ev_buf[16u + 3u + 4u * sizeof(void *) + 16u];
        static _Alignas(16) BYTE odd_tei_a[16u + 5u + Z_REAL_TEI_CAP + 16u];
        static _Alignas(16) BYTE odd_tei_b[16u + 7u + Z_REAL_TEI_CAP + 16u];

        memset(odd_mof_buf, 0x3C, sizeof(odd_mof_buf));
        memset(odd_ev_buf, 0xC3, sizeof(odd_ev_buf));
        memset(odd_tei_a, 0x5A, sizeof(odd_tei_a));
        memset(odd_tei_b, 0xE7, sizeof(odd_tei_b));

        BYTE *odd_mof = odd_mof_buf + 17u;
        BYTE *odd_ev = odd_ev_buf + 19u;
        BYTE *odd_a = odd_tei_a + 21u;
        BYTE *odd_b = odd_tei_b + 23u;

        CHECK((((uintptr_t)odd_mof) & 7u) == 1u);
        CHECK((((uintptr_t)odd_ev) & 7u) == 3u);
        CHECK((((uintptr_t)odd_a) & 7u) == 5u);
        CHECK((((uintptr_t)odd_b) & 7u) == 7u);

        memcpy(odd_a, real_alpha, real_alpha_sz);
        memcpy(odd_b, real_beta, real_beta_sz);

        wr_ptr(odd_ev + 0u * 8u, syn_decoy);
        wr_ptr(odd_ev + 1u * 8u, odd_b);
        wr_ptr(odd_ev + 2u * 8u, odd_a);
        wr_ptr(odd_ev + 3u * 8u, odd_b);

        set_mof_slot_raw(odd_mof, 0u, odd_ev, 4u, 0x11111111u);
        set_mof_slot_raw(odd_mof, 255u, odd_ev, 4u, 0x22222222u);

        CHECK(pBest(odd_mof, Z_OP_BETA, 0u) == 1L);
        CHECK(pBest(odd_mof, Z_OP_ALPHA, 0u) == 2L);
        CHECK(pBest(odd_mof, 0x99u, 0u) == -1L);
        CHECK(pBest(odd_mof, Z_OP_BETA, 255u) == 1L);
        CHECK(pBest(odd_mof, Z_OP_ALPHA, 255u) == 2L);
        CHECK(pBest(odd_mof, 0x99u, 255u) == -1L);

        /* Canaries around all unaligned buffers must remain untouched. */
        CHECK(verify_canary_fill(odd_mof_buf, 17u, 0x3Cu));
        CHECK(verify_canary_fill(odd_mof + Z_MOF_FULL_SIZE, 16u, 0x3Cu));
        CHECK(verify_canary_fill(odd_ev_buf, 19u, 0xC3u));
        CHECK(verify_canary_fill(odd_ev + 4u * 8u, 16u, 0xC3u));
        CHECK(verify_canary_fill(odd_tei_a, 21u, 0x5Au));
        CHECK(verify_canary_fill(odd_a + real_alpha_sz, 16u, 0x5Au));
        CHECK(verify_canary_fill(odd_tei_b, 23u, 0xE7u));
        CHECK(verify_canary_fill(odd_b + real_beta_sz, 16u, 0xE7u));
    }

    /* 4. Guard pages (0x4000 stride): PAGE_READONLY reads, positive flush boundaries,
     *    short-circuit before bad tail entry, and bad/straddling pointer rejection (-1). */
    {
        BYTE *pages = (BYTE *)VirtualAlloc(
            NULL, Z_PAGE_STRIDE * 3u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        BYTE *rw = pages;
        BYTE *guard = pages + Z_PAGE_STRIDE;
        BYTE *ro = pages + Z_PAGE_STRIDE * 2u;

        /* Populate PAGE_READONLY page with MOF + events + real TRACE_EVENT_INFO. */
        BYTE *ro_tei = ro;
        BYTE *ro_events = ro + ((real_alpha_sz + 15u) & ~(ULONG)15u);
        BYTE *ro_mof = ro_events + 64u;
        memcpy(ro_tei, real_alpha, real_alpha_sz);
        wr_ptr(ro_events + 0u, syn_decoy);
        wr_ptr(ro_events + 8u, ro_tei);
        set_mof_slot_raw(ro_mof, 0u, ro_events, 2u, 0x33333333u);

        DWORD old_prot = 0u;
        CHECK(VirtualProtect(guard, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);
        CHECK(VirtualProtect(ro, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);

        /* 4a. Strictly read-only: PAGE_READONLY MOF, events array, and TEI succeed. */
        CHECK(pBest(ro_mof, Z_OP_ALPHA, 0u) == 1L);
        CHECK(pBest(ro_mof, 0xEEu, 0u) == -1L);

        /* 4b. Short-circuit: matching entry precedes NULL / PAGE_NOACCESS tail entries. */
        {
            const void *sc_null[] = { syn_decoy, real_alpha, NULL };
            const void *sc_guard[] = { syn_decoy, real_beta, guard };
            BYTE sc_mof[Z_MOF_SLOTS_OFFSET + Z_MOF_SLOT_SIZE * 2u];
            memset(sc_mof, 0x77, sizeof(sc_mof));
            set_mof_slot_raw(sc_mof, 0u, sc_null, 3u, 0x44444444u);
            set_mof_slot_raw(sc_mof, 1u, sc_guard, 3u, 0x55555555u);
            CHECK(pBest(sc_mof, Z_OP_ALPHA, 0u) == 1L);
            CHECK(pBest(sc_mof, Z_OP_BETA, 1u) == 1L);
        }

        /* 4c. Positive flush boundaries right before PAGE_NOACCESS (no over-read). */
        {
            /* Real TRACE_EVENT_INFO flush against PAGE_NOACCESS. */
            BYTE *flush_tei = guard - real_beta_sz;
            memcpy(flush_tei, real_beta, real_beta_sz);
            const void *ev_flush_tei[] = { syn_decoy, flush_tei };
            BYTE tmp_mof[Z_MOF_SLOTS_OFFSET + Z_MOF_SLOT_SIZE];
            memset(tmp_mof, 0x21, sizeof(tmp_mof));
            set_mof_slot_raw(tmp_mof, 0u, ev_flush_tei, 2u, 0x66666666u);
            CHECK(pBest(tmp_mof, Z_OP_BETA, 0u) == 1L);
            CHECK(pBest(tmp_mof, 0xDDu, 0u) == -1L);

            /* Events pointer array flush against PAGE_NOACCESS (3 pointers = 24 bytes). */
            BYTE *flush_ev = guard - 24u;
            wr_ptr(flush_ev + 0u, syn_01);
            wr_ptr(flush_ev + 8u, syn_7f);
            wr_ptr(flush_ev + 16u, real_alpha);
            set_mof_slot_raw(tmp_mof, 0u, flush_ev, 3u, 0x77777777u);
            CHECK(pBest(tmp_mof, Z_OP_ALPHA, 0u) == 2L);
            CHECK(pBest(tmp_mof, 0xDDu, 0u) == -1L);

            /* Full 256-version MOF flush against PAGE_NOACCESS (version 255 slot ends at guard). */
            BYTE *flush_mof255 = guard - Z_MOF_FULL_SIZE;
            memset(flush_mof255, 0x88, Z_MOF_FULL_SIZE);
            set_mof_slot_raw(flush_mof255, 255u, v255_events, 5u, 0x88888888u);
            CHECK(pBest(flush_mof255, 0xFFu, 255u) == 4L);
            CHECK(pBest(flush_mof255, 0xAAu, 255u) == -1L);

            /* Version 0 slot flush against PAGE_NOACCESS (0x18 + 24 == 48 bytes before guard). */
            BYTE *flush_mof0 = guard - (Z_MOF_SLOTS_OFFSET + Z_MOF_SLOT_SIZE);
            memset(flush_mof0, 0x99, Z_MOF_SLOTS_OFFSET + Z_MOF_SLOT_SIZE);
            set_mof_slot_raw(flush_mof0, 0u, v0_events, 4u, 0x99999999u);
            CHECK(pBest(flush_mof0, Z_OP_ZERO, 0u) == 3L);
            CHECK(pBest(flush_mof0, 0xAAu, 0u) == -1L);

            /* count == 0 with PAGE_NOACCESS / bogus events pointer must not dereference events. */
            set_mof_slot_raw(flush_mof0, 0u, guard, 0u, 0x10101010u);
            CHECK(pBest(flush_mof0, Z_OP_ALPHA, 0u) == -1L);
            set_mof_slot_raw(flush_mof0, 0u, (const void *)(uintptr_t)1u, 0u, 0x20202020u);
            CHECK(pBest(flush_mof0, Z_OP_ALPHA, 0u) == -1L);
        }

        /* 4d. Bad MOF pointers: NULL, low non-canonical/bogus, PAGE_NOACCESS, and slot straddles. */
        CHECK(pBest(NULL, Z_OP_ALPHA, 0u) == -1L);
        CHECK(pBest(NULL, Z_OP_ALPHA, 1u) == -1L);
        CHECK(pBest(NULL, Z_OP_ALPHA, 255u) == -1L);
        CHECK(pBest((const void *)(uintptr_t)1u, Z_OP_ALPHA, 0u) == -1L);
        CHECK(pBest((const void *)(uintptr_t)0xFFF0u, Z_OP_ALPHA, 0u) == -1L);
        CHECK(pBest(guard, Z_OP_ALPHA, 0u) == -1L);
        CHECK(pBest(guard, Z_OP_ALPHA, 255u) == -1L);

        /* MOF slot straddling guard page (version 0 and version 255). */
        {
            const size_t straddle_tails[] = { 1u, 4u, 7u, 8u, 11u };
            for (size_t i = 0u; i < sizeof(straddle_tails) / sizeof(straddle_tails[0]); i++) {
                size_t keep = straddle_tails[i];
                BYTE *bad_mof0 = guard - keep - Z_MOF_SLOTS_OFFSET;
                memset(bad_mof0, 0, Z_MOF_SLOTS_OFFSET + keep);
                if (keep >= 8u) {
                    wr_ptr(bad_mof0 + Z_MOF_SLOTS_OFFSET, v0_events);
                }
                CHECK(pBest(bad_mof0, Z_OP_ALPHA, 0u) == -1L);

                BYTE *bad_mof255 = guard - keep - (Z_MOF_SLOTS_OFFSET + 255u * Z_MOF_SLOT_SIZE);
                CHECK(bad_mof255 >= rw);
                memset(bad_mof255, 0, Z_MOF_SLOTS_OFFSET + 255u * Z_MOF_SLOT_SIZE + keep);
                if (keep >= 8u) {
                    wr_ptr(bad_mof255 + Z_MOF_SLOTS_OFFSET + 255u * Z_MOF_SLOT_SIZE, v255_events);
                }
                CHECK(pBest(bad_mof255, Z_OP_ALPHA, 255u) == -1L);
            }
        }

        /* 4e. Bad events array pointers (with count > 0) and array straddles. */
        {
            BYTE bad_mof[Z_MOF_SLOTS_OFFSET + Z_MOF_SLOT_SIZE];
            memset(bad_mof, 0x51, sizeof(bad_mof));

            set_mof_slot_raw(bad_mof, 0u, NULL, 1u, 0u);
            CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);
            set_mof_slot_raw(bad_mof, 0u, NULL, 4u, 0u);
            CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);

            set_mof_slot_raw(bad_mof, 0u, (const void *)(uintptr_t)1u, 1u, 0u);
            CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);

            set_mof_slot_raw(bad_mof, 0u, guard, 2u, 0u);
            CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);

            /* events[0] straddles into PAGE_NOACCESS. */
            memset(guard - 7u, 0, 7u);
            set_mof_slot_raw(bad_mof, 0u, guard - 4u, 1u, 0u);
            CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);
            set_mof_slot_raw(bad_mof, 0u, guard - 7u, 1u, 0u);
            CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);

            /* events[0] readable non-matching, events[1] in/straddling PAGE_NOACCESS. */
            wr_ptr(guard - 8u, syn_decoy);
            set_mof_slot_raw(bad_mof, 0u, guard - 8u, 2u, 0u);
            CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);

            /* Huge count (UINT32_MAX) starting at guard - 8 must reject cleanly without hang. */
            set_mof_slot_raw(bad_mof, 0u, guard - 8u, 0xFFFFFFFFu, 0u);
            CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);

            wr_ptr(guard - 15u, syn_decoy);
            memset(guard - 7u, 0, 7u);
            set_mof_slot_raw(bad_mof, 0u, guard - 15u, 2u, 0u);
            CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);
        }

        /* 4f. Bad TRACE_EVENT_INFO element pointers (NULL, bogus, PAGE_NOACCESS,
         *     and +0x25 opcode byte landing directly on PAGE_NOACCESS). */
        {
            BYTE bad_mof[Z_MOF_SLOTS_OFFSET + Z_MOF_SLOT_SIZE];
            memset(bad_mof, 0x62, sizeof(bad_mof));

            /* Prepare a straddling TEI whose bytes 0x00..0x24 are readable, while +0x25 is PAGE_NOACCESS. */
            BYTE *straddle_tei = guard - Z_TEI_OPCODE_OFFSET;
            memcpy(straddle_tei, real_alpha, Z_TEI_OPCODE_OFFSET);

            const void *bad_single[][1] = {
                { NULL },
                { (const void *)(uintptr_t)1u },
                { guard },
                { straddle_tei },
            };
            for (size_t i = 0u; i < sizeof(bad_single) / sizeof(bad_single[0]); i++) {
                set_mof_slot_raw(bad_mof, 0u, bad_single[i], 1u, (DWORD)i);
                CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);
            }

            const void *bad_second[][2] = {
                { syn_decoy, NULL },
                { syn_decoy, (const void *)(uintptr_t)1u },
                { syn_decoy, guard },
                { syn_decoy, straddle_tei },
            };
            for (size_t i = 0u; i < sizeof(bad_second) / sizeof(bad_second[0]); i++) {
                set_mof_slot_raw(bad_mof, 0u, bad_second[i], 2u, (DWORD)i);
                CHECK(pBest(bad_mof, Z_OP_ALPHA, 0u) == -1L);
            }
        }

        CHECK(VirtualFree(pages, 0u, MEM_RELEASE) != FALSE);
    }

    CHECK(pUnloadManifest(manifest_path) == ERROR_SUCCESS);
    CHECK(DeleteFileW(manifest_path) != FALSE);
    CHECK(FreeLibrary(tdh) != FALSE);

    puts("PASS zero_best573");
    return 0;
}
