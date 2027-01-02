"""One-command local pre-release E2E matrix runner for connected Android devices.

Connect one or more unlocked Android phones (with `com.vinaywinai.databeam.preview`
and `.test` installed) and run:

    python android/scripts/run_release_matrix.py

Behavior:
- Prompts once at startup for custom relay host:port and password (via getpass,
  or reads DATABEAM_TEST_CUSTOM_RELAY / DATABEAM_TEST_CUSTOM_RELAY_PASSWORD if set).
  Passwords are never printed, logged, or written to disk.
- Runs Desktop tests once, then runs every standalone instrumentation and E2E suite
  on every connected device with zero skips.
- Pauses interactively for VPN toggles (`mobile`, `both`) and verifies Android VPN
  state before proceeding.
- Only the final cellular hotspot matrix asks whether to run or skip.
- Backs up/restores `.preview` `shared_prefs/settings.xml`, `stay_on_while_plugged_in`,
  and cleans up temporary payloads in `finally`.
"""
from __future__ import annotations

import argparse
import getpass
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

sys.stdout.reconfigure(encoding="utf-8")

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = Path(__file__).resolve().parent
APP = os.environ.get("DATABEAM_TEST_PACKAGE", "com.vinaywinai.databeam.preview")
RUNNER = f"{APP}.test/com.vinaywinai.databeam.SmokeInstrumentation"
SMOKE_WORK = ROOT / "android/.tools/smoke"

STANDALONE_SUITES = (
    "secure_storage_test",
    "cleanup_test",
    "source_access_test",
    "croc_history_qr_test",
    "camera_decoder_test",
    "sender_state_test",
    "guide_badge_test",
    "relay_test",
    "share_test",
    "storage_test",
    "ui_controls_test",
    "basic_mode_test",
    "ui_gauntlet_test",
)


def resolve_adb() -> str:
    env_adb = os.environ.get("ADB")
    if env_adb:
        return env_adb
    default_win = Path("X:/asproj/platform-tools/adb.exe")
    if default_win.is_file():
        return str(default_win)
    found = shutil.which("adb")
    if not found:
        raise SystemExit("adb not found. Set ADB env var or add platform-tools to PATH.")
    return found


def resolve_cargo() -> str:
    found = shutil.which("cargo")
    if found:
        return found
    home_cargo = Path.home() / ".cargo/bin" / ("cargo.exe" if os.name == "nt" else "cargo")
    if home_cargo.is_file():
        return str(home_cargo)
    raise SystemExit("cargo not found in PATH or ~/.cargo/bin.")


def adb_cmd(adb: str, serial: str | None, *args: str, input_bytes: bytes | None = None, check: bool = True, timeout: int = 30) -> subprocess.CompletedProcess:
    cmd = [adb]
    if serial:
        cmd.extend(["-s", serial])
    cmd.extend(args)
    return subprocess.run(
        cmd,
        input=input_bytes,
        capture_output=True,
        timeout=timeout,
        check=check,
    )


def adb_text(adb: str, serial: str | None, *args: str, check: bool = True, timeout: int = 30) -> str:
    res = adb_cmd(adb, serial, *args, check=check, timeout=timeout)
    return res.stdout.decode("utf-8", errors="replace")


def connected_devices(adb: str) -> list[str]:
    out = adb_text(adb, None, "devices")
    serials = []
    for line in out.splitlines()[1:]:
        parts = line.strip().split()
        if len(parts) >= 2 and parts[1] == "device":
            serials.append(parts[0])
    return serials


def mobile_vpn_active(adb: str, serial: str) -> bool:
    conn = adb_text(adb, serial, "shell", "dumpsys", "connectivity", check=False, timeout=20)
    for line in conn.splitlines():
        if "NetworkAgentInfo{" in line and "VPN" in line and "NOT_VPN" not in line and "CONNECTED" in line:
            return True
    ip_out = adb_text(adb, serial, "shell", "ip", "addr", "show", check=False, timeout=15)
    return any(re.search(r"^\d+:\s+(tun|ppp|wg)\d+:", line) and "UP" in line for line in ip_out.splitlines())


def wait_for_mobile_vpn(adb: str, serial: str, expected: bool, prompt: str) -> None:
    while mobile_vpn_active(adb, serial) != expected:
        input(f"\n[{serial}] {prompt} (press Enter when ready) ")
        actual = mobile_vpn_active(adb, serial)
        if actual != expected:
            print(f"[{serial}] Expected mobile VPN={expected}, detected VPN={actual}. Please check and try again.", flush=True)


def prompt_custom_relay() -> tuple[str, str]:
    relay = os.environ.get("DATABEAM_TEST_CUSTOM_RELAY", "").strip()
    while not relay:
        relay = input("Custom Croc relay host:port: ").strip()
    password = os.environ.get("DATABEAM_TEST_CUSTOM_RELAY_PASSWORD", "")
    while not password:
        password = getpass.getpass("Custom Croc relay password (hidden): ")
    return relay, password


def backup_settings_xml(adb: str, serial: str) -> bytes | None:
    res = adb_cmd(adb, serial, "exec-out", "run-as", APP, "cat", "shared_prefs/settings.xml", check=False)
    if res.returncode == 0 and res.stdout.strip().startswith(b"<?xml"):
        return res.stdout
    return None


def restore_settings_xml(adb: str, serial: str, data: bytes | None) -> bool:
    if data is None:
        return True
    adb_cmd(adb, serial, "shell", "am", "force-stop", APP, check=False)
    res = adb_cmd(
        adb, serial, "shell", "run-as", APP, "tee", "shared_prefs/settings.xml",
        input_bytes=data, check=False,
    )
    if res.returncode != 0:
        print(f"[{serial}] ERROR: failed to restore settings.xml (exit {res.returncode})", flush=True)
        return False
    return True


def cleanup_preview_storage(adb: str, serial: str) -> None:
    adb_cmd(adb, serial, "shell", "run-as", APP, "rm", "-f", "files/smoke-fixture.bin", check=False)
    adb_cmd(
        adb, serial, "shell", "run-as", APP, "sh", "-c",
        "'rm -rf files/received/cmx-* files/received/lan-* files/received/background-*'",
        check=False,
    )


def run_step(results: list[dict], label: str, cmd: list[str], env: dict[str, str] | None = None, cwd: Path = ROOT, timeout: int | None = None) -> bool:
    print(f"\n>>> {label}", flush=True)
    started = time.monotonic()
    try:
        proc = subprocess.run(cmd, cwd=cwd, env=env, timeout=timeout, check=False)
        ok = proc.returncode == 0
        detail = "" if ok else f"exit={proc.returncode}"
    except subprocess.TimeoutExpired:
        ok = False
        detail = f"timeout>{timeout}s"
    elapsed = round(time.monotonic() - started, 1)
    status = "PASS" if ok else "FAIL"
    print(f"<<< [{status}] {label} ({elapsed:.1f}s){(' ' + detail) if detail else ''}", flush=True)
    results.append({"label": label, "status": status, "elapsed_s": elapsed, "detail": detail})
    return ok


def run_instrumentation_suite(results: list[dict], adb: str, serial: str, suite: str) -> bool:
    label = f"{serial} instrumentation:{suite}"
    print(f"\n>>> {label}", flush=True)
    started = time.monotonic()
    try:
        out = adb_text(adb, serial, "shell", "am", "instrument", "-w", "-e", suite, "true", RUNNER, check=False, timeout=240)
        ok = "INSTRUMENTATION_CODE: 0" in out
        detail = "" if ok else "missing INSTRUMENTATION_CODE: 0"
        if not ok:
            print(out[-2000:], flush=True)
    except subprocess.TimeoutExpired:
        ok = False
        detail = "timeout>240s"
    elapsed = round(time.monotonic() - started, 1)
    status = "PASS" if ok else "FAIL"
    print(f"<<< [{status}] {label} ({elapsed:.1f}s){(' ' + detail) if detail else ''}", flush=True)
    results.append({"label": label, "status": status, "elapsed_s": elapsed, "detail": detail})
    return ok


def run_device_matrix(adb: str, py: str, serial: str, custom_relay: str, custom_password: str, results: list[dict]) -> None:
    print(f"\n==================== DEVICE: {serial} ====================", flush=True)
    pm_out = adb_text(adb, serial, "shell", "pm", "list", "packages", APP, check=False)
    if f"package:{APP}" not in pm_out.splitlines() or f"package:{APP}.test" not in pm_out.splitlines():
        results.append({
            "label": f"{serial} prerequisite",
            "status": "FAIL",
            "elapsed_s": 0.0,
            "detail": f"missing {APP} or {APP}.test",
        })
        print(f"[{serial}] ERROR: install {APP} and {APP}.test (-Ppreview=true) first.", flush=True)
        return

    orig_stayon = adb_text(adb, serial, "shell", "settings", "get", "global", "stay_on_while_plugged_in", check=False).strip() or "0"
    initial_mobile_vpn = mobile_vpn_active(adb, serial)
    settings_bak = backup_settings_xml(adb, serial)
    base_env = dict(os.environ, ADB=adb, ANDROID_SERIAL=serial, DATABEAM_TEST_PACKAGE=APP)
    custom_env = dict(base_env, DATABEAM_TEST_CUSTOM_RELAY=custom_relay, DATABEAM_TEST_CUSTOM_RELAY_PASSWORD=custom_password)

    try:
        SMOKE_WORK.mkdir(parents=True, exist_ok=True)
        adb_cmd(adb, serial, "shell", "settings", "put", "global", "stay_on_while_plugged_in", "3", check=False)
        input(f"[{serial}] Ensure the phone is UNLOCKED and its saved Settings -> Relays matches {custom_relay}, then press Enter... ")

        # 1. All standalone SmokeInstrumentation suites.
        for suite in STANDALONE_SUITES:
            run_instrumentation_suite(results, adb, serial, suite)

        # 2. Core PC <-> Android E2E scripts (zero skips).
        def script_cmd(name: str, *args: str) -> list[str]:
            return [py, str(SCRIPTS_DIR / name), *args]

        run_step(results, f"{serial} lan_direct_smoke", script_cmd("lan_direct_smoke.py"), env=base_env)
        for mode in ("Croc", "Sendme", "EasySendMe"):
            for direction in ("send", "receive"):
                run_step(results, f"{serial} device_smoke {mode}:{direction} adv", script_cmd("device_smoke.py", mode, direction), env=base_env)
                run_step(results, f"{serial} device_smoke {mode}:{direction} basic", script_cmd("device_smoke.py", mode, direction, "--basic"), env=base_env)
        run_step(results, f"{serial} routing_smoke", script_cmd("routing_smoke.py"), env=base_env)
        run_step(results, f"{serial} folder_smoke", script_cmd("folder_smoke.py"), env=base_env)
        run_step(results, f"{serial} pause_resume_smoke", script_cmd("pause_resume_smoke.py"), env=base_env)
        run_step(results, f"{serial} croc_pause_smoke", script_cmd("croc_pause_smoke.py"), env=base_env)
        run_step(results, f"{serial} changed_ticket_smoke", script_cmd("changed_ticket_smoke.py"), env=base_env)
        run_step(results, f"{serial} recovery_smoke", script_cmd("recovery_smoke.py"), env=base_env)
        for flag in ([], ["--fixture-folder"], ["--recover"], ["--unwrap"], ["--sas"]):
            tag = flag[0] if flag else "default"
            run_step(results, f"{serial} croc_revision_e2e {tag}", script_cmd("croc_revision_e2e.py", *flag), env=base_env)
        run_step(results, f"{serial} croc_sas_e2e", script_cmd("croc_sas_e2e.py"), env=base_env)
        run_step(results, f"{serial} easysendme_resume_e2e default", script_cmd("easysendme_resume_e2e.py"), env=base_env)
        run_step(results, f"{serial} easysendme_resume_e2e --same-code", script_cmd("easysendme_resume_e2e.py", "--same-code"), env=base_env)
        run_step(results, f"{serial} receive_cache_e2e croc", script_cmd("receive_cache_e2e.py", "--croc-only"), env=base_env)
        run_step(results, f"{serial} receive_cache_e2e Sendme", script_cmd("receive_cache_e2e.py", "--mode", "Sendme"), env=base_env)
        run_step(results, f"{serial} receive_cache_e2e EasySendMe", script_cmd("receive_cache_e2e.py", "--mode", "EasySendMe"), env=base_env)
        run_step(results, f"{serial} mobile_polish_e2e", script_cmd("mobile_polish_e2e.py"), env=base_env)
        run_step(results, f"{serial} restart_e2e", script_cmd("restart_e2e.py", "--serial", serial), env=base_env)
        run_step(results, f"{serial} pairing_lan_e2e", script_cmd("pairing_lan_e2e.py"), env=base_env)

        # 3. Croc route / relay / VPN matrices (never skipped; prompts interactively).
        wait_for_mobile_vpn(adb, serial, False, "Ensure mobile VPN and PC VPN are both OFF")
        run_step(
            results, f"{serial} croc_matrix off public",
            script_cmd("croc_matrix_e2e.py", "--vpn-state", "off", "--relays", "public", "--auto-large-mib", "128"),
            env=base_env,
        )
        run_step(
            results, f"{serial} croc_matrix off custom",
            script_cmd("croc_matrix_e2e.py", "--vpn-state", "off", "--relays", "custom", "--custom-relay", custom_relay),
            env=custom_env,
        )

        wait_for_mobile_vpn(adb, serial, True, "Turn mobile VPN ON (keep PC VPN OFF)")
        run_step(
            results, f"{serial} croc_matrix mobile public,custom",
            script_cmd("croc_matrix_e2e.py", "--vpn-state", "mobile", "--relays", "public,custom", "--custom-relay", custom_relay),
            env=custom_env,
        )

        input(f"\n[{serial}] Now turn PC VPN ON too (keep mobile VPN ON), then press Enter... ")
        wait_for_mobile_vpn(adb, serial, True, "Confirm mobile VPN is still ON")
        run_step(
            results, f"{serial} croc_matrix both public,custom",
            script_cmd("croc_matrix_e2e.py", "--vpn-state", "both", "--relays", "public,custom", "--custom-relay", custom_relay),
            env=custom_env,
        )

        input(f"\n[{serial}] Turn BOTH mobile VPN and PC VPN back OFF, then press Enter... ")
        wait_for_mobile_vpn(adb, serial, False, "Confirm mobile VPN is OFF")

        # 4. Cellular hotspot matrix (the ONLY opt-out prompt).
        ans = input(f"\n[{serial}] Run cellular hotspot matrix now? [y/N]: ").strip().lower()
        if ans in ("y", "yes"):
            input(f"[{serial}] Connect phone to cellular hotspot, then press Enter... ")
            run_step(
                results, f"{serial} croc_matrix cellular public",
                script_cmd("croc_matrix_e2e.py", "--vpn-state", "off", "--relays", "public", "--cellular"),
                env=base_env,
            )
            input(f"[{serial}] Switch phone back to regular Wi-Fi, then press Enter... ")
        else:
            results.append({"label": f"{serial} croc_matrix cellular public", "status": "OPTED-OUT", "elapsed_s": 0.0, "detail": "user declined"})

        # 5. Lock/doze background smoke last so screen-off doesn't disturb earlier tests.
        run_step(results, f"{serial} background_smoke", script_cmd("background_smoke.py"), env=base_env)
    finally:
        cleanup_preview_storage(adb, serial)
        if not restore_settings_xml(adb, serial, settings_bak):
            results.append({
                "label": f"{serial} restore settings.xml",
                "status": "FAIL",
                "elapsed_s": 0.0,
                "detail": "failed to restore shared_prefs/settings.xml",
            })
        adb_cmd(adb, serial, "shell", "settings", "put", "global", "stay_on_while_plugged_in", orig_stayon, check=False)
        if sys.stdin.isatty() and mobile_vpn_active(adb, serial) != initial_mobile_vpn:
            desired = "ON" if initial_mobile_vpn else "OFF"
            wait_for_mobile_vpn(adb, serial, initial_mobile_vpn, f"Restore mobile VPN back to its starting state ({desired})")
        elif mobile_vpn_active(adb, serial) != initial_mobile_vpn:
            desired = "ON" if initial_mobile_vpn else "OFF"
            print(f"[{serial}] REMINDER: restore mobile VPN back to its starting state ({desired}).", flush=True)
        print(f"[{serial}] REMINDER: confirm PC VPN is back in its starting state.", flush=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--serial", action="append", help="Limit to specific adb serial(s); defaults to all connected devices")
    args = parser.parse_args()

    adb = resolve_adb()
    cargo = resolve_cargo()
    py = sys.executable
    devices = args.serial or connected_devices(adb)
    if not devices:
        raise SystemExit("No Android devices connected via adb.")

    print(f"Detected device(s): {', '.join(devices)}", flush=True)
    print(f"Test package: {APP}", flush=True)
    custom_relay, custom_password = prompt_custom_relay()
    results: list[dict] = []

    try:
        # Desktop unit tests run once before looping devices.
        run_step(results, "desktop cargo test --bin databeam", [cargo, "test", "--bin", "databeam"])
        for serial in devices:
            run_device_matrix(adb, py, serial, custom_relay, custom_password, results)
    finally:
        custom_password = ""
        if SMOKE_WORK.exists():
            shutil.rmtree(SMOKE_WORK, ignore_errors=True)
            print(f"\nCleaned up {SMOKE_WORK}", flush=True)

    print("\n==================== SUMMARY ====================")
    width = max(len(r["label"]) for r in results) if results else 10
    for r in results:
        suffix = f" ({r['detail']})" if r["detail"] else ""
        print(f"[{r['status']:9}] {r['label']:<{width}}  {r['elapsed_s']:>6.1f}s{suffix}")
    failed = sum(1 for r in results if r["status"] == "FAIL")
    passed = sum(1 for r in results if r["status"] == "PASS")
    opted = sum(1 for r in results if r["status"] == "OPTED-OUT")
    print(f"Totals: {passed} PASS, {failed} FAIL, {opted} OPTED-OUT")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
