#!/usr/bin/env bash
# These build dependencies come exclusively from Ubuntu. A broken unrelated
# vendor index on a hosted runner must not block acquisition or signature checks.
set -euo pipefail
if (( $# > 1 )) || [[ $# == 1 && $1 != fish ]]; then exit 2; fi
sources=/etc/apt/sources.list.d/ubuntu.sources
test -s "$sources"
apt=(sudo apt-get -o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=- -o Acquire::Retries=3)
"${apt[@]}" update --error-on=any
"${apt[@]}" install -y --no-install-recommends libevent-dev libncurses-dev bison pkg-config "$@"
