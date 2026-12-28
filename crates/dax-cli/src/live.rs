//! Both front ends decode their inputs before crossing this boundary. In
//! particular, MCP strings can never select CLI flags, paths or stdin.
use crate::load;
use dax_contract::{Budget, Cell, CommandResult, NodeId};
use dax_live::{Dax, Execution};
use std::path::Path;

#[derive(Default)]
pub struct Limits {
    pub queries: Option<u32>,
    pub rows: Option<u32>,
    pub timeout: Option<u32>,
    pub row_limit: Option<u32>,
}

impl Limits {
    fn apply(self, defaults: Budget) -> Result<dax_debug::Limits, String> {
        let mut limits = dax_debug::Limits::from(Budget {
            queries: self.queries.unwrap_or(defaults.queries),
            rows: self.rows.unwrap_or(defaults.rows),
            time_ms: self.timeout.unwrap_or(defaults.time_ms),
        });
        if let Some(n) = self.row_limit {
            if !(1..=1000).contains(&n) {
                return Err("Expected row limit from 1 to 1000.".into());
            }
            limits.row_limit = n;
        }
        Ok(limits)
    }
}

pub struct Pair<'a> {
    pub left: &'a str,
    pub right: Option<&'a str>,
    pub columns: Vec<&'a str>,
    pub filters: Vec<&'a str>,
    pub query: Option<&'a str>,
}

impl<'a> Pair<'a> {
    fn request(
        self,
        edits: Option<&'a dax_model::Load>,
        tolerance: Option<f64>,
    ) -> Result<dax_test::Request<'a>, String> {
        let candidate = match (self.right, edits) {
            (Some(text), None) => dax_test::Candidate::Expression(text),
            (None, Some(folder)) => dax_test::Candidate::Edits(folder),
            _ => return Err("Supply either right or edits, not both.".into()),
        };
        Ok(dax_test::Request {
            left: self.left,
            candidate,
            columns: self.columns,
            filters: self.filters,
            query: self.query,
            tolerance: tolerance.unwrap_or(dax_test::DEFAULT_TOLERANCE),
        })
    }
}

pub enum Operation<'a> {
    Run(Dax<'a>),
    Test {
        suite: &'a str,
        selected: &'a [String],
    },
    Equiv {
        pair: Pair<'a>,
        tolerance: Option<f64>,
    },
    Diverge {
        pair: Pair<'a>,
        cell: Option<Cell>,
    },
    Probe {
        query: &'a str,
        cell: Cell,
        path: Option<Vec<NodeId>>,
    },
    Explain {
        query: &'a str,
        cell: Cell,
        path: Option<Vec<NodeId>>,
    },
    WhyBlank {
        query: &'a str,
        cell: Cell,
    },
}

impl Operation<'_> {
    pub fn execute(
        self,
        target: Execution<'_>,
        folder: Option<&Path>,
        limits: Limits,
    ) -> Result<CommandResult, String> {
        let limits = limits.apply(match self {
            Self::Run(_) => dax_live::DEFAULT_BUDGET,
            Self::Equiv { .. } | Self::Test { .. } => dax_test::DEFAULT_BUDGET,
            Self::Probe { .. } => dax_debug::DEFAULT_BUDGET,
            _ => dax_debug::EXPLAIN_BUDGET,
        })?;
        if let Self::Probe {
            path: Some(path), ..
        }
        | Self::Explain {
            path: Some(path), ..
        } = &self
            && path.is_empty()
        {
            return Err("Expected a nonempty node path.".into());
        }
        let edits = folder.map(load).transpose()?;
        let edits = edits.as_ref();
        Ok(match self {
            Self::Run(input) => dax_live::run(target, input, edits, limits.budget),
            Self::Test { suite, selected } => {
                dax_test::suite::Suite::run_existing(suite, selected, target, edits, limits.budget)?
            }
            Self::Equiv { pair, tolerance } => {
                dax_test::equiv(target, &pair.request(edits, tolerance)?, limits.budget)
            }
            Self::Diverge { pair, cell } => {
                dax_debug::diverge(target, &pair.request(edits, None)?, cell.as_ref(), limits)
            }
            Self::Probe { query, cell, path } => {
                dax_debug::probe(target, query, &cell, path.as_deref(), edits, limits)
            }
            Self::Explain { query, cell, path } => {
                dax_debug::explain(target, query, &cell, path.as_deref(), edits, limits)
            }
            Self::WhyBlank { query, cell } => {
                dax_debug::why_blank(target, query, &cell, edits, limits)
            }
        })
    }
}
