using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using AS = Microsoft.AnalysisServices;
using TOM = Microsoft.AnalysisServices.Tabular;

sealed class DesktopProject(string directory, Intent intent)
{
    readonly string root = Path.GetFullPath(Path.Combine(directory, "..", "desktop", intent.Name));
    public string PathName => Path.Combine(root, intent.Name + ".pbip");
    string Model => Path.Combine(root, "Fixture.SemanticModel");
    public const string Generation = "DaxwrightFixtureGeneration";

    public void Create()
    {
        if (Directory.Exists(root)) throw new InvalidDataException("Desktop fixture directory already exists.");
        Directory.CreateDirectory(root);
        File.WriteAllText(Path.Combine(root, ".owner"), intent.Owner.ToString("N"));
        Directory.CreateDirectory(Model);
        File.WriteAllText(Path.Combine(Model, "definition.pbism"), """{"version":"4.2","settings":{}}""");
        var report = Path.Combine(root, "Fixture.Report");
        var definition = Path.Combine(report, "definition");
        var pages = Path.Combine(definition, "pages");
        var page = Directory.CreateDirectory(Path.Combine(pages, "FixturePage")).FullName;
        File.WriteAllText(Path.Combine(report, "definition.pbir"),
            """{"version":"4.0","datasetReference":{"byPath":{"path":"../Fixture.SemanticModel"}}}""");
        Part(definition, "version", "versionMetadata/1.0.0", new { version = "2.0.0" });
        Part(definition, "report", "report/2.0.0", new { themeCollection = new { } });
        Part(pages, "pages", "pagesMetadata/1.0.0", new { pageOrder = new[] { "FixturePage" }, activePageName = "FixturePage" });
        Part(page, "page", "page/2.0.0", new { name = "FixturePage", displayName = "Fixture", displayOption = "FitToPage", height = 720, width = 1280 });
        File.WriteAllText(PathName,
            """{"version":"1.0","artifacts":[{"report":{"path":"Fixture.Report"}}],"settings":{"enableAutoRecovery":false}}""");
    }

    static void Part(string folder, string name, string schema, object body)
    {
        var part = JsonSerializer.SerializeToNode(body)!;
        part["$schema"] = $"https://developer.microsoft.com/json-schemas/fabric/item/report/definition/{schema}/schema.json";
        File.WriteAllText(Path.Combine(folder, name + ".json"), part.ToJsonString());
    }

    public string Write(JsonObject definition, int? level)
    {
        var db = TOM.JsonSerializer.DeserializeDatabase(definition.ToJsonString(), null, AS.CompatibilityMode.PowerBI);
        if (level != null)
        {
            if (level < db.CompatibilityLevel)
                throw new InvalidDataException("Newer compatibility level requires a fresh Desktop fixture.");
            db.CompatibilityLevel = level.Value;
        }
        string generation = Guid.NewGuid().ToString("N");
        db.Model.Annotations.Add(new TOM.Annotation { Name = Generation, Value = generation });
        // Replace the entire definition so removed tables and roles cannot survive a reload.
        var next = Path.Combine(root, "next");
        TOM.TmdlSerializer.SerializeDatabaseToFolder(db, next);
        var current = Path.Combine(Model, "definition");
        if (level != null) Directory.Delete(current, true);
        Directory.Move(next, current);
        return generation;
    }

    // A saved edit is no longer dirty in Bridge. Don't overwrite or remove it either.
    public string Fingerprint()
    {
        using var hash = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        void Visit(string path)
        {
            var attributes = File.GetAttributes(path);
            if (attributes.HasFlag(FileAttributes.ReparsePoint))
                throw new InvalidDataException("Unexpected link in Desktop fixture.");
            hash.AppendData(Encoding.UTF8.GetBytes(Path.GetRelativePath(root, path) + "\0"));
            if (attributes.HasFlag(FileAttributes.Directory))
                foreach (string entry in Directory.EnumerateFileSystemEntries(path).Order(StringComparer.Ordinal)) Visit(entry);
            else
            {
                using var file = File.OpenRead(path);
                hash.AppendData(SHA256.HashData(file));
            }
        }
        Visit(root);
        if (File.ReadAllText(Path.Combine(root, ".owner")) != intent.Owner.ToString("N"))
            throw new InvalidDataException("Desktop fixture directory owner mismatch.");
        return Convert.ToHexString(hash.GetHashAndReset());
    }

    public void Verify(string fingerprint)
    {
        if (Fingerprint() != fingerprint)
            throw new InvalidDataException("Desktop fixture files changed. Refusing to overwrite or delete them.");
    }

    public void Delete(string? fingerprint)
    {
        if (!Directory.Exists(root)) return;
        if (fingerprint == null) Fingerprint();
        else Verify(fingerprint);
        Directory.Delete(root, true);
    }
}
