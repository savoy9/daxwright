use dax_model::{facts, load_bim, load_tmdl, vpax};

const BIM: &str = r#"{
  "name":"Database", "compatibilityLevel":1702,
  "model":{
    "culture":"en-US", "defaultMode":"import", "defaultMeasure":{"table":"Sale","measure":"Revenue"},
    "functions":[{"name":"Local.Twice","expression":["(x) =>","x * 2"],"isHidden":true}],
    "tables":[
      {"name":"Sale","columns":[
        {"name":"Key","dataType":"int64","sourceColumn":"k","isNullable":false,
         "relatedColumnDetails":{"groupByColumns":[{"groupingColumn":"Net"}]},
         "variations":[{"name":"View","defaultHierarchy":{"table":"Sale","hierarchy":"Path"}}]},
        {"name":"Net","type":"calculated","expression":"Sale[Key] + 1","sortByColumn":"key"}
      ],"measures":[{
        "name":"Revenue","expression":["VAR n = SUM(Sale[Net])","RETURN Local.Twice(n)"],
        "formatStringDefinition":{"expression":"\"0\""},
        "detailRowsDefinition":{"expression":"Sale"},
        "kpi":{"targetExpression":"1","statusExpression":"2","trendExpression":"3"}
      }],"hierarchies":[{"name":"Path","levels":[
        {"name":"Value","column":"net","ordinal":1},{"name":"ID","column":"Key","ordinal":0}
      ]}],"partitions":[{"name":"Import","mode":"import","source":{"type":"m","expression":["let x = 1","in x"]}}]},
      {"name":"Key.Map","columns":[{"name":"K","type":"calculatedTableColumn","sourceColumn":"[K]","isKey":true}],
       "partitions":[{"name":"Map","source":{"type":"calculated","expression":"ROW(\"K\",1)"}}]},
      {"name":"Period","calculationGroup":{"precedence":5,"calculationItems":[
        {"name":"Double","ordinal":1,"expression":"2 * SELECTEDMEASURE()"},
        {"name":"Base","ordinal":0,"expression":"SELECTEDMEASURE()","formatStringDefinition":{"expression":"\"0\""}}
      ],"noSelectionExpression":{"expression":"0"},"multipleOrEmptySelectionExpression":{"expression":"1"}},
       "partitions":[{"name":"Period","source":{"type":"calculationGroup"}}]}
    ],
    "relationships":[{"name":"Link","fromTable":"sale","fromColumn":"key","toTable":"Key.Map","toColumn":"K","isActive":false,"crossFilteringBehavior":"bothDirections"}],
    "roles":[{"name":"Reader","modelPermission":"read","tablePermissions":[
      {"name":"sale","filterExpression":"Sale[Key] > 0","columnPermissions":[{"name":"net","metadataPermission":"none"}]}
    ]}],
    "perspectives":[{"name":"Report","tables":[{"name":"Sale","measures":[{"name":"Revenue"}]}]}]
  }
}"#;

const TMDL: &str = r#"model Model
	culture: en-US
	defaultMode: import
	defaultMeasure: Sale.Revenue
function 'Local.Twice' =
		(x) =>
		x * 2
	isHidden
table Sale
	column Key
		dataType: int64
		sourceColumn: k
		isNullable: false
		relatedColumnDetails
			groupByColumn: Net
		variation View
			defaultHierarchy: Sale.Path
	column Net = Sale[Key] + 1
		sortByColumn: Key
	measure Revenue =
			VAR n = SUM(Sale[Net])
			RETURN Local.Twice(n)
		formatStringDefinition = "0"
		detailRowsDefinition = Sale
		kpi
			targetExpression = 1
			statusExpression = 2
			trendExpression = 3
	hierarchy Path
		level ID
			column: Key
		level Value
			column: Net
	partition Import = m
		mode: import
		source =
				let x = 1
				in x
table 'Key.Map'
	column K
		sourceColumn: [K]
		isKey
	partition Map = calculated
		source = ROW("K",1)
table Period
	calculationGroup
		precedence: 5
		calculationItem Base = SELECTEDMEASURE()
			formatStringDefinition = "0"
		calculationItem Double = 2 * SELECTEDMEASURE()
		noSelectionExpression = 0
		multipleOrEmptySelectionExpression = 1
relationship Link
	fromColumn: Sale.Key
	toColumn: 'Key.Map'.K
	isActive: false
	crossFilteringBehavior: bothDirections
role Reader
	modelPermission: read
	tablePermission Sale = Sale[Key] > 0
		columnPermission Net = none
perspective Report
	perspectiveTable Sale
		perspectiveMeasure Revenue
"#;

#[test]
fn equivalent_declarations_have_identical_binding_facts() {
    let folder = load_tmdl([("model.tmdl", TMDL)]);
    assert!(!folder.has_errors(), "{:?}", folder.diagnostics);
    let model = load_bim(BIM).unwrap().model;
    assert_eq!(
        facts::extract(&model).unwrap(),
        facts::extract(&folder.model).unwrap()
    );
    assert_eq!(
        model.preview.unwrap().fields,
        folder.model.preview.unwrap().fields
    );
    assert_eq!(model.tables[0].columns[0].is_nullable, Some(false));
    assert_eq!(model.tables[0].measures[0].perspectives, ["Report"]);
    assert!(model.relationships[0].from_source.is_none());
    assert!(
        model.functions[0]
            .expression
            .as_ref()
            .unwrap()
            .file_span(0..1)
            .is_none()
    );
}

#[test]
fn server_fields_and_internal_row_numbers_do_not_change_the_model() {
    let db = r#"{"model":{"modifiedTime":"2020-01-01T00:00:00",
      "automaticAggregationOptions":{"queryCoverage":0.9},
      "tables":[{"name":"Sale","columns":[
        {"name":"Internal","type":"rowNumber","state":"ready","attributeHierarchy":{}},
        {"name":"Net","modifiedTime":"2020-01-01T00:00:00","state":"ready","errorMessage":"",
         "refreshedTime":"2020-01-01T00:00:00","structureModifiedTime":"2020-01-01T00:00:00",
         "alternateOf":{"baseColumn":{"table":"Order.Line","column":"Amount"},"summarization":"sum"}},
        {"name":"K","alternateOf":{"baseTable":"Order.Line"}}],
        "partitions":[{"name":"P","source":{"query":"select 1","dataSource":"Example"}}]},
        {"name":"Order.Line","columns":[{"name":"Amount"}]}]}}"#;
    let tmdl = "table Sale\n\tcolumn Net\n\t\talternateOf\n\t\t\tbaseColumn: 'Order.Line'.Amount\n\t\t\tsummarization: sum\n\tcolumn K\n\t\talternateOf\n\t\t\tbaseTable: 'Order.Line'\n\tpartition P = query\n\t\tsource\n\t\t\tquery: select 1\n\t\t\tdataSource: Example\ntable 'Order.Line'\n\tcolumn Amount\n";
    let folder = load_tmdl([("model.tmdl", tmdl)]);
    assert!(!folder.has_errors(), "{:?}", folder.diagnostics);
    let model = load_bim(db).unwrap().model;
    assert_eq!(
        facts::extract(&model).unwrap(),
        facts::extract(&folder.model).unwrap()
    );
    assert_eq!(
        model.preview.unwrap().fields,
        folder.model.preview.unwrap().fields
    );
    assert!(load_bim(&db.replace("modifiedTime", "unknownTime")).is_err());
}

#[test]
fn unsupported_or_broken_declarations_are_not_dropped() {
    for bad in [
        BIM.replace("\"functions\":", "\"otherFunctions\":"),
        BIM.replace("\"fromColumn\":\"key\"", "\"fromColumn\":\"missing\""),
        BIM.replace(
            "\"metadataPermission\":\"none\"",
            "\"metadataPermission\":\"other\"",
        ),
        BIM.replace("\"name\":\"net\"", "\"name\":\"unknown\""),
        BIM.replace("\"x * 2\"", "null"),
        BIM.replace("\"tables\":", "\"tables\":[],\"tables\":"),
        BIM.replace("\"type\":\"m\"", "\"type\":\"future\""),
    ] {
        assert!(load_bim(&bad).is_err());
    }
}

const METADATA: &str = r#"{
  "$id":"1","ExtractionDate":"2024-02-03T04:05:06Z","ExtractorProperties":{"StatisticsEnabled":true},
  "Tables":{"$id":"2","$values":[
    {"$id":"3","TableName":{"Name":"Sale"},"RowsCount":123,
     "Columns":{"$values":[{"$id":"4","ColumnName":"Key","ColumnCardinality":12,"TotalSize":40,"Encoding":"HASH"},
        {"ColumnName":"Internal","IsRowNumber":true,"ColumnCardinality":0}]},
     "Measures":[{"MeasureName":"Revenue","MeasureExpression":{"Expression":"1"}}]},
    {"TableName":"Key.Map","Columns":[{"$id":"5","ColumnName":"K"}]}
  ]},
  "Relationships":{"$values":[
    {"FromColumn":{"$ref":"4"},"ToColumn":{"$ref":"5"},"MissingKeys":0},
    {"Name":"Other"}
  ]}
}"#;

#[test]
fn vpax_dates_facts_without_filling_in_absent_defaults() {
    let model = vpax::load(Some(BIM), Some(METADATA)).unwrap().model;
    assert_eq!(
        facts::extract(&model).unwrap(),
        facts::extract(&load_bim(BIM).unwrap().model).unwrap()
    );
    let export = model.vpax.unwrap();
    let t = &export.tables["Sale"];
    assert_eq!(t.columns.len(), 1);
    let c = &t.columns["Key"];
    let r = &export.relationships[0];
    assert_eq!(t.rows.as_ref().unwrap().value, 123);
    assert_eq!(c.distinct.as_ref().unwrap().value, 12);
    assert_eq!(c.total_bytes.as_ref().unwrap().value, 40);
    assert_eq!(c.encoding.as_ref().unwrap().value, "HASH");
    assert_eq!(r.from.as_ref().unwrap().table, "Sale");
    assert_eq!(r.to.as_ref().unwrap().column, "K");
    assert_eq!(r.unmatched_keys.as_ref().unwrap().value, 0);
    for fact in [&t.rows, &c.distinct, &c.total_bytes, &r.unmatched_keys] {
        assert_eq!(
            fact.as_ref().unwrap().exported_at.as_deref(),
            Some("2024-02-03T04:05:06Z")
        );
    }
    assert_eq!(
        c.encoding.as_ref().unwrap().exported_at.as_deref(),
        Some("2024-02-03T04:05:06Z")
    );
    assert!(export.relationships[1].unmatched_keys.is_none());
    assert!(export.tables["Key.Map"].rows.is_none());
    assert!(export.tables["Key.Map"].columns["K"].distinct.is_none());
    let partial = vpax::load(None, Some(METADATA)).unwrap().model;
    assert!(partial.partial_reason().is_some());
    assert_eq!(partial.tables[0].columns.len(), 1);
    assert_eq!(
        partial.tables[0].measures[0]
            .expression
            .as_ref()
            .unwrap()
            .text(),
        "1"
    );
    assert!(vpax::load(Some("bad"), Some(METADATA)).is_err());
}

#[test]
fn legacy_export_does_not_expose_internal_columns_or_claim_zero_missing_keys() {
    let bim = include_str!("../../../fixtures/vpax/Model.bim");
    let stats = include_str!("../../../fixtures/vpax/DaxModel.json");
    for definition in [Some(bim), None] {
        let model = vpax::load(definition, Some(stats)).unwrap().model;
        let currency = model.tables.iter().find(|t| t.name == "Currency").unwrap();
        assert_eq!(currency.columns.len(), 1);
        assert_eq!(currency.columns[0].name, "CurrencyKey");
        let export = model.vpax.unwrap();
        assert_eq!(export.tables["Currency"].columns.len(), 1);
        assert!(export.statistics_enabled.is_none());
        assert!(export.relationships[0].unmatched_keys.is_none());
    }
}

#[test]
fn explicit_zero_needs_evidence_that_the_relationship_was_scanned() {
    let count = |metadata: &str| {
        let export = vpax::load(None, Some(metadata))
            .unwrap()
            .model
            .vpax
            .unwrap();
        export.relationships[0]
            .unmatched_keys
            .as_ref()
            .map(|f| f.value)
    };
    let legacy = METADATA.replace(r#","ExtractorProperties":{"StatisticsEnabled":true}"#, "");
    assert_eq!(count(&legacy), None);
    assert_eq!(
        count(&legacy.replace("\"MissingKeys\":0", "\"MissingKeys\":5")),
        Some(5)
    );
    assert_eq!(
        count(&METADATA.replace("\"StatisticsEnabled\":true", "\"StatisticsEnabled\":false")),
        None
    );
    for (flag, mode) in [
        ("HasDirectQueryPartitions", "DirectQueryMode"),
        ("HasDirectLakePartitions", "DirectLakeMode"),
    ] {
        let skipped = METADATA.replace("\"RowsCount\"", &format!("\"{flag}\":true,\"RowsCount\""));
        assert_eq!(count(&skipped), None);
        let scanned = skipped.replace(
            "\"StatisticsEnabled\"",
            &format!("\"{mode}\":1,\"StatisticsEnabled\""),
        );
        assert_eq!(count(&scanned), Some(0));
    }
}
