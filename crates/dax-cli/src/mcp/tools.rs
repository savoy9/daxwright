use crate::live::{Limits, Operation, Pair};
use crate::{input_error, load, refused};
use dax_contract::{Cell, CommandResult, McpResult, NodeId, ObjectKind, profile::Cache};
use dax_live::{Cancellation, Dax, Target};
use dax_semantics::{Input, check, lookup_model};
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::num::{NonZeroU16, NonZeroU32};
use std::path::Path;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Check {
    expression: Option<String>,
    query: Option<String>,
}

impl Check {
    fn input(&self) -> Result<Input<'_>, String> {
        match (self.expression.as_deref(), self.query.as_deref()) {
            (None, None) => Ok(Input::Model),
            (Some(dax), None) => Ok(Input::Expression(dax)),
            (None, Some(dax)) => Ok(Input::Query(dax)),
            _ => Err("Supply either expression or query, not both.".into()),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Lookup {
    kind: Option<ObjectKind>,
    /// Exact home table, case insensitive.
    table: Option<String>,
    /// Case-insensitive substring of the object's name.
    name: Option<String>,
    /// Skip this many matches. Each page holds at most 100 definitions.
    #[serde(default)]
    offset: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
enum Model {
    Desktop {
        desktop: NonZeroU16,
    },
    Service {
        /// Full powerbi:// XMLA URL from workspace settings.
        workspace: String,
        /// Exact semantic model name.
        model: String,
    },
}

const TARGET: &str = "Supply target: {desktop: port} for an open local Desktop model on Windows, or {workspace: full powerbi:// XMLA URL from workspace settings, model: name} with az login. Ask the user for these details; discovery is not available.";
const FOLDER: &str =
    "Start daxwright mcp with the model's TMDL definition folder for offline tools or edits.";

impl Model {
    fn target(&self) -> Result<Target<'_>, String> {
        match self {
            Self::Desktop { desktop } => Ok(Target::Desktop(desktop.get())),
            Self::Service { workspace, model }
                if !workspace.trim().is_empty() && !model.trim().is_empty() =>
            {
                Ok(Target::Service { workspace, model })
            }
            _ => Err(TARGET.into()),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Profile {
    target: Model,
    /// Complete DAX query. For equiv use one [__equiv] placeholder and a value output.
    query: String,
    /// Candidate query. Repeat query with edits: true to time an undeployed change.
    compare: Option<String>,
    /// Remove one projected alias or [measure]. This may change which rows survive.
    without: Option<String>,
    /// Compare scalar expressions. Only this mode can recommend a rewrite.
    equiv: Option<ProfilePair>,
    /// Use startup folder edits in the candidate only, or throughout for single and without.
    #[serde(default)]
    edits: bool,
    /// Measured runs per version (default 5), after one discarded warm-up each.
    #[schemars(range(max = 100))]
    runs: Option<NonZeroU32>,
    /// Cold runs instead of warm-ups. Clears cached results before each run for EVERYONE using the model.
    #[serde(default)]
    clear_cache: bool,
    /// Include each run, its top scans and plan counts. Oversized replies fall back to compact.
    #[serde(default)]
    full: bool,
    /// Include full runs with xmSQL or DirectQuery text and top physical operators.
    /// May contain filter values and model names. Treat as business data; never log.
    #[serde(default)]
    details: bool,
    /// Includes warm-ups and equivalence checks (default 32).
    max_queries: Option<NonZeroU32>,
    /// Total across all queries (default 100000).
    max_rows: Option<NonZeroU32>,
    /// Default 45000. Leave time for trace cleanup before the client deadline.
    timeout_ms: Option<NonZeroU32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProfilePair {
    left: String,
    /// Omit with edits: true to compare a measure with its edited definition.
    right: Option<String>,
}

impl Profile {
    fn run(
        &self,
        folder: Option<&Path>,
        cancellation: Cancellation,
    ) -> Result<CommandResult, String> {
        use dax_profile::{Comparison, DEFAULT_BUDGET, Request};
        let target = self.target.target()?;
        let comparison = match (&self.compare, &self.without, &self.equiv) {
            (None, None, None) => Comparison::Single,
            (Some(other), None, None) => Comparison::Query(other),
            (None, Some(alias), None) => Comparison::Without(alias),
            (None, None, Some(pair)) => {
                if pair.right.is_some() == self.edits {
                    return Err("Supply either equiv.right or edits: true.".into());
                }
                Comparison::Equiv {
                    left: &pair.left,
                    right: pair.right.as_deref(),
                }
            }
            _ => return Err("Choose at most one of compare, without and equiv.".into()),
        };
        let edits = if self.edits {
            match load(folder.ok_or(FOLDER)?) {
                Ok(model) => Some(model),
                Err(reason) => return Ok(refused(reason)),
            }
        } else {
            None
        };
        let request = Request {
            query: &self.query,
            edits: edits.as_ref(),
            comparison,
            runs: self.runs.map_or(5, NonZeroU32::get),
            details: self.details,
            cache: if self.clear_cache {
                Cache::Cold
            } else {
                Cache::Warm
            },
        };
        let budget = dax_contract::Budget {
            queries: self
                .max_queries
                .map_or(DEFAULT_BUDGET.queries, NonZeroU32::get),
            rows: self.max_rows.map_or(DEFAULT_BUDGET.rows, NonZeroU32::get),
            time_ms: self.timeout_ms.map_or(45_000, NonZeroU32::get),
        };
        Ok(dax_profile::profile_cancellable(
            target,
            request,
            budget,
            cancellation,
        ))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Live {
    target: Model,
    /// Repeat with true for exact replay DAX, all comparison rows and usage. Oversized replies fall back to compact with truncated: true.
    #[serde(default)]
    full: bool,
    /// Preview measure edits from the server's startup folder, without deploying.
    #[serde(default)]
    edits: bool,
    /// Exact role names, one per entry.
    #[serde(default)]
    roles: Vec<String>,
    /// Effective user UPN. Desktop also requires a role.
    as_user: Option<String>,
    /// Total across result sets and replays.
    max_rows: Option<NonZeroU32>,
    timeout_ms: Option<NonZeroU32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Call<T, U = Empty> {
    #[serde(flatten)]
    live: Live,
    #[serde(flatten)]
    input: T,
    #[serde(flatten)]
    extra: U,
}

#[derive(Deserialize, JsonSchema)]
struct Empty {}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Comparison {
    /// Scalar DAX or a deployed measure reference.
    left: String,
    /// Alternative scalar. Omit only with edits: true.
    right: Option<String>,
    /// Up to four qualified grouping columns.
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    filters: Vec<String>,
    /// Optional query template with one [__equiv] placeholder and a [value] output.
    query: Option<String>,
    max_queries: Option<NonZeroU32>,
}

impl Comparison {
    fn pair(&self) -> Pair<'_> {
        Pair {
            left: &self.left,
            right: self.right.as_deref(),
            columns: self.columns.iter().map(String::as_str).collect(),
            filters: self.filters.iter().map(String::as_str).collect(),
            query: self.query.as_deref(),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
struct Equiv {
    /// Absolute tolerance for doubles only.
    tolerance: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Diverge {
    cell: Option<Cell>,
    #[schemars(range(max = 1000))]
    row_limit: Option<NonZeroU32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Visual {
    /// Whole original visual query, including every EVALUATE and ORDER BY.
    query: String,
    cell: Cell,
    max_queries: Option<NonZeroU32>,
    /// Rows to show per row probe, not the total row budget.
    #[schemars(range(max = 1000))]
    row_limit: Option<NonZeroU32>,
}

#[derive(Deserialize, JsonSchema)]
struct Probe {
    node: Selection,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Selection {
    List(List),
    Path(Vec<NodeId>),
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum List {
    List,
}

#[derive(Deserialize, JsonSchema)]
struct Explain {
    /// Optional path from engine.nodes to restrict the explanation to one subtree.
    node: Option<Vec<NodeId>>,
}

pub(super) fn list() -> Value {
    let output = schema_for!(CommandResult);
    let live_output = schema_for!(McpResult);
    let tool = |name: &str, description: &str, input: schemars::Schema, live: bool| {
        let output = if live { &live_output } else { &output };
        json!({"name":name,"description":description,"inputSchema":input,"outputSchema":output,
               "annotations":{"readOnlyHint":name != "profile","openWorldHint":live}})
    };
    json!({"tools":[
        tool("check","Check the startup TMDL model offline before running DAX. Supply either expression or query, or neither for the whole model.",schema_for!(Check),false),
        tool("lookup","Find tables, columns and measure definitions offline in the startup folder before check. If truncated, advance offset by the number returned.",schema_for!(Lookup),false),
        tool("run","Run one scalar expression or DAX query on target. Inspect typed rows and exact labels before choosing a debugger cell. Check truncated even on ok.",schema_for!(Call<Check>),true),
        tool("equiv","Compare left with right or startup edits across filter contexts. Only ok means no difference found in those contexts. Follow a difference with diverge.",schema_for!(Call<Comparison,Equiv>),true),
        tool("probe","Use node: \"list\" to discover paths without executing DAX. Then pass one engine.nodes path with the same target, query, cell, identity and edits for a checked value.",schema_for!(Call<Visual,Probe>),true),
        tool("explain","Trace a whole visual cell after run, or pass a node path for one subtree. Inspect engine.nodes for checked steps and refusals; use probe for one step.",schema_for!(Call<Visual,Explain>),true),
        tool("diverge","After equiv finds a difference, repeat the pair to locate the first checked difference. Optionally select a cell. A finding gap is not a proven origin.",schema_for!(Call<Comparison,Diverge>),true),
        tool("why_blank","After run shows a typed blank, trace where it starts in the original query and cell. Inspect finding gaps; use explain for the full tree.",schema_for!(Call<Visual>),true),
        tool("profile","Time a query with an isolated engine trace. Optionally choose one of compare, without or equiv. Warm by default; clearCache affects everyone using the model. Requires trace permissions, no View As. Inspect engine.profile for medians, scans and savings; only hint recommends a rewrite.",schema_for!(Profile),true)
    ]})
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T, String> {
    // Serde's default errors can echo arbitrary input, including credentials.
    serde_json::from_value(args).map_err(|_| "Invalid arguments. See the tool's inputSchema; use positive budgets, typed cells and only the listed fields.".into())
}

pub(super) fn call(
    folder: Option<&Path>,
    cache: &dax_live::ServiceCache,
    params: Value,
    cancellation: Cancellation,
) -> Result<(CommandResult, bool), String> {
    let name = params["name"].as_str().ok_or("Expected tool name.")?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !args.is_object() {
        return Err("Expected an arguments object.".into());
    }
    let offline = || load(folder.ok_or(FOLDER)?);
    match name {
        "check" => {
            let args = parse::<Check>(args)?;
            let input = args.input()?;
            return Ok((
                offline()
                    .map(|model| check(&model, input))
                    .unwrap_or_else(refused),
                true,
            ));
        }
        "lookup" => {
            let args = parse::<Lookup>(args)?;
            return Ok((
                offline()
                    .map(|model| {
                        lookup_model(
                            &model,
                            args.kind,
                            args.table.as_deref(),
                            args.name.as_deref(),
                            args.offset,
                        )
                    })
                    .unwrap_or_else(refused),
                true,
            ));
        }
        "run" | "equiv" | "probe" | "explain" | "diverge" | "why_blank" | "profile" => {}
        _ => return Err("Unknown tool. See tools/list.".into()),
    }
    if serde_json::from_value::<Model>(args["target"].clone()).is_err() {
        return Err(TARGET.into());
    }
    if name == "profile" {
        let args = parse::<Profile>(args)?;
        return Ok((args.run(folder, cancellation)?, args.full || args.details));
    }
    let execute = |live: Live,
                   op: Operation<'_>,
                   queries: Option<NonZeroU32>,
                   row_limit: Option<NonZeroU32>| {
        let target = live.target.target()?;
        let edits = if live.edits {
            Some(folder.ok_or(FOLDER)?)
        } else {
            None
        };
        let limits = Limits {
            rows: live.max_rows.map(NonZeroU32::get),
            timeout: live.timeout_ms.map(NonZeroU32::get),
            queries: queries.map(NonZeroU32::get),
            row_limit: row_limit.map(NonZeroU32::get),
        };
        let target = target
            .view_as(live.roles, live.as_user)
            .reuse_service(cache)
            .cancellable(cancellation);
        Ok((
            op.execute(target, edits, limits)
                .unwrap_or_else(|reason| input_error(Some(name), reason)),
            live.full,
        ))
    };
    match name {
        "run" => {
            let Call { live, input, .. } = parse::<Call<Check>>(args)?;
            let dax = match input.input()? {
                Input::Expression(text) => Dax::Expression(text),
                Input::Query(text) => Dax::Query(text),
                Input::Model => return Err("Supply expression or query.".into()),
            };
            execute(live, Operation::Run(dax), None, None)
        }
        "equiv" => {
            let Call { live, input, extra } = parse::<Call<Comparison, Equiv>>(args)?;
            execute(
                live,
                Operation::Equiv {
                    pair: input.pair(),
                    tolerance: extra.tolerance,
                },
                input.max_queries,
                None,
            )
        }
        "diverge" => {
            let Call { live, input, extra } = parse::<Call<Comparison, Diverge>>(args)?;
            execute(
                live,
                Operation::Diverge {
                    pair: input.pair(),
                    cell: extra.cell,
                },
                input.max_queries,
                extra.row_limit,
            )
        }
        "probe" => {
            let Call { live, input, extra } = parse::<Call<Visual, Probe>>(args)?;
            let path = match extra.node {
                Selection::List(_) => None,
                Selection::Path(path) => Some(path),
            };
            execute(
                live,
                Operation::Probe {
                    query: &input.query,
                    cell: input.cell,
                    path,
                },
                input.max_queries,
                input.row_limit,
            )
        }
        "explain" => {
            let Call { live, input, extra } = parse::<Call<Visual, Explain>>(args)?;
            execute(
                live,
                Operation::Explain {
                    query: &input.query,
                    cell: input.cell,
                    path: extra.node,
                },
                input.max_queries,
                input.row_limit,
            )
        }
        "why_blank" => {
            let Call { live, input, .. } = parse::<Call<Visual>>(args)?;
            execute(
                live,
                Operation::WhyBlank {
                    query: &input.query,
                    cell: input.cell,
                },
                input.max_queries,
                input.row_limit,
            )
        }
        _ => unreachable!(),
    }
}
