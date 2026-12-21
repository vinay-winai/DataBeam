#!/usr/bin/env bash
set -euo pipefail

# Native OCI Ubuntu setup for two isolated Croc relays (no Docker):
#   1) croc-esm-relay      : public pass123 relay on TCP 9009 (control) + 9010 (data, 50 KB connbytes cap)
#   2) croc-personal-relay : private CROC_PASS relay on TCP 9109-9113 (uncapped; personal use only)
#
# Expected inputs:
#   - Pinned croc 11.6.9 binary pre-uploaded to ~/croc or /usr/local/bin/croc
#   - Optional CROC_PERSONAL_PASS env var (otherwise edit /etc/croc/personal-relay.env after setup)

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "[1/5] Installing iptables-persistent and base packages..."
sudo apt-get update
echo iptables-persistent iptables-persistent/autosave_v4 boolean true | sudo debconf-set-selections
echo iptables-persistent iptables-persistent/autosave_v6 boolean true | sudo debconf-set-selections
sudo apt-get install -y ca-certificates iptables-persistent

echo "[2/5] Installing pinned Croc binary to /usr/local/bin/croc..."
if [ -f "$HOME/croc" ]; then
  sudo install -m 0755 "$HOME/croc" /usr/local/bin/croc
elif [ -x /usr/local/bin/croc ]; then
  echo "Using existing /usr/local/bin/croc"
else
  echo "ERROR: Upload pinned croc 11.6.9 Linux binary to ~/croc first (see README.md)." >&2
  exit 1
fi
/usr/local/bin/croc --version

echo "[3/5] Installing systemd units and personal relay secret..."
sudo install -d -m 700 /etc/croc
if ! sudo test -f /etc/croc/personal-relay.env; then
  if [ -n "${CROC_PERSONAL_PASS:-}" ]; then
    case "${CROC_PERSONAL_PASS}" in
      *$'\n'*|*$'\r'*)
        echo "ERROR: CROC_PERSONAL_PASS must not contain newlines." >&2
        exit 1
        ;;
    esac
    ESCAPED_PASS="${CROC_PERSONAL_PASS//\\/\\\\}"
    ESCAPED_PASS="${ESCAPED_PASS//\"/\\\"}"
    sudo install -m 600 -o root -g root /dev/null /etc/croc/personal-relay.env
    printf 'CROC_PASS="%s"\n' "${ESCAPED_PASS}" | sudo tee /etc/croc/personal-relay.env > /dev/null
  else
    sudo install -m 600 -o root -g root "${SCRIPT_DIR}/personal-relay.env.example" /etc/croc/personal-relay.env
  fi
fi
sudo chmod 600 /etc/croc/personal-relay.env

if sudo test -f /etc/systemd/system/croc-esm.service && ! sudo test -f /etc/systemd/system/croc-esm-relay.service; then
  ESM_UNIT="croc-esm"
else
  ESM_UNIT="croc-esm-relay"
fi
if sudo test -f /etc/systemd/system/croc-personal.service && ! sudo test -f /etc/systemd/system/croc-personal-relay.service; then
  PERSONAL_UNIT="croc-personal"
else
  PERSONAL_UNIT="croc-personal-relay"
fi

sudo install -m 644 "${SCRIPT_DIR}/croc-esm-relay.service" "/etc/systemd/system/${ESM_UNIT}.service"
sudo install -m 644 "${SCRIPT_DIR}/croc-personal-relay.service" "/etc/systemd/system/${PERSONAL_UNIT}.service"
sudo systemctl daemon-reload

echo "[4/5] Applying idempotent OCI iptables rules (50 KB cap ONLY on TCP 9010)..."
apply_family_rules() {
  local ipt="$1"
  local mask="$2"
  # Remove only DataBeam-owned rules (tagged with comment or matching known legacy
  # wildcard forms) so admin/source-specific rules on the same ports stay intact.
  local stale_lines
  stale_lines="$(sudo "$ipt" -L INPUT -n --line-numbers | awk '
    /\/\* databeam-croc \*\// { print $1; next }
    / (0\.0\.0\.0\/0|::\/0) +(0\.0\.0\.0\/0|::\/0) +tcp dpt:9010 connbytes 51200 .*reject-with tcp-reset/ { print $1; next }
    / (0\.0\.0\.0\/0|::\/0) +(0\.0\.0\.0\/0|::\/0) +tcp dpts:(9009:9010|9109:9113) ctstate NEW (#conn src\/(32|128) > (16|32)|limit: above (20\/min burst 30|60\/min burst 60|1\/sec burst 60) mode srcip)/ { print $1; next }
    $2 == "ACCEPT" && / (0\.0\.0\.0\/0|::\/0) +(0\.0\.0\.0\/0|::\/0) +tcp dpts:(9009:9010|9109:9113)( |$)/ { print $1; next }
  ' | sort -rn)"
  for num in $stale_lines; do
    sudo "$ipt" -D INPUT "$num"
  done

  # 50 KB cap on data port 9010 MUST sit at index 1 BEFORE OCI's RELATED,ESTABLISHED rule
  # so established data streams over 51,200 bytes terminate immediately with TCP RST.
  sudo "$ipt" -I INPUT 1 -p tcp --dport 9010 -m connbytes --connbytes 51200: --connbytes-dir both --connbytes-mode bytes -m comment --comment databeam-croc -j REJECT --reject-with tcp-reset

  local reject_line
  reject_line="$(sudo "$ipt" -L INPUT -n --line-numbers | awk '/icmp(6)?-(host|adm)-prohibited/{print $1; exit}')"
  insert_before_reject() {
    if [ -n "${reject_line}" ]; then
      # shellcheck disable=SC2086
      sudo "$ipt" -I INPUT "${reject_line}" $1 -m comment --comment databeam-croc
      reject_line=$((reject_line + 1))
    else
      # shellcheck disable=SC2086
      sudo "$ipt" -A INPUT $1 -m comment --comment databeam-croc
    fi
  }

  insert_before_reject "-p tcp --dport 9009:9010 -m conntrack --ctstate NEW -m connlimit --connlimit-above 16 --connlimit-mask ${mask} -j DROP"
  insert_before_reject "-p tcp --dport 9009:9010 -m conntrack --ctstate NEW -m hashlimit --hashlimit-name croc_esm_rate --hashlimit-mode srcip --hashlimit-above 20/min --hashlimit-burst 30 -j DROP"
  insert_before_reject "-p tcp --dport 9009:9010 -j ACCEPT"
  insert_before_reject "-p tcp --dport 9109:9113 -m conntrack --ctstate NEW -m connlimit --connlimit-above 32 --connlimit-mask ${mask} -j DROP"
  insert_before_reject "-p tcp --dport 9109:9113 -m conntrack --ctstate NEW -m hashlimit --hashlimit-name croc_personal_rate --hashlimit-mode srcip --hashlimit-above 60/min --hashlimit-burst 60 -j DROP"
  insert_before_reject "-p tcp --dport 9109:9113 -j ACCEPT"
}

apply_family_rules iptables 32
if command -v ip6tables >/dev/null 2>&1; then
  apply_family_rules ip6tables 128
fi

sudo netfilter-persistent save

echo "[5/5] Starting relay services..."
sudo systemctl enable "${ESM_UNIT}"
sudo systemctl restart "${ESM_UNIT}"
set +e
sudo grep -q 'CHANGE_THIS_TO_A_LONG_RANDOM_PASSWORD' /etc/croc/personal-relay.env
PLACEHOLDER_RC=$?
set -e
if [ "${PLACEHOLDER_RC}" -eq 0 ]; then
  echo "NOTE: ${PERSONAL_UNIT} was NOT enabled because /etc/croc/personal-relay.env still uses the placeholder password."
  echo "Set a real password, then run: sudo systemctl enable --now ${PERSONAL_UNIT}"
elif [ "${PLACEHOLDER_RC}" -eq 1 ]; then
  sudo systemctl enable "${PERSONAL_UNIT}"
  sudo systemctl restart "${PERSONAL_UNIT}"
else
  echo "ERROR: Could not read /etc/croc/personal-relay.env (grep exit ${PLACEHOLDER_RC})." >&2
  exit 1
fi

echo "Done. Check status with:"
echo "  sudo systemctl status ${ESM_UNIT} ${PERSONAL_UNIT} --no-pager"
echo "  sudo iptables -L INPUT -n -v --line-numbers"
