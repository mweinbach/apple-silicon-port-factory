// Offline, read-only DevQuery ABI probe. MinGW lacks devquery.h.
// Layouts adapted from Wine 12.0-rc2 include/devquery.h, devquerydef.h,
// devpropdef.h and devfiltertypes.h. Copyright (C) 2023 Mohamad Al-Jaf,
// 2025 Vibhav Pant and 2010 Maarten Lankhorst. LGPL-2.1-or-later.
#undef _WIN32_WINNT
#include "check.h"
#include <cfgmgr32.h>
#include <devpropdef.h>
#include <stddef.h>

typedef struct {
    DEVPROPKEY key;
    ULONG store;
    PCWSTR locale;
} Comp;
typedef struct {
    Comp key;
    ULONG type, size;
    const void *data;
} Property;
typedef struct {
    ULONG op;
    Property property;
} Filter;
typedef struct {
    ULONG type;
    PCWSTR id;
    ULONG n;
    const Property *props;
} Object;
_Static_assert(sizeof(Comp) == 32 && offsetof(Comp, locale) == 24, "DEVPROPCOMPKEY");
_Static_assert(sizeof(Property) == 48 && offsetof(Property, data) == 40, "DEVPROPERTY");
_Static_assert(sizeof(Filter) == 56 && offsetof(Filter, property) == 8, "DEVPROP_FILTER_EXPRESSION");
_Static_assert(sizeof(Object) == 32 && offsetof(Object, props) == 24, "DEV_OBJECT");

typedef HRESULT(WINAPI *GetObjectsFn)(ULONG, ULONG, ULONG, const Comp *, ULONG, const Filter *, ULONG *,
                                      const Object **);
typedef HRESULT(WINAPI *GetObjectsExFn)(ULONG, ULONG, ULONG, const Comp *, ULONG, const Filter *, ULONG,
                                        const void *, ULONG *, const Object **);
typedef HRESULT(WINAPI *GetObjectPropertiesFn)(ULONG, PCWSTR, ULONG, ULONG, const Comp *, ULONG *,
                                               const Property **);
typedef HRESULT(WINAPI *GetObjectPropertiesExFn)(ULONG, PCWSTR, ULONG, ULONG, const Comp *, ULONG,
                                                 const void *, ULONG *, const Property **);
typedef const Property *(WINAPI *FindPropertyFn)(const DEVPROPKEY *, ULONG, PCWSTR, ULONG, const Property *);
typedef void(WINAPI *FreeObjectsFn)(ULONG, const Object *);
typedef void(WINAPI *FreeObjectPropertiesFn)(ULONG, const Property *);

#define LOAD(fn)                                       \
    fn##Fn fn = (void *)GetProcAddress(cm, "Dev" #fn); \
    CHECK(fn != NULL)

static const GUID display = {0x5b45201d, 0xf2f2, 0x4f3b, {0x85, 0xbb, 0x30, 0xff, 0x1f, 0x95, 0x35, 0x99}};
static const DEVPROPKEY cls = {{0x026e516e, 0xb814, 0x414b, {0x83, 0xcd, 0x85, 0x6d, 0x6f, 0xef, 0x48, 0x22}},
                               4};
static const DEVPROPKEY enabled = {
    {0x026e516e, 0xb814, 0x414b, {0x83, 0xcd, 0x85, 0x6d, 0x6f, 0xef, 0x48, 0x22}}, 3};
static const DEVPROPKEY instance = {
    {0x78c34fc8, 0x104a, 0x4aca, {0x9e, 0xa4, 0x52, 0x4d, 0x52, 0x99, 0x6e, 0x57}}, 256};
static const DEVPROPKEY hardware = {
    {0xa45c254e, 0xdf1c, 0x4efd, {0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0}}, 3};
static const DEVPROPKEY name = {
    {0xb725f130, 0x47ef, 0x101a, {0xa5, 0xf1, 0x02, 0x60, 0x8c, 0x9e, 0xeb, 0xac}}, 10};
static const DEVPROPKEY unknown = {{0x49023422, 1, 2, {3, 4, 5, 6, 7, 8, 9, 10}}, 20};

int main(void) {
    HMODULE cm = LoadLibraryA("cfgmgr32.dll");
    CHECK(cm);
    LOAD(GetObjects);
    LOAD(GetObjectsEx);
    LOAD(GetObjectProperties);
    LOAD(GetObjectPropertiesEx);
    LOAD(FindProperty);
    LOAD(FreeObjects);
    LOAD(FreeObjectProperties);
    const BYTE yes = 0xff;
    const Comp wanted[] = {{instance, 0, NULL}, {unknown, 0, NULL}, {instance, 0, NULL}};
    const Filter filters[] = {{2, {{cls, 0, NULL}, DEVPROP_TYPE_GUID, 16, &display}},
                              {2, {{enabled, 0, NULL}, DEVPROP_TYPE_BOOLEAN, 1, &yes}}};
    ULONG n = 99;
    const Object *list = NULL;
    CHECK(GetObjects(1, 2, 3, wanted, 0, NULL, &n, &list) == E_INVALIDARG && n == 99 && !list);
    CHECK(GetObjectsEx(1, 0, 3, wanted, 2, filters, 0, NULL, &n, &list) == S_OK);
    CHECK(n == 1 && list && list->type == 1 && list->id && list->n == 3);
    const Property *id = FindProperty(&instance, 0, NULL, list->n, list->props);
    CHECK(id == list->props && id->type == DEVPROP_TYPE_STRING && id->size > 2);
    CHECK(!wcscmp(id->data, list->props[2].data));
    WCHAR expected_id[200];
    CHECK(id->size <= sizeof expected_id);
    memcpy(expected_id, id->data, id->size);
    const Property *absent = FindProperty(&unknown, 0, NULL, list->n, list->props);
    CHECK(absent && absent->type == DEVPROP_TYPE_EMPTY && !absent->size && !absent->data);
    CHECK(!FindProperty(&enabled, 0, NULL, list->n, list->props));

    ULONG count = 0;
    const Property *details = NULL;
    CHECK(GetObjectProperties(1, list->id, 2, 0, NULL, &count, &details) == S_OK);
    const Property *guid = FindProperty(&cls, 0, NULL, count, details);
    CHECK(guid && guid->type == DEVPROP_TYPE_GUID && guid->size == 16);
    CHECK(!memcmp(guid->data, &display, 16));
    FreeObjectProperties(count, details);
    const Comp dev[] = {{hardware, 0, NULL}, {name, 0, NULL}};
    CHECK(GetObjectPropertiesEx(3, id->data, 0, 2, dev, 0, NULL, &count, &details) == S_OK);
    CHECK(count == 2);
    FreeObjects(n, list);
    const Property *hw = FindProperty(&hardware, 0, NULL, count, details);
    CHECK(hw && hw->type == DEVPROP_TYPE_STRING_LIST && hw->size > 4 && hw->data);
    const Property *desc = FindProperty(&name, 0, NULL, count, details);
    CHECK(desc && desc->type == DEVPROP_TYPE_STRING && desc->size > 2);
    const Filter contains = {
        0x1000, {{hardware, 0, NULL}, DEVPROP_TYPE_STRING, (ULONG)(2 * (wcslen(hw->data) + 1)), hw->data}};
    CHECK(GetObjects(3, 0, 0, NULL, 1, &contains, &n, &list) == S_OK);
    CHECK(n == 1 && list && list->type == 3 && !list->n && !list->props);
    CHECK(!wcscmp(list->id, expected_id));
    FreeObjectProperties(count, details);
    FreeObjects(n, list);
    const DEVPROPKEY class_name = {
        {0x259abffc, 0x50a7, 0x47ce, {0xaf, 8, 0x68, 0xc9, 0xa7, 0xd7, 0x33, 0x66}}, 3};
    const WCHAR wanted_name[] = L"Display";
    const WCHAR display_class[] = L"{4d36e968-e325-11ce-bfc1-08002be10318}";
    const Filter is_display = {2,
                               {{class_name, 0, NULL}, DEVPROP_TYPE_STRING, sizeof wanted_name, wanted_name}};
    CHECK(GetObjects(7, 2, 0, NULL, 1, &is_display, &n, &list) == S_OK);
    CHECK(n == 1 && list && list->type == 7 && list->id && !_wcsicmp(list->id, display_class));
    desc = FindProperty(&name, 0, NULL, list->n, list->props);
    CHECK(desc && desc->type == DEVPROP_TYPE_STRING && !wcscmp(desc->data, L"Display adapters"));
    CHECK(!FindProperty(&instance, 0, NULL, list->n, list->props));
    FreeObjects(n, list);
    CHECK(GetObjectProperties(7, display_class, 2, 0, NULL, &count, &details) == S_OK);
    const Property *class_label = FindProperty(&class_name, 0, NULL, count, details);
    CHECK(class_label && !wcscmp(class_label->data, wanted_name));
    FreeObjectProperties(count, details);
    CHECK(GetObjectProperties(4, display_class, 2, 0, NULL, &count, &details) ==
          HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
    CHECK(GetObjects(4, 0, 0, NULL, 0, NULL, &n, &list) == S_OK);
    CHECK(n && list);
    for (ULONG i = 0; i < n; ++i) {
        CHECK(list[i].type == 4 && list[i].id && wcslen(list[i].id) == 38);
        CHECK(GetObjectProperties(4, list[i].id, 0, 1, wanted, &count, &details) == S_OK);
        CHECK(count == 1 && details && details->type == DEVPROP_TYPE_EMPTY);
        FreeObjectProperties(count, details);
    }
    FreeObjects(n, list);
    const DEVPROPKEY local = {{0x78c34fc8, 0x104a, 0x4aca, {0x9e, 0xa4, 0x52, 0x4d, 0x52, 0x99, 0x6e, 0x57}},
                              70};
    const DEVPROPKEY connected = {
        {0x78c34fc8, 0x104a, 0x4aca, {0x9e, 0xa4, 0x52, 0x4d, 0x52, 0x99, 0x6e, 0x57}}, 55};
    const Filter local_only = {2, {{local, 0, NULL}, DEVPROP_TYPE_BOOLEAN, 1, &yes}};
    CHECK(GetObjects(2, 2, 0, NULL, 1, &local_only, &n, &list) == S_OK);
    CHECK(n == 1 && list && list->type == 2);
    CHECK(!_wcsicmp(list->id, L"{00000000-0000-0000-ffff-ffffffffffff}"));
    const Property *present = FindProperty(&connected, 0, NULL, list->n, list->props);
    CHECK(present && present->type == DEVPROP_TYPE_BOOLEAN && present->size == 1 &&
          *(BYTE *)present->data == yes);
    CHECK(!FindProperty(&instance, 0, NULL, list->n, list->props));
    CHECK(GetObjectProperties(9, list->id, 2, 0, NULL, &count, &details) == S_OK);
    FreeObjects(n, list);
    hw = FindProperty(&hardware, 0, NULL, count, details);
    CHECK(hw && hw->type == DEVPROP_TYPE_STRING_LIST && hw->size > 4 && !wcsncmp(hw->data, L"PCI\\", 4));
    FreeObjectProperties(count, details);
    puts("setup queries ok");
    puts("PASS setup_queries");
    return 0;
}
