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
    async def test_budget_shared_by_both_directions_and_several_hosts(self):
        budget = share.Budget(128)
        one, two = share.Desktop(budget), share.Desktop(budget)
        a, b, c = Output(), Output(), Output()
        with patch.object(share, "log") as log:
            await asyncio.gather(
                one.budget.pump(data(b"a" * 84), a), two.budget.pump(data(b"b" * 91), b)
            )
            await share.Desktop(budget).budget.pump(data(b"more"), c)
        self.assertEqual(budget.used, 128)
        self.assertEqual(len(a.body) + len(b.body), 128)
        self.assertEqual(len(c.body), 0)
        self.assertTrue(budget.exhausted.is_set())
        log.assert_called_once()

    async def test_idle_probe_never_dials_a_node(self):
        desktop = share.Desktop(share.Budget(64))
        out = Output()
        eof = self.assertRaises(asyncio.IncompleteReadError)
        with patch.object(share, "physical_connect") as connect, eof:
            await desktop.open(data(bytes([5, 1, 0])), out)
        self.assertEqual(out.body, b"\x05\x00")
        self.assertEqual(desktop.budget.used, 0)
        connect.assert_not_called()

    async def test_forbidden_destinations_and_protocols(self):
        desktop = share.Desktop(share.Budget(64))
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
        desktop = share.Desktop(share.Budget(64))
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
