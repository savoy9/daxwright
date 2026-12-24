using System.Globalization;
using System.Text.Json;

record Header(string Name, string Type);
record Cell(string Kind, JsonElement Value);
record Input(string Name, Header[] Columns, Cell[][] Rows);

static class Constants
{
    static readonly CultureInfo Invariant = CultureInfo.InvariantCulture;

    public static (string Tom, string Dax) Type(string kind) => kind switch
    {
        "integer" => ("int64", "INTEGER"),
        "currency" => ("decimal", "CURRENCY"),
        "double" => ("double", "DOUBLE"),
        "string" => ("string", "STRING"),
        "dateTime" => ("dateTime", "DATETIME"),
        "boolean" => ("boolean", "BOOLEAN"),
        _ => throw new InvalidDataException($"Unsupported fixture type: {kind}.")
    };

    static string Quote(string text) => "\"" + text.Replace("\"", "\"\"") + "\"";

    static string Text(string text)
    {
        if (text.Contains('\0')) throw new InvalidDataException("NUL in text.");
        return string.Join(" & UNICHAR(10) & ", text.Split('\n').Select(line =>
            string.Join(" & UNICHAR(13) & ", line.Split('\r').Select(Quote))));
    }

    static string Number(Cell cell)
    {
        long n = long.Parse(cell.Value.GetString()!, Invariant);
        if (n is long.MinValue or long.MaxValue)
            throw new InvalidDataException("Outside Power BI numeric range.");
        if (cell.Kind == "integer") return n.ToString(Invariant);
        // A single floating-point literal can lose low digits before CURRENCY runs.
        long magnitude = Math.Abs(n);
        string sign = n < 0 ? "-" : "";
        return FormattableString.Invariant(
            $"{sign}(CURRENCY({magnitude / 10000})+CURRENCY(0.{magnitude % 10000:D4}))");
    }

    static string Date(string text)
    {
        var date = DateTime.ParseExact(text, "yyyy-MM-dd'T'HH:mm:ss.FFFFFFF", Invariant);
        var day = date.Date;
        if (day != new DateTime(1899, 12, 30) && day.Year < 1900)
            throw new InvalidDataException("Unsupported calendar date.");
        long ticks = date.Ticks % TimeSpan.TicksPerSecond;
        long units = (ticks * 300 + TimeSpan.TicksPerSecond / 2) / TimeSpan.TicksPerSecond;
        if (Math.Abs(ticks * 300 - units * TimeSpan.TicksPerSecond) > 1500)
            throw new InvalidDataException("Expected a 1/300 second clock tick.");
        int days = (day - new DateTime(1899, 12, 30)).Days;
        return FormattableString.Invariant(
            $"CONVERT({days}+TIME({date.Hour},{date.Minute},{date.Second})+{units}/25920000,DATETIME)");
    }

    static string Literal(Cell cell, Header column)
    {
        if (cell.Kind == "blank") return "BLANK()";
        if (cell.Kind != column.Type) throw new InvalidDataException("Wrong cell type.");
        return cell.Kind switch
        {
            "integer" or "currency" => Number(cell),
            "double" when double.TryParse(cell.Value.GetString(), NumberStyles.Float, Invariant, out double n)
                && double.IsFinite(n) => $"CONVERT({n.ToString("R", Invariant)},DOUBLE)",
            "boolean" => cell.Value.GetBoolean() ? "TRUE()" : "FALSE()",
            "dateTime" => Date(cell.Value.GetString()!),
            "string" => Text(cell.Value.GetString()!),
            _ => throw new InvalidDataException("Invalid fixture value.")
        };
    }

    public static string Table(Input input)
    {
        var columns = input.Columns;
        if (columns.Length == 0) throw new InvalidDataException($"{input.Name}: no columns.");
        // A typed, empty first operand fixes the schema even for all-blank columns.
        string schema = string.Join(",", columns.Select((c, i) => $"\"C{i}\",{Type(c.Type).Dax}"));
        string blanks = string.Join(",", columns.Select(_ => "BLANK()"));
        string empty = $"FILTER(DATATABLE({schema},{{{{{blanks}}}}}),FALSE())";
        if (input.Rows.Length == 0) return empty;
        string Row(Cell[] row, int index)
        {
            if (row.Length != columns.Length)
                throw new InvalidDataException($"{input.Name} row {index}: wrong width.");
            string Field(Cell cell, int i)
            {
                try { return Literal(cell, columns[i]); }
                catch (Exception e) when (e is InvalidDataException or FormatException or OverflowException)
                {
                    throw new InvalidDataException($"{input.Name}[{columns[i].Name}] row {index}: " +
                        (e is InvalidDataException ? e.Message : "Invalid literal."));
                }
            }
            string fields = string.Join(",", row.Select(Field));
            return row.Length == 1 ? fields : $"({fields})";
        }
        string data = "{" + string.Join(",", input.Rows.Select(Row)) + "}";
        return $"UNION({empty},{data})";
    }
}
