"""Run one Copilot CLI process per task, or replay the controls offline."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time

import grade


def stage(folder, task):
    model = folder / "definition"
    shutil.copytree(grade.MODEL, model)
    table = model / "tables" / "Dispatch.tmdl"
    with table.open("a", encoding="utf-8") as out:
        out.write(f"\n\tmeasure '{task['measure']}' = {task['broken']}\n")
    files = "\n".join(f"{p.relative_to(folder)}:\n{p.read_text(encoding='utf-8')}"
                      for p in sorted(model.rglob("*.tmdl")))
    return (f"{task['prompt']}\n\nHere is the complete synthetic TMDL model in this directory:\n"
            f"{files}\nReturn only the corrected DAX expression for [{task['measure']}], "
            "without the measure declaration, Markdown or explanation. Do not change any other object.")


def tool_options(config):
    # No shell, file access or external lookup. Only add the explicitly named MCP tools.
    if config is None:
        return ["--available-tools=report_intent"]
    servers = json.loads(config.read_text(encoding="utf-8"))["mcpServers"]
    server = servers.get("daxwright", {})
    tools = server.get("tools")
    if (list(servers) != ["daxwright"] or not isinstance(tools, list) or not tools or
            not all(re.fullmatch(r"\w+", t) for t in tools)):
        raise ValueError("Specify only daxwright and list its tools explicitly")
    if not shutil.which(server.get("command", "")):
        raise ValueError("The local daxwright MCP server is not installed")
    return [f"--additional-mcp-config=@{config.resolve()}", "--allow-tool=daxwright",
            "--available-tools=" + ",".join(f"daxwright-{t}" for t in tools)]


def token_counts(usage):
    metrics = json.loads(usage.read_text(encoding="utf-8")).get("modelMetrics")
    if metrics:
        return {model: entry["usage"] for model, entry in metrics.items()}
    return None


def trial(name, args, options, snapshot, output):
    task = grade.TASKS[name]
    usage = output / f"{name}.usage.json"
    result = {"task": name, "model": args.model, "arm": "with" if args.tools else "without",
              "tokens": None}
    with tempfile.TemporaryDirectory(prefix="dispatch-") as tmp:
        prompt = stage(Path(tmp), task)
        command = ["copilot", "--model", args.model, "--silent", "--stream", "off",
                   "--no-custom-instructions", "--disable-builtin-mcps", "--no-ask-user",
                   "--sync-session=off", "--usage-output-file", str(usage),
                   *options, "-p", prompt]
        start = time.monotonic()
        try:
            agent = subprocess.run(command, cwd=tmp, stdin=subprocess.DEVNULL, capture_output=True,
                                   timeout=120, encoding="utf-8")
        except subprocess.TimeoutExpired:
            failure = "agent_timeout"
        else:
            failure = "agent_error" if agent.returncode else None
            if failure:
                print(agent.stderr)
        result["seconds"] = round(time.monotonic() - start, 2)
    if usage.exists() and failure != "agent_timeout":
        result["tokens"] = token_counts(usage)
    if not failure:
        answer = agent.stdout.strip()
        fenced = re.fullmatch(r"```(?:dax)?\s*\n(.*?)\n```", answer, re.I | re.S)
        expression = (fenced[1] if fenced else answer).strip()
        if expression:
            (output / f"{name}.dax").write_text(expression, encoding="utf-8")
        if not expression:
            failure = "no_answer"
        elif (candidate := grade.candidate(expression)) is None:
            failure = "invalid_expression"
        else:
            try:
                rows = grade.desktop(args.port, grade.query(task, candidate))
            except (subprocess.SubprocessError, json.JSONDecodeError):
                failure = "grader_error"
            else:
                actual = grade.values(rows, snapshot["keys"])
                failure = grade.grade(snapshot["responses"][name]["good"], actual)
    return {**result, "passed": failure is None, "failure": failure}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--dry-run", action="store_true", help="offline controls only")
    mode.add_argument("--record", action="store_true", help="refresh controls from Desktop")
    mode.add_argument("--pilot", action="store_true", help="paid agent trials")
    parser.add_argument("--port", type=int)
    parser.add_argument("--task", choices=grade.TASKS, action="append")
    parser.add_argument("--model")
    parser.add_argument("--tools", type=Path, help="local daxwright MCP config (off by default)")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if args.dry_run:
        snapshot = grade.load()
        for task in grade.TASKS.values():
            with tempfile.TemporaryDirectory() as tmp:
                stage(Path(tmp), task)
    elif not args.port:
        parser.error("live modes require --port for the synthetic Desktop model")
    elif args.record:
        grade.desktop(args.port)
        cases = grade.controls()
        snapshot = grade.record(args.port, cases)
        grade.verify(snapshot, cases)
        grade.SNAPSHOT.write_text(json.dumps(snapshot, indent=2) + "\n", encoding="utf-8")
    else:
        if not args.model or not args.out:
            parser.error("--pilot requires --model and a new --out directory")
        options = tool_options(args.tools)
        snapshot = grade.load(args.port)
        output = args.out.resolve()
        output.mkdir(parents=True)
        passed = True
        with (output / "trials.jsonl").open("x", encoding="utf-8") as log:
            for name in dict.fromkeys(args.task or grade.TASKS):
                result = trial(name, args, options, snapshot, output)
                print(json.dumps(result), file=log, flush=True)
                print(json.dumps(result), flush=True)
                passed &= result["passed"]
                if result["failure"] in ("agent_error", "agent_timeout", "grader_error"):
                    break
        return int(not passed)
    print(f"{len(snapshot['responses'])} tasks: broken failed, both fixes passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
