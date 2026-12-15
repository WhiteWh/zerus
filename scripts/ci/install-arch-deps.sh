#!/usr/bin/env bash
# Only for the disposable Arch packaging containers, after checkout.
set -euo pipefail
export LC_ALL=C
log=$(mktemp)
trap 'rm -f -- "$log"' EXIT
for delay in 3 10 0; do
    if pacman -Syu --noconfirm --needed "$@" >"$log" 2>&1; then
        cat "$log"
        exit 0
    else
        status=$?
    fi
    cat "$log" >&2
    # Require pacman's exact pre-commit retrieval failure. Signature, package,
    # lock and scriptlet errors must never start another transaction.
    if [[ $status != 1 || $delay == 0 ]] || ! awk '
        /^error: failed retrieving file / { transfer=1; next }
        $0 == "error: failed to commit transaction (failed to retrieve some files)" { aborted=1; next }
        $0 == "Errors occurred, no packages were upgraded." { unchanged=1 }
        /^error:/ { other=1 }
        END { exit !(transfer && aborted && unchanged && !other) }
    ' "$log"; then
        exit "$status"
    fi
    echo "Arch mirror download failed before installation. Retrying in $delay seconds." >&2
    sleep "$delay"
done
