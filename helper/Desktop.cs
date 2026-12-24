using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Nodes;
using TOM = Microsoft.AnalysisServices.Tabular;

record Window(int Pid, long Started, Endpoint? Endpoint, string Fingerprint, bool Reusable)
{
    public void Verify(int pid, long started, string processName)
    {
        if (Pid != pid || Started != started || !processName.Equals("PBIDesktop", StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("Desktop process identity changed. Refusing to use it.");
    }
}

sealed class Desktop(Ledger ledger)
{
    readonly DesktopProject project = new(Path.GetDirectoryName(ledger.WindowFile)!, ledger.Intent);
    string Owner => ledger.Intent.Owner.ToString("N");

    static FileStream Lock(string directory)
    {
        if (!OperatingSystem.IsWindows()) throw new InvalidDataException("Power BI Desktop requires Windows.");
        Directory.CreateDirectory(directory);
        return new FileStream(Path.Combine(directory, "desktop.lock"), FileMode.OpenOrCreate,
            FileAccess.ReadWrite, FileShare.None, 1, FileOptions.DeleteOnClose);
    }

    [DllImport("kernel32.dll")]
    static extern bool GlobalMemoryStatusEx([In, Out] ulong[] status);

    static string Executable()
    {
        // MEMORYSTATUSEX starts with two DWORDs (size and load), then seven DWORDLONGs.
        ulong[] memory = new ulong[8];
        memory[0] = 64;
        if (!GlobalMemoryStatusEx(memory) || memory[2] < (6UL << 30))
            throw new InvalidDataException("Starting Power BI Desktop requires at least 6 GiB free physical memory.");
        string? path = Environment.GetEnvironmentVariable("DAXWRIGHT_DESKTOP");
        if (path == null)
        {
            path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                "Microsoft Power BI Desktop", "bin", "PBIDesktop.exe");
            if (!File.Exists(path))
            {
                var shell = Path.Combine(Environment.SystemDirectory, "WindowsPowerShell", "v1.0", "powershell.exe");
                using var lookup = Process.Start(new ProcessStartInfo(shell)
                {
                    ArgumentList = { "-NoProfile", "-NonInteractive", "-Command",
                        "(Get-AppxPackage Microsoft.MicrosoftPowerBIDesktop).InstallLocation" },
                    UseShellExecute = false, RedirectStandardOutput = true, CreateNoWindow = true
                });
                if (lookup != null && lookup.WaitForExit(10000) && lookup.ExitCode == 0)
                    path = Path.Combine(lookup.StandardOutput.ReadToEnd().Trim(), "bin", "PBIDesktop.exe");
            }
        }
        if (!Path.IsPathFullyQualified(path) || !File.Exists(path) ||
            !Path.GetFileName(path).Equals("PBIDesktop.exe", StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("Install Power BI Desktop or set DAXWRIGHT_DESKTOP to its absolute PBIDesktop.exe path.");
        return path;
    }

    Window Read()
    {
        var intent = ledger.Intent;
        if (!intent.Desktop || intent.Owner == Guid.Empty || intent.Owner == intent.Run)
            throw new InvalidDataException("Invalid Desktop fixture intent.");
        var window = JsonSerializer.Deserialize<Window>(File.ReadAllText(ledger.WindowFile));
        if (window == null || window.Pid < 0 || (window.Pid > 0 && window.Started <= 0) ||
            string.IsNullOrEmpty(window.Fingerprint))
            throw new InvalidDataException("Invalid Desktop fixture window record.");
        return window;
    }

    void Save(Window window)
    {
        string temp = ledger.WindowFile + ".tmp";
        using (var file = new FileStream(temp, FileMode.Create, FileAccess.Write, FileShare.None))
        {
            JsonSerializer.Serialize(file, window);
            file.Flush(true);
        }
        File.Move(temp, ledger.WindowFile, true);
    }

    static Process? Find(Window window)
    {
        Process process;
        try { process = Process.GetProcessById(window.Pid); }
        catch (ArgumentException) { return null; }
        try
        {
            window.Verify(process.Id, process.StartTime.ToFileTimeUtc(), process.ProcessName);
            return process;
        }
        catch { process.Dispose(); throw; }
    }

    Endpoint State(Process process, Window window, bool opening = false)
    {
        var timer = Stopwatch.StartNew();
        while (!process.HasExited)
        {
            window.Verify(process.Id, process.StartTime.ToFileTimeUtc(), process.ProcessName);
            try
            {
                var state = Bridge.State(process.Id);
                if (!opening || !string.IsNullOrEmpty(state.ServerName))
                    return state.Verify(project.PathName, window.Endpoint);
            }
            catch (Exception e) when (e is IOException or TimeoutException or OperationCanceledException)
            {
                if (!opening && timer.Elapsed >= TimeSpan.FromSeconds(5)) break;
            }
            if (timer.Elapsed >= TimeSpan.FromSeconds(75)) break;
            Thread.Sleep(250);
        }
        throw new InvalidDataException("Power BI Desktop or Desktop Bridge unavailable. Check PBIP support, Bridge and any startup dialogs.");
    }

    int Inspect(Process process, Window window, JsonObject? definition = null, string? generation = null)
    {
        var endpoint = window.Endpoint ?? throw new InvalidDataException("Missing Desktop binding.");
        State(process, window);
        project.Verify(window.Fingerprint);
        using var server = new TOM.Server();
        server.Connect($"Data Source=localhost:{endpoint.Port};Connect Timeout=10;Timeout=20;");
        if (server.Databases.Count != 1 || server.Databases[0].Name != endpoint.Database.ToString("D"))
            throw new InvalidDataException("Desktop catalog mismatch.");
        var database = server.Databases[0];
        var model = database.Model;
        if (model.Annotations.Find(FixtureModel.Marker)?.Value != Owner)
            throw new InvalidDataException("Desktop owner mismatch.");
        if (definition != null)
        {
            if (model.Annotations.Find(DesktopProject.Generation)?.Value != generation)
                throw new InvalidDataException("Desktop still has an earlier fixture generation.");
            FixtureModel.Ready(model, definition);
        }
        return database.CompatibilityLevel;
    }

    public static void Run(string directory, Request request, TOM.Database original, CancellationToken stop,
                           Task<string?> release)
    {
        using var gate = Lock(directory);
        string? existing = Directory.EnumerateFiles(directory, "*.desktop").SingleOrDefault();
        var run = existing == null ? Guid.NewGuid() : Guid.ParseExact(Path.GetFileNameWithoutExtension(existing), "N");
        var intent = existing == null ? new Intent("", Guid.Empty, run, Guid.NewGuid(), true) : null;
        if (existing != null && !request.ReuseDesktop)
            throw new InvalidDataException($"Desktop fixture already exists. Run daxwright cleanup --fixture {run:N} first.");
        using var lease = new Ledger(directory, run, intent);
        var desktop = new Desktop(lease);
        Console.Error.WriteLine($"fixture run: {run:N}");
        bool cleanup = existing == null;
        try
        {
            var definition = FixtureModel.Generate(original, request.Tables, lease.Intent.Name, desktop.Owner);
            stop.ThrowIfCancellationRequested();
            var port = existing == null ? desktop.Open(definition, Executable()) : desktop.Reload(definition);
            cleanup = true;
            stop.ThrowIfCancellationRequested();
            Console.WriteLine(JsonSerializer.Serialize(new { desktop = new { port, marker = desktop.Owner } }));
            stop.WaitHandle.WaitOne();
            if (request.ReuseDesktop && release.IsCompletedSuccessfully && release.Result == "keep")
            {
                desktop.Save(desktop.Read() with { Reusable = true });
                cleanup = false;
                Console.Error.WriteLine($"Desktop retained. Run daxwright cleanup --fixture {run:N} when finished.");
            }
        }
        finally
        {
            if (cleanup)
            {
                if (File.Exists(lease.WindowFile)) desktop.Close();
                else desktop.RemoveUnlaunched();
            }
        }
    }

    ushort Open(JsonObject definition, string executable)
    {
        project.Create();
        string generation = project.Write(definition, null);
        var window = new Window(0, 0, null, project.Fingerprint(), false);
        Save(window);
        var clock = Stopwatch.StartNew();
        // The window can outlive the CLI. Don't inherit its caller's redirected pipes.
        using var process = Process.Start(new ProcessStartInfo(executable)
        {
            ArgumentList = { project.PathName }, UseShellExecute = true
        }) ?? throw new InvalidDataException("Cannot start Power BI Desktop.");
        window = window with { Pid = process.Id, Started = process.StartTime.ToFileTimeUtc() };
        Save(window);
        window = window with { Endpoint = State(process, window, true) };
        Save(window);
        Inspect(process, window, definition, generation);
        Console.Error.WriteLine($"fixture Desktop open: {clock.ElapsedMilliseconds} ms");
        return window.Endpoint.Port;
    }

    ushort Reload(JsonObject definition)
    {
        var clock = Stopwatch.StartNew();
        var window = Read();
        if (!window.Reusable || window.Endpoint == null)
            throw new InvalidDataException($"Interrupted Desktop fixture. Run daxwright cleanup --fixture {ledger.Intent.Run:N}.");
        using var process = Find(window) ?? throw new InvalidDataException("Desktop exited. Clean up the fixture before retrying.");
        int level = Inspect(process, window);
        Save(window with { Reusable = false });
        string generation = project.Write(definition, level);
        window = window with { Fingerprint = project.Fingerprint(), Reusable = false };
        Save(window);
        Inspect(process, window);
        State(process, window);
        Bridge.Reload(process.Id);
        Inspect(process, window, definition, generation);
        Console.Error.WriteLine($"fixture Desktop reload: {clock.ElapsedMilliseconds} ms");
        return window.Endpoint.Port;
    }

    public static void Cleanup(string directory, Ledger ledger)
    {
        using var gate = Lock(directory);
        new Desktop(ledger).Close();
    }

    void RemoveUnlaunched()
    {
        project.Delete(null);
        File.Delete(ledger.WindowFile + ".tmp");
        ledger.Complete();
    }

    void Close()
    {
        try
        {
            var window = Read();
            if (window.Pid == 0)
            {
                var running = Process.GetProcessesByName("PBIDesktop");
                foreach (var candidate in running) candidate.Dispose();
                if (running.Length != 0)
                    throw new InvalidDataException("Desktop launch outcome unknown. Retry after Desktop has exited.");
            }
            using var process = window.Pid > 0 ? Find(window) : null;
            if (process != null)
            {
                if (window.Endpoint == null)
                {
                    window = window with { Endpoint = State(process, window) };
                    Save(window);
                }
                Inspect(process, window);
                process.Refresh();
                State(process, window);
                var clock = Stopwatch.StartNew();
                if (!process.CloseMainWindow() || !process.WaitForExit(30000))
                    throw new InvalidDataException("Desktop did not close. Check for unsaved changes or dialogs.");
                Console.Error.WriteLine($"fixture Desktop close: {clock.ElapsedMilliseconds} ms");
            }
            project.Delete(window.Fingerprint);
            File.Delete(ledger.WindowFile);
            File.Delete(ledger.WindowFile + ".tmp");
            ledger.Complete();
        }
        catch (Exception e)
        {
            throw new InvalidDataException($"Cleanup unconfirmed. Run daxwright cleanup --fixture {ledger.Intent.Run:N}. {Program.Describe(e)}");
        }
    }
}
