// No surface or synthesized input. Post two messages to this thread's own queue.
#undef _WIN32_WINNT
#include "check.h"
#include <ole2.h>

#define LOAD(dll, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(dll, #name); \
    CHECK(p##name)

static __typeof__(&GetCapture) capture;
static IDropSource source;
static LONG calls, errors, feedback_count;
static HRESULT WINAPI query(IDropSource *self, BOOL escaped, DWORD keys) {
    (void)keys;
    if (self != &source || !capture() || !escaped)
        ++errors;
    return ++calls == 1 ? S_OK : DRAGDROP_S_CANCEL;
}

static HRESULT WINAPI feedback(IDropSource *self, DWORD effect) {
    if (self != &source || !capture() || effect != DROPEFFECT_NONE)
        ++errors;
    ++feedback_count;
    return S_OK;
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll"), user = LoadLibraryW(L"user32.dll");
    CHECK(ole && user);
    LOAD(ole, OleInitialize);
    LOAD(ole, OleUninitialize);
    LOAD(ole, DoDragDrop);
    LOAD(user, PostMessageW);
    LOAD(user, GetCapture);
    LOAD(user, PostQuitMessage);
    LOAD(user, PeekMessageW);
    capture = pGetCapture;
    IDropSourceVtbl methods = {.QueryContinueDrag = query, .GiveFeedback = feedback};
    source.lpVtbl = &methods;
    IDataObject data = {0};
    DWORD effect = 0xf00d;
    CHECK(SUCCEEDED(pOleInitialize(NULL)));
    CHECK(pDoDragDrop(NULL, &source, 3, &effect) == E_INVALIDARG && effect == 0xf00d);
    CHECK(!capture());
    CHECK(pPostMessageW(NULL, WM_KEYDOWN, VK_ESCAPE, 0));
    CHECK(pPostMessageW(NULL, WM_KEYUP, VK_ESCAPE, 0));
    CHECK(pDoDragDrop(&data, &source, 3, &effect) == DRAGDROP_S_CANCEL);
    CHECK(calls == 2 && errors == 0 && feedback_count >= 1 && !capture());
    CHECK(effect == DROPEFFECT_NONE);
    pPostQuitMessage(23);
    CHECK(pDoDragDrop(&data, &source, 3, &effect) == DRAGDROP_S_CANCEL);
    MSG msg;
    CHECK(pPeekMessageW(&msg, NULL, WM_QUIT, WM_QUIT, PM_REMOVE));
    CHECK(msg.message == WM_QUIT && msg.wParam == 23 && calls == 2 && !capture());
    pOleUninitialize();
    CHECK(FreeLibrary(user));
    CHECK(FreeLibrary(ole));
    puts("PASS ole_dragdrop");
    return 0;
}
