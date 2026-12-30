#!/usr/bin/env bash
set -euo pipefail

adb wait-for-device
adb install -r -t -g android/app/build/outputs/apk/debug/app-debug.apk
adb install -r -t android/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk
adb shell input keyevent 82
adb shell wm dismiss-keyguard

RUNNER="com.vinaywinai.databeam.preview.test/com.vinaywinai.databeam.SmokeInstrumentation"
SUITES=(
  secure_storage_test
  cleanup_test
  source_access_test
  croc_history_qr_test
  camera_decoder_test
  sender_state_test
  guide_badge_test
  share_test
  storage_test
  ui_controls_test
  basic_mode_test
  ui_gauntlet_test
)

for suite in "${SUITES[@]}"; do
  echo "=== Running ${suite} ==="
  OUT="$(adb shell am instrument -w -e "${suite}" true "${RUNNER}" | tr -d '\r')"
  echo "${OUT}"
  if ! printf '%s\n' "${OUT}" | grep -q '^INSTRUMENTATION_CODE: 0$'; then
    echo "Suite ${suite} failed!" >&2
    exit 1
  fi
done
