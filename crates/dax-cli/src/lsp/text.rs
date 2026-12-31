use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub fn path(uri: &str, project: bool) -> Result<PathBuf, String> {
    let raw = uri
        .strip_prefix("file://")
        .ok_or("Expected a local file URI.")?;
    let raw = raw.strip_prefix("localhost").unwrap_or(raw);
    if !raw.starts_with('/') || raw.contains(['?', '#']) {
        return Err("Expected a local file URI without a query or fragment.".into());
    }
    let decoded = percent_decode_str(raw)
        .decode_utf8()
        .map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let decoded = decoded[1..].replace('/', "\\");
    let path = PathBuf::from(&*decoded);
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return Err("Expected a local drive path.".into());
    }
    if !path.is_absolute()
        || path
            .components()
            .any(|p| p == std::path::Component::ParentDir)
    {
        return Err("Expected an absolute file URI without parent components.".into());
    }
    if project {
        // The project resolver matches visible paths, including directory links.
        #[cfg(windows)]
        let path = PathBuf::from(format!(r"\\?\{}", path.display()));
        return Ok(path);
    }
    // A new buffer may not have been saved yet. Canonicalize the existing
    // parent so Windows drive case and verbatim prefixes match the loader.
    if !path.is_symlink() && path.try_exists().map_err(|e| e.to_string())? {
        return path.canonicalize().map_err(|e| e.to_string());
    }
    let parent = path.parent().ok_or("Expected a file.")?;
    Ok(parent
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join(path.file_name().ok_or("Expected a file.")?))
}

#[derive(Clone, Copy, Default)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
}

#[derive(Clone, Copy, Deserialize, Serialize, Default)]
pub struct Position {
    line: usize,
    character: usize,
}

pub struct Text {
    pub value: String,
    starts: Vec<usize>,
}

impl Text {
    pub fn new(value: String) -> Self {
        let mut starts = vec![if value.starts_with('\u{feff}') { 3 } else { 0 }];
        for (i, b) in value.bytes().enumerate() {
            if b == b'\n' || b == b'\r' && value.as_bytes().get(i + 1) != Some(&b'\n') {
                starts.push(i + 1);
            }
        }
        Self { value, starts }
    }

    pub fn position(&self, byte: u32, encoding: Encoding) -> Position {
        let byte = byte as usize;
        let line = self
            .starts
            .partition_point(|&start| start <= byte)
            .saturating_sub(1);
        let prefix = &self.value[self.starts[line].min(byte)..byte];
        let prefix = prefix.strip_suffix('\r').unwrap_or(prefix);
        Position {
            line,
            character: match encoding {
                Encoding::Utf8 => prefix.len(),
                Encoding::Utf16 => prefix.encode_utf16().count(),
            },
        }
    }

    pub fn offset(&self, position: Position, encoding: Encoding) -> Option<usize> {
        let Some(&start) = self.starts.get(position.line) else {
            return Some(self.value.len());
        };
        let end = self
            .starts
            .get(position.line + 1)
            .copied()
            .unwrap_or(self.value.len());
        let line = self.value[start..end].trim_end_matches(['\r', '\n']);
        let mut units = 0;
        for (i, ch) in line.char_indices() {
            if units == position.character {
                return Some(start + i);
            }
            units += match encoding {
                Encoding::Utf8 => ch.len_utf8(),
                Encoding::Utf16 => ch.len_utf16(),
            };
            if units > position.character {
                return None;
            }
        }
        Some(start + line.len())
    }
}
