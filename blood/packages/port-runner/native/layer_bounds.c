// SPDX-License-Identifier: MIT OR Apache-2.0
// Configure contentsScale, opaque, bounds, and drawableSize on a standalone
// headless CAMetalLayer (MoltenVK reads bounds.size * contentsScale while
// vulkan-metal reads drawableSize). Uses only Apple CoreGraphics + libobjc.
#include <CoreGraphics/CGGeometry.h>
#include <math.h>
#include <objc/message.h>
#include <objc/runtime.h>
#include <stdint.h>

void aspf_runner_set_layer_size(uint64_t layer_raw, double width_px, double height_px) {
    if (layer_raw == 0u || (layer_raw & 7u) != 0u || !isfinite(width_px) || !isfinite(height_px)) {
        return;
    }
    id layer = (id)(uintptr_t)layer_raw;
    Class cls = object_getClass(layer);
    if (cls == Nil) {
        return;
    }
    double w = width_px >= 1.0 ? width_px : 1.0;
    double h = height_px >= 1.0 ? height_px : 1.0;
    SEL sel_scale = sel_registerName("setContentsScale:");
    SEL sel_opaque = sel_registerName("setOpaque:");
    SEL sel_bounds = sel_registerName("setBounds:");
    SEL sel_drawable = sel_registerName("setDrawableSize:");
    if (class_respondsToSelector(cls, sel_scale)) {
        ((void (*)(id, SEL, CGFloat))objc_msgSend)(layer, sel_scale, (CGFloat)1.0);
    }
    if (class_respondsToSelector(cls, sel_opaque)) {
        ((void (*)(id, SEL, BOOL))objc_msgSend)(layer, sel_opaque, (BOOL)1);
    }
    if (class_respondsToSelector(cls, sel_bounds)) {
        CGRect bounds = CGRectMake((CGFloat)0.0, (CGFloat)0.0, (CGFloat)w, (CGFloat)h);
        ((void (*)(id, SEL, CGRect))objc_msgSend)(layer, sel_bounds, bounds);
    }
    if (class_respondsToSelector(cls, sel_drawable)) {
        CGSize drawable = CGSizeMake((CGFloat)w, (CGFloat)h);
        ((void (*)(id, SEL, CGSize))objc_msgSend)(layer, sel_drawable, drawable);
    }
}

extern uint64_t aspf_mtl_event_signaled_value(uint64_t ev_h);

uint64_t aspf_runner_event_signaled_fn_addr(void) {
    return (uint64_t)(uintptr_t)&aspf_mtl_event_signaled_value;
}
