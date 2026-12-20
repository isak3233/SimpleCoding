#!/usr/bin/env bash
set -euo pipefail
app=io.github.isak3233.simplecoding
trap 'adb logcat -d > "$OUT/logcat.txt"' EXIT
adb install -r app.apk
adb shell pm clear "$app"
adb shell pm grant "$app" android.permission.CAMERA
adb shell wm size 1440x3120
adb shell wm density 560
adb shell input keyevent KEYCODE_WAKEUP
adb logcat -c
adb shell monkey -p "$app" -c android.intent.category.LAUNCHER 1
sleep 15
focus=$(adb shell dumpsys window | grep 'mCurrentFocus=' || true)
echo "$focus"
if [[ "$focus" == *"com.google.android.apps.nexuslauncher"* ]] || [[ "$focus" == *"Application Not Responding"* ]]; then
    adb shell am force-stop com.google.android.apps.nexuslauncher
    sleep 3
fi
adb exec-out screencap -p > "$OUT/pair.png"
pid=$(adb shell pidof "$app")
adb shell input tap 720 1010
for attempt in {1..30}; do
    adb logcat -d --pid="$pid" > "$OUT/camera.log"
    if grep -F 'e2e: camera frames 5' "$OUT/camera.log"; then break; fi
    sleep 1
done
adb exec-out screencap -p > "$OUT/scanner.png"
grep -F 'e2e: camera frames 5' "$OUT/camera.log"
adb shell input tap 720 2870
sleep 2
adb exec-out screencap -p > "$OUT/cancel.png"
test "$(adb shell pidof "$app")" = "$pid"
adb logcat -d --pid="$pid" | grep -F 'e2e: scanner closed'
adb shell am force-stop "$app"

adb shell appops set "$app" REQUEST_INSTALL_PACKAGES allow
echo '{"url":"http://10.0.2.2:8787/latest","version":"0.0.1"}' > "$E2E/update.json"
adb push "$E2E/update.json" /data/local/tmp/simplecoding-e2e-update.json
adb shell chmod 644 /data/local/tmp/simplecoding-e2e-update.json
adb shell input keyevent KEYCODE_WAKEUP
adb push "$E2E/pairing.txt" /data/local/tmp/pairing.txt
adb shell chmod 644 /data/local/tmp/pairing.txt
adb shell run-as "$app" sh -c "'mkdir -p files && cat /data/local/tmp/pairing.txt > files/e2e-pairing.txt'"
# SELinux can deny the app direct access to shell-owned files.
adb shell run-as "$app" sh -c "'cat /data/local/tmp/simplecoding-e2e-update.json > files/simplecoding-e2e-update.json'"
adb shell rm /data/local/tmp/pairing.txt
adb shell wm size 1440x3120
adb shell wm density 560
adb shell settings put secure show_ime_with_hard_keyboard 0
adb logcat -c
adb shell monkey -p "$app" -c android.intent.category.LAUNCHER 1
sleep 25
# A slow emulator boot can leave a Pixel Launcher ANR over the app.
focus=$(adb shell dumpsys window | grep 'mCurrentFocus=')
echo "$focus"
if [[ "$focus" == *"com.google.android.apps.nexuslauncher"* ]]; then
    adb shell am force-stop com.google.android.apps.nexuslauncher
    sleep 3
fi
adb exec-out screencap -p > "$OUT/e2e-1-chats.png"
# 3.5 pixels per logical pixel. Header, folder and top inset precede the 76dp row.
adb shell input tap 720 780
sleep 5
adb exec-out screencap -p > "$OUT/e2e-2-chat.png"
# Composer center is 16 + 38dp above the navigation inset. Send is 59dp from right.
adb shell input tap 400 2810
sleep 2
message=Hello_from_phone
adb shell input text "$message"
sleep 2
adb exec-out screencap -p > "$OUT/e2e-draft.png"
# The hardware keyboard toolbar shifts Send up 84px on focus.
# Both positions include y=2750 (overlap 2716..2804).
adb shell input tap 1234 2750
sleep 6
adb exec-out screencap -p > "$OUT/e2e-3-sent.png"
adb shell pidof "$app"
fingerprint=$(ssh-keygen -lf "$E2E/phone.pub" | awk '{print $2}')
grep 'Accepted publickey' "$OUT/sshd.log" | grep -F "$fingerprint"
sqlite3 "$E2E/data/daemon/events.db" <<SQL | grep -x 1
SELECT EXISTS (
  SELECT 1 FROM events u
  JOIN events a ON a.session_id=u.session_id AND a.seq>u.seq
  JOIN events d ON d.session_id=a.session_id AND d.seq>a.seq
  WHERE u.session_id='$(cat "$E2E/session")'
    AND json_extract(u.json,'$.event.type')='user'
    AND json_extract(u.json,'$.event.text')='$message'
    AND json_extract(a.json,'$.event.type')='text'
    AND json_extract(a.json,'$.event.text')='Echo: $message'
    AND json_extract(d.json,'$.type')='done'
    AND json_extract(d.json,'$.status')='done'
);
SQL

adb shell input tap 150 220
sleep 3
adb shell input tap 720 1300
sleep 4
adb exec-out screencap -p > "$OUT/e2e-4-synced.png"
adb logcat -d > "$OUT/before-update.log"
grep -F "e2e: opened synced chat $(cat "$E2E/synced") with 2 messages" "$OUT/before-update.log"
adb shell input tap 150 220
sleep 2
update_time() {
    adb shell dumpsys package "$app" | grep lastUpdateTime
}
before=$(update_time)
echo "$before"
adb shell input tap 720 2820
for attempt in {1..20}; do
    sleep 3
    adb shell uiautomator dump /sdcard/install.xml || continue
    adb exec-out cat /sdcard/install.xml > "$OUT/install.xml"
    if point=$(python3 .github/android-e2e/confirm.py "$OUT/install.xml"); then
        adb exec-out screencap -p > "$OUT/installer.png"
        adb shell input tap $point
        confirmed=yes
        break
    fi
    adb exec-out screencap -p > "$OUT/waiting.png"
done
test "${confirmed:-}" = yes
for attempt in {1..30}; do
    sleep 2
    after=$(update_time) || continue
    if [[ -n "$after" && "$before" != "$after" ]]; then
        echo "$after"
        adb shell monkey -p "$app" -c android.intent.category.LAUNCHER 1
        sleep 6
        adb exec-out screencap -p > "$OUT/relaunched.png"
        adb shell pidof "$app"
        exit 0
    fi
done
exit 1
