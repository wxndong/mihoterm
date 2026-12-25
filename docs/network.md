# Share a computer's network

The Linux server keeps its rules. Traffic on selected TCP nodes travels
through your computer in both directions. Other nodes and DIRECT stay on
the server. Only apps using the managed proxy are affected.

## Server

Already running MihoTerm v0.2 or later in managed mode? Skip to the
computer. Server TUN and external controllers do not support pairing.

For a new Linux x86-64 server, extract the Linux archive from
[GitHub Releases](https://github.com/wxndong/mihoterm/releases/latest).
Run these commands inside it, enter your subscription and press **q**.

```sh
./install.sh
exec "$SHELL" -l
mihoterm
```

To keep a v0.1.3 session running during an upgrade, use
`./install.sh --defer-runtime-restart`. Run `mihoterm network watch`
under a service manager with restart on failure until the old supervisor
exits. The next supervisor handles sharing itself.

## Computer

Extract the desktop ZIP from the same release.
Use OpenSSH with a verified host key and key-based login. Connect directly
over Ethernet or Wi-Fi. Other programs running as the same server user can
use the connection, so pair only trusted accounts.

| Computer | Start from the desktop bundle |
| --- | --- |
| macOS | Open `MihoTerm.command` with Python 3.8+ installed |
| Linux | Run `python3 mihoterm-share --setup` with Python 3.8+ and `ip` |
| Windows (experimental) | With Python 3.10+ and AsyncSSH, open `MihoTerm.cmd` |

On Windows, run `py -3 -m pip install asyncssh` once.
If SSH cannot find `mihoterm`, pass `--remote-bin` with the server path.
Use `py -3` in place of `python3` on Windows.

```sh
python3 mihoterm-share --setup --remote-bin /home/alex/.local/bin/mihoterm
```

1. Enter one or more SSH hosts, separated by spaces.
2. Review the suggested nodes. Press **E** to change them. **Downloads
   on those nodes use the computer too.** Pick a different node for bulk traffic.
3. Confirm and wait for **Desktop active**. Keep the window open for
   foreground sharing. macOS also offers sharing at login.

## Daily use

Press **n** in the server dashboard to switch networks. **m** still changes
proxy mode. Check the path with `mihoterm network status`. If the computer
disconnects, new connections fall back to the server and switch back after
recovery. Interrupted requests need a retry.

Press **Ctrl-C** to stop foreground sharing and see usage per server.
There is no default data cap. For macOS login jobs, reopen the launcher
and enter the same host to manage or remove it.

Press **c** for [active node paths and transfer rates](connections.md).
Old and new paths can coexist while existing requests finish.

The desktop connects to the node over its physical interface. It does
not send the server's proxy traffic through the desktop proxy again.
Upgrade both components together. After applying the server profile’s
host aliases, the adapter sends the enrolled upstream hostname over SSH.
The desktop uses its system IPv4 resolver and checks the answers before
dialing a public address. Numeric endpoints keep their original address.
A failed desktop setup or a server-side dial uses the server resolver.
The server still chooses the rule and node. No IP is pinned.

Run `mihoterm network status` to distinguish the SSH heartbeat from the
last HTTPS result and its age. For a single selected upstream, the watcher
checks HTTPS even when idle. With several enrolled nodes, it rotates among
active nodes (all enrolled nodes when idle) and retests a failing node.
Every three seconds it checks the SSH link. Two good heartbeats allow
testing, but applications stay on the server until two consecutive
desktop-only HTTPS checks succeed. AnyTLS probes use the dedicated
desktop pool. Other protocols use a short-lived isolated Mihomo process
with the original TLS settings and no server fallback or application
listener. Each check expects 204 from
www.gstatic.com/generate_204 or 200 from github.com/robots.txt.

Healthy routes are checked about every 30 seconds. The watcher retests
a weak result before diverting new connections. Loss of SSH takes effect
at the next heartbeat. A rejected desktop CONNECT signals fallback immediately
unless a recent check found the server path unavailable. In that case the
watcher expedites another comparison.
Failed recovery checks back off for 15, 30, 60 and then 120 seconds.
The desktop resolves the node again for each dial, preferring verified
addresses for five minutes and deprioritizing failed addresses for two.
Only public addresses in the current answer are eligible. Both paths may
still fail when the node itself or its only address is unavailable.
Existing streams are never replayed. A probe cannot certify a long stream.

## AnyTLS connection reuse

Each eligible AnyTLS node has separate server and desktop clients in the
managed core. A private selector keeps the original name, so rules and
user groups continue to reference the same node. Only new requests switch
pools. A failed desktop dial cannot put a server socket into the desktop
pool. A request already in flight is never replayed.

Each round requests both check URLs concurrently through each pool. This
can warm two sessions per path. The desktop must reach at least one target
and match or exceed the server's success count for two rounds to return.
Two consecutive weaker rounds divert new requests to the server. If neither
path succeeds, the watcher keeps an active desktop and rechecks promptly.
The decision applies to the shared route, with the affected node tested first.

A new AnyTLS wire has four seconds to start replying. A timeout drops only
that socket. Established streams have no blanket read deadline. The watcher
samples the local controller every three seconds on an active pooled desktop.
Three samples with an unchanged upload and no response request a fresh check.
This observation never authorizes closing an application connection.

The generated profile sets a 45-second idle timeout, an eight-second sweep
and zero pinned idle sessions. After repeated comparative failures the
watcher leaves the desktop pool unused for at least 58 seconds before
probing it again. While SSH remains ready during backoff, the watcher
replenishes the server pool about every 12 seconds. Those probes never
admit the desktop. Mihomo retires idle sessions, including healthy idle ones.
A stream still in use stays under the core's control. The controller does
not expose a per-session mapping back to application requests. The source
profile is unchanged.

Use `mihoterm network status` for both check counts and the round duration.
For optional timing logs, run the foreground desktop helper with
`--diagnostics` (node DNS and TCP) and set `MIHOTERM_PEER_DIAGNOSTICS=1`
on the server watcher (server DNS/TCP, adapter and first upstream byte).
These timings do not certify the full target TLS handshake.

The connections view may show both paths while a pool is idle. Parallel
requests can create more than one session.

Explicit `disable-reuse: true` is honored. Profiles that filter automatically
included proxies by name or type retain the unpooled dialer to preserve
membership. The `MihoTerm.Pool.` prefix is reserved in paired profiles.
Unpaired profiles and external controllers need no changes.

## Idle guard

TCP keepalive checks individual upstream sockets. A live TCP peer can
still stop delivering application data. For an app that can retry, you
can set a deadline on the paired server. Choose a value longer than the
app's normal pauses. This example uses 120 seconds.

```sh
mihoterm network guard set --process myclient --host api.example.org --idle-seconds 120
mihoterm network status
mihoterm network guard off
```

The guard is off by default. It covers only new TCP connections on paired
nodes with the exact process and host reported by Mihomo. Missing process
metadata skips protection. Check the profile's `find-process-mode` setting.

After both directions stay idle, MihoTerm rechecks the counters and closes
only the expired connection. The app must retry. A legitimate pause can
also exceed the deadline. Never enable this for non-retryable work.
