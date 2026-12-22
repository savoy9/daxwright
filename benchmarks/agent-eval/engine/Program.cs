using JsonSerializer = System.Text.Json.JsonSerializer;
using System.Text.Json;
using System.Text.Json.Serialization;
using Microsoft.AnalysisServices.AdomdClient;
using Microsoft.AnalysisServices.Tabular;

// Only a local Desktop port, never an arbitrary connection string.
var connection = $"Data Source=localhost:{ushort.Parse(args[0])};";
if (args.Length == 2 && args[1] == "--check")
{
    using var server = new Server();
    server.Connect(connection);
    var model = server.Databases.Cast<Database>().Single().Model;
    var table = model.Tables.Single();
    var expected = TmdlSerializer.DeserializeDatabaseFromFolder("DispatchLab.SemanticModel/definition")
        .Model.Tables.Single();
    static string Data(Table t) => ((CalculatedPartitionSource)t.Partitions.Single().Source)
        .Expression.ReplaceLineEndings().Trim();
    if (table.Name != expected.Name || Data(table) != Data(expected) ||
        table.Measures.Count != expected.Measures.Count ||
        expected.Measures.Any(m => table.Measures.Find(m.Name)?.Expression != m.Expression))
        throw new InvalidOperationException("Open a clean copy of DispatchLab.pbip.");

    return;
}

using var client = new AdomdConnection(connection);
client.Open();
using var command = client.CreateCommand();
command.CommandTimeout = 15;
command.CommandText = Console.In.ReadToEnd();
try
{
    using var reader = command.ExecuteReader();
    var results = new List<List<object?[]>>();
    do
    {
        var rows = new List<object?[]>();
        while (reader.Read())
        {
            if (rows.Count >= 100 || reader.FieldCount > 10 || results.Count >= 5)
                throw new InvalidDataException("Unexpected result size.");
            var row = new object?[reader.FieldCount];
            for (int i = 0; i < row.Length; ++i)
                row[i] = reader.IsDBNull(i) ? null : reader.GetValue(i);
            rows.Add(row);
        }
        results.Add(rows);
    } while (reader.NextResult());
    // A division by zero may produce Infinity. Return it as a nonnumeric value to the grader.
    Console.WriteLine(JsonSerializer.Serialize(results, new JsonSerializerOptions
    {
        NumberHandling = JsonNumberHandling.AllowNamedFloatingPointLiterals
    }));
}
catch (AdomdErrorResponseException)
{
    Console.WriteLine("""{"error":"engine_rejected"}""");
}
