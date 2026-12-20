# Contributing

## Rules & Branching

- `main` is the active development and release branch.
- **Maintainer-only rules:** Direct pushes to `main`, release tags (`v*`), `Release` workflow dispatches, and GitHub Release / Play Console publishing are restricted to the repository owner.
- External contributors: fork the repository, branch from `main` (`feat/<name>`, `fix/<name>`, or `chore/<name>`), run required checks, and open a PR into `main`.
- Include `[skip ci]` on pure doc/markdown commits (such as `troubleshoot.md`).

## Desktop Setup & Checks

Requirements: Rust (stable), Python 3.9+, Git, Go (pinned in `patches/croc-engine.json` / `.github/workflows/ci.yml`), and on Linux the desktop development packages listed in `.github/workflows/ci.yml`.

Always run when touching Desktop code:

```bash
python scripts/prepare_croc.py --target host
cargo check --locked
cargo test --locked
cargo test --manifest-path third_party/sendme/Cargo.toml --lib --no-default-features --locked --target-dir target
```

Release build (`target/croc-bundle/<rust-target>` must be prepared and fresh):

```bash
cargo build --locked --release --features release-single-instance
```

## Android Setup & Checks

Requirements: Java 17 (or Android Studio JBR), Android SDK (`compileSdk` 36), NDK `28.2.13676358`, Rust with `aarch64-linux-android`, Python 3.9+, and Go (toolchain selected via `android/croc-engine.json`).

- **Native engines** (`libdatabeam_android.so` + `libcroc.so`, required when changing `android/native/`, `patches/`, `android/croc-engine.json`, or `third_party/sendme/`):
  ```bash
  python android/scripts/build.py --sdk <path-to-android-sdk>
  ```
- **Unit tests, lint, and release outputs** (run inside `android/` with `./gradlew` or `.\gradlew.bat` on Windows when touching Android code):
  ```bash
  ./gradlew testDebugUnitTest lintRelease
  ./gradlew assembleRelease bundleRelease
  ```

## Compulsory Live & Real-Device Tests (When Applicable)

Unit tests alone are not enough when modifying **transfer protocols/engines, Croc/Sendme routing, SAS/encryption, history/resume, storage cleanup, or UI transfer flows**. In those cases, you must also run live tests on real PC and Android hardware and report what ran in your PR/commit:

- **PC / Desktop live Croc tests** (using the prepared bundled `croc` binary):
  ```bash
  DATABEAM_CROC_TEST_BINARY=target/croc-bundle/<rust-target>/croc cargo test --locked -- --ignored  # croc.exe on Windows
  ```
  Add `DATABEAM_CROC_TEST_REQUIRE_DIRECT=1` when verifying LAN direct behavior, and run two-peer/UI verification when touching GUI or file/text handoff flows.
- **Android real-device instrumentation & PC <-> Android E2E** (always test against `.preview` via `-Ppreview=true` so user release data stays intact):
  ```bash
  # Build preview + instrumentation APKs (inside android/)
  ./gradlew -Ppreview=true assembleDebug assembleDebugAndroidTest
  ```
  Run relevant `SmokeInstrumentation` flags (e.g. `cleanup_test`, `secure_storage_test`, `croc_history_qr_test`, `ui_controls_test`, `storage_test`) and relevant PC <-> Android scripts in `android/scripts/` (`device_smoke.py`, `croc_sas_e2e.py`, `croc_matrix_e2e.py`, `croc_gui_verify.py`, `easysendme_resume_e2e.py`, `mobile_polish_e2e.py`, `restart_e2e.py`, `settings_flow_e2e.py`, etc.) with `DATABEAM_TEST_PACKAGE=com.vinaywinai.databeam.preview`. Confirm test downloads and scratch payloads are cleaned up (`/sdcard/Download/DataBeam`, app-private `files/received/<id>` & `files/smoke-fixture.bin`, and PC `android/.tools/smoke/`) and device preferences and VPN toggles restored afterward.

## Release Workflow (Maintainer Only)

1. Update versions & notes:
   - Sync `Cargo.toml`, `Cargo.lock`, and `android/app/build.gradle.kts` `versionName`: `python scripts/set_release_version.py <version>`
   - Bump `versionCode` in `android/app/build.gradle.kts`
   - Add `release-notes/v<version>.md`
2. Run full Desktop + Android checks and device tests; build & verify signed `DataBeam_android-arm64.apk` (`apksigner verify`) and `app-release.aab` (`jarsigner -verify`) if building locally.
3. Commit and push to `main`.
4. Run `.github/workflows/release.yml` (uses `cargo-bundle` pinned in the workflow):
   - **Full release (Desktop + Android APK):** Dispatch `Release` (`target=all`, `tag=v<version>`, `prerelease=true` if staging first); `build-android` builds, signs, verifies, uploads `DataBeam_android-arm64.apk`, and merges `SHA256SUMS.txt` alongside desktop jobs (`windows-x64`, `macos-universal`, `linux-x64`, `linux-arm64`). When verified, uncheck pre-release and set as **Latest**.
   - **Android-only release:** Dispatch `Release` with `target=android-arm64` and `tag=v<version>`.
   - **Desktop-only tag release:** Push `v<version>` to trigger `Release` directly as **Latest**.
   - **Rebuild existing release:** Dispatch `Release` with `target=all` and `replace_existing=true`.
5. Replace the single release-note entry under `# News` in `troubleshoot.md` (do not append/keep previous version entries) and push to `main` (`[skip ci]`).
