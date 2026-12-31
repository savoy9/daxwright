use dax_model::Load;
use std::collections::HashSet;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;
use zip::unstable::read::ZipIterable;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 16;

pub fn is_model(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bim") || ext.eq_ignore_ascii_case("vpax"))
        && !path.is_dir()
}

pub fn require_folder(path: &Path) -> Result<(), String> {
    if is_model(path) {
        return Err(format!(
            "{} is read-only. This operation requires a TMDL folder.",
            path.display()
        ));
    }
    Ok(())
}

pub fn load(path: &Path) -> Result<Load, String> {
    let read = || -> Result<Load, Box<dyn std::error::Error>> {
        let info = path.symlink_metadata()?;
        if !info.is_file() || info.len() > MAX_BYTES {
            return Err("Expected a regular model file at most 64 MiB".into());
        }
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Model file exceeds 64 MiB".into());
        }
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bim"))
        {
            return Ok(dax_model::load_bim(std::str::from_utf8(&bytes)?)?);
        }
        package(&bytes, MAX_BYTES)
    };
    read().map_err(|e| format!("Cannot load {}: {e}", path.display()))
}

fn package(bytes: &[u8], mut remaining: u64) -> Result<Load, Box<dyn std::error::Error>> {
    // Count before indexing, preserve duplicate names and check local headers.
    let mut archive = ZipIterable::try_new(Cursor::new(bytes), Default::default())?
        .enforce_header_consistency(true);
    if archive.len() > MAX_ENTRIES {
        return Err("Too many VPAX entries (maximum 16)".into());
    }
    let mut files = archive.files_with_cloned_reader(Default::default())?;
    let mut seen = HashSet::new();
    let (mut bim, mut metadata) = (None, None);
    while let Some(file) = files.next() {
        let file = file?;
        let name = std::str::from_utf8(file.name_raw())?.to_ascii_lowercase();
        if !file.is_file() || !seen.insert(name.clone()) {
            return Err("Expected unique, regular VPAX files".into());
        }
        let target = match name.as_str() {
            "model.bim" => Some(&mut bim),
            "daxmodel.json" => Some(&mut metadata),
            "daxvpaview.json"
            | "compatabilitymode.txt"
            | "compatibilitymode.txt"
            | "[content_types].xml" => None,
            _ => return Err("Unexpected VPAX entry name".into()),
        };
        let size = file.size();
        remaining = remaining
            .checked_sub(size)
            .ok_or("VPAX exceeds the unpacked size limit")?;
        if let Some(target) = target {
            let mut text = String::new();
            let actual = file.take(size + 1).read_to_string(&mut text)?;
            if actual as u64 != size {
                return Err("Incorrect VPAX entry size".into());
            }
            *target = Some(text);
        }
    }
    Ok(dax_model::vpax::load(bim.as_deref(), metadata.as_deref())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn archive(names: &[&str]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for name in names {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(br#"{"model":{}}"#).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn bounds_all_parts_and_rejects_ambiguous_or_nested_names() {
        let files = archive(&["Model.bim", "DaxVpaView.json"]);
        assert!(package(&files, 24).is_ok());
        assert!(package(&files, 23).is_err());
        for bad in ["../Model.bim", "a\\b", "/Model.bim", "model.BIM", "other"] {
            assert!(package(&archive(&["Model.bim", bad]), MAX_BYTES).is_err());
        }
        let names: Vec<_> = (0..=MAX_ENTRIES).map(|i| i.to_string()).collect();
        let files = archive(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(
            package(&files, MAX_BYTES)
                .unwrap_err()
                .to_string()
                .contains("Too many")
        );
    }
}
