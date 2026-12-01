# Lido Lend Pass 2 — fork tests

Standalone Foundry project for the Pass 2 fork tests. Written 30 Nov 2026
(static prep); **never run on the VM** — fork tests fail through the VM egress
proxy. Run in the shiny-spork Codespace after 07:00 WIB 1 Dec (quota reset),
per `../RUNBOOK.md`.

## Layout

- `test/LidoLendCore.t.sol` — fresh-deployment tests on a local EVM, no RPC:
  T1 (settle authz), T1b (illiquid-exit delta), T2 (hook reentrancy), T2b
  (flash loan unhooked + repayment-enforced), T3 (healthy settle under the
  solvent-only mock) + T3 control, T4 (createMarket), T5a (zero-price
  liquidation), T10 (sharesMath donation), T11 (DOMAIN_SEPARATOR + sig auth).
- `test/LidoLendFork.t.sol` — live-mainnet-fork tests (needs `RPC_URL`):
  live wiring, T9 (IRM rate sweep), T5b (live oracle), T6 (router access),
  T7 (breaker roles), T8 (factory validation gap), T11 (live separator +
  sig auth), T1b/T3b conditional (needs live borrows; otherwise logs the
  deferral — the production-controller settle proof then runs through the
  repo's own fork fixture, see RUNBOOK.md).

## Setup (Codespace — see RUNBOOK.md for exact commands)

```bash
mkdir -p lib && cd lib
git clone --depth 1 https://github.com/lidofinance/lend.git
git clone --depth 1 https://github.com/foundry-rs/forge-std.git
cd ..
forge build
forge test                                  # local tests (no RPC)
forge test --match-path test/LidoLendFork.t.sol --fork-url "$RPC_URL"
```

Notes:
- `lend/src/` has no external imports (only relative paths), so the
  `@lido-lend/` remapping to `lib/lend/src/` is sufficient. `lend/lib/`
  (forge-std) is NOT needed — the project vendors its own forge-std.
- The core implementation locks itself (`isInitialized = true` in the
  constructor), so `LidoLendCoreTest` deploys through the minimal EIP-1967
  `LidoProxy` in the test file, calling `initialize()` atomically.
- Live addresses in `LidoLendFork.t.sol` were verified 30 Nov 2026
  (ETH block 26527746). If the deployment moved since, re-verify with
  `cast call` first and update the constants.
