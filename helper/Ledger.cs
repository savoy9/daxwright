using System.Text.Json;

record Intent(string Workspace, Guid Group, Guid Run, Guid Owner, bool Desktop = false,
              string? Kept = null, Guid? Generation = null)
{
    public string Name => Kept == null ? $"Daxwright_{Run:N}" :
        $"{Import.Prefix}{Import.KeyOf(Kept)}_{Generation ?? throw new InvalidDataException("Missing fixture generation."):N}";

    public void Verify(Guid group, string name, Guid? expected, Guid actual, string? marker)
    {
        if (group != Group || name != Name || actual == Guid.Empty || (expected != null && expected != actual)
            || Owner == Guid.Empty || Owner == Run || marker != Owner.ToString("N"))
            throw new InvalidDataException("Fixture identity or owner changed. Nothing deleted.");
    }
}

// A torn ID write must fail closed rather than reverting to name-only discovery.
sealed class Ledger : IDisposable
{
    readonly FileStream lease;
    readonly string idFile;
    public Intent Intent { get; }
    public Guid? Id { get; private set; }
    public string WindowFile => Path.ChangeExtension(lease.Name, ".desktop");

    static void EnsureDirectory(string directory)
    {
        if (OperatingSystem.IsWindows()) Directory.CreateDirectory(directory);
        else Directory.CreateDirectory(directory, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
    }

    static FileStream Exclusive(string path, FileMode mode)
    {
        var options = new FileStreamOptions {
            Mode = mode, Access = FileAccess.ReadWrite, Share = FileShare.None
        };
        if (mode != FileMode.Open && !OperatingSystem.IsWindows())
            options.UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite;
        return new FileStream(path, options);
    }

    // Kept generations reuse paths. Never unlink their lock, even between deletion and replacement.
    public static FileStream LockKept(string directory, Guid run)
    {
        EnsureDirectory(directory);
        return Exclusive(Path.Combine(directory, $"{run:N}.lock"), FileMode.OpenOrCreate);
    }

    public Ledger(string directory, Guid run, Intent? create = null)
    {
        if (create != null) EnsureDirectory(directory);
        string path = Path.Combine(directory, $"{run:N}.json");
        idFile = Path.ChangeExtension(path, ".id");
        lease = Exclusive(path, create == null ? FileMode.Open : FileMode.CreateNew);
        try
        {
            if (create != null)
            {
                JsonSerializer.Serialize(lease, create);
                lease.Flush(true);
                Intent = create;
            }
            else
            {
                Intent = JsonSerializer.Deserialize<Intent>(lease) ?? throw new InvalidDataException("Empty intent.");
                if (Intent.Run != run) throw new InvalidDataException("Ledger run mismatch.");
                try { Id = Guid.ParseExact(File.ReadAllText(idFile), "D"); }
                catch (FileNotFoundException) { /* Killed before recording the service ID. */ }
            }
        }
        catch { lease.Dispose(); throw; }
    }

    public void Bind(Guid id)
    {
        if (Id == id) return;
        if (Id != null || id == Guid.Empty) throw new InvalidDataException("Fixture ID changed.");
        using var file = new FileStream(idFile, FileMode.CreateNew, FileAccess.Write, FileShare.None);
        file.Write(System.Text.Encoding.ASCII.GetBytes(id.ToString("D")));
        file.Flush(true);
        Id = id;
    }

    public void Complete()
    {
        lease.Dispose();
        File.Delete(lease.Name);
        File.Delete(idFile);
    }

    public void Dispose() => lease.Dispose();
}
