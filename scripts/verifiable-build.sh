#!/usr/bin/env bash
# Builds Athanor's two programs from a commit of this repository, in the pinned image
# (verifiable-build/Dockerfile), and prints each program's fingerprint: the SHA-256 of the program
# without its trailing zero bytes, the same way scripts/verify-onchain.sh reads the one on chain.
#
#   scripts/verifiable-build.sh [commit] [--mainnet] [--out DIR]
#
# Only what the commit holds is built (git archive): nothing from the working copy. Needs Docker.
set -euo pipefail

ROOT=$(git rev-parse --show-toplevel)
REF=HEAD
FEATURES=""
OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --mainnet) FEATURES="--features mainnet" ;;
    --out) OUT="$2"; shift ;;
    *) REF="$1" ;;
  esac
  shift
done
COMMIT=$(git -C "$ROOT" rev-parse "$REF^{commit}")
DOCKER=${DOCKER:-docker}
IMAGE=athanor-verifiable-build:v1

$DOCKER build -q -t "$IMAGE" "$ROOT/verifiable-build" >/dev/null

SRC=$(mktemp -d)
trap '$DOCKER run --rm -v "$SRC:/build" "$IMAGE" rm -rf /build/target >/dev/null 2>&1 || true; rm -rf "$SRC"' EXIT
git -C "$ROOT" archive "$COMMIT" | tar -x -C "$SRC"

# the same path (/build) and the same tools for everyone; --locked: exactly the Cargo.lock of the commit
$DOCKER run --rm -v "$SRC:/build" "$IMAGE" bash -c "
  set -e
  for p in athanor athanor_house; do
    cargo-build-sbf --manifest-path programs/\$p/Cargo.toml --arch v3 --tools-version v1.54 $FEATURES -- --locked >/dev/null 2>&1 \
      || cargo-build-sbf --manifest-path programs/\$p/Cargo.toml --arch v3 --tools-version v1.54 $FEATURES -- --locked
  done
  chown -R $(id -u):$(id -g) /build/target"

fingerprint() { perl -0777 -pe 's/\x00+\z//' "$1" | sha256sum | cut -d' ' -f1; }
echo "commit $COMMIT${FEATURES:+ ($FEATURES)}"
for p in athanor athanor_house; do
  echo "$p  $(fingerprint "$SRC/target/deploy/$p.so")  $(stat -c %s "$SRC/target/deploy/$p.so") bytes"
  if [ -n "$OUT" ]; then mkdir -p "$OUT" && cp "$SRC/target/deploy/$p.so" "$OUT/"; fi
done
