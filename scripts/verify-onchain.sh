#!/usr/bin/env bash
# The fingerprint of a program on chain: the SHA-256 of its code without the trailing zero bytes
# (the account that holds a program is larger than the program and filled with zeros). Compare it
# with what scripts/verifiable-build.sh prints for the public source.
#
#   scripts/verify-onchain.sh <program address> [rpc url]     (default: mainnet-beta)
#
# Runs the Solana CLI from the verifiable-build image, so it needs only Docker.
set -euo pipefail

PROGRAM=${1:?program address}
RPC=${2:-https://api.mainnet-beta.solana.com}
ROOT=$(git rev-parse --show-toplevel)
DOCKER=${DOCKER:-docker}
IMAGE=athanor-verifiable-build:v1
$DOCKER build -q -t "$IMAGE" "$ROOT/verifiable-build" >/dev/null

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
# a throwaway key: the CLI wants one even to read; it signs nothing
$DOCKER run --rm -v "$TMP:/out" "$IMAGE" bash -c "
  set -e
  solana-keygen new --no-bip39-passphrase --silent --force -o /tmp/k.json >/dev/null
  solana program dump -k /tmp/k.json -u '$RPC' '$PROGRAM' /out/p.so >/dev/null
  solana program show -k /tmp/k.json -u '$RPC' '$PROGRAM' | grep -E 'Authority|Last Deployed'
  chown $(id -u):$(id -g) /out/p.so"
echo "$PROGRAM  $(perl -0777 -pe 's/\x00+\z//' "$TMP/p.so" | sha256sum | cut -d' ' -f1)"
