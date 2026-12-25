# Release Process

MihoTerm follows Semantic Versioning. Pre-release tags mark capability gates,
not dates.

1. Update `CHANGELOG.md` and the crate version.
2. Run `./scripts/ci-local.sh` from a clean checkout.
3. Build and smoke-test every supported release target.
4. Verify pinned Mihomo core and GeoIP/GeoSite assets before assembling
   portable archives.
5. Scan tracked files and Git history for secrets and personal data.
6. Create an annotated tag on a `main` commit.
7. Publish archives, third-party notices, and `SHA256SUMS`.
8. Download and verify the published artifacts independently.

## Supported release scope

Stable releases currently support Linux x86_64. ARM build targets exist but are
not advertised as validated release assets. The completed alpha milestones are
recorded in `CHANGELOG.md`; they are historical tags and are not renamed.
Release titles, notes, artifact names and contributor documentation use English.
Localized terminal UI text remains supported.

## Recovery gates

Run `scripts/ci-release-local.sh x86_64-unknown-linux-musl`, then test the
executable and core extracted from that exact archive with:

- `tests/integration/test-subscription.py`;
- `tests/integration/test-managed-dns.py` (provider DNS, self-references, and safe hot reload);
- `tests/integration/test-managed-hosts-dns.py` (host aliases, restart, and occupied listener ports);
- `tests/integration/test-peer.py` (repeat with `--legacy-binary` for in-place pairing
  and add `--previous-peer` with a v0.2.0 binary to test live handoff);
- `tests/integration/test-anytls.py` (local TLS server, physical dial counts and held streams),
- `tests/integration/test-resilience.py`;
- `tests/integration/test-managed-recovery.py` (also pass `--legacy-binary` when validating
  a staged upgrade from a supported older release).

Use the scripts' `--help` for isolated state paths. Complete an authenticated
Codex canary on a separate proxy before applying production policy. Record the
actual test results and observation window; do not equate short probes or a
single model response with sustained external network availability.

Keep protected production process identities and endpoint credentials unchanged
when staging an update. Retain the executable used by any live owner. Publish
only after local gates pass, inspect GitHub CI separately, and verify the release
commit, main branch, tag and independently downloaded archive hashes agree.

Portable builds use Zig 0.16.0 and cargo-zigbuild 0.23.0. Mihomo asset names,
versions, and SHA-256 values are reviewed in `packaging/mihomo-assets.tsv`.
Standard data commits and SHA-256 values are reviewed in
`packaging/geodata-assets.tsv`.

## Upgrading a watcher that already uses peer.d

For a live upgrade from v0.2.1 or the v0.2.2 preview, follow the procedure
below using `peer-v2.d` in place of `peer.d` for the new watcher. Create
both private directories before starting it. If the running watcher already
owns `peer-v2.d`, use `peer-pools.d` for this handoff. Leave the older directories
and watchers in place until transfers finish. From a live v0.2.2 watcher
using `peer-pools.d`, stage the new watcher in `peer-recovery.d` instead. Fresh installs need neither.

## Upgrading an active v0.2.0 watcher

For a live handoff, keep the previous watcher and desktop running. Before
starting the new watcher, create owner-only `peer.d` directories in both
the state directory and the current session's run directory. This isolates
the new lease, settings, and adapter lock. Never replace a live lock.

Start `mihoterm network watch` with the new binary and pair the same nodes
from a second desktop process. Confirm the session, listener, selectors
and held transfers survive. Keep the state directory's `peer.d` for
subsequent logins. Retire the old processes only after their connections
drain. Ordinary fresh installs do not need these directories.
