#!/usr/bin/env python3
"""Run real Mihomo against local upstreams and a simulated SSH Unix forward.
No subscription, public DNS, external site or SSH account is needed.
"""

import argparse
import base64
import contextlib
import json
import os
import select
import socket
import socketserver
import struct
import subprocess
import tempfile
import threading
import time
import urllib.request
from pathlib import Path


def wait_for(predicate, seconds=12):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if predicate():
            return
        time.sleep(0.15)
    raise AssertionError("timed out waiting for a path transition")


def read_headers(reader):
    first = reader.readline(8192)
    while reader.readline(8192) not in (b"", b"\r\n", b"\n"):
        pass
    return first


class Upstream(socketserver.StreamRequestHandler):
    """Label the physical path of every request, including held connections."""

    def handle(self):
        self.connection.settimeout(90)
        if not read_headers(self.rfile).startswith(b"CONNECT "):
            return
        self.wfile.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
        while True:
            message = self.rfile.readline(1024)
            if not message:
                break
            self.wfile.write(self.server.label + message)


class Forward(Upstream):
    def handle(self):
        self.connection.settimeout(10)
        if self.rfile.read(3) != b"\x05\x01\x00":
            return
        if self.server.stalled.is_set():
            self.server.miss.set()
            self.rfile.read(1)
            return
        self.wfile.write(b"\x05\x00")
        request = self.rfile.read(10)
        if not request:  # A probe must not open an external connection.
            return
        assert request[:8] == b"\x05\x01\x00\x01\x7f\x00\x00\x01"
        self.server.endpoints.append(struct.unpack("!H", request[-2:])[0])
        if self.server.refuse:
            self.wfile.write(b"\x05\x05\x00\x01" + bytes(6))
            return
        self.wfile.write(b"\x05\x00\x00\x01" + bytes(6))
        super().handle()


class TCP(socketserver.ThreadingTCPServer):
    daemon_threads = True


class Unix(socketserver.ThreadingUnixStreamServer):
    daemon_threads = True


@contextlib.contextmanager
def listen(endpoint, label):
    endpoint.label = label
    thread = threading.Thread(target=endpoint.serve_forever, daemon=True)
    thread.start()
    try:
        yield endpoint
    finally:
        endpoint.shutdown()
        endpoint.server_close()
        thread.join(timeout=3)


def check_access(runtime_dir, outside_port):
    endpoint = Path(runtime_dir) / "peer-endpoint.json"
    assert endpoint.stat().st_mode & 0o077 == 0
    port, key = json.loads(endpoint.read_text())
    address = ("127.0.0.1", port)

    def denied(sock):
        try:
            return sock.recv(1) == b""
        except ConnectionResetError:
            return True

    with socket.create_connection(address, timeout=2) as sock:
        sock.sendall(bytes([5, 1, 0]))
        assert denied(sock)
    for password in ("bad", "x" * len(key), key):
        with socket.create_connection(address, timeout=2) as sock:
            sock.sendall(bytes([5, 1, 2]))
            assert sock.recv(2, socket.MSG_WAITALL) == bytes([5, 2])
            sock.sendall(b"\x01\x04peer" + bytes([len(password)]) + password.encode())
            auth = sock.recv(2, socket.MSG_WAITALL)
            if password != key:
                assert auth == bytes([1, 1])
                continue
            assert auth == bytes([1, 0])
            sock.sendall(bytes([5, 1, 0, 1, 127, 0, 0, 1]) + struct.pack("!H", outside_port))
            assert denied(sock)
    return address


def test_peer(base, binary, core, legacy, previous=None):
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith("MIHOTERM_")
        and k.lower() not in ("http_proxy", "https_proxy", "all_proxy")
    }
    env.update(TMPDIR=str(base), XDG_CACHE_HOME=str(base / "cache"), TOKIO_WORKER_THREADS="2")
    config = base / "config.toml"
    config.write_text("")
    state, runtime = base / "state", base / "runtime"
    cli = [
        str(binary),
        "--config",
        str(config),
        "--state-dir",
        str(state),
        "--runtime-dir",
        str(runtime),
    ]

    def run(*args, ok=True):
        # Older CLIs can race the previous watcher's startup lock. Only retry
        # that pre-upgrade setup step, never assertions on the tested binary.
        for _ in range(5):
            result = subprocess.run(
                cli + list(args), env=env, capture_output=True, text=True, timeout=30, check=False
            )
            if not (previous and cli[0] == str(previous) and args[0] == "select"
                    and "the managed proxy session is busy" in result.stderr):
                break
            time.sleep(0.1)
        assert (result.returncode == 0) == ok, (args, result.stderr)
        return result.stdout

    @contextlib.contextmanager
    def lease(sock, nonce):
        with contextlib.ExitStack() as handles:
            wire = handles.enter_context(listen(Unix(str(sock), Forward), b"desktop"))
            wire.miss = threading.Event()
            wire.stalled = threading.Event()
            wire.refuse, wire.endpoints = False, []
            proc = handles.enter_context(
                subprocess.Popen(
                    cli + ["network", "attach", nonce],
                    stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE,
                    env=env,
                )
            )
            handles.callback(lambda: proc.kill() if proc.poll() is None else None)
            assert select.select([proc.stdout], [], [], 4)[0]
            assert proc.stdout.readline() == b"READY\n"
            assert (sock.parent / "peer.sock").is_socket()
            yield wire, proc

    def record():
        return json.loads((runtime / "session.json").read_text())

    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def api(path, data=None):
        rec = record()
        req = urllib.request.Request(
            rec["controller_url"] + path,
            headers={
                "Authorization": "Bearer " + rec["controller_secret"],
                "Content-Type": "application/json",
            },
            method="GET" if data is None else "PATCH",
            data=None if data is None else json.dumps(data).encode(),
        )
        with opener.open(req, timeout=3) as response:
            body = response.read()
            return json.loads(body) if body else None

    @contextlib.contextmanager
    def stream(domain="echo.test"):
        rec = record()
        addr = ("127.0.0.1", rec["mixed_port"])
        with contextlib.ExitStack() as resources:
            sock = resources.enter_context(socket.create_connection(addr, timeout=5))
            fp = resources.enter_context(sock.makefile("rwb", buffering=0))
            auth = rec["proxy_username"] + ":" + rec["proxy_password"]
            dest = domain.encode() + b":443"
            fp.write(
                b"CONNECT "
                + dest
                + b" HTTP/1.1\r\nHost: "
                + dest
                + b"\r\nProxy-Authorization: Basic "
                + base64.b64encode(auth.encode())
                + b"\r\n\r\n"
            )
            assert b" 200 " in read_headers(fp)
            yield fp

    def ping(fp, expected):
        fp.write(b"test\n")
        assert fp.readline(128) == expected + b"test\n", expected

    def check(label, host="echo.test"):
        with stream(host) as fp:
            ping(fp, label)

    def chose(label):
        return ("via " + label) in run("status")

    with contextlib.ExitStack() as stack:

        def upstream(label):
            obj = stack.enter_context(listen(TCP(("127.0.0.1", 0), Upstream), label))
            return obj.server_address[1]

        primary, other, updated = upstream(b"server"), upstream(b"other"), upstream(b"updated")

        def profile(port):
            path = base / (str(port) + ".json")
            path.write_text(
                json.dumps(
                    {
                        "find-process-mode": "always",
                        "proxies": [
                            {"name": "One", "type": "http", "server": "127.0.0.1", "port": port},
                            {"name": "Two", "type": "http", "server": "127.0.0.1", "port": other},
                        ],
                        "proxy-groups": [
                            {"name": "Work", "type": "select", "proxies": ["One", "Two"]},
                            {"name": "All", "type": "select", "include-all": True},
                        ],
                        "rules": ["DOMAIN,bulk.test,Two", "MATCH,Work"],
                    }
                )
            )
            return str(path)

        link = "MihoTerm.Transport"
        remote = "desktop"
        client = Path(__file__).resolve().parents[2] / "packaging" / "mihoterm-share"
        assert run("network", "client") == client.read_text()
        run("profile", "add", "demo", "--file", profile(primary))
        run("network", "peer", "--profile", "demo", "--node", "missing", ok=False)
        assert "One | Work" in run("network", "plan", "--profile", "demo", "--node", "One")
        assert not (state / "peer.json").exists()
        run("network", "peer", "--profile", "demo", "--node", "One")
        policy = state / "peer.json"
        assert policy.stat().st_mode & 0o077 == 0
        policy.chmod(0o640)
        run("network", "directory", ok=False)
        policy.chmod(0o600)
        run("network", "attach", "../not-a-socket", ok=False)
        assert Path(run("network", "directory").strip()) == state.resolve()
        run("network", "disable")
        start = ["start", "demo", "--mihomo", str(core)]
        if legacy:
            subprocess.run([str(legacy), *cli[1:], *start], env=env, check=True, timeout=30)
        else:
            run(*start)
        stack.callback(run, "stop")
        rec = record()

        def start_watcher():
            watcher = stack.enter_context(subprocess.Popen(cli + ["network", "watch"], env=env))
            stack.callback(lambda: watcher.terminate() if watcher.poll() is None else None)
            return watcher

        if previous:
            cli[0] = str(previous)
        if legacy:
            watcher = start_watcher()
        else:
            run("network", "watch", ok=False)
        run("select", "--group", "GLOBAL", "--proxy", "Work")
        api("/configs", {"mode": "rule"})
        inspect = json.loads(run("network", "inspect"))
        assert inspect["nodes"] == ["One", "Two"] and "GLOBAL" in inspect["selected"]["One"]
        assert inspect["enrolled"] is None
        assert rec["controller_secret"] not in json.dumps(inspect)
        assert "127.0.0.1" not in json.dumps(inspect)
        pair = ("network", "pair", "--revision", inspect["revision"])
        if previous:
            # Hand off the same live core between two independent transports.
            run(*pair, "--node", "One")
            nonce = "0123456789abcdef"
            old, owner = stack.enter_context(lease(state / (nonce + ".sock"), nonce))
            old.label = b"old"
            wait_for(lambda: chose(remote))
            held = stack.enter_context(stream())
            ping(held, b"old")
            run("network", "server")
            wait_for(lambda: chose("server"))
            owner.stdin.write(b"\x01")
            owner.stdin.flush()
            assert select.select([owner.stdout], [], [], 4)[0] and owner.stdout.read(1) == b"\x01"
            direct = stack.enter_context(stream())
            ping(direct, b"server")
            cli[0] = str(binary)
            slot_name = "peer-v2.d" if os.environ.get("MIHOTERM_TEST_SECOND_SLOT") else "peer.d"
            slot = state / slot_name
            slot.symlink_to(state)
            run("network", "directory", ok=False)
            slot.unlink()
            slot.mkdir(mode=0o700)
            (Path(rec["runtime_dir"]) / slot_name).mkdir(mode=0o700)
            start_watcher()
            revision = json.loads(run("network", "inspect"))["revision"]
            run("network", "pair", "--revision", revision, "--node", "One")
            assert Path(run("network", "directory").strip()) == slot
            stack.enter_context(lease(slot / (nonce + ".sock"), nonce))
            wait_for(lambda: chose(remote))
            run(
                "network",
                "guard",
                "set",
                "--process",
                "client",
                "--host",
                "echo.test",
                "--idle-seconds",
                "120",
            )
            check(b"desktop")
            time.sleep(1.2)
            assert owner.poll() is None and record() == rec
            assert api("/proxies")["proxies"]["GLOBAL"]["now"] == "Work"
            ping(held, b"old")
            ping(direct, b"server")
            print("ok - new desktop serves new traffic and both previous paths still transfer")
            return
        run(*pair, ok=False)
        run(*pair, "--node", "missing", ok=False)
        assert not policy.exists()
        with stream() as existing:
            ping(existing, b"server")
            run(*pair, "--node", "One")
            ping(existing, b"server")
        if legacy:
            run("network", "watch", ok=False)
            check(b"server")
            watcher.terminate()
            assert watcher.wait(4) == 0
            watcher = start_watcher()
            endpoint = Path(rec["runtime_dir"]) / "peer-endpoint.json"
            port = json.loads(endpoint.read_text())[0]

            def accepting():
                with socket.socket() as sock:
                    return sock.connect_ex(("127.0.0.1", port)) == 0

            wait_for(accepting)
            check(b"server")
            print("ok - upgrade watcher recovered the legacy session's adapter")
        assert record() == rec and api("/configs")["mode"] == "rule"
        assert api("/proxies")["proxies"]["GLOBAL"]["now"] == "Work"
        run(*pair, "--node", "Two", ok=False)
        second = json.loads(run("network", "inspect"))
        assert second["enrolled"] == ["One"]
        runtime_file = Path(rec["runtime_dir"]) / "runtime.yaml"
        inode = runtime_file.stat().st_ino
        run("network", "pair", "--revision", second["revision"], "--node=One")
        assert runtime_file.stat().st_ino == inode
        print(
            "ok - live enrollment preserves the stream, session and choices, stale review refused"
        )
        run("network", "disable", ok=False)
        run("select", "--group", link, "--proxy", "MihoTerm.Adapter", ok=False)
        wait_for(lambda: chose("server"))
        groups = api("/proxies")["proxies"]
        assert groups["GLOBAL"]["all"] == ["DIRECT", "REJECT", "One", "Two", "Work", "All"]
        assert groups["All"]["all"] == ["One", "Two"]
        assert groups["Work"]["now"] == "One"
        native = stack.enter_context(stream())
        ping(native, b"server")
        check(b"other", "bulk.test")
        print(
            "ok - disconnected startup, unchanged subscription and selector membership", flush=True
        )

        nonce = "0123456789abcdef"
        sock = state / (nonce + ".sock")
        wire, proc = stack.enter_context(lease(sock, nonce))
        stop = threading.Event()

        def heartbeat():
            while not stop.wait(2):
                proc.stdin.write(b"\x01")
                proc.stdin.flush()
                if proc.stdout.read(1) != b"\x01":
                    break

        life = threading.Thread(target=heartbeat, daemon=True)
        life.start()
        stack.callback(life.join, 5)
        stack.callback(stop.set)
        wait_for(lambda: chose(remote))
        assert "via desktop" in run("status")
        adapter = check_access(rec["runtime_dir"], other)
        second_nonce = "fedcba9876543210"
        duplicate = state / (second_nonce + ".sock")
        with socket.socket(socket.AF_UNIX) as another:
            another.bind(str(duplicate))
            run("network", "attach", second_nonce, ok=False)
        assert not duplicate.exists()
        assert (state / "peer.sock").is_socket()
        assert not wire.endpoints
        print("ok - wrong credentials, unapproved endpoint and second lease rejected", flush=True)
        peer = stack.enter_context(stream())
        ping(peer, b"desktop")
        ping(native, b"server")
        check(b"other", "bulk.test")
        assert wire.endpoints == [primary]
        api("/configs", {"mode": "global"})
        check(b"desktop", "bulk.test")
        api("/configs", {"mode": "rule"})
        print(
            "ok - same node over desktop, unselected node untouched, user mode authoritative",
            flush=True,
        )

        run("network", "server")
        wait_for(lambda: chose("server") and "fallback" not in run("status"))
        check(b"server")
        ping(peer, b"desktop")
        run("network", "peer")
        wait_for(lambda: chose(remote))
        check(b"desktop")
        assert record()["mixed_port"] == rec["mixed_port"]
        paths_file = Path(rec["runtime_dir"]) / "peer-flows.json"

        def both_paths():
            one = json.loads(paths_file.read_text())["One"]
            return one["desktop"] > 0 and one["server"] > 0

        wait_for(both_paths)
        assert paths_file.stat().st_mode & 0o077 == 0
        print("ok - hot preference toggle, both held paths observed", flush=True)
        wire.stalled.set()
        assert wire.miss.wait(5)
        wait_for(lambda: chose("server"))
        check(b"server")
        ping(native, b"server")
        # The probe socket is stalled, but this desktop stream still works.
        time.sleep(4)
        ping(peer, b"desktop")
        wire.stalled.clear()
        wait_for(lambda: chose(remote))
        check(b"desktop")
        ping(native, b"server")
        print(
            "ok - stalled heartbeat diverted new dials, both held transfers survived, automatic return",
            flush=True,
        )

        # Three new streams through the same node. Only the matching,
        # silent one may be retired. Old streams must survive arming as well.
        process = next(
            c["metadata"]["process"]
            for c in api("/connections")["connections"]
            if c["metadata"]["host"] == "echo.test" and c["metadata"]["process"]
        )
        guard = ("network", "guard", "set", "--process", process, "--host", "echo.test")
        run(*guard, "--idle-seconds", "0", ok=False)
        run(*guard, "--idle-seconds", "6")
        assert "idle guard" in run("network", "status")
        with stream() as silent, stream() as busy, stream("quiet.test") as quiet:
            for fp in (silent, busy, quiet):
                ping(fp, b"desktop")
            end = time.monotonic() + 18
            while not select.select([silent], [], [], 0.5)[0]:
                assert time.monotonic() < end, "idle connection did not close"
                ping(busy, b"desktop")
            with contextlib.suppress(ConnectionResetError):
                assert not silent.read(1)
            for fp in (busy, quiet, peer):
                ping(fp, b"desktop")
            ping(native, b"server")
            check(b"desktop")
        run("network", "guard", "off")
        assert "idle guard" not in run("network", "status")
        assert record() == rec
        print(
            "ok - only the expired stream closed, client retry and healthy peers survived",
            flush=True,
        )

        run("profile", "source", "demo", "--file", profile(updated), "--apply")
        wait_for(lambda: chose(remote))
        check(b"desktop")
        assert wire.endpoints[-1] == updated
        assert record()["mixed_port"] == rec["mixed_port"]
        assert record()["controller_url"] == rec["controller_url"]
        profiles = list((state / "profiles").rglob("*.yaml"))
        assert profiles and all(link not in p.read_text() for p in profiles)
        print("ok - subscription reload changed the authorized endpoint in place", flush=True)

        wire.refuse = True
        check(b"updated")
        wait_for(lambda: chose("server"))
        assert wire.endpoints[-1] == updated
        stop.set()
        life.join(4)
        proc.stdin.close()
        assert proc.wait(4) == 0
        assert not (state / "peer.sock").exists()
        check(b"updated")
        print("ok - failed dial fell back before payload, lease cleaned up", flush=True)

    # Revocation must also close a live SSH lease when the core is stopped.
    with lease(sock, nonce) as (_, proc):
        run("network", "disable")
        assert proc.wait(4) == 0
        assert not (state / "peer.sock").exists()
    assert "disabled" in run("network", "status")
    with socket.socket() as probe:
        probe.settimeout(1)
        assert probe.connect_ex(adapter) != 0
    run("start", "demo", "--mihomo", str(core))
    try:
        assert link not in api("/proxies")["proxies"]
        assert not (Path(record()["runtime_dir"]) / "peer-endpoint.json").exists()
        assert "Network |" not in run("status")
        print("ok - complete opt-out restores native runtime without a listener", flush=True)
    finally:
        run("stop")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--mihomo", type=Path, required=True)
    parser.add_argument("--legacy-binary", type=Path)
    parser.add_argument("--previous-peer", type=Path, help="v0.2.0 watcher for a rolling upgrade")
    args = parser.parse_args()
    if args.previous_peer and not args.legacy_binary:
        parser.error("--previous-peer requires --legacy-binary")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="mt-peer-", dir="/tmp") as root:
        test_peer(
            Path(root),
            args.binary.resolve(),
            args.mihomo.resolve(),
            args.legacy_binary,
            args.previous_peer,
        )
