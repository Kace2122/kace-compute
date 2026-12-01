// SPDX-License-Identifier: GPL-2.0-or-later
pragma solidity 0.8.36;

import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";
import {Test, console2} from "forge-std/Test.sol";

import {SharesMathLib} from "@lido-lend/src/libraries/SharesMathLib.sol";
import {ORACLE_PRICE_SCALE} from "@lido-lend/src/libraries/ConstantsLib.sol";
import {Id, Market as CoreMarket, Position} from "@lido-lend/src/interfaces/IMorpho.sol";

import {ForkMarketStack} from "./helpers/ForkMarketStack.sol";
import {Market} from "../setup/Types.sol";
import {MarketActions} from "../setup/MarketActions.sol";
import {SettlementConfig, SettlementQuote} from "../../src/types/SettlementTypes.sol";
import {ILidoLendMarketController} from "../../src/interfaces/ILidoLendMarketController.sol";
import {ILidoLendERC4626} from "../../src/interfaces/ILidoLendERC4626.sol";
import {WAD} from "../../src/libs/Constants.sol";

/// @notice Production-controller settle proof for Lido Lend H1/H3 (Pass 2, 30 Nov 2026).
///         Static prep proved the CORE lets an authorized operator settle ANY
///         borrower (fresh deployment, permissive mocks). This file asks the
///         PRODUCTION controller the same question, on a fresh mainnet fixture
///         with the live settlement config, two ways:
///
///           A. Vault path (the normal lender path): vault.settle() targeting a
///              healthy borrower. The vault cuts PERSONAL slices only, so a
///              healthy borrower with no personal settlement-LTV set should cut
///              nothing and the call should revert NothingSettled().
///           B. Direct-core path (the RUNBOOK step-4 decider): a direct supplier
///              authorizes an operator, who calls core.settle() for the
///              queue-root policy slice of a HEALTHY root borrower, with the
///              seized collateral going to the operator's own address.
///              - If it succeeds with seized collateral > 0 while the borrower
///                was healthy (LTV < LLTV) -> H1/H3 CONFIRMED in bounded form:
///                the cut is capped at the root-policy slice, requires the
///                borrower to be the queue root, and requires the supplier to
///                hold illiquid supply. Live exploitability additionally needs
///                borrows > 0 (live market has 0 borrows today).
///              - If it reverts SettlementExceedsAllowed /
///                SettlementExceedsSettleableSupply / SettlementBadDebt -> the
///                production controller blocks it -> H1/H3 NOT VULNERABLE.
///              - Any other revert is a setup bug: the test FAILS loudly.
///
///         The tests PASS on either expected branch and log the verdict, so a
///         green run here means "verdict recorded", not "exploit works".
abstract contract SettleHealthyBorrowerProofForkBase is ForkMarketStack {
    using MarketActions for Market;
    using SharesMathLib for uint256;

    address internal SUPPLIER;
    address internal OPERATOR;
    // BORROWER is inherited from ForkMarketStack (do NOT redeclare: solc 9097).
    uint256 internal borrowAssets;

    constructor(string memory role) ForkMarketStack(role) {}

    function setUp() public {
        _fork();
        _bindRole();
    }

    /// @dev Healthy-borrower LTV (WAD) from the core position + oracle price.
    function _ltv(address borrower) internal view returns (uint256) {
        Position memory p = deployed.core.position(deployed.id, borrower);
        CoreMarket memory mkt = deployed.core.market(deployed.id);
        uint256 debt = uint256(p.borrowShares).toAssetsUp(mkt.totalBorrowAssets, mkt.totalBorrowShares);
        uint256 collateralValue =
            Math.mulDiv(uint256(p.collateral), deployed.oracle.price(), ORACLE_PRICE_SCALE);
        if (collateralValue == 0) return 0;
        return Math.mulDiv(debt, WAD, collateralValue);
    }

    /// @dev First 4 bytes of revert data (0x00000000 when the call returned no data).
    function _revertSelector(bytes memory ret) internal pure returns (bytes4) {
        if (ret.length < 4) return bytes4(0);
        return bytes4(ret);
    }

    /// @dev Seed a DIRECT supplier + healthy borrower (61% of max borrow, like the
    ///      shared fixture). The supplier's position is partly illiquid, so a
    ///      root-policy cut has settleable supply to draw on.
    function _seedDirectSupplierAndBorrower() internal {
        SUPPLIER = _freshActor(deployed, "proof.supplier");
        OPERATOR = makeAddr("proof.operator");
        BORROWER = _freshActor(deployed, "proof.borrower");

        uint256 lot = 2 * uint256(deployed.activation.minActivationAmount);
        borrowAssets = _maxBorrow(deployed, lot, deployed.oracle.price()) * 61 / 100;
        uint256 deposit = 2 * borrowAssets + 4_321;
        _requireSupplyHeadroom(deployed, deposit);

        deal(address(deployed.loanToken), SUPPLIER, deposit);
        _approve(address(deployed.loanToken), SUPPLIER, address(deployed.core), deposit);
        vm.prank(SUPPLIER);
        deployed.core.supply(deployed.params, deposit, 0, SUPPLIER, "");

        deal(address(deployed.collateralToken), BORROWER, lot);
        market.supplyCollateral(BORROWER, lot);
        market.activateCollateral();
        market.borrow(BORROWER, borrowAssets);
        _pokeAccrue(deployed);
    }

    /// @dev Shared preconditions for both experiments: borrower healthy, queue
    ///      root, settlement enabled, personal slice zero, root slice positive.
    function _assertPreconditions() internal view returns (SettlementQuote memory quote) {
        require(deployed.core.isSettlementEnabled(deployed.id), "setup: settlement must be enabled");

        uint256 ltvBefore = _ltv(BORROWER);
        uint256 lltv = deployed.params.lltv;
        console2.log("borrower LTV (WAD)", ltvBefore);
        console2.log("market LLTV (WAD)", lltv);
        require(ltvBefore > 0, "setup: borrower must carry debt");
        require(ltvBefore < lltv, "setup: borrower must be HEALTHY (LTV < LLTV)");

        (address root,) = deployed.controller.nextSettlementBorrower(0);
        console2.log("queue root == borrower:", root == BORROWER);
        console2.log("queue size:", deployed.controller.settlementBorrowersCount());
        require(root == BORROWER, "setup: borrower must be the queue root");

        SettlementConfig memory cfg = deployed.controller.settlementConfig();
        console2.log("settlementConfig sliceFloorBps:", cfg.sliceFloorBps);
        console2.log("settlementConfig sliceFloorAssets:", cfg.sliceFloorAssets);
        console2.log("settlementConfig fullCutBelowCollateral:", cfg.fullCutBelowCollateral);
        console2.log("settlementConfig ltvStepBps:", cfg.ltvStepBps);

        quote = deployed.controller.settlementFor(BORROWER, 0);
        console2.log("personal slice borrowShares:", quote.personal.borrowShares);
        console2.log("queueRoot slice borrowShares:", quote.queueRoot.borrowShares);
        console2.log("queueRoot slice supplyShares:", quote.queueRoot.supplyShares);
        require(quote.personal.borrowShares == 0, "setup: healthy borrower must have zero personal slice");
        require(quote.queueRoot.borrowShares > 0, "setup: root quote must be positive");
    }

    /// @notice B (primary decider): operator settles a HEALTHY root borrower
    ///         through the PRODUCTION controller, sized to the queue-root quote.
    function test_productionController_directSettle_healthyRootBorrower() public {
        _seedDirectSupplierAndBorrower();
        SettlementQuote memory quote = _assertPreconditions();

        vm.prank(SUPPLIER);
        deployed.core.setAuthorization(OPERATOR, true);
        require(deployed.core.isAuthorized(SUPPLIER, OPERATOR), "setup: authorization must land");

        Position memory posBefore = deployed.core.position(deployed.id, BORROWER);
        uint256 supplierSharesBefore = deployed.core.position(deployed.id, SUPPLIER).supplyShares;
        uint256 operatorCollateralBefore = deployed.collateralToken.balanceOf(OPERATOR);

        uint256 cutShares = quote.queueRoot.borrowShares;
        console2.log("attempting core.settle, borrowShares:", cutShares);

        vm.prank(OPERATOR);
        try deployed.core.settle(deployed.params, cutShares, SUPPLIER, BORROWER, OPERATOR) returns (
            uint256 seizedAssets,
            uint256 borrowAssetsCanceled,
            uint256 borrowSharesCanceled,
            uint256 supplySharesBurned
        ) {
            console2.log("core.settle SUCCEEDED");
            console2.log("seized collateral:", seizedAssets);
            console2.log("debt canceled:", borrowAssetsCanceled);
            console2.log("borrow shares canceled:", borrowSharesCanceled);
            console2.log("supply shares burned:", supplySharesBurned);
            assertGt(seizedAssets, 0, "VERDICT CONFIRMED: operator seized collateral from a healthy borrower");
            assertEq(
                deployed.collateralToken.balanceOf(OPERATOR),
                operatorCollateralBefore + seizedAssets,
                "seized collateral must land on the operator-chosen receiver"
            );
            assertEq(
                deployed.core.position(deployed.id, BORROWER).borrowShares,
                posBefore.borrowShares - uint128(borrowSharesCanceled),
                "borrower debt must drop by the cut"
            );
            assertEq(
                deployed.core.position(deployed.id, SUPPLIER).supplyShares,
                supplierSharesBefore - uint128(supplySharesBurned),
                "supplier shares must burn by the cut"
            );
            console2.log("VERDICT: H1/H3 CONFIRMED (bounded: root-policy slice only)");
        } catch (bytes memory ret) {
            bytes4 sel = _revertSelector(ret);
            console2.log("core.settle REVERTED, selector:");
            console2.logBytes4(sel);
            bool policyBlock = sel == ILidoLendMarketController.SettlementExceedsAllowed.selector
                || sel == ILidoLendMarketController.SettlementExceedsSettleableSupply.selector
                || sel == ILidoLendMarketController.SettlementBadDebt.selector;
            assertTrue(policyBlock, "unexpected revert: not a controller policy gate (setup bug?)");
            console2.log("VERDICT: H1/H3 NOT VULNERABLE (production controller blocks the cut)");
        }
    }

    /// @notice A (supporting): the normal lender path. A vault lender targets the
    ///         same healthy borrower through vault.settle(). The vault cuts
    ///         personal slices only, so this must revert NothingSettled().
    function test_productionController_vaultSettle_healthyBorrower() public {
        _seedLenderAndBorrower();

        uint256 ltvBefore = _ltv(BORROWER);
        console2.log("borrower LTV (WAD)", ltvBefore);
        require(ltvBefore > 0 && ltvBefore < deployed.params.lltv, "setup: borrower must be healthy");

        SettlementQuote memory quote = deployed.controller.settlementFor(BORROWER, 0);
        console2.log("personal slice borrowShares:", quote.personal.borrowShares);
        require(quote.personal.borrowShares == 0, "setup: healthy borrower must have zero personal slice");

        address[] memory borrowers = new address[](1);
        borrowers[0] = BORROWER;
        address receiver = makeAddr("proof.receiver");

        vm.prank(LENDER);
        try deployed.vault.settle(lenderShares, borrowers, receiver, LENDER) returns (
            uint256 sharesBurned, uint256 collateralSeized, uint256 debtCanceled
        ) {
            console2.log("vault.settle SUCCEEDED (unexpected)");
            console2.log("shares burned:", sharesBurned);
            console2.log("collateral seized:", collateralSeized);
            console2.log("debt canceled:", debtCanceled);
            assertGt(collateralSeized, 0, "vault path also seizes a healthy borrower: H1/H3 CONFIRMED (vault path)");
            console2.log("VERDICT: H1/H3 CONFIRMED (vault path)");
        } catch (bytes memory ret) {
            bytes4 sel = _revertSelector(ret);
            console2.log("vault.settle REVERTED, selector:");
            console2.logBytes4(sel);
            assertEq(
                sel,
                ILidoLendERC4626.NothingSettled.selector,
                "unexpected revert: vault should cut nothing (NothingSettled)"
            );
            console2.log("VERDICT: vault path SAFE (NothingSettled: personal slice is zero)");
        }
    }
}

contract SettleHealthyBorrowerProofWethWstethForkTest is SettleHealthyBorrowerProofForkBase("weth-wsteth") {}
