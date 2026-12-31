using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;
using TOM = Microsoft.AnalysisServices.Tabular;
using static System.FormattableString;

record Recipe(string Name, [property: JsonRequired] uint Seed, RecipeTable[] Tables, Link[]? Relationships);
record RecipeTable(string Name, int Rows, RecipeColumn[] Columns, Calculation[]? Measures);
record Calculation(string Name, string Expression);
record Link(string FromTable, string FromColumn, string ToTable);
record Plant(int Row, [property: JsonRequired] string? Value);
record RecipeColumn(string Name, string Type, string? Min, int? Count, string[]? Values,
                    int? BlankEvery, int? HotEvery, Plant[]? Set);
record Readback(string Dax, List<object> Expected);

sealed partial class Import
{
    public const string Version = "1";
    public const string Fingerprint = "DaxwrightRecipe";
    public const string Kind = "DaxwrightKept";
    public const string Prefix = "Daxwright_Kept_";
    public readonly JsonObject Database;
    public readonly string Key;
    public readonly string Digest;
    public readonly List<Readback> Checks = [];
    static readonly CultureInfo Culture = CultureInfo.InvariantCulture;

    public static bool IsKey(string key) => key != null && Regex.IsMatch(key, @"\A[a-z][a-z0-9_-]{0,47}\z");
    public static string KeyOf(string key) => IsKey(key) ? key :
        throw new InvalidDataException("Expected a lowercase fixture key (letters, digits, _ or -, starting with a letter, up to 48 characters).");

    static string Identifier(string name) =>
        name != null && Regex.IsMatch(name, @"\A[\p{L}_][\p{L}\p{Nd}_ ]{0,99}\z") && !name.EndsWith(' ') ? name :
        throw new InvalidDataException("Expected a model name with letters, digits, spaces or underscores.");

    public Import(string text)
    {
        using var document = JsonDocument.Parse(text);
        if (document.RootElement.ValueKind != JsonValueKind.Object)
            throw new InvalidDataException("Expected a recipe object.");
        if (document.RootElement.TryGetProperty("partial", out _))
            throw new InvalidDataException("Kept recipes define their own schema. Use partial only in --fixtures with a TMDL model.");
        var options = new JsonSerializerOptions {
            PropertyNamingPolicy = JsonNamingPolicy.CamelCase, UnmappedMemberHandling = JsonUnmappedMemberHandling.Disallow
        };
        object spec;
        object[] tables, relationships;
        if (document.RootElement.TryGetProperty("shape", out _))
        {
            var shape = document.RootElement.Deserialize<ShapeRecipe>(options)!;
            spec = shape;
            Key = KeyOf(shape.Name);
            (tables, relationships) = Shape(shape);
        }
        else
        {
            var recipe = document.RootElement.Deserialize<Recipe>(options) ?? throw new InvalidDataException("Missing recipe.");
            spec = recipe;
            Key = KeyOf(recipe.Name);
            if (recipe.Tables is not { Length: > 0 and <= 32 })
                throw new InvalidDataException("Supply 1 to 32 tables.");
            tables = recipe.Tables.Select(t => Table(t, recipe.Seed)).ToArray();
            relationships = (recipe.Relationships ?? []).Select((r, i) => new {
                name = $"Link{i}", fromTable = Identifier(r.FromTable), fromColumn = Identifier(r.FromColumn),
                toTable = Identifier(r.ToTable), toColumn = "RowId"
            }).ToArray();
        }
        Database = JsonSerializer.SerializeToNode(new {
            name = Prefix + Key, compatibilityLevel = 1702, model = new { culture = "en-US", tables, relationships }
        })!.AsObject();
        var model = Bind().Model;
        foreach (var link in model.Relationships.Cast<TOM.SingleColumnRelationship>())
            if (link.FromColumn.DataType != link.ToColumn.DataType)
                throw new InvalidDataException("Relationship key types must match.");
        // Include both inputs and emitted model, never the random owner or service ID.
        Digest = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(
            Version + "\n" + JsonSerializer.Serialize(spec) + "\n" + Database.ToJsonString())));
    }

    public TOM.Database Bind() => TOM.JsonSerializer.DeserializeDatabase(Database.ToJsonString(),
        null, Microsoft.AnalysisServices.CompatibilityMode.PowerBI);

    public bool Matches(TOM.Model model, bool ready = true)
    {
        var expected = Bind().Model;
        if (model.Database.CompatibilityLevel != expected.Database.CompatibilityLevel || model.Culture != expected.Culture ||
            model.DataSources.Count != 0 || model.Expressions.Count != 0 || model.Roles.Count != 0 ||
            model.Tables.Count != expected.Tables.Count ||
            model.Relationships.Count != expected.Relationships.Count) return false;
        foreach (var table in expected.Tables)
        {
            var loaded = model.Tables.Find(table.Name);
            if (loaded == null || loaded.IsHidden != table.IsHidden || loaded.DefaultDetailRowsDefinition != null ||
                loaded.Partitions.Count != 1 || ready && loaded.Partitions[0].State != TOM.ObjectState.Ready ||
                loaded.Partitions[0].Mode != TOM.ModeType.Import || loaded.Partitions[0].Source is not TOM.MPartitionSource m ||
                m.Expression != ((TOM.MPartitionSource)table.Partitions[0].Source).Expression ||
                loaded.Measures.Count != table.Measures.Count ||
                loaded.Columns.Count(c => c.Type != TOM.ColumnType.RowNumber) != table.Columns.Count)
                return false;
            foreach (var column in table.Columns.Cast<TOM.DataColumn>())
                if (loaded.Columns.Find(column.Name) is not TOM.DataColumn data || ready && data.State != TOM.ObjectState.Ready ||
                    data.IsHidden != column.IsHidden || data.IsKey != column.IsKey || data.IsUnique != column.IsUnique ||
                    data.RelatedColumnDetails?.GroupByColumns.Count > 0 ||
                    data.DataType != column.DataType || data.SourceColumn != column.SourceColumn) return false;
            foreach (var measure in table.Measures)
                if (loaded.Measures.Find(measure.Name) is not { } actual || ready && actual.State != TOM.ObjectState.Ready ||
                    actual.IsHidden != measure.IsHidden || actual.DetailRowsDefinition != null ||
                    actual.Expression.ReplaceLineEndings() != measure.Expression.ReplaceLineEndings()) return false;
        }
        return expected.Relationships.Cast<TOM.SingleColumnRelationship>().All(link =>
            model.Relationships.Find(link.Name) is TOM.SingleColumnRelationship actual && actual.IsActive == link.IsActive &&
            actual.FromColumn.Name == link.FromColumn.Name && actual.FromTable.Name == link.FromTable.Name &&
            actual.ToTable.Name == link.ToTable.Name && actual.ToColumn.Name == link.ToColumn.Name &&
            actual.CrossFilteringBehavior == link.CrossFilteringBehavior && actual.FromCardinality == link.FromCardinality &&
            actual.ToCardinality == link.ToCardinality);
    }

    object Table(RecipeTable t, uint seed)
    {
        var name = Identifier(t.Name);
        if (t.Rows is < 1 or > 100_000_000 || t.Columns is not { Length: <= 64 })
            throw new InvalidDataException($"{name}: expected 1 to 100 million rows and at most 64 columns.");
        var columns = new List<object> { new { name = "RowId", dataType = "int64", sourceColumn = "C0" } };
        var types = new List<string> { "C0=Int64.Type" };
        var cells = new List<string> { "i" };
        var expressions = new List<string> { $"COUNTROWS('{name}')", $"DISTINCTCOUNT('{name}'[RowId])", $"SUM('{name}'[RowId])" };
        var expected = new List<object> { Integer(t.Rows), Integer(t.Rows), Integer((long)t.Rows * (t.Rows + 1) / 2) };
        foreach (var column in t.Columns)
        {
            int n = columns.Count;
            var field = Identifier(column.Name);
            var rule = new Rule(column, seed, n, t.Rows);
            columns.Add(new { name = field, dataType = Constants.Type(column.Type).Tom, sourceColumn = $"C{n}" });
            types.Add($"C{n}={rule.Type}");
            cells.Add(rule.Expression);
            if (column.Count is int count && column.BlankEvery == null && column.HotEvery == null &&
                column.Set is null or [] && t.Rows >= count)
            {
                expressions.Add($"DISTINCTCOUNT('{name}'[{field}])");
                expected.Add(Integer(count));
                // Complete cycles are permutations; no need to generate rows locally.
                if (t.Rows % count == 0 && column.Type is "integer" or "currency")
                {
                    decimal sum = (decimal.Parse(column.Min!, Culture) + (count - 1) / 2m) * t.Rows;
                    if (sum is > long.MinValue and < long.MaxValue)
                    {
                        expressions.Add($"SUM('{name}'[{field}])");
                        expected.Add(new { kind = column.Type, value = ((long)sum).ToString(Culture) });
                    }
                }
            }
            foreach (var (row, value) in rule.Samples)
            {
                expressions.Add($"CALCULATE(SELECTEDVALUE('{name}'[{field}]),'{name}'[RowId]={row})");
                expected.Add(value);
            }
        }
        return ImportTable(name, t.Rows, columns, types, cells, expressions, expected, t.Measures);
    }

    object ImportTable(string name, int rows, List<object> columns, List<string> types, List<string> cells,
                       List<string> expressions, List<object> expected, Calculation[]? measures)
    {
        if (expected.Count > 512) throw new InvalidDataException($"{name}: too many sample checks.");
        string dax = "EVALUATE ROW(" + string.Join(",", expressions.Select((e, i) => $"\"v{i}\",{e}")) + ")";
        Checks.Add(new Readback(dax, expected));
        string expression = Invariant($"#table(type table [{string.Join(",", types)}], List.Transform({{1..{rows}}}, (i) => {{{string.Join(",", cells)}}}))");
        return new {
            name, columns,
            measures = (measures ?? []).Select(m => new { name = Identifier(m.Name), expression =
                !string.IsNullOrWhiteSpace(m.Expression) ? m.Expression : throw new InvalidDataException("Empty measure.") }),
            partitions = new[] { new { name, mode = "import", source = new { type = "m", expression } } }
        };
    }

    static object Integer(long n) => new { kind = "integer", value = n.ToString(Culture) };

    static (string Expression, int Stride, long Offset) Bucket(int count, uint seed, int index, bool rotate = false)
    {
        // A coprime stride visits every bucket once per cycle. Keep all arithmetic below 2^53.
        int stride = 7919 + 2 * index;
        while (System.Numerics.BigInteger.GreatestCommonDivisor(stride, count) != 1) stride += 2;
        long offset = seed + 104729L * index;
        // Different streams shouldn't lock equal-cardinality columns into the same pairs on every cycle.
        string shift = rotate ? Invariant($"+Number.IntegerDivide(i-1,{count})*{index}") : "";
        return (Invariant($"Number.Mod(i*{stride}+{offset}{shift},{count})"), stride, offset);
    }

    sealed class Rule
    {
        public readonly string Type;
        public readonly string Expression;
        public readonly Dictionary<int, object> Samples = [];
        static string Text(string value)
        {
            if (string.IsNullOrEmpty(value) || value.Any(char.IsControl) || value.Length > 32766)
                throw new InvalidDataException("Expected nonempty text without control characters.");
            return "\"" + value.Replace("#", "#(#)").Replace("\"", "\"\"") + "\"";
        }

        static long Number(string? text) =>
            long.TryParse(text, NumberStyles.AllowLeadingSign, Culture, out var n) && Math.Abs((decimal)n) <= 1_000_000_000_000L
                ? n : throw new InvalidDataException("Expected integer or currency units within +/-10^12.");

        static DateOnly Date(string? text) =>
            DateOnly.TryParseExact(text, "yyyy-MM-dd", Culture, DateTimeStyles.None, out var date) && date.Year >= 1900
                ? date : throw new InvalidDataException("Expected yyyy-MM-dd in years 1900-9999.");

        public Rule(RecipeColumn c, uint seed, int index, int rows)
        {
            int count = c.Values?.Length ?? c.Count ?? 0;
            if (count is < 1 or > 100_000_000 || c.BlankEvery is < 1 || c.HotEvery is < 1 ||
                (c.Type == "string" ? c.Values == null || c.Count != null || c.Min != null : c.Values != null || c.Min == null))
                throw new InvalidDataException($"{c.Name}: use values for text, min and count for ranges, positive intervals.");
            Type = c.Type switch {
                "string" => "text", "integer" => "Int64.Type", "currency" => "Currency.Type", "dateTime" => "date",
                _ => throw new InvalidDataException($"{c.Name}: expected string, integer, currency or dateTime.")
            };
            var (bucket, stride, offset) = Bucket(count, seed, index);
            if (c.HotEvery is int hot) bucket = $"(if Number.Mod(i,{hot})=0 then 0 else {bucket})";
            string Literal(string? value, string delta) => c.Type switch {
                "string" => Text(value!),
                "integer" => Invariant($"({Number(value)}+{delta})"),
                "currency" => Invariant($"Currency.From(({Number(value)}+{delta})/10000)"),
                _ => Invariant($"Date.AddDays(#date({Date(value).Year},{Date(value).Month},{Date(value).Day}),{delta})")
            };
            if (c.Type == "dateTime" && Date(c.Min).DayNumber + count - 1 > DateOnly.MaxValue.DayNumber)
                throw new InvalidDataException($"{c.Name}: date range overflow.");
            string cell = c.Values != null ? $"{{{string.Join(",", c.Values.Select(Text))}}}{{{bucket}}}" : Literal(c.Min, bucket);
            if (c.BlankEvery is int blank) cell = $"if Number.Mod(i,{blank})=0 then null else {cell}";
            var plants = new Dictionary<int, string?>();
            foreach (var plant in c.Set ?? [])
            {
                if (plant.Row < 1 || plant.Row > rows || !plants.TryAdd(plant.Row, plant.Value))
                    throw new InvalidDataException($"{c.Name}: invalid or duplicate planted row.");
                cell = $"if i={plant.Row} then {(plant.Value == null ? "null" : Literal(plant.Value, "0"))} else {cell}";
            }
            Expression = cell;
            foreach (int row in plants.Keys.Append(1).Append(rows).Append(c.BlankEvery ?? 1).Append(c.HotEvery ?? 1).Where(i => i <= rows))
            {
                int delta = row % c.HotEvery == 0 ? 0 : (int)((row * (long)stride + offset) % count);
                if (!plants.TryGetValue(row, out var value))
                    value = row % c.BlankEvery == 0 ? null : c.Type switch {
                        "string" => c.Values![delta],
                        "dateTime" => Date(c.Min).AddDays(delta).ToString("yyyy-MM-dd", Culture),
                        _ => (Number(c.Min) + delta).ToString(Culture)
                    };
                Samples[row] = value == null ? new { kind = "blank" } :
                    new { kind = c.Type, value = c.Type switch {
                        "dateTime" => value + "T00:00:00",
                        "integer" or "currency" => long.Parse(value, Culture).ToString(Culture),
                        _ => value
                    }};
            }
        }
    }
}
