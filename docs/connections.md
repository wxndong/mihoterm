# Live connections

The read-only view shows application connections, their routes and current
transfer rates. It omits the private dialer rows that MihoTerm creates for
[network sharing](network.md).

## Opening the view

Press `c` on the dashboard. The connection table replaces the policy-group and
proxy panes. The header keeps its status line and adds a real-time aggregate
throughput reading.

| Key | Action |
| --- | --- |
| `c` | Open the connections view from the dashboard |
| `Up` / `Down` | Move the selection |
| `Home` / `End` | Jump to the first / last visible connection |
| `/` | Search the host, network, chain, and rule columns |
| `Esc` | Clear the search, or return to the dashboard when the search is empty |
| `Left` | Return to the dashboard |
| `r` | Request an immediate refresh |
| `q` / `Ctrl-C` | Close the TUI (the proxy keeps running) |

## Columns

- **Host** — the request host (SNI / `Host` header) when known, otherwise the
  destination `ip:port`.
- **Net** shows `tcp` or `udp`.
- **Node path** appears during network sharing. It shows which paths are
  active for the node endpoint. `Both` means desktop and server sockets
  coexist. Mihomo supplies no ID linking a request to its underlying dialer.
- **Chain** lists the outbound proxy followed by its policy groups.
- **Rule** shows the matching rule and payload.

Narrow terminals omit **Net** and **Rule**.

## Transfer rates

**Up/s** and **Down/s** use the byte difference between two samples of
the same connection ID and start time, divided by elapsed time. A dash
means the baseline is missing or the counter reset. Zero means there was
no measured transfer in that direction.

The header uses Mihomo's aggregate counters. Both readings come from
[`/connections`](https://wiki.metacubex.one/en/api/#connections) on the
dashboard refresh interval (`--refresh-ms`, default 1500 ms). Failed
refreshes discard the baseline. The controller response limit is 32 MiB.

The optional [idle guard](network.md#idle-guard) runs independently of
the dashboard. A zero rate alone never triggers a reconnect.

## Explicit reconnect

Normal selection affects new connections. In its confirmation prompt, `r`
selects and reconnects the affected group; `y` retains existing streams.
The equivalent explicit command is:

```console
mihoterm select --group "AI" --proxy "Proxy B" --reconnect
```

MihoTerm captures connection IDs whose recorded chain contains the selected
group before changing the selection, then closes only those IDs. Other groups
and newly established connections are not swept. No all-connections DELETE is
used. Snapshot or selection failure does not close streams. Cleanup has four
workers and a ten-second total deadline; partial failure is reported as a
successful selection with incomplete cleanup. Re-selecting the current proxy
is a no-op. Clients must reconnect; an in-flight response can be interrupted.
