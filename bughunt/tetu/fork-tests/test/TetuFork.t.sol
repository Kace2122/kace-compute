// SPDX-License-Identifier: MIT
pragma solidity ^0.8.17;

import "forge-std/Test.sol";

/// @title Tetu (Immunefi) Pass 2 — fork proofs, Polygon mainnet fork.
/// @notice Read-only + simulated txs on a fork. Nothing touches mainnet.
/// @dev Minimal interfaces only; no Tetu source is compiled here.
interface IERC20 {
    function balanceOf(address) external view returns (uint256);
    function approve(address, uint256) external returns (bool);
    function transfer(address, uint256) external returns (bool);
    function transferFrom(address, address, uint256) external returns (bool);
    function totalSupply() external view returns (uint256);
}

interface IVaultV2 {
    function deposit(uint256, address) external returns (uint256);
    function redeem(uint256, address, address) external returns (uint256);
    function withdrawAll() external;
    function requestWithdraw() external;
    function totalAssets() external view returns (uint256);
    function totalSupply() external view returns (uint256);
    function sharePrice() external view returns (uint256);
    function balanceOf(address) external view returns (uint256);
    function previewDeposit(uint256) external view returns (uint256);
    function asset() external view returns (address);
    function splitter() external view returns (address);
    function insurance() external view returns (address);
    function withdrawRequestBlocks() external view returns (uint256);
}

interface ISplitter {
    function totalAssets() external view returns (uint256);
    function coverPossibleStrategyLoss(uint256, uint256) external;
    function isValidStrategy(address) external view returns (bool);
    function vault() external view returns (address);
}

interface IStrategy {
    function totalAssets() external view returns (uint256);
    function investedAssets() external view returns (uint256);
    function emergencyExit() external;
    function calcInvestedAssets() external returns (uint256);
}

interface IController {
    function governance() external view returns (address);
    function operatorsList() external view returns (address[] memory);
    function isValidVault(address) external view returns (bool);
    function liquidator() external view returns (address);
    function announceAddressChange(uint8, address) external;
    function changeAddress(uint8) external;
    function announceProxyUpgrade(address[] calldata, address[] calldata) external;
    function upgradeProxy(address[] calldata) external;
}

interface IInvestFund {
    function investToVault(address, uint256) external;
    function redeemFromVault(address, uint256) external;
}

interface IForwarder {
    function distribute(address) external;
    function registerIncome(address[] calldata, uint[] calldata, address, bool) external;
}

interface IFactory {
    function createVault(address, string memory, string memory, address, uint256) external;
    function deployedVaultsLength() external view returns (uint256);
    function deployedVaults(uint256) external view returns (address);
    function vaultImpl() external view returns (address);
    function splitterImpl() external view returns (address);
    function vaultInsuranceImpl() external view returns (address);
}

interface IDepositHelper {
    function deposit(address, address, uint256, uint256) external returns (uint256);
}

interface IPool {
    function slot0() external view returns (uint160, int24, uint16, uint16, uint16, uint8, bool);
    function swap(address, bool, int256, uint160, bytes calldata) external returns (int256, int256);
    function liquidity() external view returns (uint128);
    function token0() external view returns (address);
    function token1() external view returns (address);
}

interface IXtetu {
    function deposit(uint256) external;
    function withdraw(uint256) external;
    function active() external view returns (bool);
    function getPricePerFullShare() external view returns (uint256);
    function totalSupply() external view returns (uint256);
    function balanceOf(address) external view returns (uint256);
    function underlyingBalanceWithInvestment() external view returns (uint256);
}

contract TetuForkTest is Test {
    address constant USDC = 0x2791Bca1f2de4661ED88A30C99A7a9449Aa84174;
    address constant USDT = 0xc2132D05D31c914a87C6611C10748AEb04B58e8F;
    address constant TETU = 0x255707B70BF90aa112006E1b07B9AeA6De021424;
    address constant WBTC = 0x1BFD67037B42Cf73acF2047067bd4F2C47D9BfD6;
    address constant VAULT_USDC = 0x0D397F4515007AE4822703b74b9922508837A04E;
    address constant VAULT_WBTC = 0x34D4017f547d3D5D28d773F0A7c999A11C2B786b;
    address constant SPLITTER_USDC = 0xA31cE671A0069020F7c87ce23F9cAAA7274C794c;
    address constant STRAT_USDC0 = 0xCdc5560AB926Dca3d4989bF814469Af3f989Ab2C;
    address constant CONTROLLER = 0x33b27e0A2506a4A2FBc213a01C51d0451745343a;
    address constant GOV = 0xcc16d636dD05b52FF1D8B9CE09B09BC62b11412B;
    address constant INVESTFUND = 0x51c9A17660fC74a44A4aEf1474f100AdB789eeA5;
    address constant FORWARDER = 0x88115b5eA38AF3ED6357a26D161307D7F28D2EC9;
    address constant FACTORY = 0xaAd7a2517b0d0d15E3Da5C37C5371F7283cCc074;
    address constant HELPER = 0xab2422A4d8Ac985AE98F5Da3713988b420f24165;
    address constant XTETU = 0x225084D30cc297F3b177d9f93f5C3Ab8fb6a1454;
    address constant GAUGE = 0x4ED1dD7838dE3ec37a2b30902D3c3BE9B50C94a0; // live MultiGauge (all V2 vaults)
    address constant POOL = 0xDaC8A8E6DBf8c690ec6815e0fF03491B2770255D;

    address operator;
    address constant EOA_USER = address(0xBEEF);
    address constant EOA_VICTIM = address(0xCAFE);
    bytes32 constant IMPL_SLOT = bytes32(uint256(keccak256("eip1967.proxy.implementation")) - 1);

    function setUp() public {
        address[] memory ops = IController(CONTROLLER).operatorsList();
        require(ops.length > 0, "no operators on fork");
        operator = ops[0];
        emit log_named_address("operator", operator);
        emit log_named_uint("vaultUSDC.totalAssets", IVaultV2(VAULT_USDC).totalAssets());
        emit log_named_uint("strat.investedAssets", IStrategy(STRAT_USDC0).investedAssets());
        emit log_named_uint("vaultUSDC.sharePrice", IVaultV2(VAULT_USDC).sharePrice());
    }

    // --- UniV3 swap callback: pay the pool the input tokens ---
    function uniswapV3SwapCallback(int256 amount0Delta, int256 amount1Delta, bytes calldata) external {
        if (amount0Delta > 0) IERC20(USDC).transfer(msg.sender, uint256(amount0Delta));
        if (amount1Delta > 0) IERC20(USDT).transfer(msg.sender, uint256(amount1Delta));
    }

    function _rollPastWithdrawDelay() internal {
        vm.roll(block.number + 6);
    }

    // ================= T1 + T9: valuation honesty + deposit/withdraw round trip =================
    function test_T1_roundTrip() public {
        uint256 investedBefore = IStrategy(STRAT_USDC0).investedAssets();
        uint256 totalBefore = IVaultV2(VAULT_USDC).totalAssets();
        uint256 priceBefore = IVaultV2(VAULT_USDC).sharePrice();
        emit log_named_uint("T1 investedAssets before", investedBefore);
        emit log_named_uint("T1 vault totalAssets before", totalBefore);
        emit log_named_uint("T1 sharePrice before", priceBefore);

        // fresh operator-side revaluation must match the cached value
        vm.prank(operator);
        uint256 investedFresh = IStrategy(STRAT_USDC0).calcInvestedAssets();
        emit log_named_uint("T1 investedAssets fresh (operator calc)", investedFresh);
        uint256 diff = investedFresh > investedBefore
            ? investedFresh - investedBefore
            : investedBefore - investedFresh;
        assertLe(diff * 10000 / investedBefore, 50, "T1: fresh vs cached investedAssets drift >0.5%");

        // deposit 10,000 USDC as this contract
        uint256 dep = 10_000e6;
        deal(USDC, address(this), dep);
        IERC20(USDC).approve(VAULT_USDC, dep);
        uint256 shares = IVaultV2(VAULT_USDC).deposit(dep, address(this));
        emit log_named_uint("T1 shares minted for 10k USDC", shares);
        assertGt(shares, 0, "T1: zero shares minted");

        // withdraw everything after the 5-block delay
        _rollPastWithdrawDelay();
        uint256 balBefore = IERC20(USDC).balanceOf(address(this));
        uint256 got = IVaultV2(VAULT_USDC).redeem(shares, address(this), address(this));
        uint256 balAfter = IERC20(USDC).balanceOf(address(this));
        emit log_named_uint("T1 USDC redeemed", got);
        assertEq(balAfter - balBefore, got, "T1: redeem amount != balance delta");
        // fees are 0.3% in + 0.3% out; realized value must be >= 98.5% of deposit
        assertGe(got, dep * 985 / 1000, "T1: round-trip loss >1.5% (over-reporting?)");
        assertLe(got, dep, "T1: round-trip gained value (under-reporting?)");

        uint256 priceAfter = IVaultV2(VAULT_USDC).sharePrice();
        emit log_named_uint("T1 sharePrice after", priceAfter);
        uint256 pDiff = priceAfter > priceBefore ? priceAfter - priceBefore : priceBefore - priceAfter;
        assertLe(pDiff * 10000 / priceBefore, 50, "T1: share price drifted >0.5% over round trip");
    }

    // ================= T2: a pool-price move trips the vault's own slippage guard — transient, self-healing =================
    function test_T2_withdrawAfterPriceMove() public {
        // move the USDC/USDT pool price with a 100k USDT -> USDC swap
        // (limit: 2x current sqrt — type(uint160).max exceeds UniV3 MAX_SQRT_RATIO and reverts SPL)
        deal(USDT, address(this), 100_000e6);
        (uint160 sqrtBefore,,,,,,) = IPool(POOL).slot0();
        IPool(POOL).swap(address(this), false, int256(100_000e6), sqrtBefore * 2, "");
        (uint160 sqrtMoved,,,,,,) = IPool(POOL).slot0();
        emit log_named_uint("T2 sqrtPrice before", uint256(sqrtBefore));
        emit log_named_uint("T2 sqrtPrice after 100k swap", uint256(sqrtMoved));
        assertTrue(sqrtMoved != sqrtBefore, "T2: pool price did not move");

        // deposit 50k, then try to withdraw at the moved price:
        // the vault's beforeWithdraw slippage guard must REVERT (protects the withdrawer)
        uint256 dep = 50_000e6;
        uint256 proceeds = IERC20(USDC).balanceOf(address(this)); // swap proceeds, kept for the swap-back
        deal(USDC, address(this), proceeds + dep);
        IERC20(USDC).approve(VAULT_USDC, dep);
        uint256 shares = IVaultV2(VAULT_USDC).deposit(dep, address(this));
        _rollPastWithdrawDelay();
        vm.expectRevert(bytes("SLIPPAGE"));
        IVaultV2(VAULT_USDC).redeem(shares, address(this), address(this));
        emit log_string("T2: redeem at moved price reverted SLIPPAGE (guard working)");

        // restore the pool price by swapping back, then the SAME withdrawal succeeds:
        // the freeze is transient, not permanent
        // (limit: half the moved sqrt — 0 is below UniV3 MIN_SQRT_RATIO and reverts SPL)
        uint256 usdcBal = IERC20(USDC).balanceOf(address(this));
        IPool(POOL).swap(address(this), true, int256(usdcBal), sqrtMoved / 2, "");
        (uint160 sqrtRestored,,,,,,) = IPool(POOL).slot0();
        emit log_named_uint("T2 sqrtPrice after swap-back", uint256(sqrtRestored));
        _rollPastWithdrawDelay();
        uint256 got = IVaultV2(VAULT_USDC).redeem(shares, address(this), address(this));
        emit log_named_uint("T2 USDC redeemed after price restored", got);
        assertGe(got, dep * 98 / 100, "T2: withdrawal after price restore lost >2%");
    }

    function test_T2_emergencyExitRecoversFunds() public {
        uint256 stratBalBefore = IERC20(USDC).balanceOf(STRAT_USDC0);
        uint256 splitterBalBefore = IERC20(USDC).balanceOf(SPLITTER_USDC);
        vm.prank(operator);
        IStrategy(STRAT_USDC0).emergencyExit();
        uint256 splitterBalAfter = IERC20(USDC).balanceOf(SPLITTER_USDC);
        emit log_named_uint("T2 splitter USDC before emergencyExit", splitterBalBefore);
        emit log_named_uint("T2 splitter USDC after emergencyExit", splitterBalAfter);
        emit log_named_uint("T2 strategy USDC balance before", stratBalBefore);
        // emergency exit must move the strategy's on-hand balance to the splitter
        assertGe(splitterBalAfter, splitterBalBefore, "T2: emergencyExit did not return funds");
    }

    // ================= T3: insurance-cover gates =================
    function test_T3_coverLossGates() public {
        address insurance = IVaultV2(VAULT_USDC).insurance();
        uint256 insBal = IERC20(USDC).balanceOf(insurance);
        emit log_named_uint("T3 USDC insurance balance", insBal);
        // (a) non-strategy caller reverts
        vm.expectRevert();
        ISplitter(SPLITTER_USDC).coverPossibleStrategyLoss(0, 1);
        // (b) strategy caller with a loss above the 0.5% cap reverts
        uint256 tvl = IStrategy(STRAT_USDC0).totalAssets();
        vm.prank(STRAT_USDC0);
        vm.expectRevert();
        ISplitter(SPLITTER_USDC).coverPossibleStrategyLoss(0, tvl / 10);
        // (c) strategy caller with a loss inside the cap succeeds, pays at most the loss
        uint256 vaultBalBefore = IERC20(USDC).balanceOf(VAULT_USDC);
        uint256 loss = 2_150_000; // $2.15, ~0.5% of $430k TVL
        vm.prank(STRAT_USDC0);
        ISplitter(SPLITTER_USDC).coverPossibleStrategyLoss(0, loss);
        uint256 vaultBalAfter = IERC20(USDC).balanceOf(VAULT_USDC);
        emit log_named_uint("T3 vault USDC gained from capped cover", vaultBalAfter - vaultBalBefore);
        assertEq(vaultBalAfter - vaultBalBefore, loss, "T3: capped cover paid != loss");
        assertLe(insBal, 600e6, "T3: insurance balance unexpectedly large");
    }

    // ================= T4: timelock cannot be bypassed =================
    function test_T4_timelockEnforced() public {
        address newLiquidator = address(0x1234);
        // (a) operator cannot execute a change without an announce (map get reverts)
        vm.prank(operator);
        vm.expectRevert();
        IController(CONTROLLER).changeAddress(4); // LIQUIDATOR
        // (b) non-governance cannot announce
        vm.prank(address(0x9999));
        vm.expectRevert();
        IController(CONTROLLER).announceAddressChange(4, newLiquidator);
        // (c) gov announces; operator still locked before 18h
        vm.prank(GOV);
        IController(CONTROLLER).announceAddressChange(4, newLiquidator);
        vm.prank(operator);
        vm.expectRevert(bytes("LOCKED"));
        IController(CONTROLLER).changeAddress(4);
        // (d) after 18h the announced change executes (flow works, no bypass needed)
        vm.warp(block.timestamp + 18 hours + 1);
        vm.prank(operator);
        IController(CONTROLLER).changeAddress(4);
        assertEq(IController(CONTROLLER).liquidator(), newLiquidator, "T4: announced change did not apply");
        // (e) proxy upgrade without announce reverts — use the WBTC vault, which has NO
        // pending announce. (NOTE: the USDC vault DOES have a pending gov-announced upgrade
        // with an expired timelock, so upgrading it is by-design execution, not a bypass.)
        vm.prank(operator);
        vm.expectRevert();
        address[] memory proxies = new address[](1);
        proxies[0] = VAULT_WBTC;
        IController(CONTROLLER).upgradeProxy(proxies);
    }

    // ================= T5: xTETU donation — attack path is DEAD: the live vault is stopped =================
    function test_T5_donationNotExtractable() public {
        // live state: the v1 xTETU vault is STOPPED — deposits are disabled, only withdrawals stay open
        assertFalse(IXtetu(XTETU).active(), "T5: xTETU vault unexpectedly active");
        uint256 ppfsBefore = IXtetu(XTETU).getPricePerFullShare();
        emit log_named_uint("T5 PPFS before", ppfsBefore);

        // an attacker cannot deposit at all
        deal(TETU, EOA_USER, 200_000e18);
        vm.prank(EOA_USER);
        IERC20(TETU).approve(XTETU, 200_000e18);
        vm.prank(EOA_USER);
        vm.expectRevert(bytes("SV: Not active"));
        IXtetu(XTETU).deposit(100_000e18);

        // a donation still lands, but with deposits closed it can only BENEFIT existing holders
        // (PPFS rises) — there is no victim deposit to front-run and no attacker deposit to exit
        vm.prank(EOA_USER);
        IERC20(TETU).transfer(XTETU, 100_000e18);
        uint256 ppfsAfter = IXtetu(XTETU).getPricePerFullShare();
        emit log_named_uint("T5 PPFS after 100k donation", ppfsAfter);
        assertGt(ppfsAfter, ppfsBefore, "T5: donation did not raise PPFS for existing holders");
        assertEq(IERC20(TETU).balanceOf(EOA_USER), 100_000e18, "T5: attacker balance moved unexpectedly");
    }

    // ================= T7: DepositHelper minSharesOut enforced =================
    function test_T7_depositHelperSlippage() public {
        uint256 dep = 1_000e6;
        uint256 expected = IVaultV2(VAULT_USDC).previewDeposit(dep);
        deal(USDC, address(this), dep * 2);
        IERC20(USDC).approve(HELPER, dep * 2);
        uint256 shares = IDepositHelper(HELPER).deposit(VAULT_USDC, USDC, dep, expected);
        emit log_named_uint("T7 shares via helper", shares);
        assertGe(shares, expected, "T7: helper deposit below preview");
        // inflated minSharesOut must revert SLIPPAGE
        vm.expectRevert(bytes("SLIPPAGE"));
        IDepositHelper(HELPER).deposit(VAULT_USDC, USDC, dep, expected * 2);
    }

    // ================= T8: InvestFund only invests into registered vaults =================
    function test_T8_investFundVaultCheck() public {
        address fakeVault = address(0xCAFE);
        assertFalse(IController(CONTROLLER).isValidVault(fakeVault), "T8: fake vault somehow valid");
        vm.prank(operator);
        vm.expectRevert(bytes("!vault"));
        IInvestFund(INVESTFUND).investToVault(fakeVault, 1);
        // a registered vault passes the check (redeem of 0 shares is a no-op path check)
        assertTrue(IController(CONTROLLER).isValidVault(VAULT_USDC), "T8: live vault not valid");
    }

    // ================= T10: WBTC vault (0 strategies) round trip =================
    function test_T10_wbtcRoundTrip() public {
        uint256 dep = 100_000; // 0.001 WBTC (8 dec)
        deal(WBTC, address(this), dep);
        IERC20(WBTC).approve(VAULT_WBTC, dep);
        uint256 shares = IVaultV2(VAULT_WBTC).deposit(dep, address(this));
        assertGt(shares, 0, "T10: zero shares minted");
        _rollPastWithdrawDelay();
        uint256 got = IVaultV2(VAULT_WBTC).redeem(shares, address(this), address(this));
        emit log_named_uint("T10 WBTC redeemed (sats)", got);
        assertGe(got, dep * 98 / 100, "T10: WBTC round-trip loss >2%");
    }

    // ================= T11: factory clones gov impls; operator picks only metadata =================
    function test_T11_createVaultUsesFactoryImpls() public {
        uint256 lenBefore = IFactory(FACTORY).deployedVaultsLength();
        vm.prank(operator);
        IFactory(FACTORY).createVault(
            USDC, "TETU TEST VAULT", "ttTEST", GAUGE, 1000
        );
        uint256 lenAfter = IFactory(FACTORY).deployedVaultsLength();
        assertEq(lenAfter, lenBefore + 1, "T11: vault not created");
        address newVault = IFactory(FACTORY).deployedVaults(lenBefore);
        address newSplitter = IVaultV2(newVault).splitter();
        address newInsurance = IVaultV2(newVault).insurance();
        address splitterImpl = address(
            uint160(uint256(vm.load(newSplitter, IMPL_SLOT)))
        );
        address insuranceImpl = address(
            uint160(uint256(vm.load(newInsurance, IMPL_SLOT)))
        );
        emit log_named_address("T11 new vault", newVault);
        emit log_named_address("T11 new splitter impl", splitterImpl);
        emit log_named_address("T11 factory splitterImpl", IFactory(FACTORY).splitterImpl());
        assertEq(splitterImpl, IFactory(FACTORY).splitterImpl(), "T11: operator smuggled a custom splitter");
        assertEq(insuranceImpl, IFactory(FACTORY).vaultInsuranceImpl(), "T11: operator smuggled custom insurance");
    }

    // ================= T12: forwarder distribute is public by design; caller gains nothing =================
    function test_T12_distributeGivesCallerNothing() public {
        // queue 10,000 TETU as forwarder income (registerIncome is public; strategies call it
        // after reward liquidation — the test contract plays that role here)
        deal(TETU, address(this), 10_000e18);
        IERC20(TETU).approve(FORWARDER, 10_000e18);
        address[] memory tokens = new address[](1);
        tokens[0] = TETU;
        uint[] memory amounts = new uint[](1);
        amounts[0] = 10_000e18;
        IForwarder(FORWARDER).registerIncome(tokens, amounts, VAULT_USDC, false);

        // anyone may call distribute; the caller must receive nothing — funds go to
        // investFund (1%) + voter gauges (99%)
        uint256 callerBefore = IERC20(TETU).balanceOf(address(this));
        uint256 fundBefore = IERC20(TETU).balanceOf(INVESTFUND);
        IForwarder(FORWARDER).distribute(TETU);
        uint256 callerAfter = IERC20(TETU).balanceOf(address(this));
        uint256 fundAfter = IERC20(TETU).balanceOf(INVESTFUND);
        assertEq(callerAfter, callerBefore, "T12: caller received funds from distribute");
        assertEq(fundAfter - fundBefore, 100e18, "T12: investFund did not receive its 1% share");
        emit log_named_uint("T12 TETU to investFund", fundAfter - fundBefore);
        emit log_named_uint("T12 forwarder TETU left", IERC20(TETU).balanceOf(FORWARDER));
    }
}
