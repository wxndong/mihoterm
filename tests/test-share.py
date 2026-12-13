#!/usr/bin/env python3
"""Offline tests for the embedded desktop companion."""

import asyncio
import builtins
import importlib.machinery
import importlib.util
import ipaddress
import json
import plistlib
import shlex
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / "packaging" / "mihoterm-share"
loader = importlib.machinery.SourceFileLoader("share", str(SCRIPT))
share = importlib.util.module_from_spec(importlib.util.spec_from_loader("share", loader))
loader.exec_module(share)


class Output:
    def __init__(self):
        self.body = bytearray()

    def write(self, block):
        self.body.extend(block)

    async def drain(self):
        await asyncio.sleep(0)

    def can_write_eof(self):
        return False


def data(block):
    reader = asyncio.StreamReader()
    reader.feed_data(block)
    reader.feed_eof()
    return reader


class Tests(unittest.IsolatedAsyncioTestCase):
    async def test_default_run_has_independent_unlimited_counters(self):
        args = share.parse_args(["compute", "gpu02"])
        self.assertIsNone(args.limit_mib)
        sites = {}
        both = asyncio.Event()

        async def record_host(options, site, host):
            sites[host] = site
            if len(sites) == len(options.hosts):
                both.set()
            await both.wait()

        with patch.object(share, "serve", record_host), patch.object(share, "log"):
            await asyncio.wait_for(share.run(args), 2)
        for site in sites.values():
            self.assertIsNone(site.limit)
        first, second = sites["compute"], sites["gpu02"]
        out, inbound = Output(), Output()
        await first.tunnel(data(b"request"), inbound, data(b"response"), out)
        self.assertEqual((out.body, inbound.body), (b"request", b"response"))
        self.assertEqual((first.uploaded, first.downloaded), (7, 8))
        self.assertEqual((second.uploaded, second.downloaded), (0, 0))

    async def test_unlimited_transfer_continues_across_previous_cutoff(self):
        # Stream fixed-size blocks to a counting sink, without large allocations.
        class Source:
            remaining = 129 * share.MIB
            chunk = bytes(32768)

            async def read(self, size):
                if not self.remaining:
                    return b""
                block = self.chunk[: min(size, self.remaining)]
                self.remaining -= len(block)
                return block

        class Sink(Output):
            total = 0

            def write(self, block):
                self.total += len(block)

            async def drain(self):
                pass

        site, inbound, out = share.Desktop(), Sink(), Output()
        await site.tunnel(data(b"request"), inbound, Source(), out)
        self.assertEqual(inbound.total, 129 * share.MIB)
        self.assertEqual(site.downloaded, inbound.total)
        await site.pump(data(b"again"), out, upload=True)
        self.assertEqual(out.body, b"requestagain")

    async def test_explicit_limit_preserves_combined_ceiling_across_reconnects(self):
        limit = share.TransferLimit(100)
        one, two = share.Desktop(limit), share.Desktop(limit)
        a, b, c = Output(), Output(), Output()
        with patch.object(share, "log") as log:
            await asyncio.gather(
                one.pump(data(b"a" * 84), a, upload=True),
                two.pump(data(b"b" * 91), b, upload=False),
            )
            await one.pump(data(b"more"), c, upload=False)
        self.assertEqual(one.uploaded + two.downloaded, 100)
        self.assertEqual(len(a.body) + len(b.body), 100)
        self.assertEqual(len(c.body), 0)
        self.assertTrue(limit.exhausted.is_set())
        log.assert_called_once()

    async def test_explicit_cap_stops_sharing_only_when_reached(self):
        args = share.parse_args(["compute", "--limit-mib", "1"])

        async def reach_limit(options, site, host):
            self.assertEqual(site.limit.remaining, share.MIB)
            await site.pump(data(bytes(share.MIB)), Output(), upload=False)
            await asyncio.Event().wait()

        with patch.object(share, "serve", reach_limit), patch.object(share, "log"):
            await asyncio.wait_for(share.run(args), 2)

    def test_invalid_limit_is_never_silently_ignored(self):
        for value in ["0", "-1", "invalid"]:
            with patch("sys.stderr"), self.assertRaises(SystemExit) as exc:
                share.parse_args(["compute", "--limit-mib", value])
            self.assertEqual(exc.exception.code, 2)

    async def test_idle_probe_never_dials_a_node(self):
        desktop = share.Desktop()
        out = Output()
        eof = self.assertRaises(asyncio.IncompleteReadError)
        with patch.object(share, "physical_connect") as connect, eof:
            await desktop.open(data(bytes([5, 1, 0])), out)
        self.assertEqual(out.body, b"\x05\x00")
        self.assertEqual((desktop.uploaded, desktop.downloaded), (0, 0))
        connect.assert_not_called()

    async def test_forbidden_destinations_and_protocols(self):
        desktop = share.Desktop()
        bad = [b"\x05\x01\x00\x03\x04test", b"\x05\x03\x00\x01", b"\x05\x02\x00\x01"]
        for literal in (
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "224.0.0.251",
            "::1",
            "::ffff:127.0.0.1",
            "fe80::1",
            "fc00::1",
        ):
            addr = ipaddress.ip_address(literal)
            bad.append(bytes([5, 1, 0, 1 if addr.version == 4 else 4]) + addr.packed)
        with patch.object(share, "physical_connect") as connect:
            for req in bad:
                with self.assertRaises(ValueError):
                    await desktop.open(data(b"\x05\x01\x00" + req + b"\x01\xbb"), Output())
        connect.assert_not_called()

    async def test_forward_only_numeric_public_endpoint(self):
        desktop = share.Desktop()
        desktop.interface = "en1"
        literal = ipaddress.ip_address("1.1.1.1")
        with patch.object(share, "physical_connect") as connect:
            await desktop.open(
                data(bytes([5, 1, 0, 5, 1, 0, 1]) + literal.packed + b"\x01\xbb"), Output()
            )
            connect.assert_awaited_once_with(literal, 443, "en1")

    async def test_rejects_ssh_proxy_command_and_extra_forward(self):
        for extra in ("proxycommand custom", "proxyjump other", "remoteforward 8000 localhost:80"):
            with patch.object(
                share.subprocess, "check_output", return_value="hostname demo\n" + extra
            ), self.assertRaises(ValueError):
                share.physical_interface("demo", None)

    async def test_rejects_tunnel_and_never_falls_back_to_unbound_socket(self):
        for system, route in [("darwin", "interface: utun8"), ("linux", "1.1.1.1 dev tun0")]:
            with patch.object(share.sys, "platform", system), patch.object(
                share.subprocess, "check_output", side_effect=["hostname 127.0.0.1", route]
            ), self.assertRaises(ValueError):
                share.physical_interface("demo", None)


class PairingTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.args = share.parse_args(["--setup", "compute", "--remote-bin", "/opt/mihoterm"])
        self.info = {
            "version": 1,
            "profile": "work",
            "revision": "a" * 64,
            "nodes": ["Bulk", "Edge"],
            "selected": {"Edge": ["Work", "Media"]},
            "enrolled": None,
        }
        self.mock(Path, "home", return_value=self.home)
        self.mock(share, "use_chinese", return_value=False)
        self.mock(share.sys, "platform", "darwin")
        self.mock(share, "physical_interface", return_value="en0")
        self.mock(builtins, "print")
        self.launch = self.mock(share.LoginAgent, "launchctl")
        self.launch.return_value.returncode = 0

    def mock(self, *args, **kwargs):
        p = patch.object(*args, **kwargs)
        self.addCleanup(p.stop)
        return p.start()

    def test_single_selected_node_requires_one_confirmation(self):
        remote = self.mock(share, "remote", return_value=json.dumps(self.info))
        answer = self.mock(builtins, "input", side_effect=["2"])
        self.assertEqual(share.setup(self.args), ["compute"])
        answer.assert_called_once()
        self.assertEqual(
            remote.call_args.args[2:], ("pair", "--revision=" + "a" * 64, "--node=Edge")
        )
        self.launch.assert_not_called()

    def test_cancel_never_writes_to_either_host(self):
        remote = self.mock(share, "remote", return_value=json.dumps(self.info))
        self.mock(builtins, "input", side_effect=[""])
        self.assertEqual(share.setup(self.args), [])
        remote.assert_called_once_with(self.args, "compute", "inspect")
        self.launch.assert_not_called()
        self.assertEqual(list(self.home.iterdir()), [])

    def test_edit_does_not_expand_to_all_on_empty_or_invalid_input(self):
        self.mock(builtins, "input", side_effect=["?", "-1", "3", "1 1", ""])
        self.assertEqual(share.choose_nodes(self.info, edit=True), ["Bulk"])
        self.assertEqual(share.choose_nodes(self.info, edit=True), [])

    def test_stale_scope_is_never_auto_replaced(self):
        self.info["enrolled"] = ["Removed"]
        self.mock(builtins, "input", side_effect=[""])
        self.assertEqual(share.choose_nodes(self.info), [])

    def test_host_and_node_names_cannot_become_commands(self):
        for bad in ["-oProxyCommand=yes", "host;exit", "host\n"]:
            with self.assertRaises(ValueError):
                share.validate_hosts([bad])
        name = "--node=-🚦 'Edge'; $(exit 1)"
        command = share.network_command(self.args, "pair", name)
        self.assertEqual(shlex.split(command)[-2:], ["pair", name])
        self.info["nodes"] = ["\x1b[2J"]
        with self.assertRaises(ValueError):
            share.choose_nodes(self.info)

    def test_login_agents_are_independent_and_removable_offline(self):
        a, b = share.LoginAgent("compute"), share.LoginAgent("gpu")
        for agent in (a, b):
            agent.install(self.args)
            self.assertEqual(agent.options().remote_bin, self.args.remote_bin)
            self.assertEqual(agent.script.read_bytes(), SCRIPT.read_bytes())
            self.assertEqual(agent.plist.stat().st_mode & 0o777, 0o600)
            job = plistlib.loads(agent.plist.read_bytes())
            self.assertTrue(job["KeepAlive"])
            self.assertNotIn("--setup", job["ProgramArguments"])
            self.assertNotIn("--limit-mib", job["ProgramArguments"])
            self.assertEqual(job["ProgramArguments"][2], agent.host)
            self.launch.assert_called_with("bootstrap", agent.domain, str(agent.plist))
        self.assertEqual(sorted(share.LoginAgent.hosts()), ["compute", "gpu"])
        self.mock(builtins, "input", side_effect=["5"])
        remote = self.mock(share, "remote")
        self.assertEqual(share.setup(self.args), [])
        remote.assert_not_called()
        self.assertEqual(share.LoginAgent.hosts(), ["gpu"])
        self.assertFalse(a.script.exists())
        self.assertTrue(b.script.exists())

    def test_failed_bootstrap_leaves_no_job(self):
        agent = share.LoginAgent("compute")
        self.launch.side_effect = OSError("bootstrap failed")
        with self.assertRaises(OSError):
            agent.install(self.args)
        self.assertFalse(agent.script.exists())
        self.assertFalse(agent.plist.exists())

    def test_setup_refuses_to_ignore_a_cap(self):
        with patch("sys.stderr"), self.assertRaises(SystemExit):
            share.parse_args(["--setup", "--limit-mib", "1"])

    def test_multiple_hosts_do_not_share_node_choices(self):
        self.args.hosts.append("gpu")
        second = dict(self.info, selected={"Bulk": ["Work"]})
        remote = self.mock(
            share, "remote", side_effect=[json.dumps(self.info), "", json.dumps(second), ""]
        )
        self.mock(builtins, "input", side_effect=["2", "2"])
        self.assertEqual(share.setup(self.args), ["compute", "gpu"])
        self.assertEqual(
            [c.args[-1] for c in remote.call_args_list[1::2]], ["--node=Edge", "--node=Bulk"]
        )


if __name__ == "__main__":
    unittest.main()
