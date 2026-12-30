using System.Diagnostics;
using System.Net;
using System.Text.Json;
using System.Text.Json.Nodes;
using TOM = Microsoft.AnalysisServices.Tabular;

sealed partial class Hosted : IDisposable
{
    const string Prefix = "powerbi://api.powerbi.com/v1.0/myorg/";
    readonly HttpClient http = new(new HttpClientHandler { AllowAutoRedirect = false })
    {
        BaseAddress = new("https://api.powerbi.com/v1.0/myorg/"),
        Timeout = TimeSpan.FromSeconds(20)
    };
    readonly string workspace;
    readonly string token;
    readonly DateTimeOffset expires;
    readonly Guid group;
    string Datasets => $"groups/{group}/datasets";

    public Hosted(string workspace)
    {
        if (!workspace.StartsWith(Prefix, StringComparison.Ordinal))
            throw new InvalidDataException($"Expected {Prefix}<workspace>.");
        var label = Uri.UnescapeDataString(workspace[Prefix.Length..]);
        if (string.IsNullOrWhiteSpace(label) || label.IndexOfAny(['/', '\\', ';', '?', '#', '"', '%']) >= 0
            || label.Any(char.IsControl))
            throw new InvalidDataException("Invalid workspace name.");
        this.workspace = workspace;
        bool windows = OperatingSystem.IsWindows();
        using var az = Process.Start(new ProcessStartInfo(windows ? "cmd.exe" : "az",
            (windows ? "/d /c az " : "") +
            "account get-access-token --resource https://analysis.windows.net/powerbi/api -o json --only-show-errors")
        {
            RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true, UseShellExecute = false
        }) ?? throw new InvalidDataException("Cannot start Azure CLI.");
        az.StandardInput.Close();
        var output = az.StandardOutput.ReadToEndAsync();
        _ = az.StandardError.ReadToEndAsync();
        if (!az.WaitForExit(45000))
        {
            az.Kill(true);
            throw new InvalidDataException("Azure CLI timed out.");
        }
        if (az.ExitCode != 0) throw new InvalidDataException("Cannot get a Power BI token. Run az login.");
        var auth = JsonNode.Parse(output.GetAwaiter().GetResult())!;
        token = auth["accessToken"]!.GetValue<string>();
        expires = DateTimeOffset.FromUnixTimeSeconds(auth["expires_on"]!.GetValue<long>());
        http.DefaultRequestHeaders.Authorization = new("Bearer", token);
        string filter = Uri.EscapeDataString($"name eq '{label.Replace("'", "''")}'");
        var groups = Get($"groups?$filter={filter}")["value"]!.AsArray();
        if (groups.Count != 1 || groups[0]!["name"]!.ToString() != label)
            throw new InvalidDataException("Expected one workspace with this exact name.");
        group = Guid.Parse(groups[0]!["id"]!.ToString());
    }

    JsonNode Get(string path) => JsonNode.Parse(http.GetStringAsync(path).GetAwaiter().GetResult())!;

    TOM.Server Open(string? catalog = null, int timeout = 60)
    {
        var server = new TOM.Server { AccessToken = new(token, expires) };
        try
        {
            var target = catalog == null ? "" : $"Initial Catalog={catalog};";
            server.Connect($"Data Source={workspace};{target}Application Name=Daxwright;Connect Timeout=20;Timeout={timeout};");
            return server;
        }
        catch { server.Dispose(); throw; }
    }

    const string Rejection = "Check model compatibility, calculations and XMLA write access.";
    internal sealed class CreateRejected() : Exception($"XMLA create rejected. {Rejection}");

    static void Execute(TOM.Server server, object command, string phase)
    {
        var clock = Stopwatch.StartNew();
        var results = server.Execute(JsonSerializer.Serialize(command));
        if (results.ContainsErrors)
        {
            if (phase == "create") throw new CreateRejected();
            throw new InvalidDataException($"XMLA {phase} rejected. {Rejection}");
        }
        Console.Error.WriteLine($"fixture {phase}: {clock.ElapsedMilliseconds} ms");
    }

    Guid? Find(Intent intent)
    {
        if (intent.Group != group) throw new InvalidDataException("Workspace ID changed.");
        var matches = Get(Datasets)["value"]!.AsArray().Where(d => d!["name"]!.ToString() == intent.Name).ToArray();
        return matches.Length switch
        {
            0 => null,
            1 => Guid.Parse(matches[0]!["id"]!.ToString()),
            _ => throw new InvalidDataException("Ambiguous fixture name.")
        };
    }

    TOM.Database Owned(TOM.Server server, Ledger ledger, Guid id)
    {
        var intent = ledger.Intent;
        server.Refresh();
        var db = server.Databases.Find(id.ToString()) ?? server.Databases.GetByName(intent.Name);
        if (!Guid.TryParse(db.ID, out var actual) || actual != id)
            throw new InvalidDataException("XMLA and service model IDs differ.");
        var marker = db.Model.Annotations.Find(FixtureModel.Marker)?.Value;
        VerifyKind(intent, db.Model.Annotations.Find(Import.Kind)?.Value);
        intent.Verify(group, db.Name, ledger.Id, id, marker);
        if (Find(intent) != id) throw new InvalidDataException("Fixture identity changed.");
        ledger.Bind(id);
        return db;
    }

    // A management session can retain pre-Calculate states. Reopen for
    // metadata reads only; never replay a create, calculate or delete.
    void Inspect(Ledger ledger, Guid id, JsonObject? definition = null)
    {
        for (int attempt = 0; ; attempt++)
        {
            try
            {
                using var server = Open(ledger.Intent.Name);
                var db = Owned(server, ledger, id);
                if (definition != null) FixtureModel.Ready(db.Model, definition);
                return;
            }
            catch (Microsoft.AnalysisServices.AmoException) when (attempt < 2)
            {
                Thread.Sleep(1000 << attempt);
            }
        }
    }

    public void Run(string directory, Guid run, Guid owner, JsonObject db, CancellationToken stop)
    {
        var intent = new Intent(workspace, group, run, owner);
        if (Find(intent) != null) throw new InvalidDataException("Fixture name already exists.");
        stop.ThrowIfCancellationRequested();
        using var server = Open();
        stop.ThrowIfCancellationRequested();
        using var ledger = new Ledger(directory, run, intent);
        Console.Error.WriteLine($"fixture run: {run:N}");
        try
        {
            Execute(server, new { create = new { database = db } }, "create");
            var id = Resolve(intent);
            ledger.Bind(id);
            Inspect(ledger, id);
            stop.ThrowIfCancellationRequested();
            Execute(server, new { refresh = new { type = "calculate", objects = new[] { new { database = intent.Name } } } }, "calculate");
            server.Disconnect();
            Inspect(ledger, id, db);
            stop.ThrowIfCancellationRequested();
            Console.WriteLine(JsonSerializer.Serialize(new { ready = new { model = intent.Name, marker = owner.ToString("N") } }));
            stop.WaitHandle.WaitOne();
        }
        catch (Exception e)
        {
            Cleanup(ledger, e, Delete);
            throw;
        }
        Cleanup(ledger, null, Delete);
    }

    internal static void Cleanup(Ledger ledger, Exception? failure, Action<Ledger> delete)
    {
        if (failure is KeptConflict) return; // Preserve each owner's record for explicit removal.
        try
        {
            // A returned XMLA rejection is distinct from a lost reply or an empty discovery result.
            if (failure is CreateRejected && ledger.Id == null) ledger.Complete();
            else delete(ledger);
        }
        catch (Exception cleanup)
        {
            string primary = failure == null ? "" : $"{Program.Describe(failure)} ";
            string recovery = ledger.Intent.Kept is string key ? $"Use fixture remove {key}." :
                $"Run daxwright cleanup --fixture {ledger.Intent.Run:N}.";
            throw new InvalidDataException($"{primary}Cleanup unconfirmed. {recovery} {Program.Describe(cleanup)}", failure ?? cleanup);
        }
    }

    Guid Resolve(Intent intent) => Resolve(() => Find(intent), Thread.Sleep);

    internal static Guid Resolve(Func<Guid?> find, Action<int> wait)
    {
        for (int i = 0; i < 15; ++i)
        {
            if (find() is Guid id) return id;
            wait(1000);
        }
        throw new InvalidDataException("Create outcome unknown. No exact model ID found; keeping intent.");
    }

    bool Gone(Intent intent, Guid id)
    {
        using var response = http.GetAsync($"{Datasets}/{id}").GetAwaiter().GetResult();
        if (response.StatusCode != HttpStatusCode.NotFound)
        {
            response.EnsureSuccessStatusCode();
            return false;
        }
        return Find(intent) == null;
    }

    public void Delete(Ledger ledger)
    {
        var intent = ledger.Intent;
        if (intent.Group != group) throw new InvalidDataException("Workspace ID changed.");
        var id = ledger.Id ?? Resolve(intent);
        if (!Gone(intent, id))
        {
            if (Find(intent) != id) throw new InvalidDataException("Cannot verify fixture ID.");
            Inspect(ledger, id);
            var clock = Stopwatch.StartNew();
            using var response = http.DeleteAsync($"{Datasets}/{id}").GetAwaiter().GetResult();
            response.EnsureSuccessStatusCode();
            for (int i = 0; !Gone(intent, id); ++i)
            {
                if (i == 19) throw new InvalidDataException("Deletion not confirmed.");
                Thread.Sleep(1000);
            }
            Console.Error.WriteLine($"fixture delete and confirm: {clock.ElapsedMilliseconds} ms");
        }
        ledger.Complete();
    }

    public void Dispose() => http.Dispose();
}
