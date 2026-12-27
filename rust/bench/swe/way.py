#!/usr/bin/env python3
"""The way from the task containers to this machine's cdeck router: model requests only, over one socket file that only
this user can open, so nothing listens on a network. The router's token is added here: nothing in a container holds a
login or a token. Which account answers is the router's choice.

    python3 way.py SOCKET PROFILE      PROFILE names the sessions; one that serves no Claude work leaves the choice free
"""

import http.client
import http.server
import os
import pathlib
import socket
import socketserver
import sys
import time

HOME = pathlib.Path(os.environ.get("CDECK_HOME") or pathlib.Path.home() / ".cdeck")
PORT = 34317
PATHS = {"/v1/messages", "/v1/messages/count_tokens"}
DROP = {
    "host",
    "authorization",
    "x-api-key",
    "connection",
    "proxy-connection",
    "keep-alive",
    "transfer-encoding",
    "content-length",
    "cookie",
    "accept-encoding",
}
KEPT = {"x-cdeck-why", "x-cdeck-session"}


def passed_on(headers, token: str, profile: str, length: int) -> dict:
    """The request's headers as the router outside gets them: no login of the container, no word of its own router."""
    own = {k: v for k, v in headers if not k.lower().startswith("x-cdeck-") or k.lower() in KEPT}
    out = {k: v for k, v in own.items() if k.lower() not in DROP}
    out |= {"Host": f"127.0.0.1:{PORT}", "x-cdeck-token": token, "x-cdeck-profile": profile}
    return out | {"Content-Length": str(length)}


class Way(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def address_string(self):
        return "container"

    def say(self, *words):
        print(time.strftime("%T"), *words, flush=True)

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        path = self.path.split("?")[0]
        if path not in PATHS or self.headers.get("transfer-encoding"):
            return self.no()
        far = http.client.HTTPConnection("127.0.0.1", PORT, timeout=900)
        began = time.time()
        try:
            far.request("POST", self.path, body, passed_on(self.headers.items(), *self.server.known, len(body)))
            got = far.getresponse()
            self.answer(got)
            self.say(path, got.status, got.getheader("x-cdeck-target"), round(time.time() - began, 1))
        except (OSError, http.client.HTTPException) as error:
            self.say("broken", type(error).__name__)
            self.close_connection = True
        finally:
            far.close()

    def answer(self, got):
        self.send_response(got.status)
        for k, v in got.getheaders():
            if k.lower() not in DROP and not k.lower().startswith(("anthropic-ratelimit", "x-cdeck-")):
                self.send_header(k, v)
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        while piece := got.read1(65536):
            self.wfile.write(b"%x\r\n%s\r\n" % (len(piece), piece))
            self.wfile.flush()
        self.wfile.write(b"0\r\n\r\n")

    def no(self):
        self.say("refused", self.command, self.path[:80])
        self.send_response(404)
        self.send_header("Content-Length", "0")
        self.end_headers()

    do_GET = do_HEAD = do_PUT = do_DELETE = no


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True

    def get_request(self):
        near, _ = self.socket.accept()
        return near, ("container", 0)


def main(at: str, profile: str) -> None:
    pathlib.Path(at).unlink(missing_ok=True)
    old = os.umask(0o177)
    server = Server(at, Way)
    os.umask(old)
    server.known = ((HOME / "router/token").read_text().strip(), profile)
    assert server.socket.family == socket.AF_UNIX
    server.serve_forever()


if __name__ == "__main__":
    main(*sys.argv[1:3])
