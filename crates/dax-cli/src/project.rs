//! Opt-in CLI adapter. Keep glob matching, validation and precedence in
//! dax-interact's resolver; never rewrite the query or choose a live target.
use crate::{read_text, require_query_path, schema};
use dax_contract::{Diagnostic, ScalarType, Value};
use dax_interact_core::{ProjectQuery, resolve_project};
use dax_live::Parameters;
use dax_model::{DataType, Load};
use dax_test::suite::{Output, QueryFile};
use serde_json::Value as Json;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::{env, fs};

const FILE: &str = "dax-interact.config.json";

pub struct Project {
    root: PathBuf,
    raw: String,
    schemas: HashMap<PathBuf, Load>,
}

pub struct Query<'a> {
    pub path: String,
    pub text: String,
    pub load: Option<&'a Load>,
    pub strict: bool,
    config: Json,
}

impl Project {
    pub fn discover() -> Result<Self, String> {
        let cwd = env::current_dir().map_err(|e| e.to_string())?;
        for root in cwd.ancestors() {
            let path = root.join(FILE);
            match path.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
                Ok(_) => {}
            }
            let raw = read_text(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            return Ok(Self {
                root: root.into(),
                raw,
                schemas: HashMap::new(),
            });
        }
        Err(format!("No {FILE} found from {}.", cwd.display()))
    }

    fn resolve(&self, paths: &[String], explicit: bool) -> Result<Vec<ProjectQuery>, String> {
        let raw = self.raw.strip_prefix('\u{feff}').unwrap_or(&self.raw);
        let queries = resolve_project(raw, paths, explicit, cfg!(windows))
            .map_err(|e| format!("{}: {e}", self.root.join(FILE).display()))?;
        if queries.is_empty() {
            return Err(format!("{FILE}: no .dax files selected."));
        }
        Ok(queries)
    }

    pub fn selected(&self) -> Result<Vec<ProjectQuery>, String> {
        self.selected_with(std::iter::empty())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn editor() -> Result<Self, String> {
        let mut project = Self::discover()?;
        // Windows may supply an 8.3 or differently cased working directory.
        // Normalize the root only: links below it are visible query paths.
        project.root = project.root.canonicalize().map_err(|e| e.to_string())?;
        Ok(project)
    }

    pub fn schema_path(&self, name: &str) -> PathBuf {
        absolute(&self.root, Path::new(name))
    }

    pub fn selected_with<'a>(
        &self,
        open: impl Iterator<Item = &'a Path>,
    ) -> Result<Vec<ProjectQuery>, String> {
        let mut paths = Vec::new();
        self.inventory(&self.root, &mut Vec::new(), &mut paths)
            .map_err(|e| format!("{}: {e}", self.root.display()))?;
        for file in open.filter(|p| p.starts_with(&self.root)) {
            paths.push(relative(&self.root, file).map_err(|e| e.to_string())?);
        }
        paths.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        paths.dedup();
        self.resolve(&paths, false)
    }

    // Match visible project paths, not link targets. Unlike a plain DAX
    // folder, an app routinely contains links (e.g. node_modules/.bin).
    fn inventory(
        &self,
        dir: &Path,
        ancestors: &mut Vec<PathBuf>,
        paths: &mut Vec<String>,
    ) -> std::io::Result<()> {
        let target = dir.canonicalize()?;
        if ancestors.contains(&target) {
            return Ok(());
        }
        ancestors.push(target);
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() || (kind.is_symlink() && path.is_dir()) {
                self.inventory(&path, ancestors, paths)?;
            } else if path
                .extension()
                .is_some_and(|ext| ext == "dax" || cfg!(windows) && ext.eq_ignore_ascii_case("dax"))
            {
                paths.push(relative(&self.root, &path)?);
            }
        }
        ancestors.pop();
        Ok(())
    }

    pub fn explicit(&mut self, path: &Path) -> Result<Query<'_>, String> {
        let cwd = env::current_dir().map_err(|e| e.to_string())?;
        let path = absolute(&cwd, path);
        let name = relative(&self.root, &path).map_err(|e| e.to_string())?;
        let mut queries = self.resolve(&[name], true)?;
        self.query(queries.pop().expect("one explicit file"))
    }

    pub fn query(&mut self, query: ProjectQuery) -> Result<Query<'_>, String> {
        self.query_with(&query, |_| None)
    }

    pub fn query_with(
        &mut self,
        query: &ProjectQuery,
        overlay: impl FnOnce(&Path) -> Option<String>,
    ) -> Result<Query<'_>, String> {
        let path = absolute(&self.root, Path::new(&query.path));
        require_query_path(&path)?;
        let load: Option<&Load> = if let Some(name) = &query.schema {
            let schema = self.schema_path(name);
            Some(match self.schemas.entry(schema) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let load =
                        schema::load(entry.key()).map_err(|e| format!("{}: {e}", query.path))?;
                    entry.insert(load)
                }
            })
        } else {
            None
        };
        let config = query
            .config
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| format!("{}: {e}", query.path))?
            .unwrap_or(Json::Null);
        Ok(Query {
            text: match overlay(&path) {
                Some(text) => text,
                None => path
                    .canonicalize()
                    .and_then(|target| read_text(&target))
                    .map_err(|e| format!("Cannot read {}: {e}", path.display()))?,
            },
            path: path.display().to_string(),
            load,
            strict: query.strict,
            config,
        })
    }
}

fn absolute(base: &Path, path: &Path) -> PathBuf {
    let mut full = PathBuf::new();
    for part in base.join(path).components() {
        if part == Component::ParentDir {
            full.pop();
        } else {
            full.push(part);
        }
    }
    full
}

fn relative(root: &Path, path: &Path) -> std::io::Result<String> {
    let mut components = path.components();
    for dir in root.components() {
        let matches = components.next().is_some_and(|p| {
            p == dir || cfg!(windows) && p.as_os_str().eq_ignore_ascii_case(dir.as_os_str())
        });
        if !matches {
            return Err(std::io::Error::other(format!(
                "{} is outside the project.",
                path.display()
            )));
        }
    }
    let name = components
        .as_path()
        .to_str()
        .ok_or_else(|| std::io::Error::other("Non-UTF-8 file path"))?;
    Ok(if cfg!(windows) {
        name.replace('\\', "/")
    } else {
        name.into()
    })
}

impl Query<'_> {
    pub fn case(self, parameters: &mut Parameters, inherit: bool) -> Result<QueryFile, String> {
        let outputs = if inherit {
            self.config["expectedOutputs"]
                .as_array()
                .map(|columns| {
                    columns
                        .iter()
                        .enumerate()
                        .map(|(i, column)| output(i, column))
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()
                .map_err(|e| format!("{}: {e}", self.path))?
        } else {
            None
        };
        let blocked = self.bind(parameters).into_iter().next().map(|d| d.message);
        Ok(QueryFile {
            text: self.text,
            outputs,
            blocked,
        })
    }

    pub fn bind(&self, parameters: &mut Parameters) -> Vec<Diagnostic> {
        let bindings = self.config["parameters"].as_object();
        parameters.bind_query(&self.text, |name, supplied| {
            let entry = bindings.and_then(|map| map.iter().find(|(k, _)| k.to_lowercase() == name));
            let Some((_, binding)) = entry else {
                return Ok(None);
            };
            if binding["kind"] != "scalar" {
                return Err(format!(
                    "{} is not an XMLA scalar. Rewrite with dax-interact first.",
                    binding["kind"]
                ));
            }
            if supplied {
                return Ok(None);
            }
            self.default_value(binding).map(Some)
        })
    }

    fn default_value(&self, binding: &Json) -> Result<Value, String> {
        if matches!(binding["onEmpty"].as_str(), Some("elide" | "error"))
            || binding["default"].is_null()
        {
            return Err("No usable scalar default. Supply a typed case parameter or rewrite with dax-interact first.".into());
        }
        let field = &binding["column"];
        let ty = self
            .field_type(field)
            .or_else(|| field["dataType"].as_str().and_then(dax_live::data_type));
        scalar(&binding["default"], ty)
    }

    fn field_type(&self, field: &Json) -> Option<DataType> {
        let table = field["table"].as_str()?.to_lowercase();
        let column = field["column"].as_str()?.to_lowercase();
        self.load?
            .model
            .tables
            .iter()
            .find(|t| t.name.to_lowercase() == table)?
            .columns
            .iter()
            .find(|c| c.name.to_lowercase() == column)?
            .data_type
    }
}

fn output(i: usize, column: &Json) -> Result<Output, String> {
    if column["ordinal"].as_u64() != Some(i as u64) {
        return Err(format!(
            "expectedOutputs must be in order starting at ordinal 0; check column {i}."
        ));
    }
    let table = column["table"].as_str().unwrap_or_default();
    let label = column["name"].as_str().ok_or("Missing output name.")?;
    let ty = if let Some(ty) = column["dataType"].as_str() {
        Some(match dax_live::data_type(ty) {
            Some(DataType::String) => ScalarType::String,
            Some(DataType::Int64) => ScalarType::Integer,
            Some(DataType::Boolean) => ScalarType::Boolean,
            Some(DataType::Double) => ScalarType::Double,
            Some(DataType::Decimal) => ScalarType::Currency,
            Some(DataType::DateTime) => ScalarType::DateTime,
            Some(DataType::Variant) => ScalarType::Variant,
            _ => return Err(format!("Unsupported expectedOutputs type at column {i}.")),
        })
    } else {
        None
    };
    Ok(Output {
        name: format!("{table}[{label}]"),
        ty,
    })
}

fn scalar(value: &Json, ty: Option<DataType>) -> Result<Value, String> {
    const AMBIGUOUS: &str = "Ambiguous or out-of-range scalar default. Supply a typed case parameter or rewrite with dax-interact first.";
    match value {
        Json::Bool(b) => Ok(Value::Boolean(*b)),
        Json::String(s) if ty == Some(DataType::DateTime) => {
            let time = if s.len() == 10 {
                format!("{s}T00:00:00")
            } else {
                s.clone()
            };
            Ok(Value::DateTime(time))
        }
        Json::String(s) => Ok(Value::String(s.clone())),
        Json::Number(n) if !n.as_str().contains(['.', 'e', 'E']) => {
            Ok(Value::Integer(n.as_i64().ok_or(AMBIGUOUS)?))
        }
        Json::Number(n) if ty == Some(DataType::Double) => {
            Ok(Value::Double(n.as_f64().ok_or(AMBIGUOUS)?))
        }
        Json::Number(n) if ty == Some(DataType::Decimal) => currency(n.as_str())
            .map(Value::Currency)
            .ok_or(AMBIGUOUS.into()),
        _ => Err(AMBIGUOUS.into()),
    }
}

// Move the decimal point to ten-thousandths. Strip insignificant zeros
// before parsing so even a long mantissa can fit without rounding.
fn currency(raw: &str) -> Option<i64> {
    let (mantissa, exponent) = raw.split_once(['e', 'E']).unwrap_or((raw, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    let significant = digits.trim_end_matches('0');
    if significant.is_empty() || significant == "-" {
        return Some(0);
    }
    let zeros = digits.len() - significant.len();
    let shift = exponent
        .parse::<i64>()
        .ok()?
        .checked_add(4 + zeros as i64 - fraction.len() as i64)?;
    let factor = 10_i64.checked_pow(shift.try_into().ok()?)?;
    significant.parse::<i64>().ok()?.checked_mul(factor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_currency_scales_exponents_without_rounding() {
        for (raw, expected) in [
            ("1e-4", Some(1)),
            ("1.25e2", Some(1_250_000)),
            ("-92233720368547758080e-5", Some(i64::MIN)),
            ("9.223372036854775808e14", None),
            ("1.00000000000000000000000000001e-4", None),
            ("1e100000", None),
            ("1e-100000", None),
        ] {
            let value = serde_json::from_str(raw).unwrap();
            assert_eq!(
                scalar(&value, Some(DataType::Decimal)).ok(),
                expected.map(Value::Currency),
                "{raw}"
            );
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn project_query_links_match_and_report_the_visible_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alias.dax");
        let target = dir.path().join("shared.txt");
        fs::write(&target, "EVALUATE { @p }").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &path).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_file(&target, &path) {
            // Windows may require the Create symbolic links privilege.
            if e.raw_os_error() == Some(1314) {
                return;
            }
            panic!("{e}");
        }
        let mut project = Project {
            root: dir.path().into(),
            raw: r#"{"queries":{"alias.dax":{"parameters":{"p":{"kind":"scalar","default":1}}}}}"#
                .into(),
            schemas: HashMap::new(),
        };
        let file = project.selected().unwrap().pop().unwrap();
        let query = project.query(file).unwrap();
        assert_eq!(Path::new(&query.path), path);
        assert_eq!(query.text, "EVALUATE { @p }");
        assert!(query.bind(&mut Parameters::default()).is_empty());
        assert!(crate::read_query(&path).is_err());
    }

    #[test]
    fn sample_inventory_and_xmla_bindings_match_dax_interact() {
        let root = Path::new("../../fixtures/project").canonicalize().unwrap();
        let raw = read_text(&root.join(FILE)).unwrap();
        let upstream = resolve_project(
            &raw,
            &[
                "src/queries/archive/old.dax".into(),
                "src/queries/parts.dax".into(),
                "src/queries/stock/top.dax".into(),
            ],
            false,
            cfg!(windows),
        )
        .unwrap();
        let mut project = Project {
            root,
            raw,
            schemas: HashMap::new(),
        };
        let selected = project.selected().unwrap();
        assert_eq!(
            serde_json::to_value(&selected).unwrap(),
            serde_json::to_value(&upstream).unwrap()
        );
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].schema.as_deref(), Some("../app/schema.json"));
        assert_eq!(selected[1].schema.as_deref(), Some("stock.json"));
        assert!(selected[0].config.is_none());
        for (file, expected) in selected
            .into_iter()
            .zip([json!({}), json!({"n":{"kind":"integer","value":"2"}})])
        {
            let query = project.query(file).unwrap();
            let mut params = Parameters::default();
            assert!(query.bind(&mut params).is_empty());
            assert_eq!(serde_json::to_value(params).unwrap(), expected);
        }
    }

    #[test]
    fn resolved_scalars_keep_exact_numbers_and_do_not_guess_dates_or_fractions() {
        let raw = r#"{"parameters":{
            "p":{"kind":"scalar","default":9007199254740993},
            "cash":{"kind":"scalar","column":{"table":"T","column":"Price","dataType":"currency"},"default":-900719925474.0993},
            "date":{"kind":"scalar","column":{"table":"T","column":"Day","dataType":"date"},"default":"2025-01-01"},
            "text":{"kind":"scalar","default":"2025-01-01"},
            "b":{"kind":"scalar","default":false},
            "unrelated":{"kind":"filterTable"}
        }}"#;
        let file = resolve_project(raw, &["a.dax".into()], false, false)
            .unwrap()
            .pop()
            .unwrap();
        let query = Query {
            path: file.path,
            strict: false,
            load: None,
            text: "EVALUATE { @P, @cash, @date, @text, @b }".into(),
            config: serde_json::from_str(&file.config.unwrap()).unwrap(),
        };
        let mut params = Parameters::default();
        assert!(query.bind(&mut params).is_empty());
        assert_eq!(
            serde_json::to_value(params).unwrap(),
            json!({
                "p":{"kind":"integer","value":"9007199254740993"},
                "cash":{"kind":"currency","value":"-9007199254740993"},
                "date":{"kind":"dateTime","value":"2025-01-01T00:00:00"},
                "text":{"kind":"string","value":"2025-01-01"},
                "b":{"kind":"boolean","value":false}
            })
        );
        for binding in [
            json!({"default":null}),
            json!({"default":1.25}),
            json!({"default":1,"onEmpty":"error"}),
            json!({"default":1,"onEmpty":"elide"}),
            json!({"default":9223372036854775808u64}),
        ] {
            assert!(query.default_value(&binding).is_err());
        }
    }
}
