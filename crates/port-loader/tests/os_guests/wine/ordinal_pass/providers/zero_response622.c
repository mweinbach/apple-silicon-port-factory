// Isolated Win64 guest test for wer.dll response template download and
// cancellation APIs over a real guest-local HTTP Server API loopback server:
//   - WerpDownloadResponseTemplate(HREPORT, LPCWSTR url, HANDLE output)
//     (Win10 10240 wer.dll RVA 0x7570)
//   - WerpCancelResponseDownload(HREPORT)
//     (Win10 10240 wer.dll RVA 0x7630)
//
// Strictly guest-local: binds http://127.0.0.1:<highport>/test/ via httpapi.dll,
// tests HTTPS policy (HKLM\Software\Microsoft\Windows\Windows Error Reporting\Debug
// DWORD DoNotUseHTTPS=1), HTTP 200 payload delivery, HTTP 404 -> ERROR_BUSY,
// and concurrent worker cancellation with bounded waits and full teardown.
#include "check.h"
#include <stddef.h>
#include <http.h>
#include <werapi.h>

_Static_assert(sizeof(HTTPAPI_VERSION) == 4, "HTTPAPI_VERSION size");
_Static_assert(sizeof(HTTP_DATA_CHUNK) == 32, "HTTP_DATA_CHUNK size");
_Static_assert(offsetof(HTTP_DATA_CHUNK, DataChunkType) == 0, "DataChunkType offset");
_Static_assert(offsetof(HTTP_DATA_CHUNK, FromMemory.pBuffer) == 8, "FromMemory.pBuffer offset");
_Static_assert(offsetof(HTTP_DATA_CHUNK, FromMemory.BufferLength) == 16, "FromMemory.BufferLength offset");
_Static_assert(sizeof(HTTP_REQUEST_V1) == 848, "HTTP_REQUEST_V1 size");
_Static_assert(sizeof(HTTP_REQUEST_V2) == 864, "HTTP_REQUEST_V2 size");
_Static_assert(sizeof(HTTP_REQUEST) == 864, "HTTP_REQUEST size");
_Static_assert(offsetof(HTTP_REQUEST, RequestId) == 16, "HTTP_REQUEST.RequestId offset");
_Static_assert(offsetof(HTTP_REQUEST, CookedUrl) == 64, "HTTP_REQUEST.CookedUrl offset");
_Static_assert(sizeof(HTTP_RESPONSE_V1) == 552, "HTTP_RESPONSE_V1 size");
_Static_assert(sizeof(HTTP_RESPONSE_V2) == 568, "HTTP_RESPONSE_V2 size");
_Static_assert(sizeof(HTTP_RESPONSE) == 568, "HTTP_RESPONSE size");
_Static_assert(offsetof(HTTP_RESPONSE, StatusCode) == 8, "HTTP_RESPONSE.StatusCode offset");
_Static_assert(offsetof(HTTP_RESPONSE, EntityChunkCount) == 536, "HTTP_RESPONSE.EntityChunkCount offset");
_Static_assert(offsetof(HTTP_RESPONSE, pEntityChunks) == 544, "HTTP_RESPONSE.pEntityChunks offset");

typedef HRESULT (WINAPI *PFN_WerReportCreate)(
    PCWSTR pwzEventType,
    WER_REPORT_TYPE repType,
    PWER_REPORT_INFORMATION pReportInformation,
    HREPORT *phReportHandle
);
typedef HRESULT (WINAPI *PFN_WerReportCloseHandle)(HREPORT hReportHandle);
typedef HRESULT (WINAPI *PFN_WerpDownloadResponseTemplate)(
    HREPORT hReport,
    LPCWSTR pwszUrl,
    HANDLE hOutputFile
);
typedef HRESULT (WINAPI *PFN_WerpCancelResponseDownload)(HREPORT hReport);
typedef HRESULT (WINAPI *download_fn)(HREPORT, HANDLE, LPCWSTR, int, DWORD, DWORD, LPCWSTR);

static const WCHAR kWerDebugKey[] =
    L"Software\\Microsoft\\Windows\\Windows Error Reporting\\Debug";
static const WCHAR kDoNotUseHttps[] = L"DoNotUseHTTPS";

static char kTemplateBody[] =
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
    "<WerResponseTemplate id=\"622\">loopback-template-bytes</WerResponseTemplate>\n";
static char kNotFoundBody[] = "missing-template";
static char response[] = "reply\0with binary bytes";

typedef union {
    HTTP_REQUEST req;
    BYTE raw[8192];
} ReqBuffer;

typedef struct {
    HANDLE queue;
    volatile LONG stop;
    HANDLE hCancelReqReceived;
    HANDLE hReleaseHang;
    volatile LONG ok_hits;
    volatile LONG notfound_hits;
    volatile LONG hang_hits;
    volatile LONG unexpected_err;
} ServerCtx;

typedef struct {
    PFN_WerpDownloadResponseTemplate fn_download;
    HREPORT report;
    LPCWSTR url;
    HANDLE file;
    HRESULT hr;
    volatile LONG done;
} DownloadWorkerCtx;

typedef struct {
    PFN_WerpCancelResponseDownload fn_cancel;
    HREPORT report;
    HANDLE hReqReceived;
    HANDLE hAbort;
    HRESULT hr;
    DWORD wait_result;
    volatile LONG called;
} CancelWorkerCtx;

static int req_path_is(const HTTP_REQUEST *req, const char *expected) {
    size_t elen = strlen(expected);
    if (req->pRawUrl != NULL && (size_t)req->RawUrlLength == elen &&
        memcmp(req->pRawUrl, expected, elen) == 0) {
        return 1;
    }
    if (req->CookedUrl.pAbsPath != NULL &&
        (size_t)req->CookedUrl.AbsPathLength == elen * sizeof(WCHAR)) {
        for (size_t i = 0; i < elen; ++i) {
            if (req->CookedUrl.pAbsPath[i] != (WCHAR)(unsigned char)expected[i]) {
                return 0;
            }
        }
        return 1;
    }
    return 0;
}

static ULONG send_single_chunk_response(
    HANDLE queue,
    HTTP_REQUEST_ID req_id,
    USHORT status_code,
    const char *reason,
    const char *content_type,
    char *body,
    ULONG body_len
) {
    HTTP_DATA_CHUNK chunk;
    memset(&chunk, 0, sizeof(chunk));
    chunk.DataChunkType = HttpDataChunkFromMemory;
    chunk.FromMemory.pBuffer = body;
    chunk.FromMemory.BufferLength = body_len;

    HTTP_RESPONSE resp;
    memset(&resp, 0, sizeof(resp));
    resp.Version.MajorVersion = 1;
    resp.Version.MinorVersion = 1;
    resp.StatusCode = status_code;
    resp.pReason = reason;
    resp.ReasonLength = (USHORT)strlen(reason);
    resp.Headers.KnownHeaders[HttpHeaderConnection].pRawValue = "close";
    resp.Headers.KnownHeaders[HttpHeaderConnection].RawValueLength = 5;
    resp.Headers.KnownHeaders[HttpHeaderContentType].pRawValue = content_type;
    resp.Headers.KnownHeaders[HttpHeaderContentType].RawValueLength = (USHORT)strlen(content_type);
    resp.EntityChunkCount = 1;
    resp.pEntityChunks = &chunk;

    ULONG sent = 0;
    return HttpSendHttpResponse(
        queue,
        req_id,
        HTTP_SEND_RESPONSE_FLAG_DISCONNECT,
        &resp,
        NULL,
        &sent,
        NULL,
        0,
        NULL,
        NULL
    );
}

static DWORD WINAPI server_thread_proc(LPVOID param) {
    ServerCtx *ctx = (ServerCtx *)param;
    ReqBuffer req_buf;

    while (InterlockedCompareExchange(&ctx->stop, 0, 0) == 0) {
        ULONG bytes_recvd = 0;
        memset(&req_buf, 0, sizeof(req_buf.req));
        ULONG rc = HttpReceiveHttpRequest(
            ctx->queue,
            HTTP_NULL_ID,
            0,
            &req_buf.req,
            (ULONG)sizeof(req_buf),
            &bytes_recvd,
            NULL
        );
        if (rc != ERROR_SUCCESS) {
            if (InterlockedCompareExchange(&ctx->stop, 0, 0) != 0 ||
                rc == ERROR_OPERATION_ABORTED ||
                rc == ERROR_INVALID_HANDLE) {
                break;
            }
            InterlockedCompareExchange(&ctx->unexpected_err, (LONG)rc, 0);
            break;
        }
        if (InterlockedCompareExchange(&ctx->stop, 0, 0) != 0) {
            (void)HttpCancelHttpRequest(ctx->queue, req_buf.req.RequestId, NULL);
            break;
        }

        if (req_path_is(&req_buf.req, "/test/post") ||
            req_path_is(&req_buf.req, "/test/empty")) {
            char body[128];
            ULONG got = 0;
            static const char expected[] = "SystemManufacturer=Test & Co&SystemProductName=Caf\xc3\xa9";
            int empty = req_path_is(&req_buf.req, "/test/empty");
            if (req_buf.req.Verb != HttpVerbPOST ||
                HttpReceiveRequestEntityBody(ctx->queue, req_buf.req.RequestId, 0,
                    body, sizeof(body), &got, NULL) != ERROR_SUCCESS ||
                got != (empty ? 1 : sizeof(expected)) ||
                memcmp(body, empty ? "" : expected, got) != 0) {
                InterlockedCompareExchange(&ctx->unexpected_err, ERROR_INVALID_DATA, 0);
            }
            ULONG sent = send_single_chunk_response(ctx->queue, req_buf.req.RequestId,
                200, "OK", "application/octet-stream", response, sizeof(response));
            if (sent) InterlockedCompareExchange(&ctx->unexpected_err, (LONG)sent, 0);
        } else if (req_path_is(&req_buf.req, "/test/ok") && req_buf.req.Verb == HttpVerbGET) {
            InterlockedIncrement(&ctx->ok_hits);
            ULONG send_rc = send_single_chunk_response(
                ctx->queue,
                req_buf.req.RequestId,
                200,
                "OK",
                "application/xml",
                kTemplateBody,
                (ULONG)(sizeof(kTemplateBody) - 1)
            );
            if (send_rc != ERROR_SUCCESS) {
                InterlockedCompareExchange(&ctx->unexpected_err, (LONG)send_rc, 0);
            }
        } else if (req_path_is(&req_buf.req, "/test/missing")) {
            InterlockedIncrement(&ctx->notfound_hits);
            ULONG send_rc = send_single_chunk_response(
                ctx->queue,
                req_buf.req.RequestId,
                404,
                "Not Found",
                "text/plain",
                kNotFoundBody,
                (ULONG)(sizeof(kNotFoundBody) - 1)
            );
            if (send_rc != ERROR_SUCCESS) {
                InterlockedCompareExchange(&ctx->unexpected_err, (LONG)send_rc, 0);
            }
        } else if (req_path_is(&req_buf.req, "/test/error") ||
                   req_path_is(&req_buf.req, "/test/redirect")) {
            int redirect = req_path_is(&req_buf.req, "/test/redirect");
            ULONG rc = send_single_chunk_response(ctx->queue, req_buf.req.RequestId,
                redirect ? 302 : 500, redirect ? "Found" : "Internal Server Error",
                "text/plain", kNotFoundBody, sizeof(kNotFoundBody) - 1);
            if (rc) InterlockedCompareExchange(&ctx->unexpected_err, (LONG)rc, 0);
        } else if (req_path_is(&req_buf.req, "/test/hang")) {
            InterlockedIncrement(&ctx->hang_hits);
            SetEvent(ctx->hCancelReqReceived);
            (void)WaitForSingleObject(ctx->hReleaseHang, 10000);
            (void)HttpCancelHttpRequest(ctx->queue, req_buf.req.RequestId, NULL);
        } else {
            (void)send_single_chunk_response(
                ctx->queue,
                req_buf.req.RequestId,
                404,
                "Not Found",
                "text/plain",
                kNotFoundBody,
                (ULONG)(sizeof(kNotFoundBody) - 1)
            );
        }
    }
    return 0;
}

static DWORD WINAPI download_worker_proc(LPVOID param) {
    DownloadWorkerCtx *ctx = (DownloadWorkerCtx *)param;
    ctx->hr = ctx->fn_download(ctx->report, ctx->url, ctx->file);
    InterlockedExchange(&ctx->done, 1);
    return 0;
}

static DWORD WINAPI cancel_worker_proc(LPVOID param) {
    CancelWorkerCtx *ctx = (CancelWorkerCtx *)param;
    HANDLE waits[2];
    waits[0] = ctx->hReqReceived;
    waits[1] = ctx->hAbort;
    DWORD w = WaitForMultipleObjects(2, waits, FALSE, 5000);
    ctx->wait_result = w;
    if (w == WAIT_OBJECT_0) {
        ctx->hr = ctx->fn_cancel(ctx->report);
        InterlockedExchange(&ctx->called, 1);
    }
    return 0;
}

static int make_temp_path(const WCHAR *temp_dir, DWORD pid, const WCHAR *tag, WCHAR *out, size_t cap) {
    size_t dlen = wcslen(temp_dir);
    if (dlen == 0 || dlen >= MAX_PATH) return 0;
    const WCHAR *sep = (temp_dir[dlen - 1] == L'\\' || temp_dir[dlen - 1] == L'/') ? L"" : L"\\";
    int n = swprintf(out, cap, L"%ls%lsw622_%ls_%lu.tmp", temp_dir, sep, tag, (unsigned long)pid);
    return n > 0 && (size_t)n < cap;
}

static int verify_file_contents(HANDLE hFile, const char *expected, DWORD expected_len) {
    LARGE_INTEGER fsz;
    fsz.QuadPart = -1;
    if (!GetFileSizeEx(hFile, &fsz) || fsz.QuadPart != (LONGLONG)expected_len) {
        return 0;
    }
    SetLastError(NO_ERROR);
    if (SetFilePointer(hFile, 0, NULL, FILE_BEGIN) == INVALID_SET_FILE_POINTER &&
        GetLastError() != NO_ERROR) {
        return 0;
    }
    if (expected_len == 0) {
        BYTE probe = 0;
        DWORD got = 1;
        return ReadFile(hFile, &probe, 1, &got, NULL) && got == 0;
    }
    BYTE buf[512];
    if (expected_len >= sizeof(buf)) {
        return 0;
    }
    DWORD got = 0;
    if (!ReadFile(hFile, buf, (DWORD)sizeof(buf), &got, NULL) || got != expected_len) {
        return 0;
    }
    return memcmp(buf, expected, expected_len) == 0;
}

#define EXPECT(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "FAIL: line %d: %s (last error %lu)\n", \
                __LINE__, #expr, (unsigned long)GetLastError()); \
        failed = 1; \
        goto cleanup; \
    } \
} while (0)

int main(void) {
    int failed = 0;

    HMODULE wer = NULL;
    PFN_WerReportCreate p_WerReportCreate = NULL;
    PFN_WerReportCloseHandle p_WerReportCloseHandle = NULL;
    PFN_WerpDownloadResponseTemplate p_WerpDownloadResponseTemplate = NULL;
    PFN_WerpCancelResponseDownload p_WerpCancelResponseDownload = NULL;

    HREPORT report_main = NULL;
    HREPORT report_cancel = NULL;

    int http_inited = 0;
    HANDLE queue = NULL;
    int url_added = 0;
    WCHAR url_prefix[96];
    url_prefix[0] = L'\0';
    unsigned port = 0;

    ServerCtx srv;
    memset(&srv, 0, sizeof(srv));
    DownloadWorkerCtx dl_ctx;
    memset(&dl_ctx, 0, sizeof(dl_ctx));
    CancelWorkerCtx cancel_ctx;
    memset(&cancel_ctx, 0, sizeof(cancel_ctx));
    HANDLE hServerThread = NULL;
    HANDLE hDownloadThread = NULL;
    HANDLE hCancelThread = NULL;
    HANDLE hCancelWorkerAbort = NULL;

    WCHAR url_ok[128];
    WCHAR url_404[128];
    WCHAR url_hang[128];
    url_ok[0] = L'\0';
    url_404[0] = L'\0';
    url_hang[0] = L'\0';

    WCHAR path_ok[MAX_PATH];
    WCHAR path_404[MAX_PATH];
    WCHAR path_cancel[MAX_PATH];
    path_ok[0] = L'\0';
    path_404[0] = L'\0';
    path_cancel[0] = L'\0';
    HANDLE file_ok = INVALID_HANDLE_VALUE;
    HANDLE file_404 = INVALID_HANDLE_VALUE;
    HANDLE file_cancel = INVALID_HANDLE_VALUE;

    int had_prev_reg = 0;
    int reg_modified = 0;
    HKEY sysinfo = NULL;
    static const WCHAR *const fields[] = {L"SystemManufacturer", L"SystemProductName"};
    DWORD saved_type[2], saved_size[2] = {1024, 1024};
    BYTE saved[2][1024];
    int saved_count = 0;
    int existed[2] = {0, 0};
    DWORD prev_reg_type = 0;
    BYTE prev_reg_data[64];
    DWORD prev_reg_cb = (DWORD)sizeof(prev_reg_data);
    memset(prev_reg_data, 0, sizeof(prev_reg_data));

    wer = LoadLibraryW(L"wer.dll");
    EXPECT(wer != NULL && is_port_builtin(wer) && is_port_builtin(GetModuleHandleA("httpapi.dll"))
           && is_port_builtin(GetModuleHandleA("advapi32.dll")));
    download_fn download = (download_fn)(void *)GetProcAddress(wer, "WerpDownloadResponse");
    EXPECT(download);

    p_WerReportCreate = (PFN_WerReportCreate)(void *)GetProcAddress(wer, "WerReportCreate");
    p_WerReportCloseHandle = (PFN_WerReportCloseHandle)(void *)GetProcAddress(wer, "WerReportCloseHandle");
    p_WerpDownloadResponseTemplate =
        (PFN_WerpDownloadResponseTemplate)(void *)GetProcAddress(wer, "WerpDownloadResponseTemplate");
    p_WerpCancelResponseDownload =
        (PFN_WerpCancelResponseDownload)(void *)GetProcAddress(wer, "WerpCancelResponseDownload");
    EXPECT(p_WerReportCreate != NULL);
    EXPECT(p_WerReportCloseHandle != NULL);
    EXPECT(p_WerpDownloadResponseTemplate != NULL);
    EXPECT(p_WerpCancelResponseDownload != NULL);

    // Save any existing DoNotUseHTTPS value before modifying HKLM.
    {
        HKEY hk = NULL;
        if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, kWerDebugKey, 0, KEY_QUERY_VALUE, &hk) == ERROR_SUCCESS) {
            if (RegQueryValueExW(hk, kDoNotUseHttps, NULL, &prev_reg_type, prev_reg_data, &prev_reg_cb) ==
                ERROR_SUCCESS) {
                had_prev_reg = 1;
            }
            RegCloseKey(hk);
        }
    }

    // Create temp guest files (CREATE_ALWAYS, GENERIC_READ | GENERIC_WRITE).
    {
        WCHAR temp_dir[MAX_PATH];
        DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
        DWORD pid = GetCurrentProcessId();
        EXPECT(tlen > 0 && tlen < MAX_PATH - 48);
        EXPECT(make_temp_path(temp_dir, pid, L"ok", path_ok, MAX_PATH));
        EXPECT(make_temp_path(temp_dir, pid, L"404", path_404, MAX_PATH));
        EXPECT(make_temp_path(temp_dir, pid, L"can", path_cancel, MAX_PATH));

        file_ok = CreateFileW(
            path_ok, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        file_404 = CreateFileW(
            path_404, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        file_cancel = CreateFileW(
            path_cancel, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        EXPECT(file_ok != INVALID_HANDLE_VALUE);
        EXPECT(file_404 != INVALID_HANDLE_VALUE);
        EXPECT(file_cancel != INVALID_HANDLE_VALUE);
    }

    // Create live HREPORT handles via WerReportCreate.
    EXPECT(p_WerReportCreate(L"ZeroResponse622", WerReportNonCritical, NULL, &report_main) == S_OK);
    EXPECT(report_main != NULL);
    EXPECT(p_WerReportCreate(L"ZeroResponse622Cancel", WerReportNonCritical, NULL, &report_cancel) == S_OK);
    EXPECT(report_cancel != NULL);

    // Initialize guest-local HTTP Server API and bind http://127.0.0.1:<highport>/test/.
    {
        HTTPAPI_VERSION ver = { 1, 0 };
        EXPECT(HttpInitialize(ver, HTTP_INITIALIZE_SERVER, NULL) == ERROR_SUCCESS);
        http_inited = 1;
        EXPECT(HttpCreateHttpHandle(&queue, 0) == ERROR_SUCCESS);
        EXPECT(queue != NULL);

        unsigned base = 51000u + (unsigned)(GetCurrentProcessId() % 4000u);
        for (unsigned i = 0; i < 64u; ++i) {
            unsigned candidate = 50000u + ((base + i * 13u) % 10000u);
            swprintf(url_prefix, 96, L"http://127.0.0.1:%u/test/", candidate);
            ULONG add_rc = HttpAddUrl(queue, url_prefix, NULL);
            if (add_rc == ERROR_SUCCESS) {
                port = candidate;
                url_added = 1;
                break;
            }
        }
        EXPECT(url_added && port >= 50000u);
    }

    srv.queue = queue;
    srv.hCancelReqReceived = CreateEventW(NULL, TRUE, FALSE, NULL);
    srv.hReleaseHang = CreateEventW(NULL, TRUE, FALSE, NULL);
    hCancelWorkerAbort = CreateEventW(NULL, TRUE, FALSE, NULL);
    EXPECT(srv.hCancelReqReceived != NULL);
    EXPECT(srv.hReleaseHang != NULL);
    EXPECT(hCancelWorkerAbort != NULL);

    hServerThread = CreateThread(NULL, 0, server_thread_proc, &srv, 0, NULL);
    EXPECT(hServerThread != NULL);

    swprintf(url_ok, 128, L"http://127.0.0.1:%u/test/ok", port);
    swprintf(url_404, 128, L"http://127.0.0.1:%u/test/missing", port);
    swprintf(url_hang, 128, L"http://127.0.0.1:%u/test/hang", port);

    // Argument validation checks (Win10 RVA 0x7570 and 0x7630).
    EXPECT(p_WerpDownloadResponseTemplate(NULL, url_ok, file_ok) == E_INVALIDARG);
    EXPECT(p_WerpDownloadResponseTemplate(report_main, NULL, file_ok) == E_INVALIDARG);
    EXPECT(p_WerpDownloadResponseTemplate(report_main, url_ok, NULL) == E_INVALIDARG);
    EXPECT(p_WerpDownloadResponseTemplate((HREPORT)(uintptr_t)0x12345u, url_ok, file_ok) == E_INVALIDARG);
    EXPECT(p_WerpCancelResponseDownload(NULL) == E_INVALIDARG);
    EXPECT(p_WerpCancelResponseDownload((HREPORT)(uintptr_t)0x12345u) == E_INVALIDARG);

    // Ensure HTTP is rejected before DoNotUseHTTPS=1 is set.
    if (had_prev_reg) {
        HKEY hk = NULL;
        if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, kWerDebugKey, 0, KEY_SET_VALUE, &hk) == ERROR_SUCCESS) {
            (void)RegDeleteValueW(hk, kDoNotUseHttps);
            RegCloseKey(hk);
            reg_modified = 1;
        }
    }
    EXPECT(p_WerpDownloadResponseTemplate(report_main, url_ok, file_ok) == E_INVALIDARG);
    EXPECT(InterlockedCompareExchange(&srv.ok_hits, 0, 0) == 0);
    EXPECT(verify_file_contents(file_ok, "", 0));

    // Explicit response URLs use POST and bypass the template-only HTTPS check.
    // Provide only guest-local SystemInformation, and verify the exact body.
    {
        EXPECT(RegCreateKeyExW(HKEY_LOCAL_MACHINE,
            L"SYSTEM\\CurrentControlSet\\Control\\SystemInformation", 0, NULL, 0,
            KEY_QUERY_VALUE | KEY_SET_VALUE, NULL, &sysinfo, NULL) == ERROR_SUCCESS);
        for (int i = 0; i < 2; ++i) {
            LONG rc = RegQueryValueExW(sysinfo, fields[i], NULL, &saved_type[i], saved[i], &saved_size[i]);
            EXPECT(rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND);
            existed[i] = rc == ERROR_SUCCESS;
            ++saved_count;
            if (existed[i]) EXPECT(RegDeleteValueW(sysinfo, fields[i]) == ERROR_SUCCESS);
        }
        WCHAR post_url[128];
        swprintf(post_url, 128, L"http://127.0.0.1:%u/test/empty", port);
        EXPECT(download(report_main, INVALID_HANDLE_VALUE, post_url, 0, 0, 0, NULL) == S_OK);
        static const WCHAR maker[] = L"Test & Co", product[] = L"Caf\x00e9";
        EXPECT(RegSetValueExW(sysinfo, fields[0], 0, REG_SZ,
            (const BYTE *)maker, sizeof(maker)) == ERROR_SUCCESS);
        EXPECT(RegSetValueExW(sysinfo, fields[1], 0, REG_SZ,
            (const BYTE *)product, sizeof(product)) == ERROR_SUCCESS);
        swprintf(post_url, 128, L"http://127.0.0.1:%u/test/post", port);
        EXPECT(download(report_main, file_ok, L"http://example.invalid/test/post",
            0, 0, 0, NULL) == E_NOTIMPL);
        EXPECT(download(report_main, file_ok, post_url, 23, 1, 2, L"ignored") == S_OK);
        EXPECT(verify_file_contents(file_ok, response, sizeof(response)));
        EXPECT(SetFilePointer(file_ok, 0, NULL, FILE_BEGIN) == 0);
    }

    // Set HKLM\Software\Microsoft\Windows\Windows Error Reporting\Debug DWORD DoNotUseHTTPS = 1.
    {
        HKEY hk = NULL;
        DWORD disp = 0;
        DWORD one = 1u;
        EXPECT(RegCreateKeyExW(
            HKEY_LOCAL_MACHINE, kWerDebugKey, 0, NULL, 0,
            KEY_WRITE, NULL, &hk, &disp) == ERROR_SUCCESS);
        reg_modified = 1;
        LONG s_rc = RegSetValueExW(hk, kDoNotUseHttps, 0, REG_DWORD, (const BYTE *)&one, (DWORD)sizeof(one));
        RegCloseKey(hk);
        EXPECT(s_rc == ERROR_SUCCESS);
    }

    // 1. HTTP 200 single memory chunk -> S_OK and exact bytes written to temp guest file.
    {
        HRESULT hr_ok = p_WerpDownloadResponseTemplate(report_main, url_ok, file_ok);
        EXPECT(hr_ok == S_OK);
        EXPECT(InterlockedCompareExchange(&srv.ok_hits, 0, 0) == 1);
        EXPECT(verify_file_contents(file_ok, kTemplateBody, (DWORD)(sizeof(kTemplateBody) - 1)));
    }

    // 2. HTTP 404 -> HRESULT_FROM_WIN32(ERROR_BUSY) and no bytes written.
    {
        HRESULT hr_404 = p_WerpDownloadResponseTemplate(report_main, url_404, file_404);
        EXPECT(hr_404 == HRESULT_FROM_WIN32(ERROR_BUSY));
        EXPECT(InterlockedCompareExchange(&srv.notfound_hits, 0, 0) == 1);
        WCHAR url[128];
        swprintf(url, 128, L"http://127.0.0.1:%u/test/error", port);
        EXPECT(p_WerpDownloadResponseTemplate(report_main, url, file_404) == HRESULT_FROM_WIN32(ERROR_BUSY));
        swprintf(url, 128, L"http://127.0.0.1:%u/test/redirect", port);
        EXPECT(p_WerpDownloadResponseTemplate(report_main, url, file_404) == E_FAIL);
        EXPECT(verify_file_contents(file_404, "", 0));
    }

    // Idle cancel on a live report succeeds.
    EXPECT(p_WerpCancelResponseDownload(report_main) == S_OK);

    // 3. Concurrent cancellation via worker while /test/hang is held open in guest server.
    {
        dl_ctx.fn_download = p_WerpDownloadResponseTemplate;
        dl_ctx.report = report_cancel;
        dl_ctx.url = url_hang;
        dl_ctx.file = file_cancel;
        dl_ctx.hr = S_OK;
        dl_ctx.done = 0;

        cancel_ctx.fn_cancel = p_WerpCancelResponseDownload;
        cancel_ctx.report = report_cancel;
        cancel_ctx.hReqReceived = srv.hCancelReqReceived;
        cancel_ctx.hAbort = hCancelWorkerAbort;
        cancel_ctx.hr = E_FAIL;
        cancel_ctx.wait_result = WAIT_FAILED;
        cancel_ctx.called = 0;

        hCancelThread = CreateThread(NULL, 0, cancel_worker_proc, &cancel_ctx, 0, NULL);
        EXPECT(hCancelThread != NULL);
        hDownloadThread = CreateThread(NULL, 0, download_worker_proc, &dl_ctx, 0, NULL);
        EXPECT(hDownloadThread != NULL);

        DWORD dl_wait = WaitForSingleObject(hDownloadThread, 8000);
        SetEvent(hCancelWorkerAbort);
        SetEvent(srv.hReleaseHang);
        DWORD can_wait = WaitForSingleObject(hCancelThread, 5000);

        if (dl_wait != WAIT_OBJECT_0) {
            InterlockedExchange(&srv.stop, 1);
            (void)HttpShutdownRequestQueue(queue);
            (void)WaitForSingleObject(hDownloadThread, 3000);
        }

        CloseHandle(hDownloadThread);
        hDownloadThread = NULL;
        CloseHandle(hCancelThread);
        hCancelThread = NULL;

        EXPECT(dl_wait == WAIT_OBJECT_0);
        EXPECT(can_wait == WAIT_OBJECT_0);
        EXPECT(InterlockedCompareExchange(&dl_ctx.done, 0, 0) == 1);
        EXPECT(InterlockedCompareExchange(&cancel_ctx.called, 0, 0) == 1);
        EXPECT(cancel_ctx.wait_result == WAIT_OBJECT_0);
        EXPECT(cancel_ctx.hr == S_OK);
        EXPECT(dl_ctx.hr == E_ABORT);
        EXPECT(InterlockedCompareExchange(&srv.hang_hits, 0, 0) == 1);
        EXPECT(verify_file_contents(file_cancel, "", 0));
        // The same report can download again. Preserve file bytes outside
        // the write range, including the suffix past the response.
        char expected[sizeof(kTemplateBody) + 3];
        memset(expected, 'x', sizeof(expected));
        DWORD written = 0;
        EXPECT(WriteFile(file_cancel, expected, sizeof(expected), &written, NULL));
        EXPECT(written == sizeof(expected));
        EXPECT(SetFilePointer(file_cancel, 2, NULL, FILE_BEGIN) == 2);
        EXPECT(p_WerpDownloadResponseTemplate(report_cancel, url_ok, file_cancel) == S_OK);
        memcpy(expected + 2, kTemplateBody, sizeof(kTemplateBody) - 1);
        EXPECT(verify_file_contents(file_cancel, expected, sizeof(expected)));
    }

    EXPECT(InterlockedCompareExchange(&srv.unexpected_err, 0, 0) == 0);

cleanup:
    if (hCancelWorkerAbort != NULL) {
        SetEvent(hCancelWorkerAbort);
    }
    if (srv.hReleaseHang != NULL) {
        SetEvent(srv.hReleaseHang);
    }
    InterlockedExchange(&srv.stop, 1);
    if (queue != NULL) {
        (void)HttpShutdownRequestQueue(queue);
    }
    if (hDownloadThread != NULL) {
        (void)WaitForSingleObject(hDownloadThread, 5000);
        CloseHandle(hDownloadThread);
    }
    if (hCancelThread != NULL) {
        (void)WaitForSingleObject(hCancelThread, 5000);
        CloseHandle(hCancelThread);
    }
    if (hServerThread != NULL) {
        DWORD sw = WaitForSingleObject(hServerThread, 5000);
        CloseHandle(hServerThread);
        if (!failed && sw != WAIT_OBJECT_0) {
            fprintf(stderr, "FAIL: server thread teardown wait returned %lu\n", (unsigned long)sw);
            failed = 1;
        }
    }
    if (url_added && queue != NULL) {
        (void)HttpRemoveUrl(queue, url_prefix);
    }
    if (queue != NULL) {
        ULONG close_rc = HttpCloseRequestQueue(queue);
        if (!failed && close_rc != ERROR_SUCCESS) {
            fprintf(stderr, "FAIL: HttpCloseRequestQueue returned %lu\n", (unsigned long)close_rc);
            failed = 1;
        }
    }
    if (http_inited) {
        ULONG term_rc = HttpTerminate(HTTP_INITIALIZE_SERVER, NULL);
        if (!failed && term_rc != ERROR_SUCCESS) {
            fprintf(stderr, "FAIL: HttpTerminate returned %lu\n", (unsigned long)term_rc);
            failed = 1;
        }
    }
    if (sysinfo) {
        for (int i = 0; i < saved_count; ++i) {
            LONG rc = existed[i]
                ? RegSetValueExW(sysinfo, fields[i], 0, saved_type[i], saved[i], saved_size[i])
                : RegDeleteValueW(sysinfo, fields[i]);
            if (rc != ERROR_SUCCESS && (existed[i] || rc != ERROR_FILE_NOT_FOUND)) failed = 1;
        }
        RegCloseKey(sysinfo);
    }
    if (reg_modified) {
        HKEY hk = NULL;
        if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, kWerDebugKey, 0, KEY_SET_VALUE, &hk) == ERROR_SUCCESS) {
            if (had_prev_reg) {
                (void)RegSetValueExW(hk, kDoNotUseHttps, 0, prev_reg_type, prev_reg_data, prev_reg_cb);
            } else {
                (void)RegDeleteValueW(hk, kDoNotUseHttps);
            }
            RegCloseKey(hk);
        }
    }
    if (report_cancel != NULL && p_WerReportCloseHandle != NULL) {
        (void)p_WerReportCloseHandle(report_cancel);
    }
    if (report_main != NULL && p_WerReportCloseHandle != NULL) {
        (void)p_WerReportCloseHandle(report_main);
    }
    if (file_ok != INVALID_HANDLE_VALUE) {
        CloseHandle(file_ok);
    }
    if (file_404 != INVALID_HANDLE_VALUE) {
        CloseHandle(file_404);
    }
    if (file_cancel != INVALID_HANDLE_VALUE) {
        CloseHandle(file_cancel);
    }
    if (path_ok[0] != L'\0') {
        DeleteFileW(path_ok);
    }
    if (path_404[0] != L'\0') {
        DeleteFileW(path_404);
    }
    if (path_cancel[0] != L'\0') {
        DeleteFileW(path_cancel);
    }
    if (hCancelWorkerAbort != NULL) {
        CloseHandle(hCancelWorkerAbort);
    }
    if (srv.hReleaseHang != NULL) {
        CloseHandle(srv.hReleaseHang);
    }
    if (srv.hCancelReqReceived != NULL) {
        CloseHandle(srv.hCancelReqReceived);
    }
    if (wer != NULL) {
        FreeLibrary(wer);
    }

    if (failed) {
        return 1;
    }
    puts("PASS zero_response622");
    return 0;
}
