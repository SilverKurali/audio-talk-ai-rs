#!/usr/bin/env bash
# Exercise the real compositor without access to the user's session or devices.
set -euo pipefail
cd "$(dirname "$0")/.."
uuid=koe@silverkurali.org
exec timeout -k 3s 35s bwrap --die-with-parent --unshare-pid --unshare-net --new-session \
    --ro-bind /usr /usr --ro-bind /etc /etc --symlink usr/bin /bin --symlink usr/lib64 /lib64 \
    --symlink usr/lib /lib --proc /proc --dev /dev --tmpfs /run --tmpfs /tmp \
    --tmpfs /usr/share/gnome-shell/extensions \
    --ro-bind "$PWD/packaging/gnome-extension/$uuid" "/tmp/home/data/gnome-shell/extensions/$uuid" \
    --ro-bind "$PWD/tests/shellProbe.js" /tmp/home/data/gnome-shell/extensions/probe@localhost/extension.js \
    --clearenv --setenv PATH /usr/bin --setenv LANG C.UTF-8 \
    --setenv HOME /tmp/home --setenv XDG_DATA_HOME /tmp/home/data \
    --setenv XDG_RUNTIME_DIR /run/koe --setenv XDG_SESSION_TYPE wayland \
    --setenv GSETTINGS_BACKEND keyfile --setenv LIBGL_ALWAYS_SOFTWARE 1 \
    --setenv GIO_USE_VFS local --setenv NO_AT_BRIDGE 1 \
    --chdir /tmp/home -- bash -seu <<'SANDBOX'
mkdir -m700 "$XDG_RUNTIME_DIR"
cat >data/gnome-shell/extensions/probe@localhost/metadata.json <<'JSON'
{"uuid":"probe@localhost","name":"Probe","description":"Koe test","shell-version":["50","51"]}
JSON
gsettings set org.gnome.shell enabled-extensions "['koe@silverkurali.org','probe@localhost']"
gsettings set org.gnome.shell welcome-dialog-last-shown-version "'99'"
gsettings set org.gnome.desktop.a11y.interface reduced-motion no-preference

# No activation of portals or an installed Koe service.
cat >bus.conf <<'XML'
<busconfig>
  <type>session</type><listen>unix:tmpdir=/run/koe</listen><auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/>
  </policy>
</busconfig>
XML
exec dbus-run-session --config-file="$HOME/bus.conf" -- bash -seu <<'SESSION'
export DBUS_SYSTEM_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS
gnome-shell --headless --wayland --no-x11 --virtual-monitor=1024x768 --force-animations >shell.log 2>&1 &
pid=$!
for _ in {1..200}; do
    if test -s recording || ! kill -0 "$pid" 2>/dev/null; then break; fi
    sleep 0.1
done
kill "$pid" 2>/dev/null || :
rc=0
wait "$pid" || rc=$?
if ((rc)) || ! test -s recording || ! test -s stopped || grep -E 'JS ERROR.*Koe|koe@silverkurali\.org/.*\.js:' shell.log; then
    tail -20 shell.log >&2
    test -s recording || echo 'Missing active recording' >&2
    test -s stopped || echo 'Incomplete Shell cleanup' >&2
    exit 1
fi
echo 'Koe recording, reduced motion, hidden text and logout OK'
SESSION
SANDBOX
