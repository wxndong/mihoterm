#!/usr/bin/env python3
"""Offline tests for the embedded desktop companion."""

import asyncio
import importlib.machinery
import importlib.util
import ipaddress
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


if __name__ == "__main__":
    unittest.main()
