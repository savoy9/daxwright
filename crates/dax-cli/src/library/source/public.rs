//! The published tree is the index. Resolve the entire graph at one commit;
//! neither a manifest nor a lock can choose a remote or revision.
use super::{Files, Manifest, Package, Release, Source, fetch, valid_id};
use crate::git;
use dax_contract::library::Inventory;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};

#[cfg(test)]
mod tests;

pub(in crate::library) const URL: &str = "https://github.com/daxlib/daxlib.git";

#[derive(Deserialize)]
struct Pin {
    id: String,
    version: String,
}

#[derive(Deserialize)]
struct Published {
    #[serde(flatten)]
    pin: Pin,
    #[serde(default)]
    dependencies: Vec<Pin>,
    license: Option<String>,
}

fn version(text: &str) -> Result<Version, String> {
    Version::parse(text)
        .ok()
        .filter(|v| text.len() <= 64 && v.build.is_empty())
        .ok_or_else(|| format!("Expected an exact DAX Lib version, got {text}."))
}

fn directory(id: &str) -> Result<String, String> {
    if !valid_id(id) || !id.as_bytes()[0].is_ascii_alphabetic() {
        return Err(format!("Invalid DAX Lib id: {id}."));
    }
    let name = id.to_ascii_lowercase();
    Ok(format!("packages/{}/{name}/", &name[..1]))
}

pub(in crate::library) fn request(spec: &str) -> Result<(&str, &str), String> {
    let (id, release) = spec
        .split_once('@')
        .ok_or("Expected daxlib:<id>@<version>.")?;
    validate(id, release)?;
    Ok((id, release))
}

pub(super) fn validate(id: &str, release: &str) -> Result<(), String> {
    directory(id)?;
    version(release)?;
    Ok(())
}

pub(in crate::library) fn snapshot(revision: &str) -> Result<Source, String> {
    if revision != "main"
        && !(revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Use main or the full DAX Lib Git commit from the lock.".into());
    }
    let repo = fetch(URL, revision)?;
    let commit = git::commit(repo.path(), "FETCH_HEAD")?;
    if revision != "main" && !revision.eq_ignore_ascii_case(&commit) {
        return Err("Fetched a different DAX Lib commit than requested.".into());
    }
    let blobs = git::regular_blobs(repo.path(), &commit)?;
    Ok(Source {
        location: URL.into(),
        commit: Some(commit),
        files: Files::Registry { repo, blobs },
    })
}

fn license_section(readme: &str) -> Option<String> {
    let mut lines = readme.lines();
    let heading = lines.find(|line| {
        line.starts_with('#')
            && line
                .trim_start_matches(|c: char| !c.is_alphanumeric())
                .eq_ignore_ascii_case("license")
    })?;
    let level = heading.bytes().take_while(|b| *b == b'#').count();
    let text = lines
        .take_while(|line| {
            let depth = line.bytes().take_while(|b| *b == b'#').count();
            depth == 0 || depth > level
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(text.trim().to_owned()).filter(|s| !s.is_empty())
}

fn published(path: &str, text: &str, id: &str, release: &str) -> Result<Published, String> {
    let manifest: Published = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("{path}: {e}"))?;
    if !manifest.pin.id.eq_ignore_ascii_case(id) || manifest.pin.version != release {
        return Err(format!(
            "{path}: expected {id}@{release}, found {}@{}.",
            manifest.pin.id, manifest.pin.version
        ));
    }
    Ok(manifest)
}

fn release(source: &Source, id: &str, v: &str) -> Result<Package, String> {
    let prefix = format!("{}{v}/", directory(id)?);
    let path = format!("{prefix}manifest.daxlib");
    let text = source.required(&path)?;
    let manifest = published(&path, &text, id, v)?;
    let functions = source.required(&format!("{prefix}lib/functions.tmdl"))?;
    let mut license = manifest.license.filter(|s| !s.trim().is_empty());
    for name in ["LICENSE", "LICENSE.md", "LICENSE.txt"] {
        if let Some(notice) = source.read(&format!("{prefix}{name}"))?
            && !notice.trim().is_empty()
        {
            license = Some(notice);
            break;
        }
    }
    if license.is_none()
        && let Some(readme) = source.read(&format!("{prefix}README.md"))?
    {
        license = license_section(&readme);
    }
    let mut hash = Sha256::new();
    for input in [&text, &functions, license.as_deref().unwrap_or_default()] {
        hash.update((input.len() as u64).to_be_bytes());
        hash.update(input);
    }
    let mut dependencies = BTreeMap::new();
    for dep in manifest.dependencies {
        if dependencies.insert(dep.id.clone(), dep.version).is_some() {
            return Err(format!("{path}: duplicate dependency {}.", dep.id));
        }
    }
    Ok(Package {
        manifest: Manifest {
            id: manifest.pin.id,
            version: manifest.pin.version,
            dependencies,
            public: BTreeMap::new(),
        },
        functions,
        templates: BTreeMap::new(),
        license,
        prefix,
        release: Some(Release {
            commit: source.commit.clone().ok_or("Missing DAX Lib commit.")?,
            digest: format!("{:x}", hash.finalize()),
        }),
    })
}

pub(in crate::library) fn resolve(
    source: &Source,
    pins: Vec<(String, String)>,
    packages: &mut Vec<Package>,
) -> Result<(), String> {
    let mut pending = VecDeque::from(pins);
    let mut seen = BTreeMap::new();
    let mut canonical = BTreeMap::new();
    while let Some((id, v)) = pending.pop_front() {
        version(&v)?;
        if let Some(previous) = seen.insert(id.to_ascii_lowercase(), v.clone()) {
            if previous != v {
                return Err(format!(
                    "Conflicting DAX Lib versions of {id}: {previous} and {v}."
                ));
            }
            continue;
        }
        let package = release(source, &id, &v)?;
        if packages
            .iter()
            .any(|p| p.manifest.id.eq_ignore_ascii_case(&id))
        {
            return Err(format!("{id} is both private and public."));
        }
        pending.extend(package.manifest.dependencies.clone());
        canonical.insert(id.to_ascii_lowercase(), package.manifest.id.clone());
        packages.push(package);
    }
    for package in packages {
        let pins = if package.release.is_some() {
            &mut package.manifest.dependencies
        } else {
            &mut package.manifest.public
        };
        for (name, v) in std::mem::take(pins) {
            let id = &canonical[&name.to_ascii_lowercase()];
            if pins.insert(id.clone(), v).is_some() {
                return Err(format!("Duplicate DAX Lib dependency {id}."));
            }
        }
    }
    Ok(())
}

pub(in crate::library) fn check(source: Result<&Source, &String>, model: &mut Inventory) {
    let mut updates = BTreeMap::new();
    for (id, package) in &model.libraries {
        if package.daxlib_sha256.is_none() {
            continue;
        }
        let (Ok(source), Ok(prefix), Ok(current)) =
            (source, directory(id), version(&package.version))
        else {
            model.update_errors.insert(
                id.clone(),
                source
                    .err()
                    .cloned()
                    .unwrap_or_else(|| "Invalid locked DAX Lib ID or version.".into()),
            );
            continue;
        };
        let files = match &source.files {
            Files::Git(files) | Files::Registry { blobs: files, .. } => files,
            Files::Folder(_) => {
                model
                    .update_errors
                    .insert(id.clone(), "Missing DAX Lib snapshot.".into());
                continue;
            }
        };
        let mut latest = None;
        for path in files.keys() {
            if let Some(v) = path
                .strip_prefix(&prefix)
                .and_then(|p| p.strip_suffix("/manifest.daxlib"))
            {
                let candidate = match version(v).and_then(|candidate| {
                    published(path, &source.required(path)?, id, v)?;
                    Ok(candidate)
                }) {
                    Ok(candidate) => candidate,
                    Err(reason) => {
                        model.update_errors.entry(id.clone()).or_insert(reason);
                        continue;
                    }
                };
                if latest.as_ref().is_none_or(|previous| candidate > *previous) {
                    latest = Some(candidate);
                }
            }
        }
        match latest {
            None => {
                model
                    .update_errors
                    .entry(id.clone())
                    .or_insert_with(|| format!("No DAX Lib releases found for {id}."));
            }
            Some(v) if v > current => {
                updates.insert(id.clone(), v.to_string());
            }
            _ => {}
        }
    }
    if !updates.is_empty() || model.update_errors.is_empty() {
        model.updates = Some(updates);
    }
}
