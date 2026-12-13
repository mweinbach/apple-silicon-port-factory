//! Generates the per-DLL export tables of win32-rt.
//!
//! Every `pub [unsafe] extern "win64" fn NAME` (and `context_capturing_export!`
//! / `win64_varargs_thunk!` definition) in a DLL's source files becomes an
//! export named `NAME`. Code after the first `#[cfg(test)]` is ignored.
//!
//! Tables (`$OUT_DIR/<table>_exports.rs`, each an `&[Export]` expression):
//! * `kernel32` <- src/kernel32/*.rs, src/sync.rs, src/unwind.rs
//! * `ntdll`    <- src/ntdll.rs
//! * `ucrt`     <- src/ucrt/*.rs
//! * `msvcrt`, `advapi32` <- src/<name>.rs
//! * `user32`   <- src/user32/*.rs
//! * `misc_<dll>` <- src/misc/<dll>.rs (one builtin DLL per file)

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn module_path(src_root: &Path, file: &Path) -> String {
    let rel = file.strip_prefix(src_root).unwrap().with_extension("");
    let mut parts: Vec<String> = rel.iter().map(|c| c.to_string_lossy().into_owned()).collect();
    if parts.last().is_some_and(|l| l == "mod") {
        parts.pop();
    }
    let mut s = String::from("crate");
    for p in parts {
        s.push_str("::");
        s.push_str(&p);
    }
    s
}

fn parse_macro_ident_list(block: &str, names: &mut Vec<String>) {
    let list_part = block.split_once(';').map(|(_, rhs)| rhs).unwrap_or(block);
    for raw in list_part.split(',') {
        let ident: String = raw
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !ident.is_empty()
            && !ident.starts_with("dispatch_")
            && !ident.starts_with("aw2_")
            && !names.contains(&ident)
        {
            names.push(ident);
        }
    }
}

fn scan_exports(src: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in src.lines() {
        let t = line.trim_start();
        // Macro-generated exports can be listed via `// @exports a b c` or extracted
        // automatically from `failing!(...)` / `win64_stubs!(...)` below.
        if let Some(r) = t.strip_prefix("// @exports ") {
            for s in r.split_whitespace() {
                let sym = s.to_string();
                if !names.contains(&sym) {
                    names.push(sym);
                }
            }
            continue;
        }
        // Only top-level items (no indentation) are exports.
        if t.len() != line.len() {
            continue;
        }
        let rest = if let Some(r) = t.strip_prefix("pub unsafe extern \"win64\" fn ") {
            r
        } else if let Some(r) = t.strip_prefix("pub extern \"win64\" fn ") {
            r
        } else if let Some(r) = t.strip_prefix("context_capturing_export!(") {
            r
        } else if let Some(r) = t.strip_prefix("win64_varargs_thunk!(") {
            r
        } else {
            continue;
        };
        let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if !name.is_empty() && !name.starts_with("dispatch_") && !name.starts_with("aw2_") && !names.contains(&name) {
            names.push(name);
        }
    }
    // Also auto-extract identifiers from top-level `failing!(...)` and `win64_stubs!(...)` blocks.
    for prefix in ["failing!(", "win64_stubs!("] {
        let mut rem = src;
        while let Some(pos) = rem.find(prefix) {
            let after = &rem[pos + prefix.len()..];
            if let Some(end) = after.find(");") {
                parse_macro_ident_list(&after[..end], &mut names);
                rem = &after[end + 2..];
            } else {
                break;
            }
        }
    }
    names
}

fn contains_ident(line: &str, ident: &str) -> bool {
    let bytes = line.as_bytes();
    let needle = ident.as_bytes();
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut off = 0;
    while let Some(pos) = line[off..].find(ident) {
        let start = off + pos;
        let end = start + needle.len();
        let left_ok = start == 0 || !is_id(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_id(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        off = start + 1;
    }
    false
}

fn find_first_cfg_test_attr(src: &str) -> Option<usize> {
    let mut offset = 0usize;
    for line in src.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("//") {
            let code = trimmed.split("//").next().unwrap_or("");
            if let Some(pos) = code.find("#[cfg(test)]") {
                let lead = line.len() - trimmed.len();
                return Some(offset + lead + pos);
            }
        }
        offset += line.len();
    }
    None
}

fn check_forbidden_imports(file: &Path, src: &str) {
    for (idx, line) in src.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            continue;
        }
        let code = trimmed.split("//").next().unwrap_or("");
        for forbidden in ["objc2_metal", "aw2_data"] {
            if contains_ident(code, forbidden) {
                panic!(
                    "win32-rt build.rs: forbidden `{forbidden}` reference in {}:{} — Metal 4 calls belong in d3d12-metal and AW2 data belongs in games/alan-wake-2",
                    file.display(),
                    idx + 1
                );
            }
        }
    }
}

fn check_misc_contract(file: &Path, before_test: &str, misc_mod_src: &str, stem: &str) {
    let has_const_or_static = |name: &str| {
        before_test.lines().any(|line| {
            let t = line.trim_start();
            !t.starts_with("//")
                && (t.starts_with(&format!("pub static {name}"))
                    || t.starts_with(&format!("pub const {name}")))
        })
    };
    if !has_const_or_static("EXTRA_EXPORTS") {
        panic!(
            "win32-rt build.rs: {} is missing `pub static/const EXTRA_EXPORTS` before #[cfg(test)]",
            file.display()
        );
    }
    if !has_const_or_static("ORDINALS") {
        panic!(
            "win32-rt build.rs: {} is missing `pub static/const ORDINALS` before #[cfg(test)]",
            file.display()
        );
    }
    let mod_decl = format!("pub mod {stem};");
    if !misc_mod_src.lines().any(|l| l.trim() == mod_decl) {
        panic!(
            "win32-rt build.rs: `{mod_decl}` not found in crates/win32-rt/src/misc/mod.rs for {}",
            file.display()
        );
    }
}

fn scan(file: &Path) -> Vec<String> {
    let src = fs::read_to_string(file).unwrap_or_default();
    check_forbidden_imports(file, &src);
    let (before_test, after_test) = match find_first_cfg_test_attr(&src) {
        Some(pos) => (&src[..pos], &src[pos + "#[cfg(test)]".len()..]),
        None => (src.as_str(), ""),
    };
    if !after_test.is_empty() {
        let lost = scan_exports(after_test);
        if !lost.is_empty() {
            panic!(
                "win32-rt build.rs: {} export(s) appear AFTER #[cfg(test)] in {} and would be silently dropped: {}. Move #[cfg(test)] to the bottom of the file.",
                lost.len(),
                file.display(),
                lost.join(", ")
            );
        }
    }
    scan_exports(before_test)
}

fn write_if_changed(path: PathBuf, content: String) {
    if fs::read_to_string(&path).ok().as_ref() != Some(&content) {
        fs::write(path, content).unwrap();
    }
}

fn table(out: &Path, src_root: &Path, name: &str, files: &[PathBuf]) {
    let mut seen = std::collections::HashSet::new();
    let mut s = String::from("&[\n");
    for f in files {
        println!("cargo:rerun-if-changed={}", f.display());
        let m = module_path(src_root, f);
        for n in scan(f) {
            if !seen.insert(n.clone()) {
                panic!("duplicate export {n} in table {name} ({})", f.display());
            }
            writeln!(s, "    crate::Export {{ name: \"{n}\", ptr: crate::Ptr({m}::{n} as *const ()) }},").unwrap();
        }
    }
    s.push(']');
    write_if_changed(out.join(format!("{name}_exports.rs")), s);
}

fn rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "rs")).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn main() {
    if std::env::var("TARGET").as_deref() == Ok("x86_64-apple-darwin") {
        // The Intel CoreMedia overlay uses @rpath/libswiftCoreMedia.dylib.
        // Unit test binaries link independently of the port-loader host.
        println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    }
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
    wine_exports(&root, &out);
    println!("cargo:rerun-if-changed={}", root.join("kernel32").display());
    println!("cargo:rerun-if-changed={}", root.join("ucrt").display());
    println!("cargo:rerun-if-changed={}", root.join("misc").display());

    let mut k32 = rs_files(&root.join("kernel32"));
    k32.push(root.join("sync.rs"));
    k32.push(root.join("unwind.rs"));
    table(&out, &root, "kernel32", &k32);
    table(&out, &root, "ntdll", &[root.join("ntdll.rs")]);
    table(&out, &root, "ucrt", &rs_files(&root.join("ucrt")));
    for n in ["msvcrt", "advapi32"] {
        table(&out, &root, n, &[root.join(format!("{n}.rs"))]);
    }
    println!("cargo:rerun-if-changed={}", root.join("user32").display());
    table(&out, &root, "user32", &rs_files(&root.join("user32")));

    // misc/<dll>.rs -> one table per DLL plus a list for misc::dlls().
    let misc_mod_path = root.join("misc/mod.rs");
    println!("cargo:rerun-if-changed={}", misc_mod_path.display());
    let misc_mod_src = fs::read_to_string(&misc_mod_path).unwrap_or_default();
    let mut list = String::from("&[\n");
    for f in rs_files(&root.join("misc")) {
        let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
        if stem == "mod" {
            continue;
        }
        let raw_misc = fs::read_to_string(&f).unwrap_or_default();
        let before_test = match find_first_cfg_test_attr(&raw_misc) {
            Some(pos) => &raw_misc[..pos],
            None => raw_misc.as_str(),
        };
        check_misc_contract(&f, before_test, &misc_mod_src, &stem);
        table(&out, &root, &format!("misc_{stem}"), &[f.clone()]);
        writeln!(
            list,
            "    (\"{stem}.dll\", include!(concat!(env!(\"OUT_DIR\"), \"/misc_{stem}_exports.rs\")) as &'static [crate::Export], crate::misc::{stem}::EXTRA_EXPORTS, crate::misc::{stem}::ORDINALS),"
        )
        .unwrap();
    }
    list.push(']');
    write_if_changed(out.join("misc_dlls.rs"), list);
}

// The same parser feeds the offline source catalog.
#[path = "../port-manifest/src/wine.rs"]
#[allow(dead_code)]
mod wine;

fn wine_exports(root: &Path, out: &Path) {
    let path = root.join("../../..").join(wine::FILE);
    println!("cargo:rerun-if-changed={}", path.display());
    println!("cargo:rerun-if-changed=../port-manifest/src/wine.rs");
    let data = fs::read_to_string(path).expect("read Wine declaration inventory");
    let rows = wine::parse(&data).unwrap_or_else(|e| panic!("{e}"));
    let mut code = String::from("&[\n");
    let mut index = 0;
    for row in rows {
        let wine::Route::Stub { syscall, name } = row.route else { continue };
        let module = if syscall { row.module.trim_end_matches(".dll") } else { row.module };
        let target = match name {
            Some(value) => format!(r#"Some(b"{value}\0")"#),
            None => "None".to_owned(),
        };
        writeln!(code, r#"Stub {{ thunk: invoke::<{index}>, dll: {:?}, key: {:?}, module: b"{module}\0", target: {target}, ordinal: {} }},"#, row.module, row.key, row.ordinal.unwrap_or(0)).unwrap();
        index += 1;
    }
    code.push(']');
    write_if_changed(out.join("wine_stubs.rs"), code);
}
