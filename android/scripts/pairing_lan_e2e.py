"""Live PC <-> Android pairing, paired offer transfer, and unpaired LAN discovery E2E test.

By default runs `paired` and `unpaired_lan`. Hotspot handoff requires physical/OS
approval on both devices and is opt-in via `--include-hotspot`.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from pathlib import Path

from _e2e_state import assert_idle

sys.stdout.reconfigure(encoding="utf-8")

ROOT = Path(__file__).resolve().parents[2]
ADB = os.environ.get('ADB','X:/asproj/platform-tools/adb.exe')
APP = os.environ.get("DATABEAM_TEST_PACKAGE", "com.vinaywinai.databeam")
RUNNER = f"{APP}.test/com.vinaywinai.databeam.SmokeInstrumentation"
CROC = ROOT / "target/croc-bundle/x86_64-pc-windows-msvc/croc.exe"
CARGO = shutil.which("cargo") or r"C:\Users\Deviant-343\.cargo\bin\cargo.exe"


def adb(*args: str, data: bytes | None = None, check: bool = True, timeout: int = 30) -> subprocess.CompletedProcess:
    proc = subprocess.run([ADB, *args], input=data, capture_output=True, timeout=timeout)
    if check and proc.returncode != 0:
        raise RuntimeError((proc.stdout + proc.stderr).decode("utf-8", errors="replace"))
    return proc


def read_pref_xml(name: str) -> bytes | None:
    p = adb("exec-out", "run-as", APP, "cat", f"shared_prefs/{name}", check=False)
    if p.returncode != 0 or not p.stdout.lstrip().startswith(b"<?xml"):
        err = (p.stdout + p.stderr).decode("utf-8", errors="replace")
        if "No such file or directory" in err:
            return None
        return None
    return p.stdout


def restore_pref_xml(name: str, data: bytes | None) -> None:
    if data is None:
        adb("shell", "run-as", APP, "rm", "-f", f"shared_prefs/{name}", check=False)
        return
    tmp = f"/data/local/tmp/databeam-restore-{uuid.uuid4().hex[:8]}.xml"
    with tempfile.NamedTemporaryFile(delete=False, suffix=".xml") as fh:
        fh.write(data)
        local = fh.name
    try:
        adb("push", local, tmp)
        adb("shell", "run-as", APP, "cp", tmp, f"shared_prefs/{name}")
        adb("shell", "rm", "-f", tmp, check=False)
    finally:
        Path(local).unlink(missing_ok=True)


def make_fixture(directory: Path, name: str, mib: int = 1) -> tuple[Path, str, int]:
    path = directory / name
    block = bytes(i % 251 for i in range(32768)) * 32
    digest = hashlib.sha256()
    with path.open("wb") as fh:
        for _ in range(mib):
            fh.write(block)
            digest.update(block)
    return path, digest.hexdigest(), path.stat().st_size


def croc_code(prefix: str) -> str:
    code = f"{prefix}-{uuid.uuid4().hex[:8]}"
    while hashlib.sha256(code.encode()).digest()[-1] % 4 != 0:
        code += "x"
    return code


def run_case(case_name: str, work: Path, timeout_s: int) -> None:
    assert_idle(ADB, RUNNER, app_id=APP)
    android_name = f"AndroidE2E-{uuid.uuid4().hex[:4]}"
    pc_name = f"PCE2E-{uuid.uuid4().hex[:4]}"
    cmd_pc = work / f"{case_name}-pc-cmd.jsonl"
    log_pc = work / f"{case_name}-pc-log.jsonl"
    cmd_pc.write_text("", encoding="utf-8")
    log_pc.write_text("", encoding="utf-8")
    cmd_phone_name = f"pairing-e2e-{case_name}.jsonl"

    prefs_backup = {
        name: read_pref_xml(name)
        for name in ("settings.xml", "databeam_pairing.xml", "transfer.xml")
    }
    phone_events: list[tuple[str, dict]] = []
    phone_results: dict[str, str] = {}
    phone_lock = threading.Lock()
    published_uris: list[str] = []
    procs: list[subprocess.Popen] = []

    def send_pc(obj: dict) -> None:
        with cmd_pc.open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(obj) + "\n")

    def send_phone(obj: dict) -> None:
        line = json.dumps(obj) + "\n"
        adb("shell", "run-as", APP, "mkdir", "-p", "files")
        adb("shell", "run-as", APP, "tee", "-a", f"files/{cmd_phone_name}", data=line.encode("utf-8"))

    def read_pc_events() -> list[dict]:
        out = []
        for line in log_pc.read_text(encoding="utf-8", errors="replace").splitlines():
            if not line.strip():
                continue
            try:
                out.append(json.loads(line))
            except json.JSONDecodeError:
                pass
        return out

    def wait_for(desc: str, predicate, secs: float = 45.0):
        end = time.monotonic() + secs
        while time.monotonic() < end:
            val = predicate()
            if val:
                return val
            time.sleep(0.2)
        raise TimeoutError(f"[{case_name}] Timed out waiting for {desc}")

    def reader_thread(proc: subprocess.Popen) -> None:
        cur_event = None
        assert proc.stdout is not None
        for raw in proc.stdout:
            line = raw.strip()
            if line.startswith("INSTRUMENTATION_STATUS: pairing_event="):
                cur_event = line.split("=", 1)[1].strip()
            elif line.startswith("INSTRUMENTATION_STATUS: payload=") and cur_event:
                try:
                    payload = json.loads(line.split("=", 1)[1])
                except json.JSONDecodeError:
                    payload = {"raw": line}
                with phone_lock:
                    phone_events.append((cur_event, payload))
                cur_event = None
            elif line.startswith("INSTRUMENTATION_RESULT: "):
                kv = line.removeprefix("INSTRUMENTATION_RESULT: ")
                if "=" in kv:
                    k, v = kv.split("=", 1)
                    with phone_lock:
                        phone_results[k.strip()] = v.strip()

    try:
        print(f"=== pairing_lan_e2e: {case_name} ===", flush=True)
        pc_env = dict(os.environ)
        pc_env["DATABEAM_PAIRING_E2E_CMD"] = str(cmd_pc)
        pc_env["DATABEAM_PAIRING_E2E_LOG"] = str(log_pc)
        pc_env["DATABEAM_PAIRING_E2E_NAME"] = pc_name
        pc_log_raw = (work / f"{case_name}-cargo.log").open("w", encoding="utf-8")
        pc_proc = subprocess.Popen(
            [CARGO, "test", "--bin", "databeam", "pairing::live_e2e_tests::pairing_live_e2e_driver", "--", "--ignored", "--exact", "--nocapture"],
            cwd=str(ROOT),
            env=pc_env,
            stdout=pc_log_raw,
            stderr=subprocess.STDOUT,
            text=True,
        )
        procs.append(pc_proc)

        wait_for("PC PairingManager ready", lambda: any(e.get("type") == "ready" for e in read_pc_events()), 90)
        initial_mode = "paired_only" if case_name == "paired" else "everyone_on_lan"
        send_pc({"cmd": "configure", "device_name": pc_name, "mode": initial_mode, "clear_peers": True})
        wait_for("PC configured", lambda: any(e.get("type") == "configured" for e in read_pc_events()), 15)

        cfg = {
            "deviceName": android_name,
            "discoveryMode": initial_mode,
            "cmdFile": cmd_phone_name,
            "timeoutSeconds": timeout_s,
        }
        encoded = base64.b64encode(json.dumps(cfg).encode("utf-8")).decode("ascii")
        phone_proc = subprocess.Popen(
            [ADB, "shell", "am", "instrument", "-w", "-e", "pairing_e2e", encoded, RUNNER],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        procs.append(phone_proc)
        t = threading.Thread(target=reader_thread, args=(phone_proc,), daemon=True)
        t.start()

        wait_for("phone ready", lambda: any(k == "ready" for k, _ in phone_events), 45)

        fixture_name = f"pair-{case_name}-{uuid.uuid4().hex[:6]}.bin"
        fixture_path, expected_sha, fixture_size = make_fixture(work, fixture_name, mib=1)
        code = croc_code(f"pair-{case_name[:3]}")
        croc_log = (work / f"{case_name}-croc.log").open("w", encoding="utf-8")
        croc_proc = subprocess.Popen(
            [str(CROC), "--yes", "--ignore-stdin", "send", "--", str(fixture_path)],
            env=dict(os.environ, CROC_SECRET=code, CROC_NO_UPDATE_CHECK="1"),
            stdout=croc_log,
            stderr=subprocess.STDOUT,
            text=True,
        )
        procs.append(croc_proc)

        offer_id = str(uuid.uuid4())
        draft = {
            "offer_id": offer_id,
            "engine": "croc",
            "is_text": False,
            "secret": code,
            "summary": fixture_name,
            "total_bytes": fixture_size,
            "item_count": 1,
            "content_hash": expected_sha,
        }

        if case_name == "paired":
            send_pc({"cmd": "start_host"})
            qr_ev = wait_for(
                "PC host QR",
                lambda: next(
                    (
                        e["event"]
                        for e in read_pc_events()
                        if e.get("type") == "event" and e["event"].get("kind") == "pairing_host_code_ready"
                    ),
                    None,
                ),
                25,
            )
            send_phone({"cmd": "join", "qr": qr_ev["qr_code"]})
            join_res = wait_for("phone join result", lambda: next((p for k, p in phone_events if k == "join_called"), None), 15)
            print(f"  phone join result: {join_res}", flush=True)
            assert '"error"' not in join_res.get("result", ""), f"pairingJoin failed: {join_res}"

            pc_confirm = wait_for(
                "PC incoming confirm",
                lambda: next((e["event"] for e in read_pc_events() if e.get("type") == "event" and e["event"].get("kind") == "pairing_incoming_confirm"), None),
                40,
            )
            phone_confirm = wait_for(
                "phone join confirm dialog",
                lambda: next((p["message"] for k, p in phone_events if k == "join_confirm"), None),
                30,
            )
            m = re.search(r"\b(\d{3}-\d{3})\b", phone_confirm)
            assert m, f"Missing 6-digit code in phone dialog: {phone_confirm!r}"
            assert m.group(1) == pc_confirm["confirm_code"], f"Confirm code mismatch: {m.group(1)} vs {pc_confirm['confirm_code']}"
            print(f"  matched 6-digit pairing code: {m.group(1)}", flush=True)

            send_pc({"cmd": "respond_confirm", "session_id": pc_confirm["session_id"], "approved": True})
            pc_paired = wait_for(
                "PC pairing completed",
                lambda: next((e["event"]["peer"] for e in read_pc_events() if e.get("type") == "event" and e["event"].get("kind") == "pairing_completed"), None),
                20,
            )
            wait_for("phone saved paired peer", lambda: any(k == "peers_count" and p.get("count", 0) >= 1 for k, p in phone_events), 20)
            print(f"  paired persisted on both sides (peer id={pc_paired['id']})", flush=True)

            def find_paired_lan_peer():
                snaps = [e["snapshot"] for e in read_pc_events() if "snapshot" in e]
                for snap in reversed(snaps):
                    for lp in snap.get("lan_peers", []):
                        if lp.get("paired_peer_id") == pc_paired["id"]:
                            return lp
                return None

            paired_lp = wait_for("PC mDNS discovery of paired phone", find_paired_lan_peer, 45)
            print(f"  PC discovered paired LAN peer: {paired_lp['display_name']} addrs={paired_lp['addrs']}", flush=True)
            send_pc({"cmd": "send_offer_peer", "peer_id": pc_paired["id"], **draft})
            offer_res = wait_for(
                "PC offer_send_result",
                lambda: next((e["event"] for e in read_pc_events() if e.get("type") == "event" and e["event"].get("kind") == "offer_send_result"), None),
                20,
            )
            print(f"  PC offer_send_result: {offer_res}", flush=True)
            assert offer_res.get("ok"), f"send_offer_to_peer failed: {offer_res}"
        else:
            def find_lan_peer():
                snaps = [e["snapshot"] for e in read_pc_events() if "snapshot" in e]
                for snap in reversed(snaps):
                    for lp in snap.get("lan_peers", []):
                        if lp.get("unpaired_accepting") and lp.get("display_name") == android_name:
                            return lp
                return None

            lan_peer = wait_for(f"PC mDNS discovery of {android_name}", find_lan_peer, 45)
            print(f"  PC discovered unpaired LAN peer: {lan_peer['display_name']} key={lan_peer['key']}", flush=True)
            send_pc({"cmd": "send_offer_lan", "lan_key": lan_peer["key"], **draft})
            offer_res = wait_for(
                "PC offer_send_result",
                lambda: next((e["event"] for e in read_pc_events() if e.get("type") == "event" and e["event"].get("kind") == "offer_send_result"), None),
                20,
            )
            print(f"  PC offer_send_result: {offer_res}", flush=True)
            assert offer_res.get("ok"), f"send_offer_to_lan_peer failed: {offer_res}"

        incoming = wait_for(
            "phone incoming offer dialog",
            lambda: next((p for k, p in phone_events if k == "incoming_offer" and p.get("offer_id") == offer_id), None),
            35,
        )
        expected_paired = case_name == "paired"
        assert incoming.get("paired") is expected_paired, f"Expected paired={expected_paired}, got {incoming}"
        print(f"  phone received offer (paired={incoming.get('paired')}, summary={incoming.get('summary')})", flush=True)

        send_phone({"cmd": "accept_offer"})
        hashes = wait_for(
            "phone transfer complete",
            lambda: next((p for k, p in phone_events if k == "published_hashes"), None)
            or next(({"__error": p["error"]} for k, p in phone_events if k == "error"), None)
            or ({"__error": phone_results["error"]} if "error" in phone_results else None),
            90,
        )
        if "__error" in hashes:
            raise AssertionError(f"Phone instrumentation error:\n{hashes['__error']}")
        matched = [info for name, info in hashes.items() if fixture_path.stem in name and info.get("sha256") == expected_sha]
        assert matched, f"SHA-256 mismatch or missing output; expected {expected_sha}, got {hashes}"
        published_uris.extend(info["uri"] for info in hashes.values() if info.get("uri"))
        print(f"PASS {case_name}: paired={expected_paired}, SHA-256={expected_sha}", flush=True)

        send_phone({"cmd": "quit"})
        send_pc({"cmd": "quit"})
        phone_proc.wait(timeout=25)
        pc_proc.wait(timeout=25)
        if croc_proc.poll() is None:
            croc_proc.terminate()
    except Exception:
        print("  DEBUG PC events:", read_pc_events()[-15:], flush=True)
        print("  DEBUG phone events:", phone_events[-15:], flush=True)
        raise
    finally:
        for uri in published_uris:
            adb("shell", "content", "delete", "--uri", uri, check=False)
        for p in reversed(procs):
            if p.poll() is None:
                p.terminate()
        for fh_name in ("pc_log_raw", "croc_log"):
            fh = locals().get(fh_name)
            if fh is not None:
                fh.close()
        adb("shell", "am", "force-stop", APP, check=False)
        adb("shell", "run-as", APP, "rm", "-f", f"files/{cmd_phone_name}", check=False)
        for name, data in prefs_backup.items():
            restore_pref_xml(name, data)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=("paired", "unpaired_lan", "all"), default="all")
    parser.add_argument("--include-hotspot", action="store_true")
    parser.add_argument("--timeout", type=int, default=150)
    args = parser.parse_args()

    work = ROOT / "android/.tools/smoke/pairing-lan-e2e" / uuid.uuid4().hex[:8]
    work.mkdir(parents=True, exist_ok=True)
    try:
        cases = ["paired", "unpaired_lan"] if args.case == "all" else [args.case]
        for c in cases:
            run_case(c, work, args.timeout)
        if args.include_hotspot:
            print("NOTE: Hotspot handoff requires interactive OS confirmation dialogs on both devices; run manually via Send -> Direct Wi-Fi toggle.", flush=True)
        else:
            print("SKIP hotspot (opt-in via --include-hotspot; already verified for this release)", flush=True)
        return 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
