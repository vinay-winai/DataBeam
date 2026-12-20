# AGENTS.md

Repository instructions for automated agents working in DataBeam. See [CONTRIBUTING.md](CONTRIBUTING.md) for standard build, check, and release commands.

## Standing Rules

- **Git & releases:** Commit locally only. Never push, tag, or publish a release unless explicitly asked.
- **Secrets:** Never hardcode, log, or commit relay passwords, tokens, or keys. Pass test credentials via ephemeral environment variables (e.g. `DATABEAM_TEST_CUSTOM_RELAY_PASSWORD`) or use existing saved encrypted app settings.
- **Packaging:** Linux packaging is AppImage-only (Flatpak support is removed).
- **Custom Croc relay:** Treat a selected custom relay as a privacy pin — never silently fall back to public relays. Save-time password verification is mandatory; Settings "Check" stays TCP-only.
- **Engine patches:** After editing anything in `patches/`, rerun `python scripts/prepare_croc.py --target host` (desktop bundle) and `python android/scripts/build.py --sdk <path> --croc-only` (Android `libcroc.so`) so builds do not fail or ship stale bundles.
- **Code quality:** Keep changes minimal, performant, and free of unused code or unnecessary duplication.
- **Desktop UI glyphs:** Do not rely on unverified Unicode/geometric symbols (e.g. `●`, `✓`) in Desktop egui strings — the bundled font renders missing glyphs as hollow boxes. Use painted shapes (`ui.painter()`) or plain ASCII text, and confirm visually in a screenshot.

## Real-Device & E2E Testing

- **Test package:** Always test Android against `com.vinaywinai.databeam.preview` (`-Ppreview=true`). Do not modify or clear the release app (`com.vinaywinai.databeam`).
- **Preserve user state:** Back up and restore `shared_prefs` (especially `settings.xml`, which holds the user's saved custom relay) around tests that touch settings. Restore VPN toggles to their starting state when done.
- **Always clean up test payloads after the final test:**
  - **Android:** Delete published test payloads in `/sdcard/Download/DataBeam` (prefer MediaStore URIs from `state.published`, or exact test-named entries — never touch unrelated user files) plus `files/received/<id>` and `files/smoke-fixture.bin` in the preview app's private storage.
  - **PC:** Delete temporary fixtures, downloaded outputs, and scratch logs under `android/.tools/smoke/`.
