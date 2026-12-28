// SQLite 3.54 Win64 virtual table and R*Tree callback ABI. No disk I/O.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, symbol, ...)                                               \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol != NULL)

typedef struct {
    const void *module;
    int refs;
    char *error;
} Table;
typedef struct {
    Table *table;
    int pos;
} Cursor;
typedef int(WINAPI *Constructor)(void *, void *, int, const char *const *, Table **, char **);
typedef struct {
    int version;
    Constructor create, connect;
    int(WINAPI *plan)(Table *, void *);
    int(WINAPI *disconnect)(Table *);
    int(WINAPI *destroy)(Table *);
    int(WINAPI *open)(Table *, Cursor **);
    int(WINAPI *close)(Cursor *);
    int(WINAPI *filter)(Cursor *, int, const char *, int, void **);
    int(WINAPI *next)(Cursor *);
    int(WINAPI *eof)(Cursor *);
    int(WINAPI *column)(Cursor *, void *, int);
    int(WINAPI *rowid)(Cursor *, int64_t *);
    void *unused[7];
} Module;
typedef struct {
    void *context;
    int count;
    double *parameters;
    void *user;
    void(WINAPI *cleanup)(void *);
} Geometry;
typedef int(WINAPI *Predicate)(Geometry *, int, double *, int *);
typedef void(WINAPI *Destroy)(void *);

static Table table;
static Cursor cursor;
static int released, cleaned, disconnected;
static int(WINAPI *declare_table)(void *, const char *);
static int(__cdecl *config)(void *, int, ...);
static void(WINAPI *result)(void *, int64_t);

static int WINAPI connect_table(void *db, void *aux, int argc, const char *const *argv, Table **out,
                                char **err) {
    CHECK(aux == &released && argc == 3 && !strcmp(argv[0], "series") && out && err);
    CHECK(config(db, 1, 1) == 0 && config(db, 2) == 0);
    CHECK(declare_table(db, "CREATE TABLE x(value INTEGER)") == 0);
    *out = &table;
    return 0;
}
static int WINAPI plan(Table *t, void *p) {
    CHECK(t == &table && p);
    return 0;
}
static int WINAPI stop(Table *t) {
    CHECK(t == &table);
    disconnected++;
    return 0;
}
static int WINAPI begin_scan(Table *t, Cursor **out) {
    CHECK(t == &table);
    *out = &cursor;
    return 0;
}
static int WINAPI end_scan(Cursor *c) {
    CHECK(c == &cursor);
    return 0;
}
static int WINAPI filter(Cursor *c, int index, const char *name, int count, void **args) {
    (void)args;
    CHECK(c->table == &table && table.refs == 1 && index == 0 && !name && count == 0);
    c->pos = 1;
    return 0;
}
static int WINAPI advance(Cursor *c) {
    ++c->pos;
    return 0;
}
static int WINAPI done(Cursor *c) {
    return c->pos > 2;
}
static int WINAPI column(Cursor *c, void *ctx, int i) {
    CHECK(i == 0);
    result(ctx, INT64_C(0x100000000) + c->pos);
    return 0;
}
static int WINAPI rowid(Cursor *c, int64_t *out) {
    *out = c->pos;
    return 0;
}
static void WINAPI increment(void *arg) {
    ++*(int *)arg;
}
static int WINAPI contains(Geometry *g, int n, double *a, int *hit) {
    CHECK(n == 2 && g->count == 1 && g->context == &cleaned);
    g->cleanup = increment;
    g->user = g->context;
    *hit = a[0] <= g->parameters[0] && a[1] >= g->parameters[0];
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"winsqlite3.dll");
    CHECK(dll && sizeof(Module) == 160 && sizeof(Geometry) == 40);
    BIND(int, sqlite3_open, const char *, void **);
    BIND(int, sqlite3_create_module_v2, void *, const char *, const Module *, void *, Destroy);
    BIND(int, sqlite3_rtree_geometry_callback, void *, const char *, Predicate, void *);
    BIND(int, sqlite3_exec, void *, const char *, void *, void *, char **);
    BIND(int, sqlite3_prepare_v2, void *, const char *, int, void **, const char **);
    BIND(int, sqlite3_step, void *);
    BIND(int64_t, sqlite3_column_int64, void *, int);
    BIND(int, sqlite3_finalize, void *);
    BIND(int, sqlite3_close_v2, void *);
    declare_table = (void *)GetProcAddress(dll, "sqlite3_declare_vtab");
    config = (void *)GetProcAddress(dll, "sqlite3_vtab_config");
    result = (void *)GetProcAddress(dll, "sqlite3_result_int64");
    CHECK(declare_table && config && result);
    static const Module methods = {1,        connect_table, connect_table, plan, stop,   stop,  begin_scan,
                                   end_scan, filter,        advance,       done, column, rowid, {0}};
    void *db = NULL, *stmt = NULL;
    CHECK(sqlite3_open(":memory:", &db) == 0 && db);
    CHECK(sqlite3_create_module_v2(db, "series", &methods, &released, increment) == 0);
    CHECK(sqlite3_rtree_geometry_callback(db, "contains_point", contains, &cleaned) == 0);
    CHECK(sqlite3_exec(db,
                       "CREATE VIRTUAL TABLE boxes USING rtree(id,lo,hi);"
                       "INSERT INTO boxes VALUES(7,1,2),(8,4,5);",
                       NULL, NULL, NULL) == 0);
    CHECK(sqlite3_prepare_v2(db, "SELECT id FROM boxes WHERE id MATCH contains_point(4.5)", -1, &stmt,
                             NULL) == 0);
    CHECK(sqlite3_step(stmt) == 100 && sqlite3_column_int64(stmt, 0) == 8);
    CHECK(sqlite3_step(stmt) == 101 && sqlite3_finalize(stmt) == 0 && cleaned == 1);
    CHECK(sqlite3_prepare_v2(db, "SELECT rowid,value FROM series", -1, &stmt, NULL) == 0);
    CHECK(sqlite3_step(stmt) == 100 && table.module == &methods && sqlite3_column_int64(stmt, 0) == 1);
    CHECK(sqlite3_column_int64(stmt, 1) == INT64_C(0x100000001));
    CHECK(sqlite3_close_v2(db) == 0 && !released);
    CHECK(sqlite3_step(stmt) == 100 && sqlite3_column_int64(stmt, 1) == INT64_C(0x100000002));
    CHECK(sqlite3_finalize(stmt) == 0 && released == 1 && disconnected == 1);
    CHECK(FreeLibrary(dll));
    puts("PASS winsqlite3_vtab");
    return 0;
}
