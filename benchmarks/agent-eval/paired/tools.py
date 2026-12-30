"""A capability-limited stdio MCP server. The agent never receives a shell or path API."""

import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys

from scenarios import validate
from service import connect


COMMON = ("files", "read", "search", "save")
OFFLINE = ("check", "lookup")
LIVE = ("run", "equiv", "probe", "explain", "diverge", "why_blank")
ARMS = {"files": COMMON, "query": COMMON + ("query",),
        "daxwright": COMMON + OFFLINE + LIVE + ("test",)}
TEXT = {"type": "string"}


def schema(name, description, properties, *required):
    return {"name": name, "description": description, "inputSchema": {
        "type": "object", "properties": properties, "required": required,
        "additionalProperties": False}}


def native(method, params):
    requests = [
        {"id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18",
         "capabilities": {}, "clientInfo": {"name": "paired", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 1, "method": method, "params": params},
    ]
    data = "".join(json.dumps({"jsonrpc": "2.0", **r}) + "\n" for r in requests)
    result = subprocess.run([os.environ["EVAL_BINARY"], "mcp", "definition"],
                            input=data, capture_output=True, encoding="utf-8", timeout=60, check=True)
    reply = json.loads(result.stdout.splitlines()[-1])
    if "error" in reply:
        raise ValueError(reply["error"]["message"])
    return reply["result"]


def offline_check(tool):
    if tool["name"] == "check":
        fields = tool["inputSchema"]["properties"]
        for key in ("target", "timeoutMs", "full"):
            fields.pop(key, None)
        tool["description"] = "Check DAX offline: expression, query or neither (whole TMDL model)."
        tool["annotations"]["openWorldHint"] = False


def catalog(arm, allowed):
    tools = [
        schema("files", "List all model file IDs.", {}),
        schema("read", "Read one model file by exact ID.", {"file": TEXT}, "file"),
        schema("search", "Find lines in all model files by case-insensitive substring. "
               "100 matches per page.", {"text": TEXT, "offset": {"type": "integer"}}, "text"),
        schema("save", "Replace the entire proposed patch and submit it. Supply measure names "
               "without brackets and one-line DAX bodies. May repeat. Only local files change; "
               "live model stays original. No grading feedback.", {
                   "edits": {"type": "object", "properties": dict.fromkeys(allowed, TEXT),
                             "additionalProperties": False},
                   "status": {"type": "string", "enum": ["done", "unsure"]},
                   "observed": {"type": "number"}, "explanation": TEXT}, "edits", "status"),
    ]
    if arm == "query":
        tools.append(schema("query", "Run DAX against the original model. Use DEFINE MEASURE "
                            "to preview edits; redefine callers too. Up to 100 rows across result sets.",
                            {"query": TEXT}, "query"))
    if arm == "daxwright":
        for tool in native("tools/list", {})["tools"]:
            if tool["name"] not in OFFLINE + LIVE:
                continue
            tool.pop("outputSchema", None)
            offline_check(tool)
            if tool["name"] in LIVE:
                spec = tool["inputSchema"]
                for key in ("target", "asUser", "roles", "maxRows", "timeoutMs", "maxQueries"):
                    spec["properties"].pop(key, None)
                spec["required"] = [k for k in spec.get("required", []) if k != "target"]
                spec.get("$defs", {}).pop("Model", None)
                tool["description"] += " Target fixed. Set edits:true to preview saved changes."
            tools.append(tool)
        tools.append(schema("test", "Run scalar assertions against saved edits on the fixed target. "
                            'Example: [{"measure":"[Billed]","filters":["Dispatch[Units]>0"],'
                            '"kind":"double","expected":10}]. Specify the measure result kind '
                            'for numbers. Use null for blank.', {
                                "cases": {"type": "array", "items": {"type": "object", "properties": {
                                    "measure": TEXT, "filters": {"type": "array", "items": TEXT},
                                    "kind": {"type": "string", "enum": ["integer", "double"]},
                                    "expected": {"type": ["number", "null"]}},
                                    "required": ["measure", "expected"],
                                    "anyOf": [{"required": ["kind"]},
                                              {"properties": {"expected": {"type": "null"}}}]}}}, "cases"))
    if {t["name"] for t in tools} != set(ARMS[arm]):
        raise RuntimeError("Incomplete tool catalog")
    return tools


def suite(cases, model):
    if not 1 <= len(cases) <= 20:
        raise ValueError("Supply 1 to 20 cases.")
    tests = []
    for index, case in enumerate(cases):
        value = case["expected"]
        if value is None:
            expected = {"kind": "blank"}
        else:
            kind = case.get("kind")
            if kind not in ("integer", "double") or type(value) not in (int, float):
                raise ValueError("Supply a number and its kind (integer or double), or null for blank.")
            if isinstance(value, float) and not math.isfinite(value):
                raise ValueError("Expected a finite number.")
            if kind == "integer":
                if not -(2**63) <= value < 2**63 or value != int(value):
                    raise ValueError("Expected a signed 64-bit integer.")
                value = int(value)
            expected = {"kind": kind, "value": str(value)}
        tests.append({"id": f"case{index}", "kind": "dev model",
                      "input": {"measure": {"name": case["measure"], "filters": case.get("filters", [])}},
                      "expect": {"value": expected}})
    Path("cases.json").write_text(json.dumps({"cases": tests}), encoding="utf-8")
    result = subprocess.run([os.environ["EVAL_BINARY"], "test", "cases.json", "--edits", "definition",
                             "--service", os.environ["EVAL_WORKSPACE"], model, "--format", "summary"],
                            capture_output=True, encoding="utf-8", timeout=60)
    if result.returncode not in (0, 1, 2) or not result.stdout:
        raise RuntimeError("test process failed")
    return result.stdout


class Trial:
    def __init__(self, arm, model, allowed):
        self.arm, self.model, self.allowed = arm, model, allowed
        self.files = {p.relative_to("definition").as_posix(): p
                      for p in Path("definition").rglob("*.tmdl")}
        self.original = self.files["tables/Dispatch.tmdl"].read_text(encoding="utf-8")

    def call(self, name, args):
        if name not in ARMS[self.arm]:
            raise ValueError("Tool unavailable")
        if name == "files":
            return sorted(self.files)
        if name == "read":
            if args["file"] not in self.files:
                raise ValueError("Use a file ID from files.")
            return self.files[args["file"]].read_text(encoding="utf-8")
        if name == "search":
            offset = max(0, args.get("offset", 0))
            matches = [f"{key}:{line}" for key in sorted(self.files)
                       for line in self.files[key].read_text(encoding="utf-8").splitlines()
                       if args["text"].casefold() in line.casefold()]
            return {"total": len(matches), "lines": matches[offset:offset+100]}
        if name == "save":
            validate(args["edits"], self.allowed)
            if args["status"] not in ("done", "unsure"):
                raise ValueError("Choose done or unsure.")
            text = self.original
            for key, body in args["edits"].items():
                prefix = f"\tmeasure '{key}' = "
                text = text.replace(prefix + self.allowed[key] + "\n", prefix + body + "\n")
            self.files["tables/Dispatch.tmdl"].write_text(text, encoding="utf-8")
            Path("answer.json").write_text(json.dumps(args), encoding="utf-8")
            return "Saved. Last save counts."
        if name == "query":
            with connect(self.model) as execute:
                return execute(args["query"])
        if name == "test":
            return suite(args["cases"], self.model)
        if args.keys() & {"target", "roles", "asUser", "timeoutMs", "maxRows", "maxQueries"}:
            raise ValueError("Target, identity and limits are fixed.")
        if name in LIVE:
            args = {**args, "target": {"workspace": os.environ["EVAL_WORKSPACE"], "model": self.model},
                    "maxRows": 100, "timeoutMs": 30000}
        result = native("tools/call", {"name": name, "arguments": args})
        if result.get("isError"):
            raise ValueError(result["content"][0]["text"])
        return result["content"][0]["text"]


def serve(trial):
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request:
            continue
        reply = {"jsonrpc": "2.0", "id": request["id"]}
        method = request["method"]
        if method == "initialize":
            reply["result"] = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                               "serverInfo": {"name": "lab", "version": "1"}}
        elif method == "tools/list":
            reply["result"] = {"tools": catalog(trial.arm, trial.allowed)}
            Path("ready").touch()
        elif method == "tools/call":
            params = request["params"]
            name = params["name"]
            with open("calls.jsonl", "a", encoding="utf-8") as log:
                print(json.dumps(name), file=log)
            try:
                value = trial.call(name, params.get("arguments", {}))
                text = value if isinstance(value, str) else json.dumps(value, separators=(",", ":"))
                error = False
            except (KeyError, ValueError, TypeError, subprocess.SubprocessError, RuntimeError) as exc:
                text = str(exc) if isinstance(exc, ValueError) else f"Tool failed: {type(exc).__name__}"
                error = True
            for private in (trial.model, os.environ.get("EVAL_WORKSPACE")):
                if private:
                    text = text.replace(private, "<fixture>")
            text = re.sub(r"(?i)[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}", "<id>", text)
            reply["result"] = {"content": [{"type": "text", "text": text}], "isError": error}
        elif method == "ping":
            reply["result"] = {}
        else:
            reply["error"] = {"code": -32601, "message": "Unknown method"}
        print(json.dumps(reply), flush=True)


if __name__ == "__main__":
    serve(Trial(sys.argv[1], os.environ.get("EVAL_MODEL"), json.loads(sys.argv[2])))
