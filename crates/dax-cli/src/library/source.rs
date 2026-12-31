pub(super) mod public;

use crate::{TEMPLATES, git, read_text};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
pub(super) struct Manifest {
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "daxlibDependencies")]
    pub public: BTreeMap<String, String>,
}

pub(super) struct Release {
    pub commit: String,
    pub digest: String,
}

pub(super) struct Package {
    pub manifest: Manifest,
    pub functions: String,
    pub templates: BTreeMap<String, String>,
    pub license: Option<String>,
    pub prefix: String,
    pub release: Option<Release>,
}

pub(super) struct Source {
    pub location: String,
    pub commit: Option<String>,
    files: Files,
}

enum Files {
    Folder(PathBuf),
    Git(BTreeMap<String, String>),
    Registry {
        repo: tempfile::TempDir,
        blobs: BTreeMap<String, String>,
    },
}

fn valid_id(id: &str) -> bool {
    id.len() <= 128
        && id
            .split(['.', '-'])
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

// Only a caller-supplied URL can cause network access. No checkout, templates,
// submodules or package-controlled Git configuration.
fn fetch(url: &str, revision: &str) -> Result<tempfile::TempDir, String> {
    if url.contains(['@', '?', '#', '\\'])
        || url.chars().any(char::is_whitespace)
        || revision.starts_with('-')
        || revision.contains([':', '*'])
    {
        return Err("Expected a credential-free HTTPS URL and a single Git revision.".into());
    }
    let repo = tempfile::tempdir().map_err(|e| e.to_string())?;
    for args in [
        &["init", "--template="][..],
        &[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--depth=1",
            "--",
            url,
            revision,
        ],
    ] {
        let result = git::git(repo.path())
            .env("GIT_ALLOW_PROTOCOL", "https")
            .args([
                "-c",
                "core.hooksPath=disabled-hooks",
                "-c",
                "fetch.fsckObjects=true",
            ])
            .args(args)
            .output()
            .map_err(|e| format!("git: {e}"))?;
        if !result.status.success() {
            return Err(format!(
                "git {} failed ({}). Check the revision and Git credentials.",
                args[0], result.status
            ));
        }
    }
    Ok(repo)
}

impl Source {
    pub fn open(location: &str, revision: Option<&str>) -> Result<Self, String> {
        let repo;
        let (folder, revision) = if location.starts_with("https://") {
            repo = fetch(location, revision.unwrap_or("HEAD"))?;
            (repo.path(), "FETCH_HEAD")
        } else if location.contains("://") {
            return Err("Expected a folder or a credential-free HTTPS Git URL.".into());
        } else if let Some(rev) = revision {
            (Path::new(location), rev)
        } else {
            return Ok(Self {
                location: location.into(),
                commit: None,
                files: Files::Folder(location.into()),
            });
        };
        let commit = git::commit(folder, revision)?;
        let mut files = BTreeMap::new();
        git::read_files(
            folder,
            &commit,
            |path, regular| {
                let name = path
                    .strip_prefix("dependencies/")
                    .and_then(|p| p.split_once('/'))
                    .map_or(path, |(_, p)| p);
                let selected = matches!(
                    name,
                    "manifest.daxlib"
                        | "lib/functions.tmdl"
                        | TEMPLATES
                        | "LICENSE"
                        | "LICENSE.md"
                        | "LICENSE.txt"
                        | "tests/suite.json"
                        | "tests/fixtures.json"
                ) || (name.starts_with("tests/") && name.ends_with(".dax"));
                if selected && !regular {
                    return Err(format!("Expected regular Git file: {path}"));
                }
                Ok(selected)
            },
            |_, path, text| {
                files.insert(path.to_owned(), text);
            },
        )?;
        Ok(Self {
            location: location.into(),
            commit: Some(commit),
            files: Files::Git(files),
        })
    }

    pub fn read(&self, name: &str) -> Result<Option<String>, String> {
        match &self.files {
            Files::Folder(root) => read_relative(root, name),
            Files::Git(files) => Ok(files.get(name).cloned()),
            Files::Registry { repo, blobs } => blobs
                .get(name)
                .map(|oid| git::blob_text(repo.path(), oid).map_err(|e| format!("{name}: {e}")))
                .transpose(),
        }
    }

    fn required(&self, name: &str) -> Result<String, String> {
        self.read(name)?
            .ok_or_else(|| format!("Missing library file: {name}."))
    }

    pub fn packages(&self, together: &[&str]) -> Result<Vec<Package>, String> {
        let mut result = Vec::new();
        let mut versions = BTreeMap::new();
        let mut pending = VecDeque::from([String::new()]);
        for &id in together {
            if !valid_id(id) {
                return Err(format!("Invalid bundled library id: {id}."));
            }
            pending.push_back(id.to_owned());
        }
        let mut loaded = BTreeSet::new();
        while let Some(expected) = pending.pop_front() {
            if loaded.contains(&expected) {
                continue;
            }
            let prefix = if expected.is_empty() {
                String::new()
            } else {
                format!("dependencies/{expected}/")
            };
            let path = format!("{prefix}manifest.daxlib");
            let text = self.required(&path)?;
            let manifest: Manifest = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .map_err(|e| format!("{path}: {e}"))?;
            if !valid_id(&manifest.id) || manifest.version.trim().is_empty() {
                return Err(format!("{path}: expected a package id and version."));
            }
            if !expected.is_empty() && manifest.id != expected {
                return Err(format!("{path}: expected {expected}."));
            }
            loaded.insert(manifest.id.clone());
            if let Some(version) =
                versions.insert(manifest.id.to_lowercase(), manifest.version.clone())
                && version != manifest.version
            {
                return Err(format!(
                    "{path}: expected {} version {version}.",
                    manifest.id
                ));
            }
            for (id, version) in &manifest.public {
                public::validate(id, version)?;
                if manifest
                    .dependencies
                    .keys()
                    .any(|dep| dep.eq_ignore_ascii_case(id))
                {
                    return Err(format!("{path}: {id} is both private and public."));
                }
            }
            for (id, version) in &manifest.dependencies {
                if !valid_id(id) {
                    return Err(format!("{path}: invalid private dependency id."));
                }
                if let Some(previous) = versions.insert(id.to_lowercase(), version.clone()) {
                    if previous != *version {
                        return Err(format!(
                            "Conflicting versions of {id}: {previous} and {version}."
                        ));
                    }
                } else {
                    pending.push_back(id.clone());
                }
            }
            let mut license = None;
            for file in ["LICENSE", "LICENSE.md", "LICENSE.txt"] {
                if let Some(text) = self.read(&format!("{prefix}{file}"))?
                    && !text.trim().is_empty()
                {
                    license = Some(text);
                    break;
                }
            }
            let templates = self.read(&format!("{prefix}{TEMPLATES}"))?;
            let functions = self.read(&format!("{prefix}lib/functions.tmdl"))?;
            if functions.is_none() && templates.is_none() {
                return Err(format!(
                    "{path}: expected lib/functions.tmdl or {TEMPLATES}."
                ));
            }
            result.push(Package {
                manifest,
                functions: functions.unwrap_or_default(),
                templates: super::model::definitions(templates.as_deref())?
                    .into_iter()
                    .map(|(name, text)| (name, text.to_owned()))
                    .collect(),
                license,
                prefix,
                release: None,
            });
        }
        Ok(result)
    }
}

// Package paths always use slash separators, including queryFile in suites.
pub(super) fn read_relative(root: &Path, name: &str) -> Result<Option<String>, String> {
    let mut path = root.to_owned();
    for part in name.split('/') {
        if matches!(part, "" | "." | "..") || part.contains(['\\', ':']) {
            return Err(format!("Invalid relative file name: {name}."));
        }
        path.push(part);
        let meta = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{name}: {e}")),
            Ok(meta) => meta,
        };
        #[cfg(windows)]
        if std::os::windows::fs::MetadataExt::file_attributes(&meta)
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(format!("Unexpected reparse point: {name}."));
        }
        if meta.is_symlink() {
            return Err(format!("Unexpected link: {name}."));
        }
    }
    read_text(&path)
        .map(Some)
        .map_err(|e| format!("{name}: {e}"))
}
