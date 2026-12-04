// One compiler invocation per process. Python validates the saved SPIR-V
// with spirv-val before invoking either MSL backend.
#import <Foundation/Foundation.h>
#include "dxil_spirv_c.h"
#define SPV_ENABLE_UTILITY_CODE
#include "spirv_msl.hpp"
#include <memory>
#include <stdexcept>
#include <unordered_map>

static void check(dxil_spv_result r, const char *step) {
    if (r != DXIL_SPV_SUCCESS)
        throw std::runtime_error(std::string(step) + " failed (" + std::to_string(r) + ")");
}

static void save(NSData *data, NSString *file) {
    NSError *error = nil;
    if (!data.length || ![data writeToFile:file options:0 error:&error])
        throw std::runtime_error(error ? error.localizedDescription.UTF8String : "empty compiler output");
}

struct Mapping {
    NSMutableArray<NSDictionary *> *bindings = [NSMutableArray array];
    NSMutableArray<NSDictionary *> *io = [NSMutableArray array];
    // The example upstream CLI can reuse (space, register) for b0/t0/u0/s0.
    // Give each declaration its own binding, including the separate UAV counter.
    bool bind(NSString *kind, const dxil_spv_d3d_binding &src,
              dxil_spv_vulkan_binding &dst, bool counter = false) {
        // A heap reference has no register. Keep the absolute index and bind a
        // typed array over the *whole* logical heap, distinct from table ranges.
        bool heap = src.register_space == UINT32_MAX && src.register_index == UINT32_MAX &&
                    src.range_size == UINT32_MAX;
        NSDictionary *row = @{
            @"class": kind, @"space": @(src.register_space), @"register": @(src.register_index),
            @"count": @(src.range_size), @"kind": @(src.kind), @"alignment": @(src.alignment),
            @"counter": @(counter), @"heap": @(heap)
        };
        NSUInteger index = [bindings indexOfObject:row];
        if (index == NSNotFound) {
            index = bindings.count;
            [bindings addObject:row];
        }
        dst = {};
        dst.binding = unsigned(index);
        dst.bindless.use_heap = heap;
        if (counter)
            dst.descriptor_type = DXIL_SPV_VULKAN_DESCRIPTOR_TYPE_SSBO;
        else if (src.kind == DXIL_SPV_RESOURCE_KIND_RAW_BUFFER ||
                 src.kind == DXIL_SPV_RESOURCE_KIND_STRUCTURED_BUFFER)
            dst.descriptor_type = DXIL_SPV_VULKAN_DESCRIPTOR_TYPE_SSBO_SCALAR_ALIGNED;
        return true;
    }

    static dxil_spv_bool srv(void *ctx, const dxil_spv_d3d_binding *d, dxil_spv_srv_vulkan_binding *v) {
        return static_cast<Mapping *>(ctx)->bind(@"t", *d, v->buffer_binding);
    }
    static dxil_spv_bool cbv(void *ctx, const dxil_spv_d3d_binding *d, dxil_spv_cbv_vulkan_binding *v) {
        return static_cast<Mapping *>(ctx)->bind(@"b", *d, v->vulkan.uniform_binding);
    }
    static dxil_spv_bool sampler(void *ctx, const dxil_spv_d3d_binding *d, dxil_spv_vulkan_binding *v) {
        return static_cast<Mapping *>(ctx)->bind(@"s", *d, *v);
    }
    static dxil_spv_bool uav(void *ctx, const dxil_spv_uav_d3d_binding *d, dxil_spv_uav_vulkan_binding *v) {
        auto &map = *static_cast<Mapping *>(ctx);
        return map.bind(@"u", d->d3d_binding, v->buffer_binding) &&
               (!d->has_counter || map.bind(@"u", d->d3d_binding, v->counter_binding, true));
    }

    static dxil_spv_bool vertex(void *ctx, const dxil_spv_d3d_vertex_input *d,
                                dxil_spv_vulkan_vertex_input *v) {
        v->location = d->start_row; // Same assignment as the upstream default.
        [static_cast<Mapping *>(ctx)->io addObject:@{
            @"direction": @"in", @"semantic": @(d->semantic), @"index": @(d->semantic_index),
            @"location": @(v->location), @"component": @0, @"rows": @(d->rows)
        }];
        return DXIL_SPV_TRUE;
    }

    // Observe the actual packed locations. Do not renumber each half of a pair independently.
    template <bool input>
    static dxil_spv_bool varying(void *ctx, const dxil_spv_d3d_shader_stage_io *d,
                                dxil_spv_vulkan_shader_stage_io *v) {
        [static_cast<Mapping *>(ctx)->io addObject:@{
            @"direction": input ? @"in" : @"out", @"semantic": @(d->semantic),
            @"index": @(d->semantic_index), @"location": @(v->location), @"component": @(v->component),
            @"flags": @(v->flags)
        }];
        return DXIL_SPV_TRUE;
    }
};

static NSDictionary *lower() {
    NSData *data = [NSFileHandle.fileHandleWithStandardInput readDataToEndOfFile];
    dxil_spv_parsed_blob blob = nullptr;
    check(dxil_spv_parse_dxil_blob(data.bytes, data.length, &blob), "parse DXIL");
    std::unique_ptr<dxil_spv_parsed_blob_s, decltype(&dxil_spv_parsed_blob_free)> b(blob, dxil_spv_parsed_blob_free);
    unsigned count = 0;
    check(dxil_spv_parsed_blob_get_num_entry_points(blob, &count), "count entries");
    if (count != 1)
        throw std::runtime_error("expected one shader entry, libraries require linkage");
    const char *entry = nullptr;
    check(dxil_spv_parsed_blob_get_entry_point_name(blob, 0, &entry), "DXIL entry");
    Mapping map;
    dxil_spv_converter c = nullptr;
    check(dxil_spv_create_converter(blob, &c), "create converter");
    std::unique_ptr<dxil_spv_converter_s, decltype(&dxil_spv_converter_free)> owner(c, dxil_spv_converter_free);
    dxil_spv_converter_set_srv_remapper(c, Mapping::srv, &map);
    dxil_spv_converter_set_cbv_remapper(c, Mapping::cbv, &map);
    dxil_spv_converter_set_sampler_remapper(c, Mapping::sampler, &map);
    dxil_spv_converter_set_uav_remapper(c, Mapping::uav, &map);
    dxil_spv_converter_set_vertex_input_remapper(c, Mapping::vertex, &map);
    dxil_spv_converter_set_stage_input_remapper(c, Mapping::varying<true>, &map);
    dxil_spv_converter_set_stage_output_remapper(c, Mapping::varying<false>, &map);

    // Direct slots point at the start of the view. Avoid a Vulkan bindless
    // offsets buffer and vector accesses requiring stronger base alignment.
    dxil_spv_option_ssbo_alignment align = {{DXIL_SPV_OPTION_SSBO_ALIGNMENT}, 4};
    dxil_spv_option_conservative_ssbo_vectorization scalar = {{DXIL_SPV_OPTION_CONSERVATIVE_SSBO_VECTORIZATION}, 1};
    dxil_spv_option_typed_uav_read_without_format typed = {{DXIL_SPV_OPTION_TYPED_UAV_READ_WITHOUT_FORMAT}, 1};
    dxil_spv_option_shader_demote_to_helper demote = {{DXIL_SPV_OPTION_SHADER_DEMOTE_TO_HELPER}, 1};
    for (auto *option : {&align.base, &scalar.base, &typed.base, &demote.base})
        check(dxil_spv_converter_add_option(c, option), "configure DXIL");
    check(dxil_spv_converter_run(c), "DXIL to SPIR-V");
    dxil_spv_compiled_spirv spv = {};
    check(dxil_spv_converter_get_compiled_spirv(c, &spv), "get SPIR-V");
    save([NSData dataWithBytes:spv.data length:spv.size], @"shader.spv");
    NSMutableDictionary *report = [@{@"entry": @(entry), @"bindings": map.bindings, @"io": map.io} mutableCopy];
    if (const char *warnings = dxil_spv_converter_get_analysis_warnings(c))
        report[@"warnings"] = @(warnings);
    if (dxil_spv_parsed_blob_get_shader_stage(blob) == DXIL_SPV_STAGE_COMPUTE) {
        unsigned x, y, z, lo, hi, preferred;
        check(dxil_spv_converter_get_compute_workgroup_dimensions(c, &x, &y, &z), "threadgroup");
        check(dxil_spv_converter_get_compute_wave_size_range(c, &lo, &hi, &preferred), "wave range");
        report[@"threads"] = @[@(x), @(y), @(z)];
        report[@"wave_range"] = @[@(lo), @(hi), @(preferred)];
    }
    return report;
}

// Only the separate masked-target experiment requests this variant. Its caller
// proves that the single RGB target cannot consume any color components. Keep
// all outputs and all side effects, including writes to UAVs and depth.
static void widenMaskedRed(spirv_cross::CompilerMSL &m, const spirv_cross::ShaderResources &resources) {
    bool found = false;
    for (const auto &v : resources.stage_outputs) {
        if (!m.has_decoration(v.id, spv::DecorationLocation) ||
            m.has_decoration(v.id, spv::DecorationComponent) || m.has_decoration(v.id, spv::DecorationIndex))
            throw std::runtime_error("expected unpacked, single-source color outputs");
        unsigned location = m.get_decoration(v.id, spv::DecorationLocation);
        const auto &t = m.get_type(v.type_id);
        if (!t.array.empty() || t.columns != 1 || t.basetype != spirv_cross::SPIRType::Float ||
            t.width != 32 || t.vecsize != (location == 0 ? 1u : 4u))
            throw std::runtime_error("expected float at color 0 and only float4 elsewhere");
        if (location == 0) {
            if (found)
                throw std::runtime_error("duplicate color 0");
            found = true;
        }
        m.set_fragment_output_components(location, location == 0 ? 3 : 4);
    }
    if (!found)
        throw std::runtime_error("missing scalar color 0");
}

static NSDictionary *cross(bool tier2, bool masked) {
    NSData *data = [NSData dataWithContentsOfFile:@"shader.spv"];
    if (!data.length || data.length % 4)
        throw std::runtime_error("missing or truncated SPIR-V");
    spirv_cross::CompilerMSL m(static_cast<const uint32_t *>(data.bytes), data.length / 4);
    auto opts = m.get_msl_options();
    opts.set_msl_version(4, 0);
    opts.texture_buffer_native = true;
    // Keep ordinary slots discrete. Each unsized array becomes its own
    // buffer of resource IDs or pointers and retains its original index.
    if (tier2)
        opts.argument_buffers_tier = spirv_cross::CompilerMSL::Options::ArgumentBuffersTier::Tier2;
    // dxil-spirv already subtracts BaseVertex/BaseInstance. Do not subtract
    // them twice, flip Y, or remap the [0,1] clip depth.
    auto entries = m.get_entry_points_and_stages();
    if (entries.size() != 1)
        throw std::runtime_error("expected one SPIR-V entry");
    auto ep = entries.front();
    auto resources = m.get_shader_resources();
    auto active = m.get_active_interface_variables();
    if (masked) {
        if (ep.execution_model != spv::ExecutionModelFragment)
            throw std::runtime_error("masked output requires a fragment stage");
        widenMaskedRed(m, resources);
        opts.pad_fragment_output_components = true;
    }
    if (!resources.sampled_images.empty() || !resources.push_constant_buffers.empty() ||
        !resources.subpass_inputs.empty() || !resources.atomic_counters.empty() ||
        !resources.shader_record_buffers.empty() || !resources.gl_plain_uniforms.empty() ||
        !resources.tensors.empty())
        throw std::runtime_error("unmapped SPIR-V descriptor category");

    // Metal limits direct read_write textures to eight. A large UAV array
    // must keep read_write access. Give each such array a private argument
    // buffer with one member at id(0). Only the MSL compiler's copy changes
    // descriptor sets. The validated input and logical bindings stay intact.
    std::unordered_map<uint32_t, uint32_t> packed;
    if (tier2) {
        for (const auto &r : resources.storage_images) {
            auto &t = m.get_type(r.type_id);
            if (t.array.size() != 1 || !t.array_size_literal[0] || t.array[0] <= 8)
                continue;
            unsigned set = unsigned(packed.size()) + 1;
            if (set >= spirv_cross::kMaxArgumentBuffers ||
                m.get_decoration(r.id, spv::DecorationDescriptorSet) != 0)
                throw std::runtime_error("cannot assign private storage image set");
            opts.argument_buffers = true;
            m.add_discrete_descriptor_set(0);
            m.set_decoration(r.id, spv::DecorationDescriptorSet, set);
            spirv_cross::MSLResourceBinding bind = {};
            bind.stage = ep.execution_model;
            bind.desc_set = set;
            bind.binding = spirv_cross::kArgumentBufferBinding;
            bind.msl_buffer = set - 1;
            m.add_msl_resource_binding(bind);
            packed.emplace(r.id, bind.msl_buffer);
        }
    }
    m.set_msl_options(opts);
    NSMutableArray *caps = [NSMutableArray array];
    for (auto cap : m.get_declared_capabilities())
        [caps addObject:@(spv::CapabilityToString(cap))];
    auto source = m.compile();
    auto entry = m.get_cleansed_entry_point_name(ep.name, ep.execution_model);
    NSMutableArray *slots = [NSMutableArray array];
    auto record = [&](const auto &list, NSString *type) {
        for (const auto &r : list) {
            auto id = r.id;
            if (!m.has_decoration(id, spv::DecorationDescriptorSet) || !m.has_decoration(id, spv::DecorationBinding))
                throw std::runtime_error("missing descriptor decoration");
            auto &t = m.get_type(r.type_id);
            if (t.array.size() > 1 || (!t.array.empty() && !t.array_size_literal[0]))
                throw std::runtime_error("specialized or multidimensional descriptor array");
            unsigned slot = m.get_automatic_msl_resource_binding(id);
            unsigned secondary = m.get_automatic_msl_resource_binding_secondary(id);
            NSMutableDictionary *row = [@{
                @"set": @(m.get_decoration(id, spv::DecorationDescriptorSet)),
                @"binding": @(m.get_decoration(id, spv::DecorationBinding)),
                @"id": @(unsigned(id)), @"type": type, @"slot": @(slot), @"active": @(active.count(id) != 0),
                @"count": @(t.array.empty() ? 1u : t.array[0]),
                @"size_lookup": @(m.buffer_requires_array_length(id))
            } mutableCopy];
            if (auto it = packed.find(id); it != packed.end()) {
                auto set = m.get_decoration(id, spv::DecorationDescriptorSet);
                if (slot != 0 || !m.is_msl_resource_binding_used(ep.execution_model, set,
                                                                 spirv_cross::kArgumentBufferBinding))
                    throw std::runtime_error("unexpected argument buffer layout");
                row[@"set"] = @0;
                row[@"member"] = @(slot);
                row[@"slot"] = @(it->second);
            }
            if (secondary != UINT32_MAX)
                row[@"secondary"] = @(secondary);
            if ([type isEqual:@"texture"]) {
                const auto &scalar = m.get_type(t.image.type);
                using T = spirv_cross::SPIRType;
                NSString *base = scalar.basetype == T::Float ? @"float" :
                                 scalar.basetype == T::Int ? @"int" :
                                 scalar.basetype == T::UInt ? @"uint" : @"other";
                row[@"image"] = @{
                    @"base": base, @"bits": @(scalar.width), @"dimension": @(spv::DimToString(t.image.dim)),
                    @"arrayed": @(t.image.arrayed), @"multisampled": @(t.image.ms),
                    @"format": @(spv::ImageFormatToString(t.image.format)),
                    @"non_readable": @(m.has_decoration(id, spv::DecorationNonReadable)),
                    @"non_writable": @(m.has_decoration(id, spv::DecorationNonWritable))
                };
            }
            [slots addObject:row];
        }
    };
    record(resources.uniform_buffers, @"buffer");
    record(resources.storage_buffers, @"buffer");
    record(resources.separate_images, @"texture");
    record(resources.storage_images, @"texture");
    record(resources.separate_samplers, @"sampler");
    record(resources.acceleration_structures, @"acceleration_structure");
    NSMutableDictionary *report = [@{
        @"entry": @(entry.c_str()), @"spirv_entry": @(ep.name.c_str()),
        @"model": @(spv::ExecutionModelToString(ep.execution_model)),
        @"capabilities": caps, @"slots": slots, @"specializations": @(m.get_specialization_constants().size())
    } mutableCopy];
    if (m.needs_buffer_size_buffer())
        report[@"sizes_buffer"] = @(opts.buffer_size_buffer_index);
    if (m.needs_swizzle_buffer() || m.needs_view_mask_buffer() || m.needs_dispatch_base_buffer() ||
        m.needs_output_buffer() || m.needs_patch_output_buffer() || m.needs_input_threadgroup_mem() ||
        m.needs_depth_clip_state_buffer())
        report[@"unmapped_auxiliary"] = @YES;
    save([NSData dataWithBytes:source.data() length:source.size()], @"cross.metal");
    return report;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        try {
            if (argc != 2)
                throw std::runtime_error("expected one compiler operation");
            NSDictionary *result;
            if (!strcmp(argv[1], "lower"))
                result = lower();
            else if (!strcmp(argv[1], "cross") || !strcmp(argv[1], "tier1") || !strcmp(argv[1], "masked-rgb"))
                result = cross(strcmp(argv[1], "tier1") != 0, !strcmp(argv[1], "masked-rgb"));
            else
                throw std::runtime_error("unknown compiler operation");
            NSData *json = [NSJSONSerialization dataWithJSONObject:result options:0 error:nil];
            if (!json || fwrite(json.bytes, 1, json.length, stdout) != json.length)
                throw std::runtime_error("cannot write report");
            return 0;
        } catch (const std::exception &e) {
            fprintf(stderr, "%s\n", e.what());
            return 1;
        }
    }
}
