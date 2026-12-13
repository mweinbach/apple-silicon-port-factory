#undef _WIN32_WINNT
#include "check.h"

/* Win64 RTL_AVL_TABLE has TableContext at +96 and a 32-byte node prefix.
   Odd addresses exercise both directions of the guest callback boundary. */
typedef struct {
    unsigned char slots[7][38];
    unsigned allocated, freed, failed;
} guest_store;
static guest_store *store(void *table) {
    guest_store *s;
    memcpy(&s, (unsigned char *)table + 96, sizeof(s));
    return s;
}
static ULONG WINAPI tree_compare(void *table, void *a, void *b) {
    ULONG x, y;
    (void)table;
    memcpy(&x, a, sizeof(x));
    memcpy(&y, b, sizeof(y));
    return x < y ? 0 : x > y ? 1 : 2;
}
static void *WINAPI tree_allocate(void *table, ULONG bytes) {
    guest_store *s = store(table);
    if (bytes != 36)
        s->failed = 1;
    if (s->failed || s->allocated == 7)
        return NULL;
    return s->slots[s->allocated++] + 1;
}
static void WINAPI tree_free(void *table, void *allocation) {
    guest_store *s = store(table);
    for (unsigned i = 0; i < s->allocated; i++) {
        if (allocation == s->slots[i] + 1 && !(s->freed & (1u << i))) {
            s->freed |= 1u << i;
            return;
        }
    }
    s->failed = 1;
}

typedef void(WINAPI *tree_init_fn)(void *, ULONG(WINAPI *)(void *, void *, void *),
                                   void *(WINAPI *)(void *, ULONG), void(WINAPI *)(void *, void *), void *);
typedef void *(WINAPI *tree_put_fn)(void *, void *, ULONG, BOOLEAN *);
typedef void *(WINAPI *tree_find_fn)(void *, void *);
typedef void *(WINAPI *tree_next_fn)(void *, void **);
typedef BOOLEAN(WINAPI *tree_del_fn)(void *, void *);
typedef ULONG(WINAPI *tree_count_fn)(void *);

typedef struct tree_link {
    struct tree_link *left, *right;
    uintptr_t tagged;
} tree_link;
typedef struct {
    tree_link *root, *min;
} rb_header;
typedef void(WINAPI *tree_rb_put_fn)(rb_header *, tree_link *, BOOLEAN, tree_link *);
typedef void(WINAPI *tree_rb_del_fn)(rb_header *, tree_link *);

#define BIND(var, type, proc)                              \
    type var = (type)(void *)GetProcAddress(ntdll, #proc); \
    CHECK(var)
int main(void) {
    HMODULE ntdll = GetModuleHandleA("ntdll.dll");
    CHECK(ntdll);
    BIND(init, tree_init_fn, RtlInitializeGenericTableAvl);
    BIND(put, tree_put_fn, RtlInsertElementGenericTableAvl);
    BIND(find, tree_find_fn, RtlLookupElementGenericTableAvl);
    BIND(next, tree_next_fn, RtlEnumerateGenericTableWithoutSplayingAvl);
    BIND(del, tree_del_fn, RtlDeleteElementGenericTableAvl);
    BIND(count, tree_count_fn, RtlNumberGenericTableElementsAvl);
    BIND(rb_put, tree_rb_put_fn, RtlRbInsertNodeEx);
    BIND(rb_del, tree_rb_del_fn, RtlRbRemoveNode);

    unsigned char bytes[106];
    guest_store storage = {0};
    memset(bytes, 0xac, sizeof(bytes));
    memset(storage.slots, 0xcc, sizeof(storage.slots));
    void *table = bytes + 1;
    init(table, tree_compare, tree_allocate, tree_free, &storage);
    CHECK(store(table) == &storage && count(table) == 0);
    ULONG keys[] = {3, 1, 2, 5, 7, 6, 4};
    void *data[8] = {0}, *restart = NULL;
    for (ULONG i = 0; i < 7; ++i) {
        BOOLEAN flags[4] = {0, 0xaa, 0xbb, 0xcc};
        void *p = put(table, &keys[i], sizeof(ULONG), flags);
        CHECK(p == storage.slots[i] + 33 && flags[0] == 1);
        CHECK(!memcmp(p, &keys[i], sizeof(ULONG)));
        CHECK(put(table, &keys[i], sizeof(ULONG), flags) == p && !flags[0]);
        CHECK(flags[1] == 0xaa && flags[2] == 0xbb && flags[3] == 0xcc);
        CHECK(count(table) == i + 1);
        data[keys[i]] = p;
    }
    ULONG missed = 8;
    CHECK(!put(table, &missed, sizeof(missed), NULL) && count(table) == 7);
    CHECK(!find(table, &missed) && !del(table, &missed));
    for (ULONG i = 1; i <= 7; ++i) {
        CHECK(find(table, &i) == data[i] && next(table, &restart) == data[i]);
        CHECK(restart == (unsigned char *)data[i] - 32);
    }
    CHECK(!next(table, &restart));
    for (ULONG i = 0; i < 7; ++i) {
        CHECK(find(table, &keys[i]) == data[keys[i]]);
        CHECK(del(table, &keys[i]) && !del(table, &keys[i]));
        CHECK(count(table) == 6 - i);
        CHECK(storage.slots[i][0] == 0xcc && storage.slots[i][37] == 0xcc);
    }
    CHECK(!storage.failed && storage.allocated == 7 && storage.freed == 0x7f);
    CHECK(bytes[0] == 0xac && bytes[105] == 0xac);

    tree_link n[4];
    rb_header h = {0};
    memset(n, 0xcc, sizeof(n));
    rb_put(&h, NULL, 0, n + 2);
    rb_put(&h, n + 2, 0, n);
    rb_put(&h, n, 1, n + 1);
    CHECK(h.root == n + 1 && h.min == n && !h.root->tagged);
    CHECK(h.root->left == n && h.root->right == n + 2);
    CHECK(n->tagged == ((uintptr_t)(n + 1) | 1));
    rb_put(&h, n + 2, 1, n + 3);
    rb_del(&h, n + 1);
    CHECK(h.root == n + 2 && h.root->left == n && h.root->right == n + 3);
    rb_del(&h, n);
    CHECK(h.min == n + 2);
    rb_del(&h, n + 2);
    CHECK(h.min == n + 3 && h.root == n + 3 && !h.root->tagged);
    rb_del(&h, n + 3);
    CHECK(!h.root && !h.min);
    puts("PASS ntdll_balanced");
    return 0;
}
