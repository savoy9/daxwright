use std::io::Read;
use std::path::{Component, Path, PathBuf};

pub(super) const ROOT: &str = "Start mcp with a folder or --root <app folder> to read files.";
const RELATIVE: &str =
    "Use a relative path inside the MCP startup folder or --root, without links.";

pub(super) fn resolve(root: &Path, name: &str) -> Result<PathBuf, String> {
    resolve_from(root, None, name)
}

pub(super) fn resolve_from(
    root: &Path,
    suite: Option<&Path>,
    name: &str,
) -> Result<PathBuf, String> {
    if name.is_empty() || name.contains([':', '\0']) || (!cfg!(windows) && name.contains('\\')) {
        return Err(RELATIVE.into());
    }
    let mut path = suite.and_then(Path::parent).unwrap_or(root).to_owned();
    if !path.starts_with(root) {
        return Err(RELATIVE.into());
    }
    for component in Path::new(name).components() {
        match component {
            Component::CurDir => continue,
            Component::ParentDir if suite.is_some() && path != root => {
                path.pop();
            }
            Component::Normal(part) if !part.to_string_lossy().ends_with([' ', '.']) => {
                path.push(part)
            }
            _ => return Err(RELATIVE.into()),
        }
        match path.symlink_metadata() {
            Ok(meta) if crate::is_link(&meta) => return Err(RELATIVE.into()),
            Ok(_) => {}
            // Git comparisons also need query folders deleted from the working tree.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot inspect MCP input: {e}")),
        }
    }
    Ok(path)
}

pub(super) fn query(root: Option<&Path>, name: &str) -> Result<String, String> {
    let path = resolve(root.ok_or(ROOT)?, name)?;
    crate::require_query_path(&path)?;
    read(&path, || Ok(()))
}

pub(crate) fn open(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(not(any(unix, windows)))]
    return Err(std::io::Error::other(
        "Pass text inline on platforms without no-follow file access.",
    ));
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || crate::is_link(&metadata) {
        return Err(std::io::Error::other(
            "Expected a regular file, not a link.",
        ));
    }
    Ok(file)
}

pub(super) fn read(path: &Path, check: impl Fn() -> Result<(), String>) -> Result<String, String> {
    read_limited(path, check, super::MAX_COLLECTED)
}

pub(super) fn read_limited(
    path: &Path,
    check: impl Fn() -> Result<(), String>,
    limit: usize,
) -> Result<String, String> {
    let mut file = open(path)
        .map_err(|e| format!("Cannot open MCP input. Use a regular file, not a link: {e}"))?;
    let mut bytes = Vec::new();
    let mut buf = [0; 16384];
    loop {
        check()?;
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Cannot read MCP input: {e}"))?;
        if n == 0 {
            return String::from_utf8(bytes).map_err(|e| format!("Cannot read MCP input: {e}"));
        }
        if bytes.len() + n > limit {
            return Err("MCP input exceeds 16 MiB across files.".into());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
}
