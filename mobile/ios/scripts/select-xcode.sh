#!/usr/bin/env bash
# The simulator check and the signed archive use the same stable toolchain.
# A numerically newer Xcode alias on the runner can point at a release candidate.
set -euo pipefail

export DEVELOPER_DIR=/Applications/Xcode_27.2.app/Contents/Developer
version=$(xcodebuild -version)
sdk=$(xcrun --sdk iphoneos --show-sdk-version)
printf '%s\niOS SDK %s\n' "$version" "$sdk"
if [[ "$version" != $'Xcode 27.2\nBuild version 27B52' || "$sdk" != 27.2 ]]; then
    echo "::error::Expected Xcode 27.2 (27B52) with the iOS 27.2 SDK."
    exit 1
fi
printf 'DEVELOPER_DIR=%s\n' "$DEVELOPER_DIR" >> "$GITHUB_ENV"
