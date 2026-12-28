// The embedded status source uses a different ITarget link slot in VC10.
#undef _WIN32_WINNT
#include "check.h"

typedef struct Message Message;
typedef struct Source Source;
typedef struct Target Target;
struct Message {
    struct {
        int (*get_id)(Message *);
        Message *(*destroy)(Message *, unsigned);
    } *table;
    int id;
    int padding;
    int phase;
};
struct Source {
    struct {
        void *destroy;
        void (*link)(Source *, Target *);
        void (*unlink)(Source *, Target *);
        void (*unlink_all)(Source *);
        Message *(*accept)(Source *, int, Target *);
        unsigned char (*reserve)(Source *, int, Target *);
        Message *(*consume)(Source *, int, Target *);
        void (*release)(Source *, int, Target *);
        void (*acquire_ref)(Source *, Target *);
        void (*release_ref)(Source *, Target *);
    } *table;
};
struct Target {
    void **table;
    Source *source;
    int id, phase, count, failures;
};

static void connect_source(Target *t, Source *s) {
    t->source = s;
    s->table->acquire_ref(s, t);
}

static void disconnect_source(Target *t, Source *s) {
    if (t->source != s) ++t->failures;
    t->source = NULL;
    s->table->release_ref(s, t);
}

static int offer(Target *t, Message *message, Source *s) {
    if (t->source != s || message->table->get_id(message) != message->id) ++t->failures;
    t->id = message->id;
    t->phase = message->phase;
    t->count++;
    Message *copy = s->table->accept(s, message->id, t);
    if (!copy || copy == message || copy->id == message->id || copy->phase != t->phase) {
        ++t->failures;
        return 3;
    }
    copy->table->destroy(copy, 1);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    const char *libs[] = {"msvcp100.dll", "msvcp110.dll", "msvcp120.dll", "concrt140.dll"};
    for (int i = 0; i < 4; ++i) {
        HMODULE h = LoadLibraryA(libs[i]);
        CHECK(h);
        void *(*ctor)(void *) = (void *)GetProcAddress(h, "??0agent@Concurrency@@QEAA@XZ");
        void (*dtor)(void *) = (void *)GetProcAddress(h, "??1agent@Concurrency@@UEAA@XZ");
        unsigned char (*cancel)(void *) = (void *)GetProcAddress(h, "?cancel@agent@Concurrency@@QEAA_NXZ");
        Source *(*get)(void *) = (void *)GetProcAddress(h, "?status_port@agent@Concurrency@@QEAAPEAV?$ISource@W4agent_status@Concurrency@@@2@XZ");
        CHECK(ctor && dtor && cancel && get);
        unsigned char storage[800];
        memset(storage, 0xcd, sizeof(storage));
        void *object = storage + 1;
        CHECK(ctor(object) == object);
        Source *s = get(object);
        CHECK(s == (Source *)(storage + 9) && s->table && get(object) == s);
        void *slots[7] = {NULL, (void *)offer};
        slots[i ? 4 : 3] = (void *)connect_source;
        slots[i ? 5 : 4] = (void *)disconnect_source;
        Target target = {slots, NULL, -1, -1, 0, 0};
        s->table->link(s, &target);
        CHECK(target.source == s && target.phase == 0 && target.count == 1 && !target.failures);
        int first = target.id;
        CHECK(s->table->reserve(s, first, &target) && !s->table->reserve(s, first, &target));
        CHECK(cancel(object) && target.phase == 4 && target.count == 2 && !target.failures);
        CHECK(!s->table->accept(s, first, &target));
        Message *reserved = s->table->consume(s, first, &target);
        CHECK(reserved && reserved->phase == 0 && reserved->id != first);
        reserved->table->destroy(reserved, 1);
        CHECK(s->table->reserve(s, target.id, &target));
        s->table->release(s, target.id, &target);
        s->table->unlink(s, &target);
        CHECK(!target.source);
        s->table->link(s, &target);
        CHECK(target.source == s && target.count == 3 && !target.failures);
        dtor(object);
        CHECK(!target.source && !target.failures);
        CHECK(storage[0] == 0xcd && storage[799] == 0xcd);
    }
    puts("PASS crt_agent_status");
    return 0;
}
