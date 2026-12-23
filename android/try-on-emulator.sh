#!/bin/sh
# Puts the package on the phone adb has (an emulator, in the workflow), starts it, taps
# the middle of the screen twice, puts the app away and brings it back, keeping a picture of the
# screen after each and what it logged. Never fails: the pictures and the log say how
# it went.
#
#     android/try-on-emulator.sh <package.apk> <its name, as dev.neo.gallery>
apk=$1
name=$2
mkdir -p tried
adb install "$apk" || exit 0
adb logcat -c
adb logcat >tried/log.txt 2>&1 &
logging=$!
adb shell am start -n "$name/android.app.NativeActivity"
sleep 30
timeout 40 adb exec-out screencap -p >tried/1-started.png 2>/dev/null
# The middle of the screen.
size=$(adb shell wm size | sed -n 's/.*: *\([0-9]*x[0-9]*\).*/\1/p' | tail -n 1)
x=$(( ${size%x*} / 2 ))
y=$(( ${size#*x} / 2 ))
echo "screen $size, tapping at $x,$y"
adb shell input tap "$x" "$y"
sleep 3
adb shell input tap "$x" "$y"
sleep 5
timeout 40 adb exec-out screencap -p >tried/2-tapped.png 2>/dev/null
adb shell input keyevent KEYCODE_HOME
sleep 5
adb shell am start -n "$name/android.app.NativeActivity"
sleep 10
timeout 40 adb exec-out screencap -p >tried/3-brought-back.png 2>/dev/null
timeout 20 adb shell pidof "$name" >tried/alive.txt 2>&1 || echo "not running" >tried/alive.txt
kill "$logging" 2>/dev/null
echo "--- still running?"
cat tried/alive.txt
echo "--- what it said"
grep -E " neo *:|FATAL|dlopen failed|Abort message|panicked" tried/log.txt | tail -n 80
exit 0
