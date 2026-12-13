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

## First time on the server?

The Linux x86-64 preview ZIP runs directly from its extracted directory.
The separate release installer in the main README does not apply to this ZIP.
For Chinese instructions, see the [中文上手指南](getting-started.zh-CN.md).

```sh
unzip MihoTerm-Network-Preview.zip
cd MihoTerm-Network
sha256sum -c SHA256SUMS
realpath ./mihoterm
```

Check that verification passed and save the printed path. Start
`./mihoterm` in an interactive terminal and paste your HTTPS subscription
at the hidden prompt. For a [local YAML profile](profiles.md#sources),
use `./mihoterm profile add work --file /path/to/profile.yaml` followed
by `./mihoterm run work` instead. Choose a node and press **q** to leave
the proxy running. Check `./mihoterm status`.

Only applications using the managed proxy can borrow the computer's
network. To try one command, run
`./mihoterm exec -- curl -I https://example.com` on the server.
You can stop here if you only need a server proxy.

## Pair from the computer

Start with a **running managed server** using this build and Mihomo v1.19.29.
The original 0.1.3 lacks the pairing protocol. Use direct, trusted SSH with
key or agent authentication. The same MihoTerm launcher and state must be
available to non-interactive SSH commands. The computer needs Python 3.8+
and OpenSSH. No desktop proxy or MihoTerm server binary is required there.

If you just extracted the ZIP, open the desktop bundle on your computer.
Run the following command with the server path you saved, then skip to
step 2. Use the original launcher path for a custom setup.

```sh
python3 mihoterm-share --setup --remote-bin /home/alex/MihoTerm-Network/mihoterm
```

1. If SSH can run `mihoterm` by name, double-click `MihoTerm.command`
   next to `mihoterm-share` on macOS. On
   macOS or Linux, the equivalent terminal command is
   `python3 mihoterm-share --setup`. Both files live in `packaging/` in source.
2. Enter a trusted SSH alias or `user@host`. Separate multiple hosts with
   spaces. The wizard reads the current profile name, eligible node names,
   groups using those nodes and any previous enrollment over SSH.
3. Review the suggested node or choose by number. Press **E** to edit
   and **?** in the picker to list every eligible node. The wizard saves
   only explicit names. A shared node applies across every group using it.
   Downloads on that node will also pass through the computer. Use a separate
   node or DIRECT for bulk transfers.
4. On macOS, choose **1** to share immediately and at login. Choose **2**
   on either platform for a foreground session. Enter cancels before applying.
   The client checks the path here on the computer. Wait for **Desktop active**.
   Applications keep using the server's existing managed proxy.

The initial confirmation or a changed scope reloads the running configuration
with the existing listeners and selector choices. It does not stop the managed
core. An unchanged scope skips the reload. If the profile, process or policy
has changed since inspection, review it again. The wizard will not install or
upgrade a server, start a stopped profile or replace another profile's policy.

Each macOS login job is independent. Open the launcher with the same host
to inspect status, select server or desktop, edit the scope, or remove the
job even when offline. Removing the job can interrupt its current transfers.
The server retains its scope and falls back for new connections. It can
still be used by a future client. The private script copy lives under
`~/Library/Application Support/MihoTerm` and its per-user
[LaunchAgent](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)
under `~/Library/LaunchAgents`. SSH authentication must work in the login
environment. Remove and re-add a job to update its copy or interpreter.

## Manual enrollment for administrators

Skip this section if you used the wizard. To preconfigure a stopped
profile, check group membership and enroll an explicit node.

```sh
mihoterm network plan --profile work --node Edge
mihoterm network peer --profile work --node Edge
mihoterm start work
```

Repeat `--node` to add nodes. Omitting it from manual enrollment includes
every compatible static node, including new nodes on later updates. A new
profile enrollment replaces the previous one. Use the original service
manager for a service-managed instance. Stopping a proxy interrupts streams.
For a standalone copy of the desktop helper, export `mihoterm network client`
from a trusted server running the matching revision.

## Daily controls

| Action | Server command |
| --- | --- |
| Prefer the computer when healthy | `mihoterm network peer` |
| Use the server even with a computer online | `mihoterm network server` |
| Inspect preference, link, and actual path | `mihoterm network status` |

These controls retain the enrolled node set and the managed mixed port. The
preference persists across restarts. To remove the feature completely,
remove the login job or stop the foreground client with Ctrl-C. During
maintenance, stop the managed proxy, run `mihoterm network disable` and
start the profile again.

One desktop can serve multiple independently enrolled servers.

```sh
python3 mihoterm-share compute gpu02
```

This invocation stays in the foreground and retries SSH failures with bounded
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
  shutdown, and explicit hard caps can interrupt an open stream. Applications
  must reconnect. MihoTerm never replays requests. Leave the helper running
  to reconnect after wake. It does not prevent system sleep.

## Transfer accounting

By default, the companion **never disconnects a link based on byte count**.
Ctrl-C prints separate upload and download counters for each SSH host. The
directions are relative to the server. Counters survive SSH reconnects and
start at zero on a new launch. They count forwarded bytes, including node
protocol data, once per direction. SSH framing and network retransmissions
can add to actual interface usage.

Only pass `--limit-mib N` if interrupting streams at a fixed limit is
acceptable. It sets a hard cap on both directions across all hosts in that
invocation. Reaching the cap closes all those links and exits. To limit just
one host, run it in its own process. Existing commands that explicitly pass
`--limit-mib 128` still request that cap. Omit the option for normal use.
Fallback can continue using your subscription. Keep bulk transfers off
enrolled nodes with server-side routing rules.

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
and external-controller attach mode cannot use this feature. The Linux
client runs in the foreground. Windows is not supported.
