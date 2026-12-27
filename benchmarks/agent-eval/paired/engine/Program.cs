using Microsoft.AnalysisServices.AdomdClient;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;

var auth = JsonDocument.Parse(Console.ReadLine()!).RootElement;
var workspace = Environment.GetEnvironmentVariable("EVAL_WORKSPACE")!;
var model = args.Single();
if (!Regex.IsMatch(model, @"\ADaxwright_[a-f0-9]{32}\z") ||
    !Regex.IsMatch(workspace, @"\Apowerbi://api\.powerbi\.com/v1\.0/myorg/[\w.%-]+\z"))
    throw new InvalidDataException("Expected a fixture in the configured workspace.");

using var client = new AdomdConnection($"Data Source={workspace};Initial Catalog={model};Connect Timeout=20;");
client.AccessToken = new(auth.GetProperty("accessToken").GetString()!,
    DateTimeOffset.FromUnixTimeSeconds(auth.GetProperty("expires_on").GetInt64()));
client.Open();
var options = new JsonSerializerOptions { NumberHandling = JsonNumberHandling.AllowNamedFloatingPointLiterals };
while (Console.ReadLine() is string line)
{
    using var command = client.CreateCommand();
    command.CommandTimeout = 30;
    command.CommandText = JsonSerializer.Deserialize<string>(line)!;
    if (!Regex.IsMatch(command.CommandText, @"^\s*(DEFINE|EVALUATE)\b", RegexOptions.IgnoreCase))
        throw new InvalidDataException("Expected DAX.");
    try
    {
        using var reader = command.ExecuteReader();
        var results = new List<object>();
        var remaining = 100;
        bool truncated = false;
        do
        {
            if (reader.FieldCount > 100 || results.Count >= 10) { truncated = true; break; }
            var columns = Enumerable.Range(0, reader.FieldCount).Select(reader.GetName).ToArray();
            var rows = new List<object?[]>();
            while (reader.Read())
            {
                if (remaining-- == 0) { truncated = true; break; }
                var row = new object?[reader.FieldCount];
                for (int i = 0; i < row.Length; i++)
                    row[i] = reader.IsDBNull(i) ? null : reader.GetValue(i);
                rows.Add(row);
            }
            results.Add(new { columns, rows });
        } while (!truncated && reader.NextResult());
        Console.WriteLine(JsonSerializer.Serialize(new { results, truncated }, options));
    }
    catch (AdomdErrorResponseException e)
    {
        Console.WriteLine(JsonSerializer.Serialize(new { error = e.Message }));
    }
}
