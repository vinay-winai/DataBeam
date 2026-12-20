# OCI Croc Relay Deployment Guide (Native Host, No Docker)

This directory deploys two isolated `croc` `11.6.9` relays directly on an Oracle Cloud Ubuntu VM (Ampere A1 ARM64 `1 OCPU / 6 GB RAM` or temporary AMD Micro):

1. **`croc-esm-relay` (`9009,9010`, default `pass123`)**
   - Dedicated public EasySendMe (`--text` ticket) relay.
   - `9009` handles room coordination (`--ports 9009,9010`).
   - `9010` handles ticket data and is capped by `iptables` (`connbytes 51200:` → TCP RST) above OCI's `RELATED,ESTABLISHED` rule so ~200-byte Sendme tickets pass reliably while file transfer abuse resets immediately.
2. **`croc-personal-relay` (`9109–9113`, password via `CROC_PASS`)**
   - Personal uncapped relay for private non-browser `Croc` transfers via DataBeam's **Settings → Relays** custom relay list.
   - Secret password lives in `/etc/croc/personal-relay.env` (`chmod 600`) loaded via systemd `EnvironmentFile=` (never exposed in unit files or `ps`).
   - **Never** add personal relay `9109` or its password to `docs/croc-relays.json` or app defaults.

## 1. Reserve Public IPv4 & Open OCI VCN Security List

No DuckDNS/domain is needed because DataBeam connects directly to `IPv4:port`.

In **OCI Console → Networking → Virtual Cloud Networks → subnet → Default Security List → Add Ingress Rules** (leave **Source Port Range** blank and **Stateless** unchecked):

| Purpose | Source CIDR | Protocol | Destination Port Range |
| --- | --- | --- | --- |
| ESM Public Capped | `0.0.0.0/0` | TCP | `9009-9010` |
| Personal Uncapped | `0.0.0.0/0` | TCP | `9109-9113` |

## 2. Build Pinned `croc 11.6.9` & Upload to VM

- **For OCI Ampere A1 (`aarch64` ARM64):**
  ```powershell
  python scripts/prepare_croc.py --target aarch64-unknown-linux-gnu --output dist/oci-arm64
  scp -i $KEY dist/oci-arm64/aarch64-unknown-linux-gnu/croc ubuntu@${VM_IP}:~/croc
  ```
- **For temporary OCI AMD Micro (`x86_64`):**
  ```powershell
  python scripts/prepare_croc.py --target x86_64-unknown-linux-gnu --output dist/oci-amd64
  scp -i $KEY dist/oci-amd64/x86_64-unknown-linux-gnu/croc ubuntu@${VM_IP}:~/croc
  ```

Copy this deployment directory (`deploy/oci-croc-relays`) to the VM as well, then run:

```bash
chmod +x deploy/oci-croc-relays/setup.sh
read -rsp 'Personal relay password: ' CROC_PERSONAL_PASS; echo
CROC_PERSONAL_PASS="$CROC_PERSONAL_PASS" ./deploy/oci-croc-relays/setup.sh
unset CROC_PERSONAL_PASS
```

## 3. Verification on VM & Clients

1. On the VM:
   ```bash
   sudo systemctl is-active croc-esm-relay croc-personal-relay
   sudo iptables -L INPUT -n -v --line-numbers
   ```
2. Verify ESM relay `50 KB` cap (`9009/9010`) manually:
   - Small `--text` ticket share via `--relay <VM_IP>:9009` succeeds.
   - Sending a >100 KB file via `--relay <VM_IP>:9009` with `--transport relay` is rejected once `9010` crosses 50 KB.
3. Add personal relay `<VM_IP>:9109` + password in DataBeam **Settings → Relays** (saving verifies the password against the relay; `Check` performs a TCP-only reachability check and shows `Reachable`), select it on both devices, and send files/text.
4. Once `croc-esm-relay` is permanently hosted on your reserved OCI IPv4, add `"<VM_IP>:9009"` to `"esm_relays"` in [`docs/croc-relays.json`](../../docs/croc-relays.json) and bump `"revision"` to publish it to EasySendMe clients.
