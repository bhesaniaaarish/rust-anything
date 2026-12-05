import json
import os
import sys
import uuid
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from urllib.parse import unquote

mode = sys.argv[1] if len(sys.argv) > 1 else "correct"
items = {}
Path("started").touch()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        if self.path == "/items":
            item = {"id": str(uuid.uuid4()), "state": "open"}
            items[item["id"]] = item
            self.answer(201, item)
            return
        _, _, identifier, action = self.path.split("/")
        item = items.get(unquote(identifier))
        if item is None:
            self.answer(404, {})
            return
        if action == "close" and mode != "broken_close":
            item["state"] = "closed"
        if action == "delete":
            Path("deleted").touch()
            del items[item["id"]]
        self.answer(500 if mode == "bad_status" else 200, {"accepted": True})

    def do_GET(self):
        item = items.get(unquote(self.path.removeprefix("/items/")))
        if item is None:
            self.answer(404, {})
            return
        body = dict(item)
        if mode == "wrong_ref":
            body["id"] = "another-item"
        self.answer(200, body)


HTTPServer(("127.0.0.1", int(os.environ["PORT"])), Handler).serve_forever()
