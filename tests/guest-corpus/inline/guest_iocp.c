
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d, err=%lu)\n", (msg), __LINE__, (unsigned long)GetLastError()); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

typedef struct {
    HANDLE iocp;
    volatile LONG64 sum;
} IocpPool;

static DWORD WINAPI iocp_worker(LPVOID lp) {
    IocpPool *pool = (IocpPool *)lp;
    for (;;) {
        DWORD bytes = 0;
        ULONG_PTR key = 0;
        LPOVERLAPPED ov = NULL;
        if (!GetQueuedCompletionStatus(pool->iocp, &bytes, &key, &ov, 5000)) {
            return 1;
        }
        if (key == 0xFFFFFFFFu) {
            return 0;
        }
        InterlockedAdd64(&pool->sum, (LONG64)bytes + (LONG64)key);
    }
}

int main(void) {
    HANDLE iocp = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 2);
    CHECK(iocp != NULL, "CreateIoCompletionPort");

    /* 1. Empty timeout + PostQueuedCompletionStatus + GetQueuedCompletionStatus */
    DWORD bytes = 0;
    ULONG_PTR key = 0;
    LPOVERLAPPED ov = NULL;
    CHECK(!GetQueuedCompletionStatus(iocp, &bytes, &key, &ov, 25), "empty IOCP times out");
    CHECK(GetLastError() == WAIT_TIMEOUT, "empty IOCP sets WAIT_TIMEOUT");

    OVERLAPPED sentinel_ov;
    memset(&sentinel_ov, 0, sizeof(sentinel_ov));
    CHECK(PostQueuedCompletionStatus(iocp, 123, 0xABCDu, &sentinel_ov), "PostQueuedCompletionStatus");
    CHECK(GetQueuedCompletionStatus(iocp, &bytes, &key, &ov, 2000), "GetQueuedCompletionStatus");
    CHECK(bytes == 123 && key == 0xABCDu && ov == &sentinel_ov, "IOCP packet matches exact fields");
    printf("CORPUS_IOCP: post_get_timeout ok\n");

    /* 2. Multi-worker dispatch */
    IocpPool pool = { iocp, 0 };
    HANDLE w1 = CreateThread(NULL, 0, iocp_worker, &pool, 0, NULL);
    HANDLE w2 = CreateThread(NULL, 0, iocp_worker, &pool, 0, NULL);
    CHECK(w1 && w2, "CreateThread iocp_workers");
    LONG64 expected_sum = 0;
    for (DWORD i = 1; i <= 20; ++i) {
        CHECK(PostQueuedCompletionStatus(iocp, i * 10, (ULONG_PTR)i, NULL), "post job");
        expected_sum += (LONG64)(i * 10) + (LONG64)i;
    }
    CHECK(PostQueuedCompletionStatus(iocp, 0, 0xFFFFFFFFu, NULL), "post quit 1");
    CHECK(PostQueuedCompletionStatus(iocp, 0, 0xFFFFFFFFu, NULL), "post quit 2");
    HANDLE ws[2] = { w1, w2 };
    CHECK(WaitForMultipleObjects(2, ws, TRUE, 5000) == WAIT_OBJECT_0, "join iocp_workers");
    CloseHandle(w1);
    CloseHandle(w2);
    CHECK(pool.sum == expected_sum, "worker pool sum matches");
    printf("CORPUS_IOCP: multi_worker_dispatch ok\n");

    /* 3. GetQueuedCompletionStatusEx batch dequeue */
    for (DWORD i = 0; i < 4; ++i) {
        CHECK(PostQueuedCompletionStatus(iocp, 100 + i, 0x500u + i, NULL), "post batch item");
    }
    OVERLAPPED_ENTRY entries[8];
    ULONG removed = 0;
    CHECK(GetQueuedCompletionStatusEx(iocp, entries, 8, &removed, 2000, FALSE), "GetQueuedCompletionStatusEx");
    CHECK(removed >= 1 && removed <= 4, "batch removed >= 1");
    ULONG total = removed;
    while (total < 4) {
        ULONG more = 0;
        CHECK(GetQueuedCompletionStatusEx(iocp, entries + total, 8 - total, &more, 2000, FALSE), "batch drain");
        total += more;
    }
    CHECK(total == 4, "received all 4 batch entries");
    for (ULONG i = 0; i < 4; ++i) {
        CHECK(entries[i].dwNumberOfBytesTransferred == 100 + i && entries[i].lpCompletionKey == 0x500u + i,
              "batch entry matches");
    }
    printf("CORPUS_IOCP: get_ex_batch ok\n");

    /* 4. Overlapped async file WriteFile + ReadFile bound to IOCP */
    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 32, "GetTempPathW");
    WCHAR fpath[MAX_PATH];
    swprintf(fpath, MAX_PATH, L"%lsiocp_async_test.bin", temp_dir);

    HANDLE hf = CreateFileW(
        fpath,
        GENERIC_READ | GENERIC_WRITE,
        0,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
        NULL
    );
    CHECK(hf != INVALID_HANDLE_VALUE, "CreateFileW FILE_FLAG_OVERLAPPED");
    CHECK(CreateIoCompletionPort(hf, iocp, 0xF11Eu, 0) == iocp, "associate file with IOCP");

    const char payload[] = "IOCP-OVERLAPPED-PAYLOAD-2026!";
    const DWORD plen = (DWORD)(sizeof(payload) - 1);
    OVERLAPPED wov;
    memset(&wov, 0, sizeof(wov));
    DWORD imm_written = 0;
    BOOL wok = WriteFile(hf, payload, plen, &imm_written, &wov);
    CHECK(wok || GetLastError() == ERROR_IO_PENDING, "overlapped WriteFile");
    CHECK(GetQueuedCompletionStatus(iocp, &bytes, &key, &ov, 5000), "IOCP write completion");
    CHECK(bytes == plen && key == 0xF11Eu && ov == &wov, "IOCP write packet exact");

    char readbuf[64];
    memset(readbuf, 0, sizeof(readbuf));
    OVERLAPPED rov;
    memset(&rov, 0, sizeof(rov));
    DWORD imm_read = 0;
    BOOL rok = ReadFile(hf, readbuf, plen, &imm_read, &rov);
    CHECK(rok || GetLastError() == ERROR_IO_PENDING, "overlapped ReadFile");
    CHECK(GetQueuedCompletionStatus(iocp, &bytes, &key, &ov, 5000), "IOCP read completion");
    CHECK(bytes == plen && key == 0xF11Eu && ov == &rov, "IOCP read packet exact");
    CHECK(memcmp(readbuf, payload, plen) == 0, "overlapped readback matches payload");

    CloseHandle(hf);
    DeleteFileW(fpath);
    CloseHandle(iocp);
    printf("CORPUS_IOCP: overlapped_file_io ok\n");
    printf("CORPUS_IOCP: PASS ALL\n");
    fflush(stdout);
    return 0;
}
