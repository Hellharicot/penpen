"""A language server for the tests. It only knows `def` at the start of a line, and finds
no reference until it has "indexed" the project. Like rust-analyzer at times, it answers
null to the first question of each kind about a file."""

import json
import pathlib
import re
import sys
import threading
import time
import urllib.parse

lock = threading.Lock()
opened = {}
asked = set()
root = None
ready_at = None
options = {}


def send(message):
    body = json.dumps({"jsonrpc": "2.0", **message}).encode()
    with lock:
        sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        sys.stdout.buffer.flush()


def read_message():
    length = None
    while line := sys.stdin.buffer.readline().strip():
        length = int(line.split(b":")[1])
    return length and json.loads(sys.stdin.buffer.read(length))


def progress(kind):
    send({"method": "$/progress", "params": {"token": 1, "value": {"kind": kind}}})


def index(seconds):
    progress("begin")
    time.sleep(seconds)
    progress("end")


def place(line, start, end_line, end):
    return {
        "start": {"line": line, "character": start},
        "end": {"line": end_line, "character": end},
    }


def symbols(text):
    lines = text.splitlines()
    starts = [i for i, line in enumerate(lines) if line.startswith("def ")]
    for start, after in zip(starts, starts[1:] + [len(lines)]):
        name = re.match(r"def (\w+)", lines[start])[1]
        yield {
            "name": name,
            "kind": 12,
            "range": place(start, 0, after - 1, 99),
            "selectionRange": place(start, 4, start, 4 + len(name)),
        }


def definitions():
    for path in sorted(root.glob("*.py")):
        for symbol in symbols(path.read_text()):
            yield {"uri": path.as_uri(), **symbol}


def uses(name):
    texts = {v.as_uri(): v.read_text() for v in root.glob("*.py")}
    for uri, text in sorted(texts.items()):
        for i, line in enumerate(text.splitlines()):
            for found in re.finditer(rf"\b{name}\b", line):
                yield uri, i, found.start(), found.end()


def calls(from_name=None, to_name=None):
    """Each function with the lines where it calls `to_name`, or is called by `from_name`."""
    if time.time() < ready_at:
        return
    found = list(definitions())
    for caller in found:
        for called in found:
            if from_name not in (None, caller["name"]) or to_name not in (None, called["name"]):
                continue
            first, last = (caller["range"][v]["line"] for v in ("start", "end"))
            ranges = [
                place(line, start, line, end)
                for uri, line, start, end in uses(called["name"])
                if uri == caller["uri"] and first < line <= last
            ]
            if ranges:
                yield {"from": caller, "to": called, "fromRanges": ranges}


def rename(params):
    line = params["position"]["line"]
    uri = params["textDocument"]["uri"]
    name = next(
        v["name"]
        for v in definitions()
        if v["uri"] == uri and v["range"]["start"]["line"] == line
    )
    changes = {}
    for uri, line, start, end in uses(name):
        edit = {"range": place(line, start, line, end), "newText": params["newName"]}
        changes.setdefault(uri, []).append(edit)
    return {"changes": changes}


def references(params):
    if time.time() < ready_at or options.get("is_blind"):
        return []
    texts = {v.as_uri(): v.read_text() for v in root.glob("*.py")}
    texts.update(opened)
    line = texts[params["textDocument"]["uri"]].splitlines()[params["position"]["line"]]
    name = re.match(r"def (\w+)", line)[1]
    return [
        {"uri": uri, "range": place(i, 0, i, 1)}
        for uri, text in texts.items()
        for i, line in enumerate(text.splitlines())
        if re.search(rf"\b{name}\b", line) and not line.startswith("def ")
    ]


while message := read_message():
    method, params = message.get("method"), message.get("params", {})
    result = None
    if method == "initialize":
        root = pathlib.Path(urllib.parse.unquote(params["rootUri"][len("file://") :]))
        options = params["initializationOptions"]
        seconds = options["indexing_secs"]
        ready_at = time.time() + seconds
        threading.Thread(target=index, args=[seconds], daemon=True).start()
        providers = ["documentSymbolProvider", "referencesProvider", "renameProvider"]
        providers += ["callHierarchyProvider"] * options["has_calls"]
        result = {"capabilities": dict.fromkeys(providers, True)}
    elif method == "initialized" and "problem" in options:
        status = {"health": "error", "quiescent": True, "message": options["problem"]}
        send({"method": "experimental/serverStatus", "params": status})
    elif method == "textDocument/didOpen":
        opened[params["textDocument"]["uri"]] = params["textDocument"]["text"]
    elif method == "textDocument/didChange":
        opened[params["textDocument"]["uri"]] = params["contentChanges"][0]["text"]
    elif method == "textDocument/didClose":
        del opened[params["textDocument"]["uri"]]
    elif method == "textDocument/documentSymbol":
        result = list(symbols(opened[params["textDocument"]["uri"]]))
    elif method == "textDocument/references":
        result = references(params)
    elif method == "textDocument/prepareCallHierarchy":
        position = params["position"]["line"]
        result = [
            v
            for v in definitions()
            if v["uri"] == params["textDocument"]["uri"]
            and v["range"]["start"]["line"] == position
        ]
    elif method == "callHierarchy/incomingCalls":
        result = list(calls(to_name=params["item"]["name"]))
    elif method == "callHierarchy/outgoingCalls":
        result = list(calls(from_name=params["item"]["name"]))
    elif method == "textDocument/rename":
        result = rename(params)
    elif method == "exit":
        break
    if method and method.startswith("textDocument/") and "id" in message:
        question = (method, params["textDocument"]["uri"])
        if question not in asked:
            asked.add(question)
            result = None
    if "id" in message and method:
        send({"id": message["id"], "result": result})
