# Borrow a desktop network

A server can reach a proxy node over its own network or borrow a trusted
computer's Ethernet or Wi-Fi connection. The server's Mihomo still applies
the profile, chooses the node, and speaks the node protocol.

```text
                          ┌── server network ──────────┐
App → server Mihomo ──────┤                            ├→ same node → destination
                          └── SSH → desktop network ───┘
```

Use **m** to choose Rule, Global, or Direct. On an enrolled profile, use
**n** to change how new connections reach the node. A desktop proxy's mode
has no role in this decision. A DIRECT route stays on the server.

## Try one node first

Use a development build of MihoTerm with the tested Mihomo v1.19.29 on Linux.
These examples use an existing profile called `work`, one upstream named
`Edge`, and a direct SSH alias called `compute`.

1. On the server, check which groups can use the node.

   ```sh
   mihoterm network plan --profile work --node Edge
   ```

   This command reads the profile without enrolling it. A node participates
   in every group that selects it. **A download through Edge also counts.**
   Give bulk traffic its own node or DIRECT rule to keep it off the desktop.
   Repeat `--node` to add nodes. Omit it to include every compatible static
   node, including new ones on later profile updates.

2. Enroll once while the managed proxy is stopped. If it is running, schedule
   a maintenance window before using `mihoterm stop`. A stop breaks open
   streams. Enrolling another profile replaces the previous enrollment.

   ```sh
   mihoterm network peer --profile work --node Edge
   mihoterm start work
   mihoterm network status
   ```

   You can start with the desktop offline. The server uses its own network
   until a paired computer is ready.

3. On macOS or Linux, run the companion from the same source revision.
   Use Python 3.8+, OpenSSH, a verified host key, and an SSH key or agent.
   You can also export the companion from the installed server binary.

   ```sh
   ssh compute 'mihoterm network client' > mihoterm-share
   python3 mihoterm-share compute --limit-mib 128
   ```

   Check the file before executing anything retrieved over SSH. For a
   non-interactive shell without MihoTerm on PATH, use the absolute path to
   the same server launcher in both the export and `--remote-bin`. It must
   resolve the same state directory as the running server.

4. Check `mihoterm network status` on the server. Wait for
   `via desktop` before opening a new test connection. The link can be ready
   while an explicit server preference or a retry delay is still in effect.
   The status describes eligible new upstream connections. It does not show
   which path a specific existing stream took.

## Daily controls

| Action | Server command |
| --- | --- |
| Prefer the computer when healthy | `mihoterm network peer` |
| Use the server even with a computer online | `mihoterm network server` |
| Inspect preference, link, and actual path | `mihoterm network status` |

These controls retain the enrolled node set and the managed mixed port. The
preference persists across restarts. To remove the feature completely, stop
the desktop client with Ctrl-C, stop the managed proxy during maintenance,
run `mihoterm network disable`, and start the profile again.

One desktop can serve multiple independently enrolled servers.

```sh
python3 mihoterm-share compute gpu02 --limit-mib 128
```

The client stays in the foreground and retries SSH failures with bounded
backoff. Use `--once` to exit after a failed session. Only one computer can
hold a lease on each server account's state directory.

## Failure and cost boundaries

- A private handshake every three seconds checks the local adapter and SSH
  path without dialing the provider. Two successes admit a computer. One
  missed check returns new connections to the server. Two consecutive misses
  close stale desktop streams while preserving server streams.
- A failed desktop TCP connect gets a server attempt to the same upstream
  address before the adapter accepts application data. The first hop then
  cools down for 15 seconds. The heartbeat cannot prove Internet reachability.
- Preference changes leave working streams in place. Sleep, network changes,
  shutdown, and quota exhaustion can interrupt an open stream. Applications
  must reconnect. MihoTerm never replays requests. Leave the helper running
  to reconnect after wake. It does not prevent system sleep.
- The default 128 MiB budget counts forwarded payload in both directions
  across all hosts and reconnects in **one client process**. It includes node
  protocol bytes and background probes through enrolled nodes. SSH framing,
  retries, buffering, and other traffic can add network costs. At the limit,
  the client closes its sessions and exits. Starting it again resets the
  budget. Server fallback still uses the server's subscription.

## Trust and compatibility

Pair only a trusted server account and computer. A process running as the
same server user can use the private forward. The desktop sees upstream IPs,
ports, timing, and protocol bytes. Use secure upstream protocols. Neither the
profile nor the controller secret is sent to the desktop.

The companion uses [OpenSSH remote Unix forwarding](https://man.openbsd.org/ssh#R).
The server must permit stream-local forwarding. Use a private state directory
(mode 0700, at most 85 bytes, ASCII letters, digits, dot, slash, dash or
underscore) and an owner-only forwarded socket. The client requires direct
SSH without jump hosts, proxy commands, or extra forwards. The SSH route must
use a physical interface. Use `--interface` to pin another Ethernet or Wi-Fi
device. Linux needs `ip` and permission to bind sockets to the device. The
helper refuses unbound fallback and accepts only public numeric TCP targets.
Check the actual route if the computer also runs a VPN or transparent proxy.

The server generates a private, authenticated loopback adapter and a
[Mihomo dialer](https://wiki.metacubex.one/en/config/proxies/dialer-proxy/)
in the runtime copy. It accepts only configured node endpoints. The original
subscription stays unchanged. The managed resolver prefers A records and
can try AAAA when enabled. Independent split-DNS settings, routing marks,
existing dialers, custom bindings, plugins, multiplexing, and UDP transports
can make a node ineligible. Dynamic provider nodes keep their normal path.
AnyTLS nodes use fresh sessions while enrolled so a sleeping peer's session
pool cannot capture new requests.

Use `network plan` after changing a subscription. An explicitly named node
that disappears does not expand enrollment to other nodes. Server-side TUN
and external-controller attach mode cannot use this feature. Windows desktop
support and unattended startup are outside this preview.
