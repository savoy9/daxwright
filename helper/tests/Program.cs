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
try { _ = new Import(recipe.Replace("\"seed\":12", "\"source\":\"Web.Contents\",\"seed\":12")); throw new Exception("unknown source"); }
catch (JsonException) { }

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
Input[] data = [new("T", [new("K","integer")], []), new("U", [new("Ref","integer")], [[new("blank", default)]])];
var dir = Directory.CreateTempSubdirectory();
try
{
    string folder = Path.Combine(dir.FullName, "definition");
    TOM.TmdlSerializer.SerializeDatabaseToFolder(Parse(original), folder);
    var source = TOM.TmdlSerializer.DeserializeDatabaseFromFolder(folder);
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
