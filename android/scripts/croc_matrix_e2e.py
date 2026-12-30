"""Live PC <-> Android Croc matrix E2E test across route preferences, relays, and VPN states.

Prerequisite for `custom` relay mode: the phone's saved encrypted Settings -> Relays
entry must already match `--custom-relay` and `DATABEAM_TEST_CUSTOM_RELAY_PASSWORD`
(Android reads it via AppSettings.activeCustomRelayPassword; passwords are never sent
on the `adb shell am instrument` command line).
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import time
import uuid

from _e2e_state import assert_idle, clear_state, read_state, stream_state

sys.stdout.reconfigure(encoding="utf-8")

ROOT = Path(__file__).resolve().parents[2]
WORK_ROOT = ROOT / "android/.tools/smoke/croc-matrix"
ADB = os.environ.get("ADB", "X:/asproj/platform-tools/adb.exe")
APP = os.environ.get("DATABEAM_TEST_PACKAGE", "com.vinaywinai.databeam.preview")
RUNNER = f"{APP}.test/com.vinaywinai.databeam.SmokeInstrumentation"
CROC = ROOT / "target/croc-bundle/x86_64-pc-windows-msvc/croc.exe"

ROUTE_ARGS = {
    "AUTO": [],
    "PREFER_DIRECT": ["--transport", "auto", "--prefer-direct"],
    "PREFER_RELAY_KEEP_LAN": ["--transport", "relay"],
    "ALWAYS_RELAY": ["--transport", "relay", "--no-local"],
}
ROUTE_EVENT_RE = re.compile(r"DATABEAM_ROUTE_V1\s+(direct|derp|relay)")
PEER_VPN_RE = re.compile(r"DATABEAM_PEER_VPN_V1\s+([01])")
ANSI_RE = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")
DIRECTION_RE = re.compile(r"^(?:sending|receiving)\s+\(([^)'\r\n]+)\)")
RELAY_JOINED_RE = re.compile(r"DATABEAM_RELAY_JOINED_V1")
TAILCAT_DECISION_RE = re.compile(r"auto transport size decision:[^\r\n]+")
TAILCAT_LINE_RE = re.compile(r"(?:Tailcat|tailcat)[^\r\n]{0,200}")


def adb_run(*args: str, timeout: int = 30, check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(
        [ADB, *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        check=check,
    )


def mobile_vpn_active() -> bool:
    proc = adb_run("shell", "dumpsys", "connectivity", timeout=20, check=False)
    for line in proc.stdout.splitlines():
        if "NetworkAgentInfo{" in line and "VPN" in line and "NOT_VPN" not in line and "CONNECTED" in line:
            return True
    # Reliable fallback: check active tun/vpn interfaces on Android.
    ip_proc = adb_run("shell", "ip", "addr", "show", timeout=15, check=False)
    for line in ip_proc.stdout.splitlines():
        if re.search(r"^\d+:\s+(tun|ppp|wg)\d+:", line) and "UP" in line:
            return True
    return False


def make_code(prefix: str) -> str:
    """Pick a code whose big-endian SHA-256 mod 2520 == 0 so pools of size 4..9 all pick index 0."""
    base = f"{prefix}-{uuid.uuid4().hex[:8]}"
    counter = 0
    while True:
        candidate = f"{base}-{counter}" if counter else base
        digest = hashlib.sha256(candidate.encode("utf-8")).digest()
        if int.from_bytes(digest, "big") % 2520 == 0:
            return candidate
        counter += 1


def _fixture_block() -> bytes:
    return bytes(i % 251 for i in range(32768)) * 32


def write_fixture(path: Path, mib: int) -> str:
    block = _fixture_block()
    digest = hashlib.sha256()
    with path.open("wb") as f:
        for _ in range(mib):
            f.write(block)
            digest.update(block)
    return digest.hexdigest()


def expected_fixture_sha256(mib: int) -> str:
    block = _fixture_block()
    digest = hashlib.sha256()
    for _ in range(mib):
        digest.update(block)
    return digest.hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def parse_pc_log(text: str) -> dict:
    clean = ANSI_RE.sub("", text)
    routes = ROUTE_EVENT_RE.findall(clean)
    dir_routes = []
    for raw in clean.splitlines():
        m = DIRECTION_RE.match(raw.strip().lower())
        if not m:
            continue
        body = m.group(1).strip()
        arrow = re.search(r"->|<-", body)
        if arrow and body[arrow.end():].strip():
            dir_routes.append("relay" if arrow.start() == 0 else "direct")
    peer_vpn = PEER_VPN_RE.findall(clean)
    decisions = TAILCAT_DECISION_RE.findall(clean)
    tailcat_lines = [l for l in TAILCAT_LINE_RE.findall(clean) if "DATABEAM_" not in l]
    return {
        "route_events": routes,
        "direction_routes": dir_routes,
        "effective_route": routes[-1] if routes else (dir_routes[-1] if dir_routes else None),
        "peer_vpn_events": [v == "1" for v in peer_vpn],
        "relay_joined": bool(RELAY_JOINED_RE.search(clean)),
        "tailcat_decisions": decisions,
        "tailcat_used": any(r == "derp" for r in routes)
        or any("selected staged Tailcat" in l or "Tailcat transport summary" in l for l in tailcat_lines),
        "bad_password": "bad password" in clean.lower(),
    }


def cleanup_phone_case(case_id: str, state: dict | None, delete_fixture: bool) -> None:
    if isinstance(state, dict) and state.get("id") == case_id:
        uris: set[str] = set()
        for key in ("published", "crocPending"):
            mapping = state.get(key)
            if isinstance(mapping, dict):
                for uri in mapping.values():
                    if isinstance(uri, str) and re.fullmatch(
                        r"content://media/(external|external_primary)/downloads/\d+", uri
                    ):
                        uris.add(uri)
        for uri in uris:
            adb_run("shell", "content", "delete", "--uri", uri, timeout=20, check=False)
        wrapper = state.get("crocWrapper", "")
        if (
            isinstance(wrapper, str)
            and wrapper.endswith("_databeam")
            and re.fullmatch(r"[A-Za-z0-9_.() -]+", wrapper)
        ):
            adb_run(
                "shell",
                shlex.join(["rmdir", f"/sdcard/Download/DataBeam/{wrapper}"]),
                timeout=20,
                check=False,
            )
    targets = [f"files/received/{case_id}"]
    if delete_fixture:
        targets.append("files/smoke-fixture.bin")
    quoted = " ".join(shlex.quote(t) for t in targets)
    adb_run("shell", "run-as", APP, "sh", "-c", f"rm -rf {quoted}", timeout=20, check=False)


def run_case(
    work: Path,
    vpn_state: str,
    pc_vpn: bool,
    mobile_vpn: bool,
    relay_mode: str,
    custom_relay: str,
    custom_password: str,
    public_relay: str,
    pref: str,
    direction: str,
    mib: int,
    timeout_s: int,
    keep_artifacts: bool,
    cellular: bool = False,
) -> dict:
    case_id = f"cmx-{vpn_state}-{relay_mode}-{pref.lower()}-{direction}-{mib}m-{uuid.uuid4().hex[:6]}"
    case_dir = work / case_id
    case_dir.mkdir(parents=True, exist_ok=True)
    relay = custom_relay if relay_mode == "custom" else public_relay
    code = make_code("cmx") if relay_mode == "public" else f"cmx-{uuid.uuid4().hex[:10]}"

    env = dict(
        os.environ,
        CROC_SECRET=code,
        DATABEAM_CROC_PROGRESS="1",
        DATABEAM_CROC_FILE_DIGEST="1",
        CROC_NO_UPDATE_CHECK="1",
        DATABEAM_LOCAL_VPN="1" if pc_vpn else "0",
        DATABEAM_ALLOW_PEER_VPN_WAIT="1",
    )
    if pc_vpn:
        env["DATABEAM_CROC_RECONNECT_TIMEOUT_MS"] = "30000"
    else:
        env.pop("DATABEAM_CROC_RECONNECT_TIMEOUT_MS", None)
    if relay_mode == "custom":
        env["CROC_PASS"] = custom_password
    else:
        env.pop("CROC_PASS", None)

    pc_cmd = [str(CROC), "--debug", "--yes", "--ignore-stdin", "--relay", relay]
    if relay_mode == "custom":
        pc_cmd.append("--disable-clipboard")

    fixture_path = case_dir / f"{case_id}.bin"
    dest_dir = case_dir / "pc-out"
    expected_sha = ""
    if direction == "receive":
        expected_sha = write_fixture(fixture_path, mib)
        pc_cmd.extend(["send", *ROUTE_ARGS[pref], "--", str(fixture_path)])
    else:
        expected_sha = expected_fixture_sha256(mib)
        dest_dir.mkdir(parents=True, exist_ok=True)
        pc_cmd.extend(["--out", str(dest_dir)])

    pc_log_path = case_dir / "pc.log"
    phone_log_path = case_dir / "phone.log"
    started = time.monotonic()
    pc_proc = None
    phone_stdout = ""
    state: dict = {}
    errors: list[str] = []
    pc_info: dict = {}
    sha_ok = False
    try:
        assert_idle(ADB, RUNNER, app_id=APP)
        cfg = {
            "id": case_id,
            "mode": "Croc",
            "action": direction,
            "code": code,
            "relay": custom_relay if relay_mode == "custom" else "",
            "streamState": True,
            "testTimeoutSeconds": timeout_s,
        }
        if direction == "send":
            cfg["crocRoutePreference"] = pref
            cfg["fixture"] = True
            cfg["fixtureMiB"] = mib
        encoded = base64.b64encode(json.dumps(cfg).encode("utf-8")).decode("ascii")
        phone_proc = None
        pc_log = None
        try:
            if direction == "send" and relay_mode == "public":
                # Start phone first so PC connects to the exact live publicRelay Android picked
                # (handles dynamic TXT pool growth or unhealthy-relay skips without stalling).
                phone_log_path.write_text("", encoding="utf-8")
                with phone_log_path.open("wb") as phone_out:
                    phone_proc = subprocess.Popen(
                        [ADB, "shell", "am", "instrument", "-w", "-e", "config", encoded, RUNNER],
                        stdout=phone_out,
                        stderr=subprocess.STDOUT,
                        creationflags=0x08000000 if os.name == "nt" else 0,
                    )
                    wait_end = time.monotonic() + 25.0
                    chosen_relay = None
                    while time.monotonic() < wait_end:
                        if phone_log_path.exists():
                            cur_state = stream_state(phone_log_path)
                            if cur_state.get("id") == case_id and cur_state.get("publicRelay"):
                                chosen_relay = str(cur_state["publicRelay"])
                                break
                        if phone_proc.poll() is not None:
                            break
                        time.sleep(0.15)
                    if chosen_relay:
                        relay = chosen_relay
                        pc_cmd[pc_cmd.index("--relay") + 1] = chosen_relay
                    pc_log = pc_log_path.open("w", encoding="utf-8", errors="replace")
                    pc_proc = subprocess.Popen(
                        pc_cmd,
                        env=env,
                        stdout=pc_log,
                        stderr=subprocess.STDOUT,
                        creationflags=0x08000000 if os.name == "nt" else 0,
                    )
                    try:
                        phone_proc.wait(timeout=timeout_s + 30)
                    except subprocess.TimeoutExpired:
                        phone_proc.terminate()
                        errors.append(f"phone instrumentation timed out after {timeout_s + 30}s")
                phone_stdout = phone_log_path.read_text(encoding="utf-8", errors="replace") if phone_log_path.exists() else ""
            else:
                pc_log = pc_log_path.open("w", encoding="utf-8", errors="replace")
                pc_proc = subprocess.Popen(
                    pc_cmd,
                    env=env,
                    stdout=pc_log,
                    stderr=subprocess.STDOUT,
                    creationflags=0x08000000 if os.name == "nt" else 0,
                )
                try:
                    phone_proc = adb_run(
                        "shell", "am", "instrument", "-w", "-e", "config", encoded, RUNNER,
                        timeout=timeout_s + 30,
                        check=False,
                    )
                    phone_stdout = (phone_proc.stdout or "") + (phone_proc.stderr or "")
                except subprocess.TimeoutExpired as exc:
                    phone_stdout = (
                        (exc.stdout.decode("utf-8", "replace") if isinstance(exc.stdout, bytes) else (exc.stdout or ""))
                        + (exc.stderr.decode("utf-8", "replace") if isinstance(exc.stderr, bytes) else (exc.stderr or ""))
                    )
                    errors.append(f"phone instrumentation timed out after {timeout_s + 30}s")
            try:
                pc_proc.wait(timeout=20)
            except subprocess.TimeoutExpired:
                pc_proc.terminate()
                pc_proc.wait(timeout=5)
                errors.append("pc croc did not exit cleanly after phone completed")
        finally:
            if pc_log is not None:
                pc_log.close()

        phone_log_path.write_text(phone_stdout, encoding="utf-8", errors="replace")
        state = stream_state(phone_stdout)
        pc_text = pc_log_path.read_text(encoding="utf-8", errors="replace") if pc_log_path.exists() else ""
        pc_info = parse_pc_log(pc_text)

        if "INSTRUMENTATION_CODE: 0" not in phone_stdout or state.get("status") != "complete":
            errors.append(f"transfer did not complete (status={state.get('status')!r}, err={state.get('error') or state.get('message')!r})")

        if direction == "send":
            received = list(dest_dir.rglob("smoke-fixture.bin"))
            if not received:
                errors.append("PC output missing smoke-fixture.bin")
            else:
                got_sha = sha256_file(received[0])
                sha_ok = got_sha == expected_sha
                if not sha_ok:
                    errors.append(f"PC SHA-256 mismatch: got={got_sha[:12]} want={expected_sha[:12]}")
        else:
            download_hashes = re.findall(r"INSTRUMENTATION_RESULT:\s+download_hash_[^\s=]+=([0-9a-fA-F]{64})", phone_stdout)
            if not download_hashes:
                errors.append("phone output missing download_hash_*")
            else:
                sha_ok = download_hashes[0].lower() == expected_sha
                if not sha_ok:
                    errors.append(f"phone SHA-256 mismatch: got={download_hashes[0][:12]} want={expected_sha[:12]}")

        # Relay pinning checks.
        phone_route = state.get("route")
        pc_route = pc_info.get("effective_route")
        route = phone_route or pc_route
        if relay_mode == "custom":
            if state.get("customRelay") != custom_relay:
                errors.append(f"customRelay mismatch: got={state.get('customRelay')!r} want={custom_relay!r}")
            # TransferService intentionally clears customRelayJoined once payload moves to LAN direct.
            if route != "direct" and not state.get("customRelayJoined"):
                errors.append("customRelayJoined is not true")
            if state.get("publicRelay"):
                errors.append(f"unexpected publicRelay fallback: {state.get('publicRelay')!r}")
            if pc_info.get("bad_password"):
                errors.append("PC reported bad password")
            if not pc_info.get("relay_joined"):
                errors.append("PC did not emit DATABEAM_RELAY_JOINED_V1")
        else:
            if state.get("customRelay"):
                errors.append(f"unexpected customRelay on public test: {state.get('customRelay')!r}")
            if not state.get("publicRelay"):
                errors.append("publicRelay missing on public test")

        # VPN detection and wait budget checks.
        if bool(state.get("vpnDetected")) != mobile_vpn:
            errors.append(f"phone vpnDetected={state.get('vpnDetected')} expected={mobile_vpn}")
        if bool(state.get("peerVpnDetected")) != pc_vpn:
            errors.append(f"phone peerVpnDetected={state.get('peerVpnDetected')} expected={pc_vpn}")
        pc_peer_vpns = pc_info.get("peer_vpn_events", [])
        if pc_peer_vpns and pc_peer_vpns[-1] != mobile_vpn:
            errors.append(f"PC peer VPN event={pc_peer_vpns[-1]} expected={mobile_vpn}")
        wait_ms = int(state.get("connectionWaitMs") or 0)
        extended_30s = bool(state.get("extendedThirtySecActive"))
        if mobile_vpn or pc_vpn:
            if wait_ms < 30000:
                errors.append(f"connectionWaitMs={wait_ms} expected>=30000 under VPN")
        elif wait_ms != 7000 and not (extended_30s and wait_ms == 30000):
            errors.append(f"connectionWaitMs={wait_ms} expected=7000 without VPN")

        # Route invariants.
        if not route:
            errors.append("no payload route reported by phone or PC")
        elif pref == "ALWAYS_RELAY" and route != "relay":
            errors.append(f"ALWAYS_RELAY used route={route!r} instead of 'relay'")
        elif pref == "ALWAYS_RELAY" and pc_info.get("tailcat_used"):
            errors.append("ALWAYS_RELAY unexpectedly used Tailcat")
        elif pref == "PREFER_RELAY_KEEP_LAN" and (route == "derp" or pc_info.get("tailcat_used")):
            errors.append(f"PREFER_RELAY_KEEP_LAN unexpectedly used Tailcat/DERP (route={route!r})")
        elif pref == "PREFER_DIRECT" and vpn_state == "off" and not cellular and route != "direct":
            errors.append(f"PREFER_DIRECT on LAN off-VPN expected direct, got {route!r}")
        elif pref == "AUTO" and mib < 128 and (route == "derp" or pc_info.get("tailcat_used")):
            errors.append(f"AUTO at {mib} MiB (<128 MiB) unexpectedly used Tailcat (route={route!r})")

        elapsed = round(time.monotonic() - started, 2)
        result = {
            "id": case_id,
            "pass": not errors,
            "vpn_state": vpn_state,
            "relay_mode": relay_mode,
            "pref": pref,
            "direction": direction,
            "mib": mib,
            "elapsed_s": elapsed,
            "phone_route": phone_route,
            "pc_route": pc_route,
            "pc_route_events": pc_info.get("route_events", []),
            "tailcat_used": bool(pc_info.get("tailcat_used")),
            "tailcat_decisions": pc_info.get("tailcat_decisions", []),
            "vpn_detected": bool(state.get("vpnDetected")),
            "peer_vpn_detected": bool(state.get("peerVpnDetected")),
            "pc_saw_peer_vpn": pc_peer_vpns[-1] if pc_peer_vpns else None,
            "wait_ms": wait_ms,
            "custom_relay": state.get("customRelay"),
            "public_relay": state.get("publicRelay"),
            "relay_used": relay,
            "relay_joined": bool(state.get("customRelayJoined") or state.get("publicRelayJoined")),
            "sha_ok": sha_ok,
            "errors": errors,
        }
        status = "PASS" if result["pass"] else "FAIL"
        print(
            f"[{status}] {vpn_state:6} {relay_mode:6} {pref:21} {direction:7} {mib:3}MiB "
            f"route={phone_route}/{pc_route} tailcat={result['tailcat_used']} "
            f"vpn={result['vpn_detected']}/{result['peer_vpn_detected']} wait={wait_ms}ms "
            f"{elapsed:.1f}s" + (f" -> {'; '.join(errors)}" if errors else ""),
            flush=True,
        )
        return result
    finally:
        if pc_proc is not None and pc_proc.poll() is None:
            pc_proc.terminate()
            try:
                pc_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pc_proc.kill()
        if not state:
            saved = stream_state(phone_stdout)
            if not saved:
                adb_run("shell", "am", "force-stop", APP, check=False)
                try:
                    saved = read_state(ADB, RUNNER)
                except Exception:
                    saved = {}
            state = saved
        if state.get("id") == case_id:
            adb_run("shell", "am", "force-stop", APP, check=False)
            try:
                clear_state(ADB, RUNNER)
            except Exception:
                pass
        # Always delete test payloads regardless of --keep-artifacts (per AGENTS.md).
        # --keep-artifacts retains only pc.log / phone.log diagnostic logs.
        # Only pass state-derived URIs when state belongs to this exact case_id.
        matching_state = state if state.get("id") == case_id else None
        cleanup_phone_case(case_id, matching_state, delete_fixture=(direction == "send"))
        if keep_artifacts:
            fixture_path.unlink(missing_ok=True)
            shutil.rmtree(dest_dir, ignore_errors=True)
        else:
            shutil.rmtree(case_dir, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vpn-state", choices=("off", "mobile", "both"), required=True)
    parser.add_argument("--relays", default="public,custom")
    parser.add_argument("--prefs", default="AUTO,PREFER_DIRECT,PREFER_RELAY_KEEP_LAN,ALWAYS_RELAY")
    parser.add_argument("--directions", default="send,receive")
    parser.add_argument("--mib", type=int, default=2)
    parser.add_argument("--auto-large-mib", type=int, default=0, help="Optional extra AUTO run at >=128 MiB to test Tailcat threshold")
    parser.add_argument("--custom-relay", default=os.environ.get("DATABEAM_TEST_CUSTOM_RELAY", ""))
    parser.add_argument("--public-relay", default="1.getcroc.com:9009")
    parser.add_argument("--timeout", type=int, default=150)
    parser.add_argument("--keep-artifacts", action="store_true")
    parser.add_argument("--cellular", action="store_true", help="Treat off-VPN run as non-LAN cellular (do not require LAN direct for PREFER_DIRECT)")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()

    relays = [r.strip() for r in args.relays.split(",") if r.strip()]
    prefs = [p.strip() for p in args.prefs.split(",") if p.strip()]
    directions = [d.strip() for d in args.directions.split(",") if d.strip()]
    for r in relays:
        if r not in ("public", "custom"):
            raise SystemExit(f"Unsupported relay mode: {r}")
    for p in prefs:
        if p not in ROUTE_ARGS:
            raise SystemExit(f"Unsupported CrocRoutePreference: {p}")
    for d in directions:
        if d not in ("send", "receive"):
            raise SystemExit(f"Unsupported direction: {d}")

    args.custom_relay = args.custom_relay.strip()
    custom_password = os.environ.get("DATABEAM_TEST_CUSTOM_RELAY_PASSWORD", "")
    if "custom" in relays and not args.custom_relay:
        raise SystemExit("Pass --custom-relay or set DATABEAM_TEST_CUSTOM_RELAY before running custom relay cases.")
    if "custom" in relays and not custom_password:
        raise SystemExit("Set DATABEAM_TEST_CUSTOM_RELAY_PASSWORD env var before running custom relay cases.")

    expected_pc_vpn = args.vpn_state == "both"
    expected_mobile_vpn = args.vpn_state in ("mobile", "both")
    actual_mobile_vpn = mobile_vpn_active()
    if actual_mobile_vpn != expected_mobile_vpn:
        raise SystemExit(f"Mobile VPN mismatch for --vpn-state={args.vpn_state}: actual mobile VPN active={actual_mobile_vpn}")

    if not CROC.is_file():
        raise SystemExit(f"Missing croc binary: {CROC}")

    work = WORK_ROOT / f"{args.vpn_state}-{uuid.uuid4().hex[:8]}"
    work.mkdir(parents=True, exist_ok=True)
    results = []
    try:
        for relay_mode in relays:
            for pref in prefs:
                for direction in directions:
                    results.append(
                        run_case(
                            work, args.vpn_state, expected_pc_vpn, expected_mobile_vpn,
                            relay_mode, args.custom_relay, custom_password, args.public_relay,
                            pref, direction, args.mib, args.timeout, args.keep_artifacts, args.cellular,
                        )
                    )
        if args.auto_large_mib >= 128:
            for relay_mode in relays:
                results.append(
                    run_case(
                        work, args.vpn_state, expected_pc_vpn, expected_mobile_vpn,
                        relay_mode, args.custom_relay, custom_password, args.public_relay,
                        "AUTO", "send", args.auto_large_mib, max(args.timeout, 300), args.keep_artifacts, args.cellular,
                    )
                )
    finally:
        if args.report:
            args.report.parent.mkdir(parents=True, exist_ok=True)
            args.report.write_text(json.dumps(results, indent=2), encoding="utf-8")
        if not args.keep_artifacts:
            shutil.rmtree(work, ignore_errors=True)

    passed = sum(1 for r in results if r["pass"])
    print(f"Summary ({args.vpn_state}): {passed}/{len(results)} PASS", flush=True)
    return 0 if passed == len(results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
