#!/bin/sh
# Install the debug APK on a running emulator, start it, and see that it stays up
# and shows the sign-in screen: the Rust core has been loaded by then.
#   scripts/android-smoke.sh APK SCREENSHOT
set -eu
app=io.github.callamgraham.imago
adb install -r "$1"
adb logcat -c
adb shell am start -W -n "$app/.MainActivity"
shown=
for _ in 1 2 3 4 5 6 7 8 9 10; do
    sleep 3
    if adb shell uiautomator dump /sdcard/window.xml >/dev/null 2>&1 &&
        adb shell cat /sdcard/window.xml | grep -q 'Sign in'; then
        shown=yes
        break
    fi
done
adb exec-out screencap -p >"$2"
if [ -z "$shown" ] || ! adb shell pidof "$app"; then
    adb logcat -d | grep -E 'AndroidRuntime|imago|JNA|UnsatisfiedLink' | tail -80
    echo "The app did not show its sign-in screen"
    exit 1
fi
