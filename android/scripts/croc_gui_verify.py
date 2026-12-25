"""Non-destructive Android UI checks for Croc routing options, custom relay badge, and VPN header badge."""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import xml.etree.ElementTree as ET

sys.stdout.reconfigure(encoding="utf-8")

ADB = os.environ.get("ADB", "X:/asproj/platform-tools/adb.exe")
APP = os.environ.get("DATABEAM_TEST_PACKAGE", "com.vinaywinai.databeam.preview")
ACTIVITY = f"{APP}/com.vinaywinai.databeam.MainActivity"
EXPECTED_ROUTE_LABELS = (
    "Auto",
    "Prefer Direct",
    "Prefer Relay (keep LAN)",
    "Always Relay",
)
BOUNDS_RE = re.compile(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]")


def adb(*args: str, timeout: int = 25, check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(
        [ADB, *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        check=check,
    )


def dump_nodes(remote: str = "/sdcard/databeam-ui.xml") -> list[dict]:
    adb("shell", "uiautomator", "dump", remote, timeout=25)
    raw = adb("exec-out", "cat", remote, timeout=20).stdout
    adb("shell", "rm", "-f", remote, timeout=15, check=False)
    root = ET.fromstring(raw)
    nodes = []
    for elem in root.iter("node"):
        text = elem.attrib.get("text", "")
        desc = elem.attrib.get("content-desc", "")
        cls = elem.attrib.get("class", "")
        bounds = elem.attrib.get("bounds", "")
        m = BOUNDS_RE.match(bounds)
        if not m:
            continue
        x1, y1, x2, y2 = map(int, m.groups())
        nodes.append(
            {
                "text": text,
                "desc": desc,
                "class": cls,
                "center": ((x1 + x2) // 2, (y1 + y2) // 2),
                "bounds": (x1, y1, x2, y2),
                "clickable": elem.attrib.get("clickable") == "true",
                "checked": elem.attrib.get("checked") == "true",
            }
        )
    return nodes


def find_node(nodes: list[dict], predicate) -> dict | None:
    for n in nodes:
        if predicate(n):
            return n
    return None


def tap(node: dict) -> None:
    x, y = node["center"]
    adb("shell", "input", "tap", str(x), str(y), timeout=15)


def screencap(path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    remote = "/sdcard/databeam-gui-check.png"
    adb("shell", "screencap", "-p", remote, timeout=20)
    adb("pull", remote, str(path), timeout=20)
    adb("shell", "rm", "-f", remote, timeout=15, check=False)


def scroll_down() -> None:
    adb("shell", "input", "swipe", "540", "1700", "540", "650", "300", timeout=15)


def scroll_up() -> None:
    adb("shell", "input", "swipe", "540", "650", "540", "1700", "300", timeout=15)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--expect-vpn", choices=("none", "local", "peer", "both"), default="none")
    parser.add_argument("--expect-custom-relay", default=os.environ.get("DATABEAM_TEST_CUSTOM_RELAY", ""))
    parser.add_argument("--screenshot-dir", type=Path)
    parser.add_argument("--check-settings", action="store_true")
    args = parser.parse_args()

    adb("shell", "am", "start", "-n", ACTIVITY, timeout=20)
    nodes = dump_nodes()

    # Open Send before checking header VPN badges (an active transfer opens on Transfer).
    send_tab = find_node(nodes, lambda n: n["text"].strip().lower() == "send" and n["clickable"])
    if send_tab:
        tap(send_tab)
        nodes = dump_nodes()
    texts = [n["text"] for n in nodes if n["text"]]
    header_hits = [t for t in texts if "VPN detected" in t or "Local & Peer VPN" in t or "Peer VPN" in t]
    has_local = any("VPN detected" in t and "Peer" not in t for t in header_hits)
    has_peer_leak = any("Peer VPN" in t for t in header_hits)
    assert not has_peer_leak, f"Header leaked peer VPN badge: {header_hits}"
    if args.expect_vpn in ("none", "peer"):
        assert not has_local, f"Expected no local VPN badge for {args.expect_vpn}, saw: {header_hits}"
    else:
        assert has_local, f"Expected local VPN badge for {args.expect_vpn}, saw: {header_hits}"
    if args.expect_vpn in ("peer", "both"):
        transfer_tab = find_node(nodes, lambda n: n["text"].strip().lower() == "transfer" and n["clickable"])
        if transfer_tab:
            tap(transfer_tab)
            tnodes = dump_nodes()
        else:
            tnodes = nodes
        ttexts = [n["text"] for n in tnodes if n["text"]]
        peer_hits = [t for t in ttexts if "Peer VPN detected" in t]
        assert peer_hits, f"Expected peer VPN badge on Transfer tab, saw: {ttexts}"
        print(f"PASS split VPN badge ({args.expect_vpn}): header={header_hits or ['<none>']} transfer={peer_hits}", flush=True)
        send_tab = find_node(tnodes, lambda n: n["text"].strip().lower() == "send" and n["clickable"])
        if send_tab:
            tap(send_tab)
            nodes = dump_nodes()
    else:
        print(f"PASS header VPN badge ({args.expect_vpn}): {header_hits or ['<none>']}", flush=True)

    # Check Croc Send tab custom relay badge (switch via Quick Actions if currently on another engine).
    initial_engine = next(
        (n["text"].strip() for n in nodes if n["class"].endswith("TextView") and n["text"].strip() in ("Croc", "Sendme", "EasySendMe")),
        None,
    )
    quick = find_node(nodes, lambda n: "Quick" in n["desc"] or "Quick actions" in n["text"])
    switched_engine = False
    if quick and args.expect_custom_relay:
        tap(quick)
        esm = find_node(dump_nodes(), lambda n: n["text"].strip() == "EasySendMe")
        if esm:
            switched_engine = True
            tap(esm)
            enodes = dump_nodes()
            etexts = [n["text"] for n in enodes if n["text"]]
            assert not any("Custom relay active" in t for t in etexts), f"EasySendMe leaked custom relay badge: {etexts}"
            assert not any(t.strip() == "Turn off custom relay" for t in etexts), "EasySendMe leaked Turn off custom relay button"
            print("PASS EasySendMe hides custom relay badge and button", flush=True)
            if args.screenshot_dir:
                screencap(args.screenshot_dir / f"android-esm-{args.expect_vpn}.png")
        nodes = dump_nodes()
        q2 = find_node(nodes, lambda n: "Quick" in n["desc"] or "Quick actions" in n["text"])
        if q2:
            tap(q2)
            croc_text = find_node(dump_nodes(), lambda n: n["text"].strip() == "Send text")
            if croc_text:
                switched_engine = True
                tap(croc_text)
    nodes = dump_nodes()
    if args.screenshot_dir:
        screencap(args.screenshot_dir / f"android-send-{args.expect_vpn}.png")
    send_texts = [n["text"] for n in nodes if n["text"]]
    if args.expect_custom_relay:
        custom_hit = any(f"Custom relay active: {args.expect_custom_relay}" in t for t in send_texts)
        off_btn = any(t.strip() == "Turn off custom relay" for t in send_texts)
        assert custom_hit and off_btn, f"Expected Croc custom relay badge & off button; got badge={custom_hit} off_btn={off_btn}"
        print(f"PASS Croc Send shows custom relay badge and Turn off button ({args.expect_custom_relay})", flush=True)
    if switched_engine and not args.check_settings and initial_engine in ("Sendme", "EasySendMe", "Croc"):
        recv_tab = find_node(nodes, lambda n: n["text"].strip().lower() == "receive" and n["clickable"])
        if recv_tab:
            tap(recv_tab)
            rnodes = dump_nodes()
            rq = find_node(rnodes, lambda n: "Quick" in n["desc"] or "Quick actions" in n["text"])
            if rq:
                tap(rq)
                target = find_node(dump_nodes(), lambda n: n["text"].strip() == initial_engine)
                if target:
                    tap(target)
            st = find_node(dump_nodes(), lambda n: n["text"].strip().lower() == "send" and n["clickable"])
            if st:
                tap(st)

    if args.check_settings:
        prefs_backup: dict[str, bytes | None] = {}
        pref_names = ("settings.xml", "transfer.xml", "permissions.xml", "troubleshoot-news.xml")
        for name in pref_names:
            read = subprocess.run(
                [ADB, "exec-out", "run-as", APP, "cat", f"shared_prefs/{name}"],
                capture_output=True,
                timeout=20,
            )
            if read.returncode or not read.stdout.lstrip().startswith(b"<?xml"):
                err = (read.stdout + read.stderr).decode("utf-8", "replace")
                if "No such file or directory" not in err:
                    raise RuntimeError(err)
                prefs_backup[name] = None
            else:
                ET.fromstring(read.stdout)
                prefs_backup[name] = read.stdout
        try:
            nodes = dump_nodes()
            settings_btn = find_node(
                nodes,
                lambda n: n["text"].strip().lower() == "settings" or n["desc"].strip().lower() == "settings",
            )
            assert settings_btn is not None, "Could not locate Settings button"
            tap(settings_btn)
            # Scroll to top if a lower section caused Settings to open at the bottom.
            snodes = dump_nodes()
            transfers_hdr = find_node(snodes, lambda n: n["desc"].startswith("Transfers & routing,"))
            for _ in range(3):
                if transfers_hdr:
                    break
                scroll_down()
                snodes = dump_nodes()
                transfers_hdr = find_node(snodes, lambda n: n["desc"].startswith("Transfers & routing,"))
            for _ in range(3):
                if transfers_hdr:
                    break
                scroll_up()
                snodes = dump_nodes()
                transfers_hdr = find_node(snodes, lambda n: n["desc"].startswith("Transfers & routing,"))
            if transfers_hdr and transfers_hdr["desc"] == "Transfers & routing, collapsed":
                tap(transfers_hdr)
                snodes = dump_nodes()
            found_routing = False
            for _ in range(4):
                stexts = [n["text"] for n in snodes if n["text"]]
                if any("Croc file routing" in t for t in stexts):
                    btn = find_node(snodes, lambda n: "Croc file routing" in n["text"] and n["clickable"])
                    if btn:
                        tap(btn)
                        pnodes = dump_nodes()
                        ptexts = [n["text"].strip() for n in pnodes if n["text"].strip()]
                        missing = [opt for opt in EXPECTED_ROUTE_LABELS if opt not in ptexts]
                        assert not missing, f"Missing Croc file routing options {missing}; saw {ptexts}"
                        print(f"PASS Settings -> Croc file routing lists all 4 options: {EXPECTED_ROUTE_LABELS}", flush=True)
                        if args.screenshot_dir:
                            screencap(args.screenshot_dir / "android-routing-options.png")
                        adb("shell", "input", "keyevent", "4", timeout=10)
                        found_routing = True
                        break
                scroll_down()
                snodes = dump_nodes()
            assert found_routing, "Did not find Settings -> Croc file routing"
            # Collapse Transfers back if expanded, then expand Relays.
            for _ in range(3):
                scroll_up()
            snodes = dump_nodes()
            transfers_open = find_node(snodes, lambda n: n["desc"].startswith("Transfers & routing, expanded"))
            if transfers_open:
                tap(transfers_open)
                snodes = dump_nodes()
            relays_hdr = find_node(snodes, lambda n: n["desc"] == "Relays & diagnostics, collapsed")
            if relays_hdr:
                tap(relays_hdr)
            found_relays = False
            for _ in range(4):
                snodes = dump_nodes()
                stexts = [n["text"] for n in snodes if n["text"]]
                if any("None (Auto public relays)" in t for t in stexts):
                    found_relays = True
                    if args.expect_custom_relay:
                        assert any(args.expect_custom_relay in t for t in stexts), (
                            f"Expected custom relay {args.expect_custom_relay} in Settings -> Relays; saw {stexts}"
                        )
                    if args.screenshot_dir:
                        screencap(args.screenshot_dir / "android-relays.png")
                    print(f"PASS Settings -> Relays lists None (Auto public relays) and {args.expect_custom_relay}", flush=True)
                    break
                scroll_down()
            assert found_relays, "Did not find Settings -> Relays"
            # Collapse Relays back to starting state.
            for _ in range(3):
                scroll_up()
            snodes = dump_nodes()
            relays_open = find_node(snodes, lambda n: n["desc"].startswith("Relays & diagnostics, expanded"))
            if relays_open:
                tap(relays_open)
            send_tab = find_node(dump_nodes(), lambda n: n["text"].strip().lower() == "send" and n["clickable"])
            if send_tab:
                tap(send_tab)
        finally:
            restore_errors: list[str] = []
            fs = adb("shell", "am", "force-stop", APP, check=False)
            if fs.returncode:
                restore_errors.append(f"force-stop failed (rc={fs.returncode}): {(fs.stdout + fs.stderr).strip()}")
            for name, data in prefs_backup.items():
                if data is None:
                    rm_pref = adb("shell", "run-as", APP, "rm", "-f", f"shared_prefs/{name}", check=False)
                    if rm_pref.returncode:
                        restore_errors.append(
                            f"rm {name} failed (rc={rm_pref.returncode}): {(rm_pref.stdout + rm_pref.stderr).strip()}"
                        )
                        continue
                else:
                    write = subprocess.run(
                        [ADB, "shell", "run-as", APP, "tee", f"shared_prefs/{name}"],
                        input=data,
                        capture_output=True,
                        timeout=20,
                        check=False,
                    )
                    if write.returncode:
                        err = (write.stdout + write.stderr).decode("utf-8", "replace").strip()
                        restore_errors.append(f"restore {name} failed (rc={write.returncode}): {err}")
                        # Keep .bak intact when restoring the preference file failed.
                        continue
                rm_bak = adb("shell", "run-as", APP, "rm", "-f", f"shared_prefs/{name}.bak", check=False)
                if rm_bak.returncode:
                    restore_errors.append(
                        f"rm {name}.bak failed (rc={rm_bak.returncode}): {(rm_bak.stdout + rm_bak.stderr).strip()}"
                    )
            if restore_errors:
                raise RuntimeError("Failed to restore Android preferences:\n" + "\n".join(restore_errors))

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
