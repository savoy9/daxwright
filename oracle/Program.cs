// Loads TMDL with Microsoft's TOM library and writes what TOM read as plain JSON facts:
// object key -> field -> value. Uses only TOM's documented public API.
//
// usage: TmdlOracle <input> <output> [--digest]
//   <input>   folder with one folder per model, or a JSON file that maps case names to the text of a table file
//   <output>  JSON file for all results, or a folder that gets one JSON file per model
//   --digest  replace long values with their length and SHA-256, for models whose text we don't commit
using System.Security.Cryptography;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using Microsoft.AnalysisServices.Tabular;
using Microsoft.AnalysisServices.Tabular.Tmdl;

var (input, output, digest) = (args[0], args[1], args.Contains("--digest"));
var options = new JsonSerializerOptions { WriteIndented = true, IndentSize = 1, NewLine = "\n", Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };
void Write(string path, object value) => File.WriteAllText(path, System.Text.Json.JsonSerializer.Serialize(value, options) + "\n");

var results = new SortedDictionary<string, object>(StringComparer.Ordinal);
if (input.EndsWith(".json"))
{
    var folder = Directory.CreateTempSubdirectory("tmdl-oracle").FullName;
    File.WriteAllText(Path.Combine(folder, "database.tmdl"), "database Cases\n\tcompatibilityLevel: 1702\n");
    File.WriteAllText(Path.Combine(folder, "model.tmdl"), "model Model\n\tculture: en-US\n");
    foreach (var (id, text) in System.Text.Json.JsonSerializer.Deserialize<Dictionary<string, string>>(File.ReadAllText(input)))
    {
        File.WriteAllText(Path.Combine(folder, "case.tmdl"), text);
        results[id] = Load(id, folder);
    }
    Directory.Delete(folder, true);
}
else
{
    foreach (var folder in Directory.GetDirectories(input)) results[Path.GetFileName(folder)] = Load(Path.GetFileName(folder), folder);
}

if (output.EndsWith(".json")) Write(output, results);
else
{
    Directory.CreateDirectory(output);
    foreach (var (id, result) in results) Write(Path.Combine(output, id + ".json"), result);
}

object Load(string id, string folder)
{
    var result = new SortedDictionary<string, object>(StringComparer.Ordinal);
    Model model;
    try
    {
        model = TmdlSerializer.DeserializeDatabaseFromFolder(folder).Model;
    }
    catch (Exception e)
    {
        result["ok"] = false;
        result["error"] = e.GetType().Name;
        if (e is TmdlFormatException f) { result["document"] = f.Document; result["line"] = f.Line; }
        if (e is TmdlSerializationException s) { result["document"] = s.Document; result["line"] = s.Line; }
        Console.WriteLine($"{id}: {e.Message.ReplaceLineEndings(" ")}");
        return result;
    }
    result["facts"] = new Facts(digest).Of(model);
    result["model"] = new Facts(digest).ModelFields(model);
    result["ok"] = true;
    return result;
}

class Facts(bool digest)
{
    readonly SortedDictionary<string, SortedDictionary<string, string>> facts = new(StringComparer.Ordinal);

    void Add(string key, params (string, object)[] fields)
    {
        var d = facts[key] = new(StringComparer.Ordinal);
        foreach (var (name, value) in fields)
        {
            var s = value switch
            {
                null => "",
                bool b => b ? "true" : "",
                Enum e => char.ToLowerInvariant(e.ToString()[0]) + e.ToString()[1..],
                _ => value.ToString().Replace("\r\n", "\n"),
            };
            if (s != "") d[name] = digest && Encoding.UTF8.GetByteCount(s) > 80 ? Digest(s) : s;
        }
    }

    static string Digest(string s)
    {
        var bytes = Encoding.UTF8.GetBytes(s);
        return $"sha256:{bytes.Length}:{Convert.ToHexStringLower(SHA256.HashData(bytes))}";
    }

    void Annotations(string key, IEnumerable<Annotation> annotations)
    {
        foreach (var a in annotations) Add($"annotation|{key}|{a.Name}", ("value", a.Value));
    }

    // Additional facts for daxwright-model. Omit common defaults so that the public fixtures stay small.
    public object ModelFields(Model m)
    {
        Add("model", ("name", m.Name), ("culture", m.Culture), ("defaultMode", m.DefaultMode));
        foreach (var t in m.Tables)
        {
            string Names(Func<Column, bool> filter) => string.Join("|", t.Columns.Where(c => c.Type != ColumnType.RowNumber && filter(c))
                .Select(c => c.Name).Order(StringComparer.Ordinal));
            Add($"table|{t.Name}", ("isPrivate", t.IsPrivate), ("defaultDetailRows", t.DefaultDetailRowsDefinition?.Expression),
                ("keys", Names(c => c.IsKey)), ("calculatedTableColumns", Names(c => c.Type == ColumnType.CalculatedTableColumn)));
            foreach (var x in t.Measures)
                Add($"measure|{t.Name}|{x.Name}", ("kpiTrend", x.KPI?.TrendExpression),
                    ("dataType", x.DataType is DataType.Automatic or DataType.Unknown ? null : x.DataType));
            foreach (var h in t.Hierarchies)
                Add($"hierarchy|{t.Name}|{h.Name}", ("isHidden", h.IsHidden));
            foreach (var p in t.Partitions.Where(p => p.SourceType != PartitionSourceType.CalculationGroup))
                Add($"partition|{t.Name}|{p.Name}", ("kind", p.SourceType == PartitionSourceType.M ? null : p.SourceType),
                    ("mode", p.Mode == ModeType.Import ? null : p.Mode), ("coverage", p.DataCoverageDefinition?.Expression));
            if (t.CalculationGroup is { } g)
            {
                Add($"calculationGroup|{t.Name}", ("precedence", g.Precedence),
                    ("noSelection", g.NoSelectionExpression?.Expression), ("noSelectionFormat", g.NoSelectionExpression?.FormatStringDefinition?.Expression),
                    ("multipleOrEmpty", g.MultipleOrEmptySelectionExpression?.Expression),
                    ("multipleOrEmptyFormat", g.MultipleOrEmptySelectionExpression?.FormatStringDefinition?.Expression));
                foreach (var i in g.CalculationItems)
                    Add($"calcItem|{t.Name}|{i.Name}", ("ordinal", i.Ordinal));
            }
        }
        foreach (var r in m.Relationships.OfType<SingleColumnRelationship>())
            Add($"relationship|{r.Name}", ("fromCardinality", r.FromCardinality == RelationshipEndCardinality.Many ? null : r.FromCardinality),
                ("toCardinality", r.ToCardinality == RelationshipEndCardinality.One ? null : r.ToCardinality),
                ("automatic", r.CrossFilteringBehavior == CrossFilteringBehavior.Automatic),
                ("security", r.SecurityFilteringBehavior == SecurityFilteringBehavior.OneDirection ? null : r.SecurityFilteringBehavior),
                ("dateOnly", r.JoinOnDateBehavior == DateTimeRelationshipBehavior.DatePartOnly));
        foreach (var f in m.Functions) Add($"function|{f.Name}", ("isHidden", f.IsHidden));
        foreach (var r in m.Roles)
        {
            Add($"role|{r.Name}", ("permission", r.ModelPermission));
            foreach (var p in r.TablePermissions)
            {
                Add($"tablePermission|{r.Name}|{p.Table?.Name}", ("metadata", p.MetadataPermission));
                foreach (var c in p.ColumnPermissions)
                    Add($"columnPermission|{r.Name}|{p.Table?.Name}|{c.Column?.Name}", ("metadata", c.MetadataPermission));
            }
        }
        return facts.Where(kv => kv.Value.Count != 0).ToDictionary();
    }

    public object Of(Model m)
    {
        Annotations("model", m.Annotations);
        Add("order|tables", ("value", string.Join("|", m.Tables.Select(t => t.Name))));
        foreach (var t in m.Tables) Table(t);
        foreach (var r in m.Relationships.OfType<SingleColumnRelationship>())
            Add($"relationship|{r.Name}", ("from", r.FromTable?.Name + "|" + r.FromColumn?.Name), ("to", r.ToTable?.Name + "|" + r.ToColumn?.Name),
                ("inactive", !r.IsActive), ("bothDirections", r.CrossFilteringBehavior == CrossFilteringBehavior.BothDirections));
        foreach (var e in m.Expressions) Add($"expression|{e.Name}", ("expression", e.Expression), ("description", e.Description));
        foreach (var f in m.Functions) Add($"function|{f.Name}", ("expression", f.Expression), ("description", f.Description));
        foreach (var r in m.Roles)
        {
            Add($"role|{r.Name}");
            foreach (var p in r.TablePermissions) Add($"tablePermission|{r.Name}|{p.Table?.Name}", ("expression", p.FilterExpression));
        }
        foreach (var c in m.Cultures)
        {
            var captions = c.ObjectTranslations.Count(x => x.Property == TranslatedProperty.Caption);
            Add($"culture|{c.Name}", ("translations", captions > 0 ? captions : null));
        }
        foreach (var p in m.Perspectives)
            Add($"perspective|{p.Name}", ("tables", string.Join("|", p.PerspectiveTables.Select(t => t.Name).Order(StringComparer.Ordinal))));
        return facts;
    }

    void Table(Table t)
    {
        Add($"table|{t.Name}", ("description", t.Description), ("isHidden", t.IsHidden));
        Annotations($"table|{t.Name}", t.Annotations);
        foreach (var c in t.Columns.Where(c => c.Type != ColumnType.RowNumber))
        {
            var key = $"column|{t.Name}|{c.Name}";
            Add(key, ("description", c.Description), ("isHidden", c.IsHidden), ("formatString", c.FormatString), ("displayFolder", c.DisplayFolder),
                ("expression", (c as CalculatedColumn)?.Expression),
                ("sourceColumn", (c as DataColumn)?.SourceColumn ?? (c as CalculatedTableColumn)?.SourceColumn),
                ("sortByColumn", c.SortByColumn?.Name), ("dataType", c.DataType is DataType.Automatic or DataType.Unknown ? null : c.DataType));
            Annotations(key, c.Annotations);
        }
        foreach (var x in t.Measures)
        {
            var key = $"measure|{t.Name}|{x.Name}";
            Add(key, ("description", x.Description), ("isHidden", x.IsHidden), ("formatString", x.FormatString), ("displayFolder", x.DisplayFolder),
                ("expression", x.Expression), ("formatStringDefinition", x.FormatStringDefinition?.Expression),
                ("detailRowsDefinition", x.DetailRowsDefinition?.Expression), ("kpiTarget", x.KPI?.TargetExpression), ("kpiStatus", x.KPI?.StatusExpression));
            Annotations(key, x.Annotations);
        }
        foreach (var h in t.Hierarchies)
            Add($"hierarchy|{t.Name}|{h.Name}", ("levels", string.Join("|", h.Levels.OrderBy(l => l.Ordinal).Select(l => l.Name + "=" + l.Column?.Name))));
        foreach (var p in t.Partitions.Where(p => p.SourceType != PartitionSourceType.CalculationGroup))
            Add($"partition|{t.Name}|{p.Name}", ("expression", (p.Source as MPartitionSource)?.Expression ?? (p.Source as CalculatedPartitionSource)?.Expression));
        foreach (var i in t.CalculationGroup?.CalculationItems ?? Enumerable.Empty<CalculationItem>())
            Add($"calcItem|{t.Name}|{i.Name}", ("expression", i.Expression), ("description", i.Description), ("formatStringDefinition", i.FormatStringDefinition?.Expression));
        foreach (var c in t.Calendars) Add($"calendar|{t.Name}|{c.Name}");
    }
}
