#!/usr/bin/env bash
set -euo pipefail
app=io.github.isak3233.simplecoding
trap 'adb logcat -d > "$OUT/qr-logcat.txt"' EXIT
adb install -r app.apk
adb shell pm clear "$app"
adb shell pm grant "$app" android.permission.CAMERA
adb shell wm size 1440x3120
adb shell wm density 560
adb shell input keyevent KEYCODE_WAKEUP
adb logcat -c
adb shell monkey -p "$app" -c android.intent.category.LAUNCHER 1
sleep 15
pid=$(adb shell pidof "$app")
adb shell input tap 720 1010
sleep 1
adb exec-out screencap -p > "$OUT/qr-scanner.png"
for attempt in {1..30}; do
    adb logcat -d --pid="$pid" > "$OUT/qr-scan.log"
    if grep -F 'e2e: qr scanned' "$OUT/qr-scan.log"; then break; fi
    sleep 1
done
adb exec-out screencap -p > "$OUT/qr-after.png"
grep -F 'e2e: qr scanned' "$OUT/qr-scan.log"
sleep 10
adb exec-out screencap -p > "$OUT/qr-connected.png"
test "$(adb shell pidof "$app")" = "$pid"
test "$(grep -c 'Accepted publickey' "$OUT/sshd.log")" -ge 2
