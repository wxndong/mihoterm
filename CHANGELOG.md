# Changelog

All notable changes to MihoTerm will be documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.3] - 2026-12-26

### Fixed

- Signal desktop CONNECT failures from the dedicated AnyTLS dialer.
  Drop a silent new wire without resetting healthy transfers.
- Compare paired HTTPS results before switching paths. Let the native
  idle sweep retire unused sessions after repeated path-specific failures.

### Added

- Keep warming the server during desktop backoff. Request early checks on stalled
  uploads and report per-path results, with optional transport timings.
- Exercise silent upstreams, live SSH with rejected dials, idle replacement
  and held transfers against a local AnyTLS server.

## [0.2.2] - 2026-12-26

### Added

- Reuse AnyTLS sessions in separate desktop and server pools. Prepare the
  fallback path with independent checks and switch new requests without
  replaying active transfers.

### Fixed

- Resolve enrolled node hostnames on the computer lending its network.
  Server fallback keeps the server DNS policy, rules and node selections.
  Update both components to use desktop resolution.
- Check HTTPS through the selected node and show the last result separately
  from SSH heartbeat status. Keep new connections on the server until two
  independent desktop HTTPS checks pass. Back off failed recovery checks.
- Prefer recently verified desktop DNS answers and temporarily deprioritize
  addresses that fail checks. Update both components to enable feedback.
- Release profile locks explicitly even when child processes inherit them.

## [0.2.1] - 2026-12-15

### Fixed

- Show measured transfer rates and active node paths in Connections.
  Hide the private dialer rows used for network sharing.
- Keep established transfers alive when the desktop heartbeat fails.
  Probe each upstream TCP socket independently.

### Added

- Allow an upgraded transport to take new connections while the previous one drains.
- [Optional idle guard](docs/network.md#idle-guard) for applications that retry interrupted requests.

## [0.2.0] - 2026-12-14

### Added

- [Share a computer’s network](docs/network.md) with multiple Linux
  servers. Choose nodes on macOS, Linux or Windows (experimental).
  macOS can also start sharing at login.
- Press `n` to switch networks without changing proxy mode. New connections
  fall back to the server if the computer disconnects.
- Run `mihoterm network watch` to pair a running v0.1.3 session without restarting it.
- See upload and download totals per server. No data cap applies by default.

### Fixed

- Report the specific supervisor error when a background start fails, including
  an occupied required DNS listener. Raw core logs stay private.

### Security

- Update `serde_json` and `url` to address four RustSec advisories.

## [0.1.3] - 2026-11-22

### Fixed

- Keep subscription DNS listeners on loopback when node or direct DNS depends on
  them, preserving Mihomo host aliases and split-DNS policy across profile
  updates and restarts. An occupied port leaves the current configuration in
  place.
- Retry saved selector choices while the controller is loading its proxies,
  then restore the choices that are still available.

### Security

- Update bundled SQLite and Rustix to versions that address
  [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html) and
  [RUSTSEC-2026-0486](https://rustsec.org/advisories/RUSTSEC-2026-0486.html).

### Build

- Building from source now requires Rust 1.89.

### Tests

- Exercise hosts redirects, live profile updates, restart persistence, and
  occupied DNS ports against the pinned Mihomo core in CI.

## [0.1.2] - 2026-10-24

### Fixed

- Preserve subscription DNS, split-DNS policy, fallback and bootstrap servers
  instead of injecting system DNS into the node resolver pool.
- Adapt node and direct DNS references to the subscription DNS listener removed
  by managed mode. Recognize loopback aliases, IPv4/IPv6 and arbitrary ports;
  retain independent local resolver services and explicit node resolver policy.
- Preserve the complete provider resolver pipeline where it can be inherited.
  Reject cyclic or ambiguous mixed/parameterized self-references before live
  application instead of flattening policy or falling back to unrelated DNS.
- Explain that non-Mihomo subscription responses may require enabling download
  access at the provider; failed downloads retain the working cached profile.
- Update rustls, webpki and Tokio to patched compatible releases identified by
  the release dependency audit.

### Tests

- Add provider-DNS regressions and an isolated real-Mihomo test with conflicting
  DNS answers, profile replacement, rejection rollback and established streams.
- Run the real-core DNS regression in GitHub CI on main pushes and pull requests.

### Compatibility

- Keep subscription IPv6, DNS IPv6, unified-delay and TLS preferences. No desktop
  client's DNS override preset or machine-specific resolver is bundled.
- Keep Mihomo v1.19.29 and the existing Linux x86_64 portable release scope.
  Upgrades can be staged without restarting an active proxy or Codex process.

## [0.1.1] - 2026-10-10

### Added

- Explicit `tun status|enable|disable` with durable, owner-only settings, Linux
  core capability checks, current-UID capture and private-network exclusions.
  TUN remains disabled by default and never comes from subscription content.
- Managed recovery can take ownership of a static upstream fallback group,
  preserving its node boundary while converting it to a sticky selector.

### Fixed

- Probe Codex's real responses path with an unauthenticated POST: only 401
  counts as reachable; Cloudflare challenges are reported separately. Private,
  node-bound HTTP listeners probe candidates without rotating the active exit.
  Managed checks run every minute and require a managed proxy restart on upgrade.
- Flatten managed selectors to permitted leaves and pin OpenAI domain rules to
  the same group, removing native fallback paths from the active managed route.
- Recognize Codex TLS handshake EOF and connection timeout feedback, count the
  first retry once per request, and require transport failures to persist for
  at least one minute before automatic route changes.
- Apply a shared two-switch hourly budget to every automatic recovery path,
  with a five-minute cooldown and thirty-minute failed-node quarantine.
- Preserve unread diagnostic rows when a busy database exceeds one batch.

### Validation scope

- Linux x86_64 portable archive, core configuration validation, automated
  recovery and installer checks. Privileged TUN packet capture requires
  administrator-provisioned core capabilities and is not claimed by rootless CI.

## [0.1.0] - 2026-10-02

### Added

- Opt-in `profile policy ID --group NAME --apply` for persistent Codex recovery
  within the chosen subscription selector, including static nested members.
- Bounded repeated-probe recovery, cooldown, temporary node exclusion, and private
  diagnostic events. Recovery never leaves the configured group.
- Optional read-only Codex diagnostic feedback for repeated transport failures
  when short probes still pass; auth, quota and explicit service errors are excluded.
- `watch` for activating the new recovery monitor alongside an older supervisor
  without replacing its core, listeners or established connections.
- Real-core fault-injection coverage for target-specific failures, stalled SSE,
  scope limits, refresh/restart persistence and staged upgrades.

### Fixed

- Preserve the active in-scope leaf when enabling recovery, instead of rotating
  a working route to the first member of a new fallback.
- Prevent aligned controller and recovery timers from repeatedly skipping
  network checks because of a briefly held session lock.
- Verify Mihomo's per-URL expected-status evidence instead of treating a positive
  delay as proof of health; rejected HTTP statuses must not be reported healthy.
- Keep local recovery policy separate from generated runtime configuration and
  retain the previous revision when regeneration or application fails.

### Release scope

- Stable Linux x86_64 portable release with English release metadata. ARM targets
  remain unvalidated. External availability and uninterrupted model streams are
  not guaranteed by short endpoint checks.

## [0.1.0-alpha.7] - 2026-09-28

### Fixed

- Replace subscriptions with different policy groups without requiring a new
  profile: retain a compatible custom fallback, or remove the incompatible
  inherited fallback and keep the new subscription's own groups.
- Report removal of an inherited fallback in both the CLI and TUI only after
  successful replacement. Explicitly supplied invalid policies remain errors.
- Fetch each replacement document once, preserve strict same-source refresh
  validation, and restore the old source and policy if live application fails.

### Tests

- Cover renamed groups, changed group types, missing leaf nodes, generated-name
  collisions, provider-only documents, explicit invalid policies, and rollback.
- Exercise HTTPS provider replacement against a real isolated Mihomo instance,
  including rejected runtime configuration and unchanged authenticated listeners
  and established streams.

## [0.1.0-alpha.6] - 2026-09-27

### Added

- Explicit reconnection of only the selected policy group's matching connections.
- Persistent subscription fallback policy and a protected-file `profile source`
  command for changing the source without replacing a live proxy endpoint.

### Fixed

- Preserve saved proxy ports and credentials across supervised recovery and
  explicit stop/start; report occupied endpoints instead of silently moving them.
- Enable concurrent node dialing and profile-derived TCP DNS alternatives in
  managed configurations when the subscription has not specified them.
- Check the local controller every five seconds and recover after two failed
  one-second probes, independently of the external-network recovery cooldown.
- Refresh real HTTPS subscriptions through the authenticated managed proxy when
  direct download fails, retaining TLS verification and cached working profiles.
- Persist an optional AI fallback policy with the subscription source and
  regenerate its direct leaf-node membership on every refresh.
- Retain the latest hot-switched profile identity when a supervised child
  restarts, instead of overwriting it with the supervisor's startup profile.
- Separate Codex's ChatGPT route from OpenAI API health checks; retain legacy
  probe aliases and recognize the Codex endpoint's HEAD 405 response.
- Display expired, missing, and failed probe evidence explicitly instead of
  presenting a stale failure as current node health or zero-millisecond latency.
- Update rustls and the transitive LRU cache dependency to address
  RUSTSEC-2026-0285 and RUSTSEC-2026-0253.

## [0.1.0-alpha.5] - 2026-08-28

### Added

- A foreground managed supervisor with bounded same-endpoint Mihomo child
  restart, durable desired profile/mode/selector state, and systemd
  `Restart=on-failure` integration.
- `mihoterm doctor [--repair]` for profile revision, controller, Codex probe,
  and inherited session-marker diagnostics plus bounded recovery.
- Listener-preserving `profile update ID --apply` and automatic active-profile
  apply from the TUI, including an immediate bounded health check and recovery
  through remembered or profile-authored policy groups.
- Staged installer upgrades with `--defer-runtime-restart`, leaving the active
  managed runtime's PID, session, credentials, and loopback ports unchanged by
  the installation.

### Changed

- Runtime discovery now remains consistent when SSH or non-login environments
  omit `XDG_RUNTIME_DIR`, and falls back to owner-only durable state only when
  the per-user runtime is unavailable.
- Profile rollback now keeps the source descriptor and validated YAML revision
  paired.

### Fixed

- Prevent an active subscription refresh from being skipped merely because its
  profile ID did not change.
- Re-synchronize a missing autostart-enabled shell session without undoing an
  explicit stop.
- Accept an installer-owned service definition from an older immutable release
  while atomically updating its on-disk unit during an upgrade.
- Make foreground session and desired-state operations fail fast on contended
  locks while bounded startup polling continues to honor its timeout.

## [0.1.0-alpha.4] - 2026-08-17

### Added

- Confirmed live switching between stored subscription profiles in the managed
  TUI while preserving the current loopback proxy endpoint.
- Default-on installer choice for a per-user `mihoterm.service`, with explicit
  `--autostart` and `--no-autostart` automation controls.
- An explicit bilingual Global, Rule, and Direct mode chooser.

### Changed

- Cold managed sessions now default to Global mode without modifying stored
  profiles; Global mode shows only the GLOBAL selector and its nodes.
- Installing a different version safely stops the exact old managed process,
  preserves its active profile, and restarts or rolls back atomically.

### Fixed

- Refresh dashboard policy groups and proxies immediately after a profile
  switch, with rollback if Mihomo rejects or MihoTerm cannot persist the
  replacement configuration.

## [0.1.0-alpha.3] - 2026-08-12

### Added

- A read-only live connections view (`c`) backed by the Mihomo `/connections`
  endpoint, with host, network, proxy chain, rule, and per-connection
  throughput columns, plus a real-time aggregate upload/download rate in the
  header.
- A typed `ApiClient::connections` method and connection models.
- A headless `probe` command for running built-in or configured targets through
  an explicitly named Mihomo proxy, with per-target output and aggregate exit
  status.

### Fixed

- Prevent managed profiles from entering a proxy-node DNS bootstrap cycle when
  they enable DNS but omit `proxy-server-nameserver`; MihoTerm now derives the
  dedicated node resolvers from the profile's own `default-nameserver` while
  preserving explicit DNS policy.

## [0.1.0-alpha.2] - 2026-07-27

### Added

- A persistent per-user Mihomo lifecycle with `start`, `stop`, `status`,
  `env`, `shell`, and `exec` commands.
- Generated authentication for the loopback mixed proxy, plus owner-only
  session descriptors and PID-reuse-resistant stop behavior.
- Reversible Bash integration that loads the active proxy in new shells and
  restores pre-existing proxy variables after stop or uninstall.
- A versioned user-local installer and safe uninstaller; profiles and
  configuration are preserved unless `--purge` is requested.
- TUI subscription management with arrow-key navigation, hidden URL input,
  redacted source summaries, validated add/replace, and background update.
- Installer lifecycle coverage in the local CI entry point.

### Changed

- Closing the TUI no longer stops the managed proxy.
- Portable archives now include `install.sh` and the Bash integration hook.

### Fixed

- Wrap status messages and context-sensitive controls in narrow terminals
  instead of silently truncating them.

## [0.1.0-alpha.1] - 2026-07-26

### Added

- Initial project contracts and local validation entry point.
- Typed, timeout-bounded Mihomo API reads for version, runtime configuration,
  and proxy state.
- Mock-controller contract tests covering authentication, URL prefixes,
  response parsing, and error redaction.
- Read-only, non-blocking terminal views for policy groups and proxies.
- Arrow-key focus and movement, list search, manual refresh, and a sanitized
  headless status command.
- Permission checks for controller secret files and reliable terminal
  restoration on normal exit, signals, errors, and panics.
- Confirmed proxy selection and Mihomo mode changes through typed API writes.
- Separate Google, OpenAI/Codex, and GitHub delay probes with explicit expected
  HTTP statuses.
- A validated, redacted custom-probe model for the upcoming XDG configuration.
- Owner-only XDG configuration loading for custom HTTPS probe targets.
- Named profile import from a protected HTTPS URL file or local Mihomo YAML.
- Bounded downloads, structural YAML validation, private storage, serialized
  mutations, atomic updates, and one-step rollback for managed profiles.
- Profile management commands that never alter a running Mihomo instance.
- An opt-in managed runtime with preflight validation, dynamically reserved
  loopback ports, a random API secret, private files, and exact child cleanup.
- A hardened derived configuration that disables TUN, iptables, extra
  listeners, tunnels, inbound servers, external UI, and non-loopback control.
- A minimal child wrapper that clears inherited environment overrides, applies
  `umask 077`, and requests automatic termination if MihoTerm disappears.
- Guided first-run setup with a hidden subscription URL prompt and deterministic
  profile selection.
- Explicit attach mode; the no-argument command now starts an isolated managed
  instance instead of implicitly connecting to another process.
- Static portable bundle tooling with a checksum-pinned official Mihomo core,
  license separation, and reproducible archive metadata.
- Checksum-pinned Mihomo GeoIP and GeoSite data for deterministic cold starts
  when GitHub is unreachable before the proxy is running.
- Ring-based rustls cryptography to reduce the static MihoTerm binary size.

### Fixed

- Request Mihomo-compatible YAML from subscription services that select their
  response format from the client identifier.

[Unreleased]: https://github.com/wxndong/mihoterm/compare/v0.2.3...HEAD
[0.2.3]: https://github.com/wxndong/mihoterm/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/wxndong/mihoterm/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/wxndong/mihoterm/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/wxndong/mihoterm/compare/v0.1.3...v0.2.0
[0.1.3]: https://github.com/wxndong/mihoterm/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/wxndong/mihoterm/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/wxndong/mihoterm/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/wxndong/mihoterm/compare/v0.1.0-alpha.7...v0.1.0
[0.1.0-alpha.7]: https://github.com/wxndong/mihoterm/compare/v0.1.0-alpha.6...v0.1.0-alpha.7
[0.1.0-alpha.6]: https://github.com/wxndong/mihoterm/compare/v0.1.0-alpha.5...v0.1.0-alpha.6
[0.1.0-alpha.5]: https://github.com/wxndong/mihoterm/compare/v0.1.0-alpha.4...v0.1.0-alpha.5
[0.1.0-alpha.4]: https://github.com/wxndong/mihoterm/compare/v0.1.0-alpha.3...v0.1.0-alpha.4
[0.1.0-alpha.3]: https://github.com/wxndong/mihoterm/compare/v0.1.0-alpha.2...v0.1.0-alpha.3
[0.1.0-alpha.2]: https://github.com/wxndong/mihoterm/compare/v0.1.0-alpha.1...v0.1.0-alpha.2
[0.1.0-alpha.1]: https://github.com/wxndong/mihoterm/releases/tag/v0.1.0-alpha.1
