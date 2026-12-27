#!/usr/bin/env bash
# Runs inside the Android emulator job. Installs the APK, finds the desktop CLI
# (playing the PC) on the radar and pairs by tapping it, sends files both ways,
# grabs videos, drives the PC with the remote, and shares clipboards both ways.
# Prints the screen's text at every step, and screenshots at the end.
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
mkdir -p /tmp/shots
shot() { adb exec-out screencap -p > "/tmp/shots/$1.png" 2>/dev/null || true; }
dump_shots() {  # screenshots go into the log as base64, between markers
  for f in /tmp/shots/*.png; do [ -s "$f" ] || continue; echo "SHOT $(basename "$f")"; base64 -w 0 "$f"; echo; echo "ENDSHOT"; done
}
fail() { echo "SMOKE TEST FAILED: $*"; echo "---- PC log"; tr '\r' '\n' < /tmp/pc.log 2>/dev/null | tail -30; shot zz-failure; dump_shots; adb logcat -d | grep -iE "beam|AndroidRuntime|FATAL" | tail -80; exit 1; }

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

tap_desc() {  # tap the element whose content description starts with $1
  python3 - "$1" <<'PY' > /tmp/xy || return 1
import re,sys,html
x=open('/tmp/ui.xml',encoding='utf-8').read()
for m in re.finditer(r'<node [^>]*>', x):
    n=m.group(0)
    t=re.search(r' content-desc="([^"]*)"', n)
    if t and html.unescape(t.group(1)).startswith(sys.argv[1]):
        a,b,c,d=map(int,re.search(r'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"',n).groups())
        print((a+c)//2,(b+d)//2,a,b,c,d); sys.exit(0)
sys.exit(1)
PY
  adb shell input tap $(cut -d' ' -f1,2 /tmp/xy)
}

tap_ci() {  # tap the element whose text matches $1 ignoring case (system screens vary)
  python3 - "$1" <<'PY' > /tmp/xy || return 1
import re,sys,html
x=open('/tmp/ui.xml',encoding='utf-8').read()
for m in re.finditer(r'<node [^>]*>', x):
    n=m.group(0)
    t=re.search(r' text="([^"]*)"', n)
    if t and html.unescape(t.group(1)).strip().lower()==sys.argv[1].lower():
        a,b,c,d=map(int,re.search(r'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"',n).groups())
        print((a+c)//2,(b+d)//2); sys.exit(0)
sys.exit(1)
PY
  adb shell input tap $(cat /tmp/xy)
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

tap_prefix() {  # tap the element whose text starts with $1
  python3 - "$1" <<'PY' > /tmp/xy || return 1
import re,sys,html
x=open('/tmp/ui.xml',encoding='utf-8').read()
for m in re.finditer(r'<node [^>]*>', x):
    n=m.group(0)
    t=re.search(r' text="([^"]*)"', n)
    if t and html.unescape(t.group(1)).startswith(sys.argv[1]):
        a,b,c,d=map(int,re.search(r'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"',n).groups())
        print((a+c)//2,(b+d)//2); sys.exit(0)
sys.exit(1)
PY
  adb shell input tap $(cat /tmp/xy)
}

SCREEN_W=0; SCREEN_H=0
screen_size() {
  [ "$SCREEN_H" -gt 0 ] && return
  read SCREEN_W SCREEN_H < <(adb shell wm size | tr -d '\r' | sed -n 's/.*: \([0-9]*\)x\([0-9]*\).*/\1 \2/p' | tail -1)
  echo "screen ${SCREEN_W}x${SCREEN_H}"
}
swipe_up() { screen_size; adb shell input swipe $((SCREEN_W/2)) $((SCREEN_H*6/10)) $((SCREEN_W/2)) $((SCREEN_H*3/10)) 400; }
swipe_down() { screen_size; adb shell input swipe $((SCREEN_W/2)) $((SCREEN_H*3/10)) $((SCREEN_W/2)) $((SCREEN_H*7/10)) 400; }

type_link() {  # type $1 into the focused field; slow emulators sometimes drop keys, so check and retry
  for try in 1 2 3; do
    adb shell input keyevent 123   # cursor to the end
    for i in $(seq 1 60); do adb shell input keyevent 67; done 2>/dev/null   # clear
    adb shell input text "$1"
    sleep 1
    adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1; adb pull /sdcard/ui.xml /tmp/ui.xml >/dev/null 2>&1
    grep -q "text=\"$1\"" /tmp/ui.xml && return 0
    echo "SMOKE: typed text came out wrong, retrying"
  done
  return 1
}

wait_for() {  # wait up to $2 seconds for text $1 on screen
  for i in $(seq 1 "$2"); do
    adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1; adb pull /sdcard/ui.xml /tmp/ui.xml >/dev/null 2>&1
    grep -q "$1" /tmp/ui.xml && return 0
    # small screens: what we want may be just below the fold
    [ $((i % 4)) -eq 0 ] && swipe_up
    sleep 1
  done
  return 1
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
# Test switch (debug builds only): let Grab take the test server's links.
adb shell "run-as $PKG mkdir -p files" && adb shell "run-as $PKG touch files/grab-any-link" || fail "couldn't set the grab test switch"
# Test switch: the phone also announces straight to the host's "PC" (10.0.2.2:47831);
# the PC's answers come back through the emulator's NAT, so it shows on the radar.
adb shell "run-as $PKG sh -c 'echo 10.0.2.2:47831 > files/announce-to'" || adb shell "echo 10.0.2.2:47831 | run-as $PKG tee files/announce-to" || fail "couldn't set the discovery test switch"
adb shell "run-as $PKG cat files/announce-to"

# A pretend video site on this machine (10.0.2.2 from inside the emulator).
mkdir -p /tmp/site
head -c 2500000 /dev/urandom > /tmp/site/clip.mp4
head -c 1800000 /dev/urandom > /tmp/site/clip2.mp4
(cd /tmp/site && python3 -m http.server 8799 > /tmp/site.log 2>&1) &
adb logcat -c

# Discovery: forward the host's UDP 47821 to the emulator's, so the "PC" (which
# announces itself there) shows up on the phone's radar.
command adb emu redir add udp:47821:47821 || echo "SMOKE: udp redir failed"

# The "PC": answers yes to everything, logs remote-control input instead of moving a mouse.
mkdir -p /tmp/pc-inbox
echo "SMOKE: starting the PC side"
yes y 2>/dev/null | HOSTNAME="Test PC" BEAM_GRAB_ANY_LINK=1 $BEAM --home /tmp/pc receive --yes --control log \
  --port 47900 --discovery-port 47831 --announce-to 127.0.0.1:47821 --dir /tmp/pc-inbox > /tmp/pc.log 2>&1 &

adb shell am start -n $PKG/.MainActivity || fail "launch"
sleep 10
adb shell pidof $PKG >/dev/null || fail "app is not running after launch (crashed?)"
# A slow emulator sometimes shows Android's own "System UI isn't responding" box
# over the app; answer Wait and look again.
for try in 1 2 3 4 5 6; do
  screen "first launch (hub)"
  grep -q 'text="Transfer"' /tmp/ui.xml && break
  grep -q "isn't responding" /tmp/ui.xml && { tap "Wait" || adb shell input keyevent 4; }
  sleep 5
done
shot 01-hub
for t in Transfer Remote Grab; do grep -q "text=\"$t\"" /tmp/ui.xml || fail "hub is missing $t"; done

# Open the radar and wait for the PC to appear on it.
tap_desc "Find devices" || fail "no radar button"
wait_for "Test PC" 40 || { screen "radar, nothing found"; fail "the PC never showed up on the radar"; }
sleep 2
screen "radar"
shot 02-radar
tap "Test PC" || fail "can't tap the PC on the radar"
sleep 6
screen "after tapping the PC"
shot 03-words
grep -q "Do these words match" /tmp/ui.xml || fail "pairing words not shown"
tap "They match" || fail "no They match button"
sleep 5
grep -q "Paired with" /tmp/pc.log || { cat /tmp/pc.log; fail "PC side did not pair"; }
screen "after confirming"
grep -q "Connected to Test PC" /tmp/ui.xml || fail "hub doesn't show the PC as connected"
shot 04-connected
echo "PAIRED OK (tapped on the radar, no address typed)"
cat /tmp/pc.log

tap "Transfer" || fail "no Transfer tile"
sleep 2
screen "transfer"
grep -q "Send to Test PC" /tmp/ui.xml || fail "Send card not shown after pairing"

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
tap "Test PC" || fail "PC not offered in the share dialog"
for i in $(seq 1 20); do [ -f "/tmp/pc-inbox/Lecture 7 – Thermodynamics.pdf" ] && grep -q "Saved" /tmp/pc.log && break; sleep 1; done
screen "after sharing"
BACK=$(sha256sum "/tmp/pc-inbox/Lecture 7 – Thermodynamics.pdf" 2>/dev/null | cut -c1-64)
[ "$BACK" = "$LOCAL" ] || { cat /tmp/pc.log; fail "phone → PC file missing or different"; }
echo "SENT OK: phone → PC through Share → Beam, identical"

# ---------------------------------------------------------------- Grab on the phone
adb shell input keyevent 4   # Back to the hub
sleep 2
screen "before grab"
for try in 1 2 3 4 5; do
  tap "Grab" || tap_desc "Grab" || fail "no Grab tile"
  sleep 2
  screen "grab"
  grep -q 'text="Paste"' /tmp/ui.xml && break
done
grep -q 'text="Paste"' /tmp/ui.xml || fail "Grab didn't open"
shot 05-grab
tap_class android.widget.EditText || fail "no link field on the Grab tab"
type_link "http://10.0.2.2:8799/clip.mp4" || fail "couldn't type the link"
adb shell input keyevent 66
wait_for "Grab it" 90 || { screen "no preview"; fail "Grab preview didn't appear"; }
screen "grab preview"
tap "Grab it" || fail "no Grab it button"
wait_for "Saved to your Gallery" 90 || { screen "grab stuck"; fail "phone grab didn't finish"; }
screen "grab done"
SIZE=$(adb shell "stat -c %s /sdcard/Movies/Beam/clip*" | tr -d '\r' | head -1)
[ "$SIZE" = "2500000" ] || { adb shell ls -l /sdcard/Movies/Beam/; fail "grabbed video not in Movies/Beam (size '$SIZE')"; }
echo "GRAB ON PHONE OK: 2.5 MB video saved to the Gallery"

# ------------------------------------------- Download on: Laptop (the CLI grabs it)
wait_for "Grab another" 10 || fail "no Grab another"
tap "Grab another" || fail "no Grab another"
sleep 1
swipe_down; swipe_down   # back to the top of the Grab tab
sleep 1
adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1; adb pull /sdcard/ui.xml /tmp/ui.xml >/dev/null 2>&1
screen "grab again"
tap "Laptop" || fail "no Laptop switch"
sleep 1
tap_class android.widget.EditText || fail "no link field"
type_link "http://127.0.0.1:8799/clip2.mp4" || fail "couldn't type the link"   # the laptop's own address for the site
adb shell input keyevent 66
wait_for "Grab on " 90 || { screen "no laptop preview"; fail "laptop grab preview didn't appear"; }
screen "laptop preview"
tap_prefix "Grab on " || fail "no Grab on laptop button"
wait_for "Saved to your Gallery" 90 || { screen "laptop grab stuck"; cat /tmp/pc.log; fail "laptop grab didn't finish"; }
screen "laptop grab done"
SIZE=$(adb shell "stat -c %s /sdcard/Movies/Beam/clip2*" | tr -d '\r' | head -1)
[ "$SIZE" = "1800000" ] || { adb shell ls -l /sdcard/Movies/Beam/; tr '\r' '\n' < /tmp/pc.log | tail -20; fail "video from the laptop not in Movies/Beam (size '$SIZE')"; }
grep -q "Grabbed .*clip2" /tmp/pc.log || { cat /tmp/pc.log; fail "the PC side didn't report the grab"; }
echo "GRAB ON LAPTOP OK: the laptop grabbed it and Beamed it to the Gallery"

# ---------------------------------------------------------------- Remote control
adb shell input keyevent 4
sleep 2
screen "hub again"
tap "Remote" || fail "no Remote tile"
wait_for 'text="Connected"' 30 || { screen "remote not connected"; cat /tmp/pc.log; fail "remote didn't connect"; }
grep -q "is controlling this computer" /tmp/pc.log || { cat /tmp/pc.log; fail "PC didn't report being controlled"; }
# The Screen tab opens first: the PC's (test) screen should be showing.
wait_for 'content-desc="Screen of Test PC' 30 || { screen "no screen picture"; cat /tmp/pc.log; fail "the PC screen never showed"; }
grep -q "is watching this screen" /tmp/pc.log || { cat /tmp/pc.log; fail "PC didn't report being watched"; }
screen "screen"
shot 06-screen
tap_desc "Screen of Test PC" || fail "can't tap the screen"
sleep 2
grep -q "remote: MoveTo" /tmp/pc.log || { cat /tmp/pc.log; fail "tapping the screen didn't point the PC's mouse"; }
echo "SCREEN OK: the PC's screen shows on the phone, and tapping it clicks there"
tap_desc "Mouse tab" || fail "no Mouse tab"
sleep 2
grep -q "stopped watching this screen" /tmp/pc.log || echo "(PC still sees a watcher; it times out)"
screen "touchpad"
shot 07-touchpad
tap_desc "Touchpad" || fail "no touchpad"
read X Y L T R B < /tmp/xy
adb shell input swipe $((L + 40)) $((T + 60)) $((R - 40)) $((B - 80)) 500
sleep 1
tap "Left" || fail "no Left button"
sleep 1
tap_desc "Media tab" || fail "no Media tab"
sleep 1
screen "media"
shot 08-media
tap_desc "Play or pause" || fail "no play/pause"
sleep 2
tr '\r' '\n' < /tmp/pc.log | grep "remote:" | tail -8
grep -q "remote: Move" /tmp/pc.log || fail "touchpad moves didn't reach the PC"
grep -q "remote: Button { button: Left, press: Click }" /tmp/pc.log || fail "click didn't reach the PC"
grep -q "remote: Key { key: PlayPause" /tmp/pc.log || fail "play/pause didn't reach the PC"
echo "REMOTE OK: touchpad, click and media keys reached the PC"

# ---------------------------------------------------------------- Clipboard
adb shell input keyevent 4
sleep 1
# Phone → PC: text shared to Beam goes to the PC's clipboard.
adb shell am start -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT "'Beam clip test 42'" -n $PKG/.MainActivity
for i in $(seq 1 15); do grep -q 'Clipboard from .*Beam clip test 42' /tmp/pc.log && break; sleep 1; done
grep -q 'Clipboard from .*Beam clip test 42' /tmp/pc.log || { cat /tmp/pc.log; fail "phone → PC clipboard didn't arrive"; }
# PC → phone.
$BEAM --home /tmp/pc clip 127.0.0.1:47820 "From the PC 7" || fail "beam clip failed"
sleep 3
wait_for "From the PC 7" 12 || { screen "hub with clipboard"; fail "PC → phone clipboard not shown"; }
screen "hub with clipboard"
shot 09-clipboard
echo "CLIPBOARD OK: both ways"

# ---------------------------------------------------------------- WhatsApp Status saver
STATUS=/sdcard/Android/media/com.whatsapp/WhatsApp/Media/.Statuses
adb shell mkdir -p "$STATUS"
adb push .github/testdata/status.jpg "$STATUS/IMG-20261227-WA0001.jpg" >/dev/null
adb push .github/testdata/status.mp4 "$STATUS/VID-20261227-WA0002.mp4" >/dev/null
adb shell touch "$STATUS/.nomedia"
adb shell am start -n $PKG/.MainActivity >/dev/null   # back to Beam's home screen
sleep 2
screen "hub for status"
swipe_down; swipe_down
wait_for 'text="Status"' 10 || fail "no Status tile"
tap "Status" || fail "can't tap Status"
wait_for "Allow access" 10 || fail "Status intro not shown"
shot 10-status-intro
tap "Allow access" || fail "no Allow access button"
# Android's folder picker: "Use this folder", then "Allow".
sleep 4
for try in 1 2 3 4 5 6; do
  screen "folder picker"
  tap_ci "Use this folder" && break
  sleep 2
done
sleep 2
screen "allow dialog"
tap_ci "Allow" || fail "no Allow in the folder permission dialog"
wait_for 'Photo status IMG-20261227-WA0001.jpg' 20 || { screen "no statuses"; fail "statuses not listed"; }
grep -q 'Video status VID-20261227-WA0002.mp4' /tmp/ui.xml || fail "video status not listed"
grep -q '\.nomedia' /tmp/ui.xml && fail ".nomedia shown as a status"
sleep 2
shot 11-status-grid
echo "STATUS OK: WhatsApp statuses listed after one-time folder access"
tap_desc "Photo status IMG-20261227-WA0001.jpg" || fail "can't open the status"
sleep 2
screen "status viewer"
shot 12-status-viewer
tap_desc "Save" || fail "no Save"
sleep 3
SIZE=$(adb shell "stat -c %s '/sdcard/Pictures/Beam Status/IMG-20261227-WA0001.jpg'" | tr -d '\r')
[ "$SIZE" = "$(stat -c %s .github/testdata/status.jpg)" ] || { adb shell ls -l "/sdcard/Pictures/Beam Status/"; fail "saved status not in Pictures/Beam Status (size '$SIZE')"; }
echo "STATUS SAVED OK: copied into Pictures/Beam Status"
tap_desc "To Test" || fail "no send-to-PC button in the viewer"
for i in $(seq 1 15); do grep -q "IMG-20261227-WA0001.jpg" /tmp/pc.log && break; sleep 1; done
grep -q "IMG-20261227-WA0001.jpg" /tmp/pc.log || { cat /tmp/pc.log; fail "status didn't reach the PC"; }
cmp /tmp/pc-inbox/IMG-20261227-WA0001.jpg .github/testdata/status.jpg || fail "status on the PC differs"
echo "STATUS TO PC OK: identical"

adb shell pidof $PKG >/dev/null || fail "app died"
dump_shots
echo "SMOKE TEST PASSED"
