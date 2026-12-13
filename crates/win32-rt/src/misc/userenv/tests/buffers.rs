use super::*;
use memory::{
    VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS,
    PAGE_READWRITE,
};

#[test]
fn profile_blocks_and_expansions_respect_protected_guest_siblings() {
    let _profile = GuestVar::set("USERPROFILE", r"C:\users\Guest");
    let _name = GuestVar::set("WineUserenv_Guard", "Local ✓");
    let source = "%WineUserenv_Guard%";
    let expected = "Local ✓";
    unsafe {
        let page =
            VirtualAlloc(null_mut(), 16384, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE).cast::<u8>();
        assert!(!page.is_null());
        std::ptr::write_bytes(page, 0xcc, 16384);
        let block = page.add(1).cast::<LPVOID>();
        let flags = page.add(13).cast::<u32>();
        let count = page.add(21).cast::<u32>();
        let ansi = page.add(33);
        let wide = page.add(97).cast::<u16>();
        let directory = page.add(181).cast::<u16>();
        count.write_unaligned(1024);
        let a = format!("{source}\0");
        std::ptr::copy_nonoverlapping(a.as_ptr(), ansi, a.len());
        for (index, ch) in to_wide_z(source).iter().enumerate() {
            wide.add(index).write_unaligned(*ch);
        }
        let guard = page.add(4096);
        let mut old = 0;
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old),
            TRUE
        );
        assert_eq!(CreateEnvironmentBlock(block, null_mut(), FALSE), TRUE);
        assert_eq!(GetProfileType(flags), TRUE);
        assert_eq!(GetProfilesDirectoryW(directory, count), TRUE);
        assert_eq!(
            ExpandEnvironmentStringsForUserA(null_mut(), ansi, ansi, 64),
            TRUE
        );
        assert_eq!(
            ExpandEnvironmentStringsForUserW(null_mut(), wide, wide, 40),
            TRUE
        );
        assert_eq!(
            CreateEnvironmentBlock(guard.sub(7).cast(), null_mut(), TRUE),
            FALSE
        );
        assert_eq!(teb::last_error(), ERROR_NOACCESS);
        assert_eq!(GetProfileType(guard.sub(1).cast()), FALSE);
        assert_eq!(teb::last_error(), ERROR_NOACCESS);
        assert_eq!(GetProfilesDirectoryW(guard.sub(1).cast(), count), FALSE);
        assert_eq!(teb::last_error(), ERROR_NOACCESS);
        assert_eq!(GetProfilesDirectoryA(ansi, guard.sub(3).cast()), FALSE);
        assert_eq!(teb::last_error(), ERROR_NOACCESS);
        assert_eq!(
            ExpandEnvironmentStringsForUserA(null_mut(), ansi, guard.sub(3), 64),
            FALSE
        );
        assert_eq!(teb::last_error(), ERROR_NOACCESS);
        assert_eq!(
            ExpandEnvironmentStringsForUserW(null_mut(), guard.sub(1).cast(), wide, 40),
            FALSE
        );
        assert_eq!(teb::last_error(), ERROR_NOACCESS);
        assert_eq!(
            VirtualProtect(guard.cast(), 4096, PAGE_READWRITE, &mut old),
            TRUE
        );
        assert_eq!(flags.read_unaligned(), 0);
        let dir = strings::from_wide(directory);
        assert!(!dir.is_empty());
        assert_eq!(
            dir.encode_utf16().count() + 1,
            count.read_unaligned() as usize
        );
        assert_eq!(strings::from_ansi(ansi), expected);
        assert_eq!(strings::from_wide(wide), expected);
        assert_eq!(DestroyEnvironmentBlock(block.read_unaligned()), TRUE);
        for i in [0, 9, 12, 17, 20, 25, 32, 96, 180, 4089, 4093, 4095, 4096] {
            assert_eq!(page.add(i).read(), 0xcc);
        }
        assert_eq!(VirtualFree(page.cast(), 0, MEM_RELEASE), TRUE);
    }
}
