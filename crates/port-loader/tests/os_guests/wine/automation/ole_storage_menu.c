// No desktop surfaces, keyboard injection or system clipboard access.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <ole2.h>

#define LOAD(module, name)                                               \
    __typeof__(&name) p##name = (void *)GetProcAddress((module), #name); \
    CHECK(p##name)

static IOleInPlaceFrame *seen_frame;
static MSG *seen_message;
static WORD seen_command;

static HRESULT WINAPI translate(IOleInPlaceFrame *frame, MSG *msg, WORD command) {
    seen_frame = frame;
    seen_message = msg;
    seen_command = command;
    return E_ABORT;
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(ole && user);
    LOAD(ole, CreateILockBytesOnHGlobal);
    LOAD(ole, StgCreateDocfileOnILockBytes);
    LOAD(ole, StgOpenStorageOnILockBytes);
    LOAD(ole, WriteFmtUserTypeStg);
    LOAD(ole, ReadFmtUserTypeStg);
    LOAD(ole, GetConvertStg);
    LOAD(ole, SetConvertStg);
    LOAD(ole, CoTaskMemFree);
    LOAD(ole, IsAccelerator);
    LOAD(ole, OleTranslateAccelerator);
    LOAD(ole, OleCreateMenuDescriptor);
    LOAD(ole, OleSetMenuDescriptor);
    LOAD(ole, OleDestroyMenuDescriptor);
    LOAD(user, CreateAcceleratorTableW);
    LOAD(user, DestroyAcceleratorTable);
    LOAD(user, CreateMenu);
    LOAD(user, CreatePopupMenu);
    LOAD(user, AppendMenuW);
    LOAD(user, DestroyMenu);
    LOAD(user, CreateWindowExW);
    LOAD(user, DestroyWindow);
    LOAD(user, SendMessageW);
    LOAD(user, PostMessageW);
    LOAD(user, PeekMessageW);

    const DWORD mode = STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
    ILockBytes *backing = NULL;
    IStorage *storage = NULL;
    CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK && backing);
    CHECK(pStgCreateDocfileOnILockBytes(backing, mode | STGM_CREATE, 0, &storage) == S_OK && storage);
    CHECK(pGetConvertStg(storage) == STG_E_FILENOTFOUND);
    CHECK(pSetConvertStg(storage, TRUE) == S_OK);
    CHECK(pGetConvertStg(storage) == S_OK);
    CHECK(pSetConvertStg(storage, FALSE) == S_OK);
    CHECK(pWriteFmtUserTypeStg(storage, CF_UNICODETEXT, L"Embedded object") == S_OK);
    CHECK(IStorage_Commit(storage, STGC_DEFAULT) == S_OK);
    CHECK(IStorage_Release(storage) == 0);
    storage = NULL;
    CHECK(pStgOpenStorageOnILockBytes(backing, NULL, mode, NULL, 0, &storage) == S_OK && storage);
    CHECK(pGetConvertStg(storage) == S_FALSE);
    BYTE odd[14];
    memset(odd, 0xa5, sizeof(odd));
    CHECK(pReadFmtUserTypeStg(storage, (CLIPFORMAT *)(odd + 1), (WCHAR **)(odd + 5)) == S_OK);
    CLIPFORMAT cf;
    WCHAR *name = NULL;
    memcpy(&cf, odd + 1, sizeof(cf));
    memcpy(&name, odd + 5, sizeof(name));
    CHECK(cf == CF_UNICODETEXT && name && !wcscmp(name, L"Embedded object"));
    CHECK(odd[0] == 0xa5 && odd[3] == 0xa5 && odd[4] == 0xa5 && odd[13] == 0xa5);
    pCoTaskMemFree(name);
    CHECK(IStorage_Release(storage) == 0);
    CHECK(ILockBytes_Release(backing) == 0);

    ACCEL accel = {0, 'v', 0x4321};
    HACCEL table = pCreateAcceleratorTableW(&accel, 1);
    CHECK(table);
    MSG msg = {0};
    msg.message = WM_CHAR;
    msg.wParam = 'v';
    WORD command = 0xbeef;
    CHECK(!pIsAccelerator(table, 2, &msg, &command) && command == 0xbeef);
    CHECK(pIsAccelerator(table, 1, &msg, &command) && command == 0x4321);
    IOleInPlaceFrameVtbl vtbl = {0};
    vtbl.TranslateAccelerator = translate;
    IOleInPlaceFrame frame = {&vtbl};
    OLEINPLACEFRAMEINFO info = {sizeof(info), FALSE, NULL, table, 1};
    CHECK(pOleTranslateAccelerator(&frame, &info, &msg) == E_ABORT);
    CHECK(seen_frame == &frame && seen_message == &msg && seen_command == 0x4321);
    msg.wParam = 'u';
    CHECK(pOleTranslateAccelerator(&frame, &info, &msg) == S_FALSE);
    CHECK(pDestroyAcceleratorTable(table));

    HWND host = pCreateWindowExW(0, L"STATIC", L"", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, NULL, NULL);
    HWND active = pCreateWindowExW(0, L"STATIC", L"", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(host && active);
    HMENU root = pCreateMenu();
    HMENU edit = pCreatePopupMenu();
    CHECK(root && edit);
    CHECK(pAppendMenuW(root, MF_POPUP, (UINT_PTR)edit, L"Edit"));
    OLEMENUGROUPWIDTHS widths = {{0, 1, 0, 0, 0, 0}};
    HOLEMENU descriptor = pOleCreateMenuDescriptor(root, &widths);
    CHECK(descriptor);
    CHECK(pOleSetMenuDescriptor(descriptor, host, active, NULL, NULL) == S_OK);
    pSendMessageW(host, WM_INITMENUPOPUP, (WPARAM)edit, 0);
    CHECK(pPostMessageW(host, WM_COMMAND, 33, 0));
    CHECK(pPeekMessageW(&msg, host, WM_COMMAND, WM_COMMAND, PM_REMOVE) && msg.hwnd == active);
    CHECK(pOleSetMenuDescriptor(NULL, host, NULL, NULL, NULL) == S_OK);
    CHECK(pPostMessageW(host, WM_COMMAND, 34, 0));
    CHECK(pPeekMessageW(&msg, host, WM_COMMAND, WM_COMMAND, PM_REMOVE) && msg.hwnd == host);
    CHECK(pOleDestroyMenuDescriptor(descriptor) == S_OK);
    CHECK(pDestroyMenu(root));
    CHECK(pDestroyWindow(active) && pDestroyWindow(host));
    puts("PASS ole_storage_menu");
    return 0;
}
