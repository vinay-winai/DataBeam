"""Shared decrypted-state helpers for Android host E2E scripts."""

import base64
import binascii
import json
import re
import subprocess
import time
from pathlib import Path


def _adb_cmd(adb_exe: str, serial: str | None, *args: str) -> list[str]:
    cmd = [str(adb_exe)]
    if serial:
        cmd.extend(["-s", serial])
    cmd.extend(str(a) for a in args)
    return cmd


def _decode_b64_json(token: str) -> dict | None:
    try:
        raw = base64.b64decode(token, validate=True)
        parsed = json.loads(raw.decode("utf-8"))
        return parsed if isinstance(parsed, dict) else None
    except (binascii.Error, UnicodeDecodeError, json.JSONDecodeError):
        return None


def parse_state_output(text: str) -> dict:
    """Return the latest decrypted TransferService state from instrumentation output."""
    lines = text.splitlines()
    for line in reversed(lines):
        match = re.match(r"^\s*INSTRUMENTATION_RESULT:\s+state_b64=([A-Za-z0-9+/=]+)\s*$", line)
        if match:
            decoded = _decode_b64_json(match.group(1))
            if decoded is not None:
                return decoded
    for line in reversed(lines):
        match = re.match(r"^\s*INSTRUMENTATION_STATUS:\s+live_state_b64=([A-Za-z0-9+/=]+)\s*$", line)
        if match:
            decoded = _decode_b64_json(match.group(1))
            if decoded is not None:
                return decoded
    match = re.search(r"INSTRUMENTATION_RESULT:\s+state=(\{.*\})", text, re.S)
    if match:
        try:
            parsed = json.loads(match.group(1))
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            pass
    return {}


def stream_state(source: Path | str) -> dict:
    """Read the latest streamed or final decrypted state from an instrumentation log/stdout."""
    if isinstance(source, Path):
        if not source.exists():
            return {}
        text = source.read_text(encoding="utf-8", errors="replace")
    else:
        text = source
    return parse_state_output(text)


def read_state(adb_exe: str, runner: str, serial: str | None = None, timeout: int = 30) -> dict:
    """Query hardware-decrypted TransferService.state via SmokeInstrumentation when idle."""
    proc = subprocess.run(
        _adb_cmd(adb_exe, serial, "shell", "am", "instrument", "-w", "-e", "read_state", "true", runner),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    output = (proc.stdout or "") + (proc.stderr or "")
    if proc.returncode != 0 or "INSTRUMENTATION_CODE: 0" not in output:
        raise RuntimeError(f"Failed to read instrumentation state: {output[-1500:]}")
    return parse_state_output(output)


def clear_state(adb_exe: str, runner: str, serial: str | None = None, timeout: int = 20) -> None:
    """Clear TransferService state via SmokeInstrumentation when idle."""
    subprocess.run(
        _adb_cmd(adb_exe, serial, "shell", "am", "instrument", "-w", "-e", "clear_state", "true", runner),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        check=True,
    )


def _service_active(adb_exe: str, app_id: str, serial: str | None = None, assume_active_on_error: bool = False) -> bool:
    proc = subprocess.run(
        _adb_cmd(adb_exe, serial, "shell", "dumpsys", "activity", "services", f"{app_id}/com.vinaywinai.databeam.TransferService"),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=15,
    )
    if proc.returncode != 0:
        return assume_active_on_error
    return "ServiceRecord{" in proc.stdout and "TransferService" in proc.stdout and (
        "app=ProcessRecord{" in proc.stdout
        or "isForeground=true" in proc.stdout
        or "startRequested=true" in proc.stdout
    )


def wake_screen(adb_exe: str, serial: str | None = None) -> None:
    """Ensure screen is awake and keyguard dismissed before foreground UI checks."""
    for args in (("shell", "input", "keyevent", "224"), ("shell", "wm", "dismiss-keyguard")):
        subprocess.run(_adb_cmd(adb_exe, serial, *args), capture_output=True, timeout=15)


def assert_idle(
    adb_exe: str,
    runner: str,
    app_id: str | None = None,
    allow_id_prefix: str | None = None,
    serial: str | None = None,
) -> dict:
    """Verify no unrelated user transfer is running/stopping before starting instrumentation."""
    if app_id and _service_active(adb_exe, app_id, serial=serial):
        raise AssertionError("A user transfer is active")
    wake_screen(adb_exe, serial=serial)
    current = read_state(adb_exe, runner, serial=serial)
    active_id = current.get("id", "")
    if current.get("status") in ("running", "stopping"):
        if not allow_id_prefix or not active_id.startswith(allow_id_prefix):
            raise AssertionError("A user transfer is active")
    return current


def parse_croc_sas_event(text: str) -> tuple[list[str], str] | None:
    """Return ([w0, w1], session) from a DATABEAM_SAS_V1 line in croc stderr."""
    matches = re.findall(r"DATABEAM_SAS_V1\s+(\{[^\r\n]+\})", text)
    for raw in reversed(matches):
        try:
            event = json.loads(raw)
        except json.JSONDecodeError:
            continue
        words = event.get("words")
        if isinstance(words, list) and len(words) == 2 and all(isinstance(w, str) and w for w in words):
            return words, str(event.get("session") or "")
    return None


def parse_croc_sas_resume_token(text: str) -> str | None:
    """Return the latest 64-hex DATABEAM_SAS_RESUME_TOKEN_V1 from croc stderr."""
    matches = re.findall(r"DATABEAM_SAS_RESUME_TOKEN_V1\s+([0-9a-fA-F]{64})", text)
    return matches[-1].lower() if matches else None


def parse_phone_sas_prompt(text: str) -> dict | None:
    """Return the latest INSTRUMENTATION_STATUS: sas_prompt JSON dict from log text."""
    matches = re.findall(r"INSTRUMENTATION_STATUS:\s+sas_prompt=(\{[^\r\n]+\})", text)
    for raw in reversed(matches):
        try:
            parsed = json.loads(raw)
            if isinstance(parsed, dict) and parsed.get("w0") and parsed.get("w1"):
                return parsed
        except json.JSONDecodeError:
            continue
    return None


def approve_pc_sas_matching_phone(
    pc_proc: subprocess.Popen,
    pc_log: Path,
    phone_log: Path,
    approve: bool = True,
    timeout: float = 45.0,
    tolerate_early_close: bool = False,
) -> tuple[list[str], str]:
    """Wait for PC DATABEAM_SAS_V1 and phone sas_prompt, assert identical words, and answer PC."""
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        pc_text = pc_log.read_text(encoding="utf-8", errors="replace") if pc_log.exists() else ""
        phone_text = phone_log.read_text(encoding="utf-8", errors="replace") if phone_log.exists() else ""
        pc_sas = parse_croc_sas_event(pc_text)
        phone_sas = parse_phone_sas_prompt(phone_text)
        if pc_sas and phone_sas:
            pc_words, pc_session = pc_sas
            phone_words = [phone_sas["w0"], phone_sas["w1"]]
            assert pc_words == phone_words, f"2FA SAS word mismatch: PC={pc_words} phone={phone_words}"
            assert pc_proc.stdin is not None
            try:
                pc_proc.stdin.write(b"y\n" if approve else b"n\n")
                pc_proc.stdin.flush()
            except (BrokenPipeError, OSError) as exc:
                if tolerate_early_close:
                    return pc_words, pc_session
                raise AssertionError(f"PC croc pipe closed while writing SAS decision:\n{pc_text[-1500:]}") from exc
            return pc_words, pc_session
        if pc_proc.poll() is not None:
            if tolerate_early_close:
                flush_end = min(end, time.monotonic() + 3.0)
                while True:
                    pc_text = pc_log.read_text(encoding="utf-8", errors="replace") if pc_log.exists() else ""
                    phone_text = phone_log.read_text(encoding="utf-8", errors="replace") if phone_log.exists() else ""
                    pc_sas = parse_croc_sas_event(pc_text)
                    phone_sas = parse_phone_sas_prompt(phone_text)
                    if pc_sas and phone_sas:
                        pc_words, pc_session = pc_sas
                        phone_words = [phone_sas["w0"], phone_sas["w1"]]
                        assert pc_words == phone_words, f"2FA SAS word mismatch: PC={pc_words} phone={phone_words}"
                        return pc_words, pc_session
                    if time.monotonic() >= flush_end:
                        break
                    time.sleep(0.05)
            raise AssertionError(f"PC croc exited before SAS prompt:\n{pc_text[-1500:]}")
        time.sleep(0.1)
    pc_tail = pc_log.read_text(encoding="utf-8", errors="replace")[-1000:] if pc_log.exists() else ""
    phone_tail = phone_log.read_text(encoding="utf-8", errors="replace")[-1000:] if phone_log.exists() else ""
    raise TimeoutError(f"Timed out waiting for SAS prompts.\nPC:\n{pc_tail}\nPhone:\n{phone_tail}")
