use super::*;
use std::cell::RefCell;
use std::ffi::c_char;

mod fixture {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../dxil-metal/tests/fixtures/vulkan_compute.rs"
    ));
}

#[test]
fn modes_are_explicit_and_cache_only_cannot_request_live_compilation() {
    for value in ["", "off", "passthrough"] {
        let policy = Mode::parse(value, true);
        assert_eq!(policy.target, Ok(None));
        assert!(!policy.tracks(Object::Module));
    }
    for (value, target, required) in [
        ("spirv", Target::Spirv, false),
        ("spirv-required", Target::Spirv, true),
        ("mixed-msl", Target::MixedMsl, false),
        ("mixed-msl-required", Target::MixedMsl, true),
        ("direct-msl", Target::DirectMsl, false),
        ("direct-msl-required", Target::DirectMsl, true),
        ("capture", Target::Capture, true),
    ] {
        let policy = Mode::parse(value, false);
        assert_eq!(policy.target, Ok(Some(target)));
        assert_eq!(policy.required, required);
        assert!(policy.tracks(Object::Module));
        assert_eq!(
            policy.tracks(Object::PipelineLayout),
            target != Target::Spirv
        );
        let disabled = Mode::parse(value, true);
        assert!(disabled.target.is_err() && !disabled.tracks(Object::Module));
        assert_eq!(disabled.required, required);
    }
    let replay = Mode::parse("cache-only", true);
    assert!(replay.required && replay.tracks(Object::PipelineLayout));
    dxil_metal::cache::run_cache_only(|| {
        assert_eq!(replay.live_target(), Ok(Some(Target::CacheOnly)))
    });
    let typo = Mode::parse("msl", false);
    assert!(typo.target.is_err() && typo.required);
}

#[test]
fn verification_scopes_suspend_processing_without_losing_module_tracking() {
    let off = Mode::parse("off", false);
    for value in ["spirv", "mixed-msl-required"] {
        let mode = Mode::parse(value, false);
        let before = mode.live_target();
        let check = || {
            assert!(matches!(mode.live_target(), Err(Failure::Unsupported(_))));
            assert!(mode.tracks(Object::Module));
            assert_eq!(off.live_target(), Ok(None));
        };
        dxil_metal::cache::run_cache_only(check);
        assert_eq!(mode.live_target(), before);
        dxil_metal::pso_cache::run_archive_only(check);
        assert_eq!(mode.live_target(), before);
    }
}

#[test]
fn specialization_reads_unaligned_bits_and_rejects_bad_ranges() {
    let data = [0, 0xef, 0xcd, 0xab, 0x89];
    let mut entries = [SpecEntry {
        id: 42,
        offset: 1,
        size: 4,
    }; 2];
    let mut info = Specialization {
        count: 1,
        entries: entries.as_ptr(),
        size: data.len(),
        data: data.as_ptr(),
    };
    unsafe {
        assert_eq!(specialization(&info).unwrap(), [(42, 0x89ab_cdef)]);
        info.count = 2;
        assert!(matches!(specialization(&info), Err(Failure::Invalid(_))));
        info.count = 1;
        info.size -= 1;
        assert!(matches!(specialization(&info), Err(Failure::Invalid(_))));
        entries[0].size = 2;
        info.entries = entries.as_ptr();
        assert!(matches!(
            specialization(&info),
            Err(Failure::Unsupported(_))
        ));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Batch(usize, u64, usize, Vec<u64>),
    Destroy(usize, u64, usize),
}

thread_local! {
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" fn partial(
    device: usize,
    cache: u64,
    count: u32,
    infos: *const c_void,
    allocator: *const c_void,
    out: *mut u64,
) -> i32 {
    let values = std::slice::from_raw_parts(infos.cast::<u64>(), count as usize).to_vec();
    EVENTS.with_borrow_mut(|e| e.push(Event::Batch(device, cache, allocator as usize, values)));
    out.write(0xbeef);
    -4
}

unsafe extern "C" fn destroy(device: usize, handle: u64, allocator: *const c_void) {
    EVENTS.with_borrow_mut(|e| e.push(Event::Destroy(device, handle, allocator as usize)));
}

fn batch(required: bool, driver_error: Option<i32>) -> (i32, [u64; 2], Vec<Event>) {
    let source = [1u64, 2];
    let mut out = [0; 2];
    let mut call = Call {
        f: partial,
        device: 9,
        cache: 12,
        allocator: ptr::dangling::<u8>().cast(),
        out: &mut out,
    };
    let status = unsafe {
        call.batch(source.as_ptr(), required, |p, ci| {
            *ci += 100;
            p.modules.push(Module {
                device: 9,
                handle: *ci,
                destroy,
            });
            if *ci == 102 {
                p.driver_error = driver_error;
                return Err(unsupported("second pipeline"));
            }
            Ok(())
        })
    };
    assert_eq!(source, [1, 2]);
    (status, out, EVENTS.with(|e| e.take()))
}

#[test]
fn compatibility_preserves_batch_cache_order_and_partial_driver_results_without_retry() {
    let (status, out, events) = batch(false, None);
    assert_eq!((status, out), (-4, [0xbeef, 0]));
    assert_eq!(
        events,
        [
            Event::Destroy(9, 102, 0),
            Event::Batch(9, 12, 1, vec![101, 2]),
            Event::Destroy(9, 101, 0),
        ]
    );
}

#[test]
fn required_or_driver_failure_cleans_all_shadows_and_never_submits() {
    for (required, error, expected) in [(true, None, VK_ERROR_UNKNOWN), (false, Some(-2), -2)] {
        let (status, out, events) = batch(required, error);
        assert_eq!((status, out), (expected, [0, 0]));
        assert_eq!(
            events,
            [Event::Destroy(9, 102, 0), Event::Destroy(9, 101, 0)]
        );
    }
}

unsafe extern "C" fn no_instance(_: usize, _: *const c_char) -> *const c_void {
    ptr::null()
}
unsafe extern "C" fn no_module(
    _: usize,
    _: *const VkShaderModuleCreateInfo,
    _: *const c_void,
    _: *mut u64,
) -> i32 {
    -3
}

#[test]
fn inline_spirv_keeps_guest_chain_and_specialization_alive_and_unchanged() {
    let vk = VulkanBackend {
        is_native: false,
        handle: 0,
        get_instance_proc_addr: no_instance,
        get_device_proc_addr: None,
        supports_metal_surface: false,
        supports_macos_surface: false,
        supports_portability_enumeration: false,
    };
    let ctx = Context {
        vk: &vk,
        device: 1,
        create: no_module,
        destroy,
        pipelines: partial,
        target: Target::Spirv,
    };
    let info = VkShaderModuleCreateInfo {
        s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        p_next: ptr::null(),
        flags: 0,
        code_size: std::mem::size_of_val(fixture::COMPUTE),
        p_code: fixture::COMPUTE.as_ptr(),
    };
    let original = Compute {
        header: Header {
            ty: 29,
            next: ptr::null(),
        },
        flags: 4,
        stage: Stage {
            header: Header {
                ty: 18,
                next: ptr::from_ref(&info).cast(),
            },
            flags: 0,
            stage: COMPUTE,
            module: 0,
            name: c"main".as_ptr(),
            specialization: ptr::dangling(),
        },
        layout: 42,
        base: 0,
        base_index: 0,
    };
    let mut ci = original;
    let mut p = Prepared::default();
    unsafe { ctx.compute(&mut p, &mut ci) }.unwrap();
    assert!(p.modules.is_empty() && p.inline.len() == 1);
    assert_ne!(ci.stage.header.next, original.stage.header.next);
    assert_eq!(ci.stage.module, 0);
    assert_eq!(ci.stage.specialization, original.stage.specialization);
    assert_eq!((ci.flags, ci.layout, ci.base, ci.base_index), (4, 42, 0, 0));
    let actual =
        unsafe { words(&*ci.stage.header.next.cast::<VkShaderModuleCreateInfo>()) }.unwrap();
    assert_eq!(
        actual,
        optimize_spirv(fixture::COMPUTE, ShaderStage::Compute, "main")
            .unwrap()
            .words
    );
    assert_eq!(unsafe { words(&info) }.unwrap(), fixture::COMPUTE);
    let unsupported = Header {
        ty: 1_000_327_000,
        next: ptr::null(),
    };
    ci.header.next = &unsupported;
    ci.stage.name = ptr::dangling();
    assert!(matches!(
        unsafe { ctx.compute(&mut p, &mut ci) },
        Err(Failure::Unsupported(_))
    ));
}

#[test]
fn replay_checks_the_exact_module_bytes_and_refuses_serialized_source() {
    let mut info = VkShaderModuleCreateInfo {
        s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        p_next: ptr::null(),
        flags: 0,
        p_code: fixture::COMPUTE.as_ptr(),
        code_size: std::mem::size_of_val(fixture::COMPUTE),
    };
    let cache = CacheInfo {
        header: Header {
            ty: 17,
            next: ptr::null(),
        },
        flags: 0,
        initial_size: 0,
    };
    unsafe {
        assert_eq!(replay_module(&info).unwrap(), fixture::COMPUTE);
        for magic in [0x1996_0412, 0x1998_1215, 0] {
            let code = [magic; 5];
            info.p_code = code.as_ptr();
            info.code_size = 20;
            assert!(replay_module(&info).is_err());
        }
        assert!(empty_cache(ptr::from_ref(&cache).cast()));
        assert!(!empty_cache(
            ptr::from_ref(&CacheInfo {
                initial_size: 1,
                ..cache
            })
            .cast()
        ));
    }
}

#[test]
fn direct_dynamic_state_checks_precede_ignored_graphics_pointers() {
    // All the other state pointers are intentionally absent. The bridge
    // must classify the dynamic state before trying to interpret any of them.
    for state in [1_000_267_001, 1_000_267_002, 1_000_377_001, 1_000_352_000] {
        let dynamic = Dynamic {
            header: Header {
                ty: 27,
                next: ptr::null(),
            },
            flags: 0,
            count: 1,
            states: &state,
        };
        let mut ci: Graphics = unsafe { std::mem::zeroed() };
        ci.dynamic = &dynamic;
        assert!(unsafe { render::ordinary_dynamic(&ci, false) }.is_err());
        if state == 1_000_267_001 {
            assert!(unsafe { render::ordinary_dynamic(&ci, true) }.is_ok());
        } else {
            let err = unsafe { render::graphics(0, &ci, ptr::null()) }.unwrap_err();
            assert!(err.to_string().contains("extended dynamic state"));
        }
    }
}

#[test]
fn pass_snapshots_follow_reference_indices_and_refuse_unmodeled_subpasses() {
    let header = |ty| Header {
        ty,
        next: ptr::null(),
    };
    let attachment = |format| Attachment {
        flags: 0,
        format,
        samples: 1,
        ops_and_layouts: [0; 6],
    };
    let attachments = [attachment(129), attachment(37), attachment(97)];
    let refs = [
        Reference {
            attachment: 2,
            layout: 2,
        },
        Reference {
            attachment: 1,
            layout: 2,
        },
    ];
    let depth = Reference {
        attachment: 0,
        layout: 3,
    };
    let sub = Subpass {
        flags: 0,
        bind_point: 0,
        input_count: 0,
        inputs: ptr::null(),
        color_count: 2,
        colors: refs.as_ptr(),
        resolves: ptr::null(),
        depth: &depth,
    };
    let subs = [
        sub,
        Subpass {
            input_count: 1,
            ..sub
        },
    ];
    let rp = RenderPassInfo {
        header: header(38),
        flags: 0,
        count: 3,
        attachments: attachments.as_ptr(),
        subpass_count: 2,
        subpasses: subs.as_ptr(),
    };
    let pass = unsafe { render::pass(ptr::from_ref(&rp).cast()) }.unwrap();
    assert!(pass.simple().is_err());
    assert_eq!(pass.formats(0).unwrap(), (vec![97, 37], 129, 129));
    assert!(pass.formats(1).is_err());
    let a = attachments.map(|attachment| Attachment2 {
        header: header(1_000_109_000),
        attachment,
    });
    let c = refs.map(|reference| Reference2 {
        header: header(1_000_109_001),
        reference,
        aspect_mask: 1,
    });
    let d = Reference2 {
        header: header(1_000_109_001),
        reference: depth,
        aspect_mask: 6,
    };
    let mut sub = Subpass2 {
        header: header(1_000_109_002),
        flags: 0,
        bind_point: 0,
        view_mask: 0,
        input_count: 0,
        inputs: ptr::null(),
        color_count: 2,
        colors: c.as_ptr(),
        resolves: ptr::null(),
        depth: &d,
    };
    let rp2 = RenderPassInfo {
        header: header(1_000_109_004),
        attachments: a.as_ptr().cast(),
        subpass_count: 1,
        subpasses: ptr::from_ref(&sub).cast(),
        ..rp
    };
    assert_eq!(
        unsafe { render::pass(ptr::from_ref(&rp2).cast()) }
            .unwrap()
            .formats(0)
            .unwrap(),
        (vec![97, 37], 129, 129)
    );
    sub.view_mask = 1;
    let rp2 = RenderPassInfo {
        subpasses: ptr::from_ref(&sub).cast(),
        ..rp2
    };
    assert!(unsafe { render::pass(ptr::from_ref(&rp2).cast()) }
        .unwrap()
        .formats(0)
        .is_err());
}
