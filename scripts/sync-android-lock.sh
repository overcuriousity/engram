#!/bin/sh
# Rebuild android/native/Cargo.lock from the root's, so the phone resolves every crate at the
# version the server is tested with. Run after the root lock changes; the release runs it too.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
cp "$here/Cargo.lock" "$here/android/native/Cargo.lock"
# Cargo keeps every entry that still applies, drops the rest and adds the library's own.
(cd "$here/android/native" && cargo metadata --format-version 1 > /dev/null)
(cd "$here/android/native" && cargo metadata --locked --format-version 1 > /dev/null)
echo "sync-android-lock: ok"
