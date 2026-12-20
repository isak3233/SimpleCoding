#!/usr/bin/env bash
set -euo pipefail
app=io.github.isak3233.simplecoding
trap 'adb logcat -d > "$OUT/logcat.txt"' EXIT
adb install -r app.apk
adb push "$E2E/pairing.txt" /data/local/tmp/pairing.txt
adb shell chmod 644 /data/local/tmp/pairing.txt
adb shell run-as "$app" sh -c "'mkdir -p files && cat /data/local/tmp/pairing.txt > files/e2e-pairing.txt'"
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
# Some emulator profiles still open the IME despite the hardware keyboard.
if adb shell dumpsys input_method | grep 'mInputShown=true'; then
    adb shell input keyevent BACK
    sleep 2
fi
adb shell input tap 1234 2810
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
