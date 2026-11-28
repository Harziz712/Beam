#!/usr/bin/env bash
# Runs inside the Android emulator job. Installs the APK, pairs it with the desktop
# CLI (playing the PC) by typing the host's address, then has the "PC" send a file
# and checks it lands in Downloads/Beam. Prints the screen's text at every step.
set -uo pipefail
# Every adb call gets a time limit, so a hang becomes a readable failure.
ADB_BIN=$(command -v adb)
adb() { timeout 60 "$ADB_BIN" "$@"; }
# Stop the background "PC" and timers on exit, or the CI step waits on them forever.
trap 'kill $(jobs -p) 2>/dev/null; pkill -f "beam --home" 2>/dev/null; true' EXIT
echo "SMOKE: starting at $(date -u +%T)"
command adb devices -l
command adb shell getprop sys.boot_completed
APK=$(ls apps/android/app/build/outputs/apk/debug/*universal*.apk | head -1)
BEAM=./target/release/beam
PKG=app.beam.android
fail() { echo "SMOKE TEST FAILED: $*"; adb logcat -d | grep -iE "beam|AndroidRuntime|FATAL" | tail -80; exit 1; }

screen() {  # print the visible text, and keep the dump for tap()
  adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1
  adb pull /sdcard/ui.xml /tmp/ui.xml >/dev/null 2>&1
  echo "---- screen: $1"
  python3 - <<'PY'
import re
x=open('/tmp/ui.xml',encoding='utf-8').read()
for t in re.findall(r'text="([^"]+)"', x): print("  |", t)
PY
}

tap() {  # tap the element whose text is exactly $1
  python3 - "$1" <<'PY' > /tmp/xy || return 1
import re,sys
x=open('/tmp/ui.xml',encoding='utf-8').read()
for m in re.finditer(r'<node [^>]*>', x):
    n=m.group(0)
    if f'text="{sys.argv[1]}"' in n:
        a,b,c,d=map(int,re.search(r'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"',n).groups())
        print((a+c)//2,(b+d)//2); sys.exit(0)
sys.exit(1)
PY
  adb shell input tap $(cat /tmp/xy)
}

tap_class() {  # tap the first element of class $1 (e.g. android.widget.EditText)
  python3 - "$1" <<'PY' > /tmp/xy || return 1
import re,sys
x=open('/tmp/ui.xml',encoding='utf-8').read()
for m in re.finditer(r'<node [^>]*>', x):
    n=m.group(0)
    if f'class="{sys.argv[1]}"' in n:
        a,b,c,d=map(int,re.search(r'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"',n).groups())
        print((a+c)//2,(b+d)//2); sys.exit(0)
sys.exit(1)
PY
  adb shell input tap $(cat /tmp/xy)
}

echo "Installing $APK"
adb install -r "$APK" || fail "install"
adb shell pm grant $PKG android.permission.POST_NOTIFICATIONS || true
adb shell dumpsys deviceidle whitelist +$PKG >/dev/null || true   # hides the battery card
adb logcat -c

# The "PC": answers yes to pairing and accepts files.
mkdir -p /tmp/pc-inbox
echo "SMOKE: starting the PC side"
yes y 2>/dev/null | $BEAM --home /tmp/pc receive --pair --yes --port 47900 --dir /tmp/pc-inbox > /tmp/pc.log 2>&1 &

adb shell am start -n $PKG/.MainActivity || fail "launch"
sleep 10
adb shell pidof $PKG >/dev/null || fail "app is not running after launch (crashed?)"
screen "first launch"
grep -q "Pair with your PC" /tmp/ui.xml || fail "pairing card not shown"

# 10.0.2.2 is the computer running the emulator.
tap_class android.widget.EditText || fail "no IP field"
adb shell input text "10.0.2.2:47900"
sleep 1
adb shell input keyevent 66   # Enter = Go
sleep 6
screen "after asking to pair"
grep -q "Do these words match" /tmp/ui.xml || fail "pairing words not shown"
tap "They match" || fail "no They match button"
sleep 5
screen "after confirming"
grep -q "Paired with" /tmp/pc.log || { cat /tmp/pc.log; fail "PC side did not pair"; }
grep -q "Send to" /tmp/ui.xml || fail "Send card not shown after pairing"
echo "PAIRED OK"
cat /tmp/pc.log

# PC → phone. adb forward makes the phone's port 47820 reachable on the host.
adb forward tcp:47820 tcp:47820
head -c 3000000 /dev/urandom > "/tmp/Lecture 7 – Thermodynamics.pdf"
$BEAM --home /tmp/pc send 127.0.0.1:47820 "/tmp/Lecture 7 – Thermodynamics.pdf" > /tmp/pc-send.log 2>&1 &
SEND=$!
sleep 8
screen "incoming offer"
tap "Accept" || fail "no Accept button for the incoming file"
( sleep 120; kill $SEND 2>/dev/null ) >/dev/null 2>&1 & wait $SEND; tr '\r' '\n' < /tmp/pc-send.log | tail -3
sleep 3
screen "after receiving"
adb shell ls -l /sdcard/Download/Beam/ || true
SIZE=$(adb shell stat -c %s "'/sdcard/Download/Beam/Lecture 7 – Thermodynamics.pdf'" | tr -d '\r')
[ "$SIZE" = "3000000" ] || fail "file not in Downloads/Beam with the right size (got '$SIZE')"
LOCAL=$(sha256sum "/tmp/Lecture 7 – Thermodynamics.pdf" | cut -c1-64)
REMOTE=$(adb shell sha256sum "'/sdcard/Download/Beam/Lecture 7 – Thermodynamics.pdf'" | cut -c1-64)
[ "$LOCAL" = "$REMOTE" ] || fail "received file differs"
echo "RECEIVED OK: identical, saved in Downloads/Beam"
adb shell pidof $PKG >/dev/null || fail "app died"

# Phone → PC through "Share → Beam": share the file we just received back to the PC.
# It's in Downloads, owned by Beam, so Beam can open it like any shared file.
ID=$(adb shell content query --uri content://media/external/downloads --projection _id:_display_name \
      | tr -d '\r' | grep "Lecture 7" | sed -E 's/.*_id=([0-9]+).*/\1/' | head -1)
[ -n "$ID" ] || fail "received file not found in MediaStore"
adb shell am start -a android.intent.action.SEND -t application/pdf \
  --eu android.intent.extra.STREAM "content://media/external/downloads/$ID" -n $PKG/.MainActivity
sleep 4
screen "share sheet"
grep -q "Send 1 item to" /tmp/ui.xml || fail "share dialog not shown"
tap "This computer" || fail "PC not offered in the share dialog"
for i in $(seq 1 20); do [ -f "/tmp/pc-inbox/Lecture 7 – Thermodynamics.pdf" ] && grep -q "Saved" /tmp/pc.log && break; sleep 1; done
screen "after sharing"
BACK=$(sha256sum "/tmp/pc-inbox/Lecture 7 – Thermodynamics.pdf" 2>/dev/null | cut -c1-64)
[ "$BACK" = "$LOCAL" ] || { cat /tmp/pc.log; fail "phone → PC file missing or different"; }
echo "SENT OK: phone → PC through Share → Beam, identical"
echo "SMOKE TEST PASSED"
