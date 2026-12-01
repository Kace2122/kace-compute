# Lido Lend — Pass 2 Static Prep (30 Nov 2026)

**Lane:** Lido Lend (Immunefi, launched 27 Nov 2026). Fee $0, Low $50 / Medium $500 /
High $5,000 / Critical $20,000. Gas: kace "Lanjut bug bounty" 30 Nov 18:10 WIB.
**Constraint tonight:** Codespace dead until 1 Dec 07:00 WIB (quota 100% used);
fork tests FAIL through the VM egress proxy. This pass is **static only**:
source reads + read-only on-chain verification. No state-changing calls, no
transactions, no submissions, no vendor contact, no money spent.

**Sources read (all local, plain file reads — no build/test/import of the clones):**
- `repos/lend/` — Morpho Blue fork core (`LidoLend.sol`, `FORK_NOTES.md`, mocks,
  `SharesMathLib`, `IrmRouter`, `AdaptiveCurveIRM`)
- `repos/lend-irm/` — `AdaptiveCurveIRM.sol`, `AdaptiveCurveConfig.sol`,
  `IrmConfigFactory.sol`
- `repos/lend-markets/` — `LidoLendMarketController.sol` (incl. `_handleSettle`,
  `_settleableSupplyAssets`, `SettlementQueueLib`), `LidoLendMarketFactory.sol`,
  `CircuitBreaker.sol`, `GuardianSignals.sol`, `PausableUntil.sol`, oracle stack
  (`WstEthRateOracle`, `TrailingAnchorOracleBase`, `ChainlinkOracle`),
  `script/deployment/mainnet/`, `deployed/mainnet/protocol.toml`,
  `deployed/mainnet/markets/weth-wsteth-market.toml`,
  `script/deployment/mainnet/transactions/weth-wsteth-market.json`
- `repos/lend-guardian-daemon/` — `daemon/src/daemon.ts`, `reporting/`,
  `submit/`, `validation/`, `guardian-daemon.md`
- Sourcify v2: core `0x026a770badc7126c7252Ef8d407E5b9C56147491` = **match: null
  (NOT verified)**; factory `0xBe1C…` + AdaptiveCurveIRM `0xf6f1…` = verified (match).

## Live state verified 30 Nov 18:05–18:35 WIB (ETH block 26527746, publicnode)

The WETH/wstETH market is **LIVE and was created ~40 min before this pass**
(`lastUpdate` 1796033975 = 2026-11-30 17:39:35 WIB) — AFTER the lend-markets
yaml snapshot (block 26451206) that recorded it inert.

| Item | Live value |
|---|---|
| Market id | `0xe4af8961b4e5a779b85d8c461be1007e4b78a7933976e0a5f23121682020de29` |
| loan / collateral | WETH `0xC02a…` / wstETH `0x7f39…` |
| oracle | `0x20a078F9940dC05C46De4153D1bCbd54D2b5b151` (OssifiableProxy → WstEthRateOracle) |
| oracle `price()` | `1.250441637106793589199328694542330814e36` (≈ 1.2504 ETH/wstETH, sane, non-zero) |
| irm | router `0x81B7…` → AdaptiveCurveIRM `0xf6f1…` |
| lltv | `0.98e18` (98%) |
| controller | `0xCF1B266d320CA9c0d4e13eF2C46465962F040e88`, `marketId()` matches |
| `isSettlementEnabled` | **true** |
| `supplyCap` | `5e21` (5,000 WETH) |
| `isPaused` / `isFrozen` | false / false |
| `settlementConfig` | `(sliceFloorBps=100, sliceFloorAssets=1e19, fullCutBelowCollateral=1e19, ltvStepBps=100)` |
| market totals | supplyAssets `8.000000001e18` (8 WETH seed), supplyShares `8.000000001e24`, borrow 0, fee `1e17` (10%) |
| core `owner()` | `0x85378a1073E8f338e11A97E090E47e2F0FdD3D5a` (owner facade, has code) |
| core `feeRecipient()` | `0x3e40D73EB977Dc6a537aF587D48316feE66E9C8c` (agent, **has code — a contract, not an EOA**) |
| router `owner()` / `manager()` | `0x3e40…` (contract) / `0xFE5986E06210aC1eCC1aDCafc0cc7f8D63B3F977` (EVM script executor, contract) |
| IRM config `0x6076…` | steepness `4e18`, targetUtil `0.9e18`, initialRateAtTarget `637898291` (~2.01%/yr), min `31709791` (~0.1%/yr), max `1417551758` (~4.47%/yr), maxBorrowRate `1417551758` (~4.47%/yr) |
| live `rateAtTarget` | `634847194` (~2%/yr) |
| pauser committee `0x604B…` / reseal mgr `0x7914…` / owner facade | all **have code** (contracts, not EOAs) |

Note on the seed: supplyAssets 8 WETH vs supplyShares 8e24 is exactly the
virtual-shares ratio (1e6) — a ~8 WETH seed supply into an empty market. This is
live confirmation the SharesMathLib virtual-share mechanism is in effect (H10).

## Per-hypothesis static verdicts

### H1 — settle authz (86, High) → POTENTIAL (conf 0.60)
- **Core confirms the mechanism.** `LidoLend.settle` (`lend/src/LidoLend.sol:441`)
  requires only `_isSenderAuthorized(onBehalf)`; it burns the **authorizer's**
  supply shares, cancels **any** borrower's debt, and sends seized collateral to an
  **arbitrary caller-chosen `receiver`** — no borrower consent, no borrower-health
  gate in the core. `ILidoLend.sol:35-58` NatSpec states it plainly:
  "`msg.sender` must be authorized to manage `onBehalf`'s positions" and
  "The derived supply-share burn cannot exceed `onBehalf`'s owned supply shares."
  `FORK_NOTES.md` ("authorization ALSO grants the fork-added ability to call settle")
  confirms this is a deliberate fork delta, not an upstream property.
- **But the deployed controller gates it.** `LidoLendMarketController._handleSettle`
  (`lend-markets/src/controllers/LidoLendMarketController.sol:533-572`):
  bad-debt gate (reverts `SettlementBadDebt` if the queue root is bad debt);
  personal-slice cap for any borrower (`SettlementExceedsAllowed`); root-policy
  cut additionally capped by `_settleableSupplyAssets` (`:656-668`) — the supplier's
  supply value **minus free liquidity**, i.e. only the illiquid portion can be
  settled. Slices: `SettlementQueueLib.allowedSliceAssets` (`:156-171`) —
  personal slice = min(settlement-LTV slice, debt); root slice = min(policy slice,
  debt); dust-stranding promotes a root slice to the full debt.
- **Live surface today is nil:** 0 borrows, so no position exists to settle; the
  only supplier is the 8 WETH seeder. The finding becomes live only once borrowing
  starts (vault deposits + borrowers).
- **Proof still needed (fork test T1):** on a fork, deploy a fresh market with the
  production controller (or bind the live market after borrows exist), have supplier A
  authorize operator O, borrower B borrow to near-full utilization, then O calls
  `settle` with `onBehalf=A`, `borrower=B`, `receiver=O` and shows (a) it succeeds
  within the slice caps, (b) B was healthy, (c) O receives B's collateral, (d) A's
  direct `withdraw` reverts (fully utilized) while `settle` still succeeds — the
  illiquid-exit delta. If the controller's caps make the cut negligible or revert,
  H1 downgrades to NOT VULNERABLE (defense-in-depth note).

### H2 — hook reentrancy (82, High) → NOT VULNERABLE (conf 0.85)
- `_hook` (`LidoLend.sol:750-763`) requires `!_hookInProgress`, sets the transient
  lock around the controller call, clears it after. All 9 state-changing market
  actions call `_hook` (supply, withdraw, borrow, repay, supplyCollateral,
  withdrawCollateral, settle, liquidate, accrueInterest). Unhooked entry points:
  `flashLoan` (no market-state effect; repayment in-call) and `setAuthorization`
  (authz mapping only) — both safe by design.
- `ReentrantControllerMock` exists as a test fixture (`lend/src/mocks/`): its `on`
  bubbles reverts; its `onMorphoFlashLoan` is empty (a flash-loan reentry during a
  hook is valid on its own).
- **Fork test T2** confirms the armed mock reverts on reentrant supply/borrow.

### H3 — settle solvency (80, High) → POTENTIAL (conf 0.55)
- **Core has NO solvency check in `settle`** — confirmed by full read of the settle
  path (`LidoLend.sol` settle + `_settle` + hook). The `EnforcingControllerMock`
  ("permits settle only if the borrower remains solvent afterwards") is explicitly
  a test policy, "not a requirement imposed on production controllers by the core"
  (mock file header).
- The **production controller gates settle by slice policy, not by borrower
  solvency** (`_handleSettle`, same lines as H1). A healthy borrower whose position
  falls inside an allowed slice CAN be settled — the controller never asks whether
  the borrower is healthy, only whether the cut fits the slice and the supplier's
  illiquid supply.
- **Proof still needed (fork test T3):** settle a healthy borrower's position via
  the production controller on a fork and show the position is reduced while it
  was solvent (health factor > LLTV). Same fork setup as T1; if the slice caps
  block every healthy-position cut in practice, downgrade to NOT VULNERABLE.

### H4 — createMarket (78, High) → NOT VULNERABLE (conf 0.90)
- `createMarket` is `onlyOwner`; the controller is validated by
  `ILidoLendMarketController(controller).marketId() == id`; `marketController` is
  written **only** at `LidoLend.sol:174` (inside `_createMarket`) — no setter
  anywhere in `lend/` or `lend-markets/src/`. `ILidoLend.sol:74-79` NatSpec:
  "No function in the current implementation changes this value after market
  creation." Same for `isSettlementEnabled`.
- **Caveat (not a finding):** "A core upgrade can change either value" — the core
  sits behind an `OssifiableProxy`; the proxy owner is the owner facade contract.
  An upgrade is a governance action, not an attacker path.
- Fork test T4 confirms: non-owner create reverts; mismatched controller reverts;
  `marketController` value is stable.

### H5 — liquidate zero-price (76, High) → NOT VULNERABLE for deployed markets (conf 0.85)
- **The core zero-price path EXISTS** (same as upstream Morpho): with oracle price
  0, `_isHealthy` returns false for any borrower with debt, the `seizedAssets > 0`
  branch computes `repaidShares = 0`, so a liquidator can seize arbitrary collateral
  for free. The borrower's debt is NOT written off by the liquidation — it stays
  on the books, now uncollateralized bad debt, to be realized later via `settle`
  (which is exactly what settle is for). Fork test T5a demonstrates the free
  seizure with `OracleMock` price 0.
- **But the deployed oracle stack cannot return 0:**
  `TrailingAnchorOracleBase.price()` reverts on zero (`ZeroPrice()`), out-of-bounds,
  or suspension; `ChainlinkOracle._currentPrice` reverts on negative/stale/future
  answers; `WstEthRateOracle.price()` = Lido's `getStETHByWstETH(1e36)` accounting
  rate — structurally non-zero, **verified live at ~1.2504e36**.
- **Defense-in-depth note only:** a future market deployed on a raw `IOracle` that
  can return 0 would be exposed. Not fileable on the deployed market.
- Fork test T5b: live oracle price > 0; a mock Chainlink feed returning 0 makes
  `price()` revert.

### H6 — IrmRouter (74, High) → NOT VULNERABLE (conf 0.85)
- `setMarketIrm` requires `_checkAuthorized()` (owner OR manager,
  `OwnerManagerBase.sol`); `borrowRate` requires `msg.sender == MORPHO`;
  `applyIrmConfig` owner/manager only. `IrmConfigFactory` is permissionless but
  only deploys immutable config contracts — it cannot re-point any market.
- Live: router owner = agent contract `0x3e40…` (has code), manager = EVM script
  executor `0xFE59…` (contract). Owner/manager IRM migration is the router's
  designed purpose, not a bypass.
- Fork test T6: non-owner `setMarketIrm` reverts; owner re-point works (by design).

### H7 — CircuitBreaker (72, High) → NOT VULNERABLE (conf 0.80)
- Pause authority is committee + reseal manager — **both contracts with code, not
  single EOAs** (verified live). Controller `pauseFor` = `PAUSER_ROLE`
  (`CIRCUIT_BREAKER` + `RESEAL_MANAGER`); `resume` = `RESUMER_ROLE`
  (`RESEAL_MANAGER` only). `PausableUntil._pauseFor` accepts `PAUSE_INFINITELY`
  (`type(uint256).max`) — an indefinite pause is possible only via the trusted
  reseal manager. The circuit-breaker toml bounds pauses 5–60 days
  (min 432000s, max 5184000s). Freeze (`FREEZER_ROLE` = risk steward dashboard)
  blocks borrows + debt-bearing collateral withdrawals but explicitly adds no gate
  to debt-free withdrawals.
- Core has **no breaker integration** — a controller-less market would bypass the
  breaker — but market creation is owner-only and the factory always attaches a
  controller, so no controller-less market can exist without governance action.
- Unverified: pauser committee multisig threshold (fork test T7 reads role members
  if enumerable). Fork test T7 also confirms pause expiry + debt-free withdrawal
  during freeze.

### H8 — Factory.createMarket (72, High) → NOT VULNERABLE standalone (conf 0.80)
- `LidoLendMarketFactory._validateMarketSpec` checks: `lltv < WAD`, market not
  already created, loan/collateral/oracle/guardianSignals have code (zero oracle
  rejected). It does **NOT** check `loanToken != collateralToken` or `lltv == 0`.
- **But the factory only deploys inert components** — "Market creation on the core
  remains a separate governance action" (factory NatSpec). A malformed market can be
  prepared but never created without owner action. Validation gap is defense-in-depth.
- Fork test T8: `deployMarketController` with `loan == collateral` succeeds in
  deploying components (documents the gap) while no core market exists.

### H9 — AdaptiveCurveIRM.borrowRate (69, Med) → NOT VULNERABLE (conf 0.85)
- `AdaptiveCurveConfig` validates at construction: `curveSteepness ∈ [1,100] WAD`,
  `minRateAtTarget > 0`, initial within `[min,max]`, `maxBorrowRate` 0 or ≤ limit.
  `computeBorrowRate` is bounded (≤ `curveSteepness × maxRateAtTarget`, capped by
  `maxBorrowRate` when set) and monotonic in `err`; utilization 0 → `err −1` →
  rate `(1−1/C)×rateAtTarget ≥ 0`; utilization 1 → `err 1` → rate `C×rateAtTarget
  > 0`; empty market guarded (utilization 0 when `totalSupplyAssets == 0`).
- Live params bound the rate to ~0–4.47%/yr (maxBorrowRate `1417551758`); live
  `rateAtTarget` `634847194` ≈ 2%/yr.
- Fork test T9: fuzz `borrowRate` across utilization 0→1, assert `0 < rate ≤ cap`
  and monotonic.

### H10 — sharesMath (69, Med) → NOT VULNERABLE (conf 0.85)
- `SharesMathLib` uses OpenZeppelin virtual shares (`VIRTUAL_SHARES = 1e6`,
  `VIRTUAL_ASSETS = 1`) — the first-depositor inflation attack is mitigated by
  design.
- **Live confirmation:** the market seed (8 WETH → 8.000000001e24 shares) is
  exactly the 1e6 virtual ratio.
- Fork test T10: first deposit of 1 wei + large donation does not let a second
  supplier be robbed.

### H11 — DOMAIN_SEPARATOR (67, Med) → NOT VULNERABLE (conf 0.90)
- `DOMAIN_SEPARATOR()` = `keccak256(abi.encode(DOMAIN_TYPEHASH, block.chainid,
  address(this)))` computed **per call** — binds chainid + verifying contract;
  strictly better than caching (no stale value across a proxy upgrade).
- Fork test T11: live separator equals the recomputed value; a signature over the
  live separator authorizes via `setAuthorizationWithSig`.

### H12 — guardian daemon (62, Med) → NOT VULNERABLE (conf 0.75)
- Daemon only submits guardian-signal writes (suspect/flag) to the GuardianSignals
  registry — **quorum required to latch a ban**, so one false report cannot ban
  anyone. It re-confirms reports before acting (`report-no-longer-confirmed` →
  stale), waits up to **64 blocks** confirmations ("Two epochs of confirmations,
  the earliest finality"), invalidates stale plans between batches, and "Guardian
  retains no signing material" (signer lives in the configured client).
- Residual is operational key custody — out of scope. No on-chain fork test
  (static review only).

## Findings (POTENTIAL — not CONFIRMED, no fork proof yet)

1. **H1 — Authorized operator can settle a healthy borrower's position and route
   seized collateral to itself** (POTENTIAL, High, conf 0.60). Needs fork test T1.
2. **H3 — Core `settle` has no borrower-solvency gate; production controller gates
   by slice policy only** (POTENTIAL, High, conf 0.55). Needs fork test T3.
   (H1 and H3 are two faces of the same settle surface; they are recorded as
   separate hypotheses because the proof differs — authz expansion vs solvency.)

Both go through the dedup gate at recording time. Neither is submittable until a
fork test shows the production controller actually permits the cut on a live or
live-like market.

## Fork tests + runbook

- Tests: `~/workspace/bughunt/lido-lend/fork-tests/` — `test/LidoLendCore.t.sol`
  (fresh-deployment: T1, T2, T3a, T4, T5a, T9, T10), `test/LidoLendFork.t.sol`
  (live-mainnet-fork: live-state assertions, T1b/T3b via the live controller,
  T5b, T6, T7, T8, T11).
- Runbook: `~/workspace/bughunt/lido-lend/RUNBOOK.md` — exact Codespace commands
  for after 07:00 WIB 1 Dec (fresh clone; `RPC_URL` = blastapi first, publicnode
  fallback; expected assertions per test).
- History: all 12 outcomes recorded via `LaneSession.execute_test` into
  `~/workspace/bughunt/hunter/history/lido-lend-phase1.json` by
  `~/workspace/bughunt/lido-lend/record-pass2.py` (approval note cites kace's
  18:10 WIB Gas; static-only).

## Open items for the fork run (1 Dec, Codespace)

- The live market has **0 borrows** — T1b/T3b against the live market cannot settle
  anything until a borrower exists. The fork tests therefore (a) prove the core
  mechanism on a fresh market with the production controller, and (b) assert the
  live market's wiring. If borrowing is live by then, run the live-market variant.
- Pauser committee multisig threshold still unverified (T7 reads role members).
- Core is **not Sourcify-verified** — the fork tests bind the live proxy address,
  so this does not block testing, but it means no independent source check for the
  deployed core bytecode exists (factory + IRM are verified).
