// Static initializers may call back through SQLite's extension API index.
#undef _WIN32_WINNT
#include "check.h"
typedef int (WINAPI *init_fn)(void *, char **, void *const *);
typedef int (WINAPI *extension_fn)(init_fn);
typedef void (WINAPI *reset_fn)(void);
typedef int (WINAPI *open_fn)(const char *, void **);
typedef int (WINAPI *open16_fn)(const WCHAR *, void **);
typedef int (WINAPI *open_v2_fn)(const char *, void **, int, const char *);
typedef int (WINAPI *handle_fn)(void *);
typedef const char *(WINAPI *errmsg_fn)(void *);
typedef int (WINAPI *exec_fn)(void *, const char *, void *, void *, char **);
typedef int (WINAPI *recover_fn)(void);
typedef int (WINAPI *alarm_fn)(void *, void *, int64_t);
typedef int (__cdecl *control_fn)(int, ...);
static int calls, cancelled;
static int WINAPI initialize(void *db, char **message, void *const *api) {
    if (!db || !message || *message || !api || api[63] || !api[16] || !api[55] || !api[67]) return 1;
    if (((handle_fn)api[16])(db) != 5 || ((recover_fn)api[67])() < 3000000) return 1;
    ++calls;
    return ((exec_fn)api[55])(db, "CREATE TABLE init_check(v)", NULL, NULL, NULL);
}
static int WINAPI reject(void *db, char **message, void *const *api) {
    typedef void *(WINAPI *alloc_fn)(int);
    if (!db || !api || !api[68] || !api[195] || !message) return 1;
    *message = ((alloc_fn)api[68])(16);
    if (!*message) return 7;
    strcpy(*message, "rejected");
    cancelled = ((extension_fn)api[195])(reject);
    return 19;
}
#define LOAD(type, local, symbol) type local = (type)(void *)GetProcAddress(lib, "sqlite3_" #symbol); CHECK(local)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("winsqlite3.dll");
    CHECK(lib);
    LOAD(extension_fn, add, auto_extension);
    LOAD(extension_fn, cancel, cancel_auto_extension);
    LOAD(reset_fn, reset, reset_auto_extension);
    LOAD(open_fn, open8, open);
    LOAD(open16_fn, open16, open16);
    LOAD(open_v2_fn, open2, open_v2);
    LOAD(handle_fn, close_db, close);
    LOAD(handle_fn, error, errcode);
    LOAD(errmsg_fn, message, errmsg);
    LOAD(exec_fn, execute, exec);
    LOAD(recover_fn, recover, global_recover);
    LOAD(alarm_fn, alarm, memory_alarm);
    LOAD(control_fn, control, test_control);
    reset();
    CHECK(!recover() && !alarm(NULL, NULL, INT64_MAX));
    CHECK(add(NULL) == 21 && !cancel(NULL));
    CHECK(!add(initialize) && !add(initialize));
    void *db = NULL;
    CHECK(!open8(":memory:", &db) && db && calls == 1);
    CHECK(!execute(db, "INSERT INTO init_check VALUES (91)", NULL, NULL, NULL));
    CHECK(control(23) == 0 && control(22) == 123410);
    CHECK(control(9, NULL) == 21);
    CHECK(!close_db(db));
    CHECK(!open2(":memory:", &db, 6, NULL) && db && calls == 2);
    CHECK(!close_db(db));
    CHECK(cancel(initialize) == 1 && !cancel(initialize));
    CHECK(!add(reject));
    CHECK(open16(L":memory:", &db) == 19 && db && cancelled == 1);
    CHECK(error(db) == 19 && strstr(message(db), "rejected"));
    CHECK(!close_db(db));
    CHECK(!add(initialize));
    reset();
    CHECK(!open8(":memory:", &db) && db && calls == 2);
    CHECK(!close_db(db));
    puts("PASS data_sqlite_extensions");
    return 0;
}
