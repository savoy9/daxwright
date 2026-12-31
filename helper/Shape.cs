using System.Text.Json.Serialization;
using static System.FormattableString;

record ShapeRecipe(int Shape, string Name, [property: JsonRequired] uint Seed, ShapeTable[] Tables,
                   ShapeRelationship[] Relationships);
record ShapeTable(string Name, int? Rows, ShapeColumn[] Columns);
record ShapeColumn(string Name, string? Type, int? Distinct, int? Stream, int? HotEvery);
record ShapeRelationship(string FromTable, string FromColumn, string ToTable, string ToColumn,
                         [property: JsonRequired] bool Active, [property: JsonRequired] bool BothDirections,
                         int? UnmatchedKeys);

sealed partial class Import
{
    // Unlike hand-written range recipes, a shape has no extra RowId or source expressions.
    (object[], object[]) Shape(ShapeRecipe recipe)
    {
        if (recipe.Shape != 1 || recipe.Tables is not { Length: > 0 and <= 32 } || recipe.Relationships == null)
            throw new InvalidDataException("Expected shape 1, 1 to 32 tables and a relationships array.");
        var fields = new Dictionary<(string, string), (int Rows, ShapeColumn Column)>();
        var names = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var t in recipe.Tables)
        {
            if (!names.Add(Identifier(t.Name)) || t.Rows is not (>= 1 and <= 100_000_000) ||
                t.Columns is not { Length: > 0 and <= 64 })
                throw new InvalidDataException($"{t.Name}: supply a unique name, 1 to 100 million rows and 1 to 64 columns.");
            var columns = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var c in t.Columns)
            {
                if (!columns.Add(Identifier(c.Name)) || c.Distinct is not > 0 || c.Distinct > t.Rows ||
                    c.Stream is not (>= 1 and <= 64) || c.HotEvery is < 1 || c.Type == null)
                    throw new InvalidDataException($"{t.Name}[{c.Name}]: supply a unique name, type, distinct (1 to rows), stream (1 to 64) and positive intervals.");
                fields.Add((t.Name, c.Name), (t.Rows.Value, c));
            }
        }
        var ranges = new Dictionary<(string, string), (int Low, int High)>();
        foreach (var r in recipe.Relationships)
            ranges[(r.ToTable, r.ToColumn)] = (0, 0);
        var relationships = recipe.Relationships.Select((r, i) => {
            var key = (r.FromTable, r.FromColumn);
            if (!fields.TryGetValue(key, out var from) || !fields.TryGetValue((r.ToTable, r.ToColumn), out var to) ||
                from.Column.Type != to.Column.Type || to.Column.Distinct != to.Rows)
                throw new InvalidDataException($"Link{i}: expected same-type keys and a unique target.");
            if (r.UnmatchedKeys is not int missing || missing < 0 || missing > from.Column.Distinct ||
                from.Column.Distinct - missing > to.Rows)
                throw new InvalidDataException($"Link{i}: supply unmatchedKeys between zero and the foreign distinct count, leaving at most one match per target key.");
            // Intersect offsets: all matched sets an upper bound, all unmatched a lower
            // bound, and a partial overlap fixes the offset exactly.
            int count = from.Column.Distinct!.Value;
            int offset = to.Rows - (count - missing);
            var (low, high) = ranges.GetValueOrDefault(key, (0, int.MaxValue));
            if (missing > 0) low = Math.Max(low, offset);
            if (missing < count) high = Math.Min(high, offset);
            if (low > high)
                throw new InvalidDataException($"Link{i}: conflicting key ranges for a shared column.");
            ranges[key] = (low, high);
            return new {
                name = $"Link{i}", fromTable = r.FromTable, fromColumn = r.FromColumn,
                toTable = r.ToTable, toColumn = r.ToColumn, isActive = r.Active,
                crossFilteringBehavior = r.BothDirections ? "bothDirections" : "oneDirection"
            };
        }).ToArray();

        // A shifted foreign key can cross the last representable day even when
        // each column fits by itself. Propagate seconds across the whole join group.
        int days = DateOnly.MaxValue.DayNumber - new DateOnly(2000, 1, 1).DayNumber + 1;
        var seconds = fields.Where(f => f.Value.Column.Type == "dateTime" &&
            ranges.GetValueOrDefault(f.Key).Low + f.Value.Column.Distinct > days).Select(f => f.Key).ToHashSet();
        var neighbors = recipe.Relationships.SelectMany(r => new[] {
            (From: (r.FromTable, r.FromColumn), To: (r.ToTable, r.ToColumn)),
            (From: (r.ToTable, r.ToColumn), To: (r.FromTable, r.FromColumn))
        }).ToLookup(edge => edge.From, edge => edge.To);
        var pending = new Queue<(string, string)>(seconds);
        while (pending.TryDequeue(out var key))
            foreach (var neighbor in neighbors[key])
                if (seconds.Add(neighbor)) pending.Enqueue(neighbor);

        object Table(ShapeTable t)
        {
            var columns = new List<object>();
            var types = new List<string>();
            var cells = new List<string>();
            var expressions = new List<string> { $"COUNTROWS('{t.Name}')" };
            var expected = new List<object> { Integer(t.Rows!.Value) };
            foreach (var c in t.Columns)
            {
                int count = c.Distinct!.Value;
                int start = ranges.GetValueOrDefault((t.Name, c.Name)).Low;
                string bucket = Bucket(count, recipe.Seed, c.Stream!.Value, rotate: true).Expression;
                // Reserve a complete cycle so skew cannot remove distinct or unmatched keys.
                if (c.HotEvery is int hot)
                    bucket = Invariant($"(if i>{count} and Number.Mod(i,{hot})=0 then 0 else {bucket})");
                string value = Invariant($"({start + 1}+{bucket})");
                var (type, cell) = c.Type switch {
                    "integer" => ("Int64.Type", value),
                    "double" => ("number", $"{value}/8"),
                    "currency" => ("Currency.Type", $"Currency.From({value}/10000)"),
                    "string" => ("text", $"\"V\" & Number.ToText({value},\"0\",\"en-US\")"),
                    "dateTime" when seconds.Contains((t.Name, c.Name)) =>
                        ("datetime", $"#datetime(2000,1,1,0,0,0)+#duration(0,0,0,{value}-1)"),
                    "dateTime" => ("datetime", $"Date.AddDays(#datetime(2000,1,1,0,0,0),{value}-1)"),
                    "boolean" when start + count <= 2 => ("logical", $"{value}=2"),
                    _ => throw new InvalidDataException($"{t.Name}[{c.Name}]: unsupported type or Boolean range.")
                };
                string source = $"C{columns.Count}";
                columns.Add(new { name = c.Name, dataType = Constants.Type(c.Type).Tom, sourceColumn = source });
                types.Add($"{source}={type}");
                cells.Add(cell);
                expressions.Add($"DISTINCTCOUNT('{t.Name}'[{c.Name}])");
                expected.Add(Integer(count));
            }
            foreach (var r in recipe.Relationships.Where(r => r.FromTable == t.Name))
            {
                string from = $"DISTINCT('{r.FromTable}'[{r.FromColumn}])";
                string to = $"DISTINCT('{r.ToTable}'[{r.ToColumn}])";
                expressions.Add($"COALESCE(COUNTROWS(EXCEPT({from},{to})),0)");
                expected.Add(Integer(r.UnmatchedKeys!.Value));
            }
            return ImportTable(t.Name, t.Rows.Value, columns, types, cells, expressions, expected, null);
        }
        return (recipe.Tables.Select(Table).ToArray(), relationships);
    }
}
