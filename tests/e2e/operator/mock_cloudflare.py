"""A stand-in for Cloudflare's range API (GET /client/v4/ips), for end-to-end tests. Standard library only.

POST /_set with a JSON object replaces any of: ipv4, ipv6 (lists), status (HTTP status to answer with).

  python3 mock_cloudflare.py PORT
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

STATE = {
    "status": 200,
    "ipv4": ["173.245.48.0/20", "103.21.244.0/22", "103.22.200.0/22", "104.16.0.0/13"],
    "ipv6": ["2400:cb00::/32", "2606:4700::/32"],
    "version": 1,
}


class Handler(BaseHTTPRequestHandler):
    def _send(self, code, body):
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path != "/client/v4/ips":
            return self._send(404, {"success": False, "errors": [{"message": "not found"}]})
        if STATE["status"] != 200:
            return self._send(STATE["status"], {"success": False, "errors": [{"message": "unavailable"}]})
        self._send(200, {
            "success": True, "errors": [], "messages": [],
            "result": {"ipv4_cidrs": STATE["ipv4"], "ipv6_cidrs": STATE["ipv6"], "etag": f"v{STATE['version']}"},
        })

    def do_POST(self):
        if self.path != "/_set":
            return self._send(404, {})
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", "0"))) or b"{}")
        for k in ("ipv4", "ipv6", "status"):
            if k in body:
                STATE[k] = body[k]
        STATE["version"] += 1
        self._send(200, STATE)

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
