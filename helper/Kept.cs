using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using TOM = Microsoft.AnalysisServices.Tabular;

sealed partial class Hosted
{
    public static void VerifyKind(Intent intent, string? key)
    {
        if (intent.Kept != key)
            throw new InvalidDataException("Fixture lifetime or key changed. Nothing deleted.");
    }

    static object Report(string key, string model, string state, string? digest, long? bytes = null) =>
        new { key, model, state, fingerprint = digest, estimatedBytes = bytes };

    // A stable local lock per workspace and key. Neither the key nor the fingerprint
    // is authority to delete: require the same independent owner as temporary runs.
    Intent KeptIntent(string key) => new(workspace, group,
        new Guid(SHA256.HashData(Encoding.UTF8.GetBytes($"{group:D}:{Import.KeyOf(key)}")).AsSpan(0, 16)),
        Guid.NewGuid(), Kept: key, Generation: Guid.NewGuid());

    static Ledger Existing(string directory, Intent intent)
    {
        Ledger ledger;
        try { ledger = new Ledger(directory, intent.Run); }
        catch (FileNotFoundException) { throw new InvalidDataException("Missing local kept fixture ownership record."); }
        catch (DirectoryNotFoundException) { throw new InvalidDataException("Missing local kept fixture ownership directory."); }
        if (ledger.Intent.Kept == intent.Kept && !ledger.Intent.Desktop && ledger.Intent.Group == intent.Group)
            return ledger;
        ledger.Dispose();
        throw new InvalidDataException("Kept fixture ledger mismatch.");
    }

    // Power BI can keep routing the old name after a confirmed delete.
    // Each generation gets a fresh catalog name, separate from its stable key.
    public static string? KeptKey(string name)
    {
        int split = name.LastIndexOf('_');
        if (!name.StartsWith(Import.Prefix, StringComparison.Ordinal) || split <= Import.Prefix.Length ||
            !Guid.TryParseExact(name[(split + 1)..], "N", out _)) return null;
        string key = name[Import.Prefix.Length..split];
        return Import.IsKey(key) ? key : null;
    }

    IEnumerable<(string Key, string Name, string Id)> Candidates()
    {
        foreach (var item in Get(Datasets)["value"]!.AsArray())
        {
            string name = item!["name"]!.ToString();
            if (KeptKey(name) is string key) yield return (key, name, item["id"]!.ToString());
        }
    }

    internal static void VerifyRebuild(Ledger previous, string name, Guid id)
    {
        if (id == Guid.Empty || previous.Id is Guid bound && bound != id || previous.Intent.Name != name)
            throw new InvalidDataException("Cannot rebuild without the original model identity.");
    }

    internal sealed class KeptConflict() : Exception(
        "Cannot confirm a unique kept fixture generation. Check fixture list and resolve competing deployments from their owning accounts.");

    internal static void VerifyGeneration(string key, string name, Guid id,
        IEnumerable<(string Key, string Name, string Id)> candidates)
    {
        var matches = candidates.Where(x => x.Key == key).ToArray();
        if (matches is not [var only] || only.Name != name || id == Guid.Empty ||
            !Guid.TryParse(only.Id, out var current) || current != id)
            throw new KeptConflict();
    }

    public object[] Kept(string directory, string action, string argument, Import? recipe, CancellationToken stop)
    {
        if (action == "list")
        {
            var items = new List<object>();
            foreach (var (key, name, serviceId) in Candidates())
            {
                using var server = Open(name);
                var db = server.Databases.Find(serviceId);
                if (db?.Name != name || db.Model.Annotations.Find(Import.Kind)?.Value != key ||
                    !Guid.TryParseExact(db.Model.Annotations.Find(FixtureModel.Marker)?.Value, "N", out _)) continue;
                string? digest = db.Model.Annotations.Find(Import.Fingerprint)?.Value;
                items.Add(Report(key, name, digest == null ? "incomplete" : "kept", digest, db.EstimatedSize));
            }
            return items.ToArray();
        }
        var intent = KeptIntent(recipe?.Key ?? argument);
        using var keyLock = Ledger.LockKept(directory, intent.Run);
        if (action == "remove")
        {
            using var ledger = Existing(directory, intent);
            Delete(ledger);
            return [Report(argument, ledger.Intent.Name, "removed", null)];
        }
        if (recipe == null || action is not ("deploy" or "rebuild")) throw new InvalidDataException("Invalid fixture action.");
        var matches = Candidates().Where(x => x.Key == recipe.Key).ToArray();
        if (matches.Length > 1) throw new InvalidDataException("Ambiguous kept fixture key.");
        if (matches is [var existing])
        {
            using (var server = Open(existing.Name))
            {
                var db = server.Databases.Find(existing.Id);
                if (db?.Name != existing.Name || db.Model.Annotations.Find(Import.Kind)?.Value != recipe.Key ||
                    !Guid.TryParseExact(db.Model.Annotations.Find(FixtureModel.Marker)?.Value, "N", out _))
                    throw new InvalidDataException("Name occupied by an unverified model.");
                if (db.Model.Annotations.Find(Import.Fingerprint)?.Value == recipe.Digest && recipe.Matches(db.Model))
                {
                    VerifyGeneration(recipe.Key, existing.Name, Guid.Parse(existing.Id), Candidates());
                    return [Report(recipe.Key, existing.Name, "current", recipe.Digest, db.EstimatedSize)];
                }
            }
            if (action != "rebuild")
                throw new InvalidDataException("Kept fixture is stale or incomplete. Use --rebuild to delete and recreate it.");
            stop.ThrowIfCancellationRequested();
            using var previous = Existing(directory, intent);
            var id = Guid.Parse(existing.Id);
            VerifyRebuild(previous, existing.Name, id);
            if (previous.Id == null) Inspect(previous, id);
            VerifyGeneration(recipe.Key, existing.Name, id, Candidates());
            Delete(previous);
        }
        stop.ThrowIfCancellationRequested();
        using var create = Open(timeout: 900);
        using var lease = new Ledger(directory, intent.Run, intent);
        recipe.Database["name"] = intent.Name;
        var annotations = new JsonArray {
            new JsonObject { ["name"] = FixtureModel.Marker, ["value"] = intent.Owner.ToString("N") },
            new JsonObject { ["name"] = Import.Kind, ["value"] = recipe.Key }
        };
        recipe.Database["model"]!["annotations"] = annotations;
        try
        {
            Execute(create, new { create = new { database = recipe.Database } }, "create");
            Guid created = Resolve(intent);
            lease.Bind(created);
            create.Disconnect();
            using (var load = Open(intent.Name, 900))
            {
                var pending = Owned(load, lease, created);
                if (!recipe.Matches(pending.Model, ready: false))
                    throw new InvalidDataException("Refusing to refresh a changed definition.");
                stop.ThrowIfCancellationRequested();
                Execute(load, new { refresh = new { type = "full", objects = new[] { new { database = intent.Name } } } }, "import");
            }
            using var inspect = Open(intent.Name);
            var db = Owned(inspect, lease, created);
            if (!recipe.Matches(db.Model)) throw new InvalidDataException("Imported definition differs or is not ready.");
            Console.WriteLine(JsonSerializer.Serialize(new { verify = new {
                model = intent.Name, marker = intent.Owner.ToString("N"), checks = recipe.Checks
            }}));
            if (Console.ReadLine() != "verified") throw new InvalidDataException("Import verification did not complete.");
            stop.ThrowIfCancellationRequested();
            // The local key lock cannot exclude a deployment from another machine.
            VerifyGeneration(recipe.Key, intent.Name, created, Candidates());
            db.Model.Annotations.Add(new TOM.Annotation { Name = Import.Fingerprint, Value = recipe.Digest });
            db.Model.SaveChanges();
            VerifyGeneration(recipe.Key, intent.Name, created, Candidates());
            return [Report(recipe.Key, intent.Name, "created", recipe.Digest, db.EstimatedSize)];
        }
        catch (Exception e)
        {
            Cleanup(lease, e, Delete);
            throw;
        }
    }
}
