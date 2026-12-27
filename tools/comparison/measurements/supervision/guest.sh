#!/bin/sh
set -eu
test -x /checks/compare
if [ "$1" != systemd ]; then
    /checks/compare "$1"
    exit 0
fi
set -C
cat >/etc/systemd/system/trial.service <<EOF
[Unit]
DefaultDependencies=no
Wants=dbus.socket
After=dbus.socket
SuccessAction=exit
FailureAction=exit
[Service]
Type=oneshot
ExecStart=/checks/compare systemd
StandardOutput=file:/run/result
StandardError=file:/run/errors
EOF
export container=smolvm
timeout -k 1 10 unshare -mpf --mount-proc /lib/systemd/systemd --unit=trial.service --log-target=console --show-status=no >&2
cat /run/errors >&2
test -s /run/result
cat /run/result
