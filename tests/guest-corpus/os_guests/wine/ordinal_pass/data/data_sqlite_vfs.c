// A process-local memory VFS. The guest provides all file storage and
// methods. No path is handed to the host default VFS.
#undef _WIN32_WINNT
#include "check.h"
typedef struct File File;
typedef struct Vfs {
    int version, file_size, max_path;
    struct Vfs *next;
    const char *name;
    void *context;
    int (WINAPI *open)(struct Vfs *, const char *, File *, int, int *);
    int (WINAPI *remove)(struct Vfs *, const char *, int);
    int (WINAPI *access)(struct Vfs *, const char *, int, int *);
    int (WINAPI *path)(struct Vfs *, const char *, int, char *);
    void *extra[12];
} Vfs;
typedef struct Store { unsigned char data[65536]; int64_t len; } Store;
struct File { void *const *methods; Store *volume; int lock; };
typedef File *(WINAPI *main_fn)(const char *);
static main_fn database_file;
static File *main_file;
static Store db_store, journal;
static int opened, closed, paired;
static int WINAPI close_file(File *file) { file->methods = NULL; ++closed; return 0; }
static int WINAPI read_file(File *file, void *out, int count, int64_t pos) {
    int64_t n = file->volume->len - pos;
    if (n < 0) n = 0;
    if (n > count) n = count;
    if (n) memcpy(out, file->volume->data + pos, n);
    if (n == count) return 0;
    memset((char *)out+n, 0, count-n);
    return 522; // SQLITE_IOERR_SHORT_READ
}
static int WINAPI write_file(File *file, const void *src, int count, int64_t pos) {
    if (pos < 0 || count < 0 || pos > 65536 - count) return 13;
    memcpy(file->volume->data+pos, src, count);
    if (file->volume->len < pos+count) file->volume->len = pos+count;
    return 0;
}
static int WINAPI resize(File *file, int64_t len) {
    if (len < 0 || len > 65536) return 13;
    file->volume->len = len;
    return 0;
}
static int WINAPI sync_file(File *f, int flags) { (void)f; (void)flags; MemoryBarrier(); return 0; }
static int WINAPI file_size(File *file, int64_t *result) { *result = file->volume->len; return 0; }
static int WINAPI lock_file(File *file, int level) { file->lock = level; return 0; }
static int WINAPI reserved(File *file, int *value) { *value = file->lock >= 2; return 0; }
static int WINAPI control(File *file, int op, void *arg) { (void)file; (void)op; (void)arg; return 12; }
static int WINAPI sector(File *file) { (void)file; return 512; }
static int WINAPI capabilities(File *file) { (void)file; return 0; }
static void *const methods[] = {
    (void *)1, close_file, read_file, write_file, resize, sync_file, file_size,
    lock_file, lock_file, reserved, control, sector, capabilities
};
static int WINAPI open_file(Vfs *v, const char *name, File *file, int flags, int *out) {
    (void)v;
    if (flags & 0x100) {
        main_file = file;
        file->volume = &db_store;
    } else if (flags & 0x800) {
        if (database_file(name) == main_file && main_file) ++paired;
        file->volume = &journal;
    } else return 14;
    file->methods = methods;
    if (out) *out = flags;
    ++opened;
    return 0;
}
static int WINAPI remove_file(Vfs *v, const char *name, int sync) { (void)v; (void)name; (void)sync; journal.len = 0; return 0; }
static int WINAPI access_file(Vfs *v, const char *name, int flags, int *out) { (void)v; (void)name; (void)flags; *out = !!journal.len; return 0; }
static int WINAPI full_path(Vfs *v, const char *name, int n, char *out) {
    (void)v;
    if (strlen(name) >= (size_t)n) return 14;
    strcpy(out, name);
    return 0;
}
typedef Vfs *(WINAPI *find_fn)(const char *);
typedef int (WINAPI *register_fn)(Vfs *, int);
typedef int (WINAPI *unregister_fn)(Vfs *);
typedef int (WINAPI *open_fn)(const char *, void **, int, const char *);
typedef int (WINAPI *close_fn)(void *);
typedef int (WINAPI *exec_fn)(void *, const char *, void *, void *, char **);
typedef int (WINAPI *control_fn)(void *, const char *, int, void *);
#define LOAD(type, local, symbol) type local = (type)(void *)GetProcAddress(lib, "sqlite3_" #symbol); CHECK(local)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("winsqlite3.dll");
    CHECK(lib);
    LOAD(find_fn, find, vfs_find);
    LOAD(register_fn, add, vfs_register);
    LOAD(unregister_fn, drop, vfs_unregister);
    LOAD(open_fn, open_db, open_v2);
    LOAD(close_fn, close_db, close);
    LOAD(exec_fn, execute, exec);
    LOAD(control_fn, inspect, file_control);
    LOAD(main_fn, get_main, database_file_object);
    database_file = get_main;
    Vfs *base = find(NULL);
    CHECK(base && base->name && !get_main("guest.db") && !get_main(NULL));
    CHECK(add(NULL, 1) == 21 && find(NULL) == base);
    Vfs custom = *base;
    custom.name = "GuestMemoryFile";
    custom.file_size = sizeof(File);
    custom.max_path = 256;
    custom.open = open_file;
    custom.remove = remove_file;
    custom.path = full_path;
    custom.access = access_file;
    CHECK(!add(&custom, 0) && find(NULL) == base && find(custom.name) == &custom);
    CHECK(!find("guestmemoryfile"));
    CHECK(!add(&custom, 1) && find(NULL) == &custom);
    void *db = NULL;
    CHECK(!open_db("guest.db", &db, 6, custom.name) && db);
    CHECK(drop(&custom) == 5);
    unsigned char out[10];
    memset(out, 0xa7, sizeof(out));
    CHECK(!inspect(db, "main", 27, out+1));
    Vfs *selected;
    memcpy(&selected, out+1, sizeof(selected));
    CHECK(selected == &custom && out[0] == 0xa7 && out[9] == 0xa7);
    File *file = NULL;
    CHECK(!inspect(db, "main", 7, &file) && file && file == main_file);
    CHECK(!execute(db, "PRAGMA journal_mode=DELETE; CREATE TABLE t(v); INSERT INTO t VALUES (42);", NULL, NULL, NULL));
    CHECK(paired > 0 && db_store.len > 0 && !memcmp(db_store.data, "SQLite format 3", 16));
    CHECK(!close_db(db) && opened == closed);
    CHECK(!drop(&custom) && !drop(&custom));
    CHECK(find(NULL) == base && !find(custom.name));
    puts("PASS data_sqlite_vfs");
    return 0;
}
