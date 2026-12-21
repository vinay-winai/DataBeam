# Deferred: OCI Public Croc Relay Monitor

**Status:** Deferred (idea noted 2026-12-21; not implemented).

## Goal
Run a lightweight monitor on the OCI VM (cron / systemd timer every 1 minute) that checks the public Croc relay pool and automatically updates [`docs/croc-relays.json`](../docs/croc-relays.json) when a relay has an extended outage, then restores normal DoH-backed discovery once healthy again.

## Proposed Behavior
- **Check cadence:** Every 1 minute via systemd timer or cron.
- **Health probe:** Prefer a real Croc control-port handshake/banner check (not just TCP connect), with a short per-relay timeout.
- **Hysteresis (7-minute threshold):**
  - Track consecutive failed/succeeded checks per relay in a local state file (e.g. `/var/lib/databeam-relay-monitor/state.json`).
  - **Failover:** Only after a relay fails **7 consecutive minutes**, set `"override_public_relays": true`, remove the dead relay(s) from `"relays"`, update `"compat_pool_sizes"` / `"min_compat_pool_size"` cleanly, bump `"revision"` by 1, validate JSON, and commit/push `docs/croc-relays.json`.
  - **Recovery:** Only after previously down relay(s) pass **7 consecutive minutes**, set `"override_public_relays": false`, restore the canonical `"relays"` / `"compat_pool_sizes"` / `"min_compat_pool_size"`, bump `"revision"` by 1, and commit/push.

## Key Safeguards & Edge Cases to Handle When Implementing
1. **Self-outage guard:** Never publish an override if *all* (or most) public relays fail simultaneously — assume OCI VM egress/DNS issue and do nothing. Keep a minimum healthy relay floor (e.g. require at least 2–3 healthy relays before enabling an override).
2. **Preserve `esm_relays` / `esm_revision`:** Do not drop or accidentally reset `"esm_relays"` or inflate unrelated fields when updating public overrides (check `src/croc_relays.rs` and `RelayRecovery.kt` merge rules).
3. **Pool-size compatibility:** Remember `random_croc_code()` uses `is_compat_intersection_code` across `compat_pool_sizes`. When overriding to remove a relay, set `"compat_pool_sizes"` to match the overridden list length (e.g. `[len]`) and keep `"min_compat_pool_size"` valid (`<= relays.len()`).
4. **Preventing commit races:** Re-read/pull `origin/main` before modifying and pushing, skip pushing if the effective override state didn't change, and serialize runs with `flock`.
5. **Least-privilege credentials:** Use a fine-grained token or deploy key scoped strictly to pushing updates (ideally to a single JSON-only branch/repo or restricted workflow, since keeping push credentials to `main` on a public VM carries supply-chain risk).
   - *Alternative to consider:* Hosting `croc-relays.json` on a tiny separate endpoint/branch or Cloudflare Worker / Pages / Gist updated by the OCI script avoids putting `main` push credentials on the VM while still letting clients poll it cleanly.
6. **Alerting / visibility:** Log state transitions (e.g. `journald`) and optionally send a webhook/notification on override enable/disable.
