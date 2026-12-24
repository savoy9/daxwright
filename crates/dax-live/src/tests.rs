use super::{edits, rows::Rows};
use dax_model::{Model, load_tmdl};
use std::{fs, path::Path};

#[test]
fn both_targets_request_binary_xml_unless_disabled() {
    use crate::Target;
    use xmla_rs::Encoding;

    let desktop = Target::Desktop(12345);
    let service = Target::Service {
        workspace: "powerbi://api.powerbi.com/v1.0/myorg/Example",
        model: "DispatchLab",
    };
    assert_eq!(desktop.encoding(false), Encoding::SxXpress);
    assert_eq!(desktop.encoding(true), Encoding::Xpress);
    assert_eq!(service.encoding(false), Encoding::SxXpress);
    assert_eq!(service.encoding(true), Encoding::Xpress);
}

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

fn differences(expected: &Model, actual: &Model) -> Vec<String> {
    edits::differences(expected, actual)
        .unwrap()
        .into_iter()
        .map(|d| d.to_string())
        .collect()
}

pub(super) fn replay() -> Rows {
    serde_json::from_slice(&fs::read("tests/rows.json").unwrap()).unwrap()
}

fn folder(text: &str) -> dax_model::Load {
    let load = load_tmdl([("T.tmdl", text)]);
    assert!(!load.has_errors(), "{:?}", load.diagnostics);
    load
}

fn live(text: &str) -> crate::LiveModel {
    crate::LiveModel {
        model: folder(text).model,
        unavailable: vec![],
    }
}

#[test]
fn overrides_include_transitive_callers_and_map_both_sources() {
    use crate::{Dax, Edits, Query};
    let model = "table T\r\n\tmeasure Base = 1\r\n\tmeasure Mid = [Base]+1\r\n\tmeasure Final = T[Mid]\r\n\tmeasure Other = 4\r\n";
    let changed = model.replace("= 1", "=\r\n\t\t\t2 +\r\n\t\t\t3");
    let load = folder(&changed);
    let edits = Edits::between(&live(model), &load).unwrap();
    let input = "// DEFINE\r\ndEfInE VAR n = 2\r\nEVALUATE { [Final] + n }";
    let query = Query::prepare(Dax::Query(input), &edits).unwrap();
    assert_eq!(
        query.dax(),
        "// DEFINE\r\ndEfInE\nMEASURE 'T'[Base] =\n2 +\n3\nMEASURE 'T'[Mid] =\n[Base]+1\nMEASURE 'T'[Final] =\nT[Mid]\n VAR n = 2\r\nEVALUATE { [Final] + n }"
    );
    let at = query.span(5, 1, 5, 1).unwrap();
    assert_eq!(
        at.source,
        dax_contract::Source::Tmdl {
            path: "T.tmdl".into()
        }
    );
    assert_eq!(&changed[at.start as usize..at.end as usize], "3");
    let at = query.span(11, 12, 11, 18).unwrap();
    assert_eq!(&input[at.start as usize..at.end as usize], "[Final]");
    assert!(
        Query::prepare(
            Dax::Query("DEFINE MEASURE T[bAsE] = 5 EVALUATE {[Final]}"),
            &edits
        )
        .is_err()
    );
}

#[test]
fn adds_measures_and_follows_functions_through_callers() {
    use crate::{Dax, Edits, Query};
    let model = "function 'Lab.Twice' = (n : NUMERIC VAL) => n * 2\nfunction Plus = (n : NUMERIC VAL) => Lab.Twice(n) + 1\ntable T\n\tmeasure M = Plus(2)\n";
    let changed = model.replace("* 2", "* 3") + "\tmeasure New = [M]\n";
    let load = folder(&changed);
    let edits = Edits::between(&live(model), &load).unwrap();
    let q = Query::prepare(Dax::Expression("[New] // end"), &edits).unwrap();
    assert!(
        q.dax()
            .contains("FUNCTION Lab.Twice =\n(n : NUMERIC VAL) => n * 3")
    );
    assert!(q.dax().contains("FUNCTION Plus"));
    assert!(q.dax().contains("MEASURE 'T'[M]"));
    assert!(q.dax().contains("MEASURE 'T'[New]"));
    assert!(
        Query::prepare(
            Dax::Query("DEFINE FUNCTION Lab.Twice = (n) => n EVALUATE {[M]}"),
            &edits
        )
        .is_err()
    );
}

#[test]
fn refuses_unsafe_differences_and_incomplete_edges() {
    use crate::Edits;
    let model = "table T\n\tmeasure Base = 1\n\tmeasure Mid = [Base]\n";
    for change in [
        model.replace("Mid", "Renamed"),
        model.replace("\tmeasure Mid = [Base]\n", ""),
        model.replace("= 1", "= 1\n\t\tformatStringDefinition = \"0\""),
        format!("{model}\tcolumn Other = 2\n"),
    ] {
        let Err(reason) = Edits::between(&live(model), &folder(&change)) else {
            panic!("unsafe edit")
        };
        assert!(reason.contains("Deploy"), "{reason}");
    }
    for (extra, why) in [
        ("\tcolumn Frozen = [Mid]\n", "column.expression"),
        (
            "table G\n\tcalculationGroup\n\t\tcalculationItem Frozen = [Mid]\n",
            "calculationItem.expression",
        ),
        (
            "\tmeasure Maybe = SUMX(INFO.VIEW.COLUMNS(), [Base])\n",
            "Unresolved",
        ),
        ("\t\tformatStringDefinition = \"0\"\n", "dynamic format"),
    ] {
        let original = format!("{model}{extra}");
        let load = folder(&original.replace("= 1", "= 2"));
        let Err(reason) = Edits::between(&live(&original), &load) else {
            panic!("missed {why}")
        };
        assert!(reason.contains(why), "{reason}");
    }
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
fn unrelated_structural_drift_blocks_an_otherwise_valid_edit() {
    use crate::Edits;
    let model = "table T\n\tmeasure Base = 1\n\tcolumn K\n\t\tdataType: int64\n\tpartition T = calculated\n\t\tsource = {1}\ntable B\n\tcolumn K\n\t\tdataType: int64\nrelationship R\n\tfromColumn: T.K\n\ttoColumn: B.K\n";
    for drift in [
        model.replace("{1}", "{2}"),
        model.replace("relationship R", "relationship R\n\tisActive: false"),
        format!("{model}expression Shared = 1\n"),
    ] {
        let changed = folder(&drift.replace("Base = 1", "Base = 2"));
        assert!(Edits::between(&live(model), &changed).is_err());
    }
    let changed = folder(&model.replace("Base = 1", "Base = 2\n\t\tdisplayFolder: Edited"));
    let edits = Edits::between(&live(model), &changed).unwrap();
    assert!(edits.warning.is_some());
    assert_eq!(edits.definitions.len(), 1);
}

#[test]
fn expression_maps_utf16_after_non_bmp_text_and_preserves_line_comments() {
    let expression = "\"\u{1f680}\" & [Absent] // comment";
    let query = crate::Query::prepare(crate::Dax::Expression(expression), &crate::Edits::default())
        .unwrap();
    assert_eq!(
        query.dax(),
        format!("EVALUATE ROW(\"value\",\n{expression}\n)")
    );
    let at = query.span(2, 8, 2, 15).unwrap();
    assert_eq!(&expression[at.start as usize..at.end as usize], "[Absent]");
    assert!(query.span(1, 1, 1, 1).is_none());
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
    #[ignore = "requires an explicitly approved service model; one literal row only"]
    fn run_service_literal() {
        let workspace = env::var("DAX_WORKSPACE").unwrap();
        let model = env::var("DAX_MODEL").unwrap();
        let result = crate::run(
            Target::Service {
                workspace: &workspace,
                model: &model,
            },
            crate::Dax::Expression("42"),
            None,
            dax_contract::Budget {
                rows: 1,
                ..crate::DEFAULT_BUDGET
            },
        );
        let dax_contract::Outcome::Ok {
            engine: Some(report),
        } = result.outcome
        else {
            panic!("Service run failed")
        };
        assert!(!result.truncated);
        assert!(report.queries[0].result_sets[0].rows[0] == [dax_contract::Value::Integer(42)]);
    }

    #[test]
    #[ignore = "requires both disposable DispatchLab Desktop instances"]
    fn run_dependent() {
        use crate::{DEFAULT_BUDGET, Dax, run};
        use dax_contract::{Outcome, Value};
        let original = Target::Desktop(env::var("DAX_PORT").unwrap().parse().unwrap());
        let deployed = Target::Desktop(env::var("DAX_DEPLOYED_PORT").unwrap().parse().unwrap());
        let files = files(Path::new(&env::var("DAX_TMDL").unwrap()));
        let edited = load_tmdl(files.iter().map(|(p, t)| (p.as_str(), t.as_str())));
        let input = Dax::Query(
            "DEFINE VAR n = 2 EVALUATE ROW(\"dependent\", [Run Final], \"function\", [Run Via Function], \"var\", n)",
        );
        let read = |target, edits| {
            let result = run(target, input, edits, DEFAULT_BUDGET);
            let Outcome::Ok {
                engine: Some(mut report),
            } = result.outcome
            else {
                panic!("Desktop run failed")
            };
            assert!(!result.truncated);
            report.queries.remove(0).result_sets
        };
        let before = read(original, None);
        assert!(before[0].rows[0] == [Value::Integer(15), Value::Integer(31), Value::Integer(2)]);
        let preview = read(original, Some(&edited));
        assert!(preview[0].rows[0] == [Value::Integer(30), Value::Integer(121), Value::Integer(2)]);
        assert!(preview == read(deployed, None));
        assert!(before == read(original, None));
    }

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
