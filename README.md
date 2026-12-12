# Athanor programs

The source of the two Solana programs behind [Athanor](https://athanor.network):

- **`athanor`**: the INGOT curve in USDC, the vault, the lots, the referral codes and the Forge.
- **`athanor_house`**: the house fees and the 1,000 Athanor tokens (ATHR) that receive them.

How Athanor works is described in the [litepaper](https://athanor.network/litepaper/).

What every instruction can and cannot do: [`INSTRUCTIONS.md`](INSTRUCTIONS.md).

## Deployed on Solana mainnet

| Program | Address | Upgrade authority |
|---|---|---|
| `athanor` | `3Rh4mTiG9ihVsy9tFjGPqh4wNrJ2QTjQ8hXwM8qmuCT9` | none |
| `athanor_house` | `wyuGAnM4uLh8TcXU2tMPmmZkBKSJJGGPkzXvge8Ffvs` | none |

The upgrade authority of both programs is burned: the code on chain can never change.

## Verify that the programs on chain are this source

The build runs in a pinned image (`verifiable-build/Dockerfile`), so anyone gets the same bytes. It needs only Docker.

```bash
# the fingerprints of the programs built from the tagged release
scripts/verifiable-build.sh mainnet-v1 --mainnet

# the fingerprint of each program on chain
scripts/verify-onchain.sh 3Rh4mTiG9ihVsy9tFjGPqh4wNrJ2QTjQ8hXwM8qmuCT9
scripts/verify-onchain.sh wyuGAnM4uLh8TcXU2tMPmmZkBKSJJGGPkzXvge8Ffvs
```

The two must match:

| Program | Fingerprint (SHA-256 without trailing zeros) |
|---|---|
| `athanor` | `db3f21a331a59fa097a1d9de2429d5253f700aa53219b7d7dafc4ca9d92c0d65` |
| `athanor_house` | `ea0e744716ec88151852c8b901f20031786fcaa013c575075758c3665018777b` |

More on the build in [`verifiable-build/README.md`](verifiable-build/README.md).

## License

Business Source License 1.1 ([`LICENSE`](LICENSE)). The source may be read, verified and used to build interfaces and tools that call the deployed Athanor programs. Deploying it, or a work derived from it, as a program is not permitted. On the Change Date it becomes available under GPL-2.0-or-later.
