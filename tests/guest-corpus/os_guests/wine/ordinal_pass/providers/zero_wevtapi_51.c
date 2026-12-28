// Dynamic Win64 guest test for verified guest-local wevtapi.dll retail exports:
//   EvtIntSysprepCleanup              (#1,  RVA 0x2dfd0)
//   EvtIntCreateBinXMLFromCustomXML   (#21, RVA 0x2e2d0)
//   EvtIntCreateLocalLogfile          (#22, RVA 0x2e320)
//   EvtIntRenderResourceEventTemplate (#24, RVA 0x2e4c0)
//   EvtIntWriteXmlEventToLocalLogfile (#28, RVA 0x2ea90)
// Cross-checks odd-aligned guest buffers and sentinel guard bytes, LastError
// preservation vs setting, BinXML compilation + deterministic SHA-256 TemplateId,
// BinXML template rendering (WCHAR BufferSize vs BYTE BufferUsed), guest EVTX
// creation/append/reopen/CRC32/corrupt rejection + EvtClose lifecycle, and
// EvtIntSysprepCleanup clearing System/Application/Security/Setup logs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#ifndef ERROR_EVENTLOG_FILE_CORRUPT
#define ERROR_EVENTLOG_FILE_CORRUPT 1500u
#endif
#ifndef ERROR_NO_MORE_ITEMS
#define ERROR_NO_MORE_ITEMS 259u
#endif

#define LOCAL_EVT_RPC_LOGIN                  1u
#define LOCAL_EVT_QUERY_CHANNEL_PATH         1u
#define LOCAL_EVT_LOG_NUMBER_OF_LOG_RECORDS  5u

#define LOCAL_EVT_VAR_TYPE_STRING            1u
#define LOCAL_EVT_VAR_TYPE_UINT32            8u
#define LOCAL_EVT_VAR_TYPE_BOOLEAN           13u
#define LOCAL_EVT_VAR_TYPE_HEX_INT32         20u
#define LOCAL_EVT_VARIANT_TYPE_ARRAY         0x80u

typedef struct _LOCAL_EVT_VARIANT {
    UINT64 val;
    DWORD  Count;
    DWORD  Type;
} LOCAL_EVT_VARIANT;
_Static_assert(sizeof(LOCAL_EVT_VARIANT) == 16, "EVT_VARIANT size");

typedef HANDLE (WINAPI *fn_EvtOpenSession)(DWORD, void *, DWORD, DWORD);
typedef BOOL   (WINAPI *fn_EvtClose)(HANDLE);
typedef HANDLE (WINAPI *fn_EvtOpenLog)(HANDLE, LPCWSTR, DWORD);
typedef BOOL   (WINAPI *fn_EvtGetLogInfo)(HANDLE, DWORD, DWORD, LOCAL_EVT_VARIANT *, DWORD *);
typedef HANDLE (WINAPI *fn_EvtQuery)(HANDLE, LPCWSTR, LPCWSTR, DWORD);
typedef BOOL   (WINAPI *fn_EvtNext)(HANDLE, DWORD, HANDLE *, DWORD, DWORD, DWORD *);

typedef DWORD  (WINAPI *fn_EvtIntSysprepCleanup)(void);
typedef DWORD  (WINAPI *fn_EvtIntCreateBinXMLFromCustomXML)(
    DWORD, LPCWSTR, DWORD, const DWORD *, DWORD, void *, DWORD *, BYTE *);
typedef DWORD  (WINAPI *fn_EvtIntRenderResourceEventTemplate)(
    const BYTE *, DWORD, const LOCAL_EVT_VARIANT *, DWORD, DWORD, DWORD, LPWSTR, DWORD *);
typedef HANDLE (WINAPI *fn_EvtIntCreateLocalLogfile)(LPCWSTR, DWORD);
typedef DWORD  (WINAPI *fn_EvtIntWriteXmlEventToLocalLogfile)(HANDLE, LPCWSTR, DWORD);

static DWORD rd_u32_le(const BYTE *p) {
    return (DWORD)p[0]
        | ((DWORD)p[1] << 8)
        | ((DWORD)p[2] << 16)
        | ((DWORD)p[3] << 24);
}

static UINT64 rd_u64_le(const BYTE *p) {
    return (UINT64)rd_u32_le(p) | ((UINT64)rd_u32_le(p + 4) << 32);
}

static DWORD crc32_update_local(DWORD crc, const BYTE *data, size_t len) {
    for (size_t i = 0; i < len; ++i) {
        crc ^= (DWORD)data[i];
        for (int b = 0; b < 8; ++b) {
            DWORD mask = (DWORD)-(INT32)(crc & 1u);
            crc = (crc >> 1) ^ (0xEDB88320u & mask);
        }
    }
    return crc;
}

static DWORD ieee_crc32_local(const BYTE *data, size_t len) {
    return ~crc32_update_local(0xFFFFFFFFu, data, len);
}

static DWORD evtx_chunk_header_crc32_local(const BYTE *chunk) {
    DWORD c1 = crc32_update_local(0xFFFFFFFFu, chunk, 120u);
    DWORD c2 = crc32_update_local(c1, chunk + 128u, 512u - 128u);
    return ~c2;
}

static BOOL read_entire_file(LPCWSTR path, BYTE *buf, DWORD cap, DWORD *out_len) {
    HANDLE hf = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, OPEN_EXISTING, 0, NULL);
    if (hf == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    DWORD total = 0;
    while (total < cap) {
        DWORD got = 0;
        if (!ReadFile(hf, buf + total, cap - total, &got, NULL)) {
            CloseHandle(hf);
            return FALSE;
        }
        if (got == 0) {
            break;
        }
        total += got;
    }
    CloseHandle(hf);
    *out_len = total;
    return TRUE;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE wevt = LoadLibraryW(L"wevtapi.dll");
    CHECK(wevt != NULL);
    CHECK(is_port_builtin(wevt));

    GET(wevt, fn_EvtOpenSession, EvtOpenSession);
    GET(wevt, fn_EvtClose, EvtClose);
    GET(wevt, fn_EvtOpenLog, EvtOpenLog);
    GET(wevt, fn_EvtGetLogInfo, EvtGetLogInfo);
    GET(wevt, fn_EvtQuery, EvtQuery);
    GET(wevt, fn_EvtNext, EvtNext);

    GET(wevt, fn_EvtIntSysprepCleanup, EvtIntSysprepCleanup);
    GET(wevt, fn_EvtIntCreateBinXMLFromCustomXML, EvtIntCreateBinXMLFromCustomXML);
    GET(wevt, fn_EvtIntRenderResourceEventTemplate, EvtIntRenderResourceEventTemplate);
    GET(wevt, fn_EvtIntCreateLocalLogfile, EvtIntCreateLocalLogfile);
    GET(wevt, fn_EvtIntWriteXmlEventToLocalLogfile, EvtIntWriteXmlEventToLocalLogfile);

    CHECK((void *)pEvtIntSysprepCleanup != (void *)pEvtIntCreateLocalLogfile);
    CHECK((void *)pEvtIntCreateBinXMLFromCustomXML != (void *)pEvtIntRenderResourceEventTemplate);
    CHECK((void *)pEvtIntCreateLocalLogfile != (void *)pEvtIntWriteXmlEventToLocalLogfile);

    /* ----------------------------------------------------------------------
     * 1. EvtIntCreateBinXMLFromCustomXML + EvtIntRenderResourceEventTemplate
     * ---------------------------------------------------------------------- */
    const WCHAR *tpl_xml =
        L"<EventData><Data Name='User' Tag='pre-%1-post'>Val=%2 Flag=%3 Hex=%4 100%%</Data><Empty/></EventData>";
    DWORD tpl_len = (DWORD)wcslen(tpl_xml);

    /* Place XML and ArgTypes at odd alignments. */
    BYTE odd_xml_buf[512];
    memset(odd_xml_buf, 0xA5, sizeof(odd_xml_buf));
    memcpy(odd_xml_buf + 1, tpl_xml, (size_t)(tpl_len + 1u) * sizeof(WCHAR));
    LPCWSTR odd_xml = (LPCWSTR)(odd_xml_buf + 1);

    DWORD arg_types_arr[4] = {
        LOCAL_EVT_VAR_TYPE_STRING,
        LOCAL_EVT_VAR_TYPE_UINT32,
        LOCAL_EVT_VAR_TYPE_BOOLEAN,
        LOCAL_EVT_VAR_TYPE_HEX_INT32
    };
    BYTE odd_types_buf[32];
    memset(odd_types_buf, 0x33, sizeof(odd_types_buf));
    memcpy(odd_types_buf + 1, arg_types_arr, sizeof(arg_types_arr));
    const DWORD *odd_types = (const DWORD *)(odd_types_buf + 1);

    /* Size probe preserves LastError and writes exact byte size to odd BufferUsed. */
    BYTE odd_used_buf[6];
    memset(odd_used_buf, 0xCC, sizeof(odd_used_buf));
    DWORD *odd_used = (DWORD *)(odd_used_buf + 1);
    SetLastError(ERROR_INVALID_DATA);
    CHECK(pEvtIntCreateBinXMLFromCustomXML(
              tpl_len, odd_xml, 4u, odd_types, 0u, NULL, odd_used, NULL) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(odd_used_buf[0] == 0xCC && odd_used_buf[5] == 0xCC);
    DWORD bin_needed = rd_u32_le(odd_used_buf + 1);
    CHECK(bin_needed > 24u && bin_needed < 1024u);

    /* Compile into odd-aligned BinXML and TemplateId buffers with guard bytes. */
    BYTE bin_raw[1024];
    memset(bin_raw, 0x77, sizeof(bin_raw));
    BYTE guid_raw[18];
    memset(guid_raw, 0x99, sizeof(guid_raw));
    CHECK(pEvtIntCreateBinXMLFromCustomXML(
              tpl_len, odd_xml, 4u, odd_types,
              bin_needed, bin_raw + 1, odd_used, guid_raw + 1) == ERROR_SUCCESS);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(bin_raw[0] == 0x77 && bin_raw[bin_needed + 1u] == 0x77);
    CHECK(guid_raw[0] == 0x99 && guid_raw[17] == 0x99);
    CHECK(rd_u32_le(odd_used_buf + 1) == bin_needed);
    CHECK(bin_raw[1] == 0x0fu && bin_raw[2] == 0x01u && bin_raw[3] == 0x01u && bin_raw[4] == 0x00u);
    CHECK(bin_raw[bin_needed] == 0x00u);
    CHECK((guid_raw[1 + 7] & 0xF0u) == 0x50u);

    /* Repeat call produces identical TemplateId; modifying ArgTypes changes TemplateId. */
    BYTE guid_repeat[16];
    DWORD used2 = 0;
    BYTE bin_repeat[1024];
    CHECK(pEvtIntCreateBinXMLFromCustomXML(
              tpl_len, odd_xml, 4u, odd_types,
              sizeof(bin_repeat), bin_repeat, &used2, guid_repeat) == ERROR_SUCCESS);
    CHECK(used2 == bin_needed && memcmp(guid_raw + 1, guid_repeat, 16u) == 0);

    DWORD alt_types[4] = {
        LOCAL_EVT_VAR_TYPE_STRING,
        LOCAL_EVT_VAR_TYPE_HEX_INT32,
        LOCAL_EVT_VAR_TYPE_BOOLEAN,
        LOCAL_EVT_VAR_TYPE_HEX_INT32
    };
    BYTE guid_alt[16];
    CHECK(pEvtIntCreateBinXMLFromCustomXML(
              tpl_len, odd_xml, 4u, alt_types,
              sizeof(bin_repeat), bin_repeat, &used2, guid_alt) == ERROR_SUCCESS);
    CHECK(memcmp(guid_raw + 1, guid_alt, 16u) != 0);

    /* Reject array substitution in attribute with ERROR_NOT_SUPPORTED. */
    DWORD bad_attr_types[4] = {
        LOCAL_EVT_VAR_TYPE_STRING | LOCAL_EVT_VARIANT_TYPE_ARRAY,
        LOCAL_EVT_VAR_TYPE_UINT32,
        LOCAL_EVT_VAR_TYPE_BOOLEAN,
        LOCAL_EVT_VAR_TYPE_HEX_INT32
    };
    CHECK(pEvtIntCreateBinXMLFromCustomXML(
              tpl_len, odd_xml, 4u, bad_attr_types,
              sizeof(bin_repeat), bin_repeat, &used2, guid_alt) == ERROR_NOT_SUPPORTED);

    /* Reject invalid parameters and malformed XML. */
    CHECK(pEvtIntCreateBinXMLFromCustomXML(0u, odd_xml, 0u, NULL, 0u, NULL, &used2, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pEvtIntCreateBinXMLFromCustomXML(tpl_len, NULL, 0u, NULL, 0u, NULL, &used2, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pEvtIntCreateBinXMLFromCustomXML(tpl_len, odd_xml, 0u, NULL, 0u, NULL, NULL, NULL) == ERROR_INVALID_PARAMETER);
    const WCHAR *bad_xml = L"<Open><Mismatch></Open>";
    CHECK(pEvtIntCreateBinXMLFromCustomXML(
              (DWORD)wcslen(bad_xml), bad_xml, 0u, NULL,
              sizeof(bin_repeat), bin_repeat, &used2, guid_alt) == ERROR_INVALID_DATA);

    /* Render the compiled BinXML template with odd-aligned EVT_VARIANT array. */
    const WCHAR *user_str = L"O'Brien <ops> & co";
    BYTE odd_user_buf[128];
    memset(odd_user_buf, 0x55, sizeof(odd_user_buf));
    memcpy(odd_user_buf + 1, user_str, (wcslen(user_str) + 1u) * sizeof(WCHAR));

    LOCAL_EVT_VARIANT vars[4];
    memset(vars, 0, sizeof(vars));
    vars[0].val = (UINT64)(uintptr_t)(odd_user_buf + 1);
    vars[0].Type = LOCAL_EVT_VAR_TYPE_STRING;
    vars[1].val = 4242u;
    vars[1].Type = LOCAL_EVT_VAR_TYPE_UINT32;
    vars[2].val = 1u;
    vars[2].Type = LOCAL_EVT_VAR_TYPE_BOOLEAN;
    vars[3].val = 0x2au;
    vars[3].Type = LOCAL_EVT_VAR_TYPE_HEX_INT32;

    BYTE odd_vars_buf[sizeof(vars) + 2];
    memset(odd_vars_buf, 0x22, sizeof(odd_vars_buf));
    memcpy(odd_vars_buf + 1, vars, sizeof(vars));
    const LOCAL_EVT_VARIANT *odd_vars = (const LOCAL_EVT_VARIANT *)(odd_vars_buf + 1);

    /* Size probe: BufferSize is WCHARs, BufferUsed is BYTES (including UTF-16 NUL). */
    BYTE odd_rused_buf[6];
    memset(odd_rused_buf, 0xEE, sizeof(odd_rused_buf));
    DWORD *odd_rused = (DWORD *)(odd_rused_buf + 1);
    SetLastError(ERROR_INVALID_DATA);
    CHECK(pEvtIntRenderResourceEventTemplate(
              bin_raw + 1, bin_needed, odd_vars, 4u, 0u, 0u, NULL, odd_rused) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(odd_rused_buf[0] == 0xEE && odd_rused_buf[5] == 0xEE);
    DWORD render_bytes = rd_u32_le(odd_rused_buf + 1);
    CHECK(render_bytes >= 4u && (render_bytes % 2u) == 0u && render_bytes < 1024u);
    DWORD render_wchars = render_bytes / 2u;

    /* One WCHAR short fails without modifying caller buffer. */
    BYTE short_out[1024];
    memset(short_out, 0x44, sizeof(short_out));
    CHECK(pEvtIntRenderResourceEventTemplate(
              bin_raw + 1, bin_needed, odd_vars, 4u, 0u,
              render_wchars - 1u, (LPWSTR)(short_out + 1), odd_rused) == ERROR_INSUFFICIENT_BUFFER);
    for (size_t i = 0; i < render_bytes + 2u; ++i) {
        CHECK(short_out[i] == 0x44);
    }

    /* Exact WCHAR capacity succeeds into odd-aligned buffer. */
    BYTE render_out[1024];
    memset(render_out, 0x88, sizeof(render_out));
    CHECK(pEvtIntRenderResourceEventTemplate(
              bin_raw + 1, bin_needed, odd_vars, 4u, 0u,
              render_wchars, (LPWSTR)(render_out + 1), odd_rused) == ERROR_SUCCESS);
    CHECK(render_out[0] == 0x88 && render_out[render_bytes + 1u] == 0x88);

    WCHAR aligned_rendered[512];
    memset(aligned_rendered, 0, sizeof(aligned_rendered));
    memcpy(aligned_rendered, render_out + 1, render_bytes);
    const WCHAR *expected_rendered =
        L"<EventData><Data Name='User' Tag='pre-O&apos;Brien &lt;ops> &amp; co-post'>"
        L"Val=4242 Flag=true Hex=0x2a 100%</Data><Empty/></EventData>";
    CHECK(wcscmp(aligned_rendered, expected_rendered) == 0);

    /* Negative validation for EvtIntRenderResourceEventTemplate. */
    DWORD r_used = 0;
    CHECK(pEvtIntRenderResourceEventTemplate(
              NULL, bin_needed, odd_vars, 4u, 0u, 64u, aligned_rendered, &r_used) == ERROR_INVALID_PARAMETER);
    CHECK(pEvtIntRenderResourceEventTemplate(
              bin_raw + 1, bin_needed, odd_vars, 4u, 1u, 64u, aligned_rendered, &r_used) == ERROR_INVALID_PARAMETER);
    CHECK(pEvtIntRenderResourceEventTemplate(
              bin_raw + 1, bin_needed, odd_vars, 4u, 0u, 64u, aligned_rendered, NULL) == ERROR_INVALID_PARAMETER);
    const BYTE bad_binxml[5] = { 0x0f, 0x01, 0x01, 0x00, 0xff };
    CHECK(pEvtIntRenderResourceEventTemplate(
              bad_binxml, sizeof(bad_binxml), NULL, 0u, 0u, 64u, aligned_rendered, &r_used) == ERROR_INVALID_DATA);

    /* ----------------------------------------------------------------------
     * 2. EvtIntCreateLocalLogfile + EvtIntWriteXmlEventToLocalLogfile
     * ---------------------------------------------------------------------- */
    WCHAR temp_dir[MAX_PATH];
    DWORD td_len = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(td_len > 0u && td_len < MAX_PATH - 48u);
    if (temp_dir[td_len - 1u] != L'\\') {
        temp_dir[td_len] = L'\\';
        temp_dir[td_len + 1u] = L'\0';
    }

    WCHAR evtx_path[MAX_PATH];
    WCHAR corrupt_path[MAX_PATH];
    swprintf(evtx_path, MAX_PATH, L"%lswevt51_guest_%lu.evtx", temp_dir, GetCurrentProcessId());
    swprintf(corrupt_path, MAX_PATH, L"%lswevt51_corrupt_%lu.evtx", temp_dir, GetCurrentProcessId());
    DeleteFileW(evtx_path);
    DeleteFileW(corrupt_path);

    /* Parameter rejection checks. */
    CHECK(pEvtIntCreateLocalLogfile(NULL, 0u) == NULL && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pEvtIntCreateLocalLogfile(evtx_path, 1u) == NULL && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pEvtIntCreateLocalLogfile(L"/tmp/forbidden_host.evtx", 0u) == NULL &&
          GetLastError() == ERROR_INVALID_PARAMETER);

    /* Create local EVTX file using odd-aligned path string. */
    BYTE odd_path_buf[MAX_PATH * 2 + 4];
    memset(odd_path_buf, 0x66, sizeof(odd_path_buf));
    memcpy(odd_path_buf + 1, evtx_path, (wcslen(evtx_path) + 1u) * sizeof(WCHAR));
    HANDLE hlog = pEvtIntCreateLocalLogfile((LPCWSTR)(odd_path_buf + 1), 0u);
    CHECK(hlog != NULL);
    CHECK(GetLastError() == ERROR_SUCCESS);

    /* Write two events via odd-aligned XML pointers. */
    const WCHAR *ev1 = L"<Event><System><EventID>5101</EventID></System><EventData><Data>first</Data></EventData></Event>";
    const WCHAR *ev2 = L"<Event><System><EventID>5102</EventID></System><EventData><Data>second &amp; ok</Data></EventData></Event>";
    BYTE odd_ev1[512];
    BYTE odd_ev2[512];
    memcpy(odd_ev1 + 1, ev1, (wcslen(ev1) + 1u) * sizeof(WCHAR));
    memcpy(odd_ev2 + 1, ev2, (wcslen(ev2) + 1u) * sizeof(WCHAR));

    CHECK(pEvtIntWriteXmlEventToLocalLogfile(hlog, (LPCWSTR)(odd_ev1 + 1), 0u) == ERROR_SUCCESS);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(pEvtIntWriteXmlEventToLocalLogfile(hlog, (LPCWSTR)(odd_ev2 + 1), 0u) == ERROR_SUCCESS);

    /* Negative write checks: invalid params, malformed XML, wrong EVT handle class. */
    CHECK(pEvtIntWriteXmlEventToLocalLogfile(NULL, ev1, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pEvtIntWriteXmlEventToLocalLogfile(hlog, NULL, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pEvtIntWriteXmlEventToLocalLogfile(hlog, ev1, 1u) == ERROR_INVALID_PARAMETER);
    CHECK(pEvtIntWriteXmlEventToLocalLogfile(hlog, L"<Event><Unclosed></Event>", 0u) == ERROR_INVALID_DATA);
    CHECK(GetLastError() == ERROR_INVALID_DATA);

    HANDLE sess = pEvtOpenSession(LOCAL_EVT_RPC_LOGIN, NULL, 0u, 0u);
    CHECK(sess != NULL);
    CHECK(pEvtIntWriteXmlEventToLocalLogfile(sess, ev1, 0u) == ERROR_INVALID_HANDLE);
    CHECK(pEvtClose(sess) != 0);

    /* Close via EvtClose; second close and post-close write must fail. */
    CHECK(pEvtClose(hlog) != 0);
    CHECK(pEvtClose(hlog) == 0 && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pEvtIntWriteXmlEventToLocalLogfile(hlog, ev1, 0u) == ERROR_INVALID_HANDLE);

    /* Inspect written EVTX binary structure and IEEE CRC32 checksums. */
    static BYTE evtx_bytes[0x12000];
    DWORD evtx_size = 0;
    CHECK(read_entire_file(evtx_path, evtx_bytes, sizeof(evtx_bytes), &evtx_size));
    CHECK(evtx_size == 0x11000u);
    CHECK(memcmp(evtx_bytes, "ElfFile\0", 8u) == 0);
    CHECK(rd_u64_le(evtx_bytes + 24u) == 3ULL); /* NextRecordIdentifier */
    CHECK(rd_u32_le(evtx_bytes + 32u) == 128u); /* HeaderSize */
    CHECK(rd_u32_le(evtx_bytes + 36u) == 0x00030001u); /* Minor=1, Major=3 */
    CHECK(rd_u32_le(evtx_bytes + 124u) == ieee_crc32_local(evtx_bytes, 120u));

    const BYTE *chunk = evtx_bytes + 4096u;
    CHECK(memcmp(chunk, "ElfChnk\0", 8u) == 0);
    CHECK(rd_u64_le(chunk + 8u) == 1ULL);  /* FirstEventRecordNumber */
    CHECK(rd_u64_le(chunk + 16u) == 2ULL); /* LastEventRecordNumber */
    DWORD free_off = rd_u32_le(chunk + 48u);
    CHECK(free_off > 512u + 64u && free_off <= 65536u);
    CHECK(rd_u32_le(chunk + 52u) == ieee_crc32_local(chunk + 512u, free_off - 512u));
    CHECK(rd_u32_le(chunk + 124u) == evtx_chunk_header_crc32_local(chunk));

    /* Verify record #1 and record #2 signatures, IDs, and matching size trailers. */
    CHECK(chunk[512] == 0x2au && chunk[513] == 0x2au && chunk[514] == 0x00u && chunk[515] == 0x00u);
    DWORD r1_sz = rd_u32_le(chunk + 516u);
    CHECK(r1_sz > 28u && 512u + r1_sz < free_off);
    CHECK(rd_u64_le(chunk + 520u) == 1ULL);
    CHECK(rd_u32_le(chunk + 512u + r1_sz - 4u) == r1_sz);

    DWORD r2_off = 512u + r1_sz;
    CHECK(chunk[r2_off] == 0x2au && chunk[r2_off + 1u] == 0x2au &&
          chunk[r2_off + 2u] == 0x00u && chunk[r2_off + 3u] == 0x00u);
    DWORD r2_sz = rd_u32_le(chunk + r2_off + 4u);
    CHECK(r2_off + r2_sz == free_off);
    CHECK(rd_u64_le(chunk + r2_off + 8u) == 2ULL);
    CHECK(rd_u32_le(chunk + r2_off + r2_sz - 4u) == r2_sz);

    /* Reopen existing EVTX and append record #3. */
    HANDLE hlog2 = pEvtIntCreateLocalLogfile(evtx_path, 0u);
    CHECK(hlog2 != NULL);
    CHECK(pEvtIntWriteXmlEventToLocalLogfile(hlog2, ev1, 0u) == ERROR_SUCCESS);
    CHECK(pEvtClose(hlog2) != 0);
    CHECK(read_entire_file(evtx_path, evtx_bytes, sizeof(evtx_bytes), &evtx_size));
    CHECK(evtx_size == 0x11000u && rd_u64_le(evtx_bytes + 24u) == 4ULL);

    /* Corrupt/truncated existing file must fail with ERROR_EVENTLOG_FILE_CORRUPT (1500). */
    HANDLE hbad = CreateFileW(corrupt_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(hbad != INVALID_HANDLE_VALUE);
    DWORD bw = 0;
    CHECK(WriteFile(hbad, "not-evtx", 8u, &bw, NULL) != 0 && bw == 8u);
    CloseHandle(hbad);
    CHECK(pEvtIntCreateLocalLogfile(corrupt_path, 0u) == NULL);
    CHECK(GetLastError() == ERROR_EVENTLOG_FILE_CORRUPT);

    DeleteFileW(evtx_path);
    DeleteFileW(corrupt_path);

    /* ----------------------------------------------------------------------
     * 3. EvtIntSysprepCleanup
     * ---------------------------------------------------------------------- */
    /* System channel starts with a seeded EventLog record in the guest store. */
    HANDLE sys_log = pEvtOpenLog(NULL, L"System", 1u);
    CHECK(sys_log != NULL);
    LOCAL_EVT_VARIANT cnt_var;
    memset(&cnt_var, 0, sizeof(cnt_var));
    DWORD cnt_used = 0;
    CHECK(pEvtGetLogInfo(sys_log, LOCAL_EVT_LOG_NUMBER_OF_LOG_RECORDS,
                         sizeof(cnt_var), &cnt_var, &cnt_used) != 0);
    CHECK(cnt_var.val >= 1ULL);
    CHECK(pEvtClose(sys_log) != 0);

    SetLastError(ERROR_INVALID_DATA);
    CHECK(pEvtIntSysprepCleanup() == ERROR_SUCCESS);
    CHECK(GetLastError() == ERROR_SUCCESS);

    const WCHAR *core_logs[4] = { L"System", L"Application", L"Security", L"Setup" };
    for (int i = 0; i < 4; ++i) {
        HANDLE lh = pEvtOpenLog(NULL, core_logs[i], 1u);
        CHECK(lh != NULL);
        memset(&cnt_var, 0, sizeof(cnt_var));
        CHECK(pEvtGetLogInfo(lh, LOCAL_EVT_LOG_NUMBER_OF_LOG_RECORDS,
                             sizeof(cnt_var), &cnt_var, &cnt_used) != 0);
        CHECK(cnt_var.val == 0ULL);
        CHECK(pEvtClose(lh) != 0);

        HANDLE q = pEvtQuery(NULL, core_logs[i], NULL, LOCAL_EVT_QUERY_CHANNEL_PATH);
        CHECK(q != NULL);
        HANDLE ev = NULL;
        DWORD ret = 99u;
        CHECK(pEvtNext(q, 1u, &ev, 0u, 0u, &ret) == 0);
        CHECK(GetLastError() == ERROR_NO_MORE_ITEMS && ret == 0u);
        CHECK(pEvtClose(q) != 0);
    }

    puts("PASS zero_wevtapi_51");
    return 0;
}
