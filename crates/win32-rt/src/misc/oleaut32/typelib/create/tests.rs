use super::*;
use crate::com::com_call_slot_raw;
use crate::strings::from_wide;

const LIBID: Guid = guid("4d9537f1-9275-4b69-9113-b63556ad7b51");
const SETTINGS: Guid = guid("cebb647d-9ff6-4954-b94b-ab7322b99ffa");
const CUSTOM: Guid = guid("90105dc5-39de-4a06-8f4a-bb5dc98113aa");

unsafe fn create(path: &str, syskind: u32) -> ComPtr {
    let mut output = null_mut();
    assert_eq!(
        CreateTypeLib2(syskind, to_wide_z(path).as_ptr(), &mut output),
        S_OK
    );
    let creator = ComPtr::from_raw(output).unwrap();
    call_hr(output, 4, &[to_wide_z("Example").as_ptr() as u64]).unwrap();
    call_hr(output, 5, &[7, 2]).unwrap();
    call_hr(output, 6, &[&LIBID as *const Guid as u64]).unwrap();
    call_hr(output, 7, &[to_wide_z("Authoring library").as_ptr() as u64]).unwrap();
    call_hr(output, 8, &[to_wide_z("doc.chm").as_ptr() as u64]).unwrap();
    call_hr(output, 9, &[41]).unwrap();
    call_hr(output, 10, &[0x409]).unwrap();
    call_hr(output, 15, &[79]).unwrap();
    call_hr(output, 16, &[to_wide_z("strings.dll").as_ptr() as u64]).unwrap();
    creator
}

unsafe fn add(creator: &ComPtr, name: &str, kind: u32) -> ComPtr {
    let mut ty = null_mut();
    call_hr(
        creator.as_ptr(),
        3,
        &[
            to_wide_z(name).as_ptr() as u64,
            kind as u64,
            &raw mut ty as u64,
        ],
    )
    .unwrap();
    ComPtr::from_raw(ty).unwrap()
}

unsafe fn serialize(creator: &ComPtr) -> Vec<u8> {
    let builder = &*creator.as_ptr().cast::<View>();
    let snapshot = builder.revision().unwrap();
    let lib = ComObj::<Library>::inner(snapshot.as_ptr().cast());
    write::serialize(lib, &builder.edit().draft.external).unwrap()
}

fn variable(id: i32, vt: u16) -> VarDesc {
    VarDesc {
        id,
        schema: 0,
        value: 0,
        element: Element {
            ty: TypeDesc { vt, value: 0 },
            ..Element::default()
        },
        flags: 0,
        kind: 0,
    }
}

unsafe fn settings(creator: &ComPtr) -> ComPtr {
    let ty = add(creator, "Settings", TKIND_RECORD);
    let read = ty.query_interface(&IID_TYPE_INFO2).unwrap();
    let back = read.query_interface(&IID_CREATE_INFO2).unwrap();
    assert_eq!(back.as_ptr(), ty.as_ptr());
    let view = ty.as_ptr();
    call_hr(view, 3, &[&SETTINGS as *const Guid as u64]).unwrap();
    call_hr(view, 5, &[to_wide_z("Application options").as_ptr() as u64]).unwrap();
    call_hr(view, 7, &[3, 8]).unwrap();
    let label = variable(23, 8);
    call_hr(view, 14, &[0, &raw const label as u64]).unwrap();
    call_hr(view, 16, &[0, to_wide_z("Label").as_ptr() as u64]).unwrap();
    call_hr(view, 20, &[0, to_wide_z("A name").as_ptr() as u64]).unwrap();
    call_hr(view, 22, &[0, 73]).unwrap();
    call_hr(view, 38, &[0, 84]).unwrap();
    let value = [3u64, 987, 0];
    call_hr(
        view,
        34,
        &[0, &CUSTOM as *const Guid as u64, value.as_ptr() as u64],
    )
    .unwrap();
    let mut before: *mut TypeAttr = null_mut();
    call_hr(read.as_ptr(), 3, &[&raw mut before as u64]).unwrap();
    assert_eq!((*before).vars, 1);
    let count = variable(22, 3);
    let mut odd = [0u8; 65];
    let ptr = odd.as_mut_ptr().add(1).cast::<VarDesc>();
    ptr.write_unaligned(count);
    call_hr(view, 14, &[0, ptr as u64]).unwrap();
    call_hr(view, 16, &[0, to_wide_z("Count").as_ptr() as u64]).unwrap();
    call_hr(view, 25, &[]).unwrap();
    let mut after: *mut TypeAttr = null_mut();
    call_hr(read.as_ptr(), 3, &[&raw mut after as u64]).unwrap();
    assert_eq!((*after).vars, 2);
    assert_eq!((*before).vars, 1);
    com_call_slot_raw(read.as_ptr(), 19, &[before as u64]).unwrap();
    com_call_slot_raw(read.as_ptr(), 19, &[after as u64]).unwrap();
    ty
}

#[test]
fn msft_builder_live_identity_and_checked_serialization() {
    unsafe {
        assert_eq!(CreateTypeLib2(3, null(), null_mut()), E_INVALIDARG);
        let creator = create("", SYS_WIN64);
        let readable = creator.query_interface(&IID_TYPE_LIB2).unwrap();
        let identity = creator.query_interface(&crate::com::IID_IUnknown).unwrap();
        assert_eq!(identity.as_ptr(), readable.as_ptr());
        assert_eq!(
            com_call_slot_raw(readable.as_ptr(), 3, &[]).unwrap() as u32,
            0
        );
        let ty = settings(&creator);
        let mut output = null_mut();
        assert_eq!(
            add_type(
                creator.as_ptr().cast(),
                to_wide_z("settings").as_ptr(),
                TKIND_RECORD,
                &mut output
            ),
            TYPE_E_NAMECONFLICT
        );
        assert_eq!(
            com_call_slot_raw(readable.as_ptr(), 3, &[]).unwrap() as u32,
            1
        );
        call_hr(readable.as_ptr(), 4, &[0, &raw mut output as u64]).unwrap();
        let from_index = ComPtr::from_raw(output).unwrap();
        let from_creator = ty.query_interface(&IID_TYPE_INFO).unwrap();
        assert_eq!(from_index.as_ptr(), from_creator.as_ptr());
        let mut record = null_mut();
        assert_eq!(
            GetRecordInfoFromTypeInfo(from_index.as_ptr(), &mut record),
            S_OK
        );
        let mut size = 0u32;
        call_hr(record, 8, &[&raw mut size as u64]).unwrap();
        assert_eq!(size, 16);
        crate::com::com_call_release(record);
        let data = serialize(&creator);
        assert_eq!(data, serialize(&creator));
        // The installed writer emits the 84-byte MSFT header, a help DLL
        // offset, one type reference and a directory of fifteen segments.
        assert_eq!(&data[..8], b"MSFT\x02\0\x01\0");
        assert_eq!(dword(&data, 0x14), Some(0x153));
        assert_eq!(dword(&data, 0x2c), Some(41));
        assert_eq!(dword(&data, 0x28), Some(79));
        assert_eq!(dword(&data, 0x5c), Some(0x14c));
        let reloaded = msft::parse_msft(&data).unwrap();
        assert_eq!(reloaded.attr.guid, LIBID);
        assert_eq!(reloaded.doc.context, 41);
        assert_eq!(reloaded.metadata.help_context[&Subject::Library], 79);
        assert_eq!(reloaded.help_file.as_deref(), Some("doc.chm"));
        assert_eq!(reloaded.metadata.help_dll.as_deref(), Some("strings.dll"));
        let model = &reloaded.types[0];
        assert_eq!(model.attr.guid, SETTINGS);
        assert_eq!((model.attr.major, model.attr.minor), (3, 8));
        assert_eq!(model.attr.instance_size, 16);
        assert_eq!(model.members[0].doc.name.as_deref(), Some("Count"));
        assert_eq!(model.members[1].doc.name.as_deref(), Some("Label"));
        assert_eq!(model.members[1].doc.description.as_deref(), Some("A name"));
        assert_eq!(model.members[1].doc.context, 73);
        assert!(matches!(
            model.members[1].detail,
            Detail::Variable { kind: 0, value: 8 }
        ));
        assert_eq!(reloaded.metadata.help_context[&Subject::Variable(0, 1)], 84);
        assert_eq!(
            reloaded.metadata.custom[&Subject::Variable(0, 1)],
            [(CUSTOM, 0x8c0003db)]
        );
        assert_eq!(call_hr(creator.as_ptr(), 12, &[]), Err(TYPE_E_IOERROR));
        call_hr(ty.as_ptr(), 29, &[22]).unwrap();
        let changed = msft::parse_msft(&serialize(&creator)).unwrap();
        assert_eq!(changed.types[0].attr.instance_size, 8);
        assert_eq!(changed.metadata.help_context[&Subject::Variable(0, 0)], 84);
        assert_eq!(call_hr(ty.as_ptr(), 28, &[1]), Err(TYPE_E_ELEMENTNOTFOUND));
    }
}

#[test]
fn msft_builder_interfaces_and_parameter_descriptions() {
    unsafe {
        let creator = create("", SYS_WIN64);
        let base = add(&creator, "IBase", TKIND_INTERFACE);
        let base_read = base.query_interface(&IID_TYPE_INFO).unwrap();
        let derived = add(&creator, "IDerived", TKIND_INTERFACE);
        let mut href = u32::MAX;
        call_hr(
            derived.as_ptr(),
            8,
            &[base_read.as_ptr() as u64, &raw mut href as u64],
        )
        .unwrap();
        assert_eq!(href, 0);
        call_hr(derived.as_ptr(), 10, &[0, href as u64]).unwrap();
        assert_eq!(
            call_hr(base.as_ptr(), 10, &[0, href as u64]),
            Err(TYPE_E_CIRCULARTYPE)
        );
        let scalar = TypeDesc { value: 0, vt: 3 };
        let pointer = TypeDesc {
            value: &raw const scalar as usize,
            vt: 26,
        };
        let default = [32u64, 3, 42, 0];
        let mut params = [
            Element {
                ty: scalar,
                default: default.as_ptr() as usize,
                flags: 0x31,
            },
            Element {
                ty: pointer,
                default: 0,
                flags: 10,
            },
        ];
        let mut function = FuncDesc {
            id: -1,
            kind: 1,
            invoke: 1,
            convention: 4,
            count: 2,
            optional: 1,
            result: Element {
                ty: TypeDesc { value: 0, vt: 25 },
                ..Element::default()
            },
            params: params.as_ptr() as usize,
            ..FuncDesc::default()
        };
        call_hr(base.as_ptr(), 9, &[0, &raw const function as u64]).unwrap();
        let strings = ["Compute", "input", "answer"].map(to_wide_z);
        let names = strings.each_ref().map(|s| s.as_ptr());
        call_hr(base.as_ptr(), 15, &[0, names.as_ptr() as u64, 3]).unwrap();
        call_hr(
            base.as_ptr(),
            19,
            &[0, to_wide_z("Calculate").as_ptr() as u64],
        )
        .unwrap();
        call_hr(base.as_ptr(), 37, &[0, 27]).unwrap();
        let text = alloc_text("parameter note").unwrap();
        let variant = [8u64, text as u64, 0];
        call_hr(
            base.as_ptr(),
            33,
            &[0, 1, &CUSTOM as *const Guid as u64, variant.as_ptr() as u64],
        )
        .unwrap();
        SysFreeString(text);
        // Alter the original guest buffer before the first layout.
        params[1].ty = scalar;
        assert_eq!(params[1].ty.vt, 3);
        function.count = 0;
        function.optional = 0;
        function.params = 0;
        function.offset = 4;
        assert_eq!(
            call_hr(derived.as_ptr(), 9, &[0, &raw const function as u64]),
            Err(E_INVALIDARG)
        );
        function.offset = 0;
        call_hr(derived.as_ptr(), 9, &[0, &raw const function as u64]).unwrap();
        let method = to_wide_z("Next");
        let method_ptr = method.as_ptr();
        call_hr(derived.as_ptr(), 15, &[0, &raw const method_ptr as u64, 1]).unwrap();
        call_hr(derived.as_ptr(), 25, &[]).unwrap();
        let derived_read = derived.query_interface(&IID_TYPE_INFO2).unwrap();
        let mut reference = null_mut();
        call_hr(derived_read.as_ptr(), 14, &[2, &raw mut reference as u64]).unwrap();
        assert_eq!(reference, base_read.as_ptr());
        crate::com::com_call_release(reference);
        let coclass = add(&creator, "Calculator", TKIND_COCLASS);
        call_hr(
            coclass.as_ptr(),
            8,
            &[derived_read.as_ptr() as u64, &raw mut href as u64],
        )
        .unwrap();
        assert_eq!(href, INFO_SIZE as u32);
        call_hr(coclass.as_ptr(), 10, &[0, href as u64]).unwrap();
        call_hr(coclass.as_ptr(), 11, &[0, 1]).unwrap();
        let constant = [3u64, 9, 0];
        call_hr(
            coclass.as_ptr(),
            35,
            &[0, &CUSTOM as *const Guid as u64, constant.as_ptr() as u64],
        )
        .unwrap();
        let output = serialize(&creator);
        let lib = ComObj::new(library_vtable(), msft::parse_msft(&output).unwrap());
        let loaded = ComObj::inner(lib);
        assert_eq!(loaded.types[0].attr.vtable_size, 8);
        assert_eq!(loaded.types[1].attr.vtable_size, 16);
        assert_eq!(loaded.types[0].members[0].id, 0x6000_0000);
        assert_eq!(loaded.types[1].members[0].id, 0x6001_0000);
        assert_eq!(loaded.types[2].implemented, [(INFO_SIZE as u32, 1)]);
        assert_eq!(
            loaded.metadata.custom[&Subject::Implemented(2, 0)],
            [(CUSTOM, 0x8c000009)]
        );
        let info = info_at(lib, 0, false);
        let mut descriptor = null_mut();
        assert_eq!(info_func(info, 0, &mut descriptor), S_OK);
        let args = (*descriptor).params as *const Element;
        assert_eq!((*args).flags, 0x31);
        assert_eq!(*((*args).default as *const [u64; 4]), default);
        assert_eq!((*args.add(1)).ty.vt, 26);
        assert_eq!((*((*args.add(1)).ty.value as *const TypeDesc)).vt, 3);
        let mut value = [0u64; 3];
        assert_eq!(
            metadata::info_param_custom(info, 0, 1, &CUSTOM, value.as_mut_ptr().cast()),
            S_OK
        );
        assert_eq!(value[0], 8);
        assert_eq!(from_wide(value[1] as *const u16), "parameter note");
        SysFreeString(value[1] as *mut u16);
        info_release_func(info, descriptor);
        info_release(info);
        let class = info_at(lib, 2, false);
        let mut id = -1;
        assert_eq!(info_ids(class, names.as_ptr(), 1, &mut id), S_OK);
        assert_eq!(id, 0x6000_0000);
        info_release(class);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_builder_alias_arrays_and_enumerations() {
    unsafe {
        let creator = create("", SYS_WIN32);
        let record = settings(&creator);
        let record_read = record.query_interface(&IID_TYPE_INFO).unwrap();
        let alias = add(&creator, "Alias", TKIND_ALIAS);
        let mut href = 99u32;
        call_hr(
            alias.as_ptr(),
            8,
            &[record_read.as_ptr() as u64, &raw mut href as u64],
        )
        .unwrap();
        assert_eq!(href, 0);
        let alias_desc = TypeDesc {
            vt: 29,
            value: href as usize,
        };
        call_hr(alias.as_ptr(), 17, &[&raw const alias_desc as u64]).unwrap();
        let enumeration = add(&creator, "Mode", TKIND_ENUM);
        let mut constant = variable(-1, 3);
        let value = [3u64, 0xffff_fffe, 0];
        constant.kind = 2;
        constant.value = value.as_ptr() as usize;
        call_hr(enumeration.as_ptr(), 14, &[0, &raw const constant as u64]).unwrap();
        call_hr(
            enumeration.as_ptr(),
            16,
            &[0, to_wide_z("DefaultMode").as_ptr() as u64],
        )
        .unwrap();
        let matrix = add(&creator, "Matrix", TKIND_RECORD);
        let mut array = [0u8; 36];
        let start = array.as_mut_ptr();
        start
            .cast::<TypeDesc>()
            .write_unaligned(TypeDesc { vt: 4, value: 0 });
        start.add(16).cast::<u16>().write_unaligned(2);
        start.add(20).cast::<u32>().write_unaligned(3);
        start.add(28).cast::<u32>().write_unaligned(4);
        let mut field = variable(44, 28);
        field.element.ty.value = start as usize;
        call_hr(matrix.as_ptr(), 14, &[0, &raw const field as u64]).unwrap();
        call_hr(
            matrix.as_ptr(),
            16,
            &[0, to_wide_z("Cells").as_ptr() as u64],
        )
        .unwrap();
        let bytes = serialize(&creator);
        let model = msft::parse_msft(&bytes).unwrap();
        assert_eq!(model.types[0].attr.instance_size, 8);
        assert_eq!(model.types[1].attr.instance_size, 8);
        assert_eq!(model.types[2].members[0].id, 0x4000_0000);
        assert_eq!(model.types[3].attr.instance_size, 48);
        let var = model.types[2].members[0].variable(&model).unwrap();
        assert_eq!(*(var.value.value as *const [u64; 3]), value);
        let var = model.types[3].members[0].variable(&model).unwrap();
        let layout = var.value.element.ty;
        assert_eq!(layout.vt, 28);
        let ptr = layout.value as *const u8;
        assert_eq!(ptr.add(16).cast::<u16>().read_unaligned(), 2);
        assert_eq!(ptr.add(28).cast::<u32>().read_unaligned(), 4);
    }
}

#[test]
fn msft_builder_save_reopen_and_import_unregistered_neighbor() {
    let temp = std::env::temp_dir().join(format!(
        "automation-create-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&temp).unwrap();
    let directory = r"T:\OleAutomationCreate";
    crate::path::add_mount(directory, &temp);
    let file = format!(r"{directory}\Data.tlb");
    let client = format!(r"{directory}\Client.tlb");
    unsafe {
        let creator = create(&file, SYS_WIN64);
        let ty = settings(&creator);
        let expected = serialize(&creator);
        call_hr(creator.as_ptr(), 12, &[]).unwrap();
        drop(ty);
        drop(creator);
        assert_eq!(std::fs::read(temp.join("Data.tlb")).unwrap(), expected);
        let mut lib = null_mut();
        assert_eq!(LoadTypeLibEx(to_wide_z(&file).as_ptr(), 2, &mut lib), S_OK);
        let mut data = null_mut();
        call_hr(
            lib,
            6,
            &[&SETTINGS as *const Guid as u64, &raw mut data as u64],
        )
        .unwrap();
        let other = create(&client, SYS_WIN64);
        call_hr(other.as_ptr(), 6, &[&CUSTOM as *const Guid as u64]).unwrap();
        let alias = add(&other, "ImportedSettings", TKIND_ALIAS);
        call_hr(alias.as_ptr(), 3, &[&LIBID as *const Guid as u64]).unwrap();
        let mut href = u32::MAX;
        call_hr(alias.as_ptr(), 8, &[data as u64, &raw mut href as u64]).unwrap();
        assert_eq!(href, 1);
        crate::com::com_call_release(data);
        crate::com::com_call_release(lib);
        let desc = TypeDesc {
            vt: 29,
            value: href as usize,
        };
        call_hr(alias.as_ptr(), 17, &[&raw const desc as u64]).unwrap();
        call_hr(other.as_ptr(), 12, &[]).unwrap();
        drop(alias);
        drop(other);
        assert_eq!(
            LoadTypeLibEx(to_wide_z(&client).as_ptr(), 2, &mut lib),
            S_OK
        );
        call_hr(lib, 4, &[0, &raw mut data as u64]).unwrap();
        let mut record = null_mut();
        assert_eq!(GetRecordInfoFromTypeInfo(data, &mut record), S_OK);
        crate::com::com_call_release(data);
        crate::com::com_call_release(lib);
        let mut guid = Guid::ZERO;
        call_hr(record, 6, &[&raw mut guid as u64]).unwrap();
        assert_eq!(guid, LIBID);
        let mut size = 0;
        call_hr(record, 8, &[&raw mut size as u64]).unwrap();
        assert_eq!(size, 16);
        assert_eq!(crate::com::com_call_release(record), 0);
    }
    std::fs::remove_file(temp.join("Client.tlb")).unwrap();
    std::fs::remove_file(temp.join("Data.tlb")).unwrap();
    std::fs::remove_dir(temp).unwrap();
}

unsafe fn legacy_creator(path: &str) -> ComPtr {
    let mut odd = [0u8; 9];
    let out = odd.as_mut_ptr().add(1).cast::<*mut c_void>();
    let filename = to_wide_z(path);
    assert_eq!(CreateTypeLib(SYS_WIN64, filename.as_ptr(), out), E_NOTIMPL);
    assert!(out.read_unaligned().is_null());
    assert_eq!(CreateTypeLib(SYS_WIN32, filename.as_ptr(), out), S_OK);
    let ptr = out.read_unaligned();
    let creator = ComPtr::from_raw(ptr).unwrap();
    assert_eq!(
        creator.query_interface(&IID_CREATE_LIB2).err(),
        Some(crate::types::E_NOINTERFACE)
    );
    call_hr(ptr, 4, &[to_wide_z("Example").as_ptr() as u64]).unwrap();
    call_hr(ptr, 5, &[3, 7]).unwrap();
    call_hr(ptr, 6, &[&LIBID as *const Guid as u64]).unwrap();
    call_hr(ptr, 7, &[to_wide_z("Legacy library").as_ptr() as u64]).unwrap();
    call_hr(ptr, 8, &[to_wide_z("doc.chm").as_ptr() as u64]).unwrap();
    call_hr(ptr, 9, &[41]).unwrap();
    call_hr(ptr, 10, &[0x409]).unwrap();
    creator
}

#[test]
fn sltg_builder_save_reload_preserves_fields_and_signed_constants() {
    let temp = std::env::temp_dir().join(format!(
        "automation-legacy-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&temp).unwrap();
    crate::path::add_mount(r"T:\OleAutomationLegacy", &temp);
    let file = r"T:\OleAutomationLegacy\Legacy.tlb";
    unsafe {
        let creator = legacy_creator(file);
        let ty = add(&creator, "Settings", TKIND_RECORD);
        assert_eq!(
            ty.query_interface(&IID_CREATE_INFO2).err(),
            Some(crate::types::E_NOINTERFACE)
        );
        let ptr = ty.as_ptr();
        call_hr(ptr, 3, &[&SETTINGS as *const Guid as u64]).unwrap();
        call_hr(ptr, 5, &[to_wide_z("Application options").as_ptr() as u64]).unwrap();
        call_hr(ptr, 6, &[47901]).unwrap();
        for (i, (vt, name, doc)) in [(2, "Active", "Current flag"), (3, "Count", "Usage count")]
            .into_iter()
            .enumerate()
        {
            let field = variable(-1, vt);
            call_hr(ptr, 14, &[i as u64, &raw const field as u64]).unwrap();
            call_hr(ptr, 16, &[i as u64, to_wide_z(name).as_ptr() as u64]).unwrap();
            call_hr(ptr, 20, &[i as u64, to_wide_z(doc).as_ptr() as u64]).unwrap();
        }
        let enumeration = add(&creator, "Mode", TKIND_ENUM);
        let mut constant = variable(-1, 22);
        let value = [3u64, 0xffff_fffe, 0];
        constant.kind = 2;
        constant.value = value.as_ptr() as usize;
        call_hr(enumeration.as_ptr(), 14, &[0, &raw const constant as u64]).unwrap();
        call_hr(
            enumeration.as_ptr(),
            16,
            &[0, to_wide_z("Off").as_ptr() as u64],
        )
        .unwrap();
        call_hr(creator.as_ptr(), 12, &[]).unwrap();
        let bytes = std::fs::read(temp.join("Legacy.tlb")).unwrap();
        assert_eq!(&bytes[..4], b"SLTG");
        let model = sltg::parse(&bytes).unwrap();
        assert_eq!(model.doc.description.as_deref(), Some("Legacy library"));
        assert_eq!(model.doc.context, 41);
        assert_eq!(
            model.types[0].doc.description.as_deref(),
            Some("Application options")
        );
        assert_eq!(model.types[0].doc.context, 47901);
        assert_eq!(
            model.types[0].members[1].doc.description.as_deref(),
            Some("Usage count")
        );
        assert_eq!(model.types[0].attr.instance_size, 8);
        assert_eq!(
            model.types[0].members[1]
                .variable(&model)
                .unwrap()
                .value
                .value,
            4
        );
        let var = model.types[1].members[0].variable(&model).unwrap();
        let value = (var.value.value as *const [u64; 3]).read_unaligned();
        assert_eq!(value, [22, 0xffff_fffe, 0]);
        let mut lib = null_mut();
        assert_eq!(LoadTypeLibEx(to_wide_z(file).as_ptr(), 2, &mut lib), S_OK);
        let mut info = null_mut();
        call_hr(
            lib,
            6,
            &[&SETTINGS as *const Guid as u64, &raw mut info as u64],
        )
        .unwrap();
        crate::com::com_call_release(lib);
        let mut record = null_mut();
        assert_eq!(GetRecordInfoFromTypeInfo(info, &mut record), S_OK);
        crate::com::com_call_release(info);
        let mut size = 0u32;
        call_hr(record, 8, &[&raw mut size as u64]).unwrap();
        assert_eq!(size, 8);
        crate::com::com_call_release(record);
        // Invalid legacy widths must fail before opening a valid output file.
        call_hr(ptr, 22, &[0, 0x1_0000]).unwrap();
        assert_eq!(call_hr(creator.as_ptr(), 12, &[]), Err(TYPE_E_SIZETOOBIG));
        assert_eq!(std::fs::read(temp.join("Legacy.tlb")).unwrap(), bytes);
    }
    std::fs::remove_file(temp.join("Legacy.tlb")).unwrap();
    std::fs::remove_dir(temp).unwrap();
}

#[test]
fn sltg_builder_inherited_method_and_retval() {
    unsafe {
        let creator = legacy_creator("");
        let base = add(&creator, "IBase", TKIND_INTERFACE);
        let read = base.query_interface(&IID_TYPE_INFO).unwrap();
        let derived = add(&creator, "IDerived", TKIND_INTERFACE);
        let mut href = u32::MAX;
        call_hr(
            derived.as_ptr(),
            8,
            &[read.as_ptr() as u64, &raw mut href as u64],
        )
        .unwrap();
        call_hr(derived.as_ptr(), 10, &[0, href as u64]).unwrap();
        let scalar = TypeDesc { vt: 3, value: 0 };
        let pointer = TypeDesc {
            vt: 26,
            value: &raw const scalar as usize,
        };
        let params = [
            Element {
                ty: scalar,
                flags: 1,
                default: 0,
            },
            Element {
                ty: pointer,
                flags: 10,
                default: 0,
            },
        ];
        let function = FuncDesc {
            id: -1,
            kind: 1,
            invoke: 1,
            convention: 4,
            count: 2,
            params: params.as_ptr() as usize,
            result: Element {
                ty: TypeDesc { vt: 25, value: 0 },
                ..Element::default()
            },
            ..FuncDesc::default()
        };
        for (target, name) in [(&base, "Compute"), (&derived, "Second")] {
            let strings = [name, "input", "output"].map(to_wide_z);
            let names = strings.each_ref().map(|s| s.as_ptr());
            call_hr(target.as_ptr(), 9, &[0, &raw const function as u64]).unwrap();
            call_hr(target.as_ptr(), 15, &[0, names.as_ptr() as u64, 3]).unwrap();
            call_hr(
                target.as_ptr(),
                19,
                &[0, to_wide_z("Calculate").as_ptr() as u64],
            )
            .unwrap();
        }
        let builder = &*creator.as_ptr().cast::<View>();
        let snapshot = builder.revision().unwrap();
        let lib = ComObj::<Library>::inner(snapshot.as_ptr().cast());
        let bytes = legacy::serialize(lib, &[]).unwrap();
        let model = sltg::parse(&bytes).unwrap();
        let method = &model.types[1].members[0];
        assert_eq!(method.doc.description.as_deref(), Some("Calculate"));
        assert_eq!(model.types[1].implemented, [(0, 0)]);
        let desc = method.function_at(&model, false, 0).unwrap();
        assert_eq!(
            (desc.value.id, desc.value.offset, desc.value.count),
            (0x6001_0000, 8, 2)
        );
        let returned = (desc.value.params as *const Element)
            .add(1)
            .read_unaligned();
        assert_eq!((returned.ty.vt, returned.flags), (26, 10));
        assert_eq!(
            (returned.ty.value as *const TypeDesc).read_unaligned().vt,
            3
        );
    }
}

#[test]
fn msft_builder_live_descriptor_extensions_and_persistence_limit() {
    unsafe {
        let creator = create("", SYS_WIN64);
        let record = add(&creator, "Row", TKIND_RECORD);
        let record_read = record.query_interface(&IID_TYPE_INFO).unwrap();
        let row = record.as_ptr();
        assert_eq!(call_hr(row, 13, &[0]), Err(E_INVALIDARG));
        call_hr(row, 13, &[to_wide_z("row_schema").as_ptr() as u64]).unwrap();
        let mut idl = TypeDesc { value: 1, vt: 1 };
        assert_eq!(
            call_hr(row, 24, &[&raw const idl as u64]),
            Err(E_INVALIDARG)
        );
        idl.value = 0;
        call_hr(row, 24, &[&raw const idl as u64]).unwrap();
        let schema = to_wide_z("column_schema");
        let mut field = variable(71, 3);
        field.schema = schema.as_ptr() as usize;
        field.element.flags = 2;
        call_hr(row, 14, &[0, &raw const field as u64]).unwrap();
        drop(schema);
        let mut attr: *mut TypeAttr = null_mut();
        call_hr(record_read.as_ptr(), 3, &[&raw mut attr as u64]).unwrap();
        let mut var: *mut VarDesc = null_mut();
        call_hr(record_read.as_ptr(), 6, &[0, &raw mut var as u64]).unwrap();
        // A revision swap must leave all previously returned strings alive.
        call_hr(row, 13, &[to_wide_z("new_schema").as_ptr() as u64]).unwrap();
        assert_eq!(from_wide((*attr).schema as *const u16), "row_schema");
        assert_eq!((*attr).idl.vt, 1);
        assert_eq!(from_wide((*var).schema as *const u16), "column_schema");
        assert_eq!((*var).element.flags, 2);
        com_call_slot_raw(record_read.as_ptr(), 19, &[attr as u64]).unwrap();
        com_call_slot_raw(record_read.as_ptr(), 21, &[var as u64]).unwrap();

        let interface = add(&creator, "IMethods", TKIND_INTERFACE);
        let live = interface.query_interface(&IID_TYPE_INFO).unwrap();
        let code_bytes = [0, 0x78, 0x56, 0x34, 0x12, 1, 0, 0, 0u8];
        let mut func = FuncDesc {
            id: 42,
            kind: 1,
            invoke: 1,
            convention: 4,
            code_count: 2,
            scodes: code_bytes.as_ptr().add(1) as usize,
            result: Element {
                ty: TypeDesc { vt: 25, value: 0 },
                flags: 1,
                ..Element::default()
            },
            ..FuncDesc::default()
        };
        let target = interface.as_ptr();
        assert_eq!(call_hr(target, 23, &[0, 0]), Err(TYPE_E_ELEMENTNOTFOUND));
        call_hr(target, 9, &[0, &raw const func as u64]).unwrap();
        let sequence = [0x12u16, 0, 0x34];
        let original = SysAllocStringLen(sequence.as_ptr(), 3);
        call_hr(target, 23, &[0, original as u64]).unwrap();
        SysFreeString(original);
        func.id = 77;
        func.scodes = 0;
        call_hr(target, 9, &[0, &raw const func as u64]).unwrap();
        let mut mops: *mut u16 = null_mut();
        call_hr(live.as_ptr(), 17, &[42, &raw mut mops as u64]).unwrap();
        assert_eq!(mops.cast::<[u16; 3]>().read_unaligned(), sequence);
        call_hr(target, 23, &[1, 0]).unwrap();
        assert_eq!(mops.cast::<[u16; 3]>().read_unaligned(), sequence);
        SysFreeString(mops);
        mops = 1usize as *mut u16;
        call_hr(live.as_ptr(), 17, &[42, &raw mut mops as u64]).unwrap();
        assert!(mops.is_null());
        assert_eq!(
            call_hr(live.as_ptr(), 17, &[99, &raw mut mops as u64]),
            Err(TYPE_E_ELEMENTNOTFOUND)
        );
        assert!(mops.is_null());
        let mut desc: *mut FuncDesc = null_mut();
        call_hr(live.as_ptr(), 5, &[0, &raw mut desc as u64]).unwrap();
        assert_eq!((*desc).code_count, 0);
        com_call_slot_raw(live.as_ptr(), 20, &[desc as u64]).unwrap();
        call_hr(live.as_ptr(), 5, &[1, &raw mut desc as u64]).unwrap();
        assert_eq!((*desc).code_count, 2);
        assert_eq!((*desc).result.flags, 1);
        assert_eq!(
            ((*desc).scodes as *const [i32; 2]).read_unaligned(),
            [0x12345678, 1]
        );
        com_call_slot_raw(live.as_ptr(), 20, &[desc as u64]).unwrap();
        assert_eq!(call_hr(creator.as_ptr(), 12, &[]), Err(E_NOTIMPL));
    }
}

#[test]
fn msft_builder_delete_unreferenced_type_and_reindex() {
    unsafe {
        let creator = create("", SYS_WIN64);
        let live = creator.query_interface(&IID_TYPE_LIB).unwrap();
        let remove = |s: &str| call_hr(creator.as_ptr(), 13, &[to_wide_z(s).as_ptr() as u64]);
        assert_eq!(remove("Absent"), Err(TYPE_E_ELEMENTNOTFOUND));
        assert_eq!(call_hr(creator.as_ptr(), 13, &[0]), Err(E_INVALIDARG));
        let obsolete = add(&creator, "Obsolete", TKIND_ENUM);
        assert_eq!(remove("Obsolete"), Err(TYPE_E_INVALIDSTATE));
        drop(obsolete);
        let target = settings(&creator);
        let info = target.query_interface(&IID_TYPE_INFO).unwrap();
        let alias = add(&creator, "Alias", TKIND_ALIAS);
        let mut href = 0u32;
        call_hr(
            alias.as_ptr(),
            8,
            &[info.as_ptr() as u64, &raw mut href as u64],
        )
        .unwrap();
        assert_eq!(href, INFO_SIZE as u32);
        let desc = TypeDesc {
            vt: 29,
            value: href as usize,
        };
        call_hr(alias.as_ptr(), 17, &[&raw const desc as u64]).unwrap();
        let alias_info = alias.query_interface(&IID_TYPE_INFO).unwrap();
        let snapshot = (&*creator.as_ptr().cast::<View>()).revision().unwrap();
        let index_of = |object: &ComPtr| {
            let mut index = u32::MAX;
            call_hr(object.as_ptr(), 18, &[0, &raw mut index as u64]).unwrap();
            index
        };
        assert_eq!((index_of(&info), index_of(&alias_info)), (1, 2));
        remove("obsolete").unwrap();
        assert_eq!((index_of(&info), index_of(&alias_info)), (0, 1));
        assert_eq!(
            target.query_interface(&IID_TYPE_INFO).unwrap().as_ptr(),
            info.as_ptr()
        );
        assert_eq!(
            alias_info
                .query_interface(&IID_CREATE_INFO)
                .unwrap()
                .as_ptr(),
            alias.as_ptr()
        );
        let mut shifted = null_mut();
        call_hr(live.as_ptr(), 4, &[0, &raw mut shifted as u64]).unwrap();
        assert_eq!(shifted, info.as_ptr());
        crate::com::com_call_release(shifted);
        let mut current = u32::MAX;
        call_hr(
            alias.as_ptr(),
            8,
            &[info.as_ptr() as u64, &raw mut current as u64],
        )
        .unwrap();
        assert_eq!(href, current);
        let old = ComObj::<Library>::inner(snapshot.as_ptr().cast());
        assert_eq!(old.types[1].attr.guid, SETTINGS);
        assert_eq!(old.types[0].doc.name.as_deref(), Some("Obsolete"));
        drop((target, info, alias, alias_info, snapshot));
        assert_eq!(remove("Settings"), Err(TYPE_E_INVALIDSTATE));
        assert_eq!(com_call_slot_raw(live.as_ptr(), 3, &[]).unwrap() as u32, 2);
        let mut ptr = null_mut();
        call_hr(live.as_ptr(), 4, &[1, &raw mut ptr as u64]).unwrap();
        let alias = ComPtr::from_raw(ptr).unwrap();
        let mut target = null_mut();
        call_hr(alias.as_ptr(), 14, &[href as u64, &raw mut target as u64]).unwrap();
        let target = ComPtr::from_raw(target).unwrap();
        let mut attr: *mut TypeAttr = null_mut();
        call_hr(target.as_ptr(), 3, &[&raw mut attr as u64]).unwrap();
        assert_eq!((*attr).guid, SETTINGS);
        com_call_slot_raw(target.as_ptr(), 19, &[attr as u64]).unwrap();
        let new_type = add(&creator, "Front", TKIND_ENUM);
        let view = &*creator.as_ptr().cast::<View>();
        let mut image = view.edit().draft.revision().unwrap();
        assert_eq!(image.types[2].href, 3 * INFO_SIZE as u32);
        assert_eq!(image.metadata.custom[&Subject::Variable(0, 1)][0].0, CUSTOM);
        image.compact_references();
        let bytes = write::serialize(&image, &[]).unwrap();
        let loaded = msft::parse_msft(&bytes).unwrap();
        let mut storage = DescriptorStorage::default();
        let alias_desc = storage.desc(&loaded, loaded.types[1].data, 0).unwrap();
        assert_eq!((alias_desc.vt, alias_desc.value), (29, 0));
        drop((target, alias, new_type));
        remove("Alias").unwrap();
        remove("Settings").unwrap();
        assert_eq!(com_call_slot_raw(live.as_ptr(), 3, &[]).unwrap() as u32, 1);
    }
}

#[test]
fn msft_builder_invalid_descriptors_and_custom_data() {
    unsafe {
        let creator = create("", SYS_WIN64);
        let alias = add(&creator, "Alias", TKIND_ALIAS);
        let invalid = TypeDesc {
            vt: 0x4003,
            value: 0,
        };
        assert_eq!(
            call_hr(alias.as_ptr(), 17, &[&raw const invalid as u64]),
            Err(TYPE_E_TYPEMISMATCH)
        );
        let bad = [0x4003u64, 0, 0];
        assert_eq!(
            call_hr(
                creator.as_ptr(),
                14,
                &[&CUSTOM as *const Guid as u64, bad.as_ptr() as u64]
            ),
            Err(TYPE_E_UNSUPFORMAT)
        );
        let valid = [13u64, 0, 0];
        call_hr(
            creator.as_ptr(),
            14,
            &[&CUSTOM as *const Guid as u64, valid.as_ptr() as u64],
        )
        .unwrap();
        let view = &*creator.as_ptr().cast::<View>();
        let image = view.edit().draft.revision().unwrap();
        let code = image.metadata.custom[&Subject::Library][0].1;
        assert_eq!(
            DescriptorStorage::default().constant(&image, code).unwrap(),
            valid
        );
        let legacy = legacy_creator("");
        let interface = add(&legacy, "ITest", TKIND_INTERFACE);
        let function = FuncDesc {
            id: 7,
            kind: 1,
            invoke: 1,
            convention: 4,
            optional: -1,
            result: Element {
                ty: TypeDesc { vt: 25, value: 0 },
                ..Element::default()
            },
            ..FuncDesc::default()
        };
        call_hr(interface.as_ptr(), 9, &[0, &raw const function as u64]).unwrap();
        assert_eq!(call_hr(legacy.as_ptr(), 12, &[]), Err(TYPE_E_UNSUPFORMAT));
    }
}

#[test]
fn msft_loaded_library_identity_lives_through_last_view() {
    let temp = std::env::temp_dir().join(format!(
        "automation-identity-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&temp).unwrap();
    let dir = r"T:\OleAutomationIdentity";
    crate::path::add_mount(dir, &temp);
    let file = format!(r"{dir}\Identity.tlb");
    unsafe {
        let creator = create(&file, SYS_WIN64);
        drop(settings(&creator));
        call_hr(creator.as_ptr(), 12, &[]).unwrap();
        let open = |path: &str| {
            let mut object = null_mut();
            assert_eq!(
                LoadTypeLibEx(to_wide_z(path).as_ptr(), 2, &mut object),
                S_OK
            );
            ComPtr::from_raw(object).unwrap()
        };
        let lib = open(&file);
        let address = lib.as_usize();
        let again = open(&format!(r"{file}\1"));
        assert_eq!(again.as_usize(), address);
        let mut info = null_mut();
        call_hr(again.as_ptr(), 4, &[0, &raw mut info as u64]).unwrap();
        let info = ComPtr::from_raw(info).unwrap();
        let compiler = lib.query_interface(&IID_TYPE_COMP).unwrap();
        drop((again, lib));
        // A disk replacement cannot invalidate a live ITypeInfo. Even an
        // ITypeComp reference alone keeps the previous library alive.
        call_hr(creator.as_ptr(), 5, &[9, 4]).unwrap();
        call_hr(creator.as_ptr(), 12, &[]).unwrap();
        assert_eq!(open(&file).as_usize(), address);
        drop(info);
        assert_eq!(open(&file).as_usize(), address);
        drop(compiler);
        let current = open(&file);
        let attr = ComObj::inner(current.as_ptr().cast::<Lib>()).attr;
        assert_eq!((attr.major, attr.minor), (9, 4));
        drop(current);

        // Simultaneous cold loads publish exactly one identity. Each
        // worker retains its reference until all lookups have returned.
        let ready = std::sync::Barrier::new(4);
        let ids = std::thread::scope(|scope| {
            (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        ready.wait();
                        let loaded = image::acquire(&file);
                        ready.wait();
                        let (_, lib) = loaded.unwrap();
                        image::release(lib);
                        lib as usize
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert!(ids.iter().all(|id| *id == ids[0]));
        drop(creator);
    }
    std::fs::remove_file(temp.join("Identity.tlb")).unwrap();
    std::fs::remove_dir(temp).unwrap();
}

#[test]
fn msft_builder_property_links_and_hidden_parameter_count() {
    unsafe {
        let owner = create("", SYS_WIN64);
        let interface = add(&owner, "IValues", TKIND_INTERFACE);
        let scalar = TypeDesc { value: 0, vt: 3 };
        let mut args = [
            Element {
                ty: scalar,
                flags: 5,
                ..Element::default()
            },
            Element {
                ty: TypeDesc {
                    value: &raw const scalar as usize,
                    vt: 26,
                },
                flags: 10,
                ..Element::default()
            },
        ];
        for (index, (id, invoke, count)) in [(70, 2, 2), (71, 1, 0), (70, 4, 1), (70, 8, 1)]
            .into_iter()
            .enumerate()
        {
            let desc = FuncDesc {
                id,
                kind: 1,
                invoke,
                convention: 4,
                count,
                result: Element {
                    ty: TypeDesc { value: 0, vt: 25 },
                    ..Element::default()
                },
                params: args.as_ptr() as usize,
                ..FuncDesc::default()
            };
            call_hr(
                interface.as_ptr(),
                9,
                &[index as u64, &raw const desc as u64],
            )
            .unwrap();
            let names = [to_wide_z(if id == 70 { "Value" } else { "Reset" })];
            let ptr = names[0].as_ptr();
            call_hr(
                interface.as_ptr(),
                15,
                &[index as u64, &raw const ptr as u64, 1],
            )
            .unwrap();
            args[0].flags = 1;
        }
        let bytes = serialize(&owner);
        // Segment directory follows the help DLL offset and one HREFTYPE.
        let directory = 0x54 + 4 + 4;
        let info = dword(&bytes, directory).unwrap() as usize;
        let records = dword(&bytes, info + 4).unwrap() as usize;
        let mut cursor = records + 4;
        for (next, hidden) in [(3, 2), (1, 0), (0, 0), (2, 0)] {
            let bits = dword(&bytes, cursor + 16).unwrap();
            assert_eq!(bits >> 16, next);
            assert_eq!((bits >> 14) & 3, hidden);
            cursor += word(&bytes, cursor).unwrap() as usize;
        }
        assert_eq!(
            cursor,
            records + 4 + dword(&bytes, records).unwrap() as usize
        );
        let model = msft::parse_msft(&bytes).unwrap();
        assert_eq!(
            model.types[0]
                .members
                .iter()
                .map(|m| m.id)
                .collect::<Vec<_>>(),
            [70, 71, 70, 70]
        );
    }
}

#[test]
fn msft_builder_module_named_and_ordinal_entries() {
    unsafe {
        let creator = create("", SYS_WIN64);
        let module = add(&creator, "StringTools", TKIND_MODULE);
        let target = module.as_ptr();
        let file = to_wide_z("oleaut32.dll");
        let name = to_wide_z("SysStringLen");
        let parameter = Element {
            ty: TypeDesc { value: 0, vt: 8 },
            flags: 1,
            ..Element::default()
        };
        for (index, entry) in [name.as_ptr() as u64, 7].into_iter().enumerate() {
            let func = FuncDesc {
                id: 20 + index as i32,
                kind: 3,
                invoke: 1,
                convention: 4,
                count: 1,
                result: Element {
                    ty: TypeDesc { value: 0, vt: 19 },
                    ..Element::default()
                },
                params: &raw const parameter as usize,
                ..FuncDesc::default()
            };
            let slot = index as u64;
            call_hr(target, 9, &[slot, &raw const func as u64]).unwrap();
            let title = to_wide_z(["ByName", "ByNumber"][index]);
            let arg = to_wide_z("text");
            let names = [title.as_ptr(), arg.as_ptr()];
            call_hr(target, 15, &[slot, names.as_ptr() as u64, 2]).unwrap();
            call_hr(target, 18, &[slot, file.as_ptr() as u64, entry]).unwrap();
        }
        assert_eq!(
            call_hr(target, 18, &[0, to_wide_z("other.dll").as_ptr() as u64, 7]),
            Err(TYPE_E_NAMECONFLICT)
        );
        let read = module.query_interface(&IID_TYPE_INFO).unwrap();
        let lib = ComObj::new(
            library_vtable(),
            msft::parse_msft(&serialize(&creator)).unwrap(),
        );
        let info = info_at(lib, 0, false);
        for object in [read.as_ptr(), info.cast()] {
            for (id, ordinal) in [(20u64, u16::MAX), (21, 7)] {
                let mut dll = 1usize as *mut u16;
                let mut proc = 1usize as *mut u16;
                let mut ord = 1u16;
                let mut args = [
                    id,
                    2,
                    &raw mut dll as u64,
                    &raw mut proc as u64,
                    &raw mut ord as u64,
                ];
                assert_eq!(call_hr(object, 13, &args), Err(TYPE_E_ELEMENTNOTFOUND));
                assert!(dll.is_null() && proc.is_null() && ord == 0);
                args[1] = 1;
                call_hr(object, 13, &args).unwrap();
                assert_eq!(from_wide(dll), "oleaut32.dll");
                assert_eq!(ord, ordinal);
                if ordinal == 7 {
                    assert!(proc.is_null());
                } else {
                    assert_eq!(from_wide(proc), "SysStringLen");
                }
                SysFreeString(dll);
                SysFreeString(proc);
            }
        }
        assert_eq!(info_release(info), 0);
        assert_eq!(ComObj::release(lib), 0);
    }
}

#[test]
fn msft_builder_preserves_widl_null_variant_pointer_defaults() {
    unsafe {
        let creator = create("", SYS_WIN64);
        let ty = add(&creator, "IOptional", TKIND_INTERFACE);
        let nested = TypeDesc { vt: 12, value: 0 };
        let add = |payload| {
            let extra = [32u64, 12, payload, 0];
            let parameter = Element {
                ty: TypeDesc {
                    vt: 26,
                    value: &raw const nested as usize,
                },
                flags: 0x31,
                default: extra.as_ptr() as usize,
            };
            let func = FuncDesc {
                id: 12,
                kind: 1,
                invoke: 1,
                convention: 4,
                count: 1,
                optional: 1,
                params: &raw const parameter as usize,
                result: Element {
                    ty: TypeDesc { vt: 25, value: 0 },
                    ..Element::default()
                },
                ..FuncDesc::default()
            };
            call_hr(ty.as_ptr(), 9, &[0, &raw const func as u64])
        };
        assert_eq!(add(1), Err(TYPE_E_UNSUPFORMAT));
        add(0).unwrap();
        let names = [to_wide_z("Run"), to_wide_z("value")];
        let ptrs = names.each_ref().map(|s| s.as_ptr());
        call_hr(ty.as_ptr(), 15, &[0, ptrs.as_ptr() as u64, 2]).unwrap();
        let mut image = msft::parse_msft(&serialize(&creator)).unwrap();
        let method = &image.types[0].members[0];
        let Detail::Function { params, .. } = &method.detail else {
            panic!()
        };
        assert_eq!(params[0].default, Some(0xb000_0000));
        let desc = method.function(&image, false).unwrap();
        let param = &*(desc.value.params as *const Element);
        assert!(param.ty.is_variant_pointer());
        assert_eq!(
            (param.default as *const [u64; 4]).read_unaligned(),
            [32, 12, 0, 0]
        );
        let Detail::Function { params, .. } = &mut image.types[0].members[0].detail else {
            panic!()
        };
        params[0].ty = 0x8003_0003;
        assert_eq!(
            image.types[0].members[0].function(&image, false).err(),
            Some(TYPE_E_INVDATAREAD)
        );
    }
}

#[test]
fn msft_builder_compilers_track_live_revisions_and_identity() {
    unsafe {
        let creator = create("", SYS_WIN64);
        let live = creator.query_interface(&IID_TYPE_LIB).unwrap();
        let global = live.query_interface(&IID_TYPE_COMP).unwrap();
        let lookup = || {
            let mut info = null_mut();
            let mut local = null_mut();
            assert_eq!(
                compiler_bind_type(
                    global.as_ptr().cast(),
                    to_wide_z("Mode").as_ptr(),
                    0,
                    &mut info,
                    &mut local
                ),
                S_OK
            );
            (ComPtr::from_raw(info), ComPtr::from_raw(local))
        };
        let (before, nested) = lookup();
        assert!(before.is_none() && nested.is_none());
        let mode = add(&creator, "Mode", TKIND_ENUM);
        let readable = mode.query_interface(&IID_TYPE_INFO).unwrap();
        let (owner, compiler) = lookup();
        let (owner, compiler) = (owner.unwrap(), compiler.unwrap());
        assert_eq!(owner.as_ptr(), readable.as_ptr());
        assert_eq!(
            global
                .query_interface(&crate::com::IID_IUnknown)
                .unwrap()
                .as_ptr(),
            live.as_ptr()
        );
        assert_eq!(
            compiler
                .query_interface(&crate::com::IID_IUnknown)
                .unwrap()
                .as_ptr(),
            owner.as_ptr()
        );
        let bind = |scope: &ComPtr, name: &str| {
            let mut info = null_mut();
            let mut kind = u32::MAX;
            let mut descriptor = null_mut();
            assert_eq!(
                compiler_bind(
                    scope.as_ptr().cast(),
                    to_wide_z(name).as_ptr(),
                    0,
                    0,
                    &mut info,
                    &mut kind,
                    &mut descriptor,
                ),
                S_OK
            );
            (ComPtr::from_raw(info), kind, descriptor)
        };
        let (info, kind, nested) = bind(&global, "Mode");
        assert!(info.is_none() && kind == 3);
        let nested = ComPtr::from_raw(nested).unwrap();
        let mut item = variable(40, 3);
        let value = [3u64, 42, 0];
        item.kind = 2;
        item.value = value.as_ptr() as usize;
        call_hr(mode.as_ptr(), 14, &[0, &raw const item as u64]).unwrap();
        let rename =
            |name: &str| call_hr(mode.as_ptr(), 16, &[0, to_wide_z(name).as_ptr() as u64]).unwrap();
        rename("Old");
        let mut first_match = null_mut::<c_void>();
        let mut id = -1i32;
        let mut matches = 1u16;
        call_hr(
            live.as_ptr(),
            11,
            &[
                to_wide_z("Old").as_ptr() as u64,
                0,
                &raw mut first_match as u64,
                &raw mut id as u64,
                &raw mut matches as u64,
            ],
        )
        .unwrap();
        assert_eq!((matches, id, first_match), (1, 40, owner.as_ptr()));
        crate::com::com_call_release(first_match);
        let (first, kind, descriptor) = bind(&nested, "Old");
        let first = first.unwrap();
        assert_eq!((first.as_ptr(), kind), (owner.as_ptr(), 2));
        rename("New");
        let (missing, kind, null) = bind(&compiler, "Old");
        assert!(missing.is_none() && kind == 0 && null.is_null());
        let var = descriptor.cast::<VarDesc>();
        assert_eq!(((*var).value as *const [u64; 3]).read_unaligned(), value);
        com_call_slot_raw(first.as_ptr(), 21, &[var as u64]).unwrap();
        for scope in [&global, &nested, &compiler] {
            let (ty, kind, var) = bind(scope, "New");
            let ty = ty.unwrap();
            assert_eq!((ty.as_ptr(), kind), (owner.as_ptr(), 2));
            com_call_slot_raw(ty.as_ptr(), 21, &[var as u64]).unwrap();
        }
        drop((first, mode, owner, readable, nested));
        let delete = || call_hr(creator.as_ptr(), 13, &[to_wide_z("Mode").as_ptr() as u64]);
        assert_eq!(delete(), Err(TYPE_E_INVALIDSTATE));
        drop(compiler);
        delete().unwrap();
        let (after, nested) = lookup();
        assert!(after.is_none() && nested.is_none());
    }
}
