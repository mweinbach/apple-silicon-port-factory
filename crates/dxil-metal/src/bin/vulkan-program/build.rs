use super::{report, text, Probe, Result};
use dxil_metal::{
    native::parse_target,
    spirv_metal::MetalToolchain,
    vulkan_shader::program::Group,
    vulkan_store::{
        digest,
        programs::{self, Package, Validation},
    },
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Hash original bytes, including byte order. Check again on consumption in
/// Package::build. A path is never the identity of a program input.
fn index(path: &Path, root: bool, files: &mut BTreeMap<String, PathBuf>) -> Result<()> {
    let kind = fs::symlink_metadata(path)?.file_type();
    if kind.is_dir() {
        let mut paths = fs::read_dir(path)?
            .map(|e| e.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        paths.sort();
        for file in paths {
            index(&file, false, files)?;
        }
    } else if !kind.is_file() {
        return Err(format!("unexpected non-file {}", path.display()).into());
    } else if root || path.extension().is_some_and(|s| s == "spv") {
        files
            .entry(digest(&fs::read(path)?))
            .or_insert_with(|| path.to_owned());
    }
    Ok(())
}

fn select(input: &Path, lists: &[PathBuf], mut wanted: BTreeSet<String>) -> Result<Vec<Group>> {
    if lists.is_empty() {
        if !wanted.is_empty() || !fs::symlink_metadata(input)?.is_file() {
            return Err("use --programs for a directory or label selection".into());
        }
        return Ok(vec![programs::single(&fs::read(input)?)?]);
    }
    let all = wanted.is_empty();
    let mut seen = BTreeSet::new();
    let mut selected = Vec::new();
    for path in lists {
        for group in serde_json::from_slice::<Vec<Group>>(&fs::read(path)?)? {
            group.validate()?;
            if !seen.insert(group.label.clone()) {
                return Err(format!("ambiguous program label {:?}", group.label).into());
            }
            if all || wanted.remove(&group.label) {
                selected.push(group);
            }
        }
    }
    if selected.is_empty() || !wanted.is_empty() {
        return Err(format!("empty selection or missing program labels {wanted:?}").into());
    }
    Ok(selected)
}

// Send the exact buffer we translate to the validator. Inherit diagnostics
// and always reap the child, including on a rejected/truncated stdin write.
pub(super) fn validate(
    tool: &Path,
    environment: &str,
    scalar: bool,
    bytes: &[u8],
) -> io::Result<()> {
    let mut cmd = Command::new(tool);
    cmd.args(["--target-env", environment]);
    if scalar {
        cmd.arg("--scalar-block-layout");
    }
    let mut child = cmd
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("starting {}: {e}", tool.display())))?;
    let wrote = child.stdin.take().unwrap().write_all(bytes);
    let status = child.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "SPIR-V validation failed ({status})"
        )));
    }
    wrote
}

fn loader<'a>(
    input: &Path,
    validator: &'a Path,
    rules: &'a Validation,
) -> Result<impl FnMut(&str) -> io::Result<Vec<u8>> + 'a> {
    rules.check()?;
    let mut files = BTreeMap::new();
    index(input, true, &mut files)?;
    Ok(move |id: &str| {
        let file = files
            .get(id)
            .ok_or_else(|| io::Error::other(format!("missing original module {id}")))?;
        let bytes = fs::read(file)?;
        validate(
            validator,
            &rules.target_env,
            rules.scalar_block_layout,
            &bytes,
        )
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", file.display())))?;
        Ok(bytes)
    })
}

pub(super) fn reproduce(root: &Path, args: &[OsString]) -> Result<Value> {
    let (input, tool) = match args {
        [input] => (input, Path::new("spirv-val")),
        [input, option, tool] if option == "--spirv-val" => (input, Path::new(tool)),
        _ => return Err("expected reproduce DIR INPUT [--spirv-val PATH]".into()),
    };
    let package = Package::open(root)?;
    package.verify_rebuild(loader(
        Path::new(input),
        tool,
        &package.inventory().validation,
    )?)?;
    report(&package, Probe::Files, true)
}

pub(super) fn source_options<'a>(
    args: &'a [OsString],
    mut extra: impl FnMut(&str, &'a OsString) -> Result<()>,
) -> Result<(&'a Path, &'a Path, Validation)> {
    let mut output = None;
    let mut validator = None;
    let mut environment = None;
    let mut scalar = false;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        if flag == "--scalar-block-layout" && !scalar {
            scalar = true;
            continue;
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {flag:?}"))?;
        match text(flag)? {
            "--out" if output.is_none() => output = Some(Path::new(value)),
            "--spirv-val" if validator.is_none() => validator = Some(Path::new(value)),
            "--target-env" if environment.is_none() => environment = Some(text(value)?),
            flag => extra(flag, value)?,
        }
    }
    let output = output.ok_or("missing --out")?;
    let validator = validator.unwrap_or_else(|| Path::new("spirv-val"));
    let rules = Validation {
        target_env: environment.unwrap_or("vulkan1.3").to_owned(),
        scalar_block_layout: scalar,
    };
    rules.check()?;
    Ok((output, validator, rules))
}

pub(super) fn run(input: &Path, args: &[OsString]) -> Result<Value> {
    let mut lists = Vec::new();
    let mut labels = BTreeSet::new();
    let mut target = None;
    let mut emit = None;
    let (output, validator, rules) = source_options(args, |flag, value| {
        match flag {
            "--programs" => lists.push(PathBuf::from(value)),
            "--label" if labels.insert(text(value)?.to_owned()) => (),
            "--emit-msl" if emit.is_none() => emit = Some(Path::new(value)),
            "--target" if target.is_none() => target = Some(parse_target(text(value)?)?),
            _ => return Err(format!("unexpected or repeated build option {flag:?}").into()),
        }
        Ok(())
    })?;
    let target = target.ok_or("missing --target")?;
    for dir in Some(output).into_iter().chain(emit) {
        if dir.try_exists()?
            || dir.is_symlink()
            || !dir
                .parent()
                .is_some_and(|p| p.as_os_str().is_empty() || p.is_dir())
        {
            return Err(format!(
                "expected a new directory under an existing parent: {}",
                dir.display()
            )
            .into());
        }
    }
    if emit == Some(output) {
        return Err("keep MSL outside the program package".into());
    }
    let groups = select(input, &lists, labels)?;
    let read = loader(input, validator, &rules)?;
    let tools = MetalToolchain::discover(target)?;
    let (package, sources) = Package::build(&groups, &tools, rules.clone(), read)?;
    if let Some(dir) = emit {
        fs::create_dir(dir)?;
        for (id, msl) in sources {
            fs::write(dir.join(format!("{id}.metal")), msl)?;
        }
    }
    package.export(output)?;
    report(&package, Probe::Files, false)
}
