use std::{fs, path::Path, process::Command};

// Keep the original SPIR-V embedded in the PE. Prohibit reading build inputs,
// writing to the store or starting external converters. Metal system services
// remain available to build device pipelines from the loaded libraries.
fn sandbox(hidden: &[&Path], store: &Path, allowed: &[&Path]) -> Command {
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    let mut profile = String::from(
        r#"(version 1)
            (allow default)
            (deny network*)
            (deny file-read* (regex #"[.](spv|metal|air|glsl|slang|comp|vert|frag)$")
                (regex #"/(libmetalirconverter|libdxilconv|libdxcompiler|libspirv-cross)[^/]*[.]dylib$"))
            (deny file-write* (subpath (param "STORE")))
            (deny process-exec)
        "#,
    );
    for (i, input) in hidden.iter().enumerate() {
        cmd.arg("-D").arg(format!(
            "INPUT{i}={}",
            input.canonicalize().unwrap().display()
        ));
        profile.push_str(&format!(
            "(deny file-read* (subpath (param \"INPUT{i}\")))\n"
        ));
    }
    for (i, exe) in allowed.iter().enumerate() {
        cmd.arg("-D")
            .arg(format!("EXE{i}={}", exe.canonicalize().unwrap().display()));
        profile.push_str(&format!(
            "(allow process-exec (literal (param \"EXE{i}\")))\n"
        ));
    }
    cmd.arg("-D")
        .arg(format!("STORE={}", store.canonicalize().unwrap().display()))
        .arg("-p")
        .arg(profile);
    cmd
}

fn assert_blocked(mut cmd: Command) {
    let out = cmd.env("LC_ALL", "C").output().unwrap();
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("Operation not permitted"),
        "expected a sandbox denial for {cmd:?}: {out:?}"
    );
}

pub(super) fn playback(hidden: &[&Path], protected: &Path, allowed: &[&Path]) -> Command {
    let mut tool = sandbox(hidden, protected, allowed);
    tool.args(["/usr/bin/xcrun", "--version"]);
    assert_blocked(tool);
    for dir in hidden {
        let actual = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.is_file() && !p.is_symlink() && p.extension().is_none_or(|s| s != "spv"))
            .expect("regular input to test");
        let mut read = sandbox(hidden, protected, &[Path::new("/usr/bin/head")]);
        read.args(["/usr/bin/head", "-c", "1"]).arg(actual);
        assert_blocked(read);
    }
    let mut write = sandbox(hidden, protected, &[Path::new("/usr/bin/touch")]);
    write
        .arg("/usr/bin/touch")
        .arg(protected.join("unexpected-write"));
    assert_blocked(write);
    eprintln!(
        "sandbox denied xcrun, reads under {hidden:?} and writes under {}",
        protected.display()
    );
    let mut cmd = sandbox(hidden, protected, allowed);
    cmd.arg(allowed[0]);
    cmd
}
