// Test only. Read pairs of original/instrumented synthetic queries on stdin.
using System.Collections.Concurrent;
using JsonSerializer = System.Text.Json.JsonSerializer;
using Microsoft.AnalysisServices;
using Microsoft.AnalysisServices.AdomdClient;

var endpoint = $"Data Source=localhost:{ushort.Parse(args.Single())};Application Name=DaxwrightLogTest";
using var server = new Server();
server.Connect(endpoint);
using var client = new AdomdConnection(endpoint);
client.Open();
using var trace = server.Traces.Add($"Daxwright-{Guid.NewGuid():N}");
trace.AutoRestart = false;
trace.StopTime = DateTime.UtcNow.AddHours(1);
foreach (var kind in new[] { TraceEventClass.DAXEvaluationLog, TraceEventClass.QueryEnd })
{
    var ev = trace.Events.Add(kind);
    ev.Columns.Add(TraceColumn.TextData);
    ev.Columns.Add(TraceColumn.SessionID);
}
var logs = new List<string>();
using var events = new BlockingCollection<(string Query, string[] Logs)>();
trace.OnEvent += (_, e) =>
{
    if (e.SessionID != client.SessionID) return;
    if (e.EventClass == TraceEventClass.QueryEnd)
    {
        events.Add((e.TextData, logs.ToArray()));
        logs.Clear();
    }
    else if (e.EventClass == TraceEventClass.DAXEvaluationLog) logs.Add(e.TextData);
};
trace.Update();
try
{
    trace.Start();
    var pairs = JsonSerializer.Deserialize<string[][]>(Console.In.ReadToEnd())!;
    var checks = new List<(bool Same, string? ScalarType)>();
    foreach (var pair in pairs)
    {
        var before = Run(pair[0]);
        var after = Run(pair[1]);
        // A single field, name, declared type and value. The log itself
        // cannot distinguish an integral double from a whole number.
        checks.Add((before.SequenceEqual(after), before.Count == 4 ? before[3]?.GetType().Name ?? "Blank" : null));
    }
    foreach (var (pair, check) in pairs.Zip(checks))
    {
        ReadEvents(pair[0]);
        var wrapped = ReadEvents(pair[1]);
        Console.WriteLine(JsonSerializer.Serialize(check.Same ? new { logs = wrapped, check.ScalarType } : null));
    }
}
finally
{
    trace.Drop();
}

string[] ReadEvents(string query)
{
    if (!events.TryTake(out var item, TimeSpan.FromSeconds(15)) || item.Query != query)
        throw new InvalidOperationException("Missing or out-of-order QueryEnd");
    return item.Logs;
}

List<object> Run(string query)
{
    using var cmd = client.CreateCommand();
    cmd.CommandText = query;
    using var reader = cmd.ExecuteReader();
    var result = new List<object>();
    do
    {
        result.Add(reader.FieldCount);
        for (int i = 0; i < reader.FieldCount; i++)
        {
            result.Add(reader.GetName(i));
            result.Add(reader.GetFieldType(i));
        }
        while (reader.Read())
            for (int i = 0; i < reader.FieldCount; i++)
                result.Add(reader.GetValue(i));
    } while (reader.NextResult());
    return result;
}
