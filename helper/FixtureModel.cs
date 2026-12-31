using System.Text.Json.Nodes;
using AS = Microsoft.AnalysisServices;
using TOM = Microsoft.AnalysisServices.Tabular;

record GeneratedMeasure(string Table, string Name, string Expression, string? Description,
    string? DisplayFolder, string? FormatString, bool IsHidden, string[] Perspectives);

static class FixtureModel
{
    public const string Marker = "DaxwrightFixtureOwner";

    public static void Compose(TOM.Model model, GeneratedMeasure[] measures)
    {
        foreach (var item in measures)
        {
            var table = model.Tables[item.Table];
            var measure = new TOM.Measure {
                Name = item.Name, Expression = item.Expression, Description = item.Description,
                DisplayFolder = item.DisplayFolder, FormatString = item.FormatString, IsHidden = item.IsHidden
            };
            table.Measures.Add(measure);
            foreach (var name in item.Perspectives)
            {
                var members = model.Perspectives[name].PerspectiveTables[item.Table];
                if (!members.IncludeAll)
                    members.PerspectiveMeasures.Add(new TOM.PerspectiveMeasure { Measure = measure });
            }
        }
    }

    public static void Ready(TOM.Model model, JsonObject definition)
    {
        foreach (var source in Items(definition["model"]!, "tables"))
        {
            string name = source["name"]!.ToString();
            var table = model.Tables.Find(name) ?? throw new InvalidDataException($"{name}: missing table.");
            if (table.Partitions.Count != 1 || table.Partitions[0].State != TOM.ObjectState.Ready ||
                table.Partitions[0].Source is not (TOM.CalculatedPartitionSource or TOM.CalculationGroupSource))
                throw new InvalidDataException($"{name}: expected one ready calculated partition; found " +
                    string.Join(", ", table.Partitions.Select(p => $"{p.SourceType}/{p.State}")));
            foreach (var col in Items(source, "columns"))
            {
                string field = col["name"]!.ToString();
                var loaded = table.Columns.Find(field);
                if (loaded?.State != TOM.ObjectState.Ready)
                    throw new InvalidDataException($"{name}[{field}]: missing or not ready.");
            }
            foreach (var measure in Items(source, "measures"))
            {
                string field = measure["name"]!.ToString();
                if (table.Measures.Find(field)?.State != TOM.ObjectState.Ready)
                    throw new InvalidDataException($"{name}[{field}]: measure missing or not ready.");
            }
        }
        foreach (var role in model.Roles)
            if (role.Members.Count != 0) throw new InvalidDataException($"{role.Name}: unexpected role members.");
    }

    static IEnumerable<JsonObject> Items(JsonNode parent, string field) =>
        parent[field]?.AsArray().Select(item => item!.AsObject()) ?? [];

    // TOM validates the complete definition and resolves references. Change the
    // serialized graph, not collections of live objects: replacing a referenced
    // DataColumn in place can also delete its relationships and hierarchies.
    public static JsonObject Generate(TOM.Database database, Input[] inputs, string name, string owner)
    {
        var db = JsonNode.Parse(TOM.JsonSerializer.SerializeDatabase(database))!.AsObject();
        var model = db["model"]?.AsObject() ?? throw new InvalidDataException("Missing model.");
        db.Remove("id");
        db["name"] = name;
        var pending = inputs.ToDictionary(t => t.Name);
        var defaultMode = model["defaultMode"]?.ToString();
        foreach (var expression in Items(model, "expressions"))
            if (expression["kind"]?.ToString() != "m")
                throw new InvalidDataException($"{expression["name"]}: unsupported expression kind.");
        foreach (var key in new[] { "expressions", "dataSources", "queryGroups", "defaultMode",
                                    "directLakeBehavior", "defaultDataSource", "dataSourceVariables" })
            model.Remove(key);
        foreach (var role in Items(model, "roles"))
            role.Remove("members");
        foreach (var table in Items(model, "tables"))
        {
            string label = table["name"]!.ToString();
            var partitions = Items(table, "partitions").ToArray();
            var sources = partitions.Select(p => p["source"]?["type"]?.ToString()).ToArray();
            bool group = table["calculationGroup"] != null;
            if (group || sources.Contains("calculated"))
            {
                if (sources.Length != 1 || sources[0] != (group ? "calculationGroup" : "calculated")
                    || table["refreshPolicy"] != null)
                    throw new InvalidDataException($"{label}: mixed or missing calculated partitions.");
                var partition = table["partitions"]![0]!.AsObject();
                partition["mode"] = "import";
                partition.Remove("queryGroup");
                continue;
            }
            if (sources.Length == 0 || sources.Any(s => s is not ("m" or "entity" or "query" or "policyRange")))
                throw new InvalidDataException($"{label}: missing or unsupported source partition.");
            foreach (var partition in partitions)
            {
                var mode = partition["mode"]?.ToString();
                if (mode is null or "default") mode = defaultMode;
                if (partition["source"]!["type"]!.ToString() == "entity" && mode != "directLake")
                    throw new InvalidDataException($"{label}/{partition["name"]}: remote entity is not Direct Lake.");
            }
            if (sources.Distinct().Count() > 1 && sources.Any(s => s is not ("m" or "policyRange")))
                throw new InvalidDataException($"{label}: mixed source families.");
            Input? input;
            if (Items(table, "columns").All(c => c["type"]?.ToString() == "calculated"))
            {
                // A measure table has no fixture input, but DATATABLE needs a column.
                var names = Items(table, "columns").Concat(Items(model, "tables").SelectMany(t => Items(t, "measures")))
                    .Select(c => c["name"]!.ToString()).ToHashSet(StringComparer.OrdinalIgnoreCase);
                string field = "DaxwrightEmpty";
                while (names.Contains(field)) field += "_";
                (table["columns"] ??= new JsonArray()).AsArray().Add(new JsonObject
                {
                    ["name"] = field, ["dataType"] = "int64", ["isHidden"] = true
                });
                input = new(label, [new(field, "integer")], []);
            }
            else if (!pending.Remove(label, out input))
                throw new InvalidDataException($"{label}: missing physical input.");
            table.Remove("refreshPolicy");
            table.Remove("sourceLineageTag");
            int physical = 0;
            foreach (var column in Items(table, "columns"))
            {
                if (column["type"]?.ToString() == "calculated") continue;
                string field = column["name"]!.ToString();
                int i = Array.FindIndex(input.Columns, c => c.Name == field);
                if (column["type"]?.ToString() is not (null or "data") || i < 0 ||
                    column["dataType"]?.ToString() != Constants.Type(input.Columns[i].Type).Tom)
                    throw new InvalidDataException($"{label}[{field}]: missing or incompatible physical column.");
                column["type"] = "calculatedTableColumn";
                column["sourceColumn"] = $"[C{i}]";
                column.Remove("sourceLineageTag");
                column.Remove("sourceProviderType");
                physical++;
            }
            if (physical != input.Columns.Length)
                throw new InvalidDataException($"{label}: input header differs from TOM.");
            table["partitions"] = new JsonArray(new JsonObject
            {
                ["name"] = label, ["mode"] = "import",
                ["source"] = new JsonObject { ["type"] = "calculated", ["expression"] = Constants.Table(input) }
            });
        }
        if (pending.Count != 0)
            throw new InvalidDataException($"{pending.Keys.First()}: not a physical table in TOM.");
        CheckDisconnected(db, name);
        var annotations = (model["annotations"] ??= new JsonArray()).AsArray();
        foreach (var reserved in new[] { Marker, Import.Kind })
            if (Items(model, "annotations").Any(a => string.Equals(a["name"]?.ToString(), reserved, StringComparison.OrdinalIgnoreCase)))
                throw new InvalidDataException($"Model already has a {reserved} annotation.");
        annotations.Add(new JsonObject { ["name"] = Marker, ["value"] = owner });
        // Require a complete, bindable TOM model after all deletions.
        var copy = TOM.JsonSerializer.DeserializeDatabase(db.ToJsonString(), null, AS.CompatibilityMode.PowerBI);
        if (copy.Model.DataSources.Count != 0 || copy.Model.Expressions.Count != 0)
            throw new InvalidDataException("Model: surviving external source or named expression.");
        foreach (var table in copy.Model.Tables)
            if (table.Partitions.Count != 1 || table.Partitions[0].Mode != TOM.ModeType.Import ||
                table.Partitions[0].Source is not (TOM.CalculatedPartitionSource or TOM.CalculationGroupSource))
                throw new InvalidDataException($"{table.Name}: surviving physical partition.");
        return db;
    }

    static void CheckDisconnected(JsonNode node, string path)
    {
        if (node is JsonArray list)
        {
            foreach (var item in list) if (item != null) CheckDisconnected(item, path);
        }
        if (node is not JsonObject obj) return;
        if (obj["name"] is { } name) path += "/" + name;
        foreach (var (key, value) in obj)
        {
            if (key is "dataSource" or "dataSources" or "dataSourceId" or "connectionString" or
                "expressionSource" or "refreshPolicy" or "queryGroup" or
                "alternateOf" or "binding" or "sourceLineageTag" or "parameterValues" or
                "credential" or "members" or "sourceExpression" or "mAttributes" or "expressionContext" ||
                (key == "source" && value?["type"]?.ToString() is not ("calculated" or "calculationGroup")))
                throw new InvalidDataException($"{path}: cannot disconnect {key}.");
            if (value != null) CheckDisconnected(value, path);
        }
    }
}
