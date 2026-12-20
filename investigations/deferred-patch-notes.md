# Deferred Patch Notes

Minor low-impact observations from the 2026-12-20 `patches/` audit that were intentionally left unchanged in `c63afa4`.

## 1. Redundant `try_clone()` during iroh-blobs Android hashing
- **Patch:** `patches/iroh-blobs-v0.105.0-android-sources.patch` (`src/store/fs/options.rs`, `src/store/fs/import.rs`)
- **Detail:** `Options::open_source_file` calls `file.try_clone()` on every lookup for session-local Android descriptors. During hashing, `SourceFileReader` reads via positional `read_at` and does not need an independent seek cursor, though `finish_import_impl` and `open_external` still expect an owned `File`.
- **Impact:** One extra `dup()` syscall per file import on Android.

## 2. Cold-path extra dial before local disposable-room probe
- **Patch:** `patches/croc-v11.6.8-android-local-route.patch` (`src/croc/relay_dial.go`)
- **Detail:** `connectRelayControlContextWithLocalProbe` opens a TCP socket via `raceRelayTCP` first, then calls `dataBeamLocalRouteUsable` (which opens a separate control connection to a disposable room and probes data ports), and only then runs the real-room handshake on the first socket.
- **Impact:** Extra cold-path TCP dial on local-relay attempts; leaves the first socket open while probing. Changing it risks subtle timing changes around `context.AfterFunc` / local-room safety, so kept as-is for now.

## 3. Blocked `os.Stdin` reader goroutine on aborted offer gate
- **Patch:** `patches/croc-v11.6.8-databeam-revisions.patch` (`src/croc/databeam_revision.go`, `readOfferGateReply`)
- **Detail:** `readOfferGateReply` spawns a goroutine blocked on `input.ReadString('\n')` (`bufio.NewReader(os.Stdin)`). If `waitWithKeepalive` returns early on disconnect, error, cancel, or timeout before stdin sends a newline or EOF, that goroutine stays blocked until stdin closes or the process exits.
- **Impact:** Negligible in DataBeam's one-shot Croc subprocess model; would only matter if `Client` were reused in a long-lived Go process.

## Intentional Invariants (Do Not Remove)
- `os.Lstat` in `src/receivefs/root.go` (`managedPath`): required by `os.SameFile(lstatInfo, fstatInfo)` in `openPhysicalRegularNoFollow`.
- SHA-256 verification on bundle members in `src/croc/databeam_managed_receive.go` (`verifyManagedReceive`): `verifyAndCommitBundle` only verifies `xxhash`.
