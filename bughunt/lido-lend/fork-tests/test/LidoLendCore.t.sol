// SPDX-License-Identifier: GPL-2.0-or-later
// Lido Lend Pass 2 — fork-test pack (written 30 Nov 2026, static prep).
// Fresh-deployment tests: core mechanism proofs on a local EVM, no fork/RPC.
// Run in the Codespace after 07:00 WIB 1 Dec (see ../RUNBOOK.md).
// These tests import ONLY the lend core repo (relative imports inside it) + forge-std.
// They do NOT touch the live deployment; they prove what the CODE does.
pragma solidity ^0.8.36;

import {Test, console} from "forge-std/Test.sol";
import {LidoLend} from "@lido-lend/LidoLend.sol";
import {ILidoLend} from "@lido-lend/interfaces/ILidoLend.sol";
import {
    IMorpho,
    MarketParams,
    Market,
    Position,
    Id,
    Authorization,
    Signature
} from "@lido-lend/interfaces/IMorpho.sol";
import {MarketParamsLib} from "@lido-lend/libraries/MarketParamsLib.sol";
import {SharesMathLib} from "@lido-lend/libraries/SharesMathLib.sol";
import {ILidoLendMarketController} from "@lido-lend/interfaces/ILidoLendMarketController.sol";
import {ControllerMock} from "@lido-lend/mocks/ControllerMock.sol";
import {EnforcingControllerMock} from "@lido-lend/mocks/EnforcingControllerMock.sol";
import {ReentrantControllerMock} from "@lido-lend/mocks/ReentrantControllerMock.sol";
import {ERC20Mock} from "@lido-lend/mocks/ERC20Mock.sol";
import {OracleMock} from "@lido-lend/mocks/OracleMock.sol";
import {IrmMock} from "@lido-lend/mocks/IrmMock.sol";

/// @notice Minimal EIP-1967 proxy. The LidoLend implementation locks itself
///         (constructor sets isInitialized = true), so local tests must deploy
///         through a proxy that calls initialize() atomically.
contract LidoProxy {
    constructor(address impl, bytes memory initCalldata) {
        assembly {
            sstore(0x360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc, impl)
        }
        (bool ok,) = impl.delegatecall(initCalldata);
        require(ok, "init failed");
    }

    fallback() external payable {
        address impl;
        assembly {
            impl := sload(0x360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc)
        }
        assembly {
            calldatacopy(0, 0, calldatasize())
            let res := delegatecall(gas(), impl, 0, calldatasize(), 0, 0)
            returndatacopy(0, 0, returndatasize())
            switch res
            case 0 { revert(0, returndatasize()) }
            default { return(0, returndatasize()) }
        }
    }
}

contract LidoLendCoreTest is Test {
    using MarketParamsLib for MarketParams;
    using SharesMathLib for uint256;

    ILidoLend public core;

    address public supplier = address(0x1001);
    address public borrower = address(0x1002);
    address public operator = address(0x1003);
    address public liquidator = address(0x1004);
    address public attacker = address(0x1005);
    address public victim = address(0x1006);

    uint256 public signerKey = 0xA11CE;
    address public signer;

    uint256 constant PRICE = 1.25e36; // 1.25 loan per collateral (wstETH-like)
    uint256 constant LLTV = 0.98e18;

    function setUp() public {
        signer = vm.addr(signerKey);
        LidoLend impl = new LidoLend();
        LidoProxy proxy = new LidoProxy(
            address(impl), abi.encodeCall(LidoLend.initialize, (address(this)))
        );
        core = ILidoLend(address(proxy));
        // Pre-approve the core so this contract can repay flash loans.
        // (ERC20Mock approvals are per-token; done per market in _fundCoreUser.)
    }

    // -- helpers -------------------------------------------------------

    struct DeployedMarket {
        MarketParams params;
        Id id;
        ERC20Mock loan;
        ERC20Mock collateral;
        OracleMock oracle;
        address controller;
    }

    function _fund(address token, address to, uint256 amount) internal {
        ERC20Mock(token).setBalance(to, amount);
        vm.prank(to);
        ERC20Mock(token).approve(address(core), type(uint256).max);
    }

    function _supply(DeployedMarket memory m, address who, uint256 assets) internal {
        _fund(address(m.loan), who, assets);
        vm.prank(who);
        core.supply(m.params, assets, 0, who, "");
    }

    function _supplyCollateralAndBorrow(DeployedMarket memory m, address who, uint256 coll, uint256 debt)
        internal
    {
        _fund(address(m.collateral), who, coll);
        vm.prank(who);
        core.supplyCollateral(m.params, coll, who, "");
        vm.prank(who);
        core.borrow(m.params, debt, 0, who, who);
    }

    function _isHealthy(DeployedMarket memory m, address who) internal view returns (bool) {
        Position memory p = core.position(m.id, who);
        if (p.borrowShares == 0) return true;
        Market memory mk = core.market(m.id);
        uint256 debtAssets = uint256(p.borrowShares).toAssetsUp(mk.totalBorrowAssets, mk.totalBorrowShares);
        uint256 collValue = (uint256(p.collateral) * m.oracle.price()) / 1e36;
        return collValue * LLTV / 1e18 >= debtAssets;
    }

    // -- H1: settle authz --------------------------------------------

    /// @notice T1: an operator authorized ONLY for supply/withdraw can settle a
    ///         HEALTHY borrower's whole position and route the seized collateral
    ///         to itself. Core proof of the H1 mechanism.
    function test_T1_settle_by_authorized_operator_moves_collateral_to_operator() public {
        DeployedMarket memory m = _deployMarketWithController(LLTV);
        _supply(m, supplier, 100 ether);
        _supplyCollateralAndBorrow(m, borrower, 100 ether, 90 ether);
        assertTrue(_isHealthy(m, borrower), "borrower must start healthy");

        vm.prank(supplier);
        core.setAuthorization(operator, true);
        assertTrue(core.isAuthorized(supplier, operator));

        uint256 borrowerShares = core.position(m.id, borrower).borrowShares;
        uint256 supplierSharesBefore = core.position(m.id, supplier).supplyShares;

        vm.prank(operator);
        (uint256 seized, uint256 canceled,, uint256 burned) =
            core.settle(m.params, borrowerShares, supplier, borrower, operator);

        assertGt(seized, 0, "settlement must seize collateral");
        assertGt(canceled, 0, "settlement must cancel debt");
        assertGt(burned, 0, "settlement must burn authorizer supply shares");
        assertEq(m.collateral.balanceOf(operator), seized, "seized collateral goes to receiver");
        assertEq(core.position(m.id, borrower).borrowShares, 0, "borrower debt fully canceled");
        assertLt(
            core.position(m.id, supplier).supplyShares,
            supplierSharesBefore,
            "authorizer supply shares burned"
        );
        assertEq(
            uint(ControllerMock(m.controller).lastEvent()),
            uint(ILidoLendMarketController.HookEvent.Settle),
            "controller must have seen the Settle hook"
        );
        console.log("T1: seized collateral (ether):", seized / 1 ether);
        console.log("T1: debt canceled (ether):", canceled / 1 ether);
    }

    /// @notice T1b: with the market fully utilized, the supplier's direct
    ///         withdraw reverts, but the authorized operator's settle still
    ///         succeeds — the illiquid-exit delta.
    function test_T1b_settle_succeeds_while_direct_withdraw_reverts() public {
        DeployedMarket memory m = _deployMarketWithController(LLTV);
        _supply(m, supplier, 100 ether);
        _supplyCollateralAndBorrow(m, borrower, 100 ether, 100 ether);

        vm.prank(supplier);
        vm.expectRevert();
        core.withdraw(m.params, 100 ether, 0, supplier, supplier);

        vm.prank(supplier);
        core.setAuthorization(operator, true);
        uint256 borrowerShares = core.position(m.id, borrower).borrowShares;
        vm.prank(operator);
        (uint256 seized,,,) = core.settle(m.params, borrowerShares / 100, supplier, borrower, operator);
        assertGt(seized, 0, "settle must succeed while withdraw is blocked");
        console.log("T1b: partial settle seized (ether):", seized / 1 ether);
    }

    function _deployMarketWithController(uint256 lltv) internal returns (DeployedMarket memory m) {
        m.loan = new ERC20Mock();
        m.collateral = new ERC20Mock();
        m.oracle = new OracleMock();
        m.oracle.setPrice(PRICE);
        IrmMock irm = new IrmMock();
        m.params = MarketParams({
            loanToken: address(m.loan),
            collateralToken: address(m.collateral),
            oracle: address(m.oracle),
            irm: address(irm),
            lltv: lltv
        });
        m.id = m.params.id();
        ControllerMock controller = new ControllerMock(m.id);
        m.controller = address(controller);
        core.createMarket(m.params, address(controller), true);
    }

    // -- H3: settle solvency -----------------------------------------

    /// @notice T3: under the solvent-only EnforcingControllerMock, settling a
    ///         HEALTHY borrower's position SUCCEEDS — the mock's solvency policy
    ///         cannot prevent healthy-position settlement, and the core has no
    ///         solvency gate of its own.
    function test_T3_healthy_position_settles_under_solvent_only_mock() public {
        DeployedMarket memory m = _deployMarketWithEnforcingController(LLTV);
        _supply(m, supplier, 100 ether);
        _supplyCollateralAndBorrow(m, borrower, 100 ether, 90 ether);
        assertTrue(_isHealthy(m, borrower), "borrower must start healthy");

        vm.prank(supplier);
        core.setAuthorization(operator, true);
        uint256 borrowerShares = core.position(m.id, borrower).borrowShares;
        vm.prank(operator);
        (uint256 seized,,,) = core.settle(m.params, borrowerShares / 90, supplier, borrower, operator);
        assertGt(seized, 0, "healthy settle must succeed under the solvent-only mock");
        assertTrue(_isHealthy(m, borrower), "borrower stays healthy after a small cut");
        console.log("T3: healthy settle seized (ether):", seized / 1 ether);
    }

    /// @notice T3-control: the same mock DOES block a settle that would leave
    ///         the borrower insolvent — proving the mock's policy is real, and
    ///         that it only guards insolvency, never healthy positions.
    function test_T3_control_unhealthy_settle_reverts_under_solvent_only_mock() public {
        DeployedMarket memory m = _deployMarketWithEnforcingController(LLTV);
        _supply(m, supplier, 100 ether);
        _supplyCollateralAndBorrow(m, borrower, 100 ether, 90 ether);
        // Crash the oracle price: collateral value 100 -> 50, debt 90 -> unhealthy.
        m.oracle.setPrice(0.5e36);
        assertTrue(!_isHealthy(m, borrower), "borrower must be unhealthy after price crash");

        vm.prank(supplier);
        core.setAuthorization(operator, true);
        uint256 borrowerShares = core.position(m.id, borrower).borrowShares;
        vm.prank(operator);
        vm.expectRevert("borrower would be insolvent");
        core.settle(m.params, borrowerShares / 90, supplier, borrower, operator);
    }

    function _deployMarketWithEnforcingController(uint256 lltv)
        internal
        returns (DeployedMarket memory m)
    {
        m.loan = new ERC20Mock();
        m.collateral = new ERC20Mock();
        m.oracle = new OracleMock();
        m.oracle.setPrice(PRICE);
        IrmMock irm = new IrmMock();
        m.params = MarketParams({
            loanToken: address(m.loan),
            collateralToken: address(m.collateral),
            oracle: address(m.oracle),
            irm: address(irm),
            lltv: lltv
        });
        m.id = m.params.id();
        EnforcingControllerMock controller =
            new EnforcingControllerMock(m.id, address(core), address(m.oracle));
        m.controller = address(controller);
        core.createMarket(m.params, address(controller), true);
    }

    // -- H2: hook reentrancy -----------------------------------------

    /// @notice T2: a controller that reenters the core from its hook is blocked
    ///         — the outer hooked action reverts.
    function test_T2_hook_reentrancy_blocked() public {
        DeployedMarket memory m = _deployMarketWithReentrantController(LLTV);
        _supply(m, supplier, 100 ether);
        // Arm the reentry: a second supply from inside the hook.
        ReentrantControllerMock controller = ReentrantControllerMock(_controllerOf(m));
        controller.arm(
            abi.encodeCall(
                LidoLend.supply, (m.params, 1 ether, 0, supplier, "")
            )
        );
        _fund(address(m.loan), supplier, 1 ether);
        vm.prank(supplier);
        vm.expectRevert();
        core.supply(m.params, 1 ether, 0, supplier, "");
    }

    /// @notice T2b: flashLoan is intentionally NOT hook-guarded (LidoLend.sol
    ///         flashLoan has no _hook call and its NatSpec says so) and enforces
    ///         repayment via transferFrom. A direct flash loan with repayment
    ///         succeeds.
    function test_T2b_flash_loan_unhooked_and_repayment_enforced() public {
        DeployedMarket memory m = _deployMarketWithController(LLTV);
        _supply(m, supplier, 100 ether);
        // This contract is the flash-loan receiver; pre-approve repayment.
        m.loan.approve(address(core), type(uint256).max);
        core.flashLoan(address(m.loan), 10 ether, "");
        assertEq(m.loan.balanceOf(address(core)), 100 ether, "flash loan must be repaid in full");
    }

    function _controllerOf(DeployedMarket memory m) internal view returns (address) {
        return core.marketController(m.id);
    }

    function _deployMarketWithReentrantController(uint256 lltv)
        internal
        returns (DeployedMarket memory m)
    {
        m.loan = new ERC20Mock();
        m.collateral = new ERC20Mock();
        m.oracle = new OracleMock();
        m.oracle.setPrice(PRICE);
        IrmMock irm = new IrmMock();
        m.params = MarketParams({
            loanToken: address(m.loan),
            collateralToken: address(m.collateral),
            oracle: address(m.oracle),
            irm: address(irm),
            lltv: lltv
        });
        m.id = m.params.id();
        ReentrantControllerMock controller = new ReentrantControllerMock(m.id, address(core));
        m.controller = address(controller);
        core.createMarket(m.params, address(controller), true);
    }

    // -- H4: createMarket --------------------------------------------

    function test_T4_createMarket_access_and_immutability() public {
        DeployedMarket memory m = _deployMarketWithController(LLTV);
        assertEq(core.marketController(m.id), _controllerOf(m), "controller bound at creation");
        assertTrue(core.isSettlementEnabled(m.id), "settlement enabled at creation");

        // Non-owner cannot create a market.
        ERC20Mock loan2 = new ERC20Mock();
        ERC20Mock coll2 = new ERC20Mock();
        OracleMock oracle2 = new OracleMock();
        oracle2.setPrice(PRICE);
        MarketParams memory p2 = MarketParams({
            loanToken: address(loan2),
            collateralToken: address(coll2),
            oracle: address(oracle2),
            irm: address(new IrmMock()),
            lltv: LLTV
        });
        vm.prank(address(0xBEEF));
        vm.expectRevert();
        core.createMarket(p2, address(0), false);

        // A controller whose marketId() mismatches is rejected.
        ControllerMock wrong = new ControllerMock(Id.wrap(bytes32(uint256(1))));
        vm.expectRevert();
        core.createMarket(p2, address(wrong), false);
    }

    // -- H5: liquidate zero-price ------------------------------------

    /// @notice T5a: with the oracle price at 0, a liquidator seizes the full
    ///         collateral while repaying ZERO debt — the core zero-price path.
    ///         (The borrower's debt stays on the books, now uncollateralized
    ///         bad debt to be realized later via settle.)
    function test_T5a_zero_price_liquidation_seizes_collateral_for_free() public {
        DeployedMarket memory m = _deployMarketWithController(LLTV);
        _supply(m, supplier, 100 ether);
        _supplyCollateralAndBorrow(m, borrower, 100 ether, 90 ether);

        m.oracle.setPrice(0);
        uint256 borrowerDebtBefore = core.position(m.id, borrower).borrowShares;
        assertGt(borrowerDebtBefore, 0);

        vm.prank(liquidator);
        (uint256 seized, uint256 repaid) =
            core.liquidate(m.params, borrower, 100 ether, 0, "");
        assertEq(seized, 100 ether, "full collateral seized");
        assertEq(repaid, 0, "zero debt repaid at zero price");
        assertEq(m.collateral.balanceOf(liquidator), 100 ether, "liquidator keeps it all");
        console.log("T5a: borrower debt shares remaining:", core.position(m.id, borrower).borrowShares);
    }

    // -- H10: sharesMath ---------------------------------------------

    /// @notice T10: first depositor (1 wei) + large donation cannot steal a
    ///         later supplier's value — virtual shares make the attack
    ///         unprofitable.
    function test_T10_first_depositor_donation_does_not_steal_value() public {
        DeployedMarket memory m = _deployMarketWithController(LLTV);
        // Attacker: 1 wei deposit, then donates 1 ether straight to the core.
        _supply(m, attacker, 1);
        _fund(address(m.loan), attacker, 1 ether);
        vm.prank(attacker);
        m.loan.transfer(address(core), 1 ether);

        // Victim deposits 1 ether.
        _supply(m, victim, 1 ether);

        Market memory mk = core.market(m.id);
        uint256 attackerShares = core.position(m.id, attacker).supplyShares;
        uint256 victimShares = core.position(m.id, victim).supplyShares;
        uint256 attackerValue =
            attackerShares.toAssetsDown(mk.totalSupplyAssets, mk.totalSupplyShares);
        uint256 victimValue = victimShares.toAssetsDown(mk.totalSupplyAssets, mk.totalSupplyShares);

        assertGe(victimValue, 1 ether, "victim must not lose value to the donation");
        assertLt(attackerValue, 1 ether, "attacker must not profit from the donation");
        console.log("T10: victim value (ether):", victimValue / 1 ether);
        console.log("T10: attacker value (ether):", attackerValue / 1 ether);
    }

    // -- H11: DOMAIN_SEPARATOR ---------------------------------------

    function test_T11_domain_separator_binds_chain_and_contract() public {
        bytes32 domainTypehash = keccak256("EIP712Domain(uint256 chainId,address verifyingContract)");
        bytes32 expected = keccak256(abi.encode(domainTypehash, block.chainid, address(core)));
        assertEq(core.DOMAIN_SEPARATOR(), expected, "separator must bind chainid + verifying contract");

        // A signature over the live separator authorizes via setAuthorizationWithSig.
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
        assertTrue(core.isAuthorized(signer, operator), "sig authorization must land");
    }

    // -- flash-loan receiver (for T2b) --------------------------------
    function onMorphoFlashLoan(uint256, bytes calldata) external {}
}
