# Architecture

## Process model

```
Browser (React UI) ──HTTP/WS, 127.0.0.1 only──▶ pulsed ◀──QUIC (M2)──▶ pulsed on other devices
```

One daemon per device. It owns the file index and (from M2) talks to peers.
The UI is a client of the local daemon only.

## Crates

| Crate | Responsibility | Depends on |
|---|---|---|
| `pulse-core` | Ids, models, version vectors, FastCDC chunking + BLAKE3. Pure, no I/O. | — |
| `pulse-store` | SQLite schema and queries (sqlx, embedded migrations). | core |
| `pulse-fs` | Scanner, `.pulseignore`, watcher, `FolderManager` runners. | core, store |
| `pulse-api` | axum REST + WebSocket, auth, DTOs exported to TS. | core, store, fs, net |
| `pulse-sync` | `pulsed` binary: config, secrets, wiring, embedded UI. | all |
| `pulse-net` | iroh endpoint; from M2 also pairing, index exchange, chunk transfer. | core (store from #3) |

## Peer transport

`pulse-net` runs one iroh endpoint per daemon. The endpoint's secret key is
the device key, so its endpoint id *is* the device id: dialing a `DeviceId`
reaches that device, and QUIC/TLS proves the remote holds the key.

- **ALPN** `pulse/1`. The number changes only for breaking changes; finer
  version negotiation happens in the handshake.
- **LAN-only in M2.** Peers find each other with mDNS
  (`iroh-mdns-address-lookup`). No relays, and nothing is published to outside
  servers (iroh's `Minimal` preset with `RelayMode::Disabled`). iroh's
  `portmapper` and `metrics` features are off. Relays and hole punching are M4.
- **Binding.** UDP on all interfaces (unlike the loopback-only API), on a free
  port unless `--p2p-port` / `PULSE_P2P_PORT` is set. `--no-mdns` turns
  discovery off. `/api/health` reports the endpoint's direct addresses.
- **macOS** needs the Local Network permission for mDNS; without it multicast
  sends fail with "No route to host" and peers can only be dialed by address.
- Until pairing (#3) adds known devices, the only protocol served is a
  placeholder `ping` → `pong`, which is why accepting any peer is safe for now.

## Identity and local security

- **Device id**: Ed25519 public key (`<data-dir>/device.key`, mode 0600),
  shown as base32. It's the same key type iroh uses for node ids, so M2 can
  reuse it directly. Version vectors key on its first 8 bytes (`short()`).
- **API token**: 32 random bytes (`<data-dir>/api-token`, 0600). Accepted as a
  `Bearer` header, as the `pulse_token` cookie (set as `HttpOnly; SameSite=Strict`
  when the embedded UI loads), or as `?token=` on `/api/events` only.
- **Host check**: every request must carry a `localhost`/`127.0.0.1`/`[::1]`
  Host header, which blocks DNS-rebinding attacks from web pages.
- The daemon refuses non-loopback `--listen` addresses.

## Folder model

A folder has a random id (`abcde-fgh23`) that peers will agree on. The local
path is per-device. Per-device settings: mode (send-receive / send-only /
receive-only), paused, rescan interval.

Guards when adding a folder: absolute path, exists, not `/`, doesn't overlap
another folder, doesn't overlap the daemon's data dir (otherwise the daemon
would index its own database writes).

## Index

`files` holds one row per path ever seen in a folder:

- `size`, `mtime_ns`, `hash` (whole-file BLAKE3)
- `version`: a version vector (`{deviceShort: counter}`), bumped on each local
  content change, so M2 can tell "newer" apart from "concurrent edit → conflict"
- `sequence`: a per-folder monotonically increasing change number, so peers can
  ask "what changed since N"
- `deleted`: tombstones, so deletions propagate

`chunks` holds each file's content-defined chunks (FastCDC, 64 KiB min, 256 KiB
avg, 1 MiB max) with their BLAKE3 hashes, indexed by hash so M2 can reuse local
data instead of downloading it.

A changed mtime with identical contents updates the mtime only: no new version
and no sync traffic.

## Scanning

`FolderManager` runs one task per active folder:

1. Initial full scan.
2. Rescan on (a) debounced watcher events (1.5 s), (b) user request, or
   (c) the periodic interval (default 1 h), which covers missed events.
   Triggers arriving during a scan are coalesced into one follow-up scan.

A scan walks the tree on a blocking thread (`ignore` crate, honouring
`.pulseignore`, skipping `.pulse/`, `.pulse-tmp-*` and symlinks). It hashes only
files whose size or mtime changed, and streams changes to the async side, which
commits them in batches of 256. A file that changes while it's being hashed is
skipped until the next event. Paths the walk couldn't read are never tombstoned.

The UI gets `folderStatusChanged`, `indexUpdated` and `foldersChanged` events
over `/api/events` and updates its TanStack Query cache from them.

## Sync groups (multi-peer)

A folder is shared by a **sync group**: the set of devices that have the
folder's id. Groups can have any number of members, and the protocol is
designed for N peers from the start, even though M2 tests with two.

- **Membership.** Each member stores the group's member list. Changes to it
  (add, remove) carry a version vector like file changes do, so every member
  converges on the same list.
- **Topology.** Peers connect to whichever members they can reach. A full
  mesh isn't required: index entries carry the *originating* device's
  version vector, so a change made on A reaches C via B, and B can serve the
  data to C.
- **Per-peer state.** For each (folder, peer) we keep the last sequence
  received from that peer and that peer's index. That answers "who has which
  version" and "what do I still need".
- **Fetching.** Missing chunks can come from any connected member that has
  the needed version, several in parallel.
- **Introductions.** When a device joins, an existing member introduces it to
  the others, so it connects directly instead of only through its sponsor.
  Devices can decline auto-introduced peers.
- **Removal.** A removed device's changes are no longer accepted for that
  folder, and members stop sending it data. Files it already has can't be
  recalled.
- **Conflicts.** Concurrent edits from any number of devices are detected
  with version vectors. All members must pick the same winner using a
  deterministic rule (newest mtime, then device id), so conflict copies don't
  multiply as the change spreads.
- **Tombstones.** A deletion record can be dropped only once every member's
  index shows the deletion.
- **Modes.** Per-device modes still apply. A receive-only device doesn't
  announce its own local changes, but can still serve data it holds to other
  members.

## Roadmap

- **M2: two peers on a LAN (N-ready data model).** `pulse-net` on iroh;
  pairing by ticket/QR; folder share offers and accepts; index exchange by
  sequence; chunk fetching; atomic writes via `.pulse-tmp-*` and rename; a
  protocol version in the handshake; `pulsed service install`. Per-peer state
  is stored per (folder, device), never as "the other side".
- **M3: multi-peer sync groups.** Group membership with versioned member
  lists; introductions; transitive propagation; multi-source chunk fetching;
  per-peer sync progress; removing a device; deterministic conflict winners;
  tombstone cleanup once all members have seen a deletion. Tested with 3 to 5
  daemons doing random edits and checking that all converge.
- **M4: beyond the LAN.** Hole punching and relay fallback; reconnect and
  resume; members on different networks syncing through whichever peers are
  reachable.
- **M5: UI.** Devices page; group membership per folder (who has it, how far
  along each member is); pairing QR; folder invites; transfer progress.
- **M6: robustness.** Conflict copies surfaced in the UI; versioning and
  trash in `.pulse/`; bandwidth limits; case-insensitive filesystems; symlink
  policy; Unicode filename normalization.
