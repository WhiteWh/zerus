# Broker pull: diffs against the client's own files

Status: implemented in `hgs-executor` (`broker-*` commands, `scripts/experiments/desync-artifact/broker*.go`); setup and use in `services/artifact-executor/README.md` (owner direction, 2026-11-30). Extends the build broker's
artifact delivery (`services/artifact-executor/README.md`,
`docs/superpowers/plans/2026-11-25-remote-build-delivery.md`).

## Goal

A person or a script knocks on a build computer's broker, sees what it builds
and has published, and fetches a published output into a local folder. The
broker compares the published files with the files the client already has
and, per file, answers one of:

- `same`: the client's file is already the published one;
- `delta`: only the chunks the client lacks travel, and the client's own file
  is the seed (the reason desync is integrated);
- `full`: the whole new file travels (no local file, or too little to reuse).

No Zerus GUI, model, agent or source checkout is needed on the client.

## Universality rules

- The broker is a generic tool. Code, defaults, documentation and tests name
  no project, studio, company service, storage provider or console platform.
  Platforms, outputs, parts and paths are strings that the setup agent detects
  and writes into the local configuration.
- No dependency on internal infrastructure or third-party delivery services.
  Transfer, indexes and storage are the broker's own (pinned desync engine).
- Any overlay network works (Nebula, Firezone, Tailscale, plain LAN): the
  broker assumes only an IP route. It listens on explicitly configured
  addresses, never on all interfaces by default, and does its own
  authentication and encryption, because overlay identities are not visible to
  it and some overlays end before the host (a gateway or subnet router forwards
  over the LAN in clear).
- Engine-specific knowledge lives in optional modules switched by a flag. The
  first module is `ue`. Without a module the broker publishes arbitrary folders.
- Optional engine services are used when present and replaced when absent
  (for `ue`: Zen, see below).

## Concepts

- **Output**: a named folder the broker may publish, for example a staged build
  or a cook output for one platform. Name, path and kind come from local
  configuration.
- **Generation**: an immutable published state of an output: file list, sizes,
  final SHA-256 per file, desync index per file, source identity (commit and
  local changes if known), producer job and time. A generation is served only
  while its sources are verified unchanged (see Source stability).
- **Part**: a named subset of an output (a cook part, a container group). Parts
  are reported in status and can be pulled alone.
- **Client**: holds a private key whose public fingerprint the broker admits.

## Protocol (v1)

Mutually pinned TLS 1.3, as the existing paired transport. Bounded requests and
responses, bounded idle reads, no redirects, proxies or DNS-dependent trust.

1. `GET /broker/v1/status`: jobs (build, cook, stage, publish) with stage, part,
   progress, result and time; outputs and their latest generations.
2. `GET /broker/v1/outputs/{output}/generations`: the retained generations,
   newest first (`retain` bounds them).
3. `GET /broker/v1/generations/{output}/{id}/catalog?page=N`: pages of 1000
   entries (path, key, size, SHA-256, chunk count, last write, part).
4. `POST /broker/v1/generations/{output}/{id}/plan`: the client sends a page of its
   local file states (path, size, SHA-256 when already known from its local
   cache, otherwise size and modification time only). The answer per file is
   `same`, `delta` (with the index digest and estimated missing bytes), `full`
   (with size) or `remove` (a managed file absent from the generation). The
   broker chooses `full` when the client has no file of that path or when the
   estimated reuse is below a configured threshold; the client may also ask
   for `full`.
5. Delta, client-side planning (default): the client fetches
   `GET /broker/v1/generations/{output}/{id}/files/{key}/index`, chunks its own file with
   the same parameters, and fetches the missing chunks
   (`.../chunks/{id}`), exactly as the existing receiver. The shipped client
   uses step 6 and keeps this path for chunks an in-place assembly needs again.
6. Delta, server-side planning (for slow or relayed links): the client posts
   the chunk IDs of its own file (`POST .../files/{key}/delta`); the broker
   streams the missing chunks in one bounded framed response, so a high-latency
   link needs no per-chunk round trips.
7. Full: `GET .../files/{key}/content` with HTTP Range for resumption.
8. The client rebuilds a delta file in place with desync (its own old bytes
   as the seed, moved data reused, a bounded stash) and installs whole files
   through a temporary file; every file is verified by SHA-256 and gets the
   published last-write time. A failed in-place result falls back to `full`.
9. `POST .../bundle` carries up to 1000 small files (64 MiB) in one response.

Transport retries fetch immutable bytes again; they never re-run a job.

## Source stability and storage

The broker never serves new bytes under an old generation. Builds on a broker
computer run all the time and engine tools rewrite their outputs in place, so
the default keeps published data apart from the build folder:

- **store** (default): every published chunk goes into the broker's own
  content-addressed chunk store (desync's local store, compressed). All
  generations and outputs share it, so a publication adds only new chunks.
  Generations stay servable while the next build rewrites the folder.
  Retention: `retain` generations per output, then a size limit that drops
  the oldest generations first and always keeps each output's newest; chunks
  no retained generation references are removed. Publications and cleanup
  hold one broker-wide lock.
- **snapshot**: hard links to the published files, valid only for producers
  that replace files.
- **live**: the folder itself; a changed file retires the generation with an
  explicit reason and clients move to the newer one.

A file written within `settle_seconds` or changing while it is read is taken as
still being written: a store generation carries its previous version, or skips
a new file until the next publication, so publishing between cook parts never
serves a torn file. Holding the next build until pulls finish (a lease) is not
needed with a store and is not implemented.

## Access

- `broker-access CONFIG add NAME FP` admits a client key; `revoke` removes it.
  With an `access` section the broker instead uses the host access contract
  (zerus-host-access-v1): enrolled devices connect, and reading an output needs
  `artifacts.read` on its project. Keys are generated on the client; private keys never
  leave it. The broker's certificate fingerprint is given to the client through
  a trusted channel (a connection file the operator hands over).
- Read-only by default. Starting jobs remotely is a separate, explicit
  permission.
- The web page (`broker-web`) runs on the client's own loopback and reads the
  broker through the client's pinned connection, so browsers never hold broker
  credentials.

## Limits

The current tree limits (4096 files, 4 MiB catalog) do not fit cook outputs
with hundreds of thousands of files. Catalogs and plans become paged and
indexed on disk; memory stays bounded by the page and by one open file index.
Large containers keep the existing per-file chunk and index limits, with a
larger average chunk where needed.

## Status

Status comes from the broker's own jobs (Teams builds and broker jobs) and
from producer logs that a module understands. A job started outside Zerus can
be registered (`broker-job start|update|finish`), so a script or CI step
reports into the same status. Faces: JSON API, the web page and
`status --watch` in the client.

## Module `ue` (flag)

- `broker-ue CONFIG detect ROOT` lets the setup agent detect the project file,
  engine installation, configured platforms, output folders (staged, cooked,
  packaged), log locations and whether Zen is in use, and write them into the
  local configuration. The agent corrects the result; nothing is hard-coded.
- Progress: `broker-ue CONFIG follow JOB LOG [publish=OUTPUT]` reads the
  engine's standard automation and cook lines (stage markers, cooked and
  remaining package counts, exit code) into the job and publishes the output
  on success.
- Teams templates `ue-cook` (one platform, optionally one part by cook
  folders) and `ue-stage` (stage and pak) queue with `ue-build` through the
  shared-folder lock of the build broker, so cooks never race agent builds.
- Cooked data: when the cook writes into Zen, an output names the oplog and
  the broker refills a folder it owns with `zen oplog mirror --decompress`
  before each publication; when Zen is absent, the cook output folder is an
  ordinary output. The chunk store keeps every generation either way, so Zen
  is never required.
- Container awareness (later stage): I/O store tables of contents carry a hash
  per chunk and the compressed block table, so two generations can be compared
  from their small table files; the module may align desync chunks to those
  blocks to improve reuse. Opaque platform packages stay ordinary files.

## Client

The standalone `hgs-executor` package gains `broker-status`, `broker-pull`
and `broker-web`, each reading one pull configuration (identity, endpoint,
broker fingerprint, output, parts, destination, state):

```
hgs-executor broker-pull PULLCONFIG
```

It keeps a small local state (file identities and digests) so a repeated pull
does not hash unchanged files again.

## Stages

1. Paged catalog and plan endpoint with `same` / `delta` / `full`; client
   `pull` on the existing receiver; per-client admission.
2. Server-side delta streaming; resumable full transfer.
3. Long-lived broker service with generations, retention and source stability
   modes; `hgs broker serve` task in the remote kit.
4. Status: jobs, registration API, web page, `status --watch`.
5. Module `ue`: setup detection, templates, log progress, optional Zen source.
6. Container-aware chunk alignment: deferred until measured. Content-defined
   chunks already find moved compressed blocks; each publication reports the
   bytes it newly stored, which is the measure to watch on real outputs.

## Out of scope

Uploading from clients to the broker, console device deployment (the existing
executor scenario path covers it), and any hosted storage service.
