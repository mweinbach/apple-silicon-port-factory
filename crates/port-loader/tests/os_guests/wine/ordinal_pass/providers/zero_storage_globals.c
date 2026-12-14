#include "check.h"

typedef void *(WINAPI *Accessor)(void);
typedef HRESULT (WINAPI *SetFlags)(DWORD, DWORD);
typedef HRESULT (WINAPI *GetFlags)(DWORD, DWORD *);
typedef BOOL (WINAPI *SetNotify)(HWND);
typedef ULONG (WINAPI *Subscribe)(HWND, int, LONG, UINT, int, const void *);
typedef BOOL (WINAPI *Cancel)(ULONG);
typedef BOOL (WINAPI *GetLists)(HANDLE *, HANDLE *);
typedef BOOL (WINAPI *InitIcons)(BOOL);

#define SLOT(type, name) \
    Accessor get_##name = (Accessor)(void *)GetProcAddress(ws, "Global_WindowsStorage_" #name); \
    CHECK(get_##name); \
    type *name = get_##name(); \
    CHECK(name && get_##name() == name)

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(ws && shell && user);
    SLOT(DWORD, tlsThreadFlags);
    SLOT(DWORD, tlsIconCache);
    SLOT(DWORD, dwThreadBindCtx);
    SLOT(DWORD, tlsChangeClientProxy);
    SLOT(DWORD, iUseLinkPrefix);
    SLOT(DWORD, MaxIcons);
    SLOT(DWORD, esServerMode);
    SLOT(DWORD, lProcessClassCount);
    SLOT(ULONG_PTR, Untyped_pFileClassCacheTable);
    SLOT(ULONG_PTR, Untyped_pFileHanderMap);
    SLOT(SRWLOCK, Untyped_FileClassSRWLock);
    SLOT(CRITICAL_SECTION, csSCN);
    SLOT(CRITICAL_SECTION, csIconCache);
    CHECK(*tlsIconCache == TLS_OUT_OF_INDEXES && *dwThreadBindCtx == TLS_OUT_OF_INDEXES);
    CHECK(*tlsChangeClientProxy == TLS_OUT_OF_INDEXES && *iUseLinkPrefix == ~0u);
    CHECK(*MaxIcons == 500 && !*esServerMode && !*lProcessClassCount);
    CHECK(TryAcquireSRWLockExclusive(Untyped_FileClassSRWLock));
    *Untyped_pFileClassCacheTable = (ULONG_PTR)MaxIcons;
    CHECK(*(ULONG_PTR *)get_Untyped_pFileClassCacheTable() == (ULONG_PTR)MaxIcons);
    CHECK(!*Untyped_pFileHanderMap);
    *Untyped_pFileClassCacheTable = 0;
    ReleaseSRWLockExclusive(Untyped_FileClassSRWLock);
    CHECK(csSCN != csIconCache && TryEnterCriticalSection(csSCN));
    CHECK(TryEnterCriticalSection(csSCN) && csSCN->RecursionCount == 2);
    LeaveCriticalSection(csSCN);
    LeaveCriticalSection(csSCN);
    CHECK(TryEnterCriticalSection(csIconCache));
    LeaveCriticalSection(csIconCache);

    GetFlags read = (GetFlags)(void *)GetProcAddress(ws, "GetThreadFlags");
    SetFlags write = (SetFlags)(void *)GetProcAddress(ws, "SetThreadFlags");
    CHECK(read && write);
    DWORD old = *tlsThreadFlags, value = 42;
    *tlsThreadFlags = ~1u;
    CHECK(read(~0u, &value) == E_FAIL && value == 0);
    CHECK(write(~0u, 3) == E_FAIL);
    *tlsThreadFlags = old;
    CHECK(write(~0u, 0x80000001) == S_OK);
    CHECK(*tlsThreadFlags != TLS_OUT_OF_INDEXES);
    CHECK((INT_PTR)TlsGetValue(*tlsThreadFlags) == (INT_PTR)(LONG)0x80000001);
    CHECK(TlsSetValue(*tlsThreadFlags, (void *)0x55));
    CHECK(read(0xf, &value) == S_OK && value == 5);

    SLOT(HWND, hwndSCN);
    SLOT(DWORD, ulNextID);
    SetNotify set = (SetNotify)(void *)GetProcAddress(user, "SetShellChangeNotifyWindow");
    Subscribe subscribe = (Subscribe)(void *)GetProcAddress(shell, "SHChangeNotifyRegister");
    Cancel cancel = (Cancel)(void *)GetProcAddress(shell, "SHChangeNotifyDeregister");
    HWND window = CreateWindowExW(0, L"STATIC", L"", WS_POPUP, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    CHECK(window && set && subscribe && cancel);
    CHECK(set(window) && *hwndSCN == window);
    struct { void *pidl; BOOL recursive; } watch = { NULL, TRUE };
    *ulNextID = ~0u;
    ULONG id = subscribe(window, 2, 2, WM_APP + 1, 1, &watch);
    CHECK(id && id == *ulNextID && cancel(id) && !cancel(id));
    CHECK(DestroyWindow(window) && !*hwndSCN);

    SLOT(DWORD, iLastSystemColorDepth);
    SLOT(DWORD, dwThreadInitializing);
    SLOT(DWORD, fEndInitialized);
    SLOT(DWORD, fIconCacheIsValid);
    SLOT(DWORD, fIconCacheHasBeenSuccessfullyCreated);
    SLOT(DWORD, fNeedsInitBroadcast);
    SLOT(DWORD, nImageManagerVersion);
    SLOT(HANDLE, Untyped_rgshil);
    SLOT(DWORD, afNotRedirected);
    SLOT(DWORD, iLastSysIcon);
    SLOT(DWORD, ccIcon);
    SLOT(DWORD, lrFlags);
    GetLists lists = (GetLists)(void *)GetProcAddress(shell, "Shell_GetImageLists");
    InitIcons init = (InitIcons)(void *)GetProcAddress(shell, (LPCSTR)660);
    HANDLE large = NULL, small = NULL;
    CHECK(lists && init && lists(&large, &small));
    CHECK(large && small && large == Untyped_rgshil[0] && small == Untyped_rgshil[1]);
    CHECK(*fIconCacheIsValid && *fEndInitialized && *fIconCacheHasBeenSuccessfullyCreated);
    CHECK(*iLastSystemColorDepth == 32 && *iLastSysIcon && *dwThreadInitializing == ~0u);
    CHECK(!*fNeedsInitBroadcast && *ccIcon == 0x21 && !*lrFlags);
    DWORD version = *nImageManagerVersion;
    afNotRedirected[180] = 1;
    CHECK(!init(TRUE) && *nImageManagerVersion == version && afNotRedirected[180]);
    CHECK(init(FALSE) && *nImageManagerVersion == version + 1 && !afNotRedirected[180]);
    CHECK(Untyped_rgshil[0] == large && Untyped_rgshil[1] == small && *fIconCacheIsValid);
    puts("PASS zero_storage_globals");
    return 0;
}
