// Exercise the Windows ABI in both directions. The framework, source and
// delegate live in guest code. The view, dispatcher and HWND live in the host.
#include "check.h"

typedef struct {
    void **vt;
    ULONG refs;
} Object;
#define SLOT(o, n, ret, ...) ((ret(WINAPI *)(void *, ##__VA_ARGS__))(*(void ***)(o))[n])
#define RELEASE(o) SLOT(o, 2, ULONG)(o)
#define GET(o, n, v) SLOT(o, n, HRESULT, void **)(o, v)
#define QI(o, i, v) SLOT(o, 0, HRESULT, const GUID *, void **)(o, i, v)
#define HR_CHECK(x)                                                                                          \
    do {                                                                                                     \
        if (!(x)) {                                                                                          \
            fprintf(stderr, "callback failed at %d: %s\n", __LINE__, #x);                                    \
            return E_FAIL;                                                                                   \
        }                                                                                                    \
    } while (0)

static const GUID app_iid = {0x0aacf7a4, 0x5e1d, 0x49df, {0x80, 0x34, 0xfb, 0x6a, 0x68, 0xbc, 0x5e, 0xd1}};
static const GUID static_iid = {0x4d239005, 0x3c2a, 0x41b1, {0x90, 0x22, 0x53, 0x6b, 0xb9, 0xcf, 0x93, 0xb1}};
static const GUID interop_iid = {
    0x45d64a29, 0xa63e, 0x4cb6, {0xb4, 0x98, 0x57, 0x81, 0xd2, 0x98, 0xcb, 0x4f}};
static const GUID launch_iid = {0xfbc93e26, 0xa14a, 0x4b4f, {0x82, 0xb0, 0x33, 0xbe, 0xd9, 0x20, 0xaf, 0x52}};

static void *app, *statics, *view, *window, *dispatcher;
static HWND hwnd;
static INT64 token;
static int step, fail_launch;
static Object source, framework, handler;

static HRESULT WINAPI qi(Object *o, const GUID *iid, void **out) {
    (void)o;
    (void)iid;
    *out = NULL;
    return E_NOINTERFACE;
}
static ULONG WINAPI add(Object *o) { return ++o->refs; }
static ULONG WINAPI release(Object *o) { return --o->refs; }

static HRESULT WINAPI create(Object *o, void **out) {
    HR_CHECK(o == &source && step++ == 0);
    HR_CHECK(FAILED(SLOT(app, 13, HRESULT, void *)(app, &source)));
    add(&framework);
    *out = &framework;
    return S_OK;
}
static HRESULT WINAPI initialize(Object *o, void *v) {
    HR_CHECK(o == &framework && step++ == 1);
    HR_CHECK(GET(app, 12, &view) == S_OK && view == v);
    BYTE main = 0, hosted = 1;
    HR_CHECK(SLOT(v, 9, HRESULT, BYTE *)(v, &main) == S_OK && main);
    HR_CHECK(SLOT(v, 10, HRESULT, BYTE *)(v, &hosted) == S_OK && !hosted);
    HR_CHECK(SLOT(v, 7, HRESULT, void *, INT64 *)(v, &handler, &token) == S_OK);
    HR_CHECK(handler.refs == 2);
    return S_OK;
}
static int events_received;
static Object window_listener;
static HRESULT WINAPI on_input(Object *o, void *sender, void *args) {
    static const GUID handled_iid = {
        0x272b1ef3, 0xc633, 0x4da5, {0xa2, 0x6c, 0xc6, 0xd0, 0xf5, 0x6b, 0x29, 0xda}};
    HR_CHECK(o == &window_listener && sender == window);
    if (events_received == 0) {
        UINT key = 0, status[3] = {0};
        HR_CHECK(args && SLOT(args, 6, HRESULT, UINT *)(args, &key) == S_OK && key == 'A');
        HR_CHECK(SLOT(args, 7, HRESULT, UINT *)(args, status) == S_OK);
        HR_CHECK(status[0] == 3 && status[1] == 0x1e && status[2] == 0x10000);
        void *handled = NULL;
        BYTE flag = 0;
        HR_CHECK(QI(args, &handled_iid, &handled) == S_OK && handled);
        HR_CHECK(SLOT(handled, 6, HRESULT, BYTE *)(handled, &flag) == S_OK && !flag);
        HR_CHECK(SLOT(handled, 7, HRESULT, BYTE)(handled, 1) == S_OK);
        HR_CHECK(SLOT(handled, 6, HRESULT, BYTE *)(handled, &flag) == S_OK && flag);
        RELEASE(handled);
    } else if (events_received == 1) {
        BYTE flag = 0;
        HR_CHECK(args && SLOT(args, 6, HRESULT, BYTE *)(args, &flag) == S_OK && flag);
    } else {
        HR_CHECK(events_received == 2 && !args);
    }
    ++events_received;
    return S_OK;
}

static int factory(HMODULE rt, const wchar_t *name, const GUID *iid, void **out);
static HRESULT window_bindings(void) {
    static const GUID cursor_iid = {
        0xf6359621, 0xa79d, 0x4ed3, {0x8c, 0x32, 0xa9, 0xef, 0x9d, 0x6b, 0x76, 0xa4}};
    static const GUID drag_iid = {
        0x9542fdca, 0xda12, 0x4c1c, {0x8d, 0x06, 0x04, 0x1d, 0xb2, 0x97, 0x33, 0xc3}};
    static const GUID internal_iid = {
        0xc12779d8, 0x85d2, 0x43e5, {0x90, 0x1a, 0x95, 0xdd, 0x4f, 0x8e, 0xcb, 0xa3}};
    HMODULE rt = GetModuleHandleW(L"combase.dll");
    void *f = NULL, *cursor = NULL, *readback = NULL;
    HR_CHECK(factory(rt, L"Windows.UI.Core.CoreCursor", &cursor_iid, &f));
    HR_CHECK(SLOT(f, 6, HRESULT, int, UINT, void **)(f, -1, 0, &cursor) == E_INVALIDARG && !cursor);
    HR_CHECK(SLOT(f, 6, HRESULT, int, UINT, void **)(f, 3, 0, &cursor) == S_OK && cursor);
    HR_CHECK(SLOT(window, 15, HRESULT, void *)(window, cursor) == S_OK);
    HR_CHECK(GET(window, 14, &readback) == S_OK && readback == cursor);
    UINT kind = 0;
    HR_CHECK(SLOT(readback, 7, HRESULT, UINT *)(readback, &kind) == S_OK && kind == 3);
    RELEASE(readback);
    RELEASE(cursor);
    RELEASE(f);
    HR_CHECK(SLOT(window, 15, HRESULT, void *)(window, NULL) == S_OK);
    HR_CHECK(GET(window, 14, &readback) == S_OK && !readback);

    void *manager = NULL;
    HR_CHECK(factory(rt, L"Windows.ApplicationModel.DataTransfer.DragDrop.Core.CoreDragDropManager",
                     &drag_iid, &f));
    HR_CHECK(GET(f, 6, &manager) == S_OK && manager);
    HR_CHECK(GET(f, 6, &readback) == S_OK && readback == manager);
    RELEASE(readback);
    RELEASE(manager);
    RELEASE(f);
    static void *vt[] = {qi, add, release, on_input};
    window_listener = (Object){vt, 1};
    events_received = 0;
    INT64 key, visibility, position;
    void *internal = NULL;
    HR_CHECK(QI(window, &internal_iid, &internal) == S_OK && internal);
    HR_CHECK(SLOT(window, 34, HRESULT, void *, INT64 *)(window, &window_listener, &key) == S_OK);
    HR_CHECK(SLOT(window, 56, HRESULT, void *, INT64 *)(window, &window_listener, &visibility) == S_OK);
    HR_CHECK(SLOT(internal, 19, HRESULT, void *, INT64 *)(internal, &window_listener, &position) == S_OK);
    HR_CHECK(window_listener.refs == 4);
    SendMessageW(hwnd, WM_KEYDOWN, 'A', 0x401e0003);
    SendMessageW(hwnd, WM_SHOWWINDOW, TRUE, 0);
    SendMessageW(hwnd, WM_MOVE, 0, MAKELPARAM(24, 32));
    HR_CHECK(events_received == 3);
    HR_CHECK(SLOT(window, 35, HRESULT, INT64)(window, key) == S_OK);
    HR_CHECK(SLOT(window, 57, HRESULT, INT64)(window, visibility) == S_OK);
    HR_CHECK(SLOT(internal, 20, HRESULT, INT64)(internal, position) == S_OK);
    RELEASE(internal);
    SendMessageW(hwnd, WM_KEYDOWN, 'A', 1);
    HR_CHECK(events_received == 3 && window_listener.refs == 1);
    return S_OK;
}

static HRESULT WINAPI set_window(Object *o, void *w) {
    HR_CHECK(o == &framework && step++ == 2);
    HR_CHECK(GET(view, 6, &window) == S_OK && window == w);
    void *current = NULL, *interop = NULL;
    HR_CHECK(GET(statics, 6, &current) == S_OK && current == w);
    RELEASE(current);
    HR_CHECK(QI(w, &interop_iid, &interop) == S_OK);
    HR_CHECK(SLOT(interop, 3, HRESULT, HWND *)(interop, &hwnd) == S_OK && IsWindow(hwnd));
    RELEASE(interop);
    HR_CHECK(window_bindings() == S_OK);
    float bounds[4];
    HR_CHECK(SLOT(w, 7, HRESULT, float *)(w, bounds) == S_OK && bounds[2] > 0 && bounds[3] > 0);
    HR_CHECK(GET(w, 9, &dispatcher) == S_OK && dispatcher);
    // Unavailable projected properties must return a failure with usable
    // restricted error details and clear the caller's object reference.
    void *properties = w, *info = NULL;
    HRESULT(WINAPI * get_error)(void **) =
        (void *)GetProcAddress(GetModuleHandleW(L"combase.dll"), "GetRestrictedErrorInfo");
    HMODULE ole = LoadLibraryW(L"oleaut32.dll");
    void(WINAPI * free_string)(WCHAR *) = (void *)GetProcAddress(ole, "SysFreeString");
    HR_CHECK(get_error && free_string && GET(w, 8, &properties) == E_NOTIMPL && !properties);
    HR_CHECK(get_error(&info) == S_OK && info);
    WCHAR *desc = NULL, *detail = NULL, *sid = NULL;
    HRESULT reason = S_OK;
    HR_CHECK(SLOT(info, 3, HRESULT, WCHAR **, HRESULT *, WCHAR **, WCHAR **)(info, &desc, &reason, &detail,
                                                                             &sid) == S_OK);
    HR_CHECK(reason == E_NOTIMPL && desc && wcsstr(desc, L"CoreWindow"));
    free_string(desc);
    free_string(detail);
    free_string(sid);
    RELEASE(info);
    FreeLibrary(ole);
    BYTE access = 0;
    HR_CHECK(SLOT(dispatcher, 6, HRESULT, BYTE *)(dispatcher, &access) == S_OK && access);
    return S_OK;
}
static HRESULT WINAPI load(Object *o, void *entry) {
    HR_CHECK(o == &framework && step++ == 3 && !entry);
    return S_OK;
}
static HRESULT WINAPI activated(Object *o, void *sender, void *args) {
    HR_CHECK(o == &handler && sender == view && step++ == 5);
    int kind = -1;
    HR_CHECK(SLOT(args, 6, HRESULT, int *)(args, &kind) == S_OK && kind == 0);
    void *launch = NULL;
    HR_CHECK(QI(args, &launch_iid, &launch) == S_OK);
    RELEASE(launch);
    // Removing the delegate and pumping again inside Invoke must neither
    // deadlock nor deliver the launch twice.
    HR_CHECK(SLOT(view, 8, HRESULT, INT64)(view, token) == S_OK);
    HR_CHECK(SLOT(dispatcher, 7, HRESULT, int)(dispatcher, 1) == S_OK);
    if (fail_launch)
        return E_ABORT;
    HR_CHECK(SLOT(window, 18, HRESULT)(window) == S_OK && IsWindowVisible(hwnd));
    return S_OK;
}
static Object high, normal, idle;
static int task_step;
static HRESULT WINAPI dispatched(Object *o) {
    HR_CHECK(o == (task_step == 0 ? &high : &normal));
    ++task_step;
    return S_OK;
}
static HRESULT WINAPI on_idle(Object *o, void *args) {
    BYTE empty = 0;
    HR_CHECK(o == &idle && task_step == 2 && args);
    HR_CHECK(SLOT(args, 6, HRESULT, BYTE *)(args, &empty) == S_OK && empty);
    ++task_step;
    return S_OK;
}
static HRESULT dispatch_tasks(void) {
    static void *vt[] = {qi, add, release, dispatched};
    static void *idle_vt[] = {qi, add, release, on_idle};
    normal = high = (Object){vt, 1};
    idle = (Object){idle_vt, 1};
    void *actions[3] = {0};
    HR_CHECK(SLOT(dispatcher, 9, HRESULT, void *, void **)(dispatcher, &idle, &actions[0]) == S_OK);
    HR_CHECK(SLOT(dispatcher, 8, HRESULT, int, void *, void **)(dispatcher, 0, &normal, &actions[1]) == S_OK);
    HR_CHECK(SLOT(dispatcher, 8, HRESULT, int, void *, void **)(dispatcher, 1, &high, &actions[2]) == S_OK);
    HR_CHECK(task_step == 0 && normal.refs == 2 && high.refs == 2 && idle.refs == 2);
    HR_CHECK(SLOT(dispatcher, 7, HRESULT, int)(dispatcher, 1) == S_OK && task_step == 1);
    HR_CHECK(SLOT(dispatcher, 7, HRESULT, int)(dispatcher, 3) == S_OK && task_step == 3);
    for (int i = 0; i < 3; ++i) {
        HR_CHECK(SLOT(actions[i], 8, HRESULT)(actions[i]) == S_OK);
        RELEASE(actions[i]);
    }
    HR_CHECK(normal.refs == 1 && high.refs == 1 && idle.refs == 1);
    return S_OK;
}
static DWORD owner;
static void *worker_action;
static HRESULT WINAPI from_worker(Object *o) {
    (void)o;
    PostQuitMessage(0);
    HR_CHECK(GetCurrentThreadId() == owner);
    return E_ACCESSDENIED;
}
static DWORD WINAPI post_work(void *delegate) {
    BYTE access = 1;
    if (SLOT(dispatcher, 6, HRESULT, BYTE *)(dispatcher, &access) == S_OK && !access &&
        SLOT(dispatcher, 8, HRESULT, int, void *, void **)(dispatcher, 0, delegate, &worker_action) == S_OK)
        return 0;
    PostThreadMessageW(owner, WM_QUIT, 0, 0);
    return 1;
}
static int canceled;
static HRESULT WINAPI completed(Object *o, void *action, int status) {
    (void)o;
    HR_CHECK(status == 2 && SLOT(action, 8, HRESULT)(action) == HRESULT_FROM_WIN32(ERROR_CANCELLED));
    // Close must release the queue lock before notifying the guest.
    void *again = action;
    HR_CHECK(FAILED(SLOT(dispatcher, 8, HRESULT, int, void *, void **)(dispatcher, 0, &normal, &again)));
    HR_CHECK(!again);
    ++canceled;
    return S_OK;
}
static HRESULT WINAPI run(Object *o) {
    HR_CHECK(o == &framework && step++ == 4);
    HRESULT hr = SLOT(dispatcher, 7, HRESULT, int)(dispatcher, 1);
    HR_CHECK(step == 6 && handler.refs == 1);
    if (FAILED(hr))
        return hr;
    HR_CHECK(dispatch_tasks() == S_OK);
    // A worker can queue work but only the owning thread should run it.
    // The callback exits ProcessUntilQuit and its HRESULT belongs to the action.
    static void *work_vt[] = {qi, add, release, from_worker};
    Object work = {work_vt, 1};
    owner = GetCurrentThreadId();
    HANDLE worker = CreateThread(NULL, 0, post_work, &work, 0, NULL);
    HR_CHECK(worker);
    HR_CHECK(SLOT(dispatcher, 7, HRESULT, int)(dispatcher, 2) == S_OK);
    HR_CHECK(WaitForSingleObject(worker, 5000) == WAIT_OBJECT_0);
    DWORD code;
    HR_CHECK(GetExitCodeThread(worker, &code) && !code && CloseHandle(worker));
    HR_CHECK(work.refs == 1 && worker_action &&
             SLOT(worker_action, 8, HRESULT)(worker_action) == E_ACCESSDENIED);
    RELEASE(worker_action);
    static void *vt[] = {qi, add, release, completed};
    Object done = {vt, 1};
    void *pending = NULL;
    HR_CHECK(SLOT(dispatcher, 8, HRESULT, int, void *, void **)(dispatcher, 0, &normal, &pending) == S_OK);
    HR_CHECK(SLOT(pending, 6, HRESULT, void *)(pending, &done) == S_OK);
    HR_CHECK(SLOT(window, 19, HRESULT)(window) == S_OK && !IsWindow(hwnd));
    RELEASE(pending);
    HR_CHECK(canceled == 1 && done.refs == 1 && normal.refs == 1 && task_step == 3);
    return S_OK;
}
static HRESULT WINAPI uninitialize(Object *o) {
    HR_CHECK(o == &framework && step++ == 6);
    RELEASE(dispatcher);
    RELEASE(window);
    RELEASE(view);
    return S_OK;
}

typedef HRESULT(WINAPI *CreateString)(const wchar_t *, UINT32, void *, void **);
typedef HRESULT(WINAPI *GetFactory)(void *, const GUID *, void **);
static int factory(HMODULE rt, const wchar_t *name, const GUID *iid, void **out) {
    CreateString create_string = (CreateString)GetProcAddress(rt, "WindowsCreateStringReference");
    GetFactory get = (GetFactory)GetProcAddress(rt, "RoGetActivationFactory");
    UINT64 header[3];
    void *s = NULL;
    return create_string && get && SUCCEEDED(create_string(name, (UINT32)wcslen(name), header, &s)) &&
           SUCCEEDED(get(s, iid, out)) && *out;
}

static int public_calls, final_calls, return_failure;
static Object first, last;

static HRESULT WINAPI on_error(Object *o, void *sender, void *args) {
    void *error = NULL;
    BYTE handled = 1;
    HR_CHECK(!sender && GET(args, 6, &error) == S_OK);
    HR_CHECK(SLOT(error, 6, HRESULT, BYTE *)(error, &handled) == S_OK && !handled);
    HR_CHECK(SLOT(error, 7, HRESULT)(error) == E_ACCESSDENIED);
    HR_CHECK(SLOT(error, 6, HRESULT, BYTE *)(error, &handled) == S_OK && handled);
    RELEASE(error);
    if (o == &first) {
        ++public_calls;
        return return_failure ? E_ACCESSDENIED : S_OK;
    }
    HR_CHECK(o == &last);
    ++final_calls;
    return S_OK;
}

static int error_events(HMODULE rt) {
    static const GUID errors_iid = {
        0xf0e24ab0, 0xdd09, 0x42e1, {0xb0, 0xbc, 0xe0, 0xe1, 0x31, 0xf7, 0x8d, 0x7e}};
    static const GUID private_iid = {
        0x17b0e613, 0x942a, 0x422d, {0x90, 0x4c, 0xf9, 0x0d, 0xc7, 0x1a, 0x7d, 0xae}};
    BOOL(WINAPI * originate)(HRESULT, void *) = (void *)GetProcAddress(rt, "RoOriginateError");
    HRESULT(WINAPI * get)(void **) = (void *)GetProcAddress(rt, "GetRestrictedErrorInfo");
    HRESULT(WINAPI * report)(void *) = (void *)GetProcAddress(rt, "RoReportUnhandledError");
    CHECK(originate && get && report);
    void *vt[] = {qi, add, release, on_error};
    first = (Object){vt, 1};
    last = (Object){vt, 1};
    void *a = NULL, *b = NULL, *info = NULL;
    INT64 x, y;
    CHECK(QI(app, &errors_iid, &a) == S_OK && QI(a, &private_iid, &b) == S_OK);
    CHECK(SLOT(a, 6, HRESULT, void *, INT64 *)(a, &first, &x) == S_OK);
    CHECK(SLOT(b, 11, HRESULT, void *, INT64 *)(b, &last, &y) == S_OK);
    CHECK(originate(E_ACCESSDENIED, NULL) && get(&info) == S_OK && info);
    CHECK(report(info) == S_OK && public_calls == 1 && final_calls == 0);
    return_failure = 1;
    CHECK(report(info) == S_OK && public_calls == 2 && final_calls == 1);
    CHECK(SLOT(b, 12, HRESULT, INT64)(b, y) == S_OK);
    CHECK(SLOT(a, 7, HRESULT, INT64)(a, x) == S_OK);
    CHECK(first.refs == 1 && last.refs == 1);
    CHECK(report(info) == E_ACCESSDENIED);
    void *restored = NULL;
    CHECK(get(&restored) == S_OK && restored == info);
    RELEASE(restored);
    RELEASE(info);
    RELEASE(b);
    RELEASE(a);
    return 0;
}

static int context_apis(HMODULE rt) {
    static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    static const GUID callback_iid = {0x1da, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HRESULT(WINAPI * init)(void *, DWORD) = (void *)GetProcAddress(ole, "CoInitializeEx");
    void(WINAPI * uninit)(void) = (void *)GetProcAddress(ole, "CoUninitialize");
    HRESULT(WINAPI * apt)(int *, int *) = (void *)GetProcAddress(ole, "CoGetApartmentType");
    HRESULT(WINAPI * get)(const GUID *, void **) = (void *)GetProcAddress(ole, "CoGetObjectContext");
    HRESULT(WINAPI * base_get)(const GUID *, void **) = (void *)GetProcAddress(rt, "CoGetObjectContext");
    HRESULT(WINAPI * get_token)(UINT_PTR *) = (void *)GetProcAddress(rt, "CoGetContextToken");
    CHECK(ole && init && uninit && apt && get && base_get && get_token);
    CHECK(init(NULL, 2) == S_OK);
    int kind = -1, qualifier = -1;
    CHECK(apt(&kind, &qualifier) == S_OK && (kind == 0 || kind == 3) && qualifier == 0);
    UINT_PTR value = 0;
    void *identity = NULL, *callback = NULL, *via_callback = NULL;
    CHECK(get_token(&value) == S_OK && value);
    CHECK(get(&unknown_iid, &identity) == S_OK && identity == (void *)value);
    CHECK(base_get(&callback_iid, &callback) == S_OK && callback);
    CHECK(QI(callback, &unknown_iid, &via_callback) == S_OK && identity == via_callback);
    RELEASE(via_callback);
    RELEASE(callback);
    RELEASE(identity);
    CHECK(get(&app_iid, &identity) == E_NOINTERFACE && !identity);
    uninit();
    FreeLibrary(ole);
    return 0;
}

int main(void) {
    void *source_vt[] = {qi, add, release, NULL, NULL, NULL, create};
    void *framework_vt[] = {qi,         add,        release, NULL, NULL,        NULL,
                            initialize, set_window, load,    run,  uninitialize};
    void *handler_vt[] = {qi, add, release, activated};
    source = (Object){source_vt, 1};
    framework = (Object){framework_vt, 1};
    handler = (Object){handler_vt, 1};
    HMODULE rt = LoadLibraryW(L"combase.dll");
    HRESULT(WINAPI * init)(UINT32) = (void *)GetProcAddress(rt, "RoInitialize");
    void(WINAPI * uninit)(void) = (void *)GetProcAddress(rt, "RoUninitialize");
    CHECK(!context_apis(rt));
    CHECK(init && uninit && SUCCEEDED(init(0)));
    CHECK(factory(rt, L"Windows.ApplicationModel.Core.CoreApplication", &app_iid, &app));
    CHECK(factory(rt, L"Windows.UI.Core.CoreWindow", &static_iid, &statics));
    CHECK(error_events(rt) == 0);
    // The error path leaves the window open. The host must tear it down,
    // preserve E_ABORT and allow a subsequent launch to complete.
    for (fail_launch = 1; fail_launch >= 0; --fail_launch) {
        step = 0;
        HRESULT hr = SLOT(app, 13, HRESULT, void *)(app, &source);
        CHECK(hr == (fail_launch ? E_ABORT : S_OK));
        CHECK(step == 7 && !IsWindow(hwnd));
        CHECK(source.refs == 1 && framework.refs == 1 && handler.refs == 1);
        void *absent = app;
        CHECK(GET(statics, 6, &absent) == S_OK && !absent);
        CHECK(FAILED(GET(app, 12, &absent)) && !absent);
    }
    RELEASE(statics);
    RELEASE(app);
    uninit();
    puts("PASS core_view");
    return 0;
}
