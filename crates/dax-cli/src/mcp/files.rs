use std::io::Read;
use std::path::{Component, Path, PathBuf};

pub(super) const ROOT: &str = "Start mcp with a folder or --root <app folder> to read files.";
const RELATIVE: &str =
    "Use a relative path inside the MCP startup folder or --root, without links.";

pub(super) fn resolve(root: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name.contains([':', '\0']) || (!cfg!(windows) && name.contains('\\')) {
        return Err(RELATIVE.into());
    }
    let mut path = root.to_owned();
    for component in Path::new(name).components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(part) if !part.to_string_lossy().ends_with([' ', '.']) => {
                path.push(part)
            }
            _ => return Err(RELATIVE.into()),
        }
        match path.symlink_metadata() {
            Ok(meta) if link(&meta) => return Err(RELATIVE.into()),
            Ok(_) => {}
            // Git comparisons also need query folders deleted from the working tree.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot inspect MCP input: {e}")),
        }
    }
    Ok(path)
}

pub(crate) fn link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

pub(super) fn query(root: Option<&Path>, name: &str) -> Result<String, String> {
    let path = resolve(root.ok_or(ROOT)?, name)?;
    crate::require_query_path(&path)?;
    read(&path, || Ok(()))
}

pub(super) fn read(path: &Path, check: impl Fn() -> Result<(), String>) -> Result<String, String> {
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
    return Err("Pass text inline on platforms without no-follow file access.".into());
    let mut file = options
        .open(path)
        .map_err(|e| format!("Cannot open MCP input. Use a regular file, not a link: {e}"))?;
    let metadata = file
        .metadata()
        .map_err(|e| format!("Cannot inspect MCP input: {e}"))?;
    if !metadata.is_file() || link(&metadata) {
        return Err("Expected a regular file, not a link.".into());
    }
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
        if bytes.len() + n > super::MAX_COLLECTED {
            return Err("MCP input file exceeds 16 MiB.".into());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
}
