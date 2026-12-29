using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using Microsoft.AnalysisServices.AdomdClient;
using TOM = Microsoft.AnalysisServices.Tabular;

static class Recorder
{
    public static void Main(string[] args)
    {
        if (args.Length == 0) throw new ArgumentException("Pass one or more prepared model files.");
        CultureInfo.DefaultThreadCurrentCulture = CultureInfo.InvariantCulture;
        string workspace = Environment.GetEnvironmentVariable("EVAL_WORKSPACE")
            ?? throw new ArgumentException("Set EVAL_WORKSPACE to a disposable XMLA workspace URL.");
        using var stop = new CancellationTokenSource();
        Console.CancelKeyPress += (_, e) => { e.Cancel = true; stop.Cancel(); };
        foreach (string file in args)
        {
            using var service = new Hosted(workspace);
            service.Record(Path.GetFullPath(file), stop.Token);
        }
    }
}

sealed partial class Hosted
{
    // Use the helper's private ledger, exact workspace lookup, and ownership-checked cleanup.
    public void Record(string file, CancellationToken stop)
    {
        var input = JsonNode.Parse(File.ReadAllText(file))!;
        var db = input["database"]!.AsObject();
        var model = db["model"]!;
        var queries = input["queries"]!.AsArray();
        string output = Path.ChangeExtension(file, "jsonl");
        var done = File.Exists(output) ? File.ReadLines(output).Select(s => JsonNode.Parse(s)!)
            .ToDictionary(r => r["id"]!.ToString(), r => r["hash"]!.ToString()) : [];
        var pending = queries.Where(q => !done.ContainsKey(q!["id"]!.ToString())).ToList();
        foreach (var q in queries)
            if (done.TryGetValue(q!["id"]!.ToString(), out var hash) && hash != q["hash"]!.ToString())
                throw new InvalidDataException("Stale recording; use a fresh scratch directory.");
        if (pending.Count == 0) return;
        var intent = new Intent(workspace, group, Guid.NewGuid(), Guid.NewGuid());
        db["name"] = intent.Name;
        model["annotations"] = new JsonArray(new JsonObject {
            ["name"] = FixtureModel.Marker, ["value"] = intent.Owner.ToString("N")
        });
        if (Find(intent) != null) throw new InvalidDataException("Fixture name occupied.");
        string directory = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".daxwright", "models");
        using var ledger = new Ledger(directory, intent.Run, intent);
        Console.Error.WriteLine($"{Path.GetFileName(file)}: {pending.Count} pending; cleanup key {intent.Run:N}");
        try
        {
            using (var create = Open(timeout: 300))
                Execute(create, new { create = new { database = db } }, "create");
            Guid id = Resolve(intent);
            ledger.Bind(id);
            using (var load = Open(intent.Name, 600))
            {
                Owned(load, ledger, id);
                Execute(load, new { refresh = new { type = "full", objects = new[] { new { database = intent.Name } } } }, "full");
            }
            using var inspect = Open(intent.Name);
            var imported = Owned(inspect, ledger, id);
            foreach (var t in imported.Model.Tables)
                foreach (var p in t.Partitions)
                    if (p.State != TOM.ObjectState.Ready || (p.Source is TOM.MPartitionSource && p.Mode != TOM.ModeType.Import))
                        throw new InvalidDataException($"Unexpected partition state for {t.Name}.");
            int level = imported.CompatibilityLevel;
            using var writer = new StreamWriter(output, append: true) { AutoFlush = true };
            int count = 0;
            var batches = pending.OrderBy(q => q!["group"]!.ToString() != "changed")
                .GroupBy(q => string.Join(",", q!["roles"]!.AsArray().Select(r => r!.ToString())))
                .SelectMany(g => g.Chunk(300).Select(items => (roles: g.Key, items)));
            Parallel.ForEach(batches, new ParallelOptions { MaxDegreeOfParallelism = 3, CancellationToken = stop }, batch =>
            {
                if (!Regex.IsMatch(batch.roles, @"^[a-zA-Z0-9 ,]*$")) throw new InvalidDataException("Invalid role list.");
                string roles = batch.roles == "" ? "" : $"Roles={batch.roles};";
                using var conn = new AdomdConnection($"Data Source={workspace};Initial Catalog={intent.Name};Connect Timeout=60;{roles}");
                conn.AccessToken = new(token, expires);
                conn.Open();
                foreach (var item in batch.items)
                {
                    stop.ThrowIfCancellationRequested();
                    string dax = item!["dax"]!.ToString();
                    object answer = item["id"]!.ToString() switch
                    {
                        "contoso/adv-info/adv-info-properties-catalog" or
                        "contoso/adv-info/adv-info-info-tables-under-rls-role" => new { excluded = true },
                        _ => Query(conn, dax, intent.Name)
                    };
                    var line = JsonSerializer.Serialize(new {
                        id = item["id"], hash = item["hash"], version = conn.ServerVersion, level,
                        date = DateTime.UtcNow.ToString("yyyy-MM-dd"), answer
                    });
                    lock (writer)
                    {
                        writer.WriteLine(line);
                        if (++count % 100 == 0) Console.Error.WriteLine($"{count}/{pending.Count}");
                    }
                }
            });
        }
        finally { Delete(ledger); }
    }

    static object? Cell(object value, Type field)
    {
        if (value is DBNull) return null;
        string text = value switch {
            DateTime d => d.ToString("yyyy-MM-dd HH:mm:ss.fffffff"),
            double d => d.ToString("R"),
            bool b => b ? "true" : "false",
            _ => value.ToString()!
        };
        return field == value.GetType() ? text : new { type = value.GetType().Name, text };
    }

    static object Query(AdomdConnection conn, string dax, string catalog)
    {
        using var cmd = conn.CreateCommand();
        cmd.CommandText = dax;
        cmd.CommandTimeout = 90;
        try
        {
            using var r = cmd.ExecuteReader();
            var results = new List<object>();
            do
            {
                var ix = Enumerable.Range(0, r.FieldCount).ToArray();
                var columns = ix.Select(r.GetName).ToArray();
                var fields = ix.Select(r.GetFieldType).ToArray();
                var rows = new List<object?[]>();
                while (r.Read())
                    rows.Add(ix.Select(i => r.IsDBNull(i) ? null : Cell(r.GetValue(i), fields[i])).ToArray());
                results.Add(new { columns, types = fields.Select(t => t.Name), rows });
            } while (r.NextResult());
            return new { results };
        }
        catch (AdomdErrorResponseException e)
        {
            string error = Regex.Split(e.Message, @"Technical Details|Activity ID|RootActivityId")[0]
                .Replace(catalog, "<fixture>").Trim();
            return new { error };
        }
    }
}
