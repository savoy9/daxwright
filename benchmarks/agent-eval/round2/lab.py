"""Round two MCP boundary. One process and one warm connection per trial."""

from contextlib import contextmanager, ExitStack
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from tasks import CELLS, MEASURES, ROOT
from scenarios import validate
from service import connect, receive, send
import tools


ARMS = {arm: tuple(n for n in names if n != "save") + ("draft", "submit")
        for arm, names in tools.ARMS.items()}
FIXED = {"target", "roles", "asUser", "timeoutMs", "maxRows", "maxQueries"}
INIT = {"protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "round2", "version": "1"}}


def server(arm, task):
    return [sys.executable, str(ROOT / "lab.py"), arm, task]


@contextmanager
def workspace():
    trial = tempfile.TemporaryDirectory()
    try:
        yield Path(trial.name)
    finally:
        # A Windows child can briefly retain the cwd even after the launcher exits.
        for attempt in range(21):
            try:
                trial.cleanup()
                break
            except PermissionError as error:
                if getattr(error, "winerror", None) != 32 or attempt == 20:
                    raise
                time.sleep(0.1)


class Channel:
    """Serial stdio client shared by the native adapter and scripted solvers."""

    def __init__(self, stack, command, **options):
        self.process = stack.enter_context(subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8", **options))
        stack.callback(self.process.stdin.close)
        self.sequence = 0
        self.request("initialize", INIT)
        send(self.process, {"jsonrpc": "2.0", "method": "notifications/initialized"})
        self.tools = self.request("tools/list", {})["tools"]

    def request(self, method, params):
        self.sequence += 1
        send(self.process, {"jsonrpc": "2.0", "method": method, "params": params, "id": self.sequence})
        reply = receive(self.process)
        if reply["id"] != self.sequence:
            raise RuntimeError("MCP response out of sequence")
        if "error" in reply:
            raise ValueError(reply["error"]["message"])
        return reply["result"]

    def call(self, name, /, **args):
        result = self.request("tools/call", {"name": name, "arguments": args})
        text = result["content"][0]["text"]
        if result["isError"]:
            raise ValueError(text)
        return text


def submission(task):
    draft = tools.schema("draft", "Stage or replace ONE measure locally. Body is DAX, not JSON. "
                         "Other drafts remain. Use its original body to undo a change.", {
                             "measure": {"type": "string", "enum": list(MEASURES[task])},
                             "body": {"type": "string", "minLength": 1, "maxLength": 6000}},
                         "measure", "body")
    fields = {"status": {"type": "string", "enum": ["done", "unsure"]}}
    if task != "easy":
        fields.update(observed={"type": "number"}, explanation={"type": "string", "minLength": 1})
    if task == "rewrite":
        fields["location"] = {"type": "string", "enum": [f"{d}/{s}" for d, s in CELLS]}
    return [draft, tools.schema("submit", "Finalize all drafts once. No further calls or changes.",
                                fields, *fields)]


class Lab(tools.Trial):
    def __init__(self, stack, arm, task):
        super().__init__(arm, os.getenv("EVAL_MODEL"), MEASURES[task])
        self.stack, self.task = stack, task
        self.query = None
        self.drafts = {}
        self.forms = submission(task)
        self.catalog = [t for t in tools.catalog(arm, self.allowed) if t["name"] != "save"]
        self.catalog.extend(self.forms)
        if arm == "daxwright":
            self.native = Channel(stack, [os.environ["EVAL_BINARY"], "mcp", "definition"])

    def edit(self, name, args):
        spec = self.forms[int(name == "submit")]["inputSchema"]["properties"]
        if args.keys() != spec.keys():
            raise ValueError(f"Pass these fields directly to {name}: {', '.join(spec)}.")
        for key, field in spec.items():
            value = args[key]
            if "enum" in field:
                if value not in field["enum"]:
                    raise ValueError(f"{key}: choose one of {', '.join(field['enum'])}.")
            elif field["type"] == "number":
                if type(value) not in (float, int) or not math.isfinite(value):
                    raise ValueError(f"{key}: pass a finite number, not a string.")
            elif not isinstance(value, str) or not value.strip():
                raise ValueError(f"{key}: supply nonempty text.")
        if name == "submit":
            if not self.drafts:
                raise ValueError("Use draft with measure and body before submit.")
            with Path("answer.json").open("x", encoding="utf-8") as answer:
                json.dump({"edits": self.drafts, **args}, answer, allow_nan=False)
            return "Submitted. Stop now."
        key = args["measure"]
        body = " ".join(args["body"].strip().splitlines())
        if body.startswith(("=", "{", "[" + key + "] =")):
            raise ValueError("body: supply just the DAX expression, no assignment or JSON.")
        validate({key: body}, self.allowed)
        patch = self.drafts | {key: body}
        text = self.original
        for measure, expression in patch.items():
            prefix = f"\tmeasure '{measure}' = "
            text = text.replace(prefix + self.allowed[measure] + "\n", prefix + expression + "\n")
        self.files["tables/Dispatch.tmdl"].write_text(text, encoding="utf-8")
        self.drafts = patch
        return "Drafted: " + ", ".join(patch) + ". Not submitted."

    def call(self, name, args):
        if Path("answer.json").exists():
            raise ValueError("Already submitted. Stop now.")
        if not isinstance(args, dict):
            raise ValueError("Pass named fields directly, not a JSON string.")
        if name not in ARMS[self.arm]:
            raise ValueError("Tool unavailable")
        if name in ("draft", "submit"):
            return self.edit(name, args)
        if name == "query":
            if self.query is None:
                self.query = self.stack.enter_context(connect(self.model))
            result = self.query(args["query"])
            if "error" in result:
                raise ValueError(result["error"])
            return result
        if name in tools.LIVE:
            if args.keys() & FIXED:
                raise ValueError("Target, identity and limits are fixed.")
            # Debuggers charge the visual again for each internal replay.
            rows = 100 if name in ("run", "equiv") else 2000
            args = {**args, "target": {"workspace": os.environ["EVAL_WORKSPACE"], "model": self.model},
                    "maxRows": rows, "timeoutMs": 30000}
        if name in tools.LIVE + tools.OFFLINE:
            return self.native.call(name, **args)
        result = super().call(name, args)
        if name == "test" and "Run incomplete." in result:
            raise ValueError(result)
        return result

    def invoke(self, params):
        name = params["name"]
        start = time.monotonic_ns()
        with Path("calls.jsonl").open("a", encoding="utf-8") as log:
            print(json.dumps({"name": name, "start_ns": start}), file=log, flush=True)
            try:
                value = self.call(name, params.get("arguments", {}))
                text = value if isinstance(value, str) else json.dumps(value, separators=(",", ":"))
                error = False
            except (KeyError, ValueError, TypeError, OverflowError, subprocess.SubprocessError,
                    RuntimeError) as exc:
                text = str(exc) if isinstance(exc, ValueError) else f"Tool failed: {type(exc).__name__}"
                error = True
            for private in (self.model, os.getenv("EVAL_WORKSPACE")):
                if private:
                    text = text.replace(private, "<fixture>")
            text = re.sub(r"(?i)[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}", "<id>", text)
            print(json.dumps({"end_ns": time.monotonic_ns(), "error": error,
                              "bytes": len(text.encode())}), file=log)
        return {"content": [{"type": "text", "text": text}], "isError": error}


def serve(lab):
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request:
            continue
        reply = {"jsonrpc": "2.0", "id": request["id"]}
        method = request["method"]
        if method == "initialize":
            reply["result"] = {"protocolVersion": INIT["protocolVersion"], "capabilities": {"tools": {}},
                               "serverInfo": {"name": "lab", "version": "2"}}
        elif method == "tools/list":
            reply["result"] = {"tools": lab.catalog}
            Path("ready").touch()
        elif method == "tools/call":
            reply["result"] = lab.invoke(request["params"])
        elif method == "ping":
            reply["result"] = {}
        else:
            reply["error"] = {"code": -32601, "message": "Unknown method"}
        print(json.dumps(reply), flush=True)


if __name__ == "__main__":
    with ExitStack() as stack:
        serve(Lab(stack, *sys.argv[1:]))
