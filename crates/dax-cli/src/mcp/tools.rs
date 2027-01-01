use super::files;
use crate::live::{Limits, Operation, Pair};
use crate::{input_error, load, refused};
use dax_contract::{Cell, CommandResult, NodeId, ObjectKind, profile::Cache};
use dax_live::{Cancellation, Dax, Execution, Parameters, Target};
use dax_semantics::{Input, lookup_model};
use dax_test::suite::{Catalog, Config, DuckDb, Fixtures, Location, Mode, Run};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::num::{NonZeroU16, NonZeroU32};
use std::path::Path;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Check {
    expression: Option<String>,
    query: Option<String>,
    #[serde(default)]
    #[schemars(with = "Object")]
    parameters: Parameters,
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

const LIVE_CHECK_FIELDS: [&str; 3] = ["target", "timeoutMs", "full"];
pub(super) const LIMITS: [(&str, u32); 3] = [
    ("maxRows", 100_000),
    ("maxQueries", 1024),
    ("timeoutMs", 300_000),
];

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CheckArgs {
    #[serde(flatten)]
    input: Check,
    #[serde(default)]
    lint: bool,
    #[serde(default)]
    strict: bool,
    #[schemars(with = "Option<Object>")]
    target: Option<Model>,
    timeout_ms: Option<NonZeroU32>,
    #[serde(default)]
    full: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Lookup {
    kind: Option<ObjectKind>,
    table: Option<String>,
    /// Substring or DAX reference
    name: Option<String>,
    #[serde(default)]
    offset: usize,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Model {
    Desktop {
        desktop: NonZeroU16,
    },
    Service {
        workspace: String,
        model: String,
    },
    Rayfin {
        rayfin: String,
    },
    #[serde(skip)]
    Fabric {
        workspace: String,
        model: String,
        item_id: String,
    },
}

// Describe nested objects by example in discovery. Serde still checks their full types.
type Object = std::collections::BTreeMap<String, Value>;

const TARGET: &str = "Supply target: {desktop: port} for an open local Desktop model on Windows, {workspace: full powerbi:// XMLA URL from workspace settings, model: name} or {rayfin: connector name} with az login. Ask the user for these details; discovery is not available.";
const FOLDER: &str =
    "Start daxwright mcp with a TMDL folder, .bim or .vpax for offline tools. Edits require TMDL.";
const PAIR: &str = r#"Supply left and right, or left:"[Measure]" with edits:true and no right."#;
const CELL: &str = r#"{resultSet:0,row:{"T[K]":{kind:"integer",value:"1"}},column:"[M]"}"#;

impl Model {
    fn resolve(
        self,
        root: Option<&Path>,
        cache: &dax_live::ServiceCache,
        timeout: &mut Option<NonZeroU32>,
        default_ms: u32,
        cancel: &Cancellation,
    ) -> Result<Self, String> {
        let Self::Rayfin { rayfin } = self else {
            return Ok(self);
        };
        let (workspace, model, item_id) =
            super::rayfin::resolve(root, &rayfin, cache, timeout, default_ms, cancel)?;
        Ok(Self::Fabric {
            workspace,
            model,
            item_id,
        })
    }

    fn target(&self) -> Result<Target<'_>, String> {
        match self {
            Self::Desktop { desktop } => Ok(Target::Desktop(desktop.get())),
            Self::Fabric {
                workspace,
                model,
                item_id,
            } => Ok(Target::Fabric {
                workspace,
                model,
                item_id,
            }),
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
    #[schemars(with = "Object")]
    target: Model,
    query: String,
    #[serde(default)]
    #[schemars(with = "Object")]
    parameters: Parameters,
    /// Repeat query with edits:true to time edits
    compare: Option<String>,
    /// Omit one alias or [measure]
    without: Option<String>,
    #[serde(default)]
    rank: bool,
    /// {left,right} in EVALUATE ROW("v",[__equiv]); omit right for edits
    #[schemars(with = "Option<Object>")]
    equiv: Option<ProfilePair>,
    #[serde(default)]
    edits: bool,
    #[schemars(range(max = 100))]
    runs: Option<NonZeroU32>,
    /// Clears cache for EVERYONE before each run
    #[serde(default)]
    clear_cache: bool,
    #[serde(default)]
    full: bool,
    /// Sensitive storage queries; never log
    #[serde(default)]
    details: bool,
    max_queries: Option<NonZeroU32>,
    max_rows: Option<NonZeroU32>,
    timeout_ms: Option<NonZeroU32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProfilePair {
    left: String,
    /// Omit only with edits:true for a deployed [measure]
    right: Option<String>,
}

impl Profile {
    fn run(
        mut self,
        folder: Option<&Path>,
        root: Option<&Path>,
        cache: &dax_live::ServiceCache,
        cancellation: Cancellation,
    ) -> Result<CommandResult, String> {
        use dax_profile::{Comparison, DEFAULT_BUDGET, Request};
        if self.runs.is_some_and(|n| n.get() > 100) {
            return Err("Supply runs: an integer from 1 to 100 per version.".into());
        }
        let comparison = match (self.rank, &self.compare, &self.without, &self.equiv) {
            (true, None, None, None) => Comparison::Rank,
            (false, None, None, None) => Comparison::Single,
            (false, Some(other), None, None) => Comparison::Query(other),
            (false, None, Some(alias), None) => Comparison::Without(alias),
            (false, None, None, Some(pair)) => {
                if pair.right.is_some() == self.edits {
                    return Err("Use equiv.left and equiv.right, or equiv.left:\"[Measure]\" with edits:true and no equiv.right.".into());
                }
                Comparison::Equiv {
                    left: &pair.left,
                    right: pair.right.as_deref(),
                }
            }
            _ => return Err("Choose at most one of rank, compare, without and equiv.".into()),
        };
        let edits = if self.edits {
            match crate::execution_model(folder.ok_or(FOLDER)?) {
                Ok(model) => Some(model),
                Err(reason) => return Ok(refused(reason)),
            }
        } else {
            None
        };
        let request = Request {
            query: &self.query,
            parameters: &self.parameters,
            edits: edits.as_ref(),
            comparison,
            runs: self.runs.map_or(comparison.default_runs(), NonZeroU32::get),
            details: self.details,
            cache: if self.clear_cache {
                Cache::Cold
            } else {
                Cache::Warm
            },
        };
        const PROFILE_MS: u32 = 45_000;
        let model =
            self.target
                .resolve(root, cache, &mut self.timeout_ms, PROFILE_MS, &cancellation)?;
        let budget = dax_contract::Budget {
            queries: self
                .max_queries
                .map_or(DEFAULT_BUDGET.queries, NonZeroU32::get),
            rows: self.max_rows.map_or(DEFAULT_BUDGET.rows, NonZeroU32::get),
            time_ms: self.timeout_ms.map_or(PROFILE_MS, NonZeroU32::get),
        };
        Ok(dax_profile::profile_with_cache(
            model.target()?,
            request,
            budget,
            cancellation,
            Some(cache),
        ))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Live {
    #[schemars(with = "Object")]
    target: Model,
    #[serde(default)]
    full: bool,
    #[serde(default)]
    edits: bool,
    #[serde(default)]
    roles: Vec<String>,
    as_user: Option<String>,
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
struct Test {
    suite: JsonInput,
    #[serde(default)]
    select: Vec<String>,
    max_queries: Option<NonZeroU32>,
}

impl Test {
    fn read(
        &self,
        root: Option<&Path>,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<(String, Option<std::path::PathBuf>), String> {
        let JsonInput::File(name) = &self.suite else {
            return Ok((self.suite.read(root, check)?, None));
        };
        check()?;
        if !name.ends_with(".json") {
            return Err("Expected a .json suite.".into());
        }
        let path = files::resolve(root.ok_or(files::ROOT)?, name)?;
        Ok((files::read(&path, check)?, Some(path)))
    }

    fn catalog(
        &self,
        (text, suite): (String, Option<std::path::PathBuf>),
        root: Option<&Path>,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<Catalog, String> {
        let mut remaining = super::MAX_COLLECTED;
        Catalog::inline(&text)?
            .select_existing(&self.select)?
            .resolve_files(|name| {
                check()?;
                let path = files::resolve_from(root.ok_or(files::ROOT)?, suite.as_deref(), name)?;
                crate::require_query_path(&path)?;
                let text = files::read_limited(&path, &check, remaining)?;
                remaining -= text.len();
                Ok(text)
            })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum JsonInput {
    File(String),
    Inline(Object),
}

impl JsonInput {
    fn read(
        &self,
        folder: Option<&Path>,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<String, String> {
        check()?;
        let name = match self {
            Self::Inline(data) => return serde_json::to_string(data).map_err(|e| e.to_string()),
            Self::File(name) => name,
        };
        let folder = folder
            .ok_or("Pass JSON inline or set --root to the folder containing the .json file.")?;
        if name.contains(['/', '\\', ':', '\0']) || !name.ends_with(".json") {
            return Err(
                "MCP accepts only a .json file directly in the startup folder or --root (e.g. cases.json, not tests/cases.json). Pass JSON inline for other locations.".into(),
            );
        }
        files::read(&folder.join(name), check)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalTarget {
    duckdb: JsonInput,
    semantics: Option<dax_contract::Semantics>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalTest {
    target: LocalTarget,
    #[serde(flatten)]
    input: Test,
    #[serde(default)]
    full: bool,
    max_rows: Option<NonZeroU32>,
    timeout_ms: Option<NonZeroU32>,
}

impl LocalTest {
    fn run(
        self,
        folder: &Path,
        root: Option<&Path>,
        db: &DuckDb,
        cancellation: Cancellation,
    ) -> Result<CommandResult, String> {
        let defaults = dax_test::DEFAULT_BUDGET;
        let mut budget = dax_contract::Budget {
            queries: self
                .input
                .max_queries
                .map_or(defaults.queries, NonZeroU32::get),
            rows: self.max_rows.map_or(defaults.rows, NonZeroU32::get),
            time_ms: self.timeout_ms.map_or(120_000, NonZeroU32::get),
        };
        let preparation = dax_live::Runner::new(budget).cancellable(cancellation.clone());
        let check = || preparation.remaining().map(|_| ());
        let suite = self.input.read(root, check)?;
        let fixtures = self.target.duckdb.read(root, check)?;
        check()?;
        let base = crate::execution_model(folder)?;
        check()?;
        let fixtures = Fixtures::parse(&fixtures, &base)?;
        check()?;
        let suite = self.input.catalog(suite, root, check)?.check(&base, &[])?;
        let config = Config {
            target: Some(Location::DuckDb),
            semantics: self.target.semantics,
            ..Config::default()
        };
        budget.time_ms =
            u32::try_from(preparation.remaining()?.as_millis()).expect("bounded by input");
        let (result, _) = suite.run_with(
            Run {
                config: &config,
                folder,
                base: &base,
                cancellation,
                fixtures: Some(&fixtures),
                edits: None,
                identity: dax_contract::Identity {
                    roles: vec![],
                    user: None,
                },
                budget,
                mode: Mode::Test,
            },
            db,
            None,
        )?;
        Ok(result)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Comparison {
    left: String,
    /// Omit for edits:true
    right: Option<String>,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    filters: Vec<String>,
    /// EVALUATE ROW("v",[__equiv])
    query: Option<String>,
    max_queries: Option<NonZeroU32>,
}

impl Comparison {
    fn pair(&self, edits: bool) -> Result<Pair<'_>, String> {
        if self.right.is_some() == edits {
            return Err(PAIR.into());
        }
        Ok(Pair {
            left: &self.left,
            right: self.right.as_deref(),
            columns: self.columns.iter().map(String::as_str).collect(),
            filters: self.filters.iter().map(String::as_str).collect(),
            query: self.query.as_deref(),
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Equiv {
    /// Absolute, doubles only
    tolerance: Option<f64>,
    #[serde(default)]
    queries: bool,
    #[serde(default)]
    #[schemars(with = "Vec<Object>")]
    parameter_sets: Vec<Parameters>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Diverge {
    #[schemars(with = "Option<Object>")]
    cell: Option<Cell>,
    #[schemars(range(max = 1000))]
    row_limit: Option<NonZeroU32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Visual {
    query: String,
    #[serde(default)]
    #[schemars(with = "Object")]
    parameters: Parameters,
    #[schemars(with = "Object")]
    cell: Cell,
    max_queries: Option<NonZeroU32>,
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
    #[schemars(with = "Vec<String>")]
    Path(Vec<NodeId>),
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum List {
    List,
}

#[derive(Deserialize, JsonSchema)]
struct Explain {
    #[schemars(with = "Option<Vec<String>>")]
    node: Option<Vec<NodeId>>,
}

fn schema<T: JsonSchema>() -> Value {
    let mut generator = SchemaSettings::default()
        .with(|s| s.inline_subschemas = true)
        .into_generator();
    let mut schema = json!(T::json_schema(&mut generator));
    for (field, max) in LIMITS {
        if let Some(property) = schema["properties"].get_mut(field) {
            property["maximum"] = json!(max);
        }
    }
    let test = schema["properties"].get("suite").is_some();
    let check = schema["properties"].get("maxRows").is_none();
    for (name, field) in schema["properties"].as_object_mut().unwrap() {
        let field = field.as_object_mut().unwrap();
        field.remove("format");
        // Optional fields can be omitted. Don't advertise explicit null as
        // a second syntax on every tool.
        if let Some(types) = field.get("type").and_then(Value::as_array)
            && let [ty, null] = types.as_slice()
            && null == "null"
        {
            field.insert("type".into(), ty.clone());
        }
        if name != "clearCache" {
            field.remove("default");
        }
        let example = match name.as_str() {
            "parameters" if check => json!(r#"@p: {p:{kind:"integer",value:"42"}}"#),
            "parameters" | "equiv" => {
                field.remove("additionalProperties");
                continue;
            }
            "suite" => {
                field.clear();
                field.insert("type".into(), json!(["string", "object"]));
                continue;
            }
            "parameterSets" => {
                if let Some(items) = field.get_mut("items").and_then(Value::as_object_mut) {
                    items.remove("additionalProperties");
                }
                continue;
            }
            "target" => {
                field.insert("type".into(), json!("object"));
                let live = r#"{desktop:1}|{workspace:"powerbi://...",model:"M"}|{rayfin:"R"}"#;
                if test {
                    json!(format!(
                        r#"{live}|{{duckdb:"data.json"}}|{{duckdb:{{tables:[]}},semantics:"import"}}"#
                    ))
                } else {
                    json!(live)
                }
            }
            "cell" => json!(CELL),
            _ => continue,
        };
        field.remove("additionalProperties");
        field.insert("description".into(), example);
    }
    let properties = schema["properties"].as_object_mut().unwrap();
    let whole_queries = properties.contains_key("parameterSets");
    for key in ["query", "compare", "left", "right"] {
        if properties.contains_key(key) && (!matches!(key, "left" | "right") || whole_queries) {
            properties.insert(format!("{key}File"), json!({"type":"string"}));
        }
    }
    if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
        required.retain(|key| key != "query" && !(key == "left" && whole_queries));
        if required.is_empty() {
            schema.as_object_mut().unwrap().remove("required");
        }
    }
    schema
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SchemaQuery {
    query: String,
    #[serde(default)]
    #[schemars(with = "Object")]
    parameters: Parameters,
}

pub(super) fn schema_check(
    path: &Path,
    root: Option<&Path>,
    mut params: Value,
) -> Result<(CommandResult, bool), String> {
    let mut args = params["arguments"].take();
    let file = expand(&mut args, "query", root)?;
    let args = parse::<SchemaQuery>(args)?;
    let files;
    let input = if let Some(path) = file {
        files = [(path, args.query)];
        crate::live::Check::Files(&files)
    } else {
        crate::live::Check::One(Input::Query(&args.query))
    };
    Ok((
        crate::schema::check(path, input, &args.parameters, false).unwrap_or_else(refused),
        true,
    ))
}

pub(super) fn offline_call(params: &Value, mode: super::Mode) -> bool {
    if mode == super::Mode::Schema {
        return params["name"] == "check"
            && params["arguments"].is_object()
            && params["arguments"].get("target").is_none();
    }
    match params["name"].as_str() {
        Some("lookup" | "impact") => true,
        Some("check") => params.get("arguments").is_none_or(|args| {
            LIVE_CHECK_FIELDS
                .iter()
                .all(|field| args.get(field).is_none())
        }),
        _ => false,
    }
}

pub(super) fn list(mode: super::Mode) -> Value {
    let tool = |name: &str, description: &str, input: Value, live: bool| {
        json!({"name":name,"description":description,"inputSchema":input,
               "annotations":{"readOnlyHint":!matches!(name,"profile"|"test"),"openWorldHint":live}})
    };
    if mode == super::Mode::Schema {
        return json!({"tools":[tool("check", "Check query or queryFile (.dax under --root) against saved visible names offline. Supply typed parameters. Missing names may be hidden or stale.", schema::<SchemaQuery>(), false)]});
    }
    let lookup = tool(
        "lookup",
        "Find definitions. Page with offset.",
        schema::<Lookup>(),
        false,
    );
    let impact = tool(
        "impact",
        "Offline dependents: object, against (model) or git. queries: folders; againstQueries: paired older folders; suites: JSON; reports: PBIR folders; stats: .vpax. Check scope, notAnalysed, truncated.",
        schema::<super::impact::Impact>(),
        false,
    );
    if mode == super::Mode::Folder {
        let mut check = schema::<CheckArgs>();
        for field in LIVE_CHECK_FIELDS {
            check["properties"].as_object_mut().unwrap().remove(field);
        }
        return json!({"tools":[
            tool("check","Check expression, query, queryFile (.dax) or model offline. strict:true rejects unknown functions with full definitions; lint:true for conventions instead.",check,false),
            lookup, impact
        ]});
    }
    json!({"tools":[
        tool("check","No execution. Omit target for offline; strict rejects unknown functions on full models; lint for rules. Use query or queryFile (.dax).",schema::<CheckArgs>(),true),
        lookup, impact,
        tool("run","Run DAX. Check truncated; reuse typed rows.",schema::<Call<Check>>(),true),
        tool("test",r#"Suite .json or {cases:[{id:"a",kind:"dev model",input:{queryFile:"q.dax"},parameters:{p:{kind:"blank"}},expect:{value:{kind:"blank"}}}]}. Warm tests need trace permission. For "fixture" use duckdb, TMDL, optional import/directlake. Installs via npm/Git."#,schema::<Call<Test>>(),true),
        tool("equiv","Scalars or queries:true for queries/files (columns=keys, parameterSets x filters).",schema::<Call<Comparison,Equiv>>(),true),
        tool("probe","node:\"list\" for steps or engine.nodes path for value.",schema::<Call<Visual,Probe>>(),true),
        tool("explain","Trace a cell or engine.nodes path.",schema::<Call<Visual,Explain>>(),true),
        tool("diverge","Trace first difference. Omit columns/filters with cell or query.",schema::<Call<Comparison,Diverge>>(),true),
        tool("why_blank","Trace blank cell or engine.nodes path.",schema::<Call<Visual,Explain>>(),true),
        tool("profile","Time DAX (trace permission; warm default). rank:true for output costs, or compare/without/equiv.",schema::<Profile>(),true)
    ]})
}

fn expand(args: &mut Value, field: &str, root: Option<&Path>) -> Result<Option<String>, String> {
    let key = format!("{field}File");
    let Some(value) = args.as_object_mut().and_then(|map| map.remove(&key)) else {
        return Ok(None);
    };
    if args.get(field).is_some() {
        return Err(format!("Supply {field} or {key}, not both."));
    }
    let Value::String(name) = value else {
        return Err(format!("Supply {key}: a relative .dax path."));
    };
    args[field] = Value::String(files::query(root, &name)?);
    Ok(Some(name))
}

fn parse<T: DeserializeOwned + JsonSchema>(args: Value) -> Result<T, String> {
    T::deserialize(&args).map_err(|_| argument_error::<T>(&args))
}

// Serde errors can include credentials, DAX and arbitrary map keys. Diagnose only
// on failure, using field names from our schema rather than from the request.
fn argument_error<T: JsonSchema>(args: &Value) -> String {
    let schema = schema::<T>();
    let fields = schema["properties"].as_object().unwrap();
    if fields.contains_key("queryFile")
        && !fields.contains_key("expression")
        && !fields.contains_key("left")
        && args.get("query").is_none()
    {
        return "Supply query or queryFile.".into();
    }
    if fields.contains_key("target")
        && (args.get("target").is_some()
            || schema["required"]
                .as_array()
                .is_some_and(|keys| keys.iter().any(|k| k == "target")))
        && Model::deserialize(&args["target"]).is_err()
    {
        return TARGET.into();
    }
    for (name, field) in fields {
        let required = schema["required"]
            .as_array()
            .is_some_and(|keys| keys.iter().any(|key| key == name));
        let value = &args[name];
        if !required && args.get(name).is_none() {
            continue;
        }
        if value.is_null()
            && field["type"]
                .as_array()
                .is_some_and(|types| types.iter().any(|t| t == "null"))
        {
            continue;
        }
        let (valid, form) = match name.as_str() {
            "parameterSets" => (
                Vec::<Parameters>::deserialize(value).is_ok(),
                "an array of typed parameter maps",
            ),
            "parameters" => (
                Parameters::deserialize(value).is_ok(),
                r#"a name-to-scalar map, e.g. {p:{kind:"integer",value:"42"}}. Use string, integer, currency (ten-thousandths), double, boolean, dateTime or blank."#,
            ),
            "cell" if Cell::deserialize(value).is_err() => {
                return format!(
                    "Supply cell: {CELL}. Copy exact labels and typed values from run, including subtotal flags. Use row:{{}} for a single row and a zero-based resultSet."
                );
            }
            "cell" | "target" => continue,
            "suite" => (
                value.is_object() || value.is_string(),
                "a .json filename or an object with cases",
            ),
            "select" => (
                Vec::<String>::deserialize(value).is_ok(),
                "an array of case IDs",
            ),
            "node" if required => (
                Selection::deserialize(value).is_ok(),
                r#""list" or a path array from engine.nodes"#,
            ),
            "node" => (
                Vec::<NodeId>::deserialize(value).is_ok(),
                "a path array from engine.nodes, or omit for the whole tree",
            ),
            "equiv" => (
                ProfilePair::deserialize(value).is_ok(),
                r#"{left:"[M]",right:"[N]"} or {left:"[M]"} with top-level edits:true"#,
            ),
            "kind" => (
                ObjectKind::deserialize(value).is_ok(),
                "table, column or measure",
            ),
            "offset" => (
                usize::deserialize(value).is_ok(),
                "a nonnegative number of matches to skip",
            ),
            "maxQueries" | "maxRows" | "timeoutMs" => continue,
            "rowLimit" => (
                NonZeroU32::deserialize(value).is_ok(),
                "an integer from 1 to 1000 per row probe",
            ),
            "runs" => (
                NonZeroU32::deserialize(value).is_ok(),
                "an integer from 1 to 100 per version",
            ),
            "roles" => (
                Vec::<String>::deserialize(value).is_ok(),
                "an array of exact role names",
            ),
            "filters" => (
                Vec::<String>::deserialize(value).is_ok(),
                "an array of DAX filter expressions",
            ),
            "columns" => (
                Vec::<String>::deserialize(value).is_ok(),
                "an array of up to four Table[Column] names",
            ),
            "edits" => (
                value.is_boolean(),
                "true to preview startup folder edits, not a path or patch",
            ),
            "full" | "details" | "clearCache" | "rank" | "lint" => {
                (value.is_boolean(), "true or false")
            }
            "tolerance" => (
                value.is_number(),
                "a nonnegative absolute number for doubles",
            ),
            _ => (value.is_string(), "a string"),
        };
        if !valid {
            return format!("Supply {name}: {form}.");
        }
    }
    let allowed = fields
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    for tool in list(super::Mode::Live)["tools"].as_array().unwrap() {
        for name in tool["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
        {
            if !fields.contains_key(name) && args.get(name).is_some() {
                return format!("Remove unsupported {name}. Allowed fields: {allowed}.");
            }
        }
    }
    format!("Unexpected argument. Use only: {allowed}.")
}

pub(super) fn call(
    folder: Option<&Path>,
    root: Option<&Path>,
    cache: &dax_live::ServiceCache,
    db: &DuckDb,
    params: Value,
    cancellation: Cancellation,
) -> Result<(CommandResult, bool), String> {
    let name = params["name"].as_str().ok_or("Expected tool name.")?;
    let mut args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !args.is_object() {
        return Err("Expected an arguments object.".into());
    }
    for (field, max) in LIMITS {
        if let Some(value) = args.get(field)
            && !value.is_null()
            && !value
                .as_u64()
                .is_some_and(|n| (1..=u64::from(max)).contains(&n))
        {
            return Err(format!("Supply {field}: an integer from 1 to {max}."));
        }
    }
    let offline = || load(folder.ok_or(FOLDER)?);
    let file = if matches!(
        name,
        "check" | "run" | "profile" | "probe" | "explain" | "why_blank" | "diverge" | "equiv"
    ) {
        expand(&mut args, "query", root)?
    } else {
        None
    };
    match name {
        "check" => {
            if args.get("target").is_some_and(Value::is_null) {
                return Err(TARGET.into());
            }
            let mut args = parse::<CheckArgs>(args)?;
            let input = args.input.input()?;
            if args.lint {
                if args.strict {
                    return Err("Use strict with check, not lint.".into());
                }
                if !args.input.parameters.is_empty() {
                    return Err("Parameters require check, not lint.".into());
                }
                if args.target.is_some() || args.timeout_ms.is_some() {
                    return Err("Lint requires an offline model. Omit target and timeoutMs.".into());
                }
                let mut result =
                    crate::lint::offline(folder.ok_or(FOLDER)?, input).unwrap_or_else(refused);
                if let Some(path) = file {
                    for diagnostic in &mut result.diagnostics {
                        if diagnostic.span.source == dax_contract::Source::Dax {
                            diagnostic.span.source =
                                dax_contract::Source::DaxFile { path: path.clone() };
                        }
                    }
                }
                return Ok((result, true));
            }
            let files;
            let input = if let Some(path) = file {
                files = [(path, args.input.query.expect("expanded queryFile"))];
                crate::live::Check::Files(&files)
            } else {
                crate::live::Check::One(input)
            };
            if let Some(model) = args.target {
                let model = model.resolve(
                    root,
                    cache,
                    &mut args.timeout_ms,
                    dax_live::DEFAULT_BUDGET.time_ms,
                    &cancellation,
                )?;
                let target = Execution::from(model.target()?)
                    .reuse_service(cache)
                    .cancellable(cancellation);
                let limits = Limits {
                    timeout: args.timeout_ms.map(NonZeroU32::get),
                    ..Limits::default()
                };
                return Ok((
                    Operation::Check(input, &args.input.parameters, args.strict)
                        .execute(target, None, limits)?,
                    args.full,
                ));
            }
            if args.timeout_ms.is_some() {
                return Err("Supply target with timeoutMs or omit both for a folder check.".into());
            }
            return Ok((
                crate::load_for_check(folder.ok_or(FOLDER)?, args.strict)
                    .map(|model| {
                        crate::live::check_input(
                            &model,
                            input,
                            dax_semantics::Coverage::model(args.strict),
                            &args.input.parameters,
                        )
                    })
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
        "test" if args["target"].get("duckdb").is_some() => {
            let local = LocalTest::deserialize(args).map_err(|_| {
                r#"Supply suite and target:{duckdb:"data.json"} with optional target.semantics (import or directlake), select, full and positive budgets. Omit edits, roles and asUser."#
            })?;
            let full = local.full;
            return Ok((
                local
                    .run(folder.ok_or(FOLDER)?, root, db, cancellation)
                    .unwrap_or_else(refused),
                full,
            ));
        }
        "run" | "test" | "equiv" | "probe" | "explain" | "diverge" | "why_blank" | "profile" => {}
        _ => return Err("Unknown tool. See tools/list.".into()),
    }
    if name == "equiv" && args.get("rowLimit").is_some() {
        return Err(format!(
            "Remove rowLimit; equiv accepts maxRows for the total row budget. {PAIR}"
        ));
    }
    if name == "profile" {
        expand(&mut args, "compare", root)?;
        let args = parse::<Profile>(args)?;
        let full = args.full || args.details;
        return Ok((args.run(folder, root, cache, cancellation)?, full));
    }
    let execute = |mut live: Live,
                   op: Operation<'_>,
                   parameters: Parameters,
                   queries: Option<NonZeroU32>,
                   row_limit: Option<NonZeroU32>| {
        if row_limit.is_some_and(|n| n.get() > 1000) {
            return Err("Supply rowLimit: an integer from 1 to 1000 per row probe.".into());
        }
        let edits = if live.edits {
            Some(folder.ok_or(FOLDER)?)
        } else {
            None
        };
        let model = live.target.resolve(
            root,
            cache,
            &mut live.timeout_ms,
            op.defaults().time_ms,
            &cancellation,
        )?;
        let target = model.target()?;
        let limits = Limits {
            rows: live.max_rows.map(NonZeroU32::get),
            timeout: live.timeout_ms.map(NonZeroU32::get),
            queries: queries.map(NonZeroU32::get),
            row_limit: row_limit.map(NonZeroU32::get),
        };
        let target = target
            .view_as(live.roles, live.as_user)
            .with_parameters(parameters)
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
            execute(
                live,
                Operation::Run(dax),
                input.parameters.clone(),
                None,
                None,
            )
        }
        "test" => {
            let Call { live, input, .. } = parse::<Call<Test>>(args)?;
            let suite = input.read(root, || Ok(()))?;
            let suite = match input.catalog(suite, root, || Ok(())) {
                Ok(catalog) => catalog,
                Err(reason) => return Ok((refused(reason), live.full)),
            };
            execute(
                live,
                Operation::Test(suite),
                Parameters::default(),
                input.max_queries,
                None,
            )
        }
        "equiv" => {
            if args["queries"] == true {
                expand(&mut args, "left", root)?;
                expand(&mut args, "right", root)?;
            } else if args.get("leftFile").is_some() || args.get("rightFile").is_some() {
                return Err("Use queries:true for leftFile and rightFile.".into());
            }
            let Call { live, input, extra } = parse::<Call<Comparison, Equiv>>(args)?;
            let op = if extra.queries {
                if live.edits || input.query.is_some() || extra.tolerance.is_some() {
                    return Err("For queries:true supply left and right without edits, query template or tolerance.".into());
                }
                Operation::Queries(dax_test::queries::Request {
                    left: &input.left,
                    right: input.right.as_deref().ok_or("Supply both queries.")?,
                    keys: input.columns,
                    filters: input.filters.iter().map(String::as_str).collect(),
                    parameter_sets: extra.parameter_sets,
                })
            } else {
                if !extra.parameter_sets.is_empty() {
                    return Err("Use queries:true with parameterSets.".into());
                }
                Operation::Equiv {
                    pair: input.pair(live.edits)?,
                    tolerance: extra.tolerance,
                }
            };
            execute(live, op, Parameters::default(), input.max_queries, None)
        }
        "diverge" => {
            let Call { live, input, extra } = parse::<Call<Comparison, Diverge>>(args)?;
            let pair = input.pair(live.edits)?;
            if (extra.cell.is_some() || pair.query.is_some())
                && !(pair.columns.is_empty() && pair.filters.is_empty())
            {
                return Err(
                    "Omit columns and filters when supplying cell or query to diverge.".into(),
                );
            }
            execute(
                live,
                Operation::Diverge {
                    pair,
                    cell: extra.cell,
                },
                Parameters::default(),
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
                input.parameters,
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
                input.parameters,
                input.max_queries,
                input.row_limit,
            )
        }
        "why_blank" => {
            let Call { live, input, extra } = parse::<Call<Visual, Explain>>(args)?;
            execute(
                live,
                Operation::WhyBlank {
                    query: &input.query,
                    cell: input.cell,
                    path: extra.node,
                },
                input.parameters,
                input.max_queries,
                input.row_limit,
            )
        }
        _ => unreachable!(),
    }
}
