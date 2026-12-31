using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;
using AS = Microsoft.AnalysisServices;
using TOM = Microsoft.AnalysisServices.Tabular;

static void Check(bool ok, string reason)
{
    if (!ok) throw new Exception(reason);
}

static void Refuses(Action work, string reason)
{
    try { work(); }
    catch (InvalidDataException e) when (e.Message.Contains(reason)) { return; }
    throw new Exception($"Expected refusal: {reason}");
}

CultureInfo.CurrentCulture = new CultureInfo("fr-FR");
static string Single(string type, string value) => Constants.Table(
    new Input("T", [new("K", type)], [[new(type, JsonSerializer.SerializeToElement(value))]]));
Check(Single("currency", "9007199254740991234").Contains("CURRENCY(900719925474099)+CURRENCY(0.1234)"), "currency split");
Check(Single("currency", "-9223372036854775807").Contains("-(CURRENCY(922337203685477)+CURRENCY(0.5807))"), "negative limit");
Check(Single("integer", "9223372036854775806").Contains("9223372036854775806"), "integer limit");
Check(Single("double", "0.123").Contains("0.123"), "invariant double");
Check(Single("string", "\"\nX").Contains("\"\"\"\" & UNICHAR(10) & \"X\""), "text escaping");
Refuses(() => Single("integer", "9223372036854775807"), "range");
Refuses(() => Single("currency", "9223372036854775807"), "range");
Refuses(() => Single("currency", "-9223372036854775808"), "range");
Refuses(() => Single("dateTime", "2024-01-02T00:00:00.001"), "1/300");

const string recipe = """
{"name":"sample","seed":12,"tables":[
  {"name":"Region","rows":2,"columns":[{"name":"Label","type":"string","values":["東","a\"#(lf)"]}]},
  {"name":"Orders","rows":10000000,"columns":[
    {"name":"Area","type":"integer","min":"1","count":2,"hotEvery":7},
    {"name":"Price","type":"currency","min":"-1","count":10},
    {"name":"Day","type":"dateTime","min":"2024-02-28","count":3,"blankEvery":5,
     "set":[{"row":5,"value":"2024-02-29"},{"row":9,"value":null}]}],
   "measures":[{"name":"Total","expression":"SUM(Orders[Price])"}]}],
 "relationships":[{"fromTable":"Orders","fromColumn":"Area","toTable":"Region"}]}
""";
var import = new Import(recipe);
var bound = import.Bind().Model;
Check(import.Digest == new Import(recipe.Replace("\n", "\r\n")).Digest, "stable fingerprint");
foreach (var change in new[] { recipe.Replace(":12", ":13"), recipe.Replace("10000000", "1000"),
    recipe.Replace("SUM(", "MAX("), recipe.Replace("2024-02-29", "2024-03-01") })
    Check(import.Digest != new Import(change).Digest, "changed recipe must be stale");
Check(bound.DataSources.Count == 0 && bound.Expressions.Count == 0 &&
    bound.Tables.All(t => t.Partitions.Single().Source is TOM.MPartitionSource && t.Partitions.Single().Mode == TOM.ModeType.Import),
    "source-free import");
Check(import.Matches(bound, ready: false) && !import.Matches(bound), "unprocessed is not current");
foreach (var mutate in new Action<TOM.Table>[] {
    t => t.Columns["Price"].IsHidden = true,
    t => t.Columns["RowId"].IsKey = true,
    t => t.Columns["Day"].IsUnique = true,
    t => t.DefaultDetailRowsDefinition = new TOM.DetailRowsDefinition { Expression = "Orders" },
    t => t.Columns["Price"].RelatedColumnDetails = new TOM.RelatedColumnDetails {
        GroupByColumns = { new TOM.GroupByColumn { GroupingColumn = t.Columns["Area"] } }
    },
    t => t.Measures["Total"].DetailRowsDefinition = new TOM.DetailRowsDefinition { Expression = "Orders" },
})
{
    var modified = import.Bind().Model;
    mutate(modified.Tables["Orders"]);
    Check(!import.Matches(modified, ready: false), "reject changed grouping, keys, visibility or detail rows");
}
var m = (TOM.MPartitionSource)bound.Tables["Region"].Partitions[0].Source;
Check(m.Expression.Contains("東") && m.Expression.Contains("a\"\"#(#)(lf)"), "literal M text");
m.Expression = "error \"different\"";
Check(!import.Matches(bound, ready: false), "reject edited M before refresh");
var checks = JsonSerializer.Serialize(import.Checks[1].Expected);
Check(checks.Contains("\"currency\",\"value\":\"35000000\"") && checks.Contains("2024-02-29T00:00:00")
      && checks.Contains("\"blank\""), "exact complete-cycle sum and typed plants");
Refuses(() => new Import(recipe.Replace("\"row\":9", "\"row\":5")), "duplicate");
Refuses(() => new Import(recipe.Replace("2024-02-29", "2023-02-29")), "yyyy-MM-dd");
Refuses(() => new Import(recipe.Replace("\"-1\"", "\"0.25\"")), "currency units");
Refuses(() => new Import(recipe.Replace("\"sample\"", "\"../sample\"")), "fixture key");
Refuses(() => new Import("""{"tables":[{"name":"T","columns":[],"rows":[]}],"partial":true}"""), "Kept recipes define their own schema");
try { _ = new Import(recipe.Replace("\"seed\":12", "\"source\":\"Web.Contents\",\"seed\":12")); throw new Exception("unknown source"); }
catch (JsonException) { }

const string shape = """
{"shape":1,"name":"shape","seed":17,"tables":[
  {"name":"Parent","rows":4,"columns":[{"name":"Key","type":"string","distinct":4,"stream":1}]},
  {"name":"Child","rows":1000000,"columns":[
    {"name":"Ref","type":"string","distinct":3,"stream":1,"hotEvery":2},
    {"name":"Rate","type":"double","distinct":3,"stream":1,"hotEvery":2},
    {"name":"Flag","type":"boolean","distinct":2,"stream":3}]}],
 "relationships":[{"fromTable":"Child","fromColumn":"Ref","toTable":"Parent","toColumn":"Key",
                   "active":false,"bothDirections":true,"unmatchedKeys":1}]}
""";
var shaped = new Import(shape);
var shapeModel = shaped.Bind().Model;
var relation = (TOM.SingleColumnRelationship)shapeModel.Relationships.Single();
Check(!relation.IsActive && relation.CrossFilteringBehavior == TOM.CrossFilteringBehavior.BothDirections &&
      relation.ToColumn.Name == "Key" && shapeModel.Tables["Child"].Columns.Count == 3 &&
      shaped.Matches(shapeModel, ready: false), "keep shape without auxiliary columns");
relation.IsActive = true;
Check(!shaped.Matches(shapeModel, ready: false), "reject relationship drift");
var readback = shaped.Checks[1];
Check(readback.Dax.Contains("EXCEPT(DISTINCT('Child'[Ref]),DISTINCT('Parent'[Key]))") &&
      JsonSerializer.Serialize(readback.Expected.Last()).Contains("\"value\":\"1\""), "verify distinct orphans");
Refuses(() => new Import(shape.Replace("\"unmatchedKeys\":1", "\"unmatchedKeys\":null")), "unmatchedKeys");
Refuses(() => new Import(shape.Replace("\"unmatchedKeys\":1", "\"unmatchedKeys\":4")), "unmatchedKeys");
Refuses(() => new Import(shape.Replace("\"distinct\":4", "\"distinct\":3")), "unique target");
Refuses(() => new Import(shape.Replace("\"distinct\":3", "\"distinct\":null")), "distinct");
Refuses(() => new Import(shape.Replace("\"rows\":4", "\"rows\":null")), "rows");
Refuses(() => new Import(shape.Replace("\"type\":\"boolean\"", "\"type\":null")), "type");
Refuses(() => new Import(shape.Replace("\"stream\":1", "\"stream\":0")), "stream");

static string Shared(int secondRows, int secondMissing, bool reverse)
{
    string Link(string name, int missing) => $$"""
        {"fromTable":"Child","fromColumn":"Ref","toTable":"{{name}}","toColumn":"Key",
         "active":false,"bothDirections":false,"unmatchedKeys":{{missing}}}
        """;
    string[] links = [Link("Small", 1), Link("Large", secondMissing)];
    if (reverse) Array.Reverse(links);
    return $$"""
        {"shape":1,"name":"shared","seed":7,"tables":[
         {"name":"Small","rows":10,"columns":[{"name":"Key","type":"integer","distinct":10,"stream":1}]},
         {"name":"Large","rows":{{secondRows}},"columns":[{"name":"Key","type":"integer","distinct":{{secondRows}},"stream":1}]},
         {"name":"Child","rows":50,"columns":[{"name":"Ref","type":"integer","distinct":5,"stream":1}]}],
         "relationships":[{{string.Join(",",links)}}]}
        """;
}
static string Source(Import recipe, string table) =>
    ((TOM.MPartitionSource)recipe.Bind().Model.Tables[table].Partitions.Single().Source).Expression;
foreach (bool reverse in new[] { false, true })
{
    Check(Source(new Import(Shared(20, 0, reverse)), "Child").Contains("(7+Number.Mod"), "shared range 7 through 11");
    Check(Source(new Import(Shared(4, 5, reverse)), "Child").Contains("(7+Number.Mod"), "fully unmatched lower bound");
    Refuses(() => new Import(Shared(10, 0, reverse)), "conflicting key ranges");
    var dates = new Import(Shared(3650, 0, reverse).Replace("integer", "dateTime"));
    Check(Source(dates, "Child").Contains("Date.AddDays(#datetime(2000,1,1,0,0,0),(7+Number.Mod") &&
        Source(dates, "Small").Contains("Date.AddDays") && Source(dates, "Large").Contains("Date.AddDays"),
        "date keys use whole days, with one unmatched day against Small");
    var wide = new Import(Shared(3_000_000, 0, reverse).Replace("integer", "dateTime"));
    Check(new[] { "Small", "Child", "Large" }.All(name => Source(wide, name).Contains("#duration(0,0,0,")),
        "seconds propagate across a shared date key");
}
var overflow = new Import(shape.Replace("\"string\"", "\"dateTime\"")
    .Replace("\"rows\":4", "\"rows\":2921940").Replace("\"distinct\":4", "\"distinct\":2921940"));
Check(Source(overflow, "Parent").Contains("#duration(0,0,0,") && Source(overflow, "Child").Contains("#duration(0,0,0,"),
    "one shifted orphan beyond 9999-12-31 switches both columns to seconds");

const string original = """
{"name":"Original","compatibilityLevel":1604,"model":{
  "defaultMode":"directLake","directLakeBehavior":"directLakeOnly",
  "expressions":[{"name":"Origin","kind":"m","expression":"error \"Do not load\""}],
  "tables":[{"name":"T","columns":[{"name":"K","dataType":"int64","sourceColumn":"external","isKey":true},
            {"name":"Twice","type":"calculated","expression":"T[K]*2","dataType":"int64"}],
            "partitions":[{"name":"T","mode":"directLake","source":{"type":"entity","entityName":"external","expressionSource":"Origin"}}]},
            {"name":"U","columns":[{"name":"Ref","dataType":"int64","sourceColumn":"Ref"}],
             "partitions":[{"name":"part1","source":{"type":"m","expression":"Origin"}},
                           {"name":"part2","source":{"type":"m","expression":"Origin"}}]}],
  "relationships":[{"name":"Uses","fromTable":"U","fromColumn":"Ref","toTable":"T","toColumn":"K","isActive":false}],
  "roles":[{"name":"Small","modelPermission":"read","members":[{"memberName":"test@example.invalid","identityProvider":"AzureAD","memberType":"user"}],
            "tablePermissions":[{"name":"T","filterExpression":"T[K] < 2"}]}]}}
""";
static TOM.Database Parse(string json) => TOM.JsonSerializer.DeserializeDatabase(json, null, AS.CompatibilityMode.PowerBI);
const string measures = """
{"name":"Original","compatibilityLevel":1604,"model":{"tables":[
  {"name":"Metrics","measures":[{"name":"Total","expression":"1"}],
   "partitions":[{"name":"Metrics","source":{"type":"m","expression":"error \"Do not load\""}}]},
  {"name":"Derived","columns":[{"name":"DaxwrightEmpty","type":"calculated","expression":"1","dataType":"int64"}],
   "partitions":[{"name":"Derived","source":{"type":"m","expression":"error \"Do not load\""}}]}
]}}
""";
var withVariants = Parse(measures);
var finance = new TOM.Perspective { Name = "Finance" };
withVariants.Model.Perspectives.Add(finance);
finance.PerspectiveTables.Add(new TOM.PerspectiveTable { Table = withVariants.Model.Tables["Metrics"] });
FixtureModel.Compose(withVariants.Model, [new("Metrics", "Total PY", "[Total]", null, "Time", "0.0", true, ["Finance"])]);
var composed = Parse(FixtureModel.Generate(withVariants, [], "New", "owner").ToJsonString()).Model;
var noInputs = composed.Tables;
var measureTable = noInputs["Metrics"];
var prior = measureTable.Measures["Total PY"];
Check(prior.Expression == "[Total]" && prior.IsHidden && prior.FormatString == "0.0" &&
    prior.DisplayFolder == "Time" &&
    composed.Perspectives["Finance"].PerspectiveTables["Metrics"].PerspectiveMeasures["Total PY"].Measure == prior,
    "preserve generated measures on the disconnected fixture");
Check(measureTable.Measures["Total"].Expression == "1" &&
    measureTable.Partitions.Single().Source is TOM.CalculatedPartitionSource empty &&
    !empty.Expression.Contains("Do not load") && measureTable.Columns.Single().IsHidden,
    "measure-only tables need no input and keep no source");
Check(noInputs["Derived"].Columns["DaxwrightEmpty"] is TOM.CalculatedColumn &&
    noInputs["Derived"].Columns.OfType<TOM.CalculatedTableColumn>().Single().IsHidden,
    "hidden placeholder must not replace calculated columns");
Refuses(() => FixtureModel.Generate(Parse(measures), [new("Metrics", [], [])], "New", "owner"), "Metrics:");

const string parameters = """
{"name":"Original","compatibilityLevel":1604,"model":{"tables":[
  {"name":"Choices","columns":[
    {"name":"Label","type":"calculatedTableColumn","dataType":"string","sourceColumn":"[Value1]",
     "relatedColumnDetails":{"groupByColumns":[{"groupingColumn":"Field"}]}},
    {"name":"Field","type":"calculatedTableColumn","dataType":"string","sourceColumn":"[Value2]","isHidden":true}],
   "partitions":[{"name":"Choices","source":{"type":"calculated","expression":"{(\"Label\", \"Field\")}"}}]}
]}}
""";
var choices = Parse(FixtureModel.Generate(Parse(parameters), [], "New", "owner").ToJsonString()).Model.Tables["Choices"];
Check(choices.Columns["Label"].RelatedColumnDetails.GroupByColumns.Single().GroupingColumn == choices.Columns["Field"],
    "field parameter grouping survives disconnection");

Input[] data = [new("T", [new("K","integer")], []), new("U", [new("Ref","integer")], [[new("blank", default)]])];
var dir = Directory.CreateTempSubdirectory();
try
{
    string folder = Path.Combine(dir.FullName, "definition");
    TOM.TmdlSerializer.SerializeDatabaseToFolder(Parse(original), folder);
    string[] sidecars = ["measure-families.json", "daxwright.lock.json"];
    foreach (var file in sidecars)
    {
        File.WriteAllText(Path.Combine(folder, file), "{}");
        File.WriteAllText(Path.Combine(dir.FullName, file), "{}");
    }
    var source = TOM.TmdlSerializer.DeserializeDatabaseFromFolder(folder);
    TOM.TmdlSerializer.SerializeDatabaseToFolder(source, folder);
    string fresh = Path.Combine(dir.FullName, "fresh");
    TOM.TmdlSerializer.SerializeDatabaseToFolder(source, fresh);
    foreach (var file in sidecars)
    {
        Check(File.ReadAllText(Path.Combine(folder, file)) == "{}", $"in-place save changed {file}");
        Check(!File.Exists(Path.Combine(fresh, file)), $"unexpected TOM definition part {file}");
        Check(File.ReadAllText(Path.Combine(dir.FullName, file)) == "{}", $"lost sibling {file}");
    }
    var generated = FixtureModel.Generate(source, data, "New", "owner").ToJsonString();
    foreach (var stale in new[] { "Origin", "external", "directLake", "example.invalid", "Do not load" })
        Check(!generated.Contains(stale), $"Surviving source: {stale}");
    var model = Parse(generated).Model;
    Check(model.Tables.All(t => t.Partitions.Count == 1 && t.Partitions[0].Source is TOM.CalculatedPartitionSource), "disconnected");
    Check(model.Tables["T"].Columns["K"].IsKey && model.Tables["T"].Columns["Twice"] is TOM.CalculatedColumn, "column metadata");
    Check(!model.Relationships[0].IsActive && model.Roles[0].TablePermissions[0].FilterExpression == "T[K] < 2", "relationship and role");
    Refuses(() => FixtureModel.Generate(source, [data[0]], "New", "owner"), "U:");
    var remote = Parse(original.Replace("\"mode\":\"directLake\"", "\"mode\":\"directQuery\""));
    Refuses(() => FixtureModel.Generate(remote, data, "New", "owner"), "T/T: remote");
    var mixed = JsonNode.Parse(original)!;
    mixed["model"]!["tables"]![1]!["partitions"]![0]!["source"] = JsonNode.Parse("""{"type":"calculated","expression":"T"}""");
    Refuses(() => FixtureModel.Generate(Parse(mixed.ToJsonString()), data, "New", "owner"), "U: mixed");

    var intent = new Intent("workspace", Guid.NewGuid(), Guid.NewGuid(), Guid.NewGuid());
    var kept = intent with { Kept = "sample", Generation = Guid.NewGuid() };
    Check(Hosted.KeptKey(kept.Name) == "sample" && Hosted.KeptKey(intent.Name) == null &&
          Hosted.KeptKey("Daxwright_Kept_sample") == null, "recognize only generated kept names");
    Refuses(() => Hosted.VerifyKind(intent, "sample"), "lifetime");
    Refuses(() => Hosted.VerifyKind(kept, null), "lifetime");
    Refuses(() => Hosted.VerifyKind(kept, "other"), "lifetime");
    Refuses(() => kept.Verify(kept.Group, intent.Name, null, Guid.NewGuid(), kept.Owner.ToString("N")), "identity");
    var hosted = Path.Combine(dir.FullName, "hosted");
    static void MissingModel(Ledger ledger) => Hosted.Resolve(() => null, _ => { });
    using (var pending = new Ledger(hosted, intent.Run, intent))
    {
        var primary = new InvalidDataException("Create failed.");
        try
        {
            Hosted.Cleanup(pending, primary, MissingModel);
            throw new Exception("Expected unconfirmed cleanup");
        }
        catch (InvalidDataException e)
        {
            Check(e.Message.Contains(primary.Message) && e.Message.Contains("Create outcome unknown") &&
                  e.Message.Contains($"cleanup --fixture {intent.Run:N}"), "preserve create error and recovery instructions");
        }
    }
    using (var unresolved = new Ledger(hosted, intent.Run))
    {
        Check(unresolved.Id == null && unresolved.Intent == intent, "retain unresolved intent");
        unresolved.Complete();
    }
    var known = Guid.NewGuid();
    var successor = kept with { Generation = Guid.NewGuid(), Owner = Guid.NewGuid() };
    using (var previous = new Ledger(hosted, kept.Run, kept))
    {
        Hosted.VerifyRebuild(previous, kept.Name, known);
        Check(previous.Id == null, "candidate alone cannot bind an ID");
        Refuses(() => Hosted.VerifyRebuild(previous, kept.Name, Guid.Empty), "original");
        Refuses(() => Hosted.VerifyRebuild(previous, successor.Name, known), "original");
        previous.Bind(known);
        Refuses(() => Hosted.VerifyRebuild(previous, kept.Name, Guid.NewGuid()), "original");
        previous.Complete();
    }
    using (var rejected = new Ledger(hosted, kept.Run, kept))
        Hosted.Cleanup(rejected, new Hosted.CreateRejected(), _ => throw new Exception("Definitive rejection must not delete"));
    using (var retry = new Ledger(hosted, successor.Run, successor))
    {
        try
        {
            Hosted.Cleanup(retry, new TimeoutException("private provider details"), MissingModel);
            throw new Exception("Expected unknown create outcome");
        }
        catch (InvalidDataException e)
        {
            Check(e.Message.Contains("timed out") && e.Message.Contains("fixture remove sample") &&
                  !e.Message.Contains("private provider details"), "safe timeout and recovery instructions");
        }
    }
    using (var recovery = new Ledger(hosted, successor.Run))
    {
        Check(recovery.Intent == successor && recovery.Id == null, "keep the unknown generation for recovery");
        recovery.Complete();
    }
    var nextId = Guid.NewGuid();
    using (Ledger.LockKept(hosted, kept.Run))
    {
        using (var old = new Ledger(hosted, kept.Run, kept))
        {
            old.Bind(known);
            old.Complete();
        }
        try { using var other = Ledger.LockKept(hosted, kept.Run); throw new Exception("Unlocked between generations"); }
        catch (IOException) { }
        using var next = new Ledger(hosted, successor.Run, successor);
        next.Bind(nextId);
        var ours = ("sample", successor.Name, nextId.ToString());
        var rival = ("sample", kept.Name, known.ToString());
        Hosted.VerifyGeneration("sample", successor.Name, nextId, [ours, ("another", "other", known.ToString())]);
        foreach (var observations in new[] { new[] { ours, rival }, [rival], [("sample", successor.Name, known.ToString())] })
        {
            try
            {
                Hosted.VerifyGeneration("sample", successor.Name, nextId, observations);
                throw new Exception("Accepted a competing or changed generation");
            }
            catch (Hosted.KeptConflict conflict)
            {
                Hosted.Cleanup(next, conflict, _ => throw new Exception("Automatic delete during conflict"));
            }
        }
    }
    using (Ledger.LockKept(hosted, kept.Run))
    using (var recovery = new Ledger(hosted, kept.Run))
    {
        Check(recovery.Intent == successor && recovery.Id == nextId, "retain the successor's removal authority");
        recovery.Complete();
    }
    var local = new Intent("", Guid.Empty, Guid.NewGuid(), Guid.NewGuid(), true);
    var project = new DesktopProject(Path.Combine(dir.FullName, "models"), local);
    var definition = FixtureModel.Generate(source, data, local.Name, local.Owner.ToString("N"));
    project.Create();
    var initial = project.Write(definition, null);
    var before = project.Fingerprint();
    var generation = project.Write(definition, 1606);
    var reloaded = TOM.TmdlSerializer.DeserializeDatabaseFromFolder(
        Path.Combine(Path.GetDirectoryName(project.PathName)!, "Fixture.SemanticModel", "definition"));
    Check(reloaded.CompatibilityLevel == 1606 && source.CompatibilityLevel == 1604, "upgrade copy only");
    Check(initial != generation && reloaded.Model.Annotations[DesktopProject.Generation].Value == generation,
        "independent reload generation");
    Check(reloaded.Model.Annotations[FixtureModel.Marker].Value == local.Owner.ToString("N"), "stable project owner");
    Refuses(() => project.Delete(before), "files changed");
    var fingerprint = project.Fingerprint();
    var endpoint = new Endpoint(50123, Guid.NewGuid());
    var state = new DesktopState(project.PathName, false, "localhost:50123", endpoint.Database.ToString("D"));
    var window = new Window(101, 1000, endpoint, fingerprint, true);
    Refuses(() => window.Verify(102, 1000, "PBIDesktop"), "process identity");
    Refuses(() => window.Verify(101, 1001, "PBIDesktop"), "process identity");
    foreach (var other in new[] {
        state with { CurrentFilePath = Path.Combine(dir.FullName, "User.pbip") },
        state with { HasUnsavedChanges = true }, state with { HasUnsavedChanges = null },
        state with { ServerName = "example.invalid:50123" }, state with { ServerName = "localhost:50124" },
        state with { DatabaseName = Guid.NewGuid().ToString("D") } })
        Refuses(() => other.Verify(project.PathName, endpoint), "mismatch");
    Check(state.Verify(project.PathName, null) == endpoint, "first binding");
    Refuses(() => new DesktopProject(Path.Combine(dir.FullName, "models"), local with { Owner = Guid.NewGuid() })
        .Delete(fingerprint), "owner mismatch");
    project.Delete(fingerprint);

    var id = Guid.NewGuid();
    using (var lease = new Ledger(dir.FullName, intent.Run, intent))
    {
        try { using var second = new Ledger(dir.FullName, intent.Run); throw new Exception("Active run not protected"); }
        catch (IOException) { }
    }
    using (var recovery = new Ledger(dir.FullName, intent.Run))
    {
        Check(recovery.Intent == intent && recovery.Id == null, "recover pending intent");
        Refuses(() => intent.Verify(intent.Group, intent.Name, null, id, "wrong"), "owner");
        recovery.Bind(id);
    }
    using var stored = new Ledger(dir.FullName, intent.Run);
    Check(stored.Id == id, "recover exact ID");
    Refuses(() => intent.Verify(intent.Group, intent.Name, stored.Id, Guid.NewGuid(), intent.Owner.ToString("N")), "identity");
    Refuses(() => intent.Verify(Guid.NewGuid(), intent.Name, stored.Id, id, intent.Owner.ToString("N")), "identity");
    stored.Complete();
}
finally { dir.Delete(true); }
Console.WriteLine("Offline fixture checks passed.");
