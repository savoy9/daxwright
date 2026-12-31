use super::{Body, ReferenceIndex, object};
use crate::{SourceKind, bind::bind_with_outputs};
use dax_contract::impact::{HeaderChange, QueryOutput};
use std::collections::BTreeMap;

/// One entry per EVALUATE, or no entries if even the statement count is unknown.
pub struct QueryShape(pub(crate) Vec<Option<Vec<String>>>);

impl ReferenceIndex<'_> {
    pub fn add_query_with_outputs(&mut self, path: &str, text: &str) -> QueryShape {
        let mut sets = Vec::new();
        let bindings =
            bind_with_outputs(self.model, text, SourceKind::Query, None, Some(&mut sets));
        let body = Body {
            owner: object("query", None, path),
            property: "query",
            expression: None,
        };
        let start = self.gaps.len();
        self.bind(body, text, &bindings);
        if self.gaps.len() != start {
            sets.fill(None);
        }
        QueryShape(sets)
    }
}

fn headers(shape: Option<&QueryShape>, i: usize) -> Option<&[String]> {
    match shape {
        Some(QueryShape(sets)) if sets.is_empty() => None,
        Some(QueryShape(sets)) if i < sets.len() => sets[i].as_deref(),
        _ => Some(&[]),
    }
}

// Count exact labels, including duplicates. A reorder alone loses no name.
fn difference(left: &[String], right: &[String]) -> Vec<String> {
    let mut counts = BTreeMap::new();
    for name in right {
        *counts.entry(name).or_insert(0) += 1;
    }
    let mut missing = Vec::new();
    for name in left {
        if let Some(count) = counts.get_mut(name)
            && *count > 0
        {
            *count -= 1;
        } else {
            missing.push(name.clone());
        }
    }
    missing
}

pub fn compare_outputs(
    path: &str,
    before: Option<&QueryShape>,
    current: Option<&QueryShape>,
) -> Vec<QueryOutput> {
    let count = before
        .into_iter()
        .chain(current)
        .map(|s| s.0.len().max(1))
        .max()
        .unwrap_or(0);
    let mut changes = Vec::new();
    for result_set in 0..count {
        let change = match (headers(before, result_set), headers(current, result_set)) {
            (Some(old), Some(new)) => {
                let removed = difference(old, new);
                let added = difference(new, old);
                if removed.is_empty() && added.is_empty() {
                    continue;
                }
                HeaderChange::Changed { removed, added }
            }
            (old, new) => HeaderChange::Unknown {
                before: old.map(<[_]>::to_vec),
                current: new.map(<[_]>::to_vec),
            },
        };
        changes.push(QueryOutput {
            path: path.into(),
            result_set,
            change,
        });
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use dax_model::Model;

    #[test]
    fn unnamed_projections_keep_qualified_aliases() {
        let model = Model::default();
        let mut index = ReferenceIndex::new(&model);
        let shape = index
            .add_query_with_outputs("page.dax", r#"EVALUATE SELECTCOLUMNS(ROW("X[A]", 1), [A])"#);
        assert_eq!(shape.0, [Some(vec!["X[A]".to_owned()])]);
    }

    #[test]
    fn bad_argument_count_cannot_establish_a_header() {
        let model = Model::default();
        let mut index = ReferenceIndex::new(&model);
        let shape = index.add_query_with_outputs("page.dax", r#"EVALUATE ROW("New")"#);
        assert_eq!(shape.0, [None]);
        assert_eq!(index.gaps.len(), 1);
    }
}
