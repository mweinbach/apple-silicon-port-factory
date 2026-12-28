#undef _WIN32_WINNT
#include "check.h"
#include <pdh.h>
#include <pdhmsg.h>
#include <math.h>

typedef DWORD (WINAPI *vb_good_fn)(PDH_STATUS);
typedef PDH_STATUS (WINAPI *vb_open_query_fn)(PDH_HQUERY *);
typedef PDH_STATUS (WINAPI *vb_update_log_fn)(PDH_HLOG, LPCSTR);
typedef PDH_STATUS (WINAPI *vb_path_elems_fn)(
    LPCSTR, LPSTR, LPSTR, LPSTR, LPSTR, LPSTR, DWORD);

#define IMPORT(name) __typeof__(&name) p##name = (void *)GetProcAddress(p, #name); CHECK(p##name)

static int approx(double a, double b) {
    return fabs(a - b) < 1e-5;
}

static void fill_raw(PDH_RAW_COUNTER *r, DWORD status, ULONGLONG ft, LONGLONG f, LONGLONG s, DWORD m) {
    memset(r, 0, sizeof(*r));
    r->CStatus = status;
    r->TimeStamp.dwLowDateTime = (DWORD)(ft & 0xFFFFFFFFULL);
    r->TimeStamp.dwHighDateTime = (DWORD)(ft >> 32);
    r->FirstValue = f;
    r->SecondValue = s;
    r->MultiCount = m;
}

static DWORD read_file_bytes(const char *path, char *buf, DWORD cap) {
    HANDLE h = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD got = 0;
    CHECK(ReadFile(h, buf, cap - 1, &got, NULL));
    CloseHandle(h);
    buf[got] = '\0';
    return got;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE p = LoadLibraryA("pdh.dll");
    CHECK(p);

    IMPORT(PdhAddCounterA);
    IMPORT(PdhBindInputDataSourceA);
    IMPORT(PdhCloseLog);
    IMPORT(PdhCloseQuery);
    IMPORT(PdhComputeCounterStatistics);
    IMPORT(PdhEnumMachinesHA);
    IMPORT(PdhEnumMachinesHW);
    IMPORT(PdhEnumObjectItemsHA);
    IMPORT(PdhEnumObjectItemsHW);
    IMPORT(PdhEnumObjectsHA);
    IMPORT(PdhEnumObjectsHW);
    IMPORT(PdhExpandWildCardPathHA);
    IMPORT(PdhExpandWildCardPathHW);
    IMPORT(PdhFormatFromRawValue);
    IMPORT(PdhGetDataSourceTimeRangeH);
    IMPORT(PdhGetDefaultPerfCounterA);
    IMPORT(PdhGetDefaultPerfCounterHA);
    IMPORT(PdhGetDefaultPerfCounterHW);
    IMPORT(PdhGetDefaultPerfCounterW);
    IMPORT(PdhGetDefaultPerfObjectA);
    IMPORT(PdhGetDefaultPerfObjectHA);
    IMPORT(PdhGetDefaultPerfObjectHW);
    IMPORT(PdhGetDefaultPerfObjectW);
    IMPORT(PdhGetLogFileSize);
    IMPORT(PdhOpenLogA);
    IMPORT(PdhOpenLogW);
    IMPORT(PdhReadRawLogRecord);
    IMPORT(PdhUpdateLogA);
    IMPORT(PdhUpdateLogFileCatalog);
    IMPORT(PdhUpdateLogW);

    vb_good_fn pPdhVbIsGoodStatus = (void *)GetProcAddress(p, "PdhVbIsGoodStatus");
    vb_open_query_fn pPdhVbOpenQuery = (void *)GetProcAddress(p, "PdhVbOpenQuery");
    vb_update_log_fn pPdhVbUpdateLog = (void *)GetProcAddress(p, "PdhVbUpdateLog");
    vb_path_elems_fn pPdhVbGetCounterPathElements =
        (void *)GetProcAddress(p, "PdhVbGetCounterPathElements");
    CHECK(pPdhVbIsGoodStatus && pPdhVbOpenQuery && pPdhVbUpdateLog && pPdhVbGetCounterPathElements);

    /* 1. Visual Basic status & counter path element parsing (including unaligned buffers). */
    CHECK(pPdhVbIsGoodStatus(ERROR_SUCCESS) != 0);
    CHECK(pPdhVbIsGoodStatus(PDH_CSTATUS_NEW_DATA) != 0);
    CHECK(pPdhVbIsGoodStatus((PDH_STATUS)PDH_NO_DATA) == 0);
    CHECK(pPdhVbIsGoodStatus((PDH_STATUS)PDH_INVALID_HANDLE) == 0);

    unsigned char elem_slab[5 * 34];
    memset(elem_slab, 0xCC, sizeof(elem_slab));
    char *em = (char *)(elem_slab + 1);
    char *eo = (char *)(elem_slab + 35);
    char *ei = (char *)(elem_slab + 69);
    char *ep = (char *)(elem_slab + 103);
    char *ec = (char *)(elem_slab + 137);
    const char *sample_path = "\\\\srv\\Process(parent/app#2)\\Working Set";
    CHECK((DWORD)pPdhVbGetCounterPathElements(sample_path, em, eo, ei, ep, ec, 8) == PDH_MORE_DATA);
    CHECK(elem_slab[1] == 0xCC);
    CHECK((DWORD)pPdhVbGetCounterPathElements(sample_path, em, eo, ei, ep, ec, 32) == ERROR_SUCCESS);
    CHECK(!strcmp(em, "srv") && !strcmp(eo, "Process") && !strcmp(ei, "app")
          && !strcmp(ep, "parent") && !strcmp(ec, "Working Set"));
    CHECK((DWORD)pPdhVbGetCounterPathElements("not-a-path", em, eo, ei, ep, ec, 32) == PDH_INVALID_PATH);
    CHECK((DWORD)pPdhVbGetCounterPathElements(sample_path, em, eo, ei, ep, ec, 0) == PDH_INVALID_ARGUMENT);

    /* 2. PdhFormatFromRawValue: rates, PERF_SAMPLE_COUNTER, 64-bit exact precision, multi-timer inv. */
    PDH_RAW_COUNTER r0, r1;
    fill_raw(&r0, PDH_CSTATUS_VALID_DATA, 1000, 100, 1000, 1);
    fill_raw(&r1, PDH_CSTATUS_VALID_DATA, 2000, 250, 3000, 1);
    LONGLONG tb = 1000;
    unsigned char fmt_slab[sizeof(PDH_FMT_COUNTERVALUE) + 2];
    memset(fmt_slab, 0xAA, sizeof(fmt_slab));
    PPDH_FMT_COUNTERVALUE fmt_out = (PPDH_FMT_COUNTERVALUE)(fmt_slab + 1);
    CHECK(pPdhFormatFromRawValue(PERF_COUNTER_COUNTER, PDH_FMT_DOUBLE, &tb, &r1, &r0, fmt_out) == ERROR_SUCCESS);
    PDH_FMT_COUNTERVALUE fv;
    memcpy(&fv, fmt_out, sizeof(fv));
    CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && approx(fv.doubleValue, 75.0));
    CHECK(fmt_slab[0] == 0xAA && fmt_slab[sizeof(fmt_slab) - 1] == 0xAA);

    // PERF_SAMPLE_COUNTER must compute (N1 - N0) / (D1 - D0), not multiplied by time_base.
    PDH_RAW_COUNTER sc0, sc1;
    fill_raw(&sc0, PDH_CSTATUS_VALID_DATA, 100, 100, 1000, 1);
    fill_raw(&sc1, PDH_CSTATUS_VALID_DATA, 200, 250, 1050, 1);
    CHECK(pPdhFormatFromRawValue(PERF_SAMPLE_COUNTER, PDH_FMT_DOUBLE, &tb, &sc1, &sc0, fmt_out) == ERROR_SUCCESS);
    memcpy(&fv, fmt_out, sizeof(fv));
    CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && approx(fv.doubleValue, 3.0));
    CHECK(pPdhFormatFromRawValue(PERF_SAMPLE_COUNTER, PDH_FMT_DOUBLE, NULL, &sc1, &sc0, fmt_out) == ERROR_SUCCESS);
    memcpy(&fv, fmt_out, sizeof(fv));
    CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && approx(fv.doubleValue, 3.0));

    // Exact 64-bit precision beyond 2^53 for LARGE_RAWCOUNT[_HEX] and LARGE_DELTA under PDH_FMT_LARGE.
    LONGLONG big0 = (1LL << 53) + 123LL;
    LONGLONG big1 = (1LL << 54) + 987654321017LL;
    PDH_RAW_COUNTER b0, b1;
    fill_raw(&b0, PDH_CSTATUS_VALID_DATA, 10, big0, 0, 1);
    fill_raw(&b1, PDH_CSTATUS_VALID_DATA, 20, big1, 0, 1);
    CHECK(pPdhFormatFromRawValue(PERF_COUNTER_LARGE_RAWCOUNT, PDH_FMT_LARGE, NULL, &b1, NULL, fmt_out) == ERROR_SUCCESS);
    memcpy(&fv, fmt_out, sizeof(fv));
    CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && fv.largeValue == big1);
    CHECK(pPdhFormatFromRawValue(PERF_COUNTER_LARGE_RAWCOUNT_HEX, PDH_FMT_LARGE, NULL, &b1, NULL, fmt_out) == ERROR_SUCCESS);
    memcpy(&fv, fmt_out, sizeof(fv));
    CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && fv.largeValue == big1);
    CHECK(pPdhFormatFromRawValue(PERF_COUNTER_LARGE_DELTA, PDH_FMT_LARGE, NULL, &b1, &b0, fmt_out) == ERROR_SUCCESS);
    memcpy(&fv, fmt_out, sizeof(fv));
    CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && fv.largeValue == (big1 - big0));

    // PERF_100NSEC_MULTI_TIMER_INV: 100 * (4 - 150/100) = 250.0, must NOT clamp to 100.0.
    PDH_RAW_COUNTER mt0, mt1;
    fill_raw(&mt0, PDH_CSTATUS_VALID_DATA, 1000, 0, 1000, 4);
    fill_raw(&mt1, PDH_CSTATUS_VALID_DATA, 1100, 150, 1100, 4);
    CHECK(pPdhFormatFromRawValue(PERF_100NSEC_MULTI_TIMER_INV, PDH_FMT_DOUBLE, NULL, &mt1, &mt0, fmt_out) == ERROR_SUCCESS);
    memcpy(&fv, fmt_out, sizeof(fv));
    CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && approx(fv.doubleValue, 250.0));

    CHECK(pPdhFormatFromRawValue(PERF_COUNTER_RAWCOUNT, PDH_FMT_LARGE, NULL, &r1, NULL, fmt_out) == ERROR_SUCCESS);
    memcpy(&fv, fmt_out, sizeof(fv));
    CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && fv.largeValue == 250);
    CHECK((DWORD)pPdhFormatFromRawValue(PERF_LARGE_RAW_BASE, PDH_FMT_DOUBLE, NULL, &r1, NULL, fmt_out) == PDH_INVALID_ARGUMENT);

    /* 3. PdhVbOpenQuery + circular PdhComputeCounterStatistics (unaligned output). */
    PDH_HQUERY q = NULL;
    PDH_HCOUNTER c_cpu = NULL;
    CHECK(pPdhVbOpenQuery(&q) == ERROR_SUCCESS && q != NULL);
    CHECK(pPdhAddCounterA(q, "\\Processor(_Total)\\% Processor Time", 0, &c_cpu) == ERROR_SUCCESS);
    PDH_RAW_COUNTER ring[3];
    fill_raw(&ring[0], PDH_CSTATUS_VALID_DATA, 200, 25, 100, 1);
    fill_raw(&ring[1], PDH_CSTATUS_VALID_DATA, 300, 100, 200, 1);
    fill_raw(&ring[2], PDH_CSTATUS_VALID_DATA, 100, 0, 0, 1);
    unsigned char stat_slab[sizeof(PDH_STATISTICS) + 2];
    memset(stat_slab, 0xBB, sizeof(stat_slab));
    PPDH_STATISTICS st_out = (PPDH_STATISTICS)(stat_slab + 1);
    CHECK(pPdhComputeCounterStatistics(c_cpu, PDH_FMT_DOUBLE, 2, 3, ring, st_out) == ERROR_SUCCESS);
    PDH_STATISTICS st;
    memcpy(&st, st_out, sizeof(st));
    CHECK(st.dwFormat == PDH_FMT_DOUBLE && st.count == 2);
    CHECK(approx(st.min.doubleValue, 25.0) && approx(st.max.doubleValue, 75.0) && approx(st.mean.doubleValue, 50.0));
    CHECK(stat_slab[0] == 0xBB && stat_slab[sizeof(stat_slab) - 1] == 0xBB);
    CHECK((DWORD)pPdhComputeCounterStatistics(c_cpu, PDH_FMT_DOUBLE, 0, 1, ring, st_out) == PDH_NO_DATA);
    CHECK((DWORD)pPdhComputeCounterStatistics(c_cpu, PDH_FMT_DOUBLE, 3, 3, ring, st_out) == PDH_INVALID_ARGUMENT);

    /* 4. Writable CSV log lifecycle, caption/user-string rejection, append mismatch, catalog & raw readback. */
    PDH_HCOUNTER c_mem = NULL;
    CHECK(pPdhAddCounterA(q, "\\Memory\\Available MBytes", 0, &c_mem) == ERROR_SUCCESS);
    char tmp_dir[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, tmp_dir) > 0);
    char csv_path[MAX_PATH];
    snprintf(csv_path, sizeof(csv_path), "%spdh_counters_wine.csv", tmp_dir);
    wchar_t wcsv_path[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_ACP, 0, csv_path, -1, wcsv_path, MAX_PATH) > 0);

    DWORD log_type = PDH_LOG_TYPE_UNDEFINED;
    PDH_HLOG wlog = NULL;
    // CSV text logs have no caption record; must fail honestly with PDH_NOT_IMPLEMENTED.
    CHECK((DWORD)pPdhOpenLogA(csv_path, PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_ALWAYS,
                              &log_type, q, 0, "wine-cap", &wlog) == PDH_NOT_IMPLEMENTED);

    log_type = PDH_LOG_TYPE_UNDEFINED;
    CHECK(pPdhOpenLogA(csv_path, PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_ALWAYS,
                       &log_type, q, 0, NULL, &wlog) == ERROR_SUCCESS);
    CHECK(log_type == PDH_LOG_TYPE_CSV && wlog != NULL);
    CHECK((DWORD)pPdhUpdateLogA(wlog, "") == PDH_INVALID_ARGUMENT);
    // CSV logs without PDH_LOG_OPT_USER_STRING must reject non-NULL szUserString rather than discard it.
    CHECK((DWORD)pPdhVbUpdateLog(wlog, "row2") == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhUpdateLogW(wlog, L"row3") == PDH_INVALID_ARGUMENT);
    CHECK(pPdhUpdateLogA(wlog, NULL) == ERROR_SUCCESS);
    LONGLONG sz1 = 0, sz2 = 0;
    CHECK(pPdhGetLogFileSize(wlog, &sz1) == ERROR_SUCCESS && sz1 > 0);
    Sleep(15);
    CHECK(pPdhVbUpdateLog(wlog, NULL) == ERROR_SUCCESS);
    Sleep(15);
    CHECK(pPdhUpdateLogW(wlog, NULL) == ERROR_SUCCESS);
    CHECK(pPdhGetLogFileSize(wlog, &sz2) == ERROR_SUCCESS && sz2 > sz1);
    CHECK(pPdhUpdateLogFileCatalog(wlog) == ERROR_SUCCESS);
    CHECK((DWORD)pPdhUpdateLogFileCatalog(NULL) == PDH_INVALID_HANDLE);
    CHECK(pPdhCloseLog(wlog, PDH_FLAGS_CLOSE_QUERY) == ERROR_SUCCESS);
    CHECK((DWORD)pPdhCloseQuery(q) == PDH_INVALID_HANDLE);

    // Append mode with same counter count (2) but mismatched counter path must fail with PDH_UNMATCHED_APPEND_COUNTER.
    PDH_HQUERY q_bad = NULL;
    PDH_HCOUNTER c_bad1 = NULL, c_bad2 = NULL;
    CHECK(pPdhVbOpenQuery(&q_bad) == ERROR_SUCCESS);
    CHECK(pPdhAddCounterA(q_bad, "\\Processor(_Total)\\% Processor Time", 0, &c_bad1) == ERROR_SUCCESS);
    CHECK(pPdhAddCounterA(q_bad, "\\System\\System Up Time", 0, &c_bad2) == ERROR_SUCCESS);
    DWORD append_type = PDH_LOG_TYPE_CSV;
    PDH_HLOG alog = NULL;
    CHECK(pPdhOpenLogA(csv_path, PDH_LOG_UPDATE_ACCESS | PDH_LOG_OPEN_EXISTING,
                       &append_type, q_bad, 0, NULL, &alog) == ERROR_SUCCESS);
    CHECK((DWORD)pPdhUpdateLogA(alog, NULL) == PDH_UNMATCHED_APPEND_COUNTER);
    LONGLONG sz_bad = 0;
    CHECK(pPdhGetLogFileSize(alog, &sz_bad) == ERROR_SUCCESS && sz_bad == sz2);
    CHECK(pPdhCloseLog(alog, PDH_FLAGS_CLOSE_QUERY) == ERROR_SUCCESS);

    /* Reopen as read-only log and test PdhUpdateLogFileCatalog(ACCESS_DENIED), PdhReadRawLogRecord + H-discovery. */
    DWORD rtype = PDH_LOG_TYPE_UNDEFINED;
    PDH_HLOG rlog = NULL;
    CHECK(pPdhOpenLogW(wcsv_path, PDH_LOG_READ_ACCESS | PDH_LOG_OPEN_EXISTING,
                       &rtype, NULL, 0, NULL, &rlog) == ERROR_SUCCESS);
    CHECK(rtype == PDH_LOG_TYPE_CSV && rlog != NULL);
    CHECK((DWORD)pPdhUpdateLogW(rlog, NULL) == PDH_ACCESS_DENIED);
    CHECK((DWORD)pPdhUpdateLogFileCatalog(rlog) == PDH_ACCESS_DENIED);

    DWORD num_entries = 0, ti_size = sizeof(PDH_TIME_INFO);
    PDH_TIME_INFO ti;
    memset(&ti, 0, sizeof(ti));
    CHECK(pPdhGetDataSourceTimeRangeH(rlog, &num_entries, &ti, &ti_size) == ERROR_SUCCESS);
    CHECK(num_entries == 1 && ti.SampleCount == 3);

    FILETIME ft_before, ft_last, ft_after;
    ULONGLONG before_val = (ULONGLONG)ti.StartTime - 1ULL;
    ULONGLONG after_val = (ULONGLONG)ti.EndTime + 1ULL;
    ft_before.dwLowDateTime = (DWORD)(before_val & 0xFFFFFFFFULL);
    ft_before.dwHighDateTime = (DWORD)(before_val >> 32);
    ft_last.dwLowDateTime = (DWORD)((ULONGLONG)ti.EndTime & 0xFFFFFFFFULL);
    ft_last.dwHighDateTime = (DWORD)((ULONGLONG)ti.EndTime >> 32);
    ft_after.dwLowDateTime = (DWORD)(after_val & 0xFFFFFFFFULL);
    ft_after.dwHighDateTime = (DWORD)(after_val >> 32);

    DWORD raw_len = 0;
    CHECK((DWORD)pPdhReadRawLogRecord(rlog, ft_before, NULL, &raw_len) == PDH_ENTRY_NOT_IN_LOG_FILE);
    CHECK((DWORD)pPdhReadRawLogRecord(rlog, ft_after, NULL, &raw_len) == PDH_ENTRY_NOT_IN_LOG_FILE);
    CHECK((DWORD)pPdhReadRawLogRecord(rlog, ft_last, NULL, &raw_len) == PDH_MORE_DATA);
    CHECK(raw_len > 12 && raw_len < 4096);
    unsigned char raw_rec_slab[4098];
    memset(raw_rec_slab, 0xDD, sizeof(raw_rec_slab));
    PPDH_RAW_LOG_RECORD rec_ptr = (PPDH_RAW_LOG_RECORD)(raw_rec_slab + 1);
    DWORD rec_cap = raw_len;
    CHECK(pPdhReadRawLogRecord(rlog, ft_last, rec_ptr, &rec_cap) == ERROR_SUCCESS);
    DWORD rec_hdr[3];
    memcpy(rec_hdr, rec_ptr, sizeof(rec_hdr));
    CHECK(rec_hdr[0] == raw_len && rec_hdr[1] == PDH_LOG_TYPE_CSV && rec_hdr[2] == 2);
    CHECK(raw_rec_slab[0] == 0xDD && raw_rec_slab[1 + raw_len] == 0xDD);

    /* 4b. TSV log with PDH_LOG_OPT_USER_STRING: persist user strings & verify raw file + record byte readback. */
    char tsv_path[MAX_PATH];
    snprintf(tsv_path, sizeof(tsv_path), "%spdh_userstr_wine.tsv", tmp_dir);
    PDH_HQUERY tq = NULL;
    PDH_HCOUNTER tc = NULL;
    CHECK(pPdhVbOpenQuery(&tq) == ERROR_SUCCESS);
    CHECK(pPdhAddCounterA(tq, "\\Memory\\Available MBytes", 0, &tc) == ERROR_SUCCESS);
    DWORD ttype = PDH_LOG_TYPE_TSV;
    PDH_HLOG tlog = NULL;
    CHECK(pPdhOpenLogA(tsv_path, PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_ALWAYS | PDH_LOG_OPT_USER_STRING,
                       &ttype, tq, 0, NULL, &tlog) == ERROR_SUCCESS);
    CHECK(ttype == PDH_LOG_TYPE_TSV && tlog != NULL);
    CHECK(pPdhUpdateLogA(tlog, "tag-one") == ERROR_SUCCESS);
    Sleep(15);
    CHECK(pPdhVbUpdateLog(tlog, "tag-two") == ERROR_SUCCESS);
    Sleep(15);
    CHECK(pPdhUpdateLogW(tlog, L"tag \"three\"") == ERROR_SUCCESS);
    CHECK(pPdhCloseLog(tlog, PDH_FLAGS_CLOSE_QUERY) == ERROR_SUCCESS);

    char tsv_bytes[4096];
    CHECK(read_file_bytes(tsv_path, tsv_bytes, sizeof(tsv_bytes)) > 0);
    CHECK(strstr(tsv_bytes, "\t\"User String\"\r\n") != NULL);
    CHECK(strstr(tsv_bytes, "\t\"tag-one\"\r\n") != NULL);
    CHECK(strstr(tsv_bytes, "\t\"tag-two\"\r\n") != NULL);
    CHECK(strstr(tsv_bytes, "\t\"tag \"\"three\"\"\"\r\n") != NULL);

    DWORD rt_type = PDH_LOG_TYPE_UNDEFINED;
    PDH_HLOG rt_log = NULL;
    CHECK(pPdhOpenLogA(tsv_path, PDH_LOG_READ_ACCESS | PDH_LOG_OPEN_EXISTING,
                       &rt_type, NULL, 0, NULL, &rt_log) == ERROR_SUCCESS);
    CHECK(rt_type == PDH_LOG_TYPE_TSV);
    PDH_TIME_INFO tti;
    DWORD tnum = 0, tsz = sizeof(tti);
    memset(&tti, 0, sizeof(tti));
    CHECK(pPdhGetDataSourceTimeRangeH(rt_log, &tnum, &tti, &tsz) == ERROR_SUCCESS);
    CHECK(tnum == 1 && tti.SampleCount == 3);
    FILETIME ft_tlast;
    ft_tlast.dwLowDateTime = (DWORD)((ULONGLONG)tti.EndTime & 0xFFFFFFFFULL);
    ft_tlast.dwHighDateTime = (DWORD)((ULONGLONG)tti.EndTime >> 32);
    DWORD traw_len = 0;
    CHECK((DWORD)pPdhReadRawLogRecord(rt_log, ft_tlast, NULL, &traw_len) == PDH_MORE_DATA);
    unsigned char traw_buf[4096];
    CHECK(traw_len < sizeof(traw_buf));
    CHECK(pPdhReadRawLogRecord(rt_log, ft_tlast, (PPDH_RAW_LOG_RECORD)traw_buf, &traw_len) == ERROR_SUCCESS);
    DWORD thdr[3];
    memcpy(thdr, traw_buf, sizeof(thdr));
    CHECK(thdr[0] == traw_len && thdr[1] == PDH_LOG_TYPE_TSV && thdr[2] == 1);
    CHECK(strstr((const char *)(traw_buf + 12), "\"tag \"\"three\"\"\"") != NULL);
    CHECK(pPdhCloseLog(rt_log, 0) == ERROR_SUCCESS);
    DeleteFileA(tsv_path);

    /* 5. Handle-based discovery (HA/HW) on live (NULL), bound log (rlog), and multi-instance log. */
    char multi_a[512];
    wchar_t multi_w[512];
    DWORD len = 0;
    CHECK((DWORD)pPdhEnumMachinesHA(rlog, NULL, &len) == PDH_MORE_DATA && len > 2);
    CHECK(pPdhEnumMachinesHA(rlog, multi_a, &len) == ERROR_SUCCESS && multi_a[0] == '\\');
    len = 0;
    CHECK((DWORD)pPdhEnumMachinesHW(NULL, NULL, &len) == PDH_MORE_DATA && len > 2);
    CHECK(pPdhEnumMachinesHW(NULL, multi_w, &len) == ERROR_SUCCESS && multi_w[0] == L'\\');

    len = 0;
    CHECK((DWORD)pPdhEnumObjectsHA(rlog, NULL, NULL, &len, PERF_DETAIL_WIZARD, FALSE) == PDH_MORE_DATA);
    CHECK(pPdhEnumObjectsHA(rlog, NULL, multi_a, &len, PERF_DETAIL_WIZARD, FALSE) == ERROR_SUCCESS);
    CHECK(!strcmp(multi_a, "Processor"));
    len = 0;
    CHECK((DWORD)pPdhEnumObjectsHW(rlog, NULL, NULL, &len, PERF_DETAIL_WIZARD, FALSE) == PDH_MORE_DATA);
    CHECK(pPdhEnumObjectsHW(rlog, NULL, multi_w, &len, PERF_DETAIL_WIZARD, FALSE) == ERROR_SUCCESS);
    CHECK(!wcscmp(multi_w, L"Processor"));

    DWORD clen = 0, ilen = 0;
    char cbuf[256], ibuf[256];
    wchar_t wcbuf[256];
    CHECK((DWORD)pPdhEnumObjectItemsHA(rlog, NULL, "Processor", NULL, &clen, NULL, &ilen, PERF_DETAIL_WIZARD, 0) == PDH_MORE_DATA);
    CHECK(pPdhEnumObjectItemsHA(rlog, NULL, "Processor", cbuf, &clen, ibuf, &ilen, PERF_DETAIL_WIZARD, 0) == ERROR_SUCCESS);
    CHECK(!strcmp(cbuf, "% Processor Time") && !strcmp(ibuf, "_Total"));
    clen = 0; ilen = 0;
    CHECK((DWORD)pPdhEnumObjectItemsHW(rlog, NULL, L"Memory", NULL, &clen, NULL, &ilen, PERF_DETAIL_WIZARD, 0) == PDH_MORE_DATA);
    CHECK(ilen == 0);
    CHECK(pPdhEnumObjectItemsHW(rlog, NULL, L"Memory", wcbuf, &clen, NULL, &ilen, PERF_DETAIL_WIZARD, 0) == ERROR_SUCCESS);
    CHECK(!wcscmp(wcbuf, L"Available MBytes"));

    // Multi-instance log: PdhEnumObjectItemsHA must preserve both svchost (#0) and svchost (#1).
    char mi_path[MAX_PATH];
    snprintf(mi_path, sizeof(mi_path), "%spdh_multi_inst_wine.csv", tmp_dir);
    HANDLE hmi = CreateFileA(mi_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hmi != INVALID_HANDLE_VALUE);
    const char *mi_csv =
        "\"(PDH-CSV 4.0) (UTC)(0)\",\"\\\\RECBOX\\Process(svchost)\\Working Set\","
        "\"\\\\RECBOX\\Process(svchost)\\Private Bytes\","
        "\"\\\\RECBOX\\Process(svchost#1)\\Working Set\"\r\n"
        "\"03/15/2026 10:05:00.000\",\"1000\",\"500\",\"2000\"\r\n";
    DWORD written = 0;
    CHECK(WriteFile(hmi, mi_csv, (DWORD)strlen(mi_csv), &written, NULL));
    CloseHandle(hmi);
    char mi_list[MAX_PATH + 2];
    memset(mi_list, 0, sizeof(mi_list));
    memcpy(mi_list, mi_path, strlen(mi_path));
    PDH_HLOG mi_src = NULL;
    CHECK(pPdhBindInputDataSourceA(&mi_src, mi_list) == ERROR_SUCCESS && mi_src != NULL);
    clen = 0; ilen = 0;
    CHECK((DWORD)pPdhEnumObjectItemsHA(mi_src, NULL, "Process", NULL, &clen, NULL, &ilen, PERF_DETAIL_WIZARD, 0) == PDH_MORE_DATA);
    CHECK(pPdhEnumObjectItemsHA(mi_src, NULL, "Process", cbuf, &clen, ibuf, &ilen, PERF_DETAIL_WIZARD, 0) == ERROR_SUCCESS);
    CHECK(!strcmp(ibuf, "svchost"));
    const char *second_inst = ibuf + strlen(ibuf) + 1;
    CHECK(!strcmp(second_inst, "svchost"));
    CHECK(second_inst[strlen(second_inst) + 1] == '\0');
    CHECK(pPdhCloseLog(mi_src, 0) == ERROR_SUCCESS);
    DeleteFileA(mi_path);

    len = 0;
    CHECK((DWORD)pPdhExpandWildCardPathHA(rlog, "\\Memory\\*", NULL, &len, 0) == PDH_MORE_DATA);
    CHECK(pPdhExpandWildCardPathHA(rlog, "\\Memory\\*", multi_a, &len, 0) == ERROR_SUCCESS);
    CHECK(strstr(multi_a, "\\Memory\\Available MBytes") != NULL);
    len = 0;
    CHECK((DWORD)pPdhExpandWildCardPathHW(rlog, L"\\Processor(*)\\*", NULL, &len, 0) == PDH_MORE_DATA);
    CHECK(pPdhExpandWildCardPathHW(rlog, L"\\Processor(*)\\*", multi_w, &len, 0) == ERROR_SUCCESS);
    CHECK(wcsstr(multi_w, L"\\Processor(_Total)\\% Processor Time") != NULL);

    /* 6. Default performance object & counter (A/W and HA/HW, live and log). */
    char def_a[128];
    wchar_t def_w[128];
    len = 0;
    CHECK((DWORD)pPdhGetDefaultPerfObjectA(NULL, NULL, NULL, &len) == PDH_MORE_DATA);
    CHECK(pPdhGetDefaultPerfObjectA(NULL, NULL, def_a, &len) == ERROR_SUCCESS && !strcmp(def_a, "Processor"));
    len = 0;
    CHECK((DWORD)pPdhGetDefaultPerfObjectW(NULL, NULL, NULL, &len) == PDH_MORE_DATA);
    CHECK(pPdhGetDefaultPerfObjectW(NULL, NULL, def_w, &len) == ERROR_SUCCESS && !wcscmp(def_w, L"Processor"));
    len = 0;
    CHECK((DWORD)pPdhGetDefaultPerfObjectHA(rlog, NULL, NULL, &len) == PDH_MORE_DATA);
    CHECK(pPdhGetDefaultPerfObjectHA(rlog, NULL, def_a, &len) == ERROR_SUCCESS && !strcmp(def_a, "Processor"));
    len = 0;
    CHECK((DWORD)pPdhGetDefaultPerfObjectHW(rlog, NULL, NULL, &len) == PDH_MORE_DATA);
    CHECK(pPdhGetDefaultPerfObjectHW(rlog, NULL, def_w, &len) == ERROR_SUCCESS && !wcscmp(def_w, L"Processor"));

    len = 0;
    CHECK((DWORD)pPdhGetDefaultPerfCounterA(NULL, NULL, "Processor", NULL, &len) == PDH_MORE_DATA);
    CHECK(pPdhGetDefaultPerfCounterA(NULL, NULL, "Processor", def_a, &len) == ERROR_SUCCESS
          && !strcmp(def_a, "% Processor Time"));
    len = 0;
    CHECK((DWORD)pPdhGetDefaultPerfCounterW(NULL, NULL, L"System", NULL, &len) == PDH_MORE_DATA);
    CHECK(pPdhGetDefaultPerfCounterW(NULL, NULL, L"System", def_w, &len) == ERROR_SUCCESS
          && !wcscmp(def_w, L"System Up Time"));
    len = 0;
    CHECK((DWORD)pPdhGetDefaultPerfCounterHA(rlog, NULL, "Memory", NULL, &len) == PDH_MORE_DATA);
    CHECK(pPdhGetDefaultPerfCounterHA(rlog, NULL, "Memory", def_a, &len) == ERROR_SUCCESS
          && !strcmp(def_a, "Available MBytes"));
    len = 0;
    CHECK((DWORD)pPdhGetDefaultPerfCounterHW(rlog, NULL, L"Processor", NULL, &len) == PDH_MORE_DATA);
    CHECK(pPdhGetDefaultPerfCounterHW(rlog, NULL, L"Processor", def_w, &len) == ERROR_SUCCESS
          && !wcscmp(def_w, L"% Processor Time"));
    len = 128;
    CHECK((DWORD)pPdhGetDefaultPerfCounterA(NULL, NULL, "NoSuchObject", def_a, &len) == PDH_CSTATUS_NO_OBJECT);
    CHECK((DWORD)pPdhGetDefaultPerfObjectA(NULL, "\\\\remote.invalid", def_a, &len) == PDH_CSTATUS_NO_MACHINE);

    CHECK(pPdhCloseLog(rlog, 0) == ERROR_SUCCESS);
    DeleteFileA(csv_path);

    /* Verify PdhBindInputDataSourceA also rejects bad multi-sz / missing files cleanly. */
    PDH_HLOG bad_src = NULL;
    CHECK((DWORD)pPdhBindInputDataSourceA(&bad_src, "C:\\does_not_exist_pdh.csv\0") == PDH_FILE_NOT_FOUND);

    puts("PASS counters");
    return 0;
}
