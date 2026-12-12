# Verifiable build

The programs on chain are compiled code. This folder lets anyone check that they are exactly the
public source in this repository, byte for byte. It does not depend on trusting us.

## What you need

Docker, git and this repository. All the tools come from the image in this folder. Each one is pinned
by version and checked against its SHA-256 when the image is built:

| Tool | Version |
| --- | --- |
| Base image | `ubuntu:24.04`, pinned by digest |
| Rust, for the host side of the build | 1.98.1 |
| Solana tools (Agave): `cargo-build-sbf` and the CLI | 4.1.2 |
| Platform tools, which compile the programs | v1.54 |

The programs are built for SBPF v3 (`--arch v3`), the format the network accepts for new programs, with exactly the dependencies in `Cargo.lock`
(`--locked`).

## Check a program

1. Build the commit that was deployed. Add `--mainnet` for the mainnet build: it pins the official
   USDC mint and the house's addresses into the program.

   ```bash
   scripts/verifiable-build.sh <commit> --mainnet
   ```

   It prints each program's fingerprint: the SHA-256 of the program without its trailing zero bytes.

2. Read the program on chain.

   ```bash
   scripts/verify-onchain.sh <program address>
   ```

   It prints the same fingerprint for the deployed program, and its upgrade authority.

The program is the published source when the two fingerprints are equal. It can never change when
the authority reads `none`.

Only what the commit holds is built (`git archive`), never a working copy. The build runs in the
same path (`/build`) for everyone, so no local detail changes a byte.
