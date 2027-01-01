"""Compile only files selected by Cargo, retaining the locked path and Git graph."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


CARGO = sys.argv[1:] or ["cargo"]
GENERATED = {".cargo_vcs_info.json", "Cargo.toml.orig", "Cargo.lock"}
EXTRAS = {
    "daxwright": {"NOTICE"},
    "daxwright-contract": {"daxwright.schema.json"},
    "daxwright-lint": {"src/rules.yaml"},
    "daxwright-test": {"LICENSE-dax-sql", "src/suite/duckdb/worker.mjs"},
    "daxwright-tmdl": {"THIRD-PARTY-NOTICES.md"},
}


def stage(package, root, dest):
    name = package["name"]
    folder = Path(package["manifest_path"]).parent.relative_to(root)
    if package["publish"] != []:
        raise ValueError(f"{name}: keep publish = false until the registry switch")
    for dep in package["dependencies"]:
        if "path" in dep and dep["req"] != "=" + package["version"]:
            raise ValueError(f"{name}: pin {dep['name']} to the workspace version")

    readme = Path(package["readme"])
    listing = subprocess.check_output(
        [*CARGO, "package", "--locked", "--allow-dirty", "--list", "-p", name], text=True
    )
    files = {Path(line).as_posix() for line in listing.splitlines()} - GENERATED
    expected = {"Cargo.toml", "LICENSE", readme.name} | EXTRAS.get(name, set())
    sources = subprocess.check_output(["git", "ls-files", "--", folder / "src"], text=True)
    expected.update(Path(s).relative_to(folder).as_posix() for s in sources.splitlines() if s.endswith(".rs"))
    if files != expected:
        raise ValueError(f"{name}: unexpected or missing package files: {sorted(files ^ expected)}")
    if (folder / "LICENSE").read_bytes() != Path("LICENSE").read_bytes():
        raise ValueError(f"{name}: refresh the MIT license from the repository root")

    # Cargo flattens the inherited README on publication. Keep its original
    # path here because this build still uses the workspace manifests.
    for file in files:
        source = (folder / (readme if file == readme.name else file)).resolve().relative_to(root)
        target = dest / source
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
    print(f"{name}: {len(files)} source files", flush=True)


metadata = json.loads(subprocess.check_output([
    *CARGO, "metadata", "--locked", "--no-deps", "--format-version", "1"
]))
with tempfile.TemporaryDirectory() as temp:
    dest = Path(temp)
    for file in ("Cargo.toml", "Cargo.lock"):
        shutil.copyfile(file, dest / file)
    for package in metadata["packages"]:
        stage(package, Path(metadata["workspace_root"]), dest)
    subprocess.run([
        *CARGO, "check", "--workspace", "--locked", "--all-targets", "--all-features",
        "--manifest-path", dest / "Cargo.toml", "--target-dir", metadata["target_directory"],
    ], check=True)
