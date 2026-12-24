using System.Globalization;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using Microsoft.Win32.SafeHandles;

record Endpoint(ushort Port, Guid Database);

record DesktopState(string? CurrentFilePath, bool? HasUnsavedChanges, string? ServerName, string? DatabaseName)
{
    public Endpoint Verify(string project, Endpoint? expected)
    {
        const string prefix = "localhost:";
        if (!string.Equals(CurrentFilePath, project, StringComparison.OrdinalIgnoreCase) ||
            HasUnsavedChanges != false || ServerName == null || !ServerName.StartsWith(prefix, StringComparison.Ordinal) ||
            !ushort.TryParse(ServerName.AsSpan(prefix.Length), NumberStyles.None, CultureInfo.InvariantCulture, out var port) ||
            port == 0 || !Guid.TryParseExact(DatabaseName, "D", out var database) || database == Guid.Empty ||
            (expected != null && expected != new Endpoint(port, database)))
            throw new InvalidDataException("Desktop project, unsaved state or local endpoint mismatch. Refusing to modify it.");
        return new Endpoint(port, database);
    }
}

static class Bridge
{
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetNamedPipeServerProcessId(SafePipeHandle pipe, out int processId);

    public static DesktopState State(int pid) =>
        Call(pid, "application.state.get/v1", new { }).GetAwaiter().GetResult()
            .Deserialize<DesktopState>(new JsonSerializerOptions(JsonSerializerDefaults.Web))
            ?? throw new InvalidDataException("Missing Desktop Bridge state.");

    public static void Reload(int pid) =>
        Call(pid, "file.reload/v1", new { reloadModelDefinition = true }).GetAwaiter().GetResult();

    static async Task<JsonElement> Call(int pid, string method, object args)
    {
        using var pipe = new NamedPipeClientStream(".", $"pbi-desktop-bridge-{pid}",
            PipeDirection.InOut, PipeOptions.Asynchronous);
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(30));
        var token = timeout.Token;
        await pipe.ConnectAsync(1000, token);
        if (!GetNamedPipeServerProcessId(pipe.SafePipeHandle, out int actual) || actual != pid)
            throw new InvalidDataException("Desktop Bridge process mismatch.");
        var body = JsonSerializer.SerializeToUtf8Bytes(new { jsonrpc = "2.0", id = 1, method, @params = new { args } });
        await pipe.WriteAsync(Encoding.ASCII.GetBytes($"Content-Length: {body.Length}\r\n\r\n"), token);
        await pipe.WriteAsync(body, token);
        await pipe.FlushAsync(token);
        var header = new byte[4096];
        int n = 0;
        while (!header.AsSpan(0, n).EndsWith("\r\n\r\n"u8))
        {
            if (n == header.Length) throw new InvalidDataException("Desktop Bridge header too long.");
            await pipe.ReadExactlyAsync(header.AsMemory(n++, 1), token);
        }
        const string key = "Content-Length:";
        string? length = Encoding.ASCII.GetString(header, 0, n).Split("\r\n")
            .SingleOrDefault(line => line.StartsWith(key, StringComparison.OrdinalIgnoreCase));
        if (length == null || !int.TryParse(length.AsSpan(key.Length), out var size) || size is <= 0 or > 1048576)
            throw new InvalidDataException("Invalid Desktop Bridge response length.");
        var buffer = new byte[size];
        await pipe.ReadExactlyAsync(buffer, token);
        var reply = JsonSerializer.Deserialize<JsonElement>(buffer);
        if (reply.TryGetProperty("error", out var error))
        {
            int code = error.GetProperty("code").GetInt32();
            if (code is -32800 or -32502 or -32511 && method == "application.state.get/v1")
                throw new IOException("Desktop Bridge not ready.");
            throw new InvalidDataException($"Desktop Bridge rejected {method} ({code}).");
        }
        if (reply.GetProperty("id").GetInt32() != 1 || !reply.TryGetProperty("result", out var result))
            throw new InvalidDataException("Invalid Desktop Bridge reply.");
        return result;
    }
}
