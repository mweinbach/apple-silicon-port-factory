#undef _WIN32_WINNT
#include "check.h"

/* Dynamic imports also exercise Win64's two indirect by-value GUIDs and
   MFTRegister's ninth (stack) argument. No device, renderer or media needed. */
typedef struct {
    GUID major, subtype;
} media_pair;
typedef struct {
    void **vt;
} attrs;
typedef HRESULT(WINAPI *set_u32_fn)(attrs *, const GUID *, UINT32);
typedef HRESULT(WINAPI *get_u32_fn)(attrs *, const GUID *, UINT32 *);
typedef ULONG(WINAPI *release_fn)(attrs *);

#define BIND(mod, name, ret, args)                                  \
    ret(WINAPI *p##name) args = (void *)GetProcAddress(mod, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE mf = LoadLibraryW(L"mfplat.dll");
    HMODULE rt = LoadLibraryW(L"rtworkq.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && rt && ole);
    BIND(mf, MFTRegister, HRESULT,
         (GUID, GUID, WCHAR *, UINT32, UINT32, media_pair *, UINT32, media_pair *, attrs *));
    BIND(mf, MFTUnregister, HRESULT, (GUID));
    BIND(mf, MFTGetInfo, HRESULT,
         (GUID, WCHAR **, media_pair **, UINT32 *, media_pair **, UINT32 *, attrs **));
    BIND(mf, MFTEnum, HRESULT, (GUID, UINT32, media_pair *, media_pair *, attrs *, GUID **, UINT32 *));
    BIND(mf, MFCreateAttributes, HRESULT, (attrs **, UINT32));
    BIND(ole, CoTaskMemFree, void, (void *));
    const GUID id = {0xde7f0e11, 0xef76, 0x4071, {0xae, 0x3c, 0xfb, 0xa6, 0x08, 0xbf, 0xf8, 0xeb}};
    const GUID category = {0x2453bc45, 0x4657, 0x4587, {0x9f, 0xb6, 0xe4, 0x2e, 0x1d, 0x81, 0x8e, 0xb1}};
    const GUID property = {0x7caf544a, 0xaf9f, 0x4404, {0xa6, 0x84, 0x57, 0x01, 0xb1, 0xc9, 0x12, 0xe6}};
    media_pair in = {category, id}, out = {category, property};
    WCHAR name[] = L"Runtime MFT test";
    attrs *a = NULL;
    CHECK(pMFCreateAttributes(&a, 1) == S_OK && a);
    CHECK(((set_u32_fn)a->vt[21])(a, &property, 0xf102a993) == S_OK);
    CHECK(pMFTRegister(id, category, name, 0, 1, &in, 1, &out, a) == S_OK);
    CHECK(((release_fn)a->vt[2])(a) == 0);
    GUID *ids = NULL;
    UINT32 n = 99;
    CHECK(pMFTEnum(category, 0, &in, &out, NULL, &ids, &n) == S_OK && n == 1 && ids);
    CHECK(!memcmp(ids, &id, sizeof(id)));
    pCoTaskMemFree(ids);
    CHECK(pMFTEnum(category, 0, &out, &in, NULL, &ids, &n) == S_OK && !ids && !n);
    media_pair *read_in = NULL, *read_out = NULL;
    WCHAR *read_name = NULL;
    UINT32 ni = 0, no = 0, tag = 0;
    a = NULL;
    CHECK(pMFTGetInfo(id, &read_name, &read_in, &ni, &read_out, &no, &a) == S_OK);
    CHECK(a && read_name && !wcscmp(name, read_name));
    CHECK(ni == 1 && no == 1 && read_in && read_out);
    CHECK(!memcmp(&in, read_in, sizeof(in)) && !memcmp(&out, read_out, sizeof(out)));
    CHECK(((get_u32_fn)a->vt[7])(a, &property, &tag) == S_OK && tag == 0xf102a993);
    CHECK(((release_fn)a->vt[2])(a) == 0);
    pCoTaskMemFree(read_in);
    pCoTaskMemFree(read_out);
    pCoTaskMemFree(read_name);
    CHECK(pMFTUnregister(id) == S_OK);
    CHECK(pMFTGetInfo(id, NULL, NULL, NULL, NULL, NULL, NULL) == (HRESULT)0x80070002);

    BIND(mf, MFStartup, HRESULT, (ULONG, DWORD));
    BIND(rt, RtwqShutdown, HRESULT, (void));
    BIND(mf, MFAllocateWorkQueueEx, HRESULT, (UINT32, DWORD *));
    BIND(mf, MFLockSharedWorkQueue, HRESULT, (LPCWSTR, LONG, DWORD *, DWORD *));
    BIND(mf, MFUnlockWorkQueue, HRESULT, (DWORD));
    BIND(rt, RtwqUnlockWorkQueue, HRESULT, (DWORD));
    BIND(rt, RtwqGetWorkQueueMMCSSTaskId, HRESULT, (DWORD, DWORD *));
    CHECK(pMFStartup(0x20070, 1) == S_OK);
    DWORD private_id = 0, shared = 0, again = 0, task_id = 0;
    CHECK(pMFAllocateWorkQueueEx(2, &private_id) == S_OK && private_id & 0xffff0000);
    CHECK(pRtwqGetWorkQueueMMCSSTaskId(private_id, &task_id) == S_OK);
    CHECK(pMFUnlockWorkQueue(private_id) == S_OK);
    CHECK(pRtwqGetWorkQueueMMCSSTaskId(private_id, &task_id) == (HRESULT)0xc00d36ff);
    CHECK(pMFLockSharedWorkQueue(L"", 0, NULL, &shared) == S_OK && shared);
    CHECK(pMFLockSharedWorkQueue(L"", 0, NULL, &again) == S_OK && shared == again);
    CHECK(pRtwqUnlockWorkQueue(again) == S_OK);
    CHECK(pMFUnlockWorkQueue(shared) == S_OK);
    CHECK(pRtwqShutdown() == S_OK);
    CHECK(pMFAllocateWorkQueueEx(0, &private_id) == (HRESULT)0xc00d3e85 && !private_id);
    puts("mfplat transforms and shared queues OK");
    puts("PASS mfplat_queues");
    return 0;
}
