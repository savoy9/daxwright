use super::fixtures::fixture_type;
use dax_contract::{Outcome, ScalarType, shape::*};
use dax_model::{Cardinality, ColumnRef, CrossFiltering, Model};
use std::collections::{BTreeMap, BTreeSet};

/// Scale whole rows (including nonempty small dimensions) without floating point rounding.
fn fraction(scale: &str) -> Result<impl Fn(u64) -> u64, String> {
    let (whole, decimal) = scale.split_once('.').unwrap_or((scale, ""));
    let invalid = "Expected --scale in (0, 1] with at most six decimal places.";
    if !matches!(whole, "0" | "1")
        || decimal.len() > 6
        || !decimal.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid.into());
    }
    let denominator = 10_u128.pow(decimal.len() as u32);
    let numerator = format!("{whole}{decimal}")
        .parse::<u128>()
        .map_err(|_| invalid)?;
    if numerator == 0 || numerator > denominator {
        return Err(invalid.into());
    }
    Ok(move |n| (u128::from(n) * numerator).div_ceil(denominator) as u64)
}

pub fn shape(model: &Model, scale: &str, seed: u32) -> Result<ShapeReport, String> {
    let scaled = fraction(scale)?;
    let export = model
        .vpax
        .as_ref()
        .filter(|e| e.has_definition)
        .ok_or("A VPAX with Model.bim is required for column types and relationships.")?;
    let mut tables = Vec::new();
    let mut ids = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut incomplete = false;
    let mut notes = vec![
        "Only data shape survives. Measures, expressions, source metadata and tables without columns are omitted. Review counts and topology before sharing.".into(),
        "Choose a unique fixture name. Distribution is synthetic: edit stream and hotEvery before comparing performance.".into(),
    ];
    for t in model.tables.iter().filter(|t| !t.columns.is_empty()) {
        let i = tables.len();
        if !names.insert(&t.name) {
            return Err("Duplicate VPAX table identity.".into());
        }
        let stats = export.tables.get(&t.name);
        let source_rows = stats.and_then(|s| s.rows.as_ref()).map(|f| f.value);
        let rows = source_rows.map(&scaled);
        if i >= 32 || t.columns.len() > 64 || rows.is_some_and(|n| n > 100_000_000) {
            return Err("Kept fixtures allow 32 tables, 64 columns per table and 100 million rows per table. Reduce --scale for oversized tables.".into());
        }
        if rows == Some(0) {
            return Err("A kept shape cannot import an empty data table.".into());
        }
        incomplete |= rows.is_none();
        let mut columns = Vec::new();
        for (j, c) in t.columns.iter().enumerate() {
            if ids.insert((&t.name, &c.name), (i, j)).is_some() {
                return Err("Duplicate VPAX column identity.".into());
            }
            let ty = c
                .data_type
                .and_then(fixture_type)
                .filter(|ty| *ty != ScalarType::Variant);
            let distinct = stats
                .and_then(|s| s.columns.get(&c.name))
                .and_then(|s| s.distinct.as_ref())
                .map(|f| f.value)
                .filter(|&n| source_rows.is_none_or(|r| n <= r && (n == 0) == (r == 0)))
                .map(|n| n.min(rows.unwrap_or(n)))
                .filter(|&n| ty != Some(ScalarType::Boolean) || n <= 2);
            incomplete |= ty.is_none() || distinct.is_none();
            columns.push(ShapeColumn {
                name: format!("Field{}", j + 1),
                ty,
                distinct,
                stream: (j + 1) as u32,
                hot_every: None,
            });
        }
        tables.push(ShapeTable {
            name: format!("Table{}", i + 1),
            rows,
            columns,
        });
    }
    if tables.is_empty() {
        return Err("No columns to generate.".into());
    }
    let endpoint = |c: &ColumnRef| {
        ids.get(&(&c.table, &c.column))
            .copied()
            .ok_or("Missing relationship endpoint in the definition.")
    };
    let mut relationships = Vec::new();
    let mut links = Vec::new();
    for r in &model.relationships {
        let (Some(from), Some(to)) = (&r.from, &r.to) else {
            return Err("Expected both relationship endpoints.".into());
        };
        let (i, j) = endpoint(from)?;
        let (k, l) = endpoint(to)?;
        if r.from_cardinality != Cardinality::Many
            || r.to_cardinality != Cardinality::One
            || r.date_only
            || r.cross_filtering == CrossFiltering::Automatic
        {
            return Err(
                "Expected many-to-one relationships with explicit filtering and full-value joins."
                    .into(),
            );
        }
        // Never assign an unrelated fact just because two exports reuse a name.
        let mut matches = export.relationships.iter().filter(|s| {
            (s.from == r.from && s.to == r.to)
                || (s.name.as_ref() == Some(&r.name)
                    && s.from.as_ref().is_none_or(|a| a == from)
                    && s.to.as_ref().is_none_or(|b| b == to))
        });
        let missing = matches
            .next()
            .and_then(|s| s.unmatched_keys.as_ref())
            .filter(|_| matches.next().is_none())
            .map(|f| f.value);
        let mut unmatched_keys = missing.map(&scaled);
        let parent_rows = export
            .tables
            .get(&to.table)
            .and_then(|t| t.rows.as_ref())
            .map(|f| f.value);
        if let (Some(rows), Some(count)) = (tables[k].rows, tables[k].columns[l].distinct)
            && rows != count
        {
            tables[k].columns[l].distinct = None;
            incomplete = true;
        }
        let col = &mut tables[i].columns[j];
        let source_count = export
            .tables
            .get(&from.table)
            .and_then(|t| t.columns.get(&from.column))
            .and_then(|c| c.distinct.as_ref())
            .map(|f| f.value);
        if let (
            Some(n),
            Some(original),
            Some(scaled_missing),
            Some(source_parent),
            Some(source_count),
        ) = (
            col.distinct,
            missing,
            unmatched_keys,
            parent_rows,
            source_count,
        ) {
            if original > source_count || source_count - original > source_parent {
                unmatched_keys = None;
            } else {
                col.distinct = Some(
                    n.min((source_count - original).min(scaled(source_parent)) + scaled_missing),
                );
            }
        }
        incomplete |= unmatched_keys.is_none();
        links.push(((i, j), (k, l), unmatched_keys));
        relationships.push(ShapeRelationship {
            from_table: tables[i].name.clone(),
            from_column: tables[i].columns[j].name.clone(),
            to_table: tables[k].name.clone(),
            to_column: tables[k].columns[l].name.clone(),
            active: r.is_active,
            both_directions: r.cross_filtering == CrossFiltering::BothDirections,
            unmatched_keys,
        });
    }
    check_ranges(&tables, &links)?;
    let outcome = if incomplete {
        Outcome::Degraded {
            reason: "Draft only. Supply missing or inconsistent rows, type, distinct and unmatchedKeys where null. hotEvery is optional.".into(),
            engine: None,
        }
    } else {
        Outcome::Ok { engine: None }
    };
    if scale != "1" {
        notes.push("Rows and unmatched key counts round up. Distinct counts are capped by rows and available keys; check small domains.".into());
    }
    Ok(ShapeReport {
        outcome,
        written: false,
        notes,
        recipe: ShapeRecipe {
            shape: 1,
            name: "synthetic".into(),
            seed,
            tables,
            relationships,
        },
    })
}

type Field = (usize, usize);

// Check the final counts, after all links sharing a column have capped its domain.
// As in the Import helper, each parent begins at one. A fully matched child
// fits anywhere inside it; a wholly unmatched child can start anywhere beyond it.
fn check_ranges(
    tables: &[ShapeTable],
    links: &[(Field, Field, Option<u64>)],
) -> Result<(), String> {
    let mut ranges = BTreeMap::new();
    for &(_, target, _) in links {
        ranges.insert(target, (0, 0));
    }
    for &((i, j), (k, l), missing) in links {
        let from = &tables[i].columns[j];
        let to = &tables[k].columns[l];
        if let (Some(a), Some(b)) = (from.ty, to.ty)
            && a != b
        {
            return Err("Relationship key types must match.".into());
        }
        let (Some(count), Some(parent), Some(missing)) = (from.distinct, tables[k].rows, missing)
        else {
            continue;
        };
        let conflict =
            "Conflicting key ranges. Choose another scale or simplify the relationships.";
        if missing > count || count - missing > parent {
            return Err(conflict.into());
        }
        let offset = parent - (count - missing);
        let (low, high) = ranges.entry((i, j)).or_insert((0, u64::MAX));
        if missing > 0 {
            *low = (*low).max(offset);
        }
        if missing < count {
            *high = (*high).min(offset);
        }
        if *low > *high || (from.ty == Some(ScalarType::Boolean) && *low + count > 2) {
            return Err(conflict.into());
        }
    }
    Ok(())
}

#[test]
fn generated_shared_ranges_must_have_a_common_offset() {
    let bim = r#"{"model":{"tables":[
                {"name":"Child","columns":[{"name":"K","dataType":"int64"}]},
                {"name":"Small","columns":[{"name":"K","dataType":"int64"}]},
                {"name":"Large","columns":[{"name":"K","dataType":"int64"}]}],
                "relationships":[
                {"name":"A","fromTable":"Child","fromColumn":"K","toTable":"Small","toColumn":"K"},
                {"name":"B","fromTable":"Child","fromColumn":"K","toTable":"Large","toColumn":"K"}]}}"#;
    let facts = r#"{"Tables":[
                {"TableName":"Child","RowsCount":100,"Columns":[{"ColumnName":"K","ColumnCardinality":5}]},
                {"TableName":"Small","RowsCount":10,"Columns":[{"ColumnName":"K","ColumnCardinality":10}]},
                {"TableName":"Large","RowsCount":20,"Columns":[{"ColumnName":"K","ColumnCardinality":20}]}],
                "Relationships":[{"Name":"A","MissingKeys":1},{"Name":"B","MissingKeys":1}]}"#;
    let mut model = dax_model::vpax::load(Some(bim), Some(facts)).unwrap().model;
    for _ in 0..2 {
        assert!(
            shape(&model, "1", 7)
                .unwrap_err()
                .contains("Conflicting key ranges")
        );
        model.relationships.reverse();
    }
    model.vpax.as_mut().unwrap().relationships[1]
        .unmatched_keys
        .as_mut()
        .unwrap()
        .value = 0;
    assert_eq!(shape(&model, "1", 7).unwrap().outcome.exit_code(), 0);
}
