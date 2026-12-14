#!/bin/bash
# Runs inside a container: starts /app.AppImage without network and checks that it really works.
set -u
seconds=30
export LANG=C LC_ALL=C HOME=/tmp/home XDG_RUNTIME_DIR=/tmp/run DISPLAY=:99
mkdir -p "$HOME" "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"
Xvfb :99 -screen 0 1280x900x24 > /tmp/xvfb.log 2>&1 &
sleep 2
APPIMAGE_EXTRACT_AND_RUN=1 WAZZUP_LAUNCH_DEBUG=1 dbus-run-session -- /app.AppImage > /tmp/app.log 2>&1 &
app=$!

problems=()
for _ in $(seq "$seconds"); do
    sleep 1
    kill -0 "$app" 2>/dev/null || break
done
if ! kill -0 "$app" 2>/dev/null; then
    wait "$app"
    problems+=("exited early with status $?")
else
    xwininfo -root -tree | grep -q '"wazzup"' || problems+=("no window")
    children="$(cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\0' '\n' | grep -c '^--type=')"
    [ "$children" -ge 3 ] || problems+=("only $children Chromium processes")
fi
grep -qE "version .* not found|cannot open shared object|:FATAL:" /tmp/app.log && problems+=("library or engine errors in the log")

grep "wazzup launcher:" /tmp/app.log
if [ "${#problems[@]}" -gt 0 ]; then
    printf 'FAILED: %s\n' "${problems[@]}"
    tail -n 40 /tmp/app.log
    exit 1
fi
echo "passed: window open, $children Chromium processes"
