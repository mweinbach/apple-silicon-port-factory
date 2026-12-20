//! Read the arm64 load commands once per image. Only system libraries may
//! resolve outside the app. Staging flattens private dylibs into Frameworks.
use super::macos_bundle::{is_macho_file, parse_vtool_macos_versions};
use crate::bundle_common::set_executable_mode;
use anyhow::{ensure, Context, Result};
use dxil_metal::precompiled::os_version;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) fn checked(cmd: &mut Command) -> Result<String> {
    let out = cmd.output().with_context(|| format!("running {cmd:?}"))?;
    ensure!(
        out.status.success(),
        "{cmd:?} failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?)
}

#[derive(Default)]
pub(crate) struct Links {
    pub(crate) id: Option<String>,
    pub(crate) deps: Vec<String>,
    pub(crate) rpaths: Vec<String>,
}

pub(crate) fn inspect(file: &Path) -> Result<Links> {
    let text = checked(
        Command::new("otool")
            .args(["-arch", "arm64", "-l"])
            .arg(file),
    )?;
    ensure!(
        text.contains("Load command "),
        "missing load commands in {}",
        file.display()
    );
    let mut result = Links::default();
    let mut command = "";
    for line in text.lines().map(str::trim) {
        if let Some(cmd) = line.strip_prefix("cmd ") {
            command = cmd;
        } else if let Some(value) = line
            .strip_prefix("name ")
            .or_else(|| line.strip_prefix("path "))
        {
            let path = value
                .rsplit_once(" (offset ")
                .context("invalid otool path")?
                .0;
            match command {
                "LC_ID_DYLIB" => result.id = Some(path.to_owned()),
                "LC_RPATH" => result.rpaths.push(path.to_owned()),
                cmd if cmd.ends_with("_DYLIB") => {
                    if !path.starts_with("/System/Library/") && !path.starts_with("/usr/lib/") {
                        result.deps.push(path.to_owned());
                    }
                }
                _ => {}
            }
        }
    }
    Ok(result)
}

fn expand(value: &str, loader: &Path, macos: &Path) -> Option<PathBuf> {
    let path = Path::new(value);
    for (prefix, base) in [("@loader_path", loader), ("@executable_path", macos)] {
        if let Ok(rel) = path.strip_prefix(prefix) {
            return Some(base.join(rel));
        }
    }
    path.is_absolute().then(|| path.to_owned())
}

fn resolve(dep: &str, loader: &Path, macos: &Path, paths: &[PathBuf]) -> Option<PathBuf> {
    if let Some(name) = dep.strip_prefix("@rpath/") {
        paths.iter().map(|p| p.join(name)).find(|p| p.is_file())
    } else {
        expand(dep, loader, macos).filter(|p| p.is_file())
    }
}

pub(crate) fn check_image(file: &Path) -> Result<()> {
    ensure!(is_macho_file(file), "not a Mach-O file: {}", file.display());
    let archs = checked(Command::new("lipo").arg("-archs").arg(file))?;
    ensure!(
        archs.split_whitespace().any(|a| a == "arm64"),
        "missing arm64: {}",
        file.display()
    );
    let text = checked(
        Command::new("vtool")
            .args(["-arch", "arm64", "-show-build"])
            .arg(file),
    )?;
    let versions = parse_vtool_macos_versions(&text);
    ensure!(
        !versions.is_empty(),
        "missing macOS build version: {}",
        file.display()
    );
    for (min, _) in versions {
        ensure!(
            os_version(&min)? <= os_version(dxil_metal::compiler::DEFAULT_MIN_MACOS)?,
            "{} requires macOS {min} above the app deployment target",
            file.display()
        );
    }
    Ok(())
}

pub(super) fn verify(contents: &Path) -> Result<usize> {
    let root = contents.canonicalize()?;
    let macos = root.join("MacOS");
    let mut files = BTreeMap::new();
    let native_xattrs = crate::bundle_common::volume_supports_native_xattrs(&root);
    for dir in [&macos, &root.join("Frameworks")] {
        if !dir.exists() {
            continue;
        }
        for entry in fs::read_dir(dir)? {
            let file = entry?.path();
            if file.is_dir() || crate::bundle_common::is_appledouble_sidecar(&file, native_xattrs) {
                continue;
            }
            check_image(&file)?;
            files.insert(file.canonicalize()?, inspect(&file)?);
        }
    }
    ensure!(!files.is_empty(), "no Mach-O images");
    // A dylib sees its loader chain's run paths. Unreferenced libraries
    // (dlopen) are checked in the runner's context as well.
    let runner_paths: Vec<_> = files
        .get(&macos.join("port-runner"))
        .into_iter()
        .flat_map(|links| &links.rpaths)
        .filter_map(|p| expand(p, &macos, &macos))
        .collect();
    let mut stack = Vec::new();
    for (file, links) in &files {
        ensure!(
            file.starts_with(&root),
            "external Mach-O {}",
            file.display()
        );
        let inherited = if links.id.is_some() {
            runner_paths.clone()
        } else {
            Vec::new()
        };
        stack.push((file.clone(), inherited, Vec::new()));
    }
    while let Some((file, inherited, mut chain)) = stack.pop() {
        if chain.contains(&file) {
            continue;
        }
        chain.push(file.clone());
        let links = files
            .get(&file)
            .with_context(|| format!("unverified dependency {}", file.display()))?;
        let loader = file.parent().unwrap();
        let paths: Vec<_> = links
            .rpaths
            .iter()
            .filter_map(|p| expand(p, loader, &macos))
            .chain(inherited)
            .collect();
        for dep in &links.deps {
            let target = resolve(dep, loader, &macos, &paths)
                .with_context(|| format!("{}: unresolved {dep}", file.display()))?
                .canonicalize()?;
            ensure!(
                dep.starts_with('@') && target.starts_with(&root),
                "{}: external dependency {dep}",
                file.display()
            );
            stack.push((target, paths.clone(), chain.clone()));
        }
    }
    Ok(files.len())
}

pub(super) fn relocate(src: &Path, dst: &Path) -> Result<()> {
    let mut sources = BTreeMap::new();
    let mut queue = vec![(src.to_owned(), dst.to_owned(), Vec::new())];
    while let Some((source, file, inherited)) = queue.pop() {
        let canonical = source.canonicalize()?;
        if let Some(previous) = sources.insert(file.clone(), canonical.clone()) {
            ensure!(
                previous == canonical,
                "conflicting sources for {}",
                file.display()
            );
            continue;
        }
        check_image(&file)?;
        let links = inspect(&file)?;
        let loader = source.parent().unwrap();
        let frameworks = file.parent().unwrap();
        let macos = frameworks.parent().unwrap().join("MacOS");
        let mut paths: Vec<_> = links
            .rpaths
            .iter()
            .filter_map(|p| expand(p, loader, &macos))
            .chain(inherited)
            .collect();
        paths.push(loader.to_owned());
        let mut cmd = Command::new("install_name_tool");
        let id = format!("@rpath/{}", file.file_name().unwrap().to_string_lossy());
        let mut change = links
            .id
            .as_deref()
            .context("expected a dylib install name")?
            != id;
        if change {
            cmd.args(["-id", &id]);
        }
        for dep in links.deps {
            let name = Path::new(&dep)
                .file_name()
                .context("invalid dylib dependency")?;
            let target = frameworks.join(name);
            let origin = resolve(&dep, loader, &macos, &paths).with_context(|| {
                format!("{}: missing transitive dependency {dep}", source.display())
            })?;
            if !target.exists() {
                fs::copy(&origin, &target)?;
                set_executable_mode(&target)?;
            } else if !sources.contains_key(&target) {
                ensure!(
                    fs::read(&origin)? == fs::read(&target)?,
                    "conflicting dependencies for {dep}"
                );
            }
            queue.push((origin, target, paths.clone()));
            let new = format!("@loader_path/{}", name.to_string_lossy());
            if dep != new {
                cmd.args(["-change", &dep, &new]);
                change = true;
            }
        }
        if change {
            checked(cmd.arg(&file))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_nonzero_tools_are_errors() {
        for name in ["lipo", "vtool", "otool"] {
            assert!(checked(Command::new(name).env("PATH", "")).is_err());
            assert!(checked(Command::new(name).arg("/no/such/image")).is_err());
        }
    }

    #[test]
    fn resolves_load_commands_and_rewrites_transitive_dylibs() {
        let tmp = crate::bundle_common::TempDirGuard::create_unique("relocation").unwrap();
        let contents = tmp.path().join("Demo.app/Contents");
        let macos = contents.join("MacOS");
        let fw = contents.join("Frameworks");
        fs::create_dir_all(&macos).unwrap();
        fs::create_dir_all(&fw).unwrap();
        let build = |name: &str, code: &str, args: &[&str]| {
            let input = tmp.path().join(format!("{name}.c"));
            fs::write(&input, code).unwrap();
            checked(
                Command::new("clang")
                    .current_dir(tmp.path())
                    .args([
                        "-arch",
                        "arm64",
                        "-mmacosx-version-min=27.0",
                        "-Wl,-headerpad_max_install_names",
                    ])
                    .arg(input)
                    .args(args)
                    .args(["-o", name]),
            )
            .unwrap();
        };
        build(
            "b.dylib",
            "int b(void){return 3;}",
            &["-dynamiclib", "-install_name", "@rpath/b.dylib"],
        );
        build(
            "a.dylib",
            "extern int b(void); int a(void){return b();}",
            &["-dynamiclib", "-install_name", "@rpath/a.dylib", "b.dylib"],
        );
        let a = fw.join("a.dylib");
        fs::copy(tmp.path().join("a.dylib"), &a).unwrap();
        let err = verify(&contents).unwrap_err();
        assert!(
            err.to_string().contains("unresolved @rpath/b.dylib"),
            "{err:#}"
        );
        relocate(&tmp.path().join("a.dylib"), &a).unwrap();
        assert_eq!(inspect(&a).unwrap().deps, ["@loader_path/b.dylib"]);
        build(
            "port-runner",
            "extern int a(void); int main(void){return a();}",
            &["a.dylib", "-Wl,-rpath,@executable_path/../Frameworks"],
        );
        fs::copy(tmp.path().join("port-runner"), macos.join("port-runner")).unwrap();
        assert_eq!(verify(&contents).unwrap(), 3);
        fs::remove_file(fw.join("b.dylib")).unwrap();
        assert!(verify(&contents).is_err());
    }
}
