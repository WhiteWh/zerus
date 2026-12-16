#!/usr/bin/env bash
# Shared across the user's local release checkouts. A configured heavy
# wrapper takes precedence. The sandbox never receives this directory.
set -euo pipefail
slot="/run/user/$(id -u)"
[[ -d "$slot" && -O "$slot" && ! -L "$slot" ]]
umask 077
exec /usr/bin/flock -w 1740 "$slot/zerus-local-ci.lock" "$@"
