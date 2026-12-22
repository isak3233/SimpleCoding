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
# Usage gauge precedes Refresh and Settings. Only the seed turn has run.
adb shell input tap 547 287
for attempt in {1..15}; do
    adb logcat -d > "$OUT/usage.log"
    if grep -F 'e2e: usage claude windows 2 input 1234' "$OUT/usage.log"; then break; fi
    sleep 1
done
sleep 1
adb exec-out screencap -p > "$OUT/usage.png"
grep -F 'e2e: usage claude windows 2 input 1234' "$OUT/usage.log"
adb shell input tap 150 220
sleep 2
# 3.5 pixels per logical pixel. Expand helpers under the seeded chat in the list,
# open the running helper detail view, watch it finish, then return to the list and open the chat.
wait_helper() {
    for attempt in {1..20}; do
        adb logcat -d > "$OUT/helpers.log"
        if grep -F "e2e: helper $1" "$OUT/helpers.log"; then return 0; fi
        sleep 1
    done
    return 1
}
# Fold button strip at the bottom of the first chat row (74dp body + 44dp fold strip).
adb shell input tap 720 990
wait_helper 'card running'
sleep 1
adb exec-out screencap -p > "$OUT/helpers.png"
# Single running helper row under the expanded "In progress (1)" group.
adb shell input tap 720 1375
wait_helper 'detail log 2'
adb exec-out screencap -p > "$OUT/helper-running.png"
sqlite3 "$E2E/data/daemon/simplecoding.db" <<SQL
.timeout 5000
UPDATE tasks SET status='done', result='**All tests passed.**',
  log=log || char(10) || 'Text: Finished tests.', updated_at=unixepoch()*1000
  WHERE id='ab817e32-113f-4ee9-8c77-a58196063500';
SQL
wait_helper 'card done'
wait_helper 'detail log 3'
sleep 1
adb exec-out screencap -p > "$OUT/helper-done.png"
# Close helper detail back to the chat list, collapse the helper fold, then open the seeded chat.
adb shell input tap 150 220
sleep 1
adb shell input tap 720 990
sleep 1
adb exec-out screencap -p > "$OUT/helper-chat-done.png"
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
sleep 1
# The first prompt stays active long enough to enqueue another turn.
db="$E2E/data/daemon/events.db"
sid=$(cat "$E2E/session")
send_draft() {
    adb shell input tap 400 2750
    adb shell input text "$1"
    sleep 0.5
    adb shell input tap 1234 2750
    sleep 1
}
wait_queue() {
    for attempt in {1..20}; do
        if sqlite3 -cmd '.timeout 3000' "$db" "SELECT items FROM queues WHERE session_id='$sid'" | grep -F "$1"; then return 0; fi
        sleep 0.5
    done
    return 1
}
send_draft Auto_next
wait_queue Auto_next
adb exec-out screencap -p > "$OUT/queue-auto.png"
for attempt in {1..35}; do
    if sqlite3 "$db" "SELECT json FROM events WHERE session_id='$sid'" | grep -F 'Echo: Auto_next'; then break; fi
    sleep 1
done
sleep 1
send_draft Queue_controls
send_draft Remove_me
wait_queue Remove_me
adb exec-out screencap -p > "$OUT/queue-remove.png"
adb shell input tap 1210 2350
wait_queue '[]'
send_draft Inject_me
wait_queue Inject_me
adb exec-out screencap -p > "$OUT/queue-force.png"
adb shell input tap 900 2350
wait_queue '[]'
sleep 4
adb exec-out screencap -p > "$OUT/queue-injected.png"
python3 - "$db" "$sid" <<'PY'
import json, sqlite3, sys
events = [json.loads(row[0]) for row in sqlite3.connect(sys.argv[1]).execute(
    "SELECT json FROM events WHERE session_id=? ORDER BY seq", (sys.argv[2],))]
def index(kind, text):
    return next(i for i, row in enumerate(events) if row.get("event", {}).get("type") == kind and row["event"]["text"] == text)
first = index("user", "Hello_from_phone")
second = index("user", "Auto_next")
third = index("user", "Queue_controls")
assert first < second < third
assert any(row["type"] == "done" and row["status"] == "done" for row in events[first+1:second])
assert not any("Remove_me" in str(row) for row in events)
echo = index("text", "Injected: Inject_me")
assert third < echo and all(row["type"] != "done" for row in events[third:echo])
PY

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
adb shell input tap 720 1450
sleep 4
adb exec-out screencap -p > "$OUT/e2e-4-synced.png"
adb logcat -d > "$OUT/before-update.log"
grep -F "e2e: opened synced chat $(cat "$E2E/synced") with 2 messages" "$OUT/before-update.log"
adb shell input tap 150 220
sleep 2
# The desktop section follows the VM and read-only synced rows.
adb shell input tap 720 2000
sleep 3
adb exec-out screencap -p > "$OUT/computer-history.png"
adb logcat -d > "$OUT/computer-open.log"
grep -F 'e2e: computer history 1 messages' "$OUT/computer-open.log"
adb shell input tap 400 2810
sleep 2
adb shell input text Hello_from_phone_to_computer
sleep 2
adb shell input tap 1234 2750
sleep 6
adb exec-out screencap -p > "$OUT/computer-reply.png"
adb logcat -d > "$OUT/computer.log"
grep -F 'e2e: computer reply' "$OUT/computer.log"
sqlite3 "$E2E/desktop/desktop.db" <<SQL | grep -x 1
SELECT EXISTS (
  SELECT 1 FROM messages u JOIN messages a ON a.session_id=u.session_id
  WHERE u.role='user' AND u.body='Hello_from_phone_to_computer'
    AND a.role='assistant' AND a.body='Echo: Hello_from_phone_to_computer'
);
SQL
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
        sleep 10
        adb exec-out screencap -p > "$OUT/relaunched.png"
        adb shell pidof "$app"
        updated=yes
        break
    fi
done
test "${updated:-}" = yes

# The installer can finish after the launcher intent and cover the New chat button.
if adb shell uiautomator dump /sdcard/relaunch.xml; then
    adb exec-out cat /sdcard/relaunch.xml > "$OUT/relaunch.xml"
    if point=$(python3 .github/android-e2e/confirm.py "$OUT/relaunch.xml" open); then
        adb shell input tap $point
        sleep 3
    fi
fi

# Choose the online desktop, then its seeded local project.
desktop_db="$E2E/desktop/desktop.db"
seed_id=$(sqlite3 "$desktop_db" "SELECT id FROM sessions WHERE title='Desktop test'")
test -n "$seed_id"
adb shell input tap 1125 2632
sleep 2
adb exec-out screencap -p > "$OUT/where.png"
adb shell input tap 720 920
sleep 2
adb exec-out screencap -p > "$OUT/computer-projects.png"
adb shell input tap 720 520
sleep 2
adb exec-out screencap -p > "$OUT/computer-options.png"
adb shell input tap 720 2120
sleep 2
adb shell input text Hello_new_computer_chat
sleep 2
adb exec-out screencap -p > "$OUT/computer-prompt.png"
adb shell input tap 720 2410
sleep 6
adb exec-out screencap -p > "$OUT/computer-created.png"
adb logcat -d > "$OUT/created.log"
grep -F 'e2e: computer chat created' "$OUT/created.log"
sqlite3 "$desktop_db" <<SQL | grep -x 1
SELECT EXISTS (
  SELECT 1 FROM sessions seed JOIN sessions s ON s.project_id=seed.project_id AND s.id<>seed.id
  JOIN messages u ON u.session_id=s.id JOIN messages a ON a.session_id=s.id
  WHERE seed.id='$seed_id' AND s.yolo=0
    AND u.role='user' AND u.body='Hello_new_computer_chat'
    AND a.role='assistant' AND a.body='Echo: Hello_new_computer_chat'
);
SQL
adb shell input tap 150 220
sleep 2

# Start a new chat via the VM folder browser: ~/e2e-projects/demo
adb shell input tap 1125 2632
sleep 2
adb shell input tap 720 580
sleep 3
adb exec-out screencap -p > "$OUT/e2e-5-step1.png"
adb shell input tap 720 1000
sleep 4
adb exec-out screencap -p > "$OUT/e2e-6-browser-home.png"
adb shell input tap 720 1113
sleep 3
adb exec-out screencap -p > "$OUT/e2e-7-browser-projects.png"
adb shell input tap 720 1113
sleep 3
adb exec-out screencap -p > "$OUT/e2e-8-browser-demo.png"
adb shell input tap 720 2807
sleep 3
adb exec-out screencap -p > "$OUT/e2e-9-step2.png"
adb shell input tap 720 2300
sleep 2
folder_message=From_folder_browser
adb shell input text "$folder_message"
sleep 2
adb shell input tap 720 2585
wait_approval() {
    for attempt in {1..25}; do
        adb logcat -d > "$OUT/approvals.log"
        if [[ $(grep -c "e2e: approval $1" "$OUT/approvals.log") -ge $2 ]]; then sleep 1; return 0; fi
        sleep 1
    done
    return 1
}
wait_approval requested 1
adb exec-out screencap -p > "$OUT/approve.png"
adb shell input tap 400 2550
wait_approval approved 1
wait_approval requested 2
adb exec-out screencap -p > "$OUT/deny.png"
adb shell input tap 1040 2550
wait_approval denied 1
diff -u <(printf 'allow\ndeny\n') "$OUT/claude.log.approvals"
sleep 3
adb exec-out screencap -p > "$OUT/e2e-10-new-chat.png"

sqlite3 "$E2E/data/daemon/events.db" <<SQL | grep -x 1
SELECT EXISTS (
  SELECT 1 FROM sessions s
  JOIN events u ON u.session_id=s.session_id
  JOIN events d ON d.session_id=s.session_id AND d.seq>u.seq
  WHERE s.workdir LIKE '%/e2e-projects/demo'
    AND json_extract(u.json,'$.event.type')='user'
    AND json_extract(u.json,'$.event.text')='$folder_message'
    AND json_extract(d.json,'$.type')='done'
    AND json_extract(d.json,'$.status')='done'
);
SQL

adb logcat -d > "$OUT/after-new-chat.log"
grep -F "e2e: markdown bullet blocks" "$OUT/after-new-chat.log"

# Send a side-agent note on the open chat
adb shell input tap 150 2810
sleep 2
adb exec-out screencap -p > "$OUT/e2e-11-side-note.png"
adb shell input tap 500 2510
sleep 2
side_note=Side_note_e2e
adb shell input text "$side_note"
sleep 2
adb shell input tap 1205 2465
sleep 6
adb exec-out screencap -p > "$OUT/e2e-12-side-reply.png"

python3 - "$OUT/claude.log" "$side_note" <<'PY'
import json, sys
log_path, note = sys.argv[1], sys.argv[2]
rows = [json.loads(line) for line in open(log_path, encoding="utf-8") if line.strip()]
def is_side_run(r):
    argv = r["argv"]
    return (
        r["cwd"].endswith("/e2e-projects/demo")
        and "--permission-mode" in argv
        and "acceptEdits" in argv
        and note in argv[-1]
    )
assert any(is_side_run(r) for r in rows), f"No matching side-agent run in {rows!r}"
PY

adb logcat -d > "$OUT/after-side.log"
grep -F "e2e: side reply" "$OUT/after-side.log"
adb shell pidof "$app"

# Summarize the same VM chat and check the derived run directly in the daemon log.
adb shell input tap 1140 235
for attempt in {1..20}; do
    adb logcat -d > "$OUT/summary.log"
    if grep -F 'e2e: summary shown 10 blocks' "$OUT/summary.log"; then break; fi
    sleep 1
done
adb exec-out screencap -p > "$OUT/e2e-13-summary.png"
grep -F 'e2e: summary shown 10 blocks' "$OUT/summary.log"
python3 - "$E2E/data/daemon/events.db" "$folder_message" <<'PY'
import sqlite3, sys, uuid
db = sqlite3.connect(sys.argv[1])
main, = db.execute("""
    SELECT session_id FROM events WHERE json_extract(json,'$.event.type')='user'
    AND json_extract(json,'$.event.text')=?
""", (sys.argv[2],)).fetchone()
summary = str(uuid.UUID(int=uuid.UUID(main).int ^ 0x5011000000000000000000000000a11e))
assert db.execute("SELECT 1 FROM events WHERE session_id=? AND json_extract(json,'$.status')='done'", (summary,)).fetchone()
assert not db.execute("SELECT 1 FROM sessions WHERE session_id=?", (summary,)).fetchone()
PY
