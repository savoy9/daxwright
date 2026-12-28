"""One fixed-target MCP server. Reuse round two's transport, receipts and file API."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import sys
import time

from cases import MEASURES, ROOT
import lab
import scenarios
import tools
from service import connect


COMMON = ("files", "read", "search", "draft", "submit")
LIVE = tools.LIVE + ("profile",)
ARMS = {"files": COMMON, "query": COMMON + ("query",),
        "daxwright": COMMON + tools.OFFLINE + LIVE}
FIXED = lab.FIXED | {"clearCache"}


def server(arm, task):
    return [sys.executable, str(ROOT / "boundary.py"), arm, task]


def guard(args):
    # Apply to every DAX-bearing field, including nested comparison and debugger inputs.
    if isinstance(args, (dict, list)):
        for value in args.values() if isinstance(args, dict) else args:
            guard(value)
    elif isinstance(args, str) and re.search(
            r"(?i)\b(?:info|username|userprincipalname|userobjectid|customdata|"
            r"userculture|connectionproperty|externalmeasure)\b", args):
        raise ValueError("No service metadata, external models or identity functions.")


def catalog(arm, task, native):
    result = [t for t in tools.catalog("files", {}) if t["name"] != "save"]
    result.append(tools.schema("draft", "Replace the local draft with one line of DAX, no assignment "
                               "or comments. Live data stays original.", {
        "measure": {"type": "string", "enum": list(MEASURES[task])},
        "body": {"type": "string", "minLength": 1, "maxLength": 6000}},
        "measure", "body"))
    fields = {"status": {"type": "string", "enum": ["done", "unsure"]}}
    if task != "easy":
        fields["explanation"] = tools.TEXT
    if task == "ledger":
        fields["codes"] = {"type": "string", "description": "Comma-separated Code integers to negate."}
    result.append(tools.schema("submit", "Freeze the last draft and stop. Only acceptance counts; "
                               "after a rejection, correct the input and submit again.", fields, *fields))
    if arm == "query":
        result.append(tools.schema("query", "Execute DAX on the original model. DEFINE MEASURE "
                                   "supported. Returns elapsedMs and up to 100 rows across result sets.",
                                   {"query": tools.TEXT}, "query"))
    if native:
        for tool in native.tools:
            if tool["name"] not in LIVE + tools.OFFLINE:
                continue
            tool.pop("outputSchema", None)
            tools.offline_check(tool)
            if tool["name"] in LIVE:
                spec = tool["inputSchema"]
                for key in FIXED:
                    spec["properties"].pop(key, None)
                spec["required"] = [k for k in spec.get("required", []) if k not in FIXED]
                spec.get("$defs", {}).pop("Model", None)
                tool["description"] += " Fixed target; edits:true previews the draft."
                if tool["name"] == "profile":
                    tool["description"] = tool["description"].replace(
                        "Warm by default; clearCache affects everyone using the model.", "Warm only.")
            result.append(tool)
    if {t["name"] for t in result} != set(ARMS[arm]):
        raise RuntimeError("Incomplete lab catalog")
    return result


class Trial(lab.Lab):
    def __init__(self, stack, arm, task):
        tools.Trial.__init__(self, arm, os.getenv("EVAL_MODEL"), MEASURES[task])
        self.stack, self.task = stack, task
        self.query = self.native = self.draft = None
        self.sources = {self.files["tables/Dispatch.tmdl"]: self.original}
        if arm == "daxwright":
            private = Path(os.environ["EVAL_SOURCE"])
            source = private / "tables" / "Dispatch.tmdl"
            self.sources[source] = source.read_text(encoding="utf-8")
            self.native = lab.Channel(stack, [os.environ["EVAL_BINARY"], "mcp", str(private)])
            self.offline = lab.Channel(stack, [os.environ["EVAL_BINARY"], "mcp", "definition"])
        self.catalog = catalog(arm, task, self.native)
        self.fields = next(t for t in self.catalog if t["name"] == "submit")["inputSchema"]["properties"]

    def call(self, name, args):
        if name not in ARMS[self.arm] or not isinstance(args, dict):
            raise ValueError("Use an available tool with named arguments.")
        if Path("answer.json").exists():
            raise ValueError("Already submitted.")
        if name in ("files", "read", "search"):
            return tools.Trial.call(self, name, args)
        if name == "submit":
            if not self.draft:
                raise ValueError("Draft a replacement before submitting.")
            if args.keys() != self.fields.keys():
                raise ValueError("Supply exactly these fields: " + ", ".join(self.fields))
            if args["status"] not in ("done", "unsure"):
                raise ValueError("Choose done or unsure for status.")
            for field, value in args.items():
                if not isinstance(value, str) or not value.strip():
                    raise ValueError(f"Supply nonempty text for {field}.")
            if self.task == "ledger" and not re.fullmatch(r"\s*[+-]?\d+(?:\s*,\s*[+-]?\d+)*\s*", args["codes"]):
                raise ValueError("Pass comma-separated integer codes.")
            with Path("pending.json").open("x", encoding="utf-8") as out:
                json.dump({"edits": self.draft, **args}, out)
            return "Accepted."
        guard(args)
        if name == "draft":
            if args.keys() != {"measure", "body"} or not isinstance(args["measure"], str):
                raise ValueError("Supply measure (editable name) and body (DAX expression).")
            key, body = args["measure"], args["body"]
            if not isinstance(body, str) or not body.strip() or len(body) > 6000:
                raise ValueError("Supply a nonempty DAX body of at most 6000 characters.")
            scenarios.validate({key: body}, self.allowed)
            if body.lstrip().startswith("="):
                raise ValueError("Supply the expression, not the assignment.")
            prefix = f"\tmeasure '{key}' = "
            for path, original in self.sources.items():
                path.write_text(original.replace(prefix + self.allowed[key] + "\n", prefix + body + "\n"),
                                encoding="utf-8")
            self.draft = {key: body}
            return "Drafted " + key + ". Not submitted."
        if name == "query":
            if self.query is None:
                self.query = self.stack.enter_context(connect(self.model))
                if "error" in self.query("EVALUATE {1}"):
                    raise RuntimeError("Connection warm-up failed")
            start = time.perf_counter_ns()
            result = self.query(args["query"])
            result["elapsedMs"] = (time.perf_counter_ns() - start) / 1e6
            if "error" in result:
                raise ValueError(json.dumps(result))
            return result
        if args.keys() & FIXED:
            raise ValueError("Target, identity, budgets and warm cache policy are fixed.")
        if name in tools.OFFLINE:
            return self.offline.call(name, **args)
        return self.native.call(name, **args, target={"workspace": os.environ["EVAL_WORKSPACE"],
                                                      "model": self.model},
                                maxRows=100 if name in ("run", "equiv") else 2000,
                                timeoutMs=45000 if name == "profile" else 30000)

    def invoke(self, params):
        reply = super().invoke(params)
        if params["name"] == "submit" and not reply["isError"]:
            # The completed receipt and frozen answer precede notification. Never return
            # control to a paid client for another model turn.
            Path("pending.json").rename("answer.json")
            if os.getenv("EVAL_STOP_ON_SUBMIT"):
                time.sleep(300)
        return reply


if __name__ == "__main__":
    with ExitStack() as stack:
        lab.serve(Trial(stack, *sys.argv[1:]))
