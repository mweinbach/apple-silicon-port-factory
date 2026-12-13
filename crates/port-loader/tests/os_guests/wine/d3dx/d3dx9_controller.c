// End-to-end ID3DXAnimationController, frame registration, positional FP slots,
// and an animation handler that re-enters the controller from Win64 code.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>
_Static_assert(sizeof(ID3DXAnimationControllerVtbl) == 42 * 8, "controller ABI");
_Static_assert(offsetof(ID3DXAnimationControllerVtbl, RegisterAnimationOutput) == 7 * 8,
               "output callback slot");
_Static_assert(offsetof(ID3DXAnimationControllerVtbl, KeyTrackSpeed) == 27 * 8, "speed event slot");
_Static_assert(sizeof(ID3DXAnimationCallbackHandlerVtbl) == 8, "no IUnknown slots");
_Static_assert(sizeof(D3DXTRACK_DESC) == 32 && offsetof(D3DXTRACK_DESC, Position) == 16, "track ABI");
_Static_assert(sizeof(D3DXEVENT_DESC) == 40 && offsetof(D3DXEVENT_DESC, Speed) == 32, "event ABI");

struct handler {
    ID3DXAnimationCallbackHandler iface;
    ID3DXAnimationController *controller;
    UINT count;
    UINT track;
    void *data;
    double time;
};
static HRESULT WINAPI callback(ID3DXAnimationCallbackHandler *iface, UINT track, void *data) {
    struct handler *h = (struct handler *)iface;
    h->count++;
    h->track = track;
    h->data = data;
    h->time = h->controller->lpVtbl->GetTime(h->controller);
    return S_OK;
}

int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    __typeof__(&D3DXCreateAnimationController) create =
        (void *)GetProcAddress(lib, "D3DXCreateAnimationController");
    __typeof__(&D3DXCreateKeyframedAnimationSet) keys =
        (void *)GetProcAddress(lib, "D3DXCreateKeyframedAnimationSet");
    __typeof__(&D3DXFrameRegisterNamedMatrices) bind =
        (void *)GetProcAddress(lib, "D3DXFrameRegisterNamedMatrices");
    CHECK(create && keys && bind);
    ID3DXAnimationController *c = (void *)0xdeadbeef;
    CHECK(create(1, 0, 1, 1, &c) == S_OK && c == (void *)0xdeadbeef);
    CHECK(create(1, 2, 3, 4, &c) == S_OK && c);
    ID3DXAnimationControllerVtbl *v = c->lpVtbl;
    CHECK(v->GetMaxNumAnimationOutputs(c) == 1 && v->GetMaxNumAnimationSets(c) == 2);
    CHECK(v->GetMaxNumTracks(c) == 3 && v->GetMaxNumEvents(c) == 4);

    ID3DXKeyframedAnimationSet *set = NULL;
    int data;
    D3DXKEY_CALLBACK cb = {2, &data};
    CHECK(keys("walk", 2.0, D3DXPLAY_LOOP, 1, 1, &cb, &set) == S_OK && set);
    D3DXKEY_VECTOR3 pos[2] = {{0, {0, 2, -3}}, {8, {8, 2, -3}}};
    DWORD index = ~0u;
    CHECK(set->lpVtbl->RegisterAnimationSRTKeys(set, "bone", 0, 0, 2, NULL, NULL, pos, &index) == S_OK);
    D3DXFRAME frame = {0};
    frame.Name = "bone";
    CHECK(bind(&frame, c) == S_OK);
    CHECK(v->RegisterAnimationSet(c, (ID3DXAnimationSet *)set) == S_OK);
    CHECK(v->GetNumAnimationSets(c) == 1);
    ID3DXAnimationSet *base = NULL;
    CHECK(v->GetAnimationSetByName(c, "walk", &base) == S_OK && base == (ID3DXAnimationSet *)set);
    CHECK(v->SetTrackAnimationSet(c, 0, base) == S_OK);
    CHECK(base->lpVtbl->Release(base) == 3);
    CHECK(set->lpVtbl->Release(set) == 2);
    D3DXTRACK_DESC desc = {D3DXPRIORITY_LOW, 1, 1, 0, TRUE};
    CHECK(v->SetTrackDesc(c, 0, &desc) == S_OK);
    CHECK(v->SetTrackWeight(c, 3, 0.5f) == D3DERR_INVALIDCALL);
    CHECK(v->SetPriorityBlend(c, 0.25f) == S_OK && v->GetPriorityBlend(c) == 0.25f);
    D3DXEVENTHANDLE speed = v->KeyTrackSpeed(c, 0, 3.0f, 1.0, 2.0, D3DXTRANSITION_LINEAR);
    D3DXEVENTHANDLE weight = v->KeyTrackWeight(c, 0, 0.25f, 1.0, 2.0, D3DXTRANSITION_EASEINEASEOUT);
    CHECK(speed && weight && speed != weight);
    CHECK(v->GetUpcomingTrackEvent(c, 0, 0) == speed && v->GetUpcomingTrackEvent(c, 0, speed) == weight);
    D3DXEVENT_DESC event = {0};
    CHECK(v->GetEventDesc(c, speed, &event) == S_OK && event.Type == D3DXEVENT_TRACKSPEED);
    CHECK(event.StartTime == 1.0 && event.Duration == 2.0 && event.Speed == 3.0f);

    ID3DXAnimationCallbackHandlerVtbl callbacks = {callback};
    struct handler h = {{&callbacks}, c, 0, 42, NULL, -1};
    CHECK(v->AdvanceTime(c, -0.5, NULL) == D3DERR_INVALIDCALL);
    CHECK(v->AdvanceTime(c, 2.0, &h.iface) == S_OK);
    CHECK(h.count == 1 && h.track == 0 && h.data == &data && h.time == 2.0);
    CHECK(v->GetTrackDesc(c, 0, &desc) == S_OK && desc.Position == 2.5);
    CHECK(desc.Weight == 0.625f && desc.Speed == 2.0f);
    CHECK(frame.TransformationMatrix._11 == 1.0f && frame.TransformationMatrix._41 == 5.0f);
    CHECK(frame.TransformationMatrix._42 == 2.0f && frame.TransformationMatrix._43 == -3.0f);
    CHECK(v->ValidateEvent(c, speed) == S_OK && v->GetCurrentTrackEvent(c, 0, D3DXEVENT_TRACKSPEED) == speed);
    CHECK(v->ResetTime(c) == S_OK && v->GetTime(c) == 0.0);
    CHECK(v->AdvanceTime(c, 1.0, &h.iface) == S_OK);
    CHECK(h.count == 2 && h.time == 1.0 && frame.TransformationMatrix._41 == 2.0f);
    CHECK(v->ValidateEvent(c, speed) == E_FAIL && v->GetTime(c) == 1.0);

    ID3DXAnimationController *copy = NULL;
    CHECK(v->CloneAnimationController(c, 1, 1, 1, 1, &copy) == S_OK && copy);
    CHECK(v->UnregisterAnimationSet(c, (ID3DXAnimationSet *)set) == S_OK);
    CHECK(v->GetNumAnimationSets(c) == 0 && copy->lpVtbl->GetNumAnimationSets(copy) == 1);
    CHECK(v->Release(c) == 0);
    CHECK(copy->lpVtbl->GetTrackAnimationSet(copy, 0, &base) == S_OK && base == (ID3DXAnimationSet *)set);
    CHECK(copy->lpVtbl->Release(copy) == 0 && base->lpVtbl->Release(base) == 0);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_controller");
    return 0;
}
