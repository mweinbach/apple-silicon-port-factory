use super::*;
use crate::advapi32::RegSetValueExW;

fn dword(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn qword(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn resource_list() -> [u8; 60] {
    let mut raw = [0u8; 60];
    dword(&mut raw, 0, 1); // Full descriptor count
    dword(&mut raw, 12, 0x10001);
    dword(&mut raw, 16, 2); // Partial descriptors
    raw[20] = 3; // memory
    qword(&mut raw, 24, 0x1_0000_0040);
    dword(&mut raw, 32, 32);
    raw[40] = 2; // IRQ
    raw[41] = 3;
    dword(&mut raw, 48, 12);
    qword(&mut raw, 52, 127);
    raw
}

struct Node(Arc<local::Node>);
impl Node {
    fn new(name: &str) -> Self {
        Self(local::create(name, true, [0; 16], None, 0, false).unwrap())
    }
    fn install(&self, data: &[u8]) {
        let path = format!(r"{ENUM}\{}\LogConf", self.0.id);
        let key = OwnedKey(open(HKLM, &path, KEY_READ_WRITE, OPEN_ALWAYS).unwrap());
        unsafe {
            assert_eq!(
                RegSetValueExW(
                    key.0,
                    to_wide_z("BootConfig").as_ptr(),
                    0,
                    8,
                    data.as_ptr(),
                    data.len() as u32
                ),
                0
            );
        }
    }
}
impl Drop for Node {
    fn drop(&mut self) {
        let _ = local::remove(&self.0, None);
    }
}

#[test]
fn registry_backed_configurations_have_independent_handles() {
    let node = Node::new("resource_test");
    let inst = node.0.inst;
    unsafe {
        let mut log = 0xccccusize;
        assert_eq!(CM_Get_First_Log_Conf(&mut log, inst, 3), NO_MORE_CONFIG);
        assert_eq!(
            CM_Add_Empty_Log_Conf(&mut log, inst, 0x2000, 0),
            CR_ACCESS_DENIED
        );
        assert_eq!(
            CM_Add_Empty_Log_Conf(&mut log, inst, 2, 0),
            INVALID_PRIORITY
        );
        assert_eq!(log, 0xcccc);
        node.install(&resource_list());
        assert_eq!(CM_Get_First_Log_Conf(null_mut(), inst, 3), CR_SUCCESS);
        assert_eq!(CM_Get_First_Log_Conf(&mut log, inst, 3), CR_SUCCESS);
        assert_eq!(CM_Get_Next_Log_Conf(null_mut(), log, 0), NO_MORE_CONFIG);
        assert_eq!(CM_Free_Log_Conf(log, 0), CR_ACCESS_DENIED);
        let mut priority = 123;
        assert_eq!(CM_Get_Log_Conf_Priority(log, &mut priority, 0), CR_SUCCESS);
        assert_eq!(priority, 1);
        let (mut desc, mut kind, mut size) = (0, 42, 0);
        assert_eq!(
            CM_Get_Next_Res_Des(&mut desc, log, 0, &mut kind, 0),
            CR_SUCCESS
        );
        assert_eq!(kind, 1);
        assert_eq!(CM_Get_Res_Des_Data_Size(&mut size, desc, 0), CR_SUCCESS);
        assert_eq!(size, 32);
        assert_eq!(CM_Free_Log_Conf_Handle(desc), INVALID_CONFIG);
        assert_eq!(CM_Free_Log_Conf_Handle(log), CR_SUCCESS);
        assert_eq!(CM_Free_Log_Conf_Handle(log), INVALID_CONFIG);
        let mut data = [0xccu8; 34];
        let p = data.as_mut_ptr().add(1);
        assert_eq!(CM_Get_Res_Des_Data(desc, p, size - 1, 0), CR_BUFFER_SMALL);
        assert_eq!(data, [0xcc; 34]);
        assert_eq!(CM_Get_Res_Des_Data(desc, p, size, 0), CR_SUCCESS);
        assert_eq!(packed::dword(&data, 5), 36);
        assert_eq!(packed::qword(&data, 9), 0x1_0000_0040);
        assert_eq!(packed::qword(&data, 17), 0x1_0000_005f);
        assert_eq!((data[0], data[33]), (0xcc, 0xcc));
        node.install(&[1, 0, 0, 0]); // Does not corrupt the existing descriptor snapshot.
        assert_eq!(CM_Get_First_Log_Conf(null_mut(), inst, 3), CR_INVALID_DATA);
        let mut irq = 0;
        assert_eq!(
            CM_Get_Next_Res_Des(&mut irq, desc, 4, null_mut(), 0),
            CR_SUCCESS
        );
        assert_eq!(CM_Free_Res_Des(null_mut(), irq, 0), CR_ACCESS_DENIED);
        assert_eq!(CM_Get_Res_Des_Data_Size(&mut size, irq, 1), CR_SUCCESS);
        assert_eq!(size, 20);
        assert_eq!(CM_Get_Res_Des_Data_Size(&mut size, irq, 0), CR_SUCCESS);
        assert_eq!(size, 24);
        assert_eq!(
            CM_Get_Next_Res_Des(&mut irq, irq, 0, &mut kind, 0),
            NO_MORE_DESCRIPTORS
        );
        assert_eq!(CM_Free_Res_Des_Handle(irq), CR_SUCCESS);
        assert_eq!(CM_Free_Res_Des_Handle(desc), CR_SUCCESS);
        assert_eq!(
            CM_Get_Res_Des_Data_Size(&mut size, desc, 0),
            INVALID_DESCRIPTOR
        );
        assert_eq!(size, 24);
    }
}

#[test]
fn conflicting_resources_preserve_requested_detail_fields() {
    let node = Node::new("resource_owner");
    let other = Node::new("resource_reader");
    node.install(&resource_list());
    let mut mem = [0u8; 32];
    dword(&mut mem, 4, 36);
    qword(&mut mem, 8, 0x1_0000_005f);
    qword(&mut mem, 16, 0x1_0000_0061);
    unsafe {
        let mut flag = -1;
        assert_eq!(
            CM_Detect_Resource_Conflict(node.0.inst, 1, mem.as_ptr(), 32, &mut flag, 0),
            CR_SUCCESS
        );
        assert_eq!(flag, FALSE);
        assert_eq!(
            CM_Detect_Resource_Conflict(other.0.inst, 1, mem.as_ptr(), 32, &mut flag, 0),
            CR_SUCCESS
        );
        assert_eq!(flag, TRUE);
        let mut list = 0;
        assert_eq!(
            CM_Query_Resource_Conflict_List(&mut list, other.0.inst, 1, mem.as_ptr(), 32, 0, NULL),
            CR_SUCCESS
        );
        let mut count = 0;
        assert_eq!(CM_Get_Resource_Conflict_Count(list, &mut count), CR_SUCCESS);
        assert_eq!(count, 1);
        let mut details = [0xccu8; 554];
        let p = details.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(552);
        p.add(4).cast::<u32>().write_unaligned(11);
        let before = details;
        assert_eq!(CM_Get_Resource_Conflict_DetailsW(list, 1, p), 0x3a);
        assert_eq!(details, before);
        assert_eq!(CM_Get_Resource_Conflict_DetailsW(list, 0, p), CR_SUCCESS);
        assert_eq!(packed::dword(&details, 9), node.0.inst);
        assert_eq!(packed::dword(&details, 25), 0xcccccccc);
        assert_eq!((details[0], details[553]), (0xcc, 0xcc));
        let descriptor = p.add(16).cast::<usize>().read_unaligned();
        assert_eq!(crate::strings::from_wide(p.add(28).cast()), node.0.id);
        assert_eq!(CM_Free_Resource_Conflict_Handle(list), CR_SUCCESS);
        assert_eq!(CM_Get_Resource_Conflict_Count(list, &mut count), 0x39);
        assert_eq!(
            CM_Get_Res_Des_Data_Size(&mut count, descriptor, 0),
            CR_SUCCESS
        );
        assert_eq!(count, 32);
        assert_eq!(CM_Free_Res_Des_Handle(descriptor), CR_SUCCESS);
    }
}

#[test]
fn configuration_decoder_rejects_short_records_and_groups_alternatives() {
    let allocated = resource_list();
    for n in 0..allocated.len() {
        assert!(packed::allocated(&allocated[..n], 3).is_err());
    }
    let mut raw = [0u8; 136];
    dword(&mut raw, 0, 136);
    dword(&mut raw, 28, 1);
    dword(&mut raw, 36, 3);
    raw[41] = 128;
    dword(&mut raw, 48, 0x2000);
    for (offset, option, low) in [(72, 0, 0x1000), (104, 8, 0x2000)] {
        raw[offset] = option;
        raw[offset + 1] = 3;
        dword(&mut raw, offset + 8, 0x20);
        dword(&mut raw, offset + 12, 16);
        qword(&mut raw, offset + 16, low);
        qword(&mut raw, offset + 24, low + 63);
    }
    let items = packed::requirements(&raw).unwrap();
    assert_eq!(items[0].priority, 0x2000);
    assert_eq!(items[0].descriptors.len(), 1);
    let mem = &items[0].descriptors[0].bytes;
    assert_eq!(mem.len(), 32 + 2 * 36);
    assert_eq!(packed::dword(mem, 0), 2);
    assert_eq!(packed::qword(mem, 32), !15u64);
    assert_eq!(packed::qword(mem, 80), 0x2000);
    assert!(packed::validate(1, mem).is_ok());
    raw[104 + 1] = 4;
    assert!(packed::requirements(&raw).is_err());
}
