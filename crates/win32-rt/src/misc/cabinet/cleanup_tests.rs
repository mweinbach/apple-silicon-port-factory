// Regression cases for the list consumed by Cabinet ordinal 4.
use super::*;
use crate::misc::cabinet::DeleteExtractedFiles;
use std::ptr::{addr_of, addr_of_mut, null_mut};

#[test]
fn cleanup_removes_published_members_and_preserves_session_outputs() {
    let root = TempRoot::new();
    let _mount = scoped_mount_for_test(PREFIX, &root.0);
    fs::write(root.0.join("input.cab"), cabinet(&[b"one", b"sub\\two"])).unwrap();
    let mut s = session(DEST);
    s.Operation = EXTRACT_FILLFILELIST | EXTRACT_EXTRACTFILES;
    let mut raw = vec![0xa5u8; std::mem::size_of::<SESSION>() + 2];
    unsafe {
        let p = raw.as_mut_ptr().add(1).cast::<SESSION>();
        p.write_unaligned(s);
        assert_eq!(Extract(p, CAB.as_ptr()), S_OK);
        let done = p.read_unaligned();
        assert_eq!(done.FileCount, 2);
        assert_eq!(done.FileSize, 8);
        assert!(!done.FileList.is_null());
        for name in ["out/one", "out/sub/two"] {
            assert_eq!(fs::read(root.0.join(name)).unwrap(), b"test");
        }
        crate::teb::set_last_error(0x7788);
        DeleteExtractedFiles(p);
        assert_eq!(crate::teb::last_error(), 0x7788);
        assert!(addr_of!((*p).FileList).read_unaligned().is_null());
        assert_eq!(addr_of!((*p).FileCount).read_unaligned(), done.FileCount);
        assert_eq!(addr_of!((*p).FileSize).read_unaligned(), done.FileSize);
        assert_eq!(
            addr_of!((*p).CurrentFile).read_unaligned(),
            done.CurrentFile
        );
        assert!(!root.0.join("out/one").exists());
        assert!(!root.0.join("out/sub/two").exists());
        assert!(root.0.join("out/sub").is_dir());
        assert!(root.0.join("input.cab").is_file());
        DeleteExtractedFiles(p);
        assert_eq!(crate::teb::last_error(), 0x7788);
        assert_eq!([raw[0], raw[raw.len() - 1]], [0xa5, 0xa5]);
    }
}

#[test]
fn cleanup_only_uses_successful_extractions_even_when_caller_edits_doextract() {
    let root = TempRoot::new();
    let _mount = scoped_mount_for_test(PREFIX, &root.0);
    fs::write(root.0.join("input.cab"), cabinet(&[b"one", b"two"])).unwrap();
    fs::write(root.0.join("out/two"), b"pre-existing").unwrap();
    let mut s = session(DEST);
    s.Operation = EXTRACT_FILLFILELIST;
    unsafe {
        assert_eq!(Extract(&mut s, CAB.as_ptr()), S_OK);
        let two = s.FileList;
        addr_of_mut!((*two).DoExtract).write_unaligned(FALSE);
        s.Operation = EXTRACT_EXTRACTFILES;
        assert_eq!(Extract(&mut s, CAB.as_ptr()), S_OK);
        assert!(root.0.join("out/one").is_file());
        DeleteExtractedFiles(&mut s);
        assert!(s.FileList.is_null());
        assert!(!root.0.join("out/one").exists());
        assert_eq!(fs::read(root.0.join("out/two")).unwrap(), b"pre-existing");
    }
}

#[test]
fn cleanup_rejects_substitutions_edited_outputs_and_foreign_or_cyclic_lists() {
    let root = TempRoot::new();
    let _mount = scoped_mount_for_test(PREFIX, &root.0);
    let out = root.0.join("out");
    fs::write(
        root.0.join("input.cab"),
        cabinet(&[b"one", b"two", b"three", b"four"]),
    )
    .unwrap();
    let mut s = session(DEST);
    s.Operation = EXTRACT_FILLFILELIST | EXTRACT_EXTRACTFILES;
    unsafe {
        assert_eq!(Extract(&mut s, CAB.as_ptr()), S_OK);
        let first = s.FileList;
        let next = first.read_unaligned().next;
        addr_of_mut!((*first).next).write_unaligned(first);
        DeleteExtractedFiles(&mut s);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_DATA);
        assert_eq!(s.FileList, first);
        assert_eq!(fs::read(out.join("four")).unwrap(), b"test");
        addr_of_mut!((*first).next).write_unaligned(next);
        fs::rename(out.join("one"), out.join("original")).unwrap();
        fs::write(out.join("one"), b"test").unwrap();
        fs::write(out.join("two"), b"edited").unwrap();
        fs::rename(out.join("three"), out.join("third")).unwrap();
        symlink(out.join("two"), out.join("three")).unwrap();
        DeleteExtractedFiles(&mut s);
        assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
        assert!(s.FileList.is_null());
        assert!(out.join("one").exists());
        assert!(out.join("original").exists());
        assert_eq!(fs::read(out.join("two")).unwrap(), b"edited");
        assert!(out.join("three").is_symlink());
        assert!(!out.join("four").exists());
        let mut foreign = FILELIST {
            FileName: b"one\0".as_ptr().cast_mut(),
            next: null_mut(),
            DoExtract: FALSE,
        };
        s.FileList = &mut foreign;
        DeleteExtractedFiles(&mut s);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_DATA);
        assert_eq!(s.FileList, addr_of_mut!(foreign));
        assert_eq!(fs::read(out.join("one")).unwrap(), b"test");
        DeleteExtractedFiles(null_mut());
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
    }
}
