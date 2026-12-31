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
        var starts = new Dictionary<(string, string), int>();
        var targets = recipe.Relationships.Select(r => (r.ToTable, r.ToColumn)).ToHashSet();
        var relationships = recipe.Relationships.Select((r, i) => {
            var key = (r.FromTable, r.FromColumn);
            if (!fields.TryGetValue(key, out var from) || !fields.TryGetValue((r.ToTable, r.ToColumn), out var to) ||
                from.Column.Type != to.Column.Type || to.Column.Distinct != to.Rows)
                throw new InvalidDataException($"Link{i}: expected same-type keys and a unique target.");
            if (r.UnmatchedKeys is not int missing || missing < 0 || missing > from.Column.Distinct ||
                from.Column.Distinct - missing > to.Rows)
                throw new InvalidDataException($"Link{i}: supply unmatchedKeys between zero and the foreign distinct count, leaving at most one match per target key.");
            // Keys occupy a contiguous range. Place exactly the requested tail beyond the parent.
            int start = missing == 0 ? 0 : to.Rows - (from.Column.Distinct!.Value - missing);
            if ((starts.TryGetValue(key, out int existing) && existing != start) || start != 0 && targets.Contains(key))
                throw new InvalidDataException($"Link{i}: conflicting key ranges for a shared column.");
            starts[key] = start;
            return new {
                name = $"Link{i}", fromTable = r.FromTable, fromColumn = r.FromColumn,
                toTable = r.ToTable, toColumn = r.ToColumn, isActive = r.Active,
                crossFilteringBehavior = r.BothDirections ? "bothDirections" : "oneDirection"
            };
        }).ToArray();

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
                int start = starts.GetValueOrDefault((t.Name, c.Name));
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
                    "dateTime" => ("datetime", $"#datetime(2000,1,1,0,0,0)+#duration(0,0,0,{value})"),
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
