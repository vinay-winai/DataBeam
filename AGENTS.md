# AGENTS.md

Repository instructions for automated agents working in DataBeam. See [CONTRIBUTING.md](CONTRIBUTING.md) for standard build, check, and release commands.

## Standing Rules

- **Git & releases:** Do not commit every small change on your own — leave edits uncommitted until the user asks to commit (or at a meaningful milestone they approve). When committing, commit locally only. Never push, tag, or publish a release — on this repo or any fork / external PR branch (including follow-up updates to open PRs) — without asking the user first and getting explicit approval to push/tag/release in that request (do not push follow-up docs, notes, or workflow fixes on your own). Do **not** update `troubleshoot.md` `# News` (or push it to `main`) until actually requested — live apps fetch `troubleshoot.md` directly from `main`.
- **Full release flow (when explicitly requested):**
  1. Ensure checks are green and `release-notes/v<version>.md` matches the release. In `troubleshoot.md` `# News`, do **not** include `## DataBeam <version> released` release-summary entries or the `## DataBeam for Android` overview/download section (keep `# News` for active announcements only, such as the Google Play closed testing invite).
  2. Rebuild native engines if `patches/`, `android/native/`, or `third_party/sendme/` changed (`python scripts/prepare_croc.py --target host` and `python android/scripts/build.py --sdk <path>` / `--croc-only`) before packaging. If any Croc patch changed server-side behavior (e.g. `src/tcp/`, `src/comm/`) or `deploy/oci-croc-relays/` changed, remind the user to update the OCI relays (ESM + personal).
  3. Commit and push `main`, then tag & push `v<version>` so `.github/workflows/release.yml` builds and publishes Desktop + Android APK + `SHA256SUMS.txt`.
  4. Build and verify the signed, optimized Play Store AAB (`android/gradlew.bat bundleRelease`, `jarsigner -verify`) and provide the AAB path, SHA-256, and concise Play Store release notes.
- **Secrets:** Never hardcode, log, or commit relay passwords, tokens, or keys. Pass test credentials via ephemeral environment variables (e.g. `DATABEAM_TEST_CUSTOM_RELAY_PASSWORD`), the gitignored local `custom relay and vpn toggle instructions.txt` (never read/printed into output or committed), or existing saved encrypted app settings.
- **Packaging:** Linux packaging is AppImage-only (Flatpak support is removed).
- **Custom Croc relay:** Treat a selected custom relay as a privacy pin — never silently fall back to public relays (sole exception: Receive on `getcroc.com` / `www.getcroc.com` links carrying a known public Croc relay in `relay=` skips the custom relay with a visible pre-Receive notice). Save-time password verification is mandatory; Settings "Check" stays TCP-only.
- **Engine patches:** After editing anything in `patches/`, rerun `python scripts/prepare_croc.py --target host` (desktop bundle) and `python android/scripts/build.py --sdk <path> --croc-only` (Android `libcroc.so`) so builds do not fail or ship stale bundles.
- **Code quality:** Keep changes minimal, performant, and free of unused code or unnecessary duplication.
- **Desktop UI glyphs:** Do not rely on unverified Unicode/geometric symbols (e.g. `●`, `✓`) in Desktop egui strings — the bundled font renders missing glyphs as hollow boxes. Use painted shapes (`ui.painter()`) or plain ASCII text, and confirm visually in a screenshot.

## Real-Device & E2E Testing

- **Test package:** Always test Android against `com.vinaywinai.databeam.preview` (`-Ppreview=true`). Do not modify or clear the release app (`com.vinaywinai.databeam`).
- **Isolate destructive & UI gauntlet tests:**
  - **Android:** Run only on the debug `.preview` package (`com.vinaywinai.databeam.preview`), which has its own private `shared_prefs`, `files/`, `cache/`, and Keystore sandbox separate from release. Always back up/restore `.preview` `shared_prefs` anyway because `/sdcard/Download/DataBeam` is shared public storage and only exact test-named payloads/URIs may be deleted.
  - **Desktop:** A plain debug build (`target/debug/databeam.exe`) **shares** the release app's config/history/cache directories by default. Always run destructive or UI gauntlet tests via headless `cargo test` (`TestSettingsEnv` / `SettingsFileGuard`) or a debug build with `DATABEAM_SETTINGS_FILE=<temp-dir>\settings.json` (which isolates `settings.json`, `unfinished-send.json`, `compat-epoch`, `croc-receives/`, and cache subdirectories `cache/croc-config/`, `cache/ticket-receive/`, and `cache/croc-relays.json`). Do not point tests at the user's real config or Downloads folder, and run destructive resets only inside that isolated directory.
- **Preserve user state:** Back up and restore `shared_prefs` (especially `settings.xml`, which holds the user's saved custom relay) around tests that touch settings. Restore VPN toggles to their starting state when done.
- **"Run all tests" default scope:** Assume **all** automated, standalone instrumentation, PC↔Android E2E, custom-relay, VPN (`mobile`, `both`), and `background_smoke` (lock/doze) tests **except** cellular, unplug, and hotspot.
  - **Ask upfront before starting:** Check the gitignored repo-root `custom relay and vpn toggle instructions.txt` (silently — never print or log the password) for the custom relay endpoint/password and VPN toggle instructions; if missing or empty, prompt the user to populate it or pass an ephemeral env var / hidden `getpass` prompt. Also coordinate the VPN toggles upfront and always restore both VPNs to their starting state when done.
  - **Order:** Run `background_smoke.py` (screen-off/lock/doze) **at the very end**, after all regular and VPN tests so screen-off doesn't disturb earlier checks.
  - **At the end:** Explicitly state whether a hotspot test is needed based on the changes tested (e.g., hotspot, Wi-Fi Direct, LAN-direct socket binding, or routing changes).
- **Always clean up test payloads after the final test:**
  - **Android:** Delete published test payloads in `/sdcard/Download/DataBeam` (prefer MediaStore URIs from `state.published`, or exact test-named entries — never touch unrelated user files) plus `files/received/<id>` and `files/smoke-fixture.bin` in the preview app's private storage.
  - **PC:** Delete temporary fixtures, downloaded outputs, and scratch logs under `android/.tools/smoke/`.
