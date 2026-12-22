use super::{facts, rows::Rows};
use dax_model::{Model, load_tmdl};
use std::{collections::BTreeSet, fs, path::Path};

fn files(folder: &Path) -> Vec<(String, String)> {
    let mut paths: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort_by_key(|p| (p.is_dir(), p.clone()));
    let mut files = Vec::new();
    for path in paths {
        assert!(!path.is_symlink());
        if path.is_dir() {
            files.extend(self::files(&path));
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("tmdl"))
        {
            files.push((
                path.display().to_string(),
                fs::read_to_string(path).unwrap(),
            ));
        }
    }
    files
}

fn tmdl(files: Vec<(String, String)>) -> Model {
    assert!(!files.is_empty());
    let load = load_tmdl(
        files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    assert!(
        !load.has_errors(),
        "Cannot compare an incomplete TMDL model"
    );
    load.model
}

fn fixture() -> Model {
    let mut inputs = files(Path::new("tests/fixture"));
    let lab = Path::new("../../benchmarks/agent-eval/DispatchLab.SemanticModel/definition");
    for file in ["database.tmdl", "tables/Dispatch.tmdl"] {
        inputs.push((file.into(), fs::read_to_string(lab.join(file)).unwrap()));
    }
    tmdl(inputs)
}

fn comparable(model: &Model) -> facts::Facts {
    let mut facts = facts::extract(model, false);
    facts.remove("order|tables"); // TMDL ref order has no XMLA counterpart.
    for fields in facts.values_mut() {
        for text in fields.values_mut() {
            if text.contains("\r\n") {
                *text = text.replace("\r\n", "\n");
            }
        }
    }
    facts
}

// Return object and field, never a model expression or a partition's query.
fn differences(expected: &Model, actual: &Model) -> Vec<String> {
    let expected = comparable(expected);
    let mut actual = comparable(actual);
    for (key, fields) in &expected {
        if (key.starts_with("measure|") || key.starts_with("column|"))
            && fields.contains_key("expression")
            && !fields.contains_key("dataType")
            && let Some(fields) = actual.get_mut(key)
        {
            fields.remove("dataType");
        }
    }
    let mut changes = Vec::new();
    for key in expected
        .keys()
        .chain(actual.keys())
        .collect::<BTreeSet<_>>()
    {
        match (expected.get(key), actual.get(key)) {
            (Some(a), Some(b)) => {
                for field in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
                    if a.get(field) != b.get(field) {
                        changes.push(format!("{key}.{field}"));
                    }
                }
            }
            (None, _) => changes.push(format!("{key}: live only")),
            (_, None) => changes.push(format!("{key}: TMDL only")),
        }
    }
    changes
}

fn replay() -> Rows {
    serde_json::from_slice(&fs::read("tests/rows.json").unwrap()).unwrap()
}

#[test]
fn replay_matches_tmdl_even_with_unordered_rows() {
    let mut rows = replay();
    rows.tables.reverse();
    rows.columns.reverse();
    rows.items.reverse();
    rows.levels.reverse();
    let live = rows.build().unwrap();
    assert_eq!(differences(&fixture(), &live), Vec::<String>::new());
}

#[test]
fn comparison_keeps_explicit_types_and_expression_text() {
    let mut live = replay().build().unwrap();
    let t = live
        .tables
        .iter_mut()
        .find(|t| t.name == "Dispatch")
        .unwrap();
    t.columns
        .iter_mut()
        .find(|c| c.name == "Units")
        .unwrap()
        .data_type = None;
    t.measures
        .iter_mut()
        .find(|m| m.name == "Billed")
        .unwrap()
        .expression = Some("1".into());
    assert_eq!(
        differences(&fixture(), &live),
        [
            "column|Dispatch|Units.dataType",
            "measure|Dispatch|Billed.expression"
        ]
    );
}

#[test]
fn blank_optional_bodies_are_absent_but_required_bodies_fail() {
    let mut rows = replay();
    rows.kpis[0].target_expression = Some(" ".into());
    rows.kpis[0].trend_expression = Some(String::new());
    rows.table_permissions[0].filter_expression = Some("\r\n".into());
    let model = rows.build().unwrap();
    let days = model
        .tables
        .iter()
        .flat_map(|t| &t.measures)
        .find(|m| m.name == "Days")
        .unwrap();
    assert!(days.kpi_target.is_none() && days.kpi_trend.is_none());
    assert!(days.kpi_status.is_some());
    assert!(model.roles[0].tables[0].filter.is_none());
    let mut rows = replay();
    rows.measures[0].expression = Some(" ".into());
    assert!(rows.build().unwrap_err().contains("measure expression"));
}

#[test]
fn item_order_accepts_defaults_and_sparse_ordinals() {
    for (first, second) in [(-1, -1), (1, 5)] {
        let mut rows = replay();
        rows.items[0].ordinal = Some(first);
        rows.items[1].ordinal = Some(second);
        if first != second {
            rows.items.reverse();
        }
        assert!(differences(&fixture(), &rows.build().unwrap()).is_empty());
    }
}

#[test]
fn incomplete_metadata_does_not_reach_the_binder() {
    let mut rows = replay();
    rows.measures[0].expression = None;
    assert!(rows.build().unwrap_err().contains("measure expression"));
    let mut rows = replay();
    rows.relationships[0].from_column_id = rows.relationships[0].to_column_id;
    assert!(rows.build().unwrap_err().contains("another table"));
    let mut rows = replay();
    rows.partitions[0].type_ = Some(99);
    assert!(rows.build().unwrap_err().contains("partition kind"));
    let mut rows = replay();
    rows.formats.clear();
    let Err(reason) = super::assemble(rows, vec!["TMSCHEMA_FORMAT_STRING_DEFINITIONS"]) else {
        panic!("missing definition accepted");
    };
    assert!(reason.contains("referenced definition"));
    assert!(reason.contains("TMSCHEMA_FORMAT_STRING_DEFINITIONS"));
}

#[cfg(feature = "live-tests")]
mod live {
    use super::*;
    use crate::Target;
    use std::env;
    use xmla_rs::tmschema::{CalendarColumnGroup, CalendarColumnReference};

    #[test]
    #[ignore = "requires an explicitly selected engine and a local definition"]
    fn compare_engine() {
        let reference = tmdl(files(Path::new(&env::var("DAX_TMDL").unwrap())));
        let workspace = env::var("DAX_WORKSPACE");
        let model = env::var("DAX_MODEL");
        let target = match (env::var("DAX_PORT"), &workspace, &model) {
            (Ok(port), Err(_), Err(_)) => Target::Desktop(port.parse().unwrap()),
            (Err(_), Ok(workspace), Ok(model)) => Target::Service { workspace, model },
            _ => panic!("Set DAX_PORT or both DAX_WORKSPACE and DAX_MODEL"),
        };
        let loaded = target.load().unwrap();
        eprintln!("Unavailable: {:?}", loaded.unavailable);
        let changes = differences(&reference, &loaded.model);
        assert!(
            changes.is_empty(),
            "{} differences: {:?}",
            changes.len(),
            &changes[..changes.len().min(12)]
        );
    }

    #[test]
    #[ignore = "only on the disposable Desktop fixture"]
    fn record_desktop() {
        let port = env::var("DAX_RECORD_PORT").unwrap().parse().unwrap();
        let mut connection = Target::Desktop(port).connect().unwrap();
        let (rows, unavailable) = Rows::read(&mut connection).unwrap();
        let groups = connection.metadata::<CalendarColumnGroup>().unwrap();
        let refs = connection.metadata::<CalendarColumnReference>().unwrap();
        connection.close().unwrap();
        assert!(unavailable.is_empty());
        assert_eq!((groups.len(), refs.len()), (1, 1));
        assert_eq!(refs[0].calendar_column_group_id, groups[0].id);
        assert_eq!(refs[0].is_primary_column, Some(true));
        let recording = serde_json::to_string_pretty(&rows).unwrap();
        let changes = differences(&fixture(), &rows.build().unwrap());
        assert!(changes.is_empty(), "{changes:?}");
        let path = env::var("DAX_RECORD_PATH").unwrap();
        assert!(Path::new(&path).is_absolute() && !Path::new(&path).exists());
        fs::write(path, recording + "\n").unwrap();
    }
}
