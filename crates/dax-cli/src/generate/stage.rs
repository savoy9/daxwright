use super::Files;
use crate::read_text;
use dax_contract::Outcome;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const MANIFEST: &str = "daxwright.generated.json";
const PBISM: &str = "definition.pbism";
const ITEM_FILES: &[&str] = &[
    PBISM,
    ".platform",
    "diagramLayout.json",
    "item.metadata.json",
    "item.config.json",
];

pub(super) fn include_item_files(source: &Path, files: &mut Files) -> Result<(), String> {
    if !crate::is_definition(source) {
        return Ok(());
    }
    let root = crate::model_root(source)?;
    for &name in ITEM_FILES {
        let path = root.join(name);
        match read_text(&path) {
            Ok(text) => {
                files.insert(name.into(), text);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if name == PBISM {
                    if root
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("SemanticModel"))
                    {
                        return Err(format!("Missing required {}.", path.display()));
                    }
                    return Ok(());
                }
            }
            Err(e) => return Err(format!("Cannot read {}: {e}", path.display())),
        }
    }
    let metadata = files.contains_key("item.metadata.json");
    if metadata != files.contains_key("item.config.json")
        || metadata && files.contains_key(".platform")
    {
        return Err(
            "Use either .platform or a complete item.metadata.json and item.config.json pair."
                .into(),
        );
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    files: Files,
}

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

pub(super) fn key(relative: &Path) -> Result<String, String> {
    let mut names = Vec::new();
    for part in relative {
        let name = part.to_str().ok_or("Non-UTF-8 file name.")?;
        if name.contains(['\\', ':']) {
            return Err(format!("Invalid staged path: {name}."));
        }
        names.push(name);
    }
    Ok(names.join("/"))
}

pub(super) fn destination(source: &Path, output: &Path) -> Result<PathBuf, String> {
    let name = output
        .file_name()
        .ok_or("Expected a dedicated output directory.")?;
    let parent = output.parent().unwrap();
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let parent = parent
        .canonicalize()
        .map_err(|e| format!("Output parent {}: {e}", parent.display()))?;
    let path = parent.join(name);
    let resolved = match path.symlink_metadata() {
        Ok(m) if m.is_dir() && !link(&m) => path.canonicalize().map_err(|e| e.to_string())?,
        Ok(_) => return Err("Expected a directory, not a link or file, for --output.".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => path,
        Err(e) => return Err(e.to_string()),
    };
    if resolved.starts_with(source) || source.starts_with(&resolved) {
        return Err("Source and output directories must not overlap.".into());
    }
    Ok(resolved)
}

fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

// Walk the actual tree, never open paths supplied by a manifest.
fn collect(root: &Path, dir: &Path, files: &mut Files) -> io::Result<()> {
    let count = files.len();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let meta = path.symlink_metadata()?;
        if link(&meta) {
            return Err(io::Error::other(format!(
                "Unexpected link: {}",
                path.display()
            )));
        }
        if meta.is_dir() {
            collect(root, &path, files)?;
        } else if meta.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("tmdl"))
        {
            let name = key(path.strip_prefix(root).unwrap()).map_err(io::Error::other)?;
            files.insert(name, read_text(&path)?);
        } else {
            return Err(io::Error::other(format!(
                "Unexpected file: {}",
                path.display()
            )));
        }
    }
    if files.len() == count {
        return Err(io::Error::other(format!(
            "Unexpected empty directory: {}",
            dir.display()
        )));
    }
    Ok(())
}

pub(super) fn read(output: &Path) -> Result<Files, String> {
    let mut files = Files::new();
    let fail = |e: io::Error| format!("Cannot verify {}: {e}", output.display());
    match output.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(files),
        Err(e) => return Err(fail(e)),
        Ok(m) if !m.is_dir() || link(&m) => {
            return Err("Expected a regular stage directory.".into());
        }
        Ok(_) => (),
    }
    let mut entries = fs::read_dir(output).map_err(fail)?.peekable();
    if entries.peek().is_none() {
        return Ok(files);
    }
    for entry in entries {
        let entry = entry.map_err(fail)?;
        let meta = entry.path().symlink_metadata().map_err(fail)?;
        if !link(&meta)
            && meta.is_file()
            && let Some(name) = entry.file_name().to_str()
            && ITEM_FILES.contains(&name)
        {
            files.insert(name.into(), read_text(&entry.path()).map_err(fail)?);
            continue;
        }
        if link(&meta)
            || !(entry.file_name() == MANIFEST && meta.is_file()
                || entry.file_name() == "definition" && meta.is_dir())
        {
            return Err(format!(
                "Unowned output: {}. Choose a dedicated directory.",
                entry.path().display()
            ));
        }
    }
    let text = read_text(&output.join(MANIFEST)).map_err(fail)?;
    let manifest: Manifest = serde_json::from_str(&text).map_err(|e| format!("{MANIFEST}: {e}"))?;
    if manifest.format != 1 {
        return Err(format!("Unknown {MANIFEST} format."));
    }
    collect(output, &output.join("definition"), &mut files).map_err(fail)?;
    for (path, text) in &files {
        if manifest.files.get(path) != Some(&digest(text)) {
            return Err(format!(
                "Edited or unowned staged file: {path}. Restore it before regenerating."
            ));
        }
    }
    if let Some(path) = manifest.files.keys().find(|p| !files.contains_key(*p)) {
        return Err(format!(
            "Missing staged file: {path}. Restore it before regenerating."
        ));
    }
    Ok(files)
}

fn populate(next: &Path, files: &Files) -> io::Result<()> {
    let mut directory = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
    directory.recursive(false).create(next)?;
    let mut manifest = Manifest {
        format: 1,
        files: Files::new(),
    };
    for (name, text) in files {
        let path = next.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, text)?;
        manifest.files.insert(name.clone(), digest(text));
    }
    fs::write(
        next.join(MANIFEST),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )
}

pub(super) fn publish(
    output: &Path,
    old: &Files,
    files: &Files,
    source: &Path,
) -> Result<Outcome, String> {
    let temp = tempfile::tempdir_in(output.parent().unwrap()).map_err(|e| e.to_string())?;
    let next = temp.path().join("next");
    let previous = temp.path().join("previous");
    populate(&next, files).map_err(|e| format!("Cannot stage definition: {e}"))?;
    if read(&next)? != *files || super::build(source)? != *files {
        return Err("Source or candidate changed while staging.".into());
    }
    let replace = output.try_exists().map_err(|e| e.to_string())?;
    if replace {
        fs::rename(output, &previous).map_err(|e| format!("Cannot move previous stage: {e}"))?;
    }
    let result = read(&previous).and_then(|actual| {
        if actual != *old {
            return Err("Output changed while staging.".into());
        }
        fs::rename(&next, output).map_err(|e| format!("Cannot publish stage: {e}"))
    });
    if let Err(reason) = result {
        if replace && let Err(e) = fs::rename(&previous, output) {
            let _ = temp.keep();
            return Err(format!(
                "{reason} Cannot restore {}: {e}",
                previous.display()
            ));
        }
        return Err(reason);
    }
    let leftover = temp.path().display().to_string();
    Ok(match temp.close() {
        Ok(()) => Outcome::Ok { engine: None },
        Err(e) => Outcome::Degraded {
            reason: format!("Stage written, but cleanup failed at {leftover}: {e}"),
            engine: None,
        },
    })
}
