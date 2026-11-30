# Lido Lend Pass 2 — RUNBOOK (fork-test run, Codespace, 1 Dec 2026)

**When:** after **07:00 WIB 1 Dec 2026** (GitHub Codespaces free quota resets;
the Codespace is unstartable before then). **Where:** shiny-spork Codespace
(VS Code web terminal at https://shiny-spork-5ggw4wxw4r96c4p5p.github.dev).
**What:** run the fork tests written 30 Nov (`fork-tests/`), record outcomes
via LaneSession, and — if the live market has borrows — run the
production-controller settle proof through the repo's own fork fixture.

## 0. Get the test pack into the Codespace (VM side, parent agent)

The pack lives at `~/workspace/bughunt/lido-lend/fork-tests/` on the VM.
Push it to GitHub first (gh is logged in as Kace2122), then pull it inside
the Codespace. Do NOT copy the VM's cloned repos (`repos/`) anywhere — the
Codespace clones fresh (execution-risk rule from the 30 Nov clone step).

```bash
cd ~/workspace/bughunt/lido-lend
# push fork-tests/ + RUNBOOK.md + pass2-static-2026-11-30.md to kace-compute
# (exact repo path is the parent agent's call; keep the fork-tests/ layout intact)
```

## 1. Codespace setup (fresh clones only)

```bash
cd /workspaces/kace-compute && git pull
mkdir -p ~/lido-lend-fork-tests
cp -r bughunt/lido-lend/fork-tests/* ~/lido-lend-fork-tests/  # adjust path to where it was pushed
cd ~/lido-lend-fork-tests
mkdir -p lib && cd lib
git clone --depth 1 https://github.com/lidofinance/lend.git
git clone --depth 1 https://github.com/foundry-rs/forge-std.git
cd ..
forge --version   # expect 1.10.x; solc 0.8.36 is pulled automatically
forge build
```

If `forge build` fails on an import, check the remappings first
(`@lido-lend/` → `lib/lend/src/`, `forge-std/` → `lib/forge-std/src/`);
`lend/src/` has no external imports, so a build failure is almost certainly
a remapping/path issue, not a code issue.

## 2. Local (no-RPC) tests — core mechanism proofs

```bash
forge test -vv
```

Expected: all 10 tests in `test/LidoLendCore.t.sol` pass.

| Test | Hypothesis | Expected assertion |
|---|---|---|
| T1 settle by authorized operator | H1 | Settle of a HEALTHY borrower's full debt succeeds; seized collateral goes to the operator; authorizer supply shares burned; controller recorded the Settle hook |
| T1b settle vs withdraw | H1 | Direct withdraw reverts at 100% utilization; operator partial settle still succeeds |
| T3 healthy settle, solvent-only mock | H3 | Settle succeeds under EnforcingControllerMock on a healthy position |
| T3 control | H3 | Same mock reverts "borrower would be insolvent" after an oracle-price crash makes the borrower unhealthy |
| T2 hook reentrancy | H2 | Armed reentrant supply reverts the outer action |
| T2b flash loan | H2 | Direct flash loan with repayment succeeds (flashLoan is unhooked, repayment-enforced) |
| T4 createMarket | H4 | Non-owner create reverts; mismatched-controller create reverts; controller + settlement flag as created |
| T5a zero-price liquidation | H5 | Liquidator seizes 100 ether collateral, repays 0 |
| T10 donation | H10 | Victim value ≥ 1 ether deposited; attacker value < 1 ether donated |
| T11 separator | H11 | Separator equals recomputed `keccak256(abi.encode(DOMAIN_TYPEHASH, chainId, core))`; sig authorization lands |

## 3. Live-fork tests — deployed protocol (needs RPC_URL)

```bash
export RPC_URL="https://ethereum.publicnode.com"
# Fallback if publicnode fails: export RPC_URL="https://eth-mainnet.public.blastapi.io"
# (blastapi can 429 for this egress IP — a 429 is provider throttle, not egress failure)
forge test --match-path test/LidoLendFork.t.sol --fork-url "$RPC_URL" -vv
```

Expected: all 8 tests in `test/LidoLendFork.t.sol` pass. Live addresses in
the file were verified 30 Nov 2026 (ETH block 26527746); if any assertion
fails on a stale address, re-verify with `cast call` and update the constant.

| Test | Hypothesis | Expected assertion |
|---|---|---|
| live wiring | — | Owner = facade, feeRecipient = agent, controller + settlement + 10% fee + ~8 WETH seed + 0 borrows, supply cap 5000 WETH, not paused/frozen, settlement config (100, 1e19, 1e19, 100); router owner/manager; IRM config + rateAtTarget > 0; all pause/owner/agent/executor addresses have code |
| T9 rate sweep | H9 | Rate > 0 at every utilization 0–100%, ≤ maxBorrowRate 1417551758, monotonic non-decreasing; empty-market rate > 0 |
| T5b live oracle | H5 | Price in [1.1e36, 1.4e36] (was 1.2504e36 on 30 Nov) |
| T6 router access | H6 | Non-owner `setMarketIrm` reverts |
| T7 breaker roles | H7 | Circuit breaker holds PAUSER_ROLE, reseal manager holds RESUMER_ROLE; non-pauser `pauseFor` reverts |
| T8 factory gap | H8 | Same-token (loan == collateral) components deploy; zero-oracle deploy reverts; both deployed markets stay inert on the core (lastUpdate == 0) |
| T11 live separator | H11 | Live separator equals recomputed value; sig authorization lands on the fork |
| T1b/T3b conditional | H1/H3 | If borrows are still 0: logs the deferral and passes on wiring. If borrows > 0: logs it — proceed to step 4 |

## 4. Production-controller settle proof (H1/H3 — only if live borrows exist)

My pack proves the CORE mechanism (fresh deployment + permissive/solvent-only
mocks) and the live wiring, but NOT a settle through the PRODUCTION
controller — that needs the repo's own deployment fixture. In the Codespace:

```bash
git clone --recursive https://github.com/lidofinance/lend-markets.git
cd lend-markets
export RPC_URL="https://ethereum.publicnode.com"
make test-fork RPC_URL="$RPC_URL"   # sanity: the repo's own fork suite passes
```

Then, per `lend-markets/AGENTS.md` ("Writing a fork test: extend
`helpers/ForkMarketStack.sol`... call `_fork()` then `_bindRole()` in
`setUp`"), add a fork test under `test/fork/` with this scenario:

1. Bind the live WETH/wstETH market (or a fresh fixture market).
2. Supplier A supplies; borrower B supplies wstETH collateral and borrows to
   near-full utilization (direct withdraw for A reverts).
3. A authorizes operator O (`setAuthorization`).
4. O calls `settle` with `onBehalf=A`, `borrower=B`, `receiver=O`.
5. Assert: the call succeeds within the controller's slice caps, B was
   healthy (health factor > LLTV) before the settle, O receives B's
   collateral, and A's supply shares are burned.

- If it succeeds → H1/H3 upgrade from POTENTIAL to **CONFIRMED** (fileable as
  one finding: authorized-operator settlement of healthy positions).
- If the controller's slice caps revert or cap the cut to dust → H1/H3
  downgrade to **NOT VULNERABLE** (defense-in-depth note only).

## 5. Record the fork results

After the run, record every test outcome into the hunter history with
LaneSession (same history file as Pass 2 static:
`~/workspace/bughunt/hunter/history/lido-lend-phase1.json`) — never edit the
history file by hand. Append a "Fork results (1 Dec)" section to
`pass2-static-2026-11-30.md` with the per-test outcome, and update the H1/H3
classification if step 4 decided them. Report the outcome to the parent agent.
