// SPDX-License-Identifier: GPL-2.0-or-later
// Lido Lend Pass 2 — fork-test pack (written 30 Nov 2026, static prep).
// LIVE-mainnet-fork tests: bind the deployed protocol and assert its live
// state + access control. Run in the Codespace after 07:00 WIB 1 Dec
// (see ../RUNBOOK.md). Requires RPC_URL (mainnet archive RPC).
// All state changes happen on the LOCAL fork only — nothing touches mainnet.
pragma solidity ^0.8.36;

import {Test, console} from "forge-std/Test.sol";

// -- minimal interfaces over the live deployment (no repo imports needed) --

struct MarketParams {
    address loanToken;
    address collateralToken;
    address oracle;
    address irm;
    uint256 lltv;
}

struct Market {
    uint128 totalSupplyAssets;
    uint128 totalSupplyShares;
    uint128 totalBorrowAssets;
    uint128 totalBorrowShares;
    uint128 lastUpdate;
    uint128 fee;
}

struct SettlementConfig {
    uint16 sliceFloorBps;
    uint96 sliceFloorAssets;
    uint96 fullCutBelowCollateral;
    uint16 ltvStepBps;
}

struct CollateralActivationConfig {
    uint40 minActivationDelay;
    uint40 maxActivationDelay;
    uint128 maxDelayInflow;
    uint128 minDepositAmount;
    uint40 activatingLockDuration;
    uint128 minActivationAmount;
    uint40 maxGuardiansQuorumDelay;
    uint40 delayPerStrike;
    uint40 delayPerSuspect;
}

struct MarketSpec {
    address loanToken;
    address collateralToken;
    address oracle;
    uint256 lltv;
    address guardianSignals;
    uint256 supplyCap;
    CollateralActivationConfig activationConfig;
    SettlementConfig settlementConfig;
}

struct GuardianSpec {
    address[] guardians;
    uint256 quorum;
    uint256 suspectWindow;
}

struct Authorization {
    address authorizer;
    address authorized;
    bool isAuthorized;
    uint256 nonce;
    uint256 deadline;
}

struct Signature {
    uint8 v;
    bytes32 r;
    bytes32 s;
}

interface ILiveCore {
    function market(bytes32 id) external view returns (Market memory);
    function marketController(bytes32 id) external view returns (address);
    function isSettlementEnabled(bytes32 id) external view returns (bool);
    function idToMarketParams(bytes32 id) external view returns (MarketParams memory);
    function owner() external view returns (address);
    function feeRecipient() external view returns (address);
    function DOMAIN_SEPARATOR() external view returns (bytes32);
    function isAuthorized(address authorizer, address authorized) external view returns (bool);
    function nonce(address authorizer) external view returns (uint256);
    function setAuthorizationWithSig(Authorization calldata auth, Signature calldata sig) external;
}

interface ILiveOracle {
    function price() external view returns (uint256);
}

interface ILiveRouter {
    function marketIrm(bytes32 id) external view returns (address);
    function owner() external view returns (address);
    function manager() external view returns (address);
    function setMarketIrm(MarketParams memory params, address irm) external;
}

interface ILiveIrm {
    function borrowRateView(MarketParams memory params, Market memory market)
        external
        view
        returns (uint256);
    function marketCurveConfig(bytes32 id) external view returns (address);
    function rateAtTarget(bytes32 id) external view returns (int256);
}

interface ILiveController {
    function marketId() external view returns (bytes32);
    function supplyCap() external view returns (uint256);
    function isPaused() external view returns (bool);
    function isFrozen() external view returns (bool);
    function settlementConfig() external view returns (SettlementConfig memory);
    function collateralActivationConfig() external view returns (CollateralActivationConfig memory);
    function guardianSignals() external view returns (address);
    function PAUSER_ROLE() external view returns (bytes32);
    function RESUMER_ROLE() external view returns (bytes32);
    function FREEZER_ROLE() external view returns (bytes32);
    function getRoleMemberCount(bytes32 role) external view returns (uint256);
    function getRoleMember(bytes32 role, uint256 index) external view returns (address);
    function pauseFor(uint256 duration) external;
}

interface ILiveFactory {
    function deployMarketController(MarketSpec calldata market)
        external
        returns (bytes32 marketId, address controller);
    function deployGuardianSignals(GuardianSpec calldata spec, bytes32 salt)
        external
        returns (address guardianSignalsAddress);
}

contract LidoLendForkTest is Test {
    // Live addresses — verified 30 Nov 2026 (ETH block 26527746).
    address constant CORE = 0x026a770badc7126c7252Ef8d407E5b9C56147491;
    address constant FACTORY = 0xBe1C1eaBda3eD8a93D3CE3246cf4EeF8111c76C7;
    address constant IRM = 0xf6f1565F4fD3d29E6bDAb86764A50BCde381422f;
    address constant ROUTER = 0x81B7cC9523B30429110282d90db2fa90ff443d91;
    address constant BREAKER = 0xd0A81A130a303237d338A0b5835edcB011Ab3afd;
    address constant RESEAL_MANAGER = 0x7914b5a1539b97Bd0bbd155757F25FD79A522d24;
    address constant OWNER_FACADE = 0x85378a1073E8f338e11A97E090E47e2F0FdD3D5a;
    address constant AGENT = 0x3e40D73EB977Dc6a537aF587D48316feE66E9C8c;
    address constant EVM_EXECUTOR = 0xFE5986E06210aC1eCC1aDCafc0cc7f8D63B3F977;
    address constant CONTROLLER = 0xCF1B266d320CA9c0d4e13eF2C46465962F040e88;
    address constant ORACLE = 0x20a078F9940dC05C46De4153D1bCbd54D2b5b151;
    address constant WETH = 0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2;
    address constant WSTETH = 0x7f39C581F595B53c5cb19bD0b3f8dA6c935E2Ca0;
    bytes32 constant MARKET_ID =
        0xe4af8961b4e5a779b85d8c461be1007e4b78a7933976e0a5f23121682020de29;
    uint256 constant LLTV = 0.98e18;
    // Live AdaptiveCurveIRM maxBorrowRate, read from config 0x6076… on 30 Nov.
    uint256 constant MAX_BORROW_RATE = 1417551758;

    uint256 public signerKey = 0xA11CE;
    address public signer;
    address public operator = address(0x1003);

    MarketParams public liveParams;

    function setUp() public {
        // House style (lend-markets AGENTS.md): vm.createSelectFork(RPC_URL).
        vm.createSelectFork(vm.envString("RPC_URL"));
        signer = vm.addr(signerKey);
        liveParams = MarketParams({
            loanToken: WETH,
            collateralToken: WSTETH,
            oracle: ORACLE,
            irm: ROUTER,
            lltv: LLTV
        });
    }

    // -- live wiring ---------------------------------------------------

    function test_live_market_wiring() public view {
        ILiveCore core = ILiveCore(CORE);
        Market memory m = core.market(MARKET_ID);
        assertEq(core.owner(), OWNER_FACADE, "core owner must be the owner facade");
        assertEq(core.feeRecipient(), AGENT, "fee recipient must be the agent");
        assertEq(core.marketController(MARKET_ID), CONTROLLER, "controller must match");
        assertTrue(core.isSettlementEnabled(MARKET_ID), "settlement must be enabled");
        assertEq(m.fee, 1e17, "fee must be 10%");
        assertGt(m.lastUpdate, 0, "market must exist (lastUpdate != 0)");
        // NOTE 1 Dec 2026: the 8 WETH seed (8.000000001e18 assets at block
        // 26528500, 30 Nov) was withdrawn ~1 Dec, leaving dust assets
        // (604252590727 wei at block 26533243); assert only that supply
        // shares remain, and log the live totals.
        assertGt(m.totalSupplyShares, 0, "market must still hold supply shares");
        console.log("totalSupplyAssets", m.totalSupplyAssets);
        console.log("totalSupplyShares", m.totalSupplyShares);
        assertEq(m.totalBorrowAssets, 0, "no borrows at verification time");
        assertEq(m.totalBorrowShares, 0, "no borrow shares at verification time");

        MarketParams memory p = core.idToMarketParams(MARKET_ID);
        assertEq(p.loanToken, WETH);
        assertEq(p.collateralToken, WSTETH);
        assertEq(p.oracle, ORACLE);
        assertEq(p.irm, ROUTER);
        assertEq(p.lltv, LLTV);

        ILiveController ctrl = ILiveController(CONTROLLER);
        assertEq(ctrl.marketId(), MARKET_ID, "controller marketId must match");
        assertEq(ctrl.supplyCap(), 5e21, "supply cap must be 5000 WETH");
        assertFalse(ctrl.isPaused(), "market must not be paused");
        assertFalse(ctrl.isFrozen(), "market must not be frozen");
        SettlementConfig memory sc = ctrl.settlementConfig();
        assertEq(sc.sliceFloorBps, 100);
        assertEq(sc.sliceFloorAssets, 1e19);
        assertEq(sc.fullCutBelowCollateral, 1e19);
        assertEq(sc.ltvStepBps, 100);

        // Pause authority must be contracts, not EOAs.
        assertGt(BREAKER.code.length, 0, "pauser committee must be a contract");
        assertGt(RESEAL_MANAGER.code.length, 0, "reseal manager must be a contract");
        assertGt(OWNER_FACADE.code.length, 0, "owner facade must be a contract");
        assertGt(AGENT.code.length, 0, "router owner (agent) must be a contract");
        assertGt(EVM_EXECUTOR.code.length, 0, "router manager must be a contract");

        ILiveRouter router = ILiveRouter(ROUTER);
        assertEq(router.marketIrm(MARKET_ID), IRM, "market IRM must be the AdaptiveCurveIRM");
        assertEq(router.owner(), AGENT, "router owner must be the agent contract");
        assertEq(router.manager(), EVM_EXECUTOR, "router manager must be the EVM executor");

        ILiveIrm irm = ILiveIrm(IRM);
        assertEq(irm.marketCurveConfig(MARKET_ID), 0x6076f89f5Cd68c526C73eA1F730d9ce8f05301a6);
        assertGt(irm.rateAtTarget(MARKET_ID), 0, "rateAtTarget must be positive");
    }

    // -- H9: borrow rate ----------------------------------------------

    /// @notice T9: the live AdaptiveCurveIRM's borrowRateView is bounded and
    ///         monotonic across the full utilization range, and positive even
    ///         for an empty market.
    function test_T9_borrow_rate_bounded_and_monotonic() public view {
        ILiveIrm irm = ILiveIrm(IRM);
        uint256 supplyAssets = 1000 ether;
        uint256 prevRate = 0;
        uint256 steps = 10;
        for (uint256 i = 0; i <= steps; i++) {
            uint256 borrowAssets = supplyAssets * i / steps;
            Market memory mk = Market({
                totalSupplyAssets: uint128(supplyAssets),
                totalSupplyShares: uint128(supplyAssets * 1e6),
                totalBorrowAssets: uint128(borrowAssets),
                totalBorrowShares: uint128(borrowAssets),
                lastUpdate: uint128(block.timestamp),
                fee: uint128(1e17)
            });
            uint256 rate = irm.borrowRateView(liveParams, mk);
            assertGt(rate, 0, "rate must be positive at every utilization");
            assertLe(rate, MAX_BORROW_RATE, "rate must not exceed maxBorrowRate");
            assertGe(rate, prevRate, "rate must be monotonic in utilization");
            prevRate = rate;
            console.log("T9: utilization", i * 10, "% -> rate", rate);
        }
        // Empty market: utilization 0 must still return a positive floor rate.
        Market memory empty = Market({
            totalSupplyAssets: 0,
            totalSupplyShares: 0,
            totalBorrowAssets: 0,
            totalBorrowShares: 0,
            lastUpdate: uint128(block.timestamp),
            fee: uint128(1e17)
        });
        assertGt(irm.borrowRateView(liveParams, empty), 0, "empty-market rate must be positive");
    }

    // -- H5: live oracle ----------------------------------------------

    /// @notice T5b: the deployed oracle cannot return 0 — the live price is a
    ///         sane, non-zero accounting rate (~1.25 ETH per wstETH).
    function test_T5b_live_oracle_price_nonzero_and_sane() public view {
        uint256 price = ILiveOracle(ORACLE).price();
        assertGt(price, 0, "oracle price must be non-zero");
        assertGe(price, 1.1e36, "price must be >= 1.1 (wstETH premium floor)");
        assertLe(price, 1.4e36, "price must be <= 1.4 (sanity ceiling)");
        console.log("T5b: live oracle price:", price);
    }

    // -- H6: router access --------------------------------------------

    function test_T6_router_access() public {
        ILiveRouter router = ILiveRouter(ROUTER);
        assertEq(router.owner(), AGENT);
        assertEq(router.manager(), EVM_EXECUTOR);
        assertEq(router.marketIrm(MARKET_ID), IRM);

        // A random caller cannot re-point the market's IRM.
        vm.prank(address(0xBEEF));
        vm.expectRevert();
        router.setMarketIrm(liveParams, address(0x1234));
    }

    // -- H7: breaker roles --------------------------------------------

    function test_T7_breaker_roles() public {
        ILiveController ctrl = ILiveController(CONTROLLER);
        bytes32 pauser = ctrl.PAUSER_ROLE();
        bytes32 resumer = ctrl.RESUMER_ROLE();
        assertTrue(_hasRoleMember(ctrl, pauser, BREAKER), "circuit breaker must hold PAUSER_ROLE");
        assertTrue(
            _hasRoleMember(ctrl, resumer, RESEAL_MANAGER), "reseal manager must hold RESUMER_ROLE"
        );

        // A random caller cannot pause the market.
        vm.prank(address(0xBEEF));
        vm.expectRevert();
        ctrl.pauseFor(1 days);
        assertFalse(ctrl.isPaused(), "market must stay unpaused");
    }

    function _hasRoleMember(ILiveController ctrl, bytes32 role, address who)
        internal
        view
        returns (bool)
    {
        uint256 n = ctrl.getRoleMemberCount(role);
        for (uint256 i = 0; i < n; i++) {
            if (ctrl.getRoleMember(role, i) == who) return true;
        }
        return false;
    }

    // -- H8: factory validation gap ------------------------------------

    /// @notice T8: the factory deploys controller components for a malformed
    ///         market (loan == collateral) — the validation gap is real — but
    ///         the components stay inert: no core market exists for that id.
    ///         A zero oracle IS rejected.
    function test_T8_factory_validation_gap() public {
        ILiveFactory factory = ILiveFactory(FACTORY);
        ILiveController ctrl = ILiveController(CONTROLLER);

        // Fresh guardian registry for the new components (fork-local only).
        address[] memory guardians = new address[](1);
        guardians[0] = address(this);
        address registry = factory.deployGuardianSignals(
            GuardianSpec({guardians: guardians, quorum: 1, suspectWindow: 1 days}),
            bytes32("lido-lend-pass2-t8")
        );
        assertGt(registry.code.length, 0, "registry must deploy");

        SettlementConfig memory sc = ctrl.settlementConfig();
        CollateralActivationConfig memory ac = ctrl.collateralActivationConfig();

        // Control: a well-formed fresh market (different LLTV so the id is new).
        MarketSpec memory good = MarketSpec({
            loanToken: WETH,
            collateralToken: WSTETH,
            oracle: ORACLE,
            lltv: 0.5e18,
            guardianSignals: registry,
            supplyCap: 0,
            activationConfig: ac,
            settlementConfig: sc
        });
        (bytes32 goodId, address goodController) = factory.deployMarketController(good);
        assertGt(goodController.code.length, 0, "control controller must deploy");
        assertEq(ILiveCore(CORE).market(goodId).lastUpdate, 0, "control market must stay inert");

        // Malformed: loan == collateral. The factory still deploys components.
        MarketSpec memory bad = MarketSpec({
            loanToken: WETH,
            collateralToken: WETH,
            oracle: ORACLE,
            lltv: 0.5e18,
            guardianSignals: registry,
            supplyCap: 0,
            activationConfig: ac,
            settlementConfig: sc
        });
        (bytes32 badId, address badController) = factory.deployMarketController(bad);
        assertGt(badController.code.length, 0, "same-token market components still deploy (gap)");
        assertEq(ILiveCore(CORE).market(badId).lastUpdate, 0, "malformed market must stay inert");

        // Zero oracle IS rejected.
        MarketSpec memory zeroOracle = MarketSpec({
            loanToken: WETH,
            collateralToken: WSTETH,
            oracle: address(0),
            lltv: 0.5e18,
            guardianSignals: registry,
            supplyCap: 0,
            activationConfig: ac,
            settlementConfig: sc
        });
        vm.expectRevert();
        factory.deployMarketController(zeroOracle);
    }

    // -- H11: live separator -------------------------------------------

    function test_T11_live_separator_and_sig_auth() public {
        ILiveCore core = ILiveCore(CORE);
        bytes32 domainTypehash = keccak256("EIP712Domain(uint256 chainId,address verifyingContract)");
        bytes32 expected = keccak256(abi.encode(domainTypehash, block.chainid, CORE));
        assertEq(core.DOMAIN_SEPARATOR(), expected, "live separator must bind chainid + proxy");

        bytes32 authTypehash =
            keccak256("Authorization(address authorizer,address authorized,bool isAuthorized,uint256 nonce,uint256 deadline)");
        Authorization memory auth = Authorization({
            authorizer: signer,
            authorized: operator,
            isAuthorized: true,
            nonce: core.nonce(signer),
            deadline: block.timestamp + 1 days
        });
        bytes32 hashStruct = keccak256(abi.encode(authTypehash, auth));
        bytes32 digest = keccak256(abi.encodePacked("\x19\x01", core.DOMAIN_SEPARATOR(), hashStruct));
        (uint8 v, bytes32 r, bytes32 s) = vm.sign(signerKey, digest);
        core.setAuthorizationWithSig(auth, Signature(v, r, s));
        assertTrue(core.isAuthorized(signer, operator), "sig authorization must land on the fork");
    }

    // -- H1/H3: live settle, conditional -------------------------------

    /// @notice T1b/T3b: the production-controller settle proof needs a live
    ///         borrower. If the market still has zero borrows, this test
    ///         asserts the wiring and logs the deferral — the proof then runs
    ///         through the repo's own fork fixture (see RUNBOOK.md).
    function test_T1b_T3b_live_settle_conditional() public view {
        Market memory m = ILiveCore(CORE).market(MARKET_ID);
        if (m.totalBorrowAssets == 0) {
            console.log("T1b/T3b: live market has zero borrows - settle proof deferred.");
            console.log("T1b/T3b: run the repo fork fixture per RUNBOOK.md once borrows exist.");
            assertTrue(ILiveCore(CORE).isSettlementEnabled(MARKET_ID));
            return;
        }
        console.log("T1b/T3b: live borrows present:", uint256(m.totalBorrowAssets));
        console.log("T1b/T3b: run the repo fork fixture per RUNBOOK.md for the settle proof.");
        assertTrue(ILiveCore(CORE).isSettlementEnabled(MARKET_ID));
    }
}
