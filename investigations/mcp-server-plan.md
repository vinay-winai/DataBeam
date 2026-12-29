# DataBeam Desktop MCP Server Plan (`databeam --mcp`)

> **Status:** Deferred for later review (no code written yet). Decisions #2 and #3 are settled below; #1 and #4 remain open.
>
> **Scope:** Desktop only (`windows-x64`, `macos-universal`, `linux-x64`, `linux-arm64`) — `0 B` impact on Android.
>
> **Target binary delta:** **~50–150 KB** (zero new crates; reuses `serde`, `serde_json`, `tokio`, and existing `backend/` modules).

---

## 1. Goals & Non-Goals

**Goals**
- Expose DataBeam transfers to MCP clients (Claude Desktop, Cursor, Antigravity, etc.) via **`databeam --mcp`** over **stdio (JSON-RPC 2.0)** with no Node/Python runtime and no open TCP/HTTP port.
- Reuse existing transfer engines (`backend::croc_send`, `backend::croc_receive`, `backend::sendme::spawn_sendme_sender`, `backend::sendme_receive`), relay pin policy, `croc_history`, and `DATABEAM_SETTINGS_FILE` isolation.
- Guarantee safe coexistence with an already-running GUI window and clean teardown of spawned `croc` / `sendme` tasks when the MCP client disconnects.

**Non-Goals (v1)**
- No HTTP/SSE network transport (keeps attack surface local-only).
- No Android MCP server.
- No destructive tools (no settings reset, no deleting user files/history, no modifying paired devices or `Discovery mode`).
- No silent bypass of custom relay privacy pins, `Accept/Decline`, or SAS verification when enabled.

---

## 2. Entry Point & Architecture

Right after `app_update::run_helper_if_requested()` in [src/main.rs](../src/main.rs#L1773-L1780), **before** `enforce_single_instance_release()` and `eframe::run_native()`:

```rust
if mcp::run_if_requested() {
    return Ok(());
}
```

```mermaid
flowchart LR
    Client["MCP Client (Claude / Cursor / Antigravity)"] <-->|"stdio JSON-RPC 2.0 (newline-delimited)"| Loop["src/mcp/mod.rs (headless loop)"]
    Loop --> Jobs["JobRegistry (max 4 active transfers)"]
    Jobs --> Croc["backend::croc_send / croc_receive"]
    Jobs --> Sendme["backend::sendme::spawn_sendme_sender / sendme_receive"]
    Loop --> Hist["croc_history (read-only list / atomic receive save)"]
    Loop -.->|"Phase 2 (optional local IPC)"| GUI["Running DataBeam GUI (live LAN peers & offers)"]
```

### Module layout (keep changes minimal)
- `src/mcp/mod.rs` — CLI arg check (`--mcp` only, strict exact match), stdio framing loop, graceful EOF/signal shutdown, `stderr`-only logging.
- `src/mcp/protocol.rs` — JSON-RPC 2.0 request/response/error types, MCP `initialize` / `notifications/initialized` / `ping` / `tools/list` / `tools/call` dispatch, capability negotiation.
- `src/mcp/jobs.rs` — In-memory `JobRegistry` wrapping `TransferEvent` receivers + `ProcessHandle`, bounded concurrency, progress snapshots, `cancel_on_exit()` cleanup on shutdown.
- `src/mcp/security.rs` — Path denylist/validation, code/flag sanitization, text size cap, redaction helper reuse (`redact_croc_pass_flag`).

No GUI, `eframe`, `egui`, tray, `GuideMonitor`, auto-updater, or `PairingManager` WAN listeners are started in `--mcp` mode.

---

## 3. Tool Surface (Phased)

### Phase 1 — Headless stdio (no GUI IPC required)
| Tool | Inputs | Returns | Notes |
| --- | --- | --- | --- |
| `get_status` | `{}` | `{ version, settings_profile, croc_available, croc_version, sendme_available, custom_relay_active, custom_relay_endpoint?, active_transfers, default_download_dir }` | Returns `settings_profile` (`"basic" \| "advanced"`) and `custom_relay_endpoint` (`"host:port"`) when a custom relay is active; never returns custom relay credentials/passwords. |
| `send_files` | `{ paths: string[], engine?: "croc" \| "sendme" \| "easysendme", code?: string, confirm_sas?: bool, transport?: "auto" \| "relay_keep_lan" \| "always_relay" }` | `{ transfer_id, state, engine, code_or_ticket? }` | Async job! When omitted, defaults match Basic mode (`easysendme` with `croc` fallback on Sendme relay outage, `relay_keep_lan` via `effective_croc_route_preference()`, `confirm_sas = false`, unwrap on; `always_relay` remains opt-in only for Advanced/legacy parity). Waits up to `10 s` for initial code/ticket generation (or returns `preparing` immediately if slower). Rejects empty/missing/denied paths. |
| `send_text` | `{ text: string, code?: string, confirm_sas?: bool }` | `{ transfer_id, state, code? }` | Croc text only (`text.len() <= 8 MiB`). |
| `receive` | `{ input: string, output_dir?: string, engine?: "croc" \| "sendme" \| "easysendme", confirm_sas?: bool }` | `{ transfer_id, state, engine, output_dir }` | Accepts Croc code, `getcroc.com` URL (incl. `pakeMode` / `relay`), EasySendMe code, or Sendme ticket. Defaults `output_dir` to Downloads/DataBeam. |
| `transfer_status` | `{ transfer_id?: string }` | Single job or array of active/recent jobs (`state`, `progress`, `route: "direct" \| "relay"`, `slow_relay_hint?`, `bytes`, `total_bytes`, `error?`, `error_detail?`, `received_text?`, `saved_paths?`) | Uses concise direction-aware `basic_error_text(raw, receiving)` for `error`, keeps redacted technical excerpt in `error_detail` (last 20 lines), and redacts `--pass` and secrets from any log/error output. |
| `cancel_transfer` | `{ transfer_id: string }` | `{ cancelled: bool, state }` | Calls `handle.request_cancel()` and cleans up state cleanly. |
| `list_history` | `{ limit?: number }` *(default 20, max 100)* | Recent completed/partial entries (id, direction, engine, payload summary, size, timestamp, `resumable`) | Read-only. Never returns raw relay passwords. |

### Phase 2 — Optional local IPC to running GUI
- `list_devices`: Live `LAN` / `Remote` / `UNPAIRED` peers from the GUI's `PairingManager` (avoids spawning a second `iroh` WAN listener or fighting for mDNS `:5353`).
- `send_to_device`: Sends an offer through the running GUI's `PairingManager` (`paired` or `Everyone on LAN` only; never silently enables `Everyone on LAN` or toggles hotspot).
- `respond_sas`: Lets a user explicitly confirm/reject a pending 2-word SAS prompt (`confirm_sas: true`).

---

## 4. Full Edge-Case & Platform Review

### A. Protocol & Client Lifecycle
1. **Strict `stdout` purity:** Every non-JSON byte on `stdout` breaks MCP clients. All logs/warnings go strictly to `stderr`. Verify `croc` subprocess stdio is piped (`Stdio::piped()`), never inherited.
2. **Oversized/malformed frames:** Cap incoming encoded JSON-RPC line length at **`50 MiB`** (accommodates the `8 MiB` decoded `send_text` limit even under worst-case 6-char `\u00xx` JSON escaping = `48 MiB`, plus request envelope overhead; reject oversized lines with `-32600` or drain safely and error without OOM). Handle invalid UTF-8 and malformed JSON with `-32700` without crashing the server loop.
3. **JSON-RPC notifications & ordering:** Notifications (requests without `id`, e.g. `notifications/initialized`) produce **no** response. Unknown methods return `-32601`; unknown tools or bad params return `-32602`; runtime failures return tool result with `isError: true` (per MCP spec, distinct from protocol errors).
4. **Client timeout protection:** MCP clients often abort synchronous `tools/call` after 30–60 s. Returning a `transfer_id` quickly (never blocking on full multi-GB transfers) prevents deadlocks and client retries starting duplicate transfers.
5. **EOF / Crash / Signal teardown:** On stdin EOF (client closed/crashed) or `SIGINT`/`SIGTERM`, immediately run `cancel_on_exit()` on every active `ProcessHandle` and cancel all Sendme tasks so zero orphan `croc.exe` / `croc` processes remain.
6. **SAS prompts in headless mode:** If `confirm_sas: true` is passed in Phase 1 (before `respond_sas` IPC exists), either disallow `confirm_sas: true` in Phase 1 with a clear `isError` message (`"SAS confirmation requires Phase 2 interactive support or GUI"`) or expose the 2 words and pause for Phase 2 — **recommended:** reject `confirm_sas: true` explicitly in Phase 1 rather than hanging forever or silently skipping 2FA!

### B. Windows, macOS, and Linux Quirks
7. **Windows `windows_subsystem = "windows"` release builds:** Release `databeam.exe` has no console by default ([src/main.rs:1](../src/main.rs#L1)). MCP clients launch children with explicit stdio pipes via `CreateProcess`, which works — **but** if someone invokes `databeam.exe --mcp` with invalid/null handles, handle `InvalidInput`/`BrokenPipe` cleanly and exit without panicking. **Must test the actual release binary on Windows with redirected pipes.**
8. **Windows file paths & quoting:** Accept normal Windows paths (`C:\...`, UNC/long paths? Reject UNC `\\server\...` by default to prevent accidental NTLM credential leaks on untrusted prompts!).
9. **macOS Keychain prompt:** Reading encrypted `settings.json` after an app update can trigger a Keychain password prompt, or fail in headless non-GUI contexts. If settings load fails/blocks (`load_blocked`), stay usable with safe public defaults **unless** a custom relay was pinned — in that case, **fail closed** for Croc transfers instead of silently falling back to public relays!
10. **Linux AppImage & bundled `croc`:** `bundled_bin_dir()` resolves relative to `current_exe()`. Verify `AppImage` invocation (`./DataBeam-x86_64.AppImage --mcp`) does not print AppImage/GTK warnings to `stdout` and finds `croc` inside the mounted squashfs.
11. **macOS/Linux/Windows `--single-instance`:** Bypass `enforce_single_instance_release()` when `--mcp` is present so MCP works both while the GUI is open and while closed.

### C. Coexistence with Running GUI & Disk State
12. **Concurrent `settings.json` access:** MCP mode opens `settings.json` **read-only** (never writes settings, never runs aged-cleanup/blob-cleanup sweeps, never migrates/overwrites `compat-epoch` on startup) so it cannot race with a live GUI instance.
13. **Concurrent `croc-history`:** Read-only `list_history` in Phase 1; receives write only unique per-transfer partial/history files via atomic writes (verify no clash with GUI's `croc-history` index).
14. **Port/mDNS conflicts:** Phase 1 does **not** start `LanMdnsService` or `PairingManager`, preventing duplicate UDP `:5353` binds or extra `iroh` WAN endpoints.
15. **Job retention bound:** Keep at most `4` active jobs and `20` completed/failed job summaries in memory (evicting oldest finished jobs) so long-lived MCP sessions never leak RAM or retain large `received_text` payloads indefinitely.

### D. Security & Prompt-Injection Defenses
16. **Sensitive path denylist (always blocked even if passed explicitly):**
    - DataBeam's own config/data/pairing/keyring dirs (settings, `paired-devices.json`, `croc-history`, `databeam_enc` keys).
    - Common credential directories (`~/.ssh`, `~/.aws`, `~/.oci`, `~/.gnupg`, `~/.config/gcloud`, browser profiles).
    - Windows UNC paths (`\\...`) and device paths (`\\.\...`, `\\?\PIPE\...`).
    - Optional user-configured allowlist env var (`DATABEAM_MCP_ALLOWED_DIRS`) for strict sandboxing.
17. **Output path safety (`receive`):** Reject relative traversal (`..`), refuse writing into credential/system dirs or overwriting existing executable/config files silently; rely on Croc's existing unique-rename / Smart Hash Match behavior and never auto-open or execute received files.
18. **Custom relay privacy pin & Basic mode interaction:** If the user saved a custom relay in Settings (loaded read-only), non-browser Croc transfers stay pinned to it — **never** silently fall back to public relays, even if the user later switched to Basic mode (surface `settings_profile` alongside `custom_relay_active` / `custom_relay_endpoint` in `get_status`, and refuse/fail closed consistently with the GUI rather than bypassing a pinned relay). On a fresh install before the GUI onboarding chooser is answered, do not block — use Basic defaults (`PreferRelayKeepLan`, `confirm_sas = false`, public relays). If the encrypted settings file cannot be unlocked, refuse Croc transfers with a clear error rather than sending over public relays.
19. **Flag / argument injection:** Validate `code` and URLs with existing parsers (reject leading `-`, newlines, NUL, or control chars). Always pass `--` / exact argument arrays (already done in `croc.rs`).
20. **Secret redaction:** Pass all error/log lines through `redact_croc_pass_flag()`; never include `relay_password`, `psk`, or hotspot passphrases in any JSON response.
21. **Optional `send` confirmation trade-off:** Because `send_files` sends data off-machine, document clearly in the MCP README/tool description that MCP clients should ask the user before calling `send_files` / `send_text` (or users can configure client-side approval per tool call).

---

## 5. Design Decisions

1. **`send_files` path policy — Open (revisit later):**
   Denylist-only (blocks credentials/DataBeam config/UNC, works anywhere else like DashBeam) **vs** strict `DATABEAM_MCP_ALLOWED_DIRS` allowlist required by default?
   - *Prior recommendation:* Denylist-only by default (low friction, works out of the box), plus optional `DATABEAM_MCP_ALLOWED_DIRS` for locked-down setups.
2. **Custom relay visibility in `get_status` — Decided:**
   Return `{ custom_relay_active: bool, custom_relay_endpoint?: "host:port" }` (never password).
3. **CLI flag style — Decided:**
   `databeam --mcp` only (minimal, unambiguous; matches `app_update` helper pattern).
4. **Phase 1 vs Phase 2 — Open (revisit later):**
   Ship **Phase 1** first (~50–150 KB, self-contained, zero GUI IPC complexity), verify with real MCP clients, and only add **Phase 2** (`list_devices`, `send_to_device`, `respond_sas`) once Phase 1 is battle-tested.

---

## 6. Verification & Test Plan

- **Unit tests (`cargo test --locked`):**
  - JSON-RPC framing (`initialize`, `notifications/initialized` silent, `ping`, `tools/list`, unknown method `-32601`, bad params `-32602`, invalid JSON `-32700`, max-size escaped `8 MiB` `send_text` payload acceptance, oversized `>50 MiB` encoded line rejection, invalid UTF-8).
  - Security checks: denylisted paths (`~/.ssh`, `settings.json`, UNC `\\host\share`, `..` traversal), leading-`-` code/flag injection, `>8 MiB` `send_text` cap, `confirm_sas: true` rejected in Phase 1, `--pass` redaction in `transfer_status` errors/logs, locked custom-relay fail-closed behavior.
  - Job lifecycle: max-4 concurrency cap, eviction of finished jobs, `cancel_transfer`, clean `cancel_on_exit()` on EOF.
- **Integration tests (isolated `DATABEAM_SETTINGS_FILE`):**
  - Loopback Croc `send_text` → `receive` and `send_files` → `receive` (SHA-256 verified) + `cancel_transfer` mid-flight.
  - Sendme `send_files` → `receive` + EasySendMe short-code transfer.
  - Coexistence test: GUI running in parallel with `databeam --mcp` (single-instance bypassed, zero settings corruption).
  - **Windows release binary test:** Spawn `target/release/databeam.exe --mcp` with redirected pipes (`CreateProcess`), send `initialize` + `get_status` + close stdin, assert exact JSON on `stdout`, zero stray bytes, and exit code `0` with zero orphan processes.
- **Manual smoke test:** Register `databeam --mcp` in Antigravity / Claude Desktop / Cursor on Windows, Linux AppImage, and macOS (checking Keychain behavior on macOS).
- **Size check:** Record release binary size before vs after to confirm the ~50–150 KB target.
