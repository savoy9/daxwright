"""Package the locked Windows build and test it outside the checkout."""

import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile

TARGET = "x86_64-pc-windows-msvc"
SAMPLE = "benchmarks/agent-eval/DispatchLab.SemanticModel/definition"
SKILL = "skills/daxwright"
NOTICES = ("license", "licence", "copying", "copyright", "notice", "third-party-notices", "unlicense")


def notices(archive, packages):
    archive.write("LICENSE")
    archive.write("crates/dax-tmdl/THIRD-PARTY-NOTICES.md", "THIRD-PARTY-NOTICES.md")
    archive.write("crates/dax-test/LICENSE-dax-sql", "licenses/dax-sql-d1382d3/LICENSE")
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    rust = Path(sysroot, "share/doc/rust")
    archive.write(rust / "COPYRIGHT-library.html", "licenses/rust/COPYRIGHT-library.html")
    for path in (rust / "licenses").iterdir():
        archive.write(path, f"licenses/rust/licenses/{path.name}")

    # Include build dependencies too. Some crates carry separate nested notices
    # for bundled C code and generated Unicode tables.
    for package in packages:
        if package["source"] is None:
            continue
        root = Path(package["manifest_path"]).parent
        name = package["name"]
        if name in ("daxparse-analysis", "daxparse-core", "daxparse-editor", "daxparse-format",
                    "dax-interact-core", "dax-core"):
            # DaxParse-RS and dax-interact license their workspaces at the repository root.
            root = root.parent.parent
            files = [root / "LICENSE"]
        else:
            files = [
                p for p in root.rglob("*")
                if p.name.lower().startswith(NOTICES) and p.is_file()
            ]
        if not files:
            raise RuntimeError(f"No license files for {name} {package['version']}")
        for path in files:
            archive.write(path, f"licenses/{name}-{package['version']}/{path.relative_to(root).as_posix()}")


def check_skill(folder, exe):
    docs = {
        path.relative_to(folder).as_posix(): path.read_text(encoding="utf-8")
        for path in folder.rglob("*.md")
    }
    entry = docs.pop("SKILL.md")
    if not entry.startswith("---\nname: daxwright\ndescription: "):
        raise RuntimeError("Missing Daxwright skill metadata")
    links = re.compile(r"\]\((?!https?://)([^)]+)\)")
    guides = set(links.findall(entry))
    if not guides or guides != docs.keys():
        raise RuntimeError(f"Skill links and packaged guides differ: {guides ^ docs.keys()}")
    for name, text in docs.items():
        if links.search(text):
            raise RuntimeError(f"Keep skill references one level deep: {name}")
    skill = "\n".join([entry, *docs.values()])

    def flags(text):
        return set(re.findall(r"--\w[\w-]*", text)) - {"--help"}

    help_text = subprocess.check_output([exe, "--help"], text=True, timeout=30)
    unknown = flags(skill) - flags(help_text)
    if unknown:
        raise RuntimeError(f"Unknown flags in skill: {unknown}")

    # Exercise complete examples on synthetic inputs, never execute arbitrary Markdown.
    examples = {
        "--help",
        "check model", "lint model", "lint model --fix", "check model --file app/override.dax",
        "check --project --strict", "lint --file app", "format app --check",
        "impact model '[Total]' --queries app --suite suite.json",
        "impact model --git HEAD --queries app",
        "impact current.vpax --against old.vpax --max-growth-bytes 1048576",
        "rename model '[Total]' 'Net' --queries app --suite suite.json",
        "generate model --output stage",
        "fixture generate model.vpax --scale 0.1",
        "test suite.json --model model --check",
    }
    documented = set(re.findall(r"`daxwright ([^`]+)`", skill))
    if documented != examples:
        raise RuntimeError(f"Update skill examples and smoke cases together: {documented ^ examples}")
    for example in sorted(examples - {"--help"}):
        cwd = "fixtures/project" if "--project" in example else "crates/dax-cli/tests/impact"
        if example.startswith(("fixture generate ", "impact current.vpax ")):
            cwd = exe.parent
            for name in shlex.split(example):
                if not name.endswith(".vpax"):
                    continue
                with ZipFile(cwd / name, "w") as vpax:
                    vpax.writestr("Model.bim", json.dumps({"model": {"tables": [
                        {"name": "Sales", "columns": [{"name": "Units", "dataType": "int64"}]}
                    ]}}))
                    vpax.writestr("DaxModel.json", json.dumps({"Tables": [
                        {"TableName": "Sales", "RowsCount": 100, "Columns": [
                            {"ColumnName": "Units", "ColumnCardinality": 5, "TotalSize": 128}
                        ]}
                    ]}))
        if example.startswith("generate "):
            cwd = exe.parent
            model = shutil.copytree(cwd / SAMPLE, cwd / "model")
            (model / "measure-families.json").write_text(json.dumps({"families": [{
                "name": "sample", "bases": ["Total Units"],
                "variants": [{"suffix": "Double", "expression": "${base} * 2"}],
            }]}), encoding="utf-8")
        result = subprocess.run(
            [exe, *shlex.split(example)], cwd=cwd, input="", capture_output=True,
            text=True, encoding="utf-8", timeout=30,
        )
        if result.returncode == 1 and example == "format app --check":
            continue  # The synthetic queries need formatting.
        if result.returncode:
            raise RuntimeError(f"Skill example failed: {example}\n{result.stdout}{result.stderr}")


def smoke_test(archive, version):
    with tempfile.TemporaryDirectory() as folder:
        archive.extractall(folder)
        exe = Path(folder, "daxwright.exe")

        def run(*args, stdin=None):
            return subprocess.check_output(
                [exe, *args], cwd=folder, input=stdin, text=True, encoding="utf-8", timeout=30
            )

        if run("--version").strip() != f"daxwright {version}":
            raise RuntimeError("Executable version does not match daxwright")
        check_skill(Path(folder, SKILL), exe)
        if json.loads(run("check", SAMPLE))["status"] != "ok":
            raise RuntimeError("Offline check failed")
        report = json.loads(run("match", "-", stdin="EVALUATE {1}"))
        if report["status"] != "ok" or len(report["groups"]) != 1 or report["groups"][0]["left"]["count"] != 1:
            raise RuntimeError("Offline query matching failed")
        requests = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "smoke", "version": "1"},
            }},
            {"method": "notifications/initialized"},
            {"id": 2, "method": "tools/list", "params": {}},
        ]
        stdin = "".join(json.dumps({"jsonrpc": "2.0", **r}) + "\n" for r in requests)
        offline = {"check", "lookup", "impact"}
        live = {"run", "test", "equiv", "probe", "explain", "diverge", "why_blank", "profile"}
        for args, expected in [((), offline | live), (("--offline",), offline)]:
            init, listing = map(json.loads, run("mcp", *args, SAMPLE, stdin=stdin).splitlines())
            tools = sorted(tool["name"] for tool in listing["result"]["tools"])
            if init["result"]["serverInfo"]["version"] != version or tools != sorted(expected):
                raise RuntimeError(f"Unexpected MCP version or tools: {init}, {tools}")
            print(f"Daxwright {version}: {', '.join(tools)}")


def release_notes(version):
    tag = f"v{version}"
    if os.environ.get("GITHUB_REF_TYPE") == "tag" and os.environ["GITHUB_REF_NAME"] != tag:
        raise RuntimeError(f"Release tag must match daxwright: expected {tag}")
    notes = Path(f"docs/releases/{tag}.md")
    if not notes.read_text(encoding="utf-8").startswith(f"**Daxwright {tag} is an alpha.**"):
        raise RuntimeError(f"Release notes must start with **Daxwright {tag} is an alpha.**")
    return notes


def main():
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET
    ]))
    packages = metadata["packages"]
    version = next(p["version"] for p in packages if p["name"] == "daxwright")
    target = Path(metadata["target_directory"])
    dist = target / "dist"
    dist.mkdir(exist_ok=True)
    notes = release_notes(version)
    shutil.copyfile(notes, dist / notes.name)
    output = dist / f"daxwright-{version}-windows-x64.zip"
    # Cargo can normalize crate timestamps to the Unix epoch, before ZIP's 1980 minimum.
    with ZipFile(output, "w", compression=ZIP_DEFLATED, strict_timestamps=False) as archive:
        archive.write(target / TARGET / "release/daxwright.exe", "daxwright.exe")
        notices(archive, packages)
        files = subprocess.check_output(
            ["git", "ls-files", "benchmarks/agent-eval/DispatchLab.*", SKILL], text=True
        )
        for path in files.splitlines():
            archive.write(path)
    with ZipFile(output) as archive:
        smoke_test(archive, version)
    digest = hashlib.sha256(output.read_bytes()).hexdigest()
    (dist / f"{output.name}.sha256").write_text(f"{digest}  {output.name}\n", encoding="ascii", newline="\n")


if __name__ == "__main__":
    main()
