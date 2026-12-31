#!/usr/bin/env bash
set -euo pipefail

UPSTREAM_CROC="${1:?usage: run_upstream_croc_interop.sh /path/to/upstream-croc}"
test -x "${UPSTREAM_CROC}"

adb wait-for-device
adb install -r -t -g android/app/build/outputs/apk/debug/app-debug.apk
adb install -r -t android/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk
adb shell input keyevent 82
adb shell wm dismiss-keyguard

PKG="com.vinaywinai.databeam.preview"
RUNNER="${PKG}.test/com.vinaywinai.databeam.SmokeInstrumentation"
WORK="$(mktemp -d)"
PUBLISHED_URIS="${WORK}/published_uris.txt"
PREFS_BACKUP="${WORK}/shared_prefs.tar"
HAS_PREFS_BACKUP=0
touch "${PUBLISHED_URIS}"
RELAY_PID=""
PEER_PID=""
cleanup() {
  rc=$?
  if [ -n "${PEER_PID}" ]; then kill "${PEER_PID}" 2>/dev/null || true; wait "${PEER_PID}" 2>/dev/null || true; fi
  if [ -n "${RELAY_PID}" ]; then kill "${RELAY_PID}" 2>/dev/null || true; wait "${RELAY_PID}" 2>/dev/null || true; fi
  if [ "${rc}" -ne 0 ]; then
    for log_file in "${WORK}"/*.log; do
      [ -f "${log_file}" ] || continue
      echo "--- $(basename "${log_file}") (last 30 lines, redacted) ---"
      tail -n 30 "${log_file}" | sed "s/${RELAY_PASS}/[REDACTED]/g" || true
    done
  fi
  if [ -s "${PUBLISHED_URIS}" ]; then
    while IFS= read -r uri; do
      [ -n "${uri}" ] || continue
      adb shell content delete --uri "${uri}" >/dev/null 2>&1 || true
    done < "${PUBLISHED_URIS}"
  fi
  adb shell run-as "${PKG}" sh -c 'rm -f files/smoke-fixture.bin && rm -rf files/compat-a2u-dir files/received/compat-a2u files/received/compat-a2u-txt files/received/compat-a2u-dir files/received/compat-u2a files/received/compat-u2a-txt files/received/compat-u2a-dir' >/dev/null 2>&1 || true
  if [ "${HAS_PREFS_BACKUP}" -eq 1 ] && [ -s "${PREFS_BACKUP}" ]; then
    adb shell am force-stop "${PKG}" >/dev/null 2>&1 || true
    adb exec-in run-as "${PKG}" sh -c 'rm -rf shared_prefs && tar xf -' < "${PREFS_BACKUP}" >/dev/null 2>&1 || true
  fi
  rm -rf "${WORK}"
}
trap cleanup EXIT

if adb shell run-as "${PKG}" test -d shared_prefs >/dev/null 2>&1; then
  adb exec-out run-as "${PKG}" tar cf - shared_prefs > "${PREFS_BACKUP}"
  HAS_PREFS_BACKUP=1
fi

PORTS="$(python3 - <<'PY'
import socket
socks = []
for _ in range(3):
    s = socket.socket()
    s.bind(("0.0.0.0", 0))
    socks.append(s)
print(",".join(str(s.getsockname()[1]) for s in socks))
for s in socks:
    s.close()
PY
)"
PORT0="${PORTS%%,*}"
RELAY_PASS="$(python3 -c 'import secrets; print(secrets.token_hex(16))')"

CROC_PASS="${RELAY_PASS}" "${UPSTREAM_CROC}" --pass "${RELAY_PASS}" relay --host 0.0.0.0 --ports "${PORTS}" >"${WORK}/relay.log" 2>&1 &
RELAY_PID=$!
python3 - "${PORT0}" <<'PY'
import socket, sys, time
port = int(sys.argv[1])
deadline = time.monotonic() + 10.0
while time.monotonic() < deadline:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.5):
            sys.exit(0)
    except OSError:
        time.sleep(0.05)
raise SystemExit(f"Relay did not listen on {port}")
PY

b64_json() {
  python3 - "$@" <<'PY'
import base64, json, sys
print(base64.b64encode(sys.argv[1].encode("utf-8")).decode("ascii"))
PY
}

# Log only non-secret allowlisted fields so relayPassword is never printed in
# plaintext or inside state/state_b64.
log_safe_summary() {
  local label="$1"
  local raw="$2"
  python3 - "${label}" "${raw}" <<'PY'
import base64, json, sys
label, raw = sys.argv[1], sys.argv[2]
for line in raw.splitlines():
    if line.startswith("INSTRUMENTATION_CODE:") or line.startswith("INSTRUMENTATION_RESULT: download_hash_") or line.startswith("INSTRUMENTATION_RESULT: error="):
        print(f"[{label}] {line}")
prefix = "INSTRUMENTATION_RESULT: state_b64="
matches = [line[len(prefix):].strip() for line in raw.splitlines() if line.startswith(prefix)]
if matches:
    state = json.loads(base64.b64decode(matches[-1]).decode("utf-8"))
    summary = {k: state.get(k) for k in ("id", "action", "mode", "status", "phase") if k in state}
    print(f"[{label}] state={json.dumps(summary)}")
PY
}

record_published_uris() {
  local raw="$1"
  python3 - "${raw}" "${PUBLISHED_URIS}" <<'PY'
import base64, json, sys
raw, out_path = sys.argv[1], sys.argv[2]
prefix = "INSTRUMENTATION_RESULT: state_b64="
matches = [line[len(prefix):].strip() for line in raw.splitlines() if line.startswith(prefix)]
if not matches:
    sys.exit(0)
state = json.loads(base64.b64decode(matches[-1]).decode("utf-8"))
published = state.get("published") or {}
with open(out_path, "a", encoding="utf-8") as fh:
    for uri in published.values():
        if isinstance(uri, str) and uri.startswith("content://"):
            fh.write(uri + "\n")
PY
}

# 1. Android -> upstream croc CLI (1 MiB deterministic fixture)
CODE_SEND="$(python3 -c 'import secrets; print("compat-a2u-" + secrets.token_hex(6))')"
FIXTURE_SHA="$(python3 - <<'PY'
import hashlib
block = bytes(i % 251 for i in range(32768))
print(hashlib.sha256(block * 32).hexdigest())
PY
)"
OUT_A2U="${WORK}/a2u"
mkdir -p "${OUT_A2U}"
CFG_SEND="$(python3 - "${CODE_SEND}" "${PORT0}" "${RELAY_PASS}" <<'PY'
import json, sys
print(json.dumps({
    "id": "compat-a2u",
    "action": "send",
    "mode": "Croc",
    "code": sys.argv[1],
    "relay": f"10.0.2.2:{sys.argv[2]}",
    "relayPassword": sys.argv[3],
    "crocRoutePreference": "ALWAYS_RELAY",
    "confirmSas": False,
    "fixture": True,
    "fixtureMiB": 1,
    "testTimeoutSeconds": 120,
}))
PY
)"
CFG_SEND_B64="$(b64_json "${CFG_SEND}")"

echo "=== Android -> upstream croc CLI (file) ==="
CROC_SECRET="${CODE_SEND}" "${UPSTREAM_CROC}" --yes --ignore-stdin --overwrite \
  --relay "127.0.0.1:${PORT0}" --pass "${RELAY_PASS}" --out "${OUT_A2U}" \
  >"${WORK}/a2u-recv.log" 2>&1 &
PEER_PID=$!

SEND_OUT="$(adb shell am instrument -w -e config "${CFG_SEND_B64}" "${RUNNER}" | tr -d '\r')"
log_safe_summary "a2u" "${SEND_OUT}"
printf '%s\n' "${SEND_OUT}" | grep -q '^INSTRUMENTATION_CODE: 0$'
wait "${PEER_PID}"
PEER_PID=""
GOT_SHA="$(sha256sum "${OUT_A2U}/smoke-fixture.bin" | awk '{print $1}')"
test "${GOT_SHA}" = "${FIXTURE_SHA}"
echo "PASS android-to-upstream-file (${GOT_SHA})"

# 2. upstream croc CLI -> Android (256 KiB random file)
CODE_RECV="$(python3 -c 'import secrets; print("compat-u2a-" + secrets.token_hex(6))')"
SRC_U2A="${WORK}/upstream-payload.bin"
python3 - "${SRC_U2A}" <<'PY'
import pathlib, secrets, sys
pathlib.Path(sys.argv[1]).write_bytes(secrets.token_bytes(262144))
PY
WANT_SHA="$(sha256sum "${SRC_U2A}" | awk '{print $1}')"
CFG_RECV="$(python3 - "${CODE_RECV}" "${PORT0}" "${RELAY_PASS}" <<'PY'
import json, sys
print(json.dumps({
    "id": "compat-u2a",
    "action": "receive",
    "mode": "Croc",
    "code": sys.argv[1],
    "relay": f"10.0.2.2:{sys.argv[2]}",
    "relayPassword": sys.argv[3],
    "crocRoutePreference": "ALWAYS_RELAY",
    "confirmSas": False,
    "testTimeoutSeconds": 120,
}))
PY
)"
CFG_RECV_B64="$(b64_json "${CFG_RECV}")"

echo "=== upstream croc CLI -> Android (file) ==="
CROC_SECRET="${CODE_RECV}" "${UPSTREAM_CROC}" --yes --ignore-stdin \
  --relay "127.0.0.1:${PORT0}" --pass "${RELAY_PASS}" \
  send --transport relay --no-local -- "${SRC_U2A}" \
  >"${WORK}/u2a-send.log" 2>&1 &
PEER_PID=$!

RECV_OUT="$(adb shell am instrument -w -e config "${CFG_RECV_B64}" "${RUNNER}" | tr -d '\r')"
record_published_uris "${RECV_OUT}"
log_safe_summary "u2a-file" "${RECV_OUT}"
printf '%s\n' "${RECV_OUT}" | grep -q '^INSTRUMENTATION_CODE: 0$'
wait "${PEER_PID}"
PEER_PID=""
python3 - "${RECV_OUT}" "${WANT_SHA}" <<'PY'
import sys
output, want = sys.argv[1], sys.argv[2]
prefix = "INSTRUMENTATION_RESULT: download_hash_upstream-payload.bin="
matches = [line[len(prefix):].strip() for line in output.splitlines() if line.startswith(prefix)]
if not matches or matches[-1] != want:
    raise SystemExit(f"Android download hash mismatch: got={matches} want={want}")
print(f"PASS upstream-to-android-file ({matches[-1]})")
PY

# 3. upstream croc CLI -> Android (text)
CODE_TXT="$(python3 -c 'import secrets; print("compat-u2a-txt-" + secrets.token_hex(6))')"
WANT_TEXT="DataBeam Android upstream croc compat text"
CFG_TXT="$(python3 - "${CODE_TXT}" "${PORT0}" "${RELAY_PASS}" <<'PY'
import json, sys
print(json.dumps({
    "id": "compat-u2a-txt",
    "action": "receive",
    "mode": "Croc",
    "code": sys.argv[1],
    "relay": f"10.0.2.2:{sys.argv[2]}",
    "relayPassword": sys.argv[3],
    "crocRoutePreference": "ALWAYS_RELAY",
    "confirmSas": False,
    "testTimeoutSeconds": 120,
}))
PY
)"
CFG_TXT_B64="$(b64_json "${CFG_TXT}")"

echo "=== upstream croc CLI -> Android (text) ==="
CROC_SECRET="${CODE_TXT}" "${UPSTREAM_CROC}" --yes --ignore-stdin \
  --relay "127.0.0.1:${PORT0}" --pass "${RELAY_PASS}" \
  send --transport relay --no-local --text "${WANT_TEXT}" \
  >"${WORK}/u2a-txt-send.log" 2>&1 &
PEER_PID=$!

TXT_OUT="$(adb shell am instrument -w -e config "${CFG_TXT_B64}" "${RUNNER}" | tr -d '\r')"
log_safe_summary "u2a-text" "${TXT_OUT}"
printf '%s\n' "${TXT_OUT}" | grep -q '^INSTRUMENTATION_CODE: 0$'
wait "${PEER_PID}"
PEER_PID=""
python3 - "${TXT_OUT}" "${WANT_TEXT}" <<'PY'
import base64, json, sys
output, want = sys.argv[1], sys.argv[2]
prefix = "INSTRUMENTATION_RESULT: state_b64="
matches = [line[len(prefix):].strip() for line in output.splitlines() if line.startswith(prefix)]
if not matches:
    raise SystemExit("Missing state_b64 in Android text receive result")
state = json.loads(base64.b64decode(matches[-1]).decode("utf-8"))
got = state.get("text", "")
if got != want:
    raise SystemExit(f"Android text mismatch: got={got!r} want={want!r}")
print("PASS upstream-to-android-text")
PY

# 4. Android -> upstream croc CLI (text)
CODE_A2U_TXT="$(python3 -c 'import secrets; print("compat-a2u-txt-" + secrets.token_hex(6))')"
A2U_TEXT="DataBeam Android to upstream croc compat text"
CFG_A2U_TXT="$(python3 - "${CODE_A2U_TXT}" "${PORT0}" "${RELAY_PASS}" "${A2U_TEXT}" <<'PY'
import json, sys
print(json.dumps({
    "id": "compat-a2u-txt",
    "action": "send",
    "mode": "Croc",
    "code": sys.argv[1],
    "relay": f"10.0.2.2:{sys.argv[2]}",
    "relayPassword": sys.argv[3],
    "text": sys.argv[4],
    "crocRoutePreference": "ALWAYS_RELAY",
    "confirmSas": False,
    "testTimeoutSeconds": 120,
}))
PY
)"
CFG_A2U_TXT_B64="$(b64_json "${CFG_A2U_TXT}")"

echo "=== Android -> upstream croc CLI (text) ==="
CROC_SECRET="${CODE_A2U_TXT}" "${UPSTREAM_CROC}" --yes --ignore-stdin --overwrite \
  --relay "127.0.0.1:${PORT0}" --pass "${RELAY_PASS}" --out "${WORK}" \
  >"${WORK}/a2u-txt-recv.log" 2>&1 &
PEER_PID=$!

A2U_TXT_OUT="$(adb shell am instrument -w -e config "${CFG_A2U_TXT_B64}" "${RUNNER}" | tr -d '\r')"
log_safe_summary "a2u-text" "${A2U_TXT_OUT}"
printf '%s\n' "${A2U_TXT_OUT}" | grep -q '^INSTRUMENTATION_CODE: 0$'
wait "${PEER_PID}"
PEER_PID=""
grep -qF "${A2U_TEXT}" "${WORK}/a2u-txt-recv.log"
echo "PASS android-to-upstream-text"

# 5. Android -> upstream croc CLI (small nested folder)
CODE_A2U_DIR="$(python3 -c 'import secrets; print("compat-a2u-dir-" + secrets.token_hex(6))')"
SRC_A2U_DIR="${WORK}/compat-a2u-dir"
mkdir -p "${SRC_A2U_DIR}/nested"
printf 'android alpha' > "${SRC_A2U_DIR}/alpha-a2u.txt"
python3 - "${SRC_A2U_DIR}/nested/beta-a2u.bin" <<'PY'
import pathlib, secrets, sys
pathlib.Path(sys.argv[1]).write_bytes(secrets.token_bytes(16384))
PY
A2U_ALPHA_SHA="$(sha256sum "${SRC_A2U_DIR}/alpha-a2u.txt" | awk '{print $1}')"
A2U_BETA_SHA="$(sha256sum "${SRC_A2U_DIR}/nested/beta-a2u.bin" | awk '{print $1}')"
tar -C "${WORK}" -cf "${WORK}/compat-a2u-dir.tar" compat-a2u-dir
adb exec-in run-as "${PKG}" sh -c 'mkdir -p files && rm -rf files/compat-a2u-dir && tar -C files -xf -' < "${WORK}/compat-a2u-dir.tar"
APP_DATA_DIR="$(adb shell run-as "${PKG}" pwd | tr -d '\r')"
OUT_A2U_DIR="${WORK}/a2u-dir-out"
mkdir -p "${OUT_A2U_DIR}"
CFG_A2U_DIR="$(python3 - "${CODE_A2U_DIR}" "${PORT0}" "${RELAY_PASS}" "${APP_DATA_DIR}/files/compat-a2u-dir" <<'PY'
import json, sys
print(json.dumps({
    "id": "compat-a2u-dir",
    "action": "send",
    "mode": "Croc",
    "code": sys.argv[1],
    "relay": f"10.0.2.2:{sys.argv[2]}",
    "relayPassword": sys.argv[3],
    "paths": [sys.argv[4]],
    "crocRoutePreference": "ALWAYS_RELAY",
    "confirmSas": False,
    "testTimeoutSeconds": 120,
}))
PY
)"
CFG_A2U_DIR_B64="$(b64_json "${CFG_A2U_DIR}")"

echo "=== Android -> upstream croc CLI (folder) ==="
CROC_SECRET="${CODE_A2U_DIR}" "${UPSTREAM_CROC}" --yes --ignore-stdin --overwrite \
  --relay "127.0.0.1:${PORT0}" --pass "${RELAY_PASS}" --out "${OUT_A2U_DIR}" \
  >"${WORK}/a2u-dir-recv.log" 2>&1 &
PEER_PID=$!

A2U_DIR_OUT="$(adb shell am instrument -w -e config "${CFG_A2U_DIR_B64}" "${RUNNER}" | tr -d '\r')"
log_safe_summary "a2u-folder" "${A2U_DIR_OUT}"
printf '%s\n' "${A2U_DIR_OUT}" | grep -q '^INSTRUMENTATION_CODE: 0$'
wait "${PEER_PID}"
PEER_PID=""
test "$(sha256sum "${OUT_A2U_DIR}/compat-a2u-dir/alpha-a2u.txt" | awk '{print $1}')" = "${A2U_ALPHA_SHA}"
test "$(sha256sum "${OUT_A2U_DIR}/compat-a2u-dir/nested/beta-a2u.bin" | awk '{print $1}')" = "${A2U_BETA_SHA}"
echo "PASS android-to-upstream-folder"

# 6. upstream croc CLI -> Android (small nested folder)
CODE_U2A_DIR="$(python3 -c 'import secrets; print("compat-u2a-dir-" + secrets.token_hex(6))')"
SRC_U2A_DIR="${WORK}/compat-u2a-dir"
mkdir -p "${SRC_U2A_DIR}/nested"
printf 'upstream alpha' > "${SRC_U2A_DIR}/alpha-u2a.txt"
python3 - "${SRC_U2A_DIR}/nested/beta-u2a.bin" <<'PY'
import pathlib, secrets, sys
pathlib.Path(sys.argv[1]).write_bytes(secrets.token_bytes(16384))
PY
U2A_ALPHA_SHA="$(sha256sum "${SRC_U2A_DIR}/alpha-u2a.txt" | awk '{print $1}')"
U2A_BETA_SHA="$(sha256sum "${SRC_U2A_DIR}/nested/beta-u2a.bin" | awk '{print $1}')"
CFG_U2A_DIR="$(python3 - "${CODE_U2A_DIR}" "${PORT0}" "${RELAY_PASS}" <<'PY'
import json, sys
print(json.dumps({
    "id": "compat-u2a-dir",
    "action": "receive",
    "mode": "Croc",
    "code": sys.argv[1],
    "relay": f"10.0.2.2:{sys.argv[2]}",
    "relayPassword": sys.argv[3],
    "crocRoutePreference": "ALWAYS_RELAY",
    "confirmSas": False,
    "testTimeoutSeconds": 120,
}))
PY
)"
CFG_U2A_DIR_B64="$(b64_json "${CFG_U2A_DIR}")"

echo "=== upstream croc CLI -> Android (folder) ==="
CROC_SECRET="${CODE_U2A_DIR}" "${UPSTREAM_CROC}" --yes --ignore-stdin \
  --relay "127.0.0.1:${PORT0}" --pass "${RELAY_PASS}" \
  send --transport relay --no-local -- "${SRC_U2A_DIR}" \
  >"${WORK}/u2a-dir-send.log" 2>&1 &
PEER_PID=$!

U2A_DIR_OUT="$(adb shell am instrument -w -e config "${CFG_U2A_DIR_B64}" "${RUNNER}" | tr -d '\r')"
record_published_uris "${U2A_DIR_OUT}"
log_safe_summary "u2a-folder" "${U2A_DIR_OUT}"
printf '%s\n' "${U2A_DIR_OUT}" | grep -q '^INSTRUMENTATION_CODE: 0$'
wait "${PEER_PID}"
PEER_PID=""
python3 - "${U2A_DIR_OUT}" "${U2A_ALPHA_SHA}" "${U2A_BETA_SHA}" <<'PY'
import sys
output, want_alpha, want_beta = sys.argv[1], sys.argv[2], sys.argv[3]
for name, want in (("alpha-u2a.txt", want_alpha), ("beta-u2a.bin", want_beta)):
    prefix = f"INSTRUMENTATION_RESULT: download_hash_{name}="
    matches = [line[len(prefix):].strip() for line in output.splitlines() if line.startswith(prefix)]
    if not matches or matches[-1] != want:
        raise SystemExit(f"Android folder download hash mismatch for {name}: got={matches} want={want}")
print("PASS upstream-to-android-folder")
PY
