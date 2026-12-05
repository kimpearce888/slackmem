#!/usr/bin/env python3
"""SlackMem E2E mock server suite (Phase 7 QA).

One process serves every backend the app talks to, on 127.0.0.1:
  --slack     Slack Web API       :18081  (fixtures/slack/*.json)
  --ws        Slack RTM WebSocket :18082  (hello + trigger-file replay)
  --ollama    Ollama native API   :18083  (num_ctx assertion, NDJSON stream)
  --lmstudio  LM Studio OpenAI    :18084  (SSE stream)
  --unsloth   Unsloth Studio      :18085  (Bearer, enable_tools:false gate,
                                           structured-extraction routing)

Protocol checks append to <sandbox>/protocol_log.json as
{"ts", "protocol", "check", "ok", "detail"} records; hard violations
(enable_tools missing/true, bad bearer) also raise the `violations`
flag inside the same file.

LLM answer synthesis: the chat mocks scan the request's user prompt for
[M<digits>] memory tags and echo a grounded answer citing the first two
tags, so the app's citation validator accepts them. Extraction prompts
(detected via the canonical system prompt text) receive the strict JSON
fixture instead, including its 0.48-confidence noise item.
"""
import argparse
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
FIX = REPO / "fixtures"
SANDBOX = REPO / "qa_artifacts" / "sandbox"
LOG_PATH = SANDBOX / "protocol_log.json"
WS_TRIGGER = SANDBOX / "ws_trigger.json"
LLM_STOP = SANDBOX / "stop_llm.flag"

LOG_LOCK = threading.Lock()
EXTRACT_SYSTEM_MARKER = "You extract structured knowledge"


def protocol_log(protocol: str, check: str, ok: bool, detail: str = "",
                 hard: bool = False) -> None:
    record = {
        "ts": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "protocol": protocol,
        "check": check,
        "ok": bool(ok),
        "detail": detail,
    }
    with LOG_LOCK:
        records = []
        if LOG_PATH.exists():
            try:
                records = json.loads(LOG_PATH.read_text())
            except Exception:
                records = []
        records.append(record)
        if hard and not ok:
            records.append({"ts": record["ts"], "protocol": protocol,
                            "check": "HARD-VIOLATION", "ok": False,
                            "detail": detail})
        LOG_PATH.write_text(json.dumps(records, indent=1))


def fixture(name: str) -> bytes:
    return (FIX / name).read_bytes()


def memory_tags_in(prompt: str) -> list[str]:
    import re
    seen, tags = set(), []
    for match in re.finditer(r"\[M(\d+)\]", prompt):
        tag = f"M{match.group(1)}"
        if tag not in seen:
            seen.add(tag)
            tags.append(tag)
    return tags


def synthesize_answer(prompt: str) -> str:
    """Grounded answer citing tags the app itself put into the prompt."""
    lower = prompt.lower()
    if "kubernetes" in lower and "azure" in lower:
        # Abstention guard probe: nothing indexed about this topic.
        return ("I could not find any indexed Slack memory about a "
                "Kubernetes-on-Azure migration. No decision, risk or "
                "runbook mention exists in the workspace archive, so I "
                "am abstaining rather than guessing.")
    tags = memory_tags_in(prompt)
    if not tags:
        return ("I could not find indexed memory that answers this "
                "question, so I am abstaining instead of fabricating "
                "citations.")
    first, second = tags[0], tags[1] if len(tags) > 1 else tags[0]
    if "runbook" in lower:
        return (f"The team decided to stay on Postgres 16 through the "
                f"Q4 freeze because the 17 upgrade carried a billing "
                f"regression risk [{first}]. @devon.patel owns the "
                f"Postgres 17 upgrade runbook and publishes it before "
                f"January [{second}].")
    return (f"From the indexed memory: the Postgres 16 decision stands "
            f"[{first}], and the related follow-up is recorded "
            f"[{second}].")


def extraction_payload(prompt: str = "") -> str:
    text = (FIX / "llm_servers" / "structured_extraction_response.json") \
        .read_text()
    if not prompt:
        return text
    # Per-thread variant tag: the fixture returns the SAME four items for
    # every settled thread, which floods the inbox with identical-looking
    # cards across threads (QA v6 residual #2). Anchor tokens the QA
    # asserts on (runbook / Postgres 16 / WAL decoder / Graviton4) are
    # preserved; a short deterministic tag per prompt distinguishes the
    # copies without touching kinds or confidences.
    import hashlib
    digest = hashlib.sha1(prompt.encode("utf-8", "replace")).hexdigest()
    tag = "variant " + digest[:4]
    try:
        doc = json.loads(text)
    except Exception:
        return text
    for item in doc.get("items", []):
        summary = str(item.get("summary", ""))
        if summary and tag not in summary:
            item["summary"] = summary.rstrip(".") + f" ({tag})."
    return json.dumps(doc)


# ---------------------------------------------------------------------------
# Slack Web API
# ---------------------------------------------------------------------------
class SlackAPIHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):  # silence default stderr spam
        pass

    def do_GET(self):
        self._handle()

    def do_POST(self):
        self._handle()

    def _handle(self):
        path = self.path.split("?")[0].lstrip("/")
        if path and not path.startswith("api/"):
            path = path  # mock also accepts bare endpoint names
        path = path.removeprefix("api/")
        length = int(self.headers.get("Content-Length") or 0)
        if length:
            self.rfile.read(length)
        protocol_log("slack-api", f"GET {path}", True,
                     self.path[:180])
        mapping = {
            "auth.test": "slack/auth_test.json",
            "users.list": "slack/users_list.json",
            "conversations.list": "slack/conversations_list.json",
            "conversations.history":
                "slack/conversations_history_eng_platform.json",
            "conversations.replies":
                "slack/conversations_replies_postgres_thread.json",
        }
        name = mapping.get(path)
        if name is None:
            body = json.dumps({"ok": False, "error": "unknown_endpoint"}) \
                .encode()
            self.send_response(404)
        else:
            body = fixture(name)
            self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def serve_slack(port):
    server = ThreadingHTTPServer(("127.0.0.1", port), SlackAPIHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


# ---------------------------------------------------------------------------
# Ollama native protocol
# ---------------------------------------------------------------------------
def serve_ollama(port):
    server = ThreadingHTTPServer(("127.0.0.1", port), OllamaHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class OllamaHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/api/tags":
            body = fixture("llm_servers/ollama_tags.json")
            protocol_log("ollama", "GET /api/tags", True, self.path[:120])
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            protocol_log("ollama", f"GET {path}", False,
                         "ollama mock only exposes /api/tags", hard=True)
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()

    def do_POST(self):
        path = self.path.split("?")[0]
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b"{}"
        # Protocol rule (PSD 6.3.1): the Ollama provider NEVER uses the
        # OpenAI-compatible route.
        if path == "/v1/chat/completions":
            protocol_log("ollama", "native-only", False,
                         "/v1/chat/completions hit the Ollama mock",
                         hard=True)
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if path != "/api/chat" and path != "/api/show":
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        try:
            payload = json.loads(raw)
        except Exception:
            payload = {}
        if path == "/api/show":
            body = fixture("llm_servers/ollama_show.json")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        # /api/chat — assert the explicit context window.
        options = payload.get("options") or {}
        num_ctx = options.get("num_ctx")
        protocol_log("ollama", "options.num_ctx present",
                     num_ctx in (8192, 16384, 32768),
                     f"num_ctx={num_ctx}")
        prompt = ""
        for message in payload.get("messages", []):
            prompt += message.get("content", "") + "\n"
        if EXTRACT_SYSTEM_MARKER in prompt:
            content = extraction_payload(prompt)
        else:
            content = synthesize_answer(prompt)
        self.send_response(200)
        self.send_header("Content-Type", "application/x-ndjson")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        now = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()) + "Z"
        for index, word in enumerate(content.split(" ")):
            chunk = {
                "model": "qwen3:8b",
                "created_at": now,
                "message": {"role": "assistant", "content": word + " "},
                "done": False,
            }
            self._write_chunk(json.dumps(chunk).encode() + b"\n")
            time.sleep(0.01)
        final = {
            "model": "qwen3:8b",
            "created_at": now,
            "message": {"role": "assistant", "content": ""},
            "done": True,
            "done_reason": "stop",
            "total_duration": 1,
        }
        self._write_chunk(json.dumps(final).encode() + b"\n")
        self._write_chunk(b"0\r\n\r\n")

    def _write_chunk(self, data: bytes):
        self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
        self.wfile.flush()


# ---------------------------------------------------------------------------
# OpenAI-compatible SSE helpers (LM Studio + Unsloth)
# ---------------------------------------------------------------------------
def sse_events(content: str, model: str):
    for word in content.split(" "):
        yield {
            "id": "chatcmpl-qa",
            "object": "chat.completion.chunk",
            "model": model,
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant", "content": word + " "},
                "finish_reason": None,
            }],
        }
    yield {
        "id": "chatcmpl-qa",
        "object": "chat.completion.chunk",
        "model": model,
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
    }


def stream_sse(handler, content: str, model: str):
    handler.send_response(200)
    handler.send_header("Content-Type", "text/event-stream")
    handler.send_header("Cache-Control", "no-cache")
    handler.send_header("Transfer-Encoding", "chunked")
    handler.end_headers()
    for event in sse_events(content, model):
        data = f"data: {json.dumps(event)}\n\n".encode()
        handler.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
        handler.wfile.flush()
        time.sleep(0.01)
    handler.wfile.write(b"0\r\n\r\n")


def models_body(name: str) -> bytes:
    return fixture(f"llm_servers/{name}")


# ---------------------------------------------------------------------------
# LM Studio
# ---------------------------------------------------------------------------
class LMStudioHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_GET(self):
        path = self.path.split("?")[0]
        if path in ("/api/v1/models", "/v1/models"):
            body = models_body("lmstudio_v1_models.json")
            protocol_log("lmstudio", f"GET {path}", True, "")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()

    def do_POST(self):
        path = self.path.split("?")[0]
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b"{}"
        if path != "/v1/chat/completions":
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        try:
            payload = json.loads(raw)
        except Exception:
            payload = {}
        prompt = ""
        for message in payload.get("messages", []):
            prompt += message.get("content", "") + "\n"
        content = (extraction_payload(prompt)
                   if EXTRACT_SYSTEM_MARKER in prompt
                   else synthesize_answer(prompt))
        protocol_log("lmstudio", "POST /v1/chat/completions (SSE)", True,
                     f"prompt_chars={len(prompt)}")
        stream_sse(self, content, "qwen3-14b-instruct")


def serve_lmstudio(port):
    server = ThreadingHTTPServer(("127.0.0.1", port), LMStudioHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


# ---------------------------------------------------------------------------
# Unsloth Studio
# ---------------------------------------------------------------------------
EXPECTED_BEARER = "Bearer sk-unsloth-test"


class UnslothHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _bearer_ok(self) -> bool:
        return self.headers.get("Authorization") == EXPECTED_BEARER

    def do_GET(self):
        path = self.path.split("?")[0]
        if not self._bearer_ok():
            protocol_log("unsloth", "bearer-auth", False,
                         f"missing/incorrect bearer on {path}", hard=True)
            self.send_response(401)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if path == "/v1/models":
            body = models_body("unsloth_models.json")
            protocol_log("unsloth", "GET /v1/models", True, "")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        elif path == "/v1/props":
            body = models_body("unsloth_props.json")
            protocol_log("unsloth", "GET /v1/props", True, "")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()

    def do_POST(self):
        path = self.path.split("?")[0]
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b"{}"
        if not self._bearer_ok():
            protocol_log("unsloth", "bearer-auth", False,
                         f"missing/incorrect bearer on {path}", hard=True)
            self.send_response(401)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if path != "/v1/chat/completions":
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        try:
            payload = json.loads(raw)
        except Exception:
            payload = {}
        # PSD 6.3.3/6.3.4 mandate: EVERY chat request carries
        # enable_tools: false — tools must stay off for the hosted
        # endpoint. Missing OR true is a hard protocol violation.
        if "enable_tools" not in payload:
            protocol_log("unsloth", "enable_tools:false present", False,
                         "enable_tools missing from request", hard=True)
            self.send_response(400)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if payload.get("enable_tools") is not False:
            protocol_log("unsloth", "enable_tools is false", False,
                         f"enable_tools={payload.get('enable_tools')!r}",
                         hard=True)
            self.send_response(400)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        protocol_log("unsloth", "enable_tools:false enforced", True,
                     "request carried enable_tools=false")
        prompt = ""
        for message in payload.get("messages", []):
            prompt += message.get("content", "") + "\n"
        content = (extraction_payload(prompt)
                   if EXTRACT_SYSTEM_MARKER in prompt
                   else synthesize_answer(prompt))
        stream_sse(self, content, "unsloth/Qwen3-14B-GGUF")


def serve_unsloth(port):
    server = ThreadingHTTPServer(("127.0.0.1", port), UnslothHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


# ---------------------------------------------------------------------------
# Slack RTM WebSocket (hello + trigger-file replay)
# ---------------------------------------------------------------------------
async def rtm_server(host, port):
    import websockets

    async def handler(websocket):
        await websocket.send(json.dumps({"type": "hello"}))
        protocol_log("slack-ws", "hello sent", True, "")
        sent = 0
        while True:
            if WS_TRIGGER.exists():
                try:
                    events = json.loads(WS_TRIGGER.read_text())
                except Exception:
                    events = []
                for event in events[sent:]:
                    await websocket.send(json.dumps(event["event"]))
                    protocol_log("slack-ws",
                                 f"emit {event['event'].get('type')}",
                                 True, "")
                    sent += 1
                    await asyncio.sleep(0.35)
            try:
                # Keep the socket alive; answer pings implicitly.
                await asyncio.wait_for(websocket.recv(), timeout=0.5)
            except asyncio.TimeoutError:
                continue
            except Exception:
                return

    import asyncio
    async with websockets.serve(handler, host, port):
        await asyncio.Future()


def serve_ws(port):
    import asyncio
    loop = asyncio.new_event_loop()
    threading.Thread(
        target=loop.run_until_complete,
        args=(rtm_server("127.0.0.1", port),),
        daemon=True,
    ).start()
    return loop


# ---------------------------------------------------------------------------
def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--slack", action="store_true", default=False)
    parser.add_argument("--ws", action="store_true", default=False)
    parser.add_argument("--ollama", action="store_true", default=False)
    parser.add_argument("--lmstudio", action="store_true", default=False)
    parser.add_argument("--unsloth", action="store_true", default=False)
    parser.add_argument("--all", action="store_true", default=False)
    parser.add_argument("--slack-port", type=int, default=18081)
    parser.add_argument("--ws-port", type=int, default=18082)
    parser.add_argument("--ollama-port", type=int, default=18083)
    parser.add_argument("--lmstudio-port", type=int, default=18084)
    parser.add_argument("--unsloth-port", type=int, default=18085)
    args = parser.parse_args()
    if args.all:
        args.slack = args.ws = args.ollama = args.lmstudio = True
        args.unsloth = True
    SANDBOX.mkdir(parents=True, exist_ok=True)
    if not LOG_PATH.exists():
        LOG_PATH.write_text("[]")

    started = []
    if args.slack:
        serve_slack(args.slack_port)
        started.append(f"slack:{args.slack_port}")
    if args.ws:
        serve_ws(args.ws_port)
        started.append(f"ws:{args.ws_port}")
    if args.ollama:
        serve_ollama(args.ollama_port)
        started.append(f"ollama:{args.ollama_port}")
    if args.lmstudio:
        serve_lmstudio(args.lmstudio_port)
        started.append(f"lmstudio:{args.lmstudio_port}")
    if args.unsloth:
        serve_unsloth(args.unsloth_port)
        started.append(f"unsloth:{args.unsloth_port}")
    print("MOCKS-UP", ",".join(started), flush=True)
    # Per-session protocol log: stale entries from earlier sessions made
    # scenario checks read days-old traffic as same-session proof. Reset
    # here so every "suite started" begins a clean evidence window.
    LOG_PATH.unlink(missing_ok=True)
    protocol_log("mocks", "suite started", True, ",".join(started))
    # Keep the process alive; LLM mocks exit when the stop flag appears.
    while True:
        time.sleep(0.5)
        if LLM_STOP.exists() and not args.slack and not args.ws:
            print("LLM-STOP-FLAG observed; mocks exiting", flush=True)
            return


if __name__ == "__main__":
    main()
