#!/usr/bin/env python3
"""Prove reuse and route isolation with a real local AnyTLS server and no WAN."""
import argparse
import base64
import contextlib
import hashlib
import json
import os
import secrets
import select
import socket
import socketserver
import struct
import subprocess
import tempfile
import threading
import time
from pathlib import Path

LOCAL = "127.0.0.1"


def wait(check, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if check():
            return
        time.sleep(0.15)
    raise AssertionError("transition timed out")


class Echo(socketserver.StreamRequestHandler):
    def handle(self):
        while line := self.rfile.readline(256):
            self.wfile.write(line)


class Relay(socketserver.StreamRequestHandler):
    """Count physical sessions, independently of application requests."""
    def handle(self):
        s = self.server
        if s.address_family == socket.AF_UNIX:
            if self.rfile.read(3) != b"\x05\x01\x00" or s.offline.is_set():
                return
            self.wfile.write(b"\x05\x00")
            req = self.rfile.read(10)
            if not req:
                return
            assert req == b"\x05\x01\x00\x01" + socket.inet_aton(LOCAL) + struct.pack("!H", s.port)
            if s.reject.is_set():
                return  # CONNECT refused, heartbeat remains healthy
            self.wfile.write(b"\x05\x00\x00\x01" + bytes(6))
            if s.blackhole.is_set():
                s.silent.set()
                self.connection.settimeout(7)
                try:
                    while self.connection.recv(65536):
                        pass
                except ConnectionResetError:
                    pass
                s.evicted.set()
                return
        with socket.create_connection(s.upstream, timeout=5) as out:
            s.dials += 1
            if s.address_family == socket.AF_UNIX:
                s.latest = self.connection
            while True:
                ready, _, _ = select.select([self.connection, out], [], [], 125)
                if not ready:
                    return
                for src in ready:
                    block = src.recv(65536)
                    if not block:
                        if s.address_family == socket.AF_UNIX and s.marked is self.connection:
                            s.drained.set()
                        return
                    (out if src is self.connection else self.connection).sendall(block)


def main(base, binary, core):
    env = {k: v for k, v in os.environ.items() if not k.startswith("MIHOTERM_")}
    env.update(TMPDIR=str(base), TOKIO_WORKER_THREADS="2", XDG_CACHE_HOME=str(base / "cache"))
    state, runtime = base / "state", base / "runtime"
    config = base / "config.toml"
    config.touch()
    cli = [binary, "--state-dir", state, "--runtime-dir", runtime, "--config", config]

    def run(*args):
        return subprocess.check_output(cli + list(args), env=env, text=True, timeout=20)

    def listen(server):
        server.daemon_threads = True
        server.dials = 0
        stack.enter_context(server)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        stack.callback(server.shutdown)
        return server

    def process(*args):
        child = stack.enter_context(subprocess.Popen(args, env=env, stdin=subprocess.PIPE,
                                                      stdout=subprocess.PIPE))
        stack.callback(child.terminate)
        return child

    @contextlib.contextmanager
    def stream():
        address = LOCAL, session["mixed_port"]
        auth = (session["proxy_username"] + ":" + session["proxy_password"]).encode()
        dst = ("%s:%d" % echo.server_address).encode()
        with socket.create_connection(address, timeout=5) as conn, conn.makefile("rwb", buffering=0) as fp:
            fp.write(b"CONNECT " + dst + b" HTTP/1.1\r\nHost: " + dst +
                     b"\r\nProxy-Authorization: Basic " + base64.b64encode(auth) + b"\r\n\r\n")
            assert b" 200 " in fp.readline()
            while fp.readline() not in (b"", b"\r\n"):
                pass
            yield fp

    def ping(fp):
        fp.write(b"echo\n")
        assert fp.readline() == b"echo\n"

    def burst(expected):
        for _ in range(5):
            with stream() as fp:
                ping(fp)
            time.sleep(0.15)
        actual = server.dials, desktop.dials
        assert actual == expected, (actual, expected)
        print("PASS five streams, cumulative (server, desktop) TCP dials", actual, flush=True)

    with contextlib.ExitStack() as stack:
        echo = listen(socketserver.ThreadingTCPServer((LOCAL, 0), Echo))
        server = listen(socketserver.ThreadingTCPServer((LOCAL, 0), Relay))
        with socket.socket() as reservation:
            reservation.bind((LOCAL, 0))
            server.upstream = reservation.getsockname()
        cert, key = base / "cert.pem", base / "key.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                        "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
                        "-keyout", key, "-out", cert], check=True, capture_output=True)
        password = secrets.token_hex(16)
        inbound = {"name": "test", "type": "anytls", "listen": LOCAL, "port": server.upstream[1],
                   "users": {"fixture": password}, "certificate": str(cert), "private-key": str(key)}
        path = base / "core.json"
        path.write_text(json.dumps({"listeners": [inbound], "rules": ["IP-CIDR,127.0.0.1/32,DIRECT", "MATCH,REJECT"]}))
        backend = process(core, "-d", base, "-f", path)
        def ready():
            assert backend.poll() is None, backend.stdout.read()
            with socket.socket() as sock:
                return sock.connect_ex(server.upstream) == 0

        wait(ready)
        leaf = {"name": "Edge", "type": "anytls", "port": server.server_address[1],
                "server": LOCAL, "password": password, "sni": "localhost",
                "idle-session-timeout": 120, "idle-session-check-interval": 60}
        profile = base / "profile.json"
        profile.write_text(json.dumps({"proxies": [leaf], "rules": ["MATCH,Edge"],
                                       "tls": {"custom-certifactes": [cert.read_text()],
                                               "custom-certificates": [cert.read_text()]}}))
        run("profile", "add", "test", "--file", profile)
        run("network", "peer", "--profile", "test", "--node", "Edge")
        run("start", "test", "--mihomo", core)
        stack.callback(run, "stop")
        session = json.loads((runtime / "session.json").read_text())
        run("select", "--group", "GLOBAL", "--proxy", "Edge")
        nonce = secrets.token_hex(8)
        desktop = listen(socketserver.ThreadingUnixStreamServer(str(state / (nonce + ".sock")), Relay))
        desktop.port = server.server_address[1]
        desktop.offline = threading.Event()
        desktop.reject = threading.Event()
        desktop.marked = None
        desktop.drained = threading.Event()
        desktop.blackhole = threading.Event()
        desktop.silent = threading.Event()
        desktop.evicted = threading.Event()
        desktop.upstream = server.upstream
        # Do not allow manual selection of the private desktop leg.
        hidden = "MihoTerm.Pool." + hashlib.sha256(b"Edge").hexdigest() + ".Desktop"
        blocked = subprocess.run(cli + ["select", "--group", "Edge", "--proxy", hidden],
                                 capture_output=True, env=env, timeout=10)
        assert blocked.returncode != 0 and b"managed automatically" in blocked.stderr
        burst((1, 0))
        owner = process(*cli, "network", "attach", nonce)
        assert select.select([owner.stdout], [], [], 5)[0] and owner.stdout.readline() == b"READY\n"
        stop = threading.Event()

        def heartbeat():
            while not stop.wait(2):
                owner.stdin.write(b"\x01")
                owner.stdin.flush()
                if owner.stdout.read(1) != b"\x01":
                    return

        threading.Thread(target=heartbeat, daemon=True).start()
        stack.callback(stop.set)
        wait(lambda: "via desktop" in run("network", "status"))
        burst((1, 1))
        with stream() as held:
            ping(held)
            desktop.offline.set()
            wait(lambda: "via server" in run("network", "status"))
            burst((1, 1))
            ping(held)
            desktop.offline.clear()
            wait(lambda: "via desktop" in run("network", "status"))
            ping(held)
        time.sleep(0.2)
        burst((1, 1))
        with stream() as sibling:
            ping(sibling)
            desktop.blackhole.set()
            with stream() as broken:
                broken.write(b"unanswered\n")
                assert desktop.silent.wait(2)
                assert desktop.evicted.wait(4.8), "unresponsive physical wire survived"
            desktop.blackhole.clear()
            ping(sibling)
            print("PASS silent wire evicted while sibling remained live", flush=True)
            desktop.reject.set()
            with stream() as refused:
                refused.write(b"refused\n")
                wait(lambda: "via server" in run("network", "status"), seconds=4)
            ping(sibling)
            desktop.reject.clear()
            with stream() as backup:
                ping(backup)
            wait(lambda: "via desktop" in run("network", "status"), seconds=24)
            ping(sibling)
            print("PASS CONNECT failure with healthy SSH, fallback and return", flush=True)
            with stream() as idle:
                ping(idle)
                desktop.marked = desktop.latest
            count = desktop.dials
            assert desktop.drained.wait(58), "native idle sweep did not retire the wire"
            ping(sibling)
            with stream() as fresh:
                ping(fresh)
            assert desktop.dials == count + 1
            print("PASS native cleanup replaced idle wire and preserved busy sibling", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--mihomo", type=Path, required=True)
    options = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="mt-pool-", dir="/tmp") as tmp:
        main(Path(tmp), options.binary.resolve(), options.mihomo.resolve())
