#!/usr/bin/env bash
# Disposable Windows runner only. The tests use private pipes and registry keys.
set -euo pipefail
cd "$(dirname "$0")/../.."
export RUSTUP_TOOLCHAIN=1.100.1
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/client-native}"
on_exit() {
    status=$?
    if [ "$status" -ne 0 ]; then
        python scripts/ci/windows-shell-loader.py --target "$CARGO_TARGET_DIR" \
            --output artifacts/windows-shell-loader || true
    fi
    exit "$status"
}
trap on_exit EXIT
native_status=0
# The real checking thread must stop before slow exit work on Windows too.
cargo test --locked --manifest-path client/src-tauri/Cargo.toml --test watchdog_exit -j 4 || native_status=1
python scripts/ci/windows-desktop-registration-tests.py || native_status=1
cargo test --locked --manifest-path crates/presence-sampler/Cargo.toml || native_status=1
# The service/relay binary and native tests come from this exact checkout.
cargo build --locked --bin hgs
cargo test --locked desktop::ui_authority || native_status=1
cargo test --locked host::token::private_creation || native_status=1
cargo test --locked desktop::transport || native_status=1
cargo test --locked desktop::background::tests || native_status=1
cargo test --locked desktop::revoke || native_status=1
# Original native impostor -> Unknown -> no notification launch capability.
bash scripts/ci/windows-frontend-adversary.sh actor || native_status=1
cargo test --locked desktop::windows_registration_policy::hold || native_status=1
cargo test --locked desktop::windows_registration::native::mode::tests || native_status=1
# The debug-only held pause seam (its release absence is checked on the package).
cargo test --locked desktop::windows_registration::native::mode::held_pause || native_status=1
# The Windows shell runs selected tests. Keep the restart and editor exit
# paths here so a Linux-only test run cannot stand in for native file handles.
cargo test --locked --manifest-path client/src-tauri/Cargo.toml --lib -- \
    desktop_service::mode_transition::refresh:: desktop_service::mode_transition::setup:: \
    desktop_service::task_message platform::windows::restart:: exit_flush:: \
    task_editor::tests::restart:: --test-threads=1 || native_status=1
for selected in actions::local_read_capture:: actions::read_barrier:: desktop_service::termination_outcome::image:: desktop_service::cache::tests desktop_service::frontend::tests::cache_ windows_shell::tests instance::tests platform::windows::startup::tests platform::windows::drawing::tests cli::tests lifecycle::tests window_layer::tests; do
    cargo test --locked --manifest-path client/src-tauri/Cargo.toml --lib "$selected" || native_status=1
done
bash scripts/ci/windows-frontend-adversary.sh frontend || native_status=1
bash scripts/ci/windows-frontend-adversary.sh frontend-replay || native_status=1
cargo test --locked --manifest-path client/src-tauri/Cargo.toml --lib --no-run --message-format=json > "$CARGO_TARGET_DIR/windows-native-tests.jsonl"
export HGS_TEST_BIN
HGS_TEST_BIN=$(cygpath -w "$CARGO_TARGET_DIR/debug/hgs.exe")
export HGS_WINDOWS_FRONTEND_FIXTURE
HGS_WINDOWS_FRONTEND_FIXTURE=$(python - "$CARGO_TARGET_DIR/windows-native-tests.jsonl" <<'PYTHON'
import json, sys
from pathlib import Path
executables = []
for line in Path(sys.argv[1]).read_text(encoding='utf-8').splitlines():
    value = json.loads(line)
    if value.get('reason') == 'compiler-artifact' and value['target']['name'] == 'zerus_client_lib' and value['profile']['test'] and value.get('executable'):
        executables.append(value['executable'])
if len(executables) != 1:
    raise SystemExit('one exact native frontend test executable required')
print(executables[0])
PYTHON
)
npm --prefix client ci --ignore-scripts --no-audit --no-fund
(cd client && npm run tauri -- build --debug --no-bundle)
cargo build --locked --bin hgs
mkdir -p artifacts/zerus-next-windows-shell
cp "$CARGO_TARGET_DIR/debug/zerus-client.exe" "$CARGO_TARGET_DIR/debug/hgs.exe" artifacts/zerus-next-windows-shell/
# Keep exact native fixture bytes/drivers for the same private real-PC checks.
cp "$HGS_WINDOWS_FRONTEND_FIXTURE" artifacts/zerus-next-windows-shell/windows-frontend-tests.exe
# Reuse the already-built core test, but obtain its exact path from this Cargo
# invocation. Cargo's build layout is not necessarily debug/deps.
cargo test --locked --manifest-path client/core/Cargo.toml --lib --no-run --message-format=json > "$CARGO_TARGET_DIR/windows-core-tests.jsonl"
python - "$CARGO_TARGET_DIR" "$CARGO_TARGET_DIR/windows-core-tests.jsonl" <<'PYTHON'
from pathlib import Path
import json, shutil, sys
target = Path(sys.argv[1]).resolve()
with Path(sys.argv[2]).open('rb') as stream:
    raw = stream.read((4 << 20) + 1)
if len(raw) > 4 << 20:
    raise SystemExit('core test compiler metadata exceeds its bound')
images = []
for line in raw.splitlines():
    value = json.loads(line)
    if (value.get('reason') == 'compiler-artifact'
            and value.get('target', {}).get('name') == 'zerus_client_core'
            and value['target'].get('kind') == ['lib']
            and value.get('profile', {}).get('test') is True
            and Path(value['manifest_path']).resolve() == Path('client/core/Cargo.toml').resolve()
            and Path(value['target']['src_path']).resolve() == Path('client/core/src/lib.rs').resolve()
            and value.get('executable')):
        images.append(Path(value['executable']))
if (len(images) != 1 or images[0].is_symlink() or not images[0].is_file()
        or not images[0].resolve().is_relative_to(target) or images[0].suffix != '.exe'
        or not 0 < images[0].stat().st_size <= 256 << 20):
    raise SystemExit('one bounded exact core test executable required')
shutil.copyfile(images[0], 'artifacts/zerus-next-windows-shell/windows-core-tests.exe')
PYTHON
mkdir -p artifacts/zerus-next-windows-shell/native-tests
cp tests/windows_frontend_auth.py tests/test_desktop.py tests/helper_custody.py artifacts/zerus-next-windows-shell/native-tests/
python - <<'PYTHON'
from pathlib import Path
import shutil
import sys
sys.path.insert(0, 'tests')
import test_desktop

# Retain the same schema inputs read by test_desktop at import time.
sources = []
test_desktop.current_store_schema(sources)
for path in sources:
    output = Path('artifacts/zerus-next-windows-shell') / path.relative_to(Path.cwd())
    output.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(path, output)
PYTHON
(cd artifacts/zerus-next-windows-shell/native-tests && python -IB -c 'import sys; sys.path.insert(0, "."); import windows_frontend_auth')
# Run independent runtime suites after preserving exact compiled bytes.
# Any failure remains the shell step's exit status and the job stays failed.
HGS_DESKTOP_REGISTRATION_TRACE=1 python tests/test_windows_desktop_registration.py --hgs "$CARGO_TARGET_DIR/debug/hgs.exe" || native_status=1
python tests/test_windows_notification_registration.py --hgs "$CARGO_TARGET_DIR/debug/hgs.exe" || native_status=1
python -m unittest discover -s tests -p windows_frontend_auth.py -v || native_status=1
exit "$native_status"
