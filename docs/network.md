# Share a computer's network

The Linux server keeps its rules. Traffic on selected TCP nodes travels
through your computer in both directions. Other nodes and DIRECT stay on
the server. Only apps using the managed proxy are affected.

## Server

Already running a managed build with `mihoterm network inspect`? Skip to
the computer. The original v0.1.3, server TUN and external controllers
do not support pairing.

For a fresh Linux x86-64 preview, extract the ZIP and run these commands
in its directory. Save the printed path, enter your subscription when
prompted, then press **q** to leave the proxy running.

```sh
sha256sum -c SHA256SUMS
realpath ./mihoterm
./mihoterm
```

## Computer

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
python3 mihoterm-share --setup --remote-bin /home/alex/MihoTerm-Network/mihoterm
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
