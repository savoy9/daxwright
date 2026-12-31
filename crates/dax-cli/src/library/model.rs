use super::source::{Package, Source, public, read_relative};
use crate::{FAMILIES, TEMPLATES, read_folder, replace};
use dax_contract::library::{FunctionChange, Inventory, Package as Locked};
use dax_model::{Load, load_tmdl};
use dax_semantics::families;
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
    recipe: Option<String>,
    templates: Option<String>,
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

// TOM can add lineage and reformat TMDL around the same expression on save.
// Keep DAX whitespace, descriptions and metadata in the edit check.
fn function_hash(text: &str) -> String {
    let tree = dax_tmdl::parse(text);
    match tree.nodes.as_slice() {
        [node] if !tree.has_errors() => node_hash(node),
        _ => hash(text),
    }
}

fn node_hash(node: &dax_tmdl::Node<'_>) -> String {
    let mut expression = node.expression();
    let mut metadata = Vec::new();
    for child in &node.children {
        if node.is("function") {
            if child.is("lineageTag") {
                continue;
            }
            if child.is("expression")
                && expression.is_none()
                && child.children.is_empty()
                && let Some(body) = child.expression()
            {
                expression = Some(body);
                continue;
            }
        }
        metadata.push(node_hash(child));
    }
    metadata.sort();
    let fields = (
        node.keyword().to_ascii_lowercase(),
        node.is_ref(),
        node.header.name.map(|n| dax_tmdl::split_path(n.text)),
        node.description(),
        node.value(),
        expression.map(|e| e.text().trim().replace("\r\n", "\n")),
        metadata,
    );
    hash(&serde_json::to_string(&fields).unwrap())
}

pub(super) fn definitions(text: Option<&str>) -> Result<BTreeMap<String, &str>, String> {
    let Some(text) = text else {
        return Ok(BTreeMap::new());
    };
    let templates =
        families::templates(TEMPLATES, text).map_err(|d| format!("{TEMPLATES}: {}", d.message))?;
    Ok(templates
        .into_iter()
        .map(|(name, def)| (name, &text[def.source.bytes]))
        .collect())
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
        let recipe = read_relative(&root, FAMILIES)?;
        let templates = read_relative(&root, TEMPLATES)?;
        Ok(Self {
            folder,
            root,
            files,
            functions,
            recipe,
            templates,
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
        let mut templates = definitions(self.templates.as_deref())?;
        let mut template_names = BTreeSet::new();
        for package in libraries.values() {
            for (name, digest) in &package.templates {
                if !template_names.insert(name.to_lowercase()) {
                    return Err(format!(
                        "More than one library owns template {name} in {LOCK}."
                    ));
                }
                let label = format!("template:{name}");
                match templates.remove(name) {
                    None => missing.push(label),
                    Some(body) if hash(body) != *digest => edited.push(label),
                    Some(_) => {}
                }
            }
            for (name, digest) in &package.functions {
                if owned.insert(name.to_lowercase(), name).is_some() {
                    return Err(format!("More than one library owns {name} in {LOCK}."));
                }
                match spans.get(name) {
                    None => missing.push(name.clone()),
                    Some(range) if function_hash(&text[range.clone()]) != *digest => {
                        edited.push(name.clone())
                    }
                    Some(_) => {}
                }
            }
        }
        let mut levels = Vec::new();
        let mut untracked = BTreeSet::new();
        untracked.extend(templates.keys().map(|name| format!("template:{name}")));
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
            updates: None,
            update_errors: BTreeMap::new(),
        })
    }

    pub fn load(&self, candidate: Option<&Plan>, incoming: &[&str]) -> Load {
        let functions = candidate.map(|p| p.functions.as_str());
        let target = self.folder.join(FUNCTIONS);
        let name = target.to_string_lossy();
        let mut files = self
            .files
            .iter()
            .map(|(path, text)| {
                let data = if Path::new(path) == target {
                    functions.unwrap_or(text)
                } else {
                    text
                };
                (path.as_str(), data)
            })
            .collect::<Vec<_>>();
        if let Some(text) = functions
            && self.functions.is_none()
            && !text.is_empty()
        {
            files.push((&name, text));
        }
        let load = load_tmdl(files);
        let Some(recipe) = self.recipe.as_deref() else {
            return load;
        };
        let templates = candidate.map_or(&self.templates, |plan| &plan.templates);
        let path = self.root.join(TEMPLATES);
        let path = path.to_string_lossy();
        families::expand_for_check(
            load,
            &self.root.join(FAMILIES).to_string_lossy(),
            recipe,
            templates.as_deref().map(|body| (path.as_ref(), body)),
            incoming,
        )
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
        let mut template_owners = BTreeMap::new();
        for (id, package) in &installed.libraries {
            for name in package.templates.keys() {
                template_owners.insert(name.to_lowercase(), id);
            }
            for name in package.functions.keys() {
                owners.insert(name.to_lowercase(), id);
            }
        }
        let mut names = BTreeSet::new();
        let text = self.functions.as_deref().unwrap_or_default();
        let current = declarations(text, false)?;
        let by_name: BTreeMap<_, _> = current
            .iter()
            .map(|(name, range)| (name.to_lowercase(), range))
            .collect();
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
        let current_templates = definitions(self.templates.as_deref())?;
        let mut templates = current_templates.clone();
        let mut template_names = BTreeSet::new();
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
                source: if package.release.is_some() {
                    public::URL.into()
                } else if package.prefix.is_empty() {
                    source.location.clone()
                } else {
                    format!(
                        "{}/{}",
                        source.location,
                        package.prefix.trim_end_matches('/')
                    )
                },
                commit: package
                    .release
                    .as_ref()
                    .map(|r| r.commit.clone())
                    .or_else(|| source.commit.clone()),
                daxlib_sha256: package.release.as_ref().map(|r| r.digest.clone()),
                version: package.manifest.version.clone(),
                dependencies: package.manifest.dependencies.clone(),
                license: package.license.clone().unwrap_or_else(|| "unknown".into()),
                functions: BTreeMap::new(),
                templates: BTreeMap::new(),
            };
            entry.dependencies.extend(package.manifest.public.clone());
            if let Some(old) = installed.libraries.get(id) {
                if old.daxlib_sha256.is_some() != entry.daxlib_sha256.is_some() {
                    return Err(format!(
                        "Cannot switch {id} between private and DAX Lib sources."
                    ));
                }
                if old.version == entry.version && old.daxlib_sha256 != entry.daxlib_sha256 {
                    return Err(format!(
                        "DAX Lib {id}@{} differs from its locked fingerprint. Retry with the locked commit.",
                        entry.version
                    ));
                }
                for name in old.templates.keys() {
                    templates.remove(name);
                }
            }
            for (name, body) in &package.templates {
                let key = name.to_lowercase();
                if !template_names.insert(key.clone()) {
                    return Err(format!("Two incoming libraries define template {name}."));
                }
                if let Some(owner) = template_owners.get(&key)
                    && *owner != id
                {
                    return Err(format!("Template {name} belongs to {owner}, not {id}."));
                }
                entry.templates.insert(name.clone(), hash(body));
                templates.insert(name.clone(), body.as_str());
            }
            let declarations = declarations(&package.functions, true)?;
            if package.release.is_some() {
                let incoming_names: BTreeSet<_> = declarations
                    .keys()
                    .map(|name| name.to_lowercase())
                    .collect();
                for (path, file) in &self.files {
                    for node in dax_tmdl::parse(file).nodes {
                        if node.is("function")
                            && !node.is_ref()
                            && let Some(name) = node.name()
                            && !owners.contains_key(&name.to_lowercase())
                        {
                            if incoming_names.contains(&name.to_lowercase()) {
                                if Path::new(path) != self.folder.join(FUNCTIONS) {
                                    return Err(format!(
                                        "Cannot adopt {name}: a declaration outside {FUNCTIONS} exists in {path}."
                                    ));
                                }
                            } else if annotation(&node, "DAXLIB_PackageId")
                                .is_some_and(|s| s.eq_ignore_ascii_case(id))
                            {
                                return Err(format!(
                                    "Untracked {name} claims {id} but is not in version {}. Reconcile the installed package first.",
                                    entry.version
                                ));
                            }
                        }
                    }
                }
            }
            for (name, range) in declarations {
                let key = name.to_lowercase();
                if dax_semantics::lookup(&name).is_some() {
                    return Err(format!("{name} would shadow a built-in function."));
                }
                if !names.insert(key.clone()) {
                    return Err(format!("Two incoming libraries define {name}."));
                }
                let mut body = package.functions[range]
                    .replace("\r\n", "\n")
                    .replace('\n', eol);
                let owner = owners.get(&key);
                let existing = if owner.is_some() {
                    by_name.get(&key).copied()
                } else {
                    current.get(&name)
                }
                .map(|r| &text[r.clone()]);
                match owner {
                    Some(owner) if *owner != id => {
                        return Err(format!("{name} belongs to {owner}, not {id}."));
                    }
                    None if package.release.is_some() && existing.is_some() => {
                        managed.insert(name.clone());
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
                let digest = function_hash(&body);
                let unchanged = existing.is_some_and(|text| function_hash(text) == digest);
                if package.release.is_some() {
                    let same = installed
                        .libraries
                        .get(id)
                        .is_some_and(|old| old.version == entry.version);
                    verify_annotations(&name, id, &entry.version, &body)?;
                    if existing.is_some() && (owner.is_none() || same) && !unchanged {
                        return Err(format!(
                            "Cannot adopt {name}: its declaration or DAX Lib annotations differ from {id}@{}. Reconcile it first.",
                            entry.version
                        ));
                    }
                }
                if let Some(existing) = existing {
                    if unchanged {
                        body = existing.into();
                    } else {
                        body = preserve_lineage(existing, &body, eol)?;
                    }
                }
                entry.functions.insert(name.clone(), digest);
                incoming.insert(name, body);
            }
            if entry.functions.is_empty() && entry.templates.is_empty() {
                return Err(format!("No functions or templates in {id}."));
            }
            if let Some(old) = installed.libraries.get(id) {
                if (id != root && !update)
                    || (package.release.is_some() && old.version == entry.version)
                {
                    if old.version != entry.version
                        || old.functions != entry.functions
                        || old.templates != entry.templates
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
                    .is_none_or(|range| function_hash(&functions[range.clone()]) != *digest)
                {
                    return Err(format!(
                        "Cannot preserve the declaration of {name} in {FUNCTIONS}."
                    ));
                }
            }
        }
        // Keep declaration bytes intact, including JSON escapes and source layout.
        let templates = if templates == current_templates {
            self.templates.clone()
        } else {
            let bodies = templates.into_values().collect::<Vec<_>>().join(",\n");
            Some(format!("{{\"templates\":[\n{bodies}\n]}}\n"))
        };
        Ok(Plan {
            proposed,
            changes,
            functions,
            templates,
            lock,
        })
    }

    pub fn write(&self, plan: &Plan) -> Result<bool, String> {
        if crate::model_root(self.folder)? != self.root
            || read(self.folder)? != self.files
            || read_relative(&self.root, LOCK)? != self.lock
            || read_relative(&self.root, FAMILIES)? != self.recipe
            || read_relative(&self.root, TEMPLATES)? != self.templates
        {
            return Err("Model changed during analysis.".into());
        }
        let writes = [
            (
                self.folder.join(FUNCTIONS),
                self.functions.as_deref(),
                plan.functions.as_str(),
            ),
            (
                self.root.join(TEMPLATES),
                self.templates.as_deref(),
                plan.templates.as_deref().unwrap_or_default(),
            ),
            (
                self.root.join(LOCK),
                self.lock.as_deref(),
                plan.lock.as_str(),
            ),
        ];
        let mut changed = Vec::new();
        for (path, before, after) in &writes {
            if before.unwrap_or_default() == *after {
                continue;
            }
            if let Err(e) = save(path, *before, after) {
                let mut reason = format!("{}: {e}", path.display());
                for (path, before, after) in changed.into_iter().rev() {
                    if let Err(err) = restore(path, before, after) {
                        reason.push_str(&format!(" Could not restore {}: {err}", path.display()));
                    }
                }
                return Err(reason);
            }
            changed.push((path.as_path(), *before, *after));
        }
        Ok(!changed.is_empty())
    }
}

fn annotation(node: &dax_tmdl::Node<'_>, key: &str) -> Option<String> {
    let mut matches = node
        .children
        .iter()
        .filter(|c| c.is("annotation") && c.name().is_some_and(|n| n.eq_ignore_ascii_case(key)));
    let value = matches.next()?.expression()?;
    matches
        .next()
        .is_none()
        .then(|| value.text().trim().to_owned())
}

fn verify_annotations(name: &str, id: &str, version: &str, body: &str) -> Result<(), String> {
    let tree = dax_tmdl::parse(body);
    let [published] = tree.nodes.as_slice() else {
        return Err(format!("Invalid DAX Lib declaration of {name}."));
    };
    if !annotation(published, "DAXLIB_PackageId")
        .is_some_and(|value| value.eq_ignore_ascii_case(id))
        || annotation(published, "DAXLIB_PackageVersion").as_deref() != Some(version)
    {
        return Err(format!(
            "{name}: expected DAX Lib annotations for {id}@{version}."
        ));
    }
    Ok(())
}

fn preserve_lineage(existing: &str, body: &str, eol: &str) -> Result<String, String> {
    let tree = dax_tmdl::parse(body);
    let local = dax_tmdl::parse(existing);
    let ([deployed], [published]) = (local.nodes.as_slice(), tree.nodes.as_slice()) else {
        return Err("Cannot compare installed and incoming function declarations.".into());
    };
    let Some(tag) = deployed.child("lineageTag") else {
        return Ok(body.into());
    };
    let mut result = body.to_owned();
    if let Some(old) = published.child("lineageTag") {
        result.replace_range(
            old.line.span.start..old.line.span.end,
            &format!("{}{}", old.line.indentation(), tag.line.content()),
        );
    } else if let Some(child) = published.children.first() {
        let first = &child.line;
        result.insert_str(
            first.span.start,
            &format!("{}{}{eol}", first.indentation(), tag.line.content()),
        );
    } else {
        result.push_str(&format!("{eol}\t{}", tag.line.content()));
    }
    Ok(result)
}

pub(super) struct Plan {
    pub proposed: BTreeMap<String, Locked>,
    pub changes: Vec<FunctionChange>,
    pub functions: String,
    pub templates: Option<String>,
    pub lock: String,
}

fn restore(path: &Path, before: Option<&str>, after: &str) -> io::Result<()> {
    if let Some(before) = before {
        return replace(path, after, before);
    }
    if crate::read_text(path)? != after {
        return Err(io::Error::other("File changed during editing."));
    }
    fs::remove_file(path)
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
