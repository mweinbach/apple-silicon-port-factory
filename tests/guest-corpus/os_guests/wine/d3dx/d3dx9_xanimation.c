// Animated X hierarchy import, controller playback, namespace and rollback.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>
_Static_assert(sizeof(D3DXFRAME) == 96 && offsetof(D3DXFRAME, TransformationMatrix) == 8, "Win64 frame");
_Static_assert(sizeof(ID3DXAllocateHierarchyVtbl) == 4 * 8, "allocator without IUnknown");
_Static_assert(offsetof(ID3DXAnimationControllerVtbl, AdvanceTime) == 13 * 8, "controller ABI");

static ID3DXAllocateHierarchy allocator;
static D3DXFRAME frame;
static char owner[] = "Root";
static unsigned made, destroyed;
static HRESULT WINAPI make_frame(ID3DXAllocateHierarchy *self, const char *name, D3DXFRAME **out) {
    if (self != &allocator || !name || strcmp(name, owner) || !out || made != destroyed)
        return E_FAIL;
    memset(&frame, 0, sizeof(frame));
    frame.Name = owner;
    *out = &frame;
    made++;
    return S_OK;
}
static HRESULT WINAPI free_frame(ID3DXAllocateHierarchy *self, D3DXFRAME *f) {
    if (self != &allocator || f != &frame || made != destroyed + 1)
        return E_FAIL;
    destroyed++;
    return S_OK;
}

int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    __typeof__(&D3DXLoadMeshHierarchyFromXInMemory) load =
        (void *)GetProcAddress(lib, "D3DXLoadMeshHierarchyFromXInMemory");
    __typeof__(&D3DXFrameDestroy) destroy = (void *)GetProcAddress(lib, "D3DXFrameDestroy");
    CHECK(load && destroy);
    static ID3DXAllocateHierarchyVtbl alloc = {make_frame, NULL, free_frame, NULL};
    static IDirect3DDevice9 device;
    static IDirect3DDevice9Vtbl vt;
    allocator.lpVtbl = &alloc;
    device.lpVtbl = &vt;
    static const char document[] =
        "!xof 0303txt 0032\nFrame Root {} AnimTicksPerSecond { 24; } "
        "AnimationSet Walk { Animation { {Root} AnimationOptions {1;1;} "
        "AnimationKey {2;2;0;3;0.,0.,2.;;, 48;3;16.,8.,2.;;; } } } "
        "AnimationSet Idle { Animation { {Root} AnimationKey {2;1;0;3;4.,3.,2.;;; } } }";
    BYTE slots[18];
    memset(slots, 0xa5, sizeof(slots));
    CHECK(load(document + 1, sizeof(document) - 2, D3DXMESH_MANAGED, &device, &allocator, NULL,
               (D3DXFRAME **)(slots + 1), (ID3DXAnimationController **)(slots + 9)) == S_OK);
    D3DXFRAME *root;
    ID3DXAnimationController *controller;
    memcpy(&root, slots + 1, 8);
    memcpy(&controller, slots + 9, 8);
    CHECK(made == 1 && !destroyed && root == &frame && controller && slots[0] == 0xa5 && slots[17] == 0xa5);
    ID3DXAnimationControllerVtbl *c = controller->lpVtbl;
    CHECK(c->GetNumAnimationSets(controller) == 2 && c->GetMaxNumAnimationOutputs(controller) == 1);
    ID3DXAnimationSet *walk = NULL, *idle = NULL, *track = NULL;
    CHECK(c->GetAnimationSetByName(controller, "Walk", &walk) == S_OK && walk);
    CHECK(c->GetAnimationSet(controller, 1, &idle) == S_OK && idle);
    CHECK(c->GetTrackAnimationSet(controller, 0, &track) == S_OK && track == walk);
    track->lpVtbl->Release(track);
    CHECK(!strcmp(idle->lpVtbl->GetName(idle), "Idle") && walk->lpVtbl->GetPeriod(walk) == 2.);
    CHECK(root->TransformationMatrix._41 == 0. && root->TransformationMatrix._44 == 1.);
    CHECK(c->AdvanceTime(controller, .5, NULL) == S_OK);
    CHECK(root->TransformationMatrix._41 == 4. && root->TransformationMatrix._42 == 2. &&
          root->TransformationMatrix._43 == 2.);
    CHECK(c->AdvanceTime(controller, 2., NULL) == S_OK && root->TransformationMatrix._41 == 16.);
    CHECK(c->SetTrackAnimationSet(controller, 0, idle) == S_OK);
    CHECK(c->AdvanceTime(controller, 0., NULL) == S_OK && root->TransformationMatrix._41 == 4. &&
          root->TransformationMatrix._42 == 3.);
    idle->lpVtbl->Release(idle);
    CHECK(c->Release(controller) == 0);
    CHECK(destroy(root, &allocator) == S_OK && destroyed == made);
    D3DXVECTOR3 scale, offset;
    D3DXQUATERNION rotation;
    CHECK(walk->lpVtbl->GetSRT(walk, 1., 0, &scale, &rotation, &offset) == S_OK);
    CHECK(scale.x == 1. && rotation.w == 1. && offset.x == 8. && offset.y == 4.);
    CHECK(walk->lpVtbl->Release(walk) == 0);
    static const char invalid[] =
        "xof 0303txt 0032\nFrame Root {} AnimTicksPerSecond {0;} "
        "AnimationSet Walk { Animation { {Root} AnimationKey {2;1;0;3;1.,2.,3.;;; } } }";
    memset(slots, 0xa5, sizeof(slots));
    CHECK(load(invalid, sizeof(invalid) - 1, 0, &device, &allocator, NULL, (D3DXFRAME **)(slots + 1),
               (ID3DXAnimationController **)(slots + 9)) == D3DXERR_INVALIDDATA);
    CHECK(made == 2 && destroyed == made);
    for (unsigned i = 0; i < sizeof(slots); i++)
        CHECK(slots[i] == 0xa5);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_xanimation");
    return 0;
}
