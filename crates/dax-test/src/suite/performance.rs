use super::{Catalog, Dax, Expect, Location, Query, Spec, Suite, TestKind, TestVerdict};
use dax_contract::profile::Cache;
use dax_live::{Runner, Sessions};
use serde::{Deserialize, Deserializer};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Baseline {
    Deployed,
    Query(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Performance {
    pub cache: Cache,
    #[serde(default, deserialize_with = "present")]
    pub max_scans: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    pub max_callback_scans: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    pub no_slower_than: Option<Baseline>,
}

pub(super) fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

impl Performance {
    pub(super) fn validate(&self, spec: &Spec) -> Result<(), String> {
        if spec.kind != TestKind::DevModel {
            return Err("Performance needs a dev model or kept Import model, not a temporary or partial fixture.".into());
        }
        if matches!(spec.expect, Expect::Error(_)) {
            return Err("Performance needs a successful result, not an expected error.".into());
        }
        if self.max_scans.is_none()
            && self.max_callback_scans.is_none()
            && self.no_slower_than.is_none()
        {
            return Err("Expected maxScans, maxCallbackScans or noSlowerThan.".into());
        }
        if let Some(Baseline::Query(query)) = &self.no_slower_than
            && spec.blocked.is_none()
            && let Some(error) = spec
                .parameters
                .diagnostics(Dax::Query(query))
                .into_iter()
                .find(|d| d.code != "unused-parameter")
        {
            return Err(format!("Performance baseline: {}", error.message));
        }
        Ok(())
    }

    pub(super) fn cache_name(&self) -> &'static str {
        match self.cache {
            Cache::Cold => "cold",
            Cache::Warm => "warm",
        }
    }
}

#[derive(Debug)]
pub enum ProfileError {
    /// The driver confirmed that Create was denied and no trace exists.
    TraceDenied(String),
    Incomplete(String),
}

impl From<String> for ProfileError {
    fn from(reason: String) -> Self {
        Self::Incomplete(reason)
    }
}

impl ProfileError {
    pub fn reason(self) -> String {
        match self {
            Self::TraceDenied(reason) | Self::Incomplete(reason) => reason,
        }
    }
}

// daxwright-profile already depends on daxwright-test for equiv. The front end supplies
// the profiler, never a second connection, budget or copy of the model.
pub type Profiler = for<'a> fn(
    &mut Runner,
    &mut Sessions,
    Query<'a>,
    Option<Query<'a>>,
    &Performance,
) -> Result<(TestVerdict, String), ProfileError>;

#[derive(Clone, Copy)]
pub(super) struct Profiling {
    pub profiler: Profiler,
    pub clear_cache: bool,
}

impl Catalog {
    pub fn with_profiling(mut self, profiler: Profiler, clear_cache: bool) -> Self {
        self.profiling = Some(Profiling {
            profiler,
            clear_cache,
        });
        self
    }
}

impl Suite {
    pub fn check_target(&self, target: Option<Location>) -> Result<(), String> {
        if target == Some(Location::DuckDb)
            && let Some(case) = self.cases.iter().find(|c| c.performance.is_some())
        {
            return Err(format!(
                "{}: DuckDB tests answers, not performance. Use a live dev model or kept Import model.",
                case.id
            ));
        }
        Ok(())
    }
}

pub(super) fn tracing<'a>(
    cases: impl Iterator<Item = (&'a str, &'a Performance)>,
    profiling: Option<Profiling>,
    edited: bool,
) -> Result<bool, String> {
    let mut trace = false;
    for (id, performance) in cases {
        let Some(options) = profiling else {
            return Err(format!(
                "{id}: performance requires daxwright test with tracing."
            ));
        };
        if performance.cache == Cache::Cold && !options.clear_cache {
            return Err(format!(
                "{id}: cold performance requires CLI --clear-cache. This clears cached results for everyone using the model."
            ));
        }
        if matches!(performance.no_slower_than, Some(Baseline::Deployed)) && !edited {
            return Err(format!(
                "{id}: noSlowerThan deployed needs --edits or MCP edits: true. Otherwise supply a baseline query."
            ));
        }
        trace = true;
    }
    Ok(trace)
}
