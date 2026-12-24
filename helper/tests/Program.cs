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
