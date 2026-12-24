#!/usr/bin/env python3
"""Scripted fake LSP server for wf-lsp integration tests.

Speaks Content-Length framed JSON-RPC on stdio: answers initialize with
a fixed capability set, publishes one diagnostic on didOpen, answers
hover, and echoes shutdown/exit. It exists so the framing, correlation
and document-sync paths can be exercised without a real toolchain.
"""

import json
import sys


def read_message(stream):
    headers = {}
    while True:
        line = stream.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        name, _, value = line.decode("ascii").partition(":")
        headers[name.strip().lower()] = value.strip()
    length = int(headers["content-length"])
    body = stream.read(length)
    return json.loads(body.decode("utf-8"))


def write_message(stream, payload):
    body = json.dumps(payload).encode("utf-8")
    stream.write(b"Content-Length: " + str(len(body)).encode("ascii") + b"\r\n\r\n" + body)
    stream.flush()


def main():
    stream = sys.stdin.buffer
    out = sys.stdout.buffer
    while True:
        message = read_message(stream)
        if message is None:
            return 0
        method = message.get("method")
        msg_id = message.get("id")
        params = message.get("params") or {}

        if method == "initialize":
            write_message(out, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "result": {
                    "capabilities": {
                        "textDocumentSync": 2,
                        "hoverProvider": True,
                        "positionEncoding": "utf-16",
                    }
                },
            })
        elif method == "textDocument/didOpen":
            uri = (params.get("textDocument") or {}).get("uri", "")
            version = (params.get("textDocument") or {}).get("version", 1)
            write_message(out, {
                "jsonrpc": "2.0",
                "method": "textDocument/publishDiagnostics",
                "params": {
                    "uri": uri,
                    "version": version,
                    "diagnostics": [{
                        "range": {"start": {"line": 0, "character": 0},
                                  "end": {"line": 0, "character": 4}},
                        "severity": 1,
                        "message": "fake diagnostic",
                        "source": "fake-lsp",
                    }],
                },
            })
        elif method == "textDocument/completion" and msg_id is not None:
            write_message(out, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "result": {
                    "isIncomplete": False,
                    "items": [{
                        "label": "fake_completion",
                        "kind": 3,
                        "detail": "unresolved detail",
                    }],
                },
            })
        elif method == "completionItem/resolve" and msg_id is not None:
            resolved = dict(params)
            resolved["detail"] = "resolved detail"
            resolved["documentation"] = {
                "kind": "markdown",
                "value": "resolved documentation",
            }
            write_message(out, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "result": resolved,
            })
        elif method == "textDocument/hover" and msg_id is not None:
            write_message(out, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "result": {"contents": {"kind": "plaintext", "value": "fake hover"}},
            })
        elif method == "shutdown" and msg_id is not None:
            write_message(out, {"jsonrpc": "2.0", "id": msg_id, "result": None})
        elif method == "exit":
            return 0


if __name__ == "__main__":
    sys.exit(main())
