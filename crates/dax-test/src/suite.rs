//! Offline catalogs and engine-independent assertions.
use crate::compare::{self, Tolerance};
use crate::plan::reference;
use dax_contract::{
    ResultSet, ScalarType, Severity, TestKind, TestReport, TestResult, TestVerdict, Value,
};
use dax_live::{Dax, Edits, Parameters, Query};
use dax_model::Load;
use dax_semantics::{Input, Target, check_with_visibility};
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeSet;

mod duckdb;
pub use duckdb::{DuckDb, Recipe};
mod fixtures;
pub use fixtures::{Config, Fixtures, Location};
mod helper;
pub use helper::{cleanup, kept, recipe_schema};
mod run;
pub use run::{Mode, Run, Snapshot};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    cases: Vec<Spec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    id: String,
    kind: TestKind,
    input: Statement,
    #[serde(default)]
    parameters: Parameters,
    expect: Expect,
    #[serde(default)]
    compare: Options,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum Statement {
    Query(String),
    QueryFile(String),
    Measure {
        name: String,
        #[serde(default)]
        filters: Vec<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum Expect {
    Value(Value),
    Table {
        columns: Vec<Column>,
        rows: Vec<Vec<Value>>,
    },
    Snapshot(Vec<Column>),
    Error(String),
    #[serde(rename_all = "camelCase")]
    Structure {
        #[serde(default)]
        columns: Vec<Column>,
        min_rows: Option<usize>,
        max_rows: Option<usize>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Column {
    name: String,
    #[serde(rename = "type")]
    ty: ScalarType,
    #[serde(default)]
    key: bool,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default)]
    ordered: bool,
    #[serde(default, deserialize_with = "parse_number")]
    currency: u64,
    #[serde(default, deserialize_with = "parse_number")]
    double: f64,
}

fn parse_number<'de, D, T>(de: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    String::deserialize(de)?
        .parse()
        .map_err(serde::de::Error::custom)
}

pub struct Suite {
    cases: Vec<Case>,
}

// Serde's type errors can echo the offending cell. File positions are safe in CI.
fn input_error(error: serde_json::Error) -> String {
    let message = error.to_string();
    if message.starts_with("invalid type:") || message.starts_with("invalid value:") {
        format!(
            "Invalid input at line {}, column {}.",
            error.line(),
            error.column()
        )
    } else {
        message
    }
}

struct Case {
    id: String,
    kind: TestKind,
    query: String,
    parameters: Parameters,
    expect: Expect,
    error: Option<Regex>,
    keys: Vec<usize>,
    ordered: bool,
    tolerance: Tolerance,
}

fn scalar_type(value: &Value) -> Option<ScalarType> {
    Some(match value {
        Value::Blank => return None,
        Value::Integer(_) => ScalarType::Integer,
        Value::String(_) => ScalarType::String,
        Value::Currency(_) => ScalarType::Currency,
        Value::Double(_) => ScalarType::Double,
        Value::Boolean(_) => ScalarType::Boolean,
        Value::DateTime(_) => ScalarType::DateTime,
    })
}

fn validate(value: &Value) -> Result<(), String> {
    match value {
        Value::Double(n) if n.is_nan() => Err("Cannot compare NaN.".into()),
        Value::DateTime(text) => {
            let date = text
                .parse::<chrono::NaiveDateTime>()
                .map_err(|_| "Invalid dateTime.")?;
            if date.format("%Y-%m-%dT%H:%M:%S%.f").to_string() != *text {
                return Err("Use the engine's ISO dateTime form without a time zone.".into());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_rows(columns: &[Column], rows: &[Vec<Value>]) -> Result<(), String> {
    for (i, row) in rows.iter().enumerate() {
        if row.len() != columns.len() {
            return Err(format!("Wrong width in row {i}."));
        }
        for (column, value) in columns.iter().zip(row) {
            validate(value)?;
            if column.ty != ScalarType::Variant
                && scalar_type(value).is_some_and(|ty| ty != column.ty)
            {
                return Err(format!("Wrong type in row {i}, column {}.", column.name));
            }
            if column.key && matches!(value, Value::Double(n) if !n.is_finite()) {
                return Err("Non-finite row key.".into());
            }
        }
    }
    Ok(())
}

impl Statement {
    fn prepare(self, load: &Load, visible_only: bool) -> Result<String, String> {
        let query = match self {
            Self::Query(query) => query,
            Self::QueryFile(_) => {
                return Err(
                    "queryFile requires a CLI suite file. Supply inline query text instead.".into(),
                );
            }
            Self::Measure { name, filters } => {
                if !matches!(reference(&load.model, &name)?, Target::Measure(_)) {
                    return Err(if visible_only {
                        "Cannot verify the measure reference. It may be hidden from this caller."
                    } else {
                        "Expected a measure reference."
                    }
                    .into());
                }
                let mut expr = name;
                if !filters.is_empty() {
                    expr = format!("CALCULATE({expr}");
                    for filter in filters {
                        Query::prepare(Dax::Expression(&filter), &Edits::default())
                            .map_err(|d| d.message)?;
                        expr.push_str(&format!(",\nKEEPFILTERS(\n{filter}\n)"));
                    }
                    expr.push(')');
                }
                format!("EVALUATE ROW(\"value\", {expr})")
            }
        };
        let plain = Query::prepare(Dax::Query(&query), &Edits::default()).map_err(|d| d.message)?;
        if plain.evaluations() != 1 {
            return Err("Each case needs exactly one EVALUATE.".into());
        }
        let checked = check_with_visibility(load, Input::Query(&query), visible_only);
        if let Some(d) = checked
            .diagnostics
            .iter()
            .find(|d| d.severity == Severity::Error)
        {
            return Err(format!("{}: {}", d.code, d.message));
        }
        Ok(query)
    }
}

impl Spec {
    fn validate_expectation(&self) -> Result<(Option<Regex>, Vec<usize>, Tolerance), String> {
        let mut error = None;
        let columns: &[Column] = match &self.expect {
            Expect::Value(value) => {
                validate(value)?;
                &[]
            }
            Expect::Table { columns, rows } => {
                validate_rows(columns, rows)?;
                columns
            }
            Expect::Snapshot(columns) => columns,
            Expect::Error(pattern) => {
                let re = Regex::new(pattern).map_err(|e| e.to_string())?;
                if re.is_match("") {
                    return Err("An error pattern must not match empty text.".into());
                }
                error = Some(re);
                &[]
            }
            Expect::Structure {
                columns,
                min_rows,
                max_rows,
            } => {
                if columns.is_empty() && min_rows.is_none() && max_rows.is_none() {
                    return Err("Expected required columns or row bounds.".into());
                }
                if min_rows.zip(*max_rows).is_some_and(|(min, max)| min > max) {
                    return Err("minRows exceeds maxRows.".into());
                }
                columns
            }
        };
        let table = matches!(self.expect, Expect::Table { .. } | Expect::Snapshot(_));
        if table && columns.is_empty() {
            return Err("Expected at least one output column.".into());
        }
        let mut names = BTreeSet::new();
        let mut keys = Vec::new();
        for (i, column) in columns.iter().enumerate() {
            if column.name.trim().is_empty() || !names.insert(&column.name) {
                return Err("Expected unique, nonempty output labels.".into());
            }
            if column.key {
                keys.push(i);
            }
        }
        let Options {
            ordered,
            currency,
            double,
        } = self.compare;
        if (!table && (ordered || !keys.is_empty())) || (ordered && !keys.is_empty()) {
            return Err("Choose keys or ordered matching for a table or snapshot only.".into());
        }
        if !table && !matches!(self.expect, Expect::Value(_)) && (currency != 0 || double != 0.) {
            return Err("Tolerances only apply to values.".into());
        }
        if !double.is_finite() || double < 0. {
            return Err("Expected a finite, nonnegative double tolerance.".into());
        }
        let tolerance = Tolerance {
            relative: double,
            currency,
            ..Default::default()
        };
        Ok((error, keys, tolerance))
    }

    fn prepare(self, load: &Load, visible_only: bool) -> Result<Case, String> {
        let (error, keys, tolerance) = self.validate_expectation()?;
        let query = self.input.prepare(load, visible_only)?;
        if let Some(error) = self.parameters.diagnostics(Dax::Query(&query)).first() {
            return Err(error.message.clone());
        }
        Ok(Case {
            id: self.id,
            kind: self.kind,
            query,
            parameters: self.parameters,
            expect: self.expect,
            error,
            keys,
            ordered: self.compare.ordered,
            tolerance,
        })
    }
}

impl Suite {
    /// Check the entire file, including unselected cases, before opening a connection.
    pub fn parse(text: &str, load: &Load, selected: &[String]) -> Result<Self, String> {
        let catalog: Catalog = serde_json::from_str(text).map_err(input_error)?;
        catalog.validate_ids(selected)?;
        catalog.bind(load, selected, false)
    }

    pub fn checked(&self) -> TestReport {
        TestReport {
            source: dax_contract::TestSource::Offline,
            semantics: None,
            injected_definitions: 0,
            comparisons: 0,
            cases: self
                .cases
                .iter()
                .map(|c| c.result(TestVerdict::Checked, "Checked offline; not run."))
                .collect(),
        }
    }
}

impl Catalog {
    /// Only the CLI supplies a resolver. Inline and MCP suites cannot read paths.
    pub fn with_files(
        text: &str,
        read: impl Fn(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        let mut catalog: Self = serde_json::from_str(text).map_err(input_error)?;
        for spec in &mut catalog.cases {
            if let Statement::QueryFile(path) = &spec.input {
                spec.input = Statement::Query(read(path).map_err(|e| format!("{}: {e}", spec.id))?);
            }
        }
        Ok(catalog)
    }

    pub fn check(self, load: &Load, selected: &[String]) -> Result<Suite, String> {
        self.validate_ids(selected)?;
        self.bind(load, selected, false)
    }

    fn validate_ids(&self, selected: &[String]) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        for spec in &self.cases {
            let id = &spec.id;
            if id.trim().is_empty()
                || id
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
            {
                return Err("Expected a nonempty case id without control characters.".into());
            }
            if !ids.insert(id) {
                return Err(format!("Duplicate case id: {id}."));
            }
        }
        if let Some(id) = selected.iter().find(|id| !ids.contains(*id)) {
            return Err(format!("Unknown case: {id}."));
        }
        if ids.is_empty() {
            return Err("No test cases.".into());
        }
        Ok(())
    }

    fn bind(self, load: &Load, selected: &[String], visible_only: bool) -> Result<Suite, String> {
        if load.has_errors() {
            return Err("Cannot bind cases to incomplete TMDL. Run check first.".into());
        }
        let mut cases = Vec::new();
        for spec in self.cases {
            let id = spec.id.clone();
            let case = spec
                .prepare(load, visible_only)
                .map_err(|e| format!("{id}: {e}"))?;
            if selected.is_empty() || selected.contains(&id) {
                cases.push(case);
            }
        }
        Ok(Suite { cases })
    }
}

impl Case {
    fn result(&self, verdict: TestVerdict, message: &str) -> TestResult {
        test_result(&self.id, self.kind, verdict, message)
    }

    fn assess(
        &self,
        reply: Reply<'_>,
        baseline: Option<&[Vec<Value>]>,
    ) -> Result<TestResult, String> {
        use TestVerdict::*;
        let failed = |message| self.result(Failed, message);
        let passed = || self.result(Passed, "Matched.");
        let Reply::Rows(set, types) = reply else {
            return Ok(match reply {
                Reply::Rejected(messages) => match &self.error {
                    Some(re) if messages.iter().any(|m| re.is_match(m)) => passed(),
                    Some(_) => failed("Different query error."),
                    None => failed("Unexpected query error."),
                },
                Reply::Rows(..) => unreachable!(),
            });
        };
        if set.columns.len() != types.len() || set.rows.iter().any(|r| r.len() != types.len()) {
            return Err("Incomplete engine result.".into());
        }
        let result = self.assess_rows(set, &types, baseline)?;
        Ok(TestResult { types, ..result })
    }

    fn assess_rows(
        &self,
        set: &ResultSet,
        types: &[ScalarType],
        baseline: Option<&[Vec<Value>]>,
    ) -> Result<TestResult, String> {
        use TestVerdict::*;
        let failed = |message: &str| Ok(self.result(Failed, message));
        let scalar;
        let expected = match &self.expect {
            Expect::Error(_) => return failed("Expected a query error but the query succeeded."),
            Expect::Structure {
                columns,
                min_rows,
                max_rows,
            } => {
                for col in columns {
                    let mut found = set
                        .columns
                        .iter()
                        .zip(types)
                        .filter(|(c, _)| c.name == col.name);
                    if !matches!(found.next(), Some((_, ty)) if *ty == col.ty)
                        || found.next().is_some()
                    {
                        return failed("Shape mismatch: missing, ambiguous or mistyped column.");
                    }
                }
                if min_rows.is_some_and(|n| set.rows.len() < n)
                    || max_rows.is_some_and(|n| set.rows.len() > n)
                {
                    return failed("Row count outside bounds.");
                }
                return Ok(self.result(Passed, "Structure matched."));
            }
            Expect::Value(value) => {
                if types.len() != 1
                    || scalar_type(value)
                        .is_some_and(|ty| types[0] != ty && types[0] != ScalarType::Variant)
                {
                    return failed("Shape mismatch: expected one column of the specified type.");
                }
                scalar = [vec![value.clone()]];
                &scalar[..]
            }
            Expect::Table { columns, .. } | Expect::Snapshot(columns) => {
                if columns.len() != types.len() {
                    return failed("Shape mismatch: column count.");
                }
                for (i, column) in columns.iter().enumerate() {
                    if column.name != set.columns[i].name || column.ty != types[i] {
                        return failed(&format!("Shape mismatch: label or type at column {i}."));
                    }
                }
                match &self.expect {
                    Expect::Table { rows, .. } => rows,
                    _ => match baseline {
                        Some(rows) => rows,
                        None => {
                            validate_rows(columns, &set.rows)?;
                            return Ok(self.result(Recorded, "Recorded; not compared."));
                        }
                    },
                }
            }
        };
        if set
            .rows
            .iter()
            .flatten()
            .any(|v| matches!(v, Value::Double(n) if n.is_nan()))
        {
            return Err("Cannot compare NaN.".into());
        }
        let rows = compare::rows(
            expected,
            &set.rows,
            &self.keys,
            self.ordered,
            self.tolerance,
        )?;
        let (changed, missing, extra) = (rows.changed.len(), rows.missing.len(), rows.extra.len());
        let verdict = if changed + missing + extra == 0 {
            Passed
        } else {
            Failed
        };
        let message = format!(
            "{} matched, {changed} changed, {missing} missing, {extra} extra.",
            rows.matched
        );
        Ok(TestResult {
            rows: Some(rows),
            ..self.result(verdict, &message)
        })
    }
}

fn test_result(id: &str, kind: TestKind, verdict: TestVerdict, message: &str) -> TestResult {
    TestResult {
        id: id.into(),
        kind,
        verdict,
        query: None,
        types: vec![],
        message: message.into(),
        rows: None,
    }
}

/// One prepared model per provider. A missing fixture never falls back to the dev model.
pub trait Provider {
    fn query(&mut self, dax: &str, parameters: &Parameters) -> Result<Reply<'_>, String>;
}

pub enum Reply<'a> {
    Rows(&'a ResultSet, Vec<ScalarType>),
    Rejected(Vec<String>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use dax_contract::Value::*;
    use serde_json::json;

    fn load() -> Load {
        dax_model::load_tmdl([(
            "T.tmdl",
            "table T\n\tcolumn K\n\t\tdataType: int64\n\tmeasure M = SUM(T[K])\n",
        )])
    }

    #[test]
    fn visible_binding_leaves_unverified_query_names_to_the_engine() {
        let mut model = load();
        model.model.tables[0].measures[0].expression = None;
        let text = "EVALUATE { [M] + [Unverified] }";
        let query = || Statement::Query(text.into());
        assert!(query().prepare(&model, false).is_err());
        assert_eq!(query().prepare(&model, true).unwrap(), text);
        assert!(
            Statement::Query("EVALUATE [M]".into())
                .prepare(&model, true)
                .is_err()
        );
    }

    #[test]
    fn validate_the_whole_catalog_before_selection() {
        let good = json!({"id":"ok","kind":"dev model","input":{"measure":{"name":"[M]","filters":["T[K] = 5"]}},"expect":{"value":{"kind":"integer","value":"5"}}});
        let parse =
            |cases| Suite::parse(&json!({"cases":cases}).to_string(), &load(), &["ok".into()]);
        assert!(parse(vec![good.clone()]).is_ok());
        for bad in [
            json!({"id":"ok"}),
            json!({"extra":1}),
            json!({"kind":"typo"}),
            json!({"input":{"query":"EVALUATE ROW(\"x\",[Missing])"}}),
            json!({"input":{"measure":{"name":"[M]","filters":["T[Missing] = 2"]}}}),
            json!({"input":{"measure":{"name":"T[K]"}}}),
            json!({"expect":{"structure":{"minRows":2,"maxRows":1}}}),
            json!({"expect":{"error":"("}}),
            json!({"expect":{"value":{"kind":"integer","value":1}}}),
            json!({"expect":{"value":{"kind":"dateTime","value":"2025-02-29"}}}),
            json!({"expect":{"table":{"columns":[{"name":"[k]","type":"integer"}],"rows":[[{"kind":"boolean","value":true}]]}}}),
            json!({"compare":{"double":"NaN"}}),
        ] {
            let mut other = good.clone();
            other["id"] = json!("bad");
            other
                .as_object_mut()
                .unwrap()
                .extend(bad.as_object().unwrap().clone());
            assert!(parse(vec![good.clone(), other]).is_err(), "{bad}");
        }
    }

    #[test]
    fn shape_and_query_errors_are_not_row_mismatches() {
        let case = |expect| {
            let spec: Spec = serde_json::from_value(json!({"id":"x","kind":"dev model","input":{"query":"EVALUATE ROW(\"n\",1)"},"expect":expect})).unwrap();
            spec.prepare(&load(), false).unwrap()
        };
        let mut set = ResultSet {
            columns: vec![dax_contract::Column {
                name: "[n]".into(),
                node_id: None,
            }],
            rows: vec![],
        };
        let rows = |set, ty| Reply::Rows(set, vec![ty]);
        let structure =
            case(json!({"structure":{"columns":[{"name":"[n]","type":"integer"}],"maxRows":0}}));
        assert_eq!(
            structure
                .assess(rows(&set, ScalarType::Integer), None)
                .unwrap()
                .verdict,
            TestVerdict::Passed
        );
        assert_eq!(
            structure
                .assess(rows(&set, ScalarType::Double), None)
                .unwrap()
                .verdict,
            TestVerdict::Failed
        );
        let negative = case(json!({"error":"^invalid rate"}));
        for (reply, expected) in [
            (rows(&set, ScalarType::Integer), TestVerdict::Failed),
            (
                Reply::Rejected(vec!["different".into()]),
                TestVerdict::Failed,
            ),
            (
                Reply::Rejected(vec!["invalid rate".into()]),
                TestVerdict::Passed,
            ),
        ] {
            assert_eq!(negative.assess(reply, None).unwrap().verdict, expected);
        }
        let blank = case(json!({"value":{"kind":"blank"}}));
        for (values, expected) in [
            (vec![], TestVerdict::Failed),
            (vec![vec![Integer(0)]], TestVerdict::Failed),
            (vec![vec![Blank]], TestVerdict::Passed),
        ] {
            set.rows = values;
            assert_eq!(
                blank
                    .assess(Reply::Rows(&set, vec![ScalarType::Integer]), None)
                    .unwrap()
                    .verdict,
                expected
            );
        }
    }

    #[test]
    fn relative_distance_handles_overflow_between_finite_doubles() {
        let a = [vec![Double(1e308)]];
        let b = [vec![Double(-1e308)]];
        for (relative, matched) in [(2., 1), (1.99, 0)] {
            let tolerance = Tolerance {
                relative,
                ..Default::default()
            };
            let diff = compare::rows(&a, &b, &[], false, tolerance).unwrap();
            assert_eq!(diff.matched, matched);
        }
    }

    #[test]
    fn duplicate_heavy_exact_rows_keep_multiplicities_without_tolerant_search() {
        let a = vec![vec![Double(-0.), Integer(i64::MAX)]; 2_500];
        let mut b = vec![vec![Double(0.), Integer(i64::MAX)]; 1_250];
        b.extend(vec![vec![Double(0.), Currency(i64::MAX)]; 1_250]);
        let diff = compare::rows(&a, &b, &[], false, Tolerance::default()).unwrap();
        assert_eq!(diff.matched, 1_250);
        assert_eq!(diff.changed.len(), 1_250);
        assert_eq!(diff.changed[0], (1_250, 1_250));
        let tolerant = Tolerance {
            relative: 1e-9,
            ..Default::default()
        };
        assert!(
            compare::rows(&a, &b, &[], false, tolerant)
                .unwrap_err()
                .contains("budget")
        );
    }

    #[test]
    fn duplicate_matching_reassigns_tolerant_pairs_and_keeps_key_multiplicity() {
        let row = |k, x| vec![Integer(k), Currency(x), Double(1e10)];
        let a = vec![row(1, 2), row(1, 1), row(2, 5), row(3, 0)];
        let mut b = vec![row(1, 1), row(1, 3), row(2, 8), row(4, 0), row(4, 0)];
        b[1][2] = Double(1e10 + 1.);
        let t = Tolerance {
            relative: 1e-9,
            currency: 1,
            ..Default::default()
        };
        let diff = compare::rows(&a, &b, &[0], false, t).unwrap();
        assert_eq!(diff.matched, 2);
        assert_eq!(diff.changed, [(2, 2)]);
        assert_eq!(diff.missing, [3]);
        assert_eq!(diff.extra, [3, 4]);
        assert_eq!(compare::rows(&a, &b, &[], true, t).unwrap().matched, 1);
    }
}
