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
sudo apt-get install -y curl ca-certificates iptables-persistent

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
sudo install -d -m 755 /etc/croc
if [ ! -f /etc/croc/personal-relay.env ]; then
  if [ -n "${CROC_PERSONAL_PASS:-}" ]; then
    printf 'CROC_PASS=%s\n' "${CROC_PERSONAL_PASS}" | sudo tee /etc/croc/personal-relay.env > /dev/null
  else
    sudo install -m 600 "${SCRIPT_DIR}/personal-relay.env.example" /etc/croc/personal-relay.env
  fi
fi
sudo chmod 600 /etc/croc/personal-relay.env

sudo install -m 644 "${SCRIPT_DIR}/croc-esm-relay.service" /etc/systemd/system/croc-esm-relay.service
sudo install -m 644 "${SCRIPT_DIR}/croc-personal-relay.service" /etc/systemd/system/croc-personal-relay.service
sudo systemctl daemon-reload

echo "[4/5] Applying idempotent OCI iptables rules (50 KB cap ONLY on TCP 9010)..."
# Clean prior DataBeam rules if re-run so setup.sh stays idempotent.
while sudo iptables -C INPUT -p tcp --dport 9010 -m connbytes --connbytes 51200: --connbytes-dir both --connbytes-mode bytes -j REJECT --reject-with tcp-reset 2>/dev/null; do
  sudo iptables -D INPUT -p tcp --dport 9010 -m connbytes --connbytes 51200: --connbytes-dir both --connbytes-mode bytes -j REJECT --reject-with tcp-reset
done
for RULE in \
  "-p tcp --dport 9009:9010 -m conntrack --ctstate NEW -m connlimit --connlimit-above 16 --connlimit-mask 32 -j DROP" \
  "-p tcp --dport 9009:9010 -m conntrack --ctstate NEW -m hashlimit --hashlimit-name croc_esm_rate --hashlimit-mode srcip --hashlimit-above 20/min --hashlimit-burst 30 -j DROP" \
  "-p tcp --dport 9009:9010 -j ACCEPT" \
  "-p tcp --dport 9109:9113 -j ACCEPT"
do
  # shellcheck disable=SC2086
  while sudo iptables -C INPUT $RULE 2>/dev/null; do
    sudo iptables -D INPUT $RULE
  done
done

# 50 KB cap on data port 9010 MUST sit at index 1 BEFORE OCI's RELATED,ESTABLISHED rule
# so established data streams over 51,200 bytes terminate immediately with TCP RST.
sudo iptables -I INPUT 1 -p tcp --dport 9010 -m connbytes --connbytes 51200: --connbytes-dir both --connbytes-mode bytes -j REJECT --reject-with tcp-reset

REJECT_LINE="$(sudo iptables -L INPUT -n --line-numbers | awk '/icmp-host-prohibited/{print $1; exit}')"
insert_before_reject() {
  if [ -n "${REJECT_LINE}" ]; then
    # shellcheck disable=SC2086
    sudo iptables -I INPUT "${REJECT_LINE}" $1
    REJECT_LINE=$((REJECT_LINE + 1))
  else
    # shellcheck disable=SC2086
    sudo iptables -A INPUT $1
  fi
}

insert_before_reject "-p tcp --dport 9009:9010 -m conntrack --ctstate NEW -m connlimit --connlimit-above 16 --connlimit-mask 32 -j DROP"
insert_before_reject "-p tcp --dport 9009:9010 -m conntrack --ctstate NEW -m hashlimit --hashlimit-name croc_esm_rate --hashlimit-mode srcip --hashlimit-above 20/min --hashlimit-burst 30 -j DROP"
insert_before_reject "-p tcp --dport 9009:9010 -j ACCEPT"
insert_before_reject "-p tcp --dport 9109:9113 -j ACCEPT"

sudo netfilter-persistent save

echo "[5/5] Starting relay services..."
sudo systemctl enable --now croc-esm-relay
if grep -q 'CHANGE_THIS_TO_A_LONG_RANDOM_PASSWORD' /etc/croc/personal-relay.env; then
  sudo systemctl enable croc-personal-relay
  echo "NOTE: Set a real password in /etc/croc/personal-relay.env, then run:"
  echo "  sudo systemctl restart croc-personal-relay"
else
  sudo systemctl enable --now croc-personal-relay
fi

echo "Done. Check status with:"
echo "  sudo systemctl status croc-esm-relay croc-personal-relay --no-pager"
echo "  sudo iptables -L INPUT -n -v --line-numbers"
