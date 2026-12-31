using System.Text;
using System.Text.Json;
using Microsoft.AnalysisServices.Tabular;
using JsonSerializer = System.Text.Json.JsonSerializer;

record Request(string Folder, string? Workspace, Input[] Tables, uint TimeoutMs,
               bool Desktop = false, bool ReuseDesktop = false, GeneratedMeasure[]? Measures = null);

static class Program
{
    // Never relay provider exceptions or connection details across the pipe.
    public static string Describe(Exception e) => e switch
    {
        InvalidDataException or Hosted.CreateRejected or Hosted.KeptConflict => e.Message,
        JsonException json => $"Invalid fixture JSON at {json.Path}, line {json.LineNumber}.",
        OperationCanceledException or TimeoutException => "Fixture cancelled or timed out.",
        HttpRequestException http => $"Power BI REST request failed ({http.StatusCode}).",
        IOException => "Check the definition and ledger paths; the run may still be active.",
        _ => $"Fixture helper failed ({e.GetType().Name}). Check TMDL and target access."
    };

    static int Main(string[] args)
    {
        Console.InputEncoding = Console.OutputEncoding = new UTF8Encoding(false);
        using var stop = new CancellationTokenSource();
        Console.CancelKeyPress += (_, e) => { e.Cancel = true; stop.Cancel(); };
        try
        {
            string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            if (!Path.IsPathFullyQualified(home)) throw new InvalidDataException("Cannot locate the private model ledger.");
            string directory = Path.Combine(home, ".daxwright", "models");
            if (args is ["cleanup", var key] && Guid.TryParseExact(key, "N", out var run))
            {
                using var ledger = new Ledger(directory, run);
                if (ledger.Intent.Kept != null) throw new InvalidDataException("Use fixture remove for kept models.");
                if (ledger.Intent.Desktop) Desktop.Cleanup(directory, ledger);
                else
                {
                    using var service = new Hosted(ledger.Intent.Workspace);
                    service.Delete(ledger);
                }
            }
            else if (args is ["kept", var action, var workspace, var argument])
            {
                var recipe = action is "deploy" or "rebuild" or "schema" ? new Import(File.ReadAllText(argument)) : null;
                if (action == "schema")
                {
                    var model = recipe!.Bind().Model;
                    var declarations = model.Tables.Cast<MetadataObject>().Concat(model.Relationships)
                        .Select(item => TmdlSerializer.SerializeObject(item, true));
                    Console.WriteLine(JsonSerializer.Serialize(new { schema = string.Join("\n\n", declarations) }));
                    return 0;
                }
                using var service = new Hosted(workspace);
                var models = service.Kept(Path.Combine(home, ".daxwright", "kept"), action, argument, recipe, stop.Token);
                Console.WriteLine(JsonSerializer.Serialize(new { models }));
                return 0;
            }
            else if (args is ["fixture" or "fixture-families"])
            {
                var request = JsonSerializer.Deserialize<Request>(Console.ReadLine()!, new JsonSerializerOptions(JsonSerializerDefaults.Web))!;
                stop.CancelAfter(TimeSpan.FromMilliseconds(request.TimeoutMs));
                // Both normal release and loss of the Rust parent close stdin.
                var release = Task.Run(Console.ReadLine);
                _ = release.ContinueWith(_ => stop.Cancel(), TaskScheduler.Default);
                var original = TmdlSerializer.DeserializeDatabaseFromFolder(request.Folder);
                if (args[0] == "fixture-families")
                    FixtureModel.Compose(original.Model, request.Measures ?? throw new InvalidDataException("Missing measure families."));
                if (request.Desktop)
                    Desktop.Run(directory, request, original, stop.Token, release);
                else
                {
                    run = Guid.NewGuid();
                    Guid owner = Guid.NewGuid();
                    var database = FixtureModel.Generate(original, request.Tables, $"Daxwright_{run:N}", owner.ToString("N"));
                    stop.Token.ThrowIfCancellationRequested();
                    using var service = new Hosted(request.Workspace ?? throw new InvalidDataException("Missing workspace."));
                    service.Run(directory, run, owner, database, stop.Token);
                }
            }
            else throw new InvalidDataException("Expected fixture or cleanup <run>.");
            Console.WriteLine("""{"done":true}""");
            return 0;
        }
        catch (Exception e)
        {
            Console.WriteLine(JsonSerializer.Serialize(new { error = Describe(e) }));
            return 2;
        }
    }
}
