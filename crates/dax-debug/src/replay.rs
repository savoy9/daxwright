use super::*;
use context::Frame;
use dax_contract::{ResultSet, Value};
use std::collections::BTreeMap;

const DIAGNOSTICS: [&str; 5] = ["value", "reached", "root", "sentinel", "rebuilt"];

pub(super) struct Plan<'a> {
    pub dax: String,
    pub node: &'a ProbeNode,
    pub analysis: &'a Analysis,
    labels: Vec<String>,
}

fn measure(defs: &mut String, table: &str, name: &str, value: &str) -> String {
    let reference = format!("[{name}]");
    defs.push_str(&format!(
        "\nMEASURE {}{reference} =\n{value}\n",
        dax_core::quote_table_name(table)
    ));
    reference
}

impl Analysis {
    pub(super) fn plan(&self, path: &[NodeId]) -> Result<Plan<'_>> {
        let at = self
            .nodes
            .iter()
            .position(|n| n.path == path)
            .ok_or_else(|| {
                error(
                    "probe-node",
                    "Unknown or stale node path. List nodes for this source and projection.",
                )
            })?;
        let node = &self.nodes[at];
        if let Some(d) = &node.refusal {
            return Err(Box::new(d.clone()));
        }
        let mut defs = String::new();
        let mut value = node.expression.clone();
        let mut reached = "1".to_string();
        let mut rebuilt: Option<String> = None;
        let mut home = None;
        for (i, frame) in self.frames[at].iter().enumerate().rev() {
            match frame {
                Frame::Measure {
                    table,
                    body,
                    occurrence,
                    ..
                } => {
                    value = measure(
                        &mut defs,
                        table,
                        &format!("{}child{i}", self.prefix),
                        &value,
                    );
                    reached = measure(
                        &mut defs,
                        table,
                        &format!("{}ran{i}", self.prefix),
                        &reached,
                    );
                    // Freeze the child before putting it back, so a surrounding
                    // CALCULATE cannot apply the same filters to the probe twice.
                    let mut original = body.to_string();
                    if let Some(reference) = rebuilt.take() {
                        original.replace_range(occurrence.clone(), &reference);
                    } else {
                        let replacement = format!("{}captured", self.prefix);
                        original.replace_range(occurrence.clone(), &replacement);
                        original = format!("VAR {replacement} = {value}\nRETURN\n{original}");
                    }
                    rebuilt = Some(measure(
                        &mut defs,
                        table,
                        &format!("{}rebuild{i}", self.prefix),
                        &original,
                    ));
                    home = Some(table);
                }
                Frame::Surround(before, after) => {
                    value = format!("{before}{value}{after}");
                    reached = format!("{before}{reached}{after}");
                }
            }
        }
        let table = home.ok_or_else(|| error("probe-path", "Missing root measure."))?;
        let root = measure(
            &mut defs,
            table,
            &format!("{}check", self.prefix),
            &self.nodes[0].expression,
        );
        let sentinel = measure(&mut defs, table, &format!("{}constant", self.prefix), "7");
        let mut labels = vec![];
        let mut additions = String::new();
        let mut append = |suffix: &str, expr: &str| {
            let alias = format!("{}{suffix}", self.prefix);
            labels.push(format!("[{alias}]"));
            let expr = if self.visual.list {
                expr.to_owned()
            } else {
                format!("IGNORE({expr})")
            };
            additions.push_str(&format!(", \"{alias}\", {expr}"));
        };
        for (suffix, expr) in
            DIAGNOSTICS
                .into_iter()
                .zip([value, reached, root, sentinel, rebuilt.unwrap()])
        {
            append(suffix, &expr)
        }
        if self.visual.padded {
            append("present", "1")
        }
        let mut dax = self.query.clone();
        dax.insert_str(self.visual.insert, &additions);
        if self.define == 0 {
            defs.insert_str(0, "DEFINE")
        }
        dax.insert_str(self.define, &defs);
        Ok(Plan {
            dax,
            node,
            analysis: self,
            labels,
        })
    }
}

fn index(set: &ResultSet, name: &str) -> Result<usize> {
    let mut matches = set
        .columns
        .iter()
        .enumerate()
        .filter(|(_, c)| c.name == name);
    let found = matches
        .next()
        .ok_or_else(|| error("probe-column", "A required output column is missing."))?
        .0;
    if matches.next().is_some() {
        return Err(error("probe-column", "Ambiguous output column."));
    }
    Ok(found)
}

fn row_key(
    set: &ResultSet,
    row: &[Value],
    labels: &[String],
    matrix: bool,
) -> Result<BTreeMap<String, Value>> {
    let mut key = BTreeMap::new();
    let mut subtotal = false;
    for (i, label) in labels.iter().enumerate() {
        let value = &row[index(set, label)?];
        if matrix && i % 2 == 1 {
            let Value::Boolean(flag) = value else {
                return Err(error("probe-matrix", "Missing Boolean subtotal flag."));
            };
            if (subtotal && !flag) || (*flag && row[index(set, &labels[i - 1])?] != Value::Blank) {
                return Err(error(
                    "probe-matrix",
                    "Non-prefix subtotal or populated subtotal key.",
                ));
            }
            subtotal = *flag;
        }
        key.insert(label.clone(), value.clone());
    }
    Ok(key)
}

fn well_formed(sets: &[ResultSet]) -> bool {
    sets.iter().all(|s| {
        s.rows.iter().all(|r| r.len() == s.columns.len())
            && s.columns
                .iter()
                .map(|c| &c.name)
                .collect::<HashSet<_>>()
                .len()
                == s.columns.len()
    })
}

impl Plan<'_> {
    pub fn locate(&self, sets: &[ResultSet], cell: &Cell) -> Result<usize> {
        let v = &self.analysis.visual;
        if sets.len() != v.count || !well_formed(sets) {
            return Err(error(
                "probe-results",
                "Incomplete or ambiguous baseline schema.",
            ));
        }
        let set = &sets[v.result];
        index(set, &cell.column)?;
        if cell.row.len() != v.keys.len() + v.secondary.len()
            || !v
                .keys
                .iter()
                .chain(&v.secondary)
                .all(|k| cell.row.contains_key(k))
        {
            return Err(error(
                "probe-key",
                "Supply every typed grouping key and subtotal flag, without extra columns.",
            ));
        }
        let mut mapping = vec![];
        let matrix = !v.secondary.is_empty();
        if matrix {
            for row in &sets[0].rows {
                let keys = row_key(&sets[0], row, &v.secondary, true)?;
                if mapping.contains(&keys) {
                    return Err(error(
                        "probe-matrix",
                        "Duplicate secondary keys in the ordered axis.",
                    ));
                }
                mapping.push(keys);
            }
        }
        let mut found = None;
        for (i, row) in set.rows.iter().enumerate() {
            let mut key = row_key(set, row, &v.keys, matrix)?;
            if matrix {
                let bad = || error("probe-matrix", "Missing or invalid zero-based ColumnIndex.");
                let Value::Integer(n) = row[index(set, "[ColumnIndex]")?] else {
                    return Err(bad());
                };
                let extra = mapping
                    .get(usize::try_from(n).map_err(|_| bad())?)
                    .ok_or_else(bad)?;
                key.extend(extra.clone());
            }
            if key == cell.row && found.replace(i).is_some() {
                return Err(error(
                    "probe-ambiguous",
                    "More than one baseline row matches the cell.",
                ));
            }
        }
        found.ok_or_else(|| {
            error(
                "probe-missing",
                "The requested cell is not in the baseline result.",
            )
        })
    }
    pub fn compare(
        &self,
        base: &[ResultSet],
        actual: &[ResultSet],
        cell: &Cell,
        row: usize,
    ) -> Result<Value> {
        let v = &self.analysis.visual;
        let changed = || {
            error(
                "probe-changed",
                "Adding the probe changed an original result, column, row order or value.",
            )
        };
        if base.len() != actual.len() || !well_formed(actual) {
            return Err(changed());
        }
        let set = &actual[v.result];
        let extras = self
            .labels
            .iter()
            .map(|s| index(set, s))
            .collect::<Result<Vec<_>>>()?;
        for (i, (a, b)) in base.iter().zip(actual).enumerate() {
            if i != v.result {
                if a != b {
                    return Err(changed());
                }
                continue;
            }
            let kept: Vec<_> = (0..b.columns.len())
                .filter(|n| !extras.contains(n))
                .collect();
            if !a.columns.iter().eq(kept.iter().map(|&j| &b.columns[j]))
                || a.rows.len() != b.rows.len()
                || a.rows
                    .iter()
                    .zip(&b.rows)
                    .any(|(x, y)| !x.iter().eq(kept.iter().map(|&j| &y[j])))
            {
                return Err(changed());
            }
        }
        let values = &set.rows[row];
        if v.padded && values[extras[5]] != Value::Integer(1) {
            return Err(error(
                "probe-padded",
                "Power BI filled this gap; there is no evaluated core cell.",
            ));
        }
        if values[extras[3]] != Value::Integer(7) {
            return Err(error(
                "probe-sentinel",
                "The constant measure changed in this context.",
            ));
        }
        if values[extras[2]] != values[index(set, &cell.column)?] {
            return Err(error(
                "probe-root",
                "The copied root differs from the original measure.",
            ));
        }
        if values[extras[1]] == Value::Blank {
            return Err(error("probe-unreached", "The selected branch did not run."));
        }
        if values[extras[1]] != Value::Integer(1) {
            return Err(error(
                "probe-context",
                "Cannot establish branch reachability.",
            ));
        }
        if values[extras[4]] != values[extras[2]] {
            return Err(error(
                "probe-recombination",
                "Putting the child back did not reconstruct the original measure.",
            ));
        }
        Ok(values[extras[0]].clone())
    }
}
