use super::source::{Package, Source, read_relative};
use crate::{read_folder, replace};
use dax_contract::library::{FunctionChange, Inventory, Package as Locked};
use dax_model::{Load, load_tmdl};
use dax_tmdl::TriviaKind;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    ops::Range,
    path::{Path, PathBuf},
};

const FUNCTIONS: &str = "functions.tmdl";
const LOCK: &str = "daxwright.lock.json";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Lock {
    format: u32,
    libraries: BTreeMap<String, Locked>,
}

type Files = Vec<(String, String)>;

pub(super) struct ModelFiles<'a> {
    pub folder: &'a Path,
    root: PathBuf,
    files: Files,
    functions: Option<String>,
    lock: Option<String>,
}

fn read(folder: &Path) -> Result<Files, String> {
    let mut files = Vec::new();
    read_folder(folder, "tmdl", &mut files).map_err(|e| format!("{}: {e}", folder.display()))?;
    if files.is_empty() {
        return Err(format!("No TMDL files in {}.", folder.display()));
    }
    Ok(files)
}

fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.replace("\r\n", "\n")))
}

// Include attached descriptions and all metadata, but not the blank lines
// between declarations. Appending a neighbour must not mark a function edited.
fn declarations(text: &str, library: bool) -> Result<BTreeMap<String, Range<usize>>, String> {
    let tree = dax_tmdl::parse(text);
    if library && tree.has_errors() {
        return Err("Invalid library functions.tmdl.".into());
    }
    let mut spans = BTreeMap::new();
    let mut names = BTreeSet::new();
    for node in tree.nodes {
        if !node.is("function") || node.is_ref() {
            if library {
                return Err("Only function declarations belong in lib/functions.tmdl.".into());
            }
            continue;
        }
        let name = node.name().ok_or("Unnamed function.")?.into_owned();
        if library
            && (name.is_empty()
                || node.expression().is_none()
                    && node
                        .child("expression")
                        .and_then(|e| e.expression())
                        .is_none())
        {
            return Err(format!("Expected a named function with a body: {name}."));
        }
        if !names.insert(name.to_lowercase()) {
            return Err(format!("Duplicate declaration of function {name}."));
        }
        let mut span = node.span();
        for line in node
            .leading
            .iter()
            .rev()
            .take_while(|t| t.kind == TriviaKind::Description)
        {
            span.start = line.line.span.start;
        }
        spans.insert(name, span.start..span.end);
    }
    Ok(spans)
}

impl<'a> ModelFiles<'a> {
    pub fn open(folder: &'a Path) -> Result<Self, String> {
        let files = read(folder)?;
        let functions = read_relative(folder, FUNCTIONS)?;
        if functions.as_ref()
            != files
                .iter()
                .find(|(path, _)| Path::new(path) == folder.join(FUNCTIONS))
                .map(|(_, text)| text)
        {
            return Err(format!(
                "Expected a stable, lowercase {FUNCTIONS} in the model folder."
            ));
        }
        let root = crate::model_root(folder)?;
        let lock = read_relative(&root, LOCK)?;
        Ok(Self {
            folder,
            root,
            files,
            functions,
            lock,
        })
    }

    pub fn inventory(&self) -> Result<Inventory, String> {
        let libraries = match &self.lock {
            Some(text) => {
                let lock: Lock = serde_json::from_str(text).map_err(|e| format!("{LOCK}: {e}"))?;
                if lock.format != 1 {
                    return Err(format!("Unknown {LOCK} format {}.", lock.format));
                }
                lock.libraries
            }
            None => BTreeMap::new(),
        };
        let text = self.functions.as_deref().unwrap_or_default();
        let spans = declarations(text, false)?;
        let mut edited = Vec::new();
        let mut missing = Vec::new();
        let mut owned = BTreeMap::new();
        for package in libraries.values() {
            for (name, digest) in &package.functions {
                if owned.insert(name.to_lowercase(), name).is_some() {
                    return Err(format!("More than one library owns {name} in {LOCK}."));
                }
                match spans.get(name) {
                    None => missing.push(name.clone()),
                    Some(range) if hash(&text[range.clone()]) != *digest => {
                        edited.push(name.clone())
                    }
                    Some(_) => {}
                }
            }
        }
        let mut levels = Vec::new();
        let mut untracked = BTreeSet::new();
        for (path, text) in &self.files {
            for node in dax_tmdl::parse(text).nodes {
                if node.is("function")
                    && !node.is_ref()
                    && let Some(name) = node.name()
                {
                    if let Some(owner) = owned.get(&name.to_lowercase()) {
                        if Path::new(path) != self.folder.join(FUNCTIONS) && !edited.contains(owner)
                        {
                            edited.push((*owner).clone());
                        }
                    } else if node.children.iter().any(|child| {
                        child.is("annotation")
                            && child.name().is_some_and(|n| {
                                n.eq_ignore_ascii_case("DAXLIB_PackageId")
                                    || n.eq_ignore_ascii_case("DAXLIB_PackageVersion")
                            })
                    }) {
                        untracked.insert(name.into_owned());
                    }
                }
                if node.is("database")
                    && let Some(level) = node.child("compatibilityLevel")
                {
                    if Path::new(path).parent() != Some(self.folder) {
                        return Err(format!(
                            "Pass the model definition folder containing {path} directly."
                        ));
                    }
                    levels.push(level.value().and_then(|v| v.parse().ok()));
                }
            }
        }
        Ok(Inventory {
            model: self.folder.display().to_string(),
            compatibility_level: match levels.as_slice() {
                [level] => *level,
                _ => None,
            },
            libraries,
            edited,
            missing,
            lock_present: self.lock.is_some(),
            untracked: untracked.into_iter().collect(),
        })
    }

    pub fn load(&self, candidate: Option<&str>) -> Load {
        let target = self.folder.join(FUNCTIONS);
        let name = target.to_string_lossy();
        let mut files = self
            .files
            .iter()
            .map(|(path, text)| {
                let data = if Path::new(path) == target {
                    candidate.unwrap_or(text)
                } else {
                    text
                };
                (path.as_str(), data)
            })
            .collect::<Vec<_>>();
        if let Some(text) = candidate
            && self.functions.is_none()
        {
            files.push((&name, text));
        }
        load_tmdl(files)
    }

    pub fn plan(
        &self,
        installed: &Inventory,
        original: &Load,
        source: &Source,
        packages: &[Package],
        update: bool,
    ) -> Result<Plan, String> {
        let root = &packages[0].manifest.id;
        if update != installed.libraries.contains_key(root) {
            return Err(if update {
                format!("{root} is not installed. Use library install.")
            } else {
                format!("{root} is already installed. Use library update.")
            });
        }
        let mut owners = BTreeMap::new();
        for (id, package) in &installed.libraries {
            for name in package.functions.keys() {
                owners.insert(name.to_lowercase(), id);
            }
        }
        let mut names = BTreeSet::new();
        let text = self.functions.as_deref().unwrap_or_default();
        let current = declarations(text, false)?;
        let eol = if text.contains("\r\n")
            || (text.is_empty() && self.files.iter().any(|(_, t)| t.contains("\r\n")))
        {
            "\r\n"
        } else {
            "\n"
        };
        let mut proposed = BTreeMap::new();
        let mut incoming = BTreeMap::new();
        let mut managed = BTreeSet::new();
        for package in packages {
            let id = &package.manifest.id;
            if installed
                .libraries
                .keys()
                .any(|old| old != id && old.eq_ignore_ascii_case(id))
            {
                return Err(format!(
                    "Library id {id} differs from an installed id only by case."
                ));
            }
            let mut entry = Locked {
                source: if package.prefix.is_empty() {
                    source.location.clone()
                } else {
                    format!(
                        "{}/{}",
                        source.location,
                        package.prefix.trim_end_matches('/')
                    )
                },
                commit: source.commit.clone(),
                version: package.manifest.version.clone(),
                dependencies: package.manifest.dependencies.clone(),
                license: package.license.clone().unwrap_or_else(|| "unknown".into()),
                functions: BTreeMap::new(),
            };
            for (name, range) in declarations(&package.functions, true)? {
                let key = name.to_lowercase();
                if dax_semantics::lookup(&name).is_some() {
                    return Err(format!("{name} would shadow a built-in function."));
                }
                if !names.insert(key.clone()) {
                    return Err(format!("Two incoming libraries define {name}."));
                }
                match owners.get(&key) {
                    Some(owner) if *owner != id => {
                        return Err(format!("{name} belongs to {owner}, not {id}."));
                    }
                    None if original
                        .model
                        .functions
                        .iter()
                        .any(|f| f.name.to_lowercase() == key) =>
                    {
                        return Err(format!("{name} is a local function, not owned by {id}."));
                    }
                    _ => {}
                }
                let body = package.functions[range]
                    .replace("\r\n", "\n")
                    .replace('\n', eol);
                entry.functions.insert(name.clone(), hash(&body));
                incoming.insert(name, body);
            }
            if entry.functions.is_empty() {
                return Err(format!("No functions in {id}."));
            }
            if let Some(old) = installed.libraries.get(id) {
                if id != root && !update {
                    if old.version != entry.version
                        || old.functions != entry.functions
                        || old.dependencies != entry.dependencies
                        || old.license != entry.license
                    {
                        return Err(format!(
                            "Conflicting installed dependency {id}. Update it separately."
                        ));
                    }
                    entry = old.clone();
                }
                managed.extend(old.functions.keys().cloned());
            }
            proposed.insert(id.clone(), entry);
        }
        let mut libraries = installed.libraries.clone();
        libraries.extend(proposed.clone());
        for (id, library) in &libraries {
            for (dep, version) in &library.dependencies {
                if libraries.get(dep).is_none_or(|p| p.version != *version) {
                    return Err(format!("{id} requires {dep} version {version}."));
                }
            }
        }
        let lock = serde_json::to_string_pretty(&Lock {
            format: 1,
            libraries,
        })
        .unwrap()
            + "\n";
        let mut functions = text.to_owned();
        let mut changes = Vec::new();
        let mut edits = Vec::new();
        for name in managed {
            let range = current[&name].clone();
            let before = &text[range.clone()];
            let after = incoming.remove(&name);
            if after.as_deref() != Some(before) {
                edits.push((range, after.clone().unwrap_or_default()));
                changes.push(FunctionChange {
                    name,
                    before: Some(before.into()),
                    after,
                });
            }
        }
        edits.sort_by_key(|(range, _)| range.start);
        for (range, replacement) in edits.into_iter().rev() {
            functions.replace_range(range, &replacement);
        }
        for (name, body) in incoming {
            if !functions.trim_start_matches('\u{feff}').is_empty() {
                if !functions.ends_with('\n') {
                    functions.push_str(eol);
                }
                functions.push_str(eol);
            }
            functions.push_str(&body);
            functions.push_str(eol);
            changes.push(FunctionChange {
                name,
                before: None,
                after: Some(body),
            });
        }
        let result = declarations(&functions, false)?;
        for package in proposed.values() {
            for (name, digest) in &package.functions {
                if result
                    .get(name)
                    .is_none_or(|range| hash(&functions[range.clone()]) != *digest)
                {
                    return Err(format!(
                        "Cannot preserve the declaration of {name} in {FUNCTIONS}."
                    ));
                }
            }
        }
        Ok(Plan {
            proposed,
            changes,
            functions,
            lock,
        })
    }

    pub fn write(&self, functions: &str, lock: &str) -> Result<bool, String> {
        if crate::model_root(self.folder)? != self.root
            || read(self.folder)? != self.files
            || read_relative(&self.root, LOCK)? != self.lock
        {
            return Err("Model changed during analysis.".into());
        }
        let path = self.folder.join(FUNCTIONS);
        let changed = self.functions.as_deref() != Some(functions);
        if changed {
            save(&path, self.functions.as_deref(), functions)
                .map_err(|e| format!("{FUNCTIONS}: {e}"))?;
        }
        if self.lock.as_deref() == Some(lock) {
            return Ok(changed);
        }
        if let Err(e) = save(&self.root.join(LOCK), self.lock.as_deref(), lock) {
            let mut reason = format!("{LOCK}: {e}");
            if changed {
                let rollback = match &self.functions {
                    Some(before) => replace(&path, functions, before),
                    None => crate::read_text(&path).and_then(|now| {
                        if now == functions {
                            fs::remove_file(&path)
                        } else {
                            Err(io::Error::other("File changed during editing."))
                        }
                    }),
                };
                if let Err(err) = rollback {
                    reason.push_str(&format!(" Could not restore {FUNCTIONS}: {err}"));
                }
            }
            return Err(reason);
        }
        Ok(true)
    }
}

pub(super) struct Plan {
    pub proposed: BTreeMap<String, Locked>,
    pub changes: Vec<FunctionChange>,
    pub functions: String,
    pub lock: String,
}

fn save(path: &Path, before: Option<&str>, after: &str) -> io::Result<()> {
    if let Some(before) = before {
        return replace(path, before, after);
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(after.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}
