# The verifiable build of Athanor's two programs (`athanor` and `athanor_house`).
#
# The same tools, at the same versions, in the same paths, for everyone: whoever builds the public
# source in this image gets, byte for byte, the programs deployed on chain. Every download below is
# pinned by version and checked against its SHA-256, and the base image is pinned by digest.
#
#   scripts/verifiable-build.sh   builds a commit here and prints each program's fingerprint
#   scripts/verify-onchain.sh     compares a fingerprint with the program on chain

FROM ubuntu:24.04@sha256:2198e4c65076e9cb0b3d695219df667c0e3b0072da64ca3c2648aca17dcecaf5

ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8 TZ=UTC \
    RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo HOME=/root \
    PATH=/opt/cargo/bin:/opt/solana/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl bzip2 build-essential pkg-config libssl-dev libudev-dev git \
 && rm -rf /var/lib/apt/lists/*

# Rust for the host side of the build (cargo itself, build scripts). The programs are compiled by
# the Solana platform tools below, not by this compiler.
ARG RUST=1.98.1
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain ${RUST} --no-modify-path

# The Solana tools (Agave): cargo-build-sbf and the CLI.
ARG AGAVE=4.1.2
ARG AGAVE_SHA256=5991d027a686eb419a709a479178b33eb83501e8a2bfbf599a81a286bfcbf770
RUN curl -sSfL -o /tmp/agave.tar.bz2 https://github.com/anza-xyz/agave/releases/download/v${AGAVE}/solana-release-x86_64-unknown-linux-gnu.tar.bz2 \
 && echo "${AGAVE_SHA256}  /tmp/agave.tar.bz2" | sha256sum -c - \
 && tar -xjf /tmp/agave.tar.bz2 -C /opt && mv /opt/solana-release /opt/solana && rm /tmp/agave.tar.bz2

# The platform tools that compile the programs (rustc and LLVM for Solana).
ARG TOOLS=v1.54
ARG TOOLS_SHA256=fcc41631c7f77561bf5412218bf297501dccf0305ea280f338f0ace2aab9f31e
RUN curl -sSfL -o /tmp/pt.tar.bz2 https://github.com/anza-xyz/platform-tools/releases/download/${TOOLS}/platform-tools-linux-x86_64.tar.bz2 \
 && echo "${TOOLS_SHA256}  /tmp/pt.tar.bz2" | sha256sum -c - \
 && mkdir -p /root/.cache/solana/${TOOLS}/platform-tools \
 && tar -xjf /tmp/pt.tar.bz2 -C /root/.cache/solana/${TOOLS}/platform-tools && rm /tmp/pt.tar.bz2 \
 && cargo-build-sbf --install-only --tools-version ${TOOLS}

WORKDIR /build
