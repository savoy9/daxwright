"""Download the public models in models.json, each at its recorded commit, into fixtures/corpus.

usage: python fixtures/fetch.py
"""
import json
import shutil
import subprocess
import tempfile
import urllib.request
from itertools import groupby
from pathlib import Path

here = Path(__file__).resolve().parent
corpus = here / "corpus"
models = sorted(json.loads((here / "models.json").read_text("utf-8")), key=lambda m: (m["repo"], m["commit"]))
shutil.rmtree(corpus, ignore_errors=True)

for (repo, commit), group in groupby(models, key=lambda m: (m["repo"], m["commit"])):
    group = list(group)
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as clone:

        def git(*args):
            subprocess.run(["git", "-C", clone, *args], check=True)

        git("init", "--quiet")
        git("config", "core.longpaths", "true")
        # Keep the bytes as committed.
        git("config", "core.autocrlf", "false")
        git("remote", "add", "origin", f"https://github.com/{repo}.git")
        git("sparse-checkout", "set", "--no-cone", *(f"/{m['path']}/" for m in group))
        git("fetch", "--quiet", "--depth=1", "--filter=blob:none", "origin", commit)
        git("checkout", "--quiet", "FETCH_HEAD")
        for model in group:
            source = Path(clone, model["path"])
            files = sorted(source.rglob("*.tmdl"))
            if not files:
                raise SystemExit(f"{model['id']}: no TMDL files in {repo}/{model['path']}")
            for file in files:
                target = corpus / model["id"] / file.relative_to(source)
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(file, target)
            print(f"{model['id']}: {len(files)} files")

# Fetch rather than redistribute the machine names in export metadata.
vpax = here / "vpax-corpus"
vpax.mkdir(exist_ok=True)
commit = "c4608fc7f40ad445201f13b38e5036385fdd31ce"
base = f"https://raw.githubusercontent.com/sql-bi/VertiPaq-Analyzer/{commit}/tests/Dax.Vpax.Tests/_data"
for name in ("Contoso", "Vaccini"):
    for ext in ("bim", "vpax"):
        file = f"{name}.{ext}"
        urllib.request.urlretrieve(f"{base}/{file}", vpax / file)
