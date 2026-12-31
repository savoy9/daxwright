use super::{Buffer, navigation::Navigation, text::Text};
use crate::{config, project::Project, read_text, schema};
use dax_contract::{Diagnostic, Source};
use dax_interact_core::ProjectQuery;
use dax_lint::Rules;
use dax_live::{Dax, Parameters};
use dax_model::load_tmdl;
use dax_semantics::{BindingCache, Input, impact::ReferenceIndex};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

pub type Open = BTreeMap<PathBuf, Buffer>;

pub enum Workspace {
    Model {
        folder: PathBuf,
        queries: Option<PathBuf>,
    },
    Project(Option<(Project, Vec<ProjectQuery>)>),
}

#[derive(Default)]
pub struct Analysis {
    pub files: BTreeMap<PathBuf, Text>,
    pub navigation: Vec<Navigation>,
    pub diagnostics: Vec<Diagnostic>,
    pub warning: Option<String>,
}

fn extension(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case(ext))
}

fn read(open: &Open, path: &Path) -> io::Result<String> {
    match open.get(path) {
        Some(buffer) => buffer
            .text
            .clone()
            .ok_or_else(|| io::Error::other("Buffer out of sync.")),
        None => read_text(path),
    }
}

fn files(open: &Open, folder: Option<&Path>, ext: &str) -> Result<Vec<(String, String)>, String> {
    let mut paths = Vec::new();
    if let Some(folder) = folder {
        crate::visit_files(folder, ext, &mut |path| {
            paths.push(path.to_owned());
            Ok(())
        })
        .map_err(|e| format!("Cannot load {}: {e}", folder.display()))?;
    }
    for path in open.keys().filter(|p| extension(p, ext)) {
        if ext == "tmdl" && !folder.is_some_and(|f| path.starts_with(f)) {
            continue;
        }
        if !paths.contains(path) {
            paths.push(path.clone());
        }
    }
    paths
        .into_iter()
        .filter(|p| ext != "dax" || !open.get(p).is_some_and(|b| b.text.is_none()))
        .map(|path| {
            let name = path.to_str().ok_or("Non-UTF-8 file path.")?;
            Ok((
                name.into(),
                read(open, &path).map_err(|e| format!("Cannot read {name}: {e}"))?,
            ))
        })
        .collect()
}

impl Workspace {
    pub fn new(args: &[String]) -> Result<Self, String> {
        let folder = |s: &String| {
            let path = Path::new(s);
            if s.starts_with("--") || !path.is_dir() {
                return Err(format!("Expected a folder: {s}"));
            }
            path.canonicalize().map_err(|e| e.to_string())
        };
        match args {
            [flag] if flag == "--project" => Ok(Self::Project(None)),
            [model] => Ok(Self::Model {
                folder: folder(model)?,
                queries: None,
            }),
            [model, flag, queries] if flag == "--queries" => Ok(Self::Model {
                folder: folder(model)?,
                queries: Some(folder(queries)?),
            }),
            _ => Err("Use lsp <TMDL folder> [--queries <folder>] or lsp --project.".into()),
        }
    }

    pub fn file(&self, uri: &str) -> Result<PathBuf, String> {
        super::text::path(uri, matches!(self, Self::Project(_)))
    }

    pub fn outside(&self, file: &Path) -> bool {
        match self {
            Self::Model { folder, .. } => extension(file, "tmdl") && !file.starts_with(folder),
            Self::Project(Some((project, _))) => !file.starts_with(project.root()),
            Self::Project(None) => false,
        }
    }

    pub fn invalidate(&mut self) {
        if let Self::Project(state) = self {
            *state = None;
        }
    }

    pub fn patterns(&self) -> Vec<String> {
        let mut patterns = vec![
            "**/*.tmdl".into(),
            "**/*.dax".into(),
            format!("**/{}", crate::FAMILIES),
            format!("**/{}", crate::TEMPLATES),
            "**/daxlint.yaml".into(),
        ];
        if matches!(self, Self::Project(_)) {
            patterns.push("**/dax-interact.config.json".into());
            // Include schemas outside the workspace or with nonstandard extensions.
            if let Ok(project) = Project::discover()
                && let Ok(files) = project.selected()
            {
                for name in files.iter().filter_map(|f| f.schema.as_deref()) {
                    patterns.push(
                        project
                            .schema_path(name)
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                }
            }
            patterns.push("**/*.json".into());
            patterns.sort();
            patterns.dedup();
        }
        patterns
    }

    pub fn analyze(&mut self, open: &Open, cache: &mut BindingCache) -> Result<Analysis, String> {
        let (folder, queries) = match self {
            Self::Project(state) => {
                if state.is_none() {
                    let project = Project::editor()?;
                    let selected = project.selected_with(
                        open.keys()
                            .filter(|p| extension(p, "dax"))
                            .map(PathBuf::as_path),
                    )?;
                    *state = Some((project, selected));
                }
                let (project, selected) = state.as_mut().unwrap();
                return analyze_project(project, selected, open);
            }
            Self::Model { folder, queries } => (folder.as_path(), queries.as_deref()),
        };
        let source = files(open, Some(folder), "tmdl")?;
        if source.is_empty() {
            return Err("Cannot read the model: no TMDL files.".into());
        }
        let mut load = load_tmdl(source.iter().map(|(p, t)| (p.as_str(), t.as_str())));
        let mut result = Analysis::default();
        result.add_files(source);
        let root = crate::model_root(folder)?;
        let recipe = root.join(crate::FAMILIES);
        let optional = |path: &Path| match read(open, path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("Cannot read {}: {e}", path.display())),
        };
        if let Some(text) = optional(&recipe)? {
            let path = root.join(crate::TEMPLATES);
            let templates = optional(&path)?;
            let file = path.to_string_lossy();
            load = dax_semantics::families::compose_cached(
                load,
                &recipe.to_string_lossy(),
                &text,
                templates.as_deref().map(|body| (file.as_ref(), body)),
                cache,
            );
            result.files.insert(recipe, Text::new(text));
            if let Some(body) = templates {
                result.files.insert(path, Text::new(body));
            }
        }
        if load.has_errors() {
            if let Some(d) = load
                .diagnostics
                .iter()
                .find(|d| d.code == "invalid-measure-family")
            {
                return Err(format!("Cannot read measure families: {}", d.message));
            }
            return Err("Cannot read the complete TMDL model. DAX analysis suspended.".into());
        }
        let bodies = cache.bind(&load.model);
        let mut index = ReferenceIndex::from_bodies(&load.model, bodies.iter().cloned());
        let mut nav = Navigation::default();
        nav.partial = open
            .iter()
            .any(|(p, b)| extension(p, "dax") && b.text.is_none());
        nav.declarations(&load.model);
        for body in &bodies {
            nav.model_body(body);
        }
        // Both commands prepend loader findings. Leave TMDL syntax to its editor.
        let check = dax_semantics::check_bound(&load, &bodies);
        result
            .diagnostics
            .extend(check.diagnostics.into_iter().skip(load.diagnostics.len()));
        let queries_found = files(open, queries, "dax")?;
        for (path, text) in &queries_found {
            nav.query(&mut index, path, text);
            let check = dax_semantics::check(&load, Input::Query(text));
            for mut d in check
                .diagnostics
                .into_iter()
                .skip(load.diagnostics.len())
                .chain(Parameters::default().diagnostics(Dax::Query(text)))
                .filter(|d| d.code != "missing-parameter")
            {
                d.span.source = Source::DaxFile { path: path.clone() };
                result.diagnostics.push(d);
            }
        }
        if let Some(rules) = result.rules(folder) {
            let lint = rules.lint_bound(&load, folder, &bodies);
            result
                .diagnostics
                .extend(lint.diagnostics.into_iter().skip(load.diagnostics.len()));
            let mut lint = |root: &Path, files: &[(String, String)]| {
                let lint = rules.lint_files(&load, files, root);
                result
                    .diagnostics
                    .extend(lint.diagnostics.into_iter().skip(load.diagnostics.len()));
            };
            if let Some(root) = queries {
                lint(root, &queries_found);
            } else {
                for file in &queries_found {
                    let parent = Path::new(&file.0).parent().unwrap_or(folder);
                    lint(parent, std::slice::from_ref(file));
                }
            }
        }
        result.add_files(queries_found);
        nav.collect(&index, &result.files);
        result.navigation.push(nav);
        Ok(result)
    }
}

impl Analysis {
    fn add_files(&mut self, files: Vec<(String, String)>) {
        self.files.extend(
            files
                .into_iter()
                .map(|(p, t)| (PathBuf::from(p), Text::new(t))),
        );
    }

    fn rules(&mut self, folder: &Path) -> Option<Rules> {
        match config::load(folder, None, true, Rules::parse) {
            Ok(rules) => Some(rules),
            Err(e) => {
                self.warning = Some(format!("Lint disabled: {e}"));
                None
            }
        }
    }
}

fn analyze_project(
    project: &mut Project,
    selected: &[ProjectQuery],
    open: &Open,
) -> Result<Analysis, String> {
    let root = project.root().to_owned();
    let mut result = Analysis::default();
    let rules = result.rules(&root);
    // A model name in one saved schema is not evidence about another.
    let mut groups = BTreeMap::new();
    for file in selected {
        let schema = file.schema.clone();
        let path = root.join(&file.path);
        if open.get(&path).is_some_and(|b| b.text.is_none()) {
            continue;
        }
        let query = project.query_with(file, |p| open.get(p).and_then(|b| b.text.clone()))?;
        result
            .diagnostics
            .extend(schema::check_project_query(&query, false)?.diagnostics);
        let (_, files) = groups
            .entry(schema)
            .or_insert_with(|| (query.load.unwrap().clone(), Vec::new()));
        files.push((query.path, query.text));
    }
    for (load, files) in groups.into_values() {
        let mut nav = Navigation::default();
        nav.partial = true;
        let mut index = ReferenceIndex::new(&load.model);
        for (path, text) in &files {
            nav.query(&mut index, path, text);
        }
        nav.collect(&index, &result.files);
        result.navigation.push(nav);
        if let Some(rules) = &rules {
            result
                .diagnostics
                .extend(rules.lint_files(&load, &files, &root).diagnostics);
        }
        result.add_files(files);
    }
    Ok(result)
}
