//! Read committed blob bytes without a checkout, filters, index updates or lazy fetches.

use dax_model::{Load, load_tmdl};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

pub(super) fn git(folder: &Path) -> Command {
    let mut cmd = Command::new("git");
    // A Git alias or hook may pass its own repository to child processes.
    // The revision must belong to the folder the caller actually supplied.
    for key in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        cmd.env_remove(key);
    }
    cmd.current_dir(folder).args([
        "--no-optional-locks",
        "--no-lazy-fetch",
        "--no-replace-objects",
    ]);
    cmd
}

fn output(folder: &Path, args: &[&str]) -> Result<String, String> {
    if crate::mcp::in_worker() && args[0] == "ls-tree" {
        let mut child = git(folder)
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("git ls-tree: {e}"))?;
        let mut tree = String::new();
        let read = child
            .stdout
            .take()
            .unwrap()
            .take(crate::mcp::MAX_COLLECTED as u64 + 1)
            .read_to_string(&mut tree);
        let status = child.wait().map_err(|e| format!("git ls-tree: {e}"))?;
        let size = read.map_err(|e| format!("git ls-tree: {e}"))?;
        crate::mcp::charge_input(size as u64, true).map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("git ls-tree failed: {status}"));
        }
        return Ok(tree);
    }
    let result = git(folder)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "git {}: {}",
            args[0],
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    String::from_utf8(result.stdout).map_err(|_| "Non-UTF-8 Git output.".into())
}

pub fn load(folder: &Path, revision: &str) -> Result<Load, String> {
    let mut files = Vec::new();
    let mut recipe = None;
    let mut templates = None;
    let prefix = output(folder, &["rev-parse", "--show-prefix"])?;
    let root = if crate::is_definition(Path::new(prefix.trim_end())) {
        "../"
    } else {
        ""
    };
    let recipe_path = format!("{root}{}", crate::FAMILIES);
    let template_path = format!("{root}{}", crate::TEMPLATES);
    read_paths(
        folder,
        revision,
        &[".", &recipe_path, &template_path],
        |path, regular| {
            let sidecar = path == recipe_path || path == template_path;
            if !regular || (path.starts_with("../") && !sidecar) {
                return Err(format!("Expected a regular file: {revision}:{path}"));
            }
            Ok(sidecar
                || Path::new(path)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("tmdl")))
        },
        |commit, path, text| {
            let entry = (format!("{commit}:{path}"), text);
            if path == recipe_path {
                recipe = Some(entry);
            } else if path == template_path {
                templates = Some(entry);
            } else {
                files.push(entry);
            }
        },
    )?;
    if files.is_empty() {
        return Err(format!(
            "No TMDL files under {} at {revision}.",
            folder.display()
        ));
    }
    let source = load_tmdl(
        files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    Ok(match recipe {
        Some((path, text)) => dax_semantics::families::compose_with_templates(
            source,
            &path,
            &text,
            templates.as_ref().map(|(p, t)| (p.as_str(), t.as_str())),
        ),
        None => source,
    })
}

pub fn commit(folder: &Path, revision: &str) -> Result<String, String> {
    output(
        folder,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
    )
    .map(|id| id.trim().to_owned())
}

pub fn read_files(
    folder: &Path,
    revision: &str,
    select: impl Fn(&str, bool) -> Result<bool, String>,
    visit: impl FnMut(&str, &str, String),
) -> Result<(), String> {
    read_paths(folder, revision, &["."], select, visit)
}

pub fn regular_blobs(
    folder: &Path,
    commit: &str,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let tree = output(folder, &["ls-tree", "-rz", commit, "--", "."])?;
    let mut blobs = std::collections::BTreeMap::new();
    for entry in tree.split_terminator('\0') {
        let (path, oid, regular) = tree_entry(entry)?;
        if regular {
            blobs.insert(path.to_owned(), oid.to_owned());
        }
    }
    Ok(blobs)
}

pub fn blob_text(folder: &Path, oid: &str) -> Result<String, String> {
    output(folder, &["cat-file", "blob", oid])
}

fn tree_entry(entry: &str) -> Result<(&str, &str, bool), String> {
    let (header, path) = entry
        .split_once('\t')
        .ok_or("Unexpected git ls-tree output.")?;
    let (mode, oid) = header.rsplit_once(' ').ok_or("Missing blob ID.")?;
    Ok((path, oid, matches!(mode, "100644 blob" | "100755 blob")))
}

fn read_paths(
    folder: &Path,
    revision: &str,
    paths: &[&str],
    select: impl Fn(&str, bool) -> Result<bool, String>,
    mut visit: impl FnMut(&str, &str, String),
) -> Result<(), String> {
    let id = commit(folder, revision)?;
    let commit = id.as_str();
    let mut args = vec!["ls-tree", "-rz", commit, "--"];
    args.extend_from_slice(paths);
    let tree = output(folder, &args)?;
    let mut blobs = Vec::new();
    for entry in tree.split_terminator('\0') {
        let (path, oid, regular) = tree_entry(entry)?;
        if select(path, regular)? {
            // Match read_folder: files before subdirectories at every depth.
            let mut order: Vec<_> = path.split('/').map(|part| (true, part)).collect();
            order.last_mut().unwrap().0 = false;
            blobs.push((order, oid, path));
        }
    }
    if blobs.is_empty() {
        return Ok(());
    }
    blobs.sort();
    let mut child = git(folder)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git cat-file: {e}"))?;
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let read = blobs.into_iter().try_for_each(|(_, oid, path)| {
        let text =
            read_blob(&mut input, &mut output, oid).map_err(|e| format!("{commit}:{path}: {e}"))?;
        visit(commit, path, text);
        Ok::<_, String>(())
    });
    drop(input);
    drop(output);
    let status = child.wait().map_err(|e| format!("git cat-file: {e}"))?;
    read?;
    if !status.success() {
        return Err(format!("git cat-file failed: {status}"));
    }
    Ok(())
}

fn read_blob(input: &mut impl Write, output: &mut impl BufRead, oid: &str) -> io::Result<String> {
    writeln!(input, "{oid}")?;
    let mut header = String::new();
    output.read_line(&mut header)?;
    let size = header
        .trim_end()
        .strip_prefix(&format!("{oid} blob "))
        .and_then(|n| n.parse::<u32>().ok())
        .ok_or_else(|| io::Error::other("Expected a locally available blob under 4 GiB."))?;
    crate::mcp::charge_input(u64::from(size), true)?;
    let mut text = String::new();
    output.take(u64::from(size)).read_to_string(&mut text)?;
    let mut end = [0];
    output.read_exact(&mut end)?;
    if end[0] != b'\n' {
        return Err(io::Error::other("Invalid git cat-file response."));
    }
    Ok(text)
}
