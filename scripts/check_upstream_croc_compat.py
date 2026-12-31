"""Check DataBeam compatibility against an upstream schollz/croc release."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
RECIPE_PATH = ROOT / "patches" / "croc-engine.json"
PATCH_KEYS = (
    "patch",
    "route_patch",
    "receive_patch",
    "downloads_patch",
    "revision_patch",
    "tailcat_patch",
    "local_relay_patch",
)
GITHUB_API_LATEST = "https://api.github.com/repos/schollz/croc/releases/latest"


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


def fetch_latest_tag() -> str:
    req = urllib.request.Request(
        GITHUB_API_LATEST,
        headers={
            "Accept": "application/vnd.github+json",
            "User-Agent": "DataBeam-Upstream-Croc-Compat",
        },
    )
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, timeout=30) as resp:
        payload = json.loads(resp.read().decode("utf-8"))
    tag = str(payload.get("tag_name", "")).strip()
    if not tag:
        raise SystemExit("GitHub API returned empty tag_name for schollz/croc latest release")
    return tag


def download_source(tag: str, dest_dir: Path) -> Path:
    archive = dest_dir / f"{tag}.zip"
    url = f"https://codeload.github.com/schollz/croc/zip/refs/tags/{tag}"
    req = urllib.request.Request(url, headers={"User-Agent": "DataBeam-Upstream-Croc-Compat"})
    with urllib.request.urlopen(req, timeout=120) as resp:
        archive.write_bytes(resp.read())
    with zipfile.ZipFile(archive) as zf:
        root_resolved = dest_dir.resolve()
        for member in zf.infolist():
            target = (root_resolved / member.filename).resolve()
            if not target.is_relative_to(root_resolved):
                raise SystemExit(f"Unsafe archive entry: {member.filename}")
        zf.extractall(root_resolved)
    candidates = [p for p in dest_dir.iterdir() if p.is_dir() and p.name.startswith("croc-")]
    if len(candidates) != 1:
        raise SystemExit(f"Expected 1 extracted croc directory in {dest_dir}, found {candidates}")
    return candidates[0]


def cmd_check(args: argparse.Namespace) -> int:
    recipe = json.loads(RECIPE_PATH.read_text(encoding="utf-8"))
    current_tag = recipe["upstream_tag"]
    target_tag = (args.tag or "").strip() or fetch_latest_tag()
    is_new = target_tag != current_tag
    force = bool(args.force)
    should_run = is_new or force
    print(f"current_tag={current_tag} target_tag={target_tag} is_new={is_new} should_run={should_run}")
    github_output(
        {
            "current_tag": current_tag,
            "target_tag": target_tag,
            "is_new": "true" if is_new else "false",
            "should_run": "true" if should_run else "false",
        }
    )
    append_summary(
        f"### Upstream Croc check\n"
        f"- Pinned in `patches/croc-engine.json`: `{current_tag}`\n"
        f"- Checked upstream tag: `{target_tag}`\n"
        f"- New release: `{is_new}` | Running matrix: `{should_run}`\n"
    )
    return 0


def cmd_build_upstream(args: argparse.Namespace) -> int:
    out_path = Path(args.output).resolve()
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="croc-upstream-build-") as tmp:
        src = download_source(args.tag, Path(tmp))
        env = dict(os.environ)
        env["CGO_ENABLED"] = "0"
        env.setdefault("GOTOOLCHAIN", "auto")
        for key in ("CROC_SECRET", "CROC_RELAY", "CROC_RELAY6", "CROC_PASS"):
            env.pop(key, None)
        subprocess.run(
            ["go", "build", "-trimpath", "-buildvcs=false", "-o", str(out_path), "."],
            cwd=src,
            env=env,
            check=True,
        )
    print(f"Built upstream croc {args.tag} -> {out_path}")
    return 0


def cmd_patch_check(args: argparse.Namespace) -> int:
    recipe = json.loads(RECIPE_PATH.read_text(encoding="utf-8"))
    results: list[tuple[str, str, str]] = []
    any_failed = False
    with tempfile.TemporaryDirectory(prefix="croc-patch-check-") as tmp:
        src = download_source(args.tag, Path(tmp))
        for key in PATCH_KEYS:
            patch_name = recipe[key]
            patch_path = ROOT / "patches" / patch_name
            proc = subprocess.run(
                ["git", "apply", "--check", "--verbose", str(patch_path)],
                cwd=src,
                capture_output=True,
                text=True,
            )
            if proc.returncode == 0:
                subprocess.run(["git", "apply", str(patch_path)], cwd=src, check=True)
                results.append((patch_name, "PASS", ""))
            else:
                any_failed = True
                detail = (proc.stderr or proc.stdout).strip().splitlines()
                summary = detail[0][:140] if detail else f"exit {proc.returncode}"
                results.append((patch_name, "FAIL", summary))
    lines = [
        f"### Patch dry-run on `schollz/croc` `{args.tag}`",
        "",
        "| Patch | Status | Detail |",
        "| --- | --- | --- |",
    ]
    for patch_name, status, detail in results:
        safe_detail = detail.replace("|", "\\|")
        lines.append(f"| `{patch_name}` | {status} | {safe_detail} |")
    markdown = "\n".join(lines)
    print(markdown)
    append_summary(markdown)
    if args.report:
        Path(args.report).write_text(markdown + "\n", encoding="utf-8")
    return 1 if any_failed else 0


def allocate_ports(count: int) -> list[int]:
    sockets: list[socket.socket] = []
    try:
        for _ in range(count):
            sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            sock.bind(("127.0.0.1", 0))
            sockets.append(sock)
        return [sock.getsockname()[1] for sock in sockets]
    finally:
        for sock in sockets:
            sock.close()


def wait_for_tcp(host: str, port: int, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with socket.create_connection((host, port), timeout=0.5):
                return
        except OSError:
            time.sleep(0.05)
    raise RuntimeError(f"Relay did not start listening on {host}:{port} within {timeout}s")


def base_env(code: str, home: Path) -> dict[str, str]:
    env = dict(os.environ)
    for key in ("CROC_RELAY", "CROC_RELAY6", "CROC_PASS", "CROC_CONFIG_DIR"):
        env.pop(key, None)
    env["CROC_SECRET"] = code
    env["HOME"] = str(home)
    env["USERPROFILE"] = str(home)
    env["XDG_CONFIG_HOME"] = str(home / ".config")
    env["APPDATA"] = str(home / "AppData" / "Roaming")
    return env


def run_transfer(
    label: str,
    sender_bin: str,
    receiver_bin: str,
    relay_addr: str,
    relay_pass: str,
    work_dir: Path,
    *,
    text: str | None = None,
    payload_path: Path | None = None,
    expected_hashes: dict[str, str] | None = None,
    timeout_s: int = 90,
) -> None:
    code = f"compat-{secrets.token_hex(8)}"
    send_home = work_dir / f"{label}-send-home"
    recv_home = work_dir / f"{label}-recv-home"
    out_dir = work_dir / f"{label}-out"
    for path in (send_home, recv_home, out_dir):
        path.mkdir(parents=True, exist_ok=True)

    send_cmd = [
        sender_bin,
        "--yes",
        "--ignore-stdin",
        "--relay",
        relay_addr,
        "--pass",
        relay_pass,
        "send",
        "--transport",
        "relay",
        "--no-local",
    ]
    if text is not None:
        send_cmd.extend(["--text", text])
    elif payload_path is not None:
        send_cmd.extend(["--", str(payload_path)])
    else:
        raise ValueError("Either text or payload_path is required")

    recv_cmd = [
        receiver_bin,
        "--yes",
        "--ignore-stdin",
        "--overwrite",
        "--relay",
        relay_addr,
        "--pass",
        relay_pass,
        "--out",
        str(out_dir),
    ]

    send_log = work_dir / f"{label}-send.log"
    recv_log = work_dir / f"{label}-recv.log"
    with open(send_log, "wb") as send_fh, open(recv_log, "wb") as recv_fh:
        sender = subprocess.Popen(
            send_cmd,
            env=base_env(code, send_home),
            stdout=send_fh,
            stderr=subprocess.STDOUT,
        )
        time.sleep(0.3)
        receiver = subprocess.Popen(
            recv_cmd,
            env=base_env(code, recv_home),
            stdout=recv_fh,
            stderr=subprocess.STDOUT,
        )
        deadline = time.monotonic() + timeout_s
        try:
            while sender.poll() is None or receiver.poll() is None:
                if time.monotonic() >= deadline:
                    raise subprocess.TimeoutExpired(send_cmd, timeout_s)
                time.sleep(0.05)
        except subprocess.TimeoutExpired:
            for proc in (sender, receiver):
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
            send_out = send_log.read_text(encoding="utf-8", errors="replace")
            recv_out = recv_log.read_text(encoding="utf-8", errors="replace")
            raise RuntimeError(
                f"{label}: transfer timed out after {timeout_s}s\n"
                f"--- send output ---\n{send_out}\n--- recv output ---\n{recv_out}"
            )

    send_out = send_log.read_text(encoding="utf-8", errors="replace")
    recv_out = recv_log.read_text(encoding="utf-8", errors="replace")

    if sender.returncode != 0 or receiver.returncode != 0:
        raise RuntimeError(
            f"{label}: failed (send={sender.returncode}, recv={receiver.returncode})\n"
            f"--- send output ---\n{send_out}\n--- recv output ---\n{recv_out}"
        )

    if text is not None:
        if text not in recv_out:
            raise RuntimeError(
                f"{label}: received output missing expected text\n"
                f"expected substring: {text!r}\n--- recv output ---\n{recv_out}"
            )
    elif expected_hashes is not None:
        actual: dict[str, str] = {}
        for item in sorted(out_dir.rglob("*")):
            if item.is_file():
                rel = item.relative_to(out_dir).as_posix()
                actual[rel] = hashlib.sha256(item.read_bytes()).hexdigest()
        if actual != expected_hashes:
            raise RuntimeError(
                f"{label}: received file hashes mismatch\n"
                f"expected: {expected_hashes}\nactual:   {actual}\n"
                f"--- send output ---\n{send_out}\n--- recv output ---\n{recv_out}"
            )
    print(f"PASS {label}")


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def cmd_interop(args: argparse.Namespace) -> int:
    databeam_bin = str(Path(args.databeam_croc).resolve())
    upstream_bin = str(Path(args.upstream_croc).resolve())
    relay_bin = str(Path(args.relay_binary or args.upstream_croc).resolve())
    for label, binary in (("databeam", databeam_bin), ("upstream", upstream_bin), ("relay", relay_bin)):
        if not Path(binary).is_file():
            raise SystemExit(f"Missing {label} binary: {binary}")

    ports = allocate_ports(3)
    relay_addr = f"127.0.0.1:{ports[0]}"
    relay_pass = secrets.token_hex(16)
    relay_env = dict(os.environ)
    relay_env["CROC_PASS"] = relay_pass
    results: list[tuple[str, str]] = []
    with tempfile.TemporaryDirectory(prefix="croc-interop-") as tmp:
        work = Path(tmp)
        relay_log = work / "relay.log"
        with open(relay_log, "wb") as relay_fh:
            relay_proc = subprocess.Popen(
                [
                    relay_bin,
                    "--pass",
                    relay_pass,
                    "relay",
                    "--host",
                    "127.0.0.1",
                    "--ports",
                    ",".join(str(p) for p in ports),
                ],
                env=relay_env,
                stdout=relay_fh,
                stderr=subprocess.STDOUT,
            )
            try:
                try:
                    wait_for_tcp("127.0.0.1", ports[0], timeout=10.0)
                except Exception:
                    relay_proc.kill()
                    relay_proc.wait(timeout=5)
                    relay_out = relay_log.read_text(encoding="utf-8", errors="replace")
                    raise RuntimeError(f"Relay failed to start:\n{relay_out}")
                sample_text = "DataBeam upstream croc compat check — line 1\nline 2"
                sample_file = work / "payload.bin"
                sample_file.write_bytes(secrets.token_bytes(262_144))
                file_hashes = {"payload.bin": sha256_file(sample_file)}

                sample_folder = work / "sample-dir"
                (sample_folder / "nested").mkdir(parents=True)
                (sample_folder / "a.txt").write_text("alpha", encoding="utf-8")
                (sample_folder / "nested" / "b.bin").write_bytes(secrets.token_bytes(16_384))
                folder_hashes = {
                    "sample-dir/a.txt": sha256_file(sample_folder / "a.txt"),
                    "sample-dir/nested/b.bin": sha256_file(sample_folder / "nested" / "b.bin"),
                }

                cases = [
                    ("databeam-to-upstream-text", databeam_bin, upstream_bin, sample_text, None, None),
                    ("upstream-to-databeam-text", upstream_bin, databeam_bin, sample_text, None, None),
                    ("databeam-to-upstream-file", databeam_bin, upstream_bin, None, sample_file, file_hashes),
                    ("upstream-to-databeam-file", upstream_bin, databeam_bin, None, sample_file, file_hashes),
                    ("databeam-to-upstream-folder", databeam_bin, upstream_bin, None, sample_folder, folder_hashes),
                    ("upstream-to-databeam-folder", upstream_bin, databeam_bin, None, sample_folder, folder_hashes),
                ]
                any_failed = False
                for name, sender, receiver, text, path, hashes in cases:
                    try:
                        run_transfer(
                            name,
                            sender,
                            receiver,
                            relay_addr,
                            relay_pass,
                            work,
                            text=text,
                            payload_path=path,
                            expected_hashes=hashes,
                        )
                        results.append((name, "PASS"))
                    except Exception as exc:
                        any_failed = True
                        print(f"FAIL {name}: {exc}", file=sys.stderr)
                        results.append((name, "FAIL"))
            finally:
                relay_proc.kill()
                try:
                    relay_proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pass

    summary_lines = [
        f"### Desktop interop (`{args.platform}`)",
        "",
        "| Case | Result |",
        "| --- | --- |",
        *[f"| `{name}` | {status} |" for name, status in results],
    ]
    append_summary("\n".join(summary_lines))
    return 1 if any_failed else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    check = sub.add_parser("check", help="Compare schollz/croc latest tag with patches/croc-engine.json")
    check.add_argument("--tag", default="", help="Optional explicit upstream tag override")
    check.add_argument("--force", action="store_true", help="Set should_run=true even if tag matches pinned tag")
    check.set_defaults(func=cmd_check)

    build = sub.add_parser("build-upstream", help="Build an upstream schollz/croc CLI binary from tag tarball")
    build.add_argument("--tag", required=True)
    build.add_argument("--output", required=True)
    build.set_defaults(func=cmd_build_upstream)

    patch = sub.add_parser("patch-check", help="Dry-run DataBeam patches against an upstream tag")
    patch.add_argument("--tag", required=True)
    patch.add_argument("--report", default="")
    patch.set_defaults(func=cmd_patch_check)

    interop = sub.add_parser("interop", help="Run bidirectional transfers between DataBeam and upstream croc")
    interop.add_argument("--databeam-croc", required=True)
    interop.add_argument("--upstream-croc", required=True)
    interop.add_argument("--relay-binary", default="")
    interop.add_argument("--platform", default=sys.platform)
    interop.set_defaults(func=cmd_interop)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
