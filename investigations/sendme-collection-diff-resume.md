# Sendme / EasySendMe Modified-Batch Diff & Resume

*Status: **Slim V1 Implemented & Verified locally** (`58f1c73`, `d6b8494` — not yet pushed). V2 (immediate orphan blob pruning inside the staging store) remains deferred.*

## Current Behavior

In `third_party/sendme/src/core/receive.rs:444`, staging stores are keyed strictly by the root `Collection` hash:

```rust
let dir_name = format!(".sendme-recv-{}", ticket.hash().to_hex());
```

If a sender edits even 1 file in a 50-file folder and resends, the root hash changes, so DataBeam opens an empty `.sendme-recv-<new-hash>` store and re-downloads all 49 unchanged files from scratch (unlike Croc, which supports modified-payload review via `DATABEAM_CROC_REVIEW`).

## How Content-Addressed Reuse Works Today

`iroh-blobs` already deduplicates by BLAKE3 hash inside a single `FsStore`: if a receiver reuses the previous incomplete receive's `FsStore` for a new ticket, `db.remote().local(content).missing()` automatically skips unchanged blobs and fetches only new or modified ones — with 100% content verification (no risk of stitching wrong bytes).

No upstream `iroh-blobs` or `sendme` issue/PR (open or closed) currently covers diffing/reusing a modified `Collection` across a new ticket.

## Trade-offs & Watch-outs

- **Removed files linger on disk** until the staging `.sendme-recv-*` store finishes exporting and is deleted (unless explicitly pruned).
- **Cancel/rollback safety:** Must fetch only the new ticket's small `Collection` metadata to preview the diff (`unchanged` / `modified` / `added` / `removed`), and only carry over/migrate blobs on explicit user confirmation so cancelling preserves the old partial store.
- **Cross-volume / export markers:** Needs careful handling of `EXPORT_MOVED_MARKER`, hardlink vs copy fallbacks, and cleanup across Desktop and Android.
- **Upstream caveat:** `iroh-blobs#266` — RSS grows unboundedly if already-present blobs are repeatedly re-imported into a long-lived store; per-transfer staging stores avoid this once cleaned up.
- **Normal-path overhead:** Zero perf hit on regular receives with no matching previous partial transfer.

## Slim V1 — Implemented Design (`58f1c73`, `d6b8494`)

1. **Read-only bounded metadata preview (`preview_collection_diff` in `third_party/sendme/src/core/cache.rs`):**
   - Immediately returns `Ok(None)` when hashes match, either ticket is not `BlobFormat::HashSeq`, or `.sendme-recv-<old>` is missing / has `EXPORT_MOVED_MARKER`.
   - Reads the local partial collection with cancellation checks inside `collection.iter()` (always calling `db.shutdown()` before returning).
   - Fetches **only** the new root `HashSeq` and metadata child `0` using bounded `ChunkRangesSeq` requests (`MAX_PREVIEW_METADATA_BYTES = 16 MiB`, `MAX_PREVIEW_METADATA_CHUNKS = 16384`) — zero child payload probes or downloads, and drops the `backup_endpoint` mutex before awaiting close.
   - Computes `CollectionDiff` (`unchanged_count`, `unchanged_bytes`, `replaced`, `added`, `removed`). Review prompts require `has_changes() && has_overlap()` (so single-file replacement counts as overlap, while unrelated zero-overlap tickets skip review).
2. **Explicit user confirmation & atomic re-key (`rekey_recv_store`):**
   - **Desktop (`src/app_transfer.rs`, `src/app_history_ui.rs`, `src/app_state.rs`, `src/main.rs`):** Suspends `ticket_verification_deadline` during both preview and modal display, refreshes deadline on apply/fallback, cancels/clears `sendme_diff_job` in `cancel_transfer` / `fail_transfer` / `reset_transfer_inner`, and clears `transfer_code` / `transfer_phase` on decline.
   - **Android (`android/native/src/lib.rs`, `TransferService.kt`, `MainActivity.kt`, `MainActivityPrompts.kt`):** Passes standalone changed tickets as `candidateTicket` (keeping `state.ticket` untouched until apply), binds `sendmeReviewDecision` to `transferId` + `token`, keeps `sendmeReview` in `TRANSIENT_START_KEYS`, checks `stopping` right after `previewSendmeDiff`, preserves the old paused history entry on **Keep partial files** (`keptOldSendmePartial` → `terminal = "paused"`), and routes zero-overlap/non-collection tickets through `START_FRESH` with a new transfer `id` and cache dir.
   - On **Apply**, atomically renames `.sendme-recv-<old>` → `.sendme-recv-<new>` (zero copying; `iroh-blobs` skips unchanged BLAKE3 blobs). Removed blobs are excluded from export and cleaned up with the staging dir via normal completion/discard/aged cleanup.

## Verification

- **`third_party/sendme`:** `62/62` passed (4 ignored), including `compute_collection_diff_classifies_unchanged_replaced_added_removed` (incl. disjoint + single-file replacement `has_overlap()`) and loopback `preview_collection_diff_and_rekey_preserves_old_store_and_skips_removed` (provider `EventSender` asserts only root `HashSeq` + metadata child `0` requested, zero payload requests, raw-blob returns `Ok(None)` with zero requests, oversized `> 16 MiB` metadata rejected cleanly, `EXPORT_MOVED_MARKER` blocks re-key, export excludes `gone.bin`, caller cleanup removes staging dir).
- **Desktop:** `cargo test --locked` and `cargo build --bin databeam --locked` passed after all CodeRabbit fixes.
- **Android (`RZCT9012X2V`, `.preview`):** `libdatabeam_android.so` + Gradle unit/debug/androidTest passed; live `SendmeDiffReviewRegression` passed all 4 phases (`pause` → `reject-and-reopen` → `zero-overlap` fresh `id` → `apply-and-resume-cleaned`) twice (30s).
- **CodeRabbit:** Reviewed across two passes; all valid findings fixed in `58f1c73` and `d6b8494`.

## Remaining Optional Follow-ups (Deferred)

- **V2 immediate orphan pruning:** Remove obsolete blobs inside `.sendme-recv-<new>` right on apply instead of waiting until export completes (matches Croc's `pruneManagedWorkspace`). Only worth building if users report tight disk space mid-resume on large batches.
- **Desktop live E2E / screenshot:** Visually inspect the Desktop `Review updated Sendme files` modal with a real modified-batch transfer if desired.

## Original Implementation Estimate (Pre-Build Reference)

- `third_party/sendme` (`core/receive.rs`, `core/storage.rs`): `~200–350 LOC`
- Desktop (`src/backend/sendme.rs`, `app_transfer.rs`, `app_history_ui.rs` — reusing existing Croc review modal): `~150–250 LOC`
- Android (`android/native/`, `TransferService.kt`, reusing existing Croc review dialog): `~150–250 LOC`
- Tests (unit + cross-platform E2E): `~250–400 LOC`
- **Total:** `~750–1,200 LOC` plus Desktop + Android native engine rebuilds.

## Draft Upstream Issue (Concise / `n0-computer`-Friendly)

*Target repo: `n0-computer/iroh-blobs` (or `n0-computer/sendme` referencing `iroh-blobs`).*

**Title:** `API idea: diff two Collections and carry over matching blobs for resuming modified transfers`

```markdown
When a sender modifies a file in a folder and re-shares it, the root `Collection` hash changes — so receivers using per-transfer `FsStore` staging dirs (like `sendme`'s `.sendme-recv-<hash>`) open an empty store and re-download every unchanged file.

Since blobs are already BLAKE3-addressed, would you consider a small helper/API for this workflow? For example:
- Diffing an existing local `Collection` against a remote/new `Collection` (`unchanged` / `modified` / `added` / `removed` entries and byte counts), and
- Reusing or importing matching complete/partial blobs from a previous staging `FsStore` into a new one (or safely re-keying/reusing the store while dropping removed entries) without mutating the old store if the user cancels.

This would be especially useful for `sendme` (and file-transfer apps built on top of it) so users can resume an interrupted folder transfer after a minor edit without re-fetching unchanged data.

Happy to help clarify requirements or test if this fits the roadmap.
```
