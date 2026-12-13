# Documentation

## Using MihoTerm

- [中文上手指南](getting-started.zh-CN.md) 介绍首次启动、电脑配对、流量去向和断线处理。
- [Installation](installation.md) covers portable downloads, per-user installation, staged upgrades, and uninstall.
- [Keyboard and CLI usage](usage.md) covers managed mode, attach mode, and everyday commands.
- [Profiles](profiles.md) covers local YAML, subscription URLs, updates, and rollback.
- [Connections](connections.md) and [probes](probes.md) explain the dashboard and how to interpret health checks.
- [Desktop network lending](network.md) shows how to change the route to a proxy node over SSH.
- [TUN](tun.md) explains optional current-user traffic capture on Linux.

## Running a Persistent Proxy

- [Managed runtime](managed-runtime.md) explains process ownership, listeners, configuration inheritance, and shell integration.
- [Recovery and upgrades](reconnect-update.md) explains scoped reconnection, endpoint persistence, and upgrades with tasks running.
- [Compatibility](compatibility.md) records the validated targets and core integrations.

## Contributing

- [Development](development.md) covers the toolchain, local checks, and isolated integration tests.
- [Architecture](architecture.md) and the [API client contract](api-client.md) describe the code and controller interface.
- [Releases](release.md) documents portable builds and acceptance checks.
