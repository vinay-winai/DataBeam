"""Check DataBeam compatibility against upstream sendme, iroh, and iroh-blobs releases."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
SENDME_CARGO_TOML = ROOT / "third_party" / "sendme" / "Cargo.toml"
SENDME_RELEASE_LATEST = "https://api.github.com/repos/n0-computer/sendme/releases/latest"
CRATES_API = "https://crates.io/api/v1/crates"
USER_AGENT = "DataBeam-Upstream-Sendme-Compat (https://github.com/vinay-winai/DataBeam)"
TICKET_RE = re.compile(r"(blob[a-z0-9]{20,})")
TAG_RE = re.compile(r"^v?[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")


def github_output(values: dict[str, str]) -> None:
    out_path = os.environ.get("GITHUB_OUTPUT")
    if not out_path:
        for key, value in values.items():
            print(f"{key}={value}")
        return
    with open(out_path, "a", encoding="utf-8") as fh:
        for key, value in values.items():
            if "\n" in value:
                delimiter = f"EOF_{secrets.token_hex(8)}"
                fh.write(f"{key}<<{delimiter}\n{value}\n{delimiter}\n")
            else:
                fh.write(f"{key}={value}\n")


def append_summary(markdown: str) -> None:
    summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_path:
        with open(summary_path, "a", encoding="utf-8") as fh:
            fh.write(markdown + "\n")


def http_json(url: str) -> dict:
    req = urllib.request.Request(
        url,
        headers={
            "Accept": "application/json",
            "User-Agent": USER_AGENT,
        },
    )
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token and "api.github.com" in url:
        req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, timeout=30) as resp:
        data = json.loads(resp.read().decode("utf-8"))
        if not isinstance(data, dict):
            raise SystemExit(f"Expected JSON object from {url}")
        return data


def download_file(url: str, dest: Path) -> None:
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token and "api.github.com" in url:
        req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, timeout=120) as resp, open(dest, "wb") as out:
        shutil.copyfileobj(resp, out)


def safe_extract_tar(archive_path: Path, dest_dir: Path) -> None:
    dest_resolved = dest_dir.resolve()
    with tarfile.open(archive_path, "r:*") as tf:
        for member in tf.getmembers():
            target = (dest_dir / member.name).resolve()
            if not target.is_relative_to(dest_resolved):
                raise SystemExit(f"Unsafe archive entry rejected: {member.name}")
            if member.issym() or member.islnk():
                raise SystemExit(f"Refusing symlink/hardlink in archive: {member.name}")
        tf.extractall(dest_dir, filter="data")


def parse_semver(raw: str) -> tuple[int, int, int, int]:
    cleaned = raw.strip().lstrip("vV")
    no_build = cleaned.split("+", 1)[0]
    is_stable = 0 if "-" in no_build else 1
    core = no_build.split("-", 1)[0]
    parts = core.split(".")
    if not parts or not all(p.isdigit() for p in parts) or len(parts) > 3:
        raise SystemExit(f"Unparseable semver version: {raw!r}")
    padded = [int(p) for p in parts] + [0] * (3 - len(parts))
    return (padded[0], padded[1], padded[2], is_stable)


def is_newer(latest: str, pinned: str) -> bool:
    return parse_semver(latest) > parse_semver(pinned)


def read_pinned_versions() -> tuple[str, str, str]:
    text = SENDME_CARGO_TOML.read_text(encoding="utf-8")
    section = ""
    pinned_sendme = ""
    pinned_iroh = ""
    pinned_blobs = ""
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            section = stripped
            continue
        if section == "[package]" and not pinned_sendme:
            m = re.match(r'^version\s*=\s*"([^"]+)"', stripped)
            if m:
                pinned_sendme = m.group(1)
        if section == "[dependencies]":
            m_iroh = re.match(r'^iroh\s*=\s*"([^"]+)"', stripped)
            if m_iroh:
                pinned_iroh = m_iroh.group(1)
            m_blobs = re.match(r'^iroh-blobs\s*=\s*\{[^}]*version\s*=\s*"([^"]+)"', stripped)
            if m_blobs:
                pinned_blobs = m_blobs.group(1)
            else:
                m_blobs_plain = re.match(r'^iroh-blobs\s*=\s*"([^"]+)"', stripped)
                if m_blobs_plain:
                    pinned_blobs = m_blobs_plain.group(1)
    if not (pinned_sendme and pinned_iroh and pinned_blobs):
        raise SystemExit(
            f"Could not read pinned versions from {SENDME_CARGO_TOML}: "
            f"sendme={pinned_sendme!r} iroh={pinned_iroh!r} iroh-blobs={pinned_blobs!r}"
        )
    return pinned_sendme, pinned_iroh, pinned_blobs


def fetch_latest_sendme_tag() -> str:
    payload = http_json(SENDME_RELEASE_LATEST)
    tag = str(payload.get("tag_name", "")).strip()
    if not tag:
        raise SystemExit("GitHub API returned empty tag_name for n0-computer/sendme latest release")
    return tag


def fetch_latest_crate_version(crate: str) -> str:
    payload = http_json(f"{CRATES_API}/{crate}")
    info = payload.get("crate")
    if not isinstance(info, dict):
        raise SystemExit(f"crates.io response missing 'crate' object for {crate}")
    ver = str(info.get("max_stable_version") or info.get("newest_version") or "").strip()
    if not ver:
        raise SystemExit(f"crates.io returned empty version for {crate}")
    return ver


def validate_version_tag(raw: str, label: str) -> str:
    value = raw.strip()
    if not TAG_RE.fullmatch(value):
        raise SystemExit(f"Invalid {label}: {raw!r}")
    return value


def cmd_check(args: argparse.Namespace) -> None:
    pinned_sendme, pinned_iroh, pinned_blobs = read_pinned_versions()
    target_sendme_tag = validate_version_tag(
        (args.sendme_tag or "").strip() or fetch_latest_sendme_tag(),
        "sendme tag",
    )
    latest_iroh = validate_version_tag(fetch_latest_crate_version("iroh"), "iroh version")
    latest_blobs = validate_version_tag(fetch_latest_crate_version("iroh-blobs"), "iroh-blobs version")

    sendme_new = bool(args.sendme_tag) or is_newer(target_sendme_tag, pinned_sendme)
    iroh_new = is_newer(latest_iroh, pinned_iroh)
    blobs_new = is_newer(latest_blobs, pinned_blobs)
    should_run = bool(args.force or sendme_new or iroh_new or blobs_new)
    issue_title = (
        f"Upstream sendme/iroh compat check "
        f"(sendme {target_sendme_tag} / iroh {latest_iroh} / iroh-blobs {latest_blobs})"
    )

    github_output(
        {
            "pinned_sendme": pinned_sendme,
            "target_sendme_tag": target_sendme_tag,
            "sendme_is_new": "true" if sendme_new else "false",
            "pinned_iroh": pinned_iroh,
            "latest_iroh": latest_iroh,
            "iroh_is_new": "true" if iroh_new else "false",
            "pinned_iroh_blobs": pinned_blobs,
            "latest_iroh_blobs": latest_blobs,
            "iroh_blobs_is_new": "true" if blobs_new else "false",
            "should_run": "true" if should_run else "false",
            "issue_title": issue_title,
        }
    )
    append_summary(
        "\n".join(
            [
                "### Upstream Sendme / Iroh versions",
                "| Crate / CLI | Pinned | Latest | New? |",
                "| --- | --- | --- | --- |",
                f"| `sendme` | `{pinned_sendme}` | `{target_sendme_tag}` | `{sendme_new}` |",
                f"| `iroh` | `{pinned_iroh}` | `{latest_iroh}` | `{iroh_new}` |",
                f"| `iroh-blobs` | `{pinned_blobs}` | `{latest_blobs}` | `{blobs_new}` |",
            ]
        )
    )


def cmd_patch_check(args: argparse.Namespace) -> None:
    version = validate_version_tag(args.version.strip().lstrip("vV"), "iroh-blobs version")
    patches = sorted((ROOT / "patches").glob("iroh-blobs-*.patch"))
    report_dir = Path(args.report_dir)
    report_dir.mkdir(parents=True, exist_ok=True)
    report_path = report_dir / "patch-report.md"

    if not patches:
        report_path.write_text("### `iroh-blobs` patch dry-run\nNo `patches/iroh-blobs-*.patch` files found.\n", encoding="utf-8")
        return

    with tempfile.TemporaryDirectory(prefix="iroh-blobs-patch-") as tmp:
        tmp_path = Path(tmp)
        crate_path = tmp_path / f"iroh-blobs-{version}.crate"
        url = f"{CRATES_API}/iroh-blobs/{version}/download"
        download_file(url, crate_path)
        extract_dir = tmp_path / "src"
        extract_dir.mkdir()
        safe_extract_tar(crate_path, extract_dir)
        roots = [p for p in extract_dir.iterdir() if p.is_dir()]
        if len(roots) != 1:
            raise SystemExit(f"Expected single top-level directory in {crate_path}, found {roots}")
        crate_root = roots[0]

        lines = [f"### `iroh-blobs` `{version}` patch dry-run", "", "| Patch | Result |", "| --- | --- |"]
        failed = False
        details: list[str] = []
        for patch in patches:
            res = subprocess.run(
                ["git", "apply", "--check", "--ignore-whitespace", str(patch)],
                cwd=crate_root,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
            )
            if res.returncode == 0:
                lines.append(f"| `{patch.name}` | PASS |")
            else:
                failed = True
                lines.append(f"| `{patch.name}` | FAIL |")
                err = (res.stderr or res.stdout).strip()[:2000].replace("```", "'''")
                details.append(f"#### `{patch.name}`\n```\n{err}\n```")

        if details:
            lines.extend(["", *details])
        report_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        append_summary("\n".join(lines))
        if failed:
            raise SystemExit(1)


def cmd_download_upstream(args: argparse.Namespace) -> None:
    tag = validate_version_tag(args.tag.strip(), "sendme tag")
    if not tag.startswith("v"):
        tag = f"v{tag}"
    asset_name = f"sendme-{tag}-linux-x86_64.tar.gz"
    url = f"https://github.com/n0-computer/sendme/releases/download/{tag}/{asset_name}"
    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="sendme-dl-") as tmp:
        tmp_path = Path(tmp)
        archive = tmp_path / asset_name
        download_file(url, archive)
        extracted = tmp_path / "out"
        extracted.mkdir()
        safe_extract_tar(archive, extracted)
        candidates = [p for p in extracted.rglob("sendme") if p.is_file()]
        if not candidates:
            raise SystemExit(f"Could not find 'sendme' binary inside {asset_name}")
        shutil.copy2(candidates[0], output)
        output.chmod(0o755)
    print(f"Downloaded {asset_name} -> {output}")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def stop_process(proc: subprocess.Popen[str]) -> None:
    if proc.poll() is not None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)


def wait_for_ticket(proc: subprocess.Popen[str], lines_out: list[str], timeout_secs: int) -> str:
    deadline = time.monotonic() + timeout_secs
    while time.monotonic() < deadline:
        for line in list(lines_out):
            m = TICKET_RE.search(line)
            if m:
                return m.group(1)
        if proc.poll() is not None:
            break
        time.sleep(0.2)
    raise SystemExit(f"Timed out waiting for ticket. Output:\n" + "\n".join(lines_out[-40:]))


def start_reader(stream, bucket: list[str]) -> threading.Thread:
    def _run() -> None:
        try:
            for line in iter(stream.readline, ""):
                bucket.append(line.rstrip("\r\n"))
        finally:
            stream.close()

    t = threading.Thread(target=_run, daemon=True)
    t.start()
    return t


def run_case(
    name: str,
    sender_cmd: list[str],
    sender_cwd: Path,
    recv_cmd_builder,
    recv_cwd: Path,
    fixture: Path,
    expected_sha: str,
    expected_dir: Path,
) -> None:
    print(f"--- Interop case: {name} ---")
    send_lines: list[str] = []
    sender = subprocess.Popen(
        sender_cmd,
        cwd=sender_cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    reader = start_reader(sender.stdout, send_lines)
    try:
        ticket = wait_for_ticket(sender, send_lines, timeout_secs=60)
        print(f"Got ticket ({len(ticket)} chars)")
        recv_cmd = recv_cmd_builder(ticket)
        recv = subprocess.run(
            recv_cmd,
            cwd=recv_cwd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=90,
        )
        if recv.returncode != 0:
            raise SystemExit(
                f"{name} receiver failed (exit {recv.returncode}).\n"
                f"stdout:\n{recv.stdout[-1500:]}\nstderr:\n{recv.stderr[-1500:]}\n"
                f"sender:\n" + "\n".join(send_lines[-20:])
            )
        matches = [p for p in expected_dir.rglob(fixture.name) if p.is_file()]
        if not matches:
            found = [str(p.relative_to(expected_dir)) for p in expected_dir.rglob("*") if p.is_file()]
            raise SystemExit(f"{name} did not produce {fixture.name}; found: {found}")
        actual_sha = sha256_file(matches[0])
        if actual_sha != expected_sha:
            raise SystemExit(f"{name} SHA-256 mismatch: expected {expected_sha}, got {actual_sha}")
        print(f"PASS {name} ({matches[0].stat().st_size} bytes, sha256 ok)")
    finally:
        stop_process(sender)
        reader.join(timeout=3)


def cmd_interop(args: argparse.Namespace) -> None:
    upstream = Path(args.upstream_sendme).resolve()
    peer = Path(args.databeam_peer).resolve()
    with tempfile.TemporaryDirectory(prefix="sendme-interop-") as tmp:
        root = Path(tmp)
        fixture = root / "databeam-interop-fixture.bin"
        fixture.write_bytes(secrets.token_bytes(256 * 1024))
        expected_sha = sha256_file(fixture)

        # 1. Upstream sendme CLI -> DataBeam embedded sendme peer
        rx_out_1 = root / "rx1_out"
        rx_blob_1 = root / "rx1_blob"
        rx_out_1.mkdir()
        rx_blob_1.mkdir()
        run_case(
            "upstream-sendme -> databeam-peer",
            [str(upstream), "send", str(fixture)],
            root,
            lambda t: [str(peer), "receive", t, str(rx_out_1), str(rx_blob_1)],
            rx_out_1,
            fixture,
            expected_sha,
            rx_out_1,
        )

        # 2. DataBeam embedded sendme peer -> Upstream sendme CLI
        tx_blob_2 = root / "tx2_blob"
        rx_out_2 = root / "rx2_out"
        tx_blob_2.mkdir()
        rx_out_2.mkdir()
        run_case(
            "databeam-peer -> upstream-sendme",
            [str(peer), "send", str(fixture), str(tx_blob_2)],
            root,
            lambda t: [str(upstream), "receive", t],
            rx_out_2,
            fixture,
            expected_sha,
            rx_out_2,
        )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_check = sub.add_parser("check")
    p_check.add_argument("--sendme-tag", default="")
    p_check.add_argument("--force", action="store_true")
    p_check.set_defaults(func=cmd_check)

    p_patch = sub.add_parser("patch-check")
    p_patch.add_argument("--version", required=True)
    p_patch.add_argument("--report-dir", required=True)
    p_patch.set_defaults(func=cmd_patch_check)

    p_dl = sub.add_parser("download-upstream")
    p_dl.add_argument("--tag", required=True)
    p_dl.add_argument("--output", required=True)
    p_dl.set_defaults(func=cmd_download_upstream)

    p_interop = sub.add_parser("interop")
    p_interop.add_argument("--upstream-sendme", required=True)
    p_interop.add_argument("--databeam-peer", required=True)
    p_interop.set_defaults(func=cmd_interop)

    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
