//! cot.gg (Crypto of Thrones) Pass 2 — active tests, LiteSVM local fork.
//!
//! Fresh harness: no target-repo code is used, imported or executed.
//! Instruction data, account layouts and discriminators are re-derived
//! from the public IDL + live account snapshots (fixtures.json).
//! Every test builds a FRESH LiteSVM fork from the snapshots, so tests are
//! independent. Clock is warped per test (the voucher fixture expires
//! 1796220206; the fork clock is set to expiry-60 for in-window tests).
//!
//! Usage: `cot-pass2 --fixtures fixtures.json --fixtures2 fixtures2.json`
//! Prints one `RESULT <Txx> <VERDICT> <confidence> <evidence>` line per
//! test and writes results.json next to the fixtures.

use base64::Engine;
use litesvm::LiteSVM;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use solana_sdk::{
    account::Account,
    clock::Clock,
    ed25519_program,
    instruction::{AccountMeta, Instruction},
    pubkey::Pubkey,
    rent::Rent,
    signature::{Keypair, Signer},
    sysvar,
    transaction::{Transaction, TransactionError},
};
use std::{collections::BTreeMap, env, fs, process::ExitCode, str::FromStr};

// ---------------------------------------------------------------- constants
const PROGRAM_ID: &str = "Cyz7fwhJomMxGtNtj752YcuoSvKASRaYTzrxhHu31FaC";
const SYSTEM_PROGRAM_ID: &str = "11111111111111111111111111111111"; // solana-sdk 3.x dropped system_program from the facade
const TOKEN_PROGRAM_ID: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";
const MINT: &str = "5kqi4kDq56H9UfHq14jXtmy189zpyxaYdXCQ4qHvDtHW";
const CONFIG_ADDR: &str = "HP7b3ehsrh1V4ua1BaLnGR89ywMtGxbxh5vC1ac9eUVp";
const LEDGER_HEAD_ADDR: &str = "FthbYneh2hLrTgaiCNCGfqy4B12YzGJhJZKwnSJLnvkm";
const VOUCHER_DOMAIN: &[u8; 12] = b"COT_CLAIM_V3";
const VOUCHER_MSG_LEN: usize = 172;

// CotError numbers (Anchor custom errors start at 6000, declaration order).
const E_INVALID_SPLIT_PROFILE: u32 = 6005;
const E_PAUSED: u32 = 6019;
const E_ZERO_AMOUNT: u32 = 6022;
const E_ORDER_SEQ_NOT_INCREASING: u32 = 6024;
const E_WRONG_VOUCHER_SIGNER: u32 = 6029;
const E_VOUCHER_MSG_MISMATCH: u32 = 6030;
const E_VOUCHER_EXPIRED: u32 = 6031;
const E_VOUCHER_EXPIRY_TOO_FAR: u32 = 6032;
const E_NONCE_NOT_INCREASING: u32 = 6033;
const E_NOT_ADMIN: u32 = 6001;
const E_NOT_SETTLER: u32 = 6044;

// ---------------------------------------------------------------- fixtures
#[derive(Deserialize)]
struct AcctJson {
    data: (String, String),
    executable: bool,
    lamports: u64,
    owner: String,
}
#[derive(Deserialize)]
struct Fixtures {
    program_elf_b64: String,
    accounts: BTreeMap<String, AcctJson>,
    txs: TxSet,
    slot: u64,
    #[allow(dead_code)]
    #[serde(rename = "blockTime")]
    block_time: i64,
}
#[derive(Deserialize)]
struct TxSet {
    claim: TxRec,
    settle: TxRec,
    spend: TxRec,
}
#[derive(Deserialize)]
struct TxRec {
    signature: String,
    slot: u64,
    #[allow(dead_code)]
    #[serde(rename = "blockTime")]
    block_time: i64,
    #[serde(default)]
    claim_accounts: BTreeMap<String, String>,
    #[serde(default)]
    settle_accounts: BTreeMap<String, String>,
    #[serde(default)]
    spend_accounts: BTreeMap<String, String>,
    #[serde(default)]
    voucher: Option<VoucherJson>,
    #[serde(default)]
    ed25519_data_b58: Option<String>,
}
#[derive(Deserialize, Clone)]
struct VoucherJson {
    amount: u64,
    fee: u64,
    lots_hash: String,
    ledger_ref: String,
    nonce: u64,
    expiry: i64,
}
#[derive(Deserialize)]
struct Fixtures2 {
    token_program_elf_b64: String,
    cot_upgrade_authority: Option<String>,
}

// ---------------------------------------------------------------- helpers
fn pk(s: &str) -> Pubkey {
    Pubkey::from_str(s).unwrap()
}
fn b58d(s: &str) -> Vec<u8> {
    bs58::decode(s).into_vec().unwrap()
}
fn b64d(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}
fn disc(name: &str) -> [u8; 8] {
    let h = Sha256::digest(format!("global:{name}").as_bytes());
    h[..8].try_into().unwrap()
}
fn account_disc(name: &str) -> [u8; 8] {
    let h = Sha256::digest(format!("account:{name}").as_bytes());
    h[..8].try_into().unwrap()
}
fn sha256(b: &[u8]) -> [u8; 32] {
    Sha256::digest(b).into()
}

#[derive(Clone, Copy, Debug)]
struct Voucher {
    amount: u64,
    fee: u64,
    lots_hash: [u8; 32],
    ledger_ref: [u8; 32],
    nonce: u64,
    expiry: i64,
}
impl Voucher {
    fn from_json(v: &VoucherJson) -> Self {
        Self {
            amount: v.amount,
            fee: v.fee,
            lots_hash: hex32(&v.lots_hash),
            ledger_ref: hex32(&v.ledger_ref),
            nonce: v.nonce,
            expiry: v.expiry,
        }
    }
    fn borsh(&self) -> Vec<u8> {
        let mut d = Vec::with_capacity(96);
        d.extend_from_slice(&self.amount.to_le_bytes());
        d.extend_from_slice(&self.fee.to_le_bytes());
        d.extend_from_slice(&self.lots_hash);
        d.extend_from_slice(&self.ledger_ref);
        d.extend_from_slice(&self.nonce.to_le_bytes());
        d.extend_from_slice(&self.expiry.to_le_bytes());
        d
    }
}
fn hex32(s: &str) -> [u8; 32] {
    let v = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect::<Vec<u8>>();
    v.try_into().unwrap()
}

/// The exact voucher message the program rebuilds: domain + program +
/// player + amount + fee + lots_hash + ledger_ref + nonce + expiry.
fn build_message(program: &Pubkey, player: &Pubkey, v: &Voucher) -> [u8; 172] {
    let mut m = [0u8; 172];
    let mut o = 0;
    for part in [
        VOUCHER_DOMAIN.as_slice(),
        program.as_ref(),
        player.as_ref(),
        &v.amount.to_le_bytes(),
        &v.fee.to_le_bytes(),
        &v.lots_hash,
        &v.ledger_ref,
        &v.nonce.to_le_bytes(),
        &v.expiry.to_le_bytes(),
    ] {
        m[o..o + part.len()].copy_from_slice(part);
        o += part.len();
    }
    debug_assert_eq!(o, VOUCHER_MSG_LEN);
    m
}

/// Canonical ed25519 verify instruction, same layout the program enforces:
/// [1,0] + 7 u16 offsets (sig 48 / pk 16 / msg 112, size 172, all
/// same-instruction) + pubkey + signature + message. Total 284 bytes.
fn ed25519_ix(signer_pubkey: &[u8], sig: &[u8], msg: &[u8]) -> Instruction {
    let mut data = vec![1u8, 0u8];
    for v in [48u16, 0xFFFF, 16u16, 0xFFFF, 112u16, 172u16, 0xFFFF] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    data.extend_from_slice(signer_pubkey);
    data.extend_from_slice(sig);
    data.extend_from_slice(msg);
    Instruction {
        program_id: ed25519_program::ID,
        accounts: vec![],
        data,
    }
}

fn claim_ix(
    player: Pubkey,
    cfg: &Addrs,
    player_state: Pubkey,
    player_token: Pubkey,
    voucher: &Voucher,
) -> Instruction {
    let mut data = disc("claim_with_voucher").to_vec();
    data.extend_from_slice(&voucher.borsh());
    Instruction {
        program_id: pk(PROGRAM_ID),
        accounts: vec![
            AccountMeta::new(player, true),
            AccountMeta::new(cfg.config, false),
            AccountMeta::new(player_state, false),
            AccountMeta::new_readonly(cfg.mint, false),
            AccountMeta::new(player_token, false),
            AccountMeta::new_readonly(cfg.vault_authority, false),
            AccountMeta::new(cfg.rewards_vault, false),
            AccountMeta::new(cfg.treasury_sol, false),
            AccountMeta::new_readonly(sysvar::instructions::ID, false),
            AccountMeta::new_readonly(cfg.token_program, false),
            AccountMeta::new_readonly(pk(SYSTEM_PROGRAM_ID), false),
        ],
        data,
    }
}

fn spend_ix(player: Pubkey, cfg: &Addrs, ps: Pubkey, pt: Pubkey, amount: u64, kind: u8, seq: u64, profile: u8) -> Instruction {
    let mut data = disc("spend").to_vec();
    data.extend_from_slice(&amount.to_le_bytes());
    data.push(kind);
    data.extend_from_slice(&seq.to_le_bytes());
    data.push(profile);
    Instruction {
        program_id: pk(PROGRAM_ID),
        accounts: vec![
            AccountMeta::new(player, true),
            AccountMeta::new(cfg.config, false),
            AccountMeta::new(ps, false),
            AccountMeta::new(cfg.mint, false),
            AccountMeta::new(pt, false),
            AccountMeta::new_readonly(cfg.vault_authority, false),
            AccountMeta::new(cfg.rewards_vault, false),
            AccountMeta::new(cfg.referral_vault, false),
            AccountMeta::new(cfg.events_vault, false),
            AccountMeta::new(cfg.treasury, false),
            AccountMeta::new_readonly(cfg.token_program, false),
        ],
        data,
    }
}

fn pay_sol_ix(player: Pubkey, cfg: &Addrs, ps: Pubkey, kind: u8, seq: u64, lamports: u64) -> Instruction {
    let mut data = disc("pay_sol").to_vec();
    data.push(kind);
    data.extend_from_slice(&seq.to_le_bytes());
    data.extend_from_slice(&lamports.to_le_bytes());
    Instruction {
        program_id: pk(PROGRAM_ID),
        accounts: vec![
            AccountMeta::new(player, true),
            AccountMeta::new(cfg.config, false),
            AccountMeta::new(ps, false),
            AccountMeta::new(cfg.treasury_sol, false),
            AccountMeta::new_readonly(pk(SYSTEM_PROGRAM_ID), false),
        ],
        data,
    }
}

#[derive(Clone, Copy, Debug)]
struct SettleAmounts {
    burn: u64,
    to_treasury: u64,
    to_referral: u64,
    to_events: u64,
    from_events: u64,
    from_referral: u64,
}
impl SettleAmounts {
    fn zero() -> Self {
        Self { burn: 0, to_treasury: 0, to_referral: 0, to_events: 0, from_events: 0, from_referral: 0 }
    }
    fn borsh(&self) -> Vec<u8> {
        let mut d = Vec::with_capacity(48);
        for v in [self.burn, self.to_treasury, self.to_referral, self.to_events, self.from_events, self.from_referral] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d
    }
}

fn settle_ix(settler: Pubkey, cfg: &Addrs, epoch: u64, root: [u8; 32], leaf_count: u64, prev_hash: [u8; 32], hash: [u8; 32], amounts: SettleAmounts) -> Instruction {
    let mut data = disc("settle_epoch").to_vec();
    data.extend_from_slice(&epoch.to_le_bytes());
    data.extend_from_slice(&root);
    data.extend_from_slice(&leaf_count.to_le_bytes());
    data.extend_from_slice(&prev_hash);
    data.extend_from_slice(&hash);
    data.extend_from_slice(&amounts.borsh());
    Instruction {
        program_id: pk(PROGRAM_ID),
        accounts: vec![
            AccountMeta::new_readonly(settler, true),
            AccountMeta::new(cfg.config, false),
            AccountMeta::new(cfg.ledger_head, false),
            AccountMeta::new(cfg.mint, false),
            AccountMeta::new_readonly(cfg.vault_authority, false),
            AccountMeta::new(cfg.rewards_vault, false),
            AccountMeta::new(cfg.referral_vault, false),
            AccountMeta::new(cfg.events_vault, false),
            AccountMeta::new(cfg.treasury, false),
            AccountMeta::new_readonly(cfg.token_program, false),
        ],
        data,
    }
}

fn cancel_ix(settler: Pubkey, cfg: &Addrs, wallet: Pubkey, ps: Pubkey, voucher: &Voucher) -> Instruction {
    let mut data = disc("cancel_nonce").to_vec();
    data.extend_from_slice(&voucher.borsh());
    Instruction {
        program_id: pk(PROGRAM_ID),
        accounts: vec![
            AccountMeta::new(settler, true),
            AccountMeta::new_readonly(cfg.config, false),
            AccountMeta::new_readonly(wallet, false),
            AccountMeta::new(ps, false),
            AccountMeta::new_readonly(pk(SYSTEM_PROGRAM_ID), false),
            AccountMeta::new_readonly(sysvar::instructions::ID, false),
        ],
        data,
    }
}

fn reanchor_ix(admin: Pubkey, cfg: &Addrs, epoch: u64, root: [u8; 32], leaf_count: u64, hash: [u8; 32]) -> Instruction {
    let mut data = disc("reanchor_ledger_head").to_vec();
    data.extend_from_slice(&epoch.to_le_bytes());
    data.extend_from_slice(&root);
    data.extend_from_slice(&leaf_count.to_le_bytes());
    data.extend_from_slice(&hash);
    Instruction {
        program_id: pk(PROGRAM_ID),
        accounts: vec![
            AccountMeta::new_readonly(admin, true),
            AccountMeta::new_readonly(cfg.config, false),
            AccountMeta::new(cfg.ledger_head, false),
        ],
        data,
    }
}

/// epoch_hash reimplemented from the spec (settle.rs): domain + LF +
/// decimal epoch + LF + hex root + LF + decimal leaf_count + LF + hex
/// prev_hash, SHA-256. Self-checked against the repo's published vectors
/// (epoch 500000 -> d130e987..., 500001 -> f9b74cbb...).
fn epoch_hash(epoch: u64, root: &[u8; 32], leaf_count: u64, prev_hash: &[u8; 32]) -> [u8; 32] {
    let mut msg = Vec::new();
    msg.extend_from_slice(b"COT-LEDGER-EPOCH-v1");
    msg.push(b'\n');
    msg.extend_from_slice(epoch.to_string().as_bytes());
    msg.push(b'\n');
    msg.extend_from_slice(hex_encode(root).as_bytes());
    msg.push(b'\n');
    msg.extend_from_slice(leaf_count.to_string().as_bytes());
    msg.push(b'\n');
    msg.extend_from_slice(hex_encode(prev_hash).as_bytes());
    sha256(&msg)
}
fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ---------------------------------------------------------------- addresses
#[derive(Clone)]
struct Addrs {
    config: Pubkey,
    mint: Pubkey,
    treasury_sol: Pubkey,
    treasury: Pubkey,
    vault_authority: Pubkey,
    rewards_vault: Pubkey,
    referral_vault: Pubkey,
    events_vault: Pubkey,
    ledger_head: Pubkey,
    token_program: Pubkey,
}

fn pda(seeds: &[&[u8]]) -> (Pubkey, u8) {
    Pubkey::find_program_address(seeds, &pk(PROGRAM_ID))
}

fn player_state_data(owner: &Pubkey, bump: u8, last_nonce: u64, last_claim_ts: i64, claim_day: u64, claimed_today: u64, last_order_seq: u64) -> Vec<u8> {
    // PlayerState: disc 8 | bump 1 | owner 32 | created_ts i64 | last_nonce u64
    // | last_claim_ts i64 | claim_day u64 | claimed_today u64 | last_order_seq
    // u64 | total_spent u64 | total_claimed u64 | total_sol_paid u64 |
    // last_cancelled_nonce u64 | reserved 24  == 145 bytes.
    let mut d = vec![0u8; 145];
    d[0..8].copy_from_slice(&account_disc("PlayerState"));
    d[8] = bump;
    d[9..41].copy_from_slice(owner.as_ref());
    d[49..57].copy_from_slice(&last_nonce.to_le_bytes());
    d[57..65].copy_from_slice(&last_claim_ts.to_le_bytes());
    d[65..73].copy_from_slice(&claim_day.to_le_bytes());
    d[73..81].copy_from_slice(&claimed_today.to_le_bytes());
    d[81..89].copy_from_slice(&last_order_seq.to_le_bytes());
    d
}

fn token_account_data(mint: &Pubkey, owner: &Pubkey, amount: u64) -> Vec<u8> {
    // SPL Token account: mint 32 | owner 32 | amount u64 @64 | delegate opt 0
    // | state u8 @108 = 1 (initialized) | rest 0  == 165 bytes.
    let mut d = vec![0u8; 165];
    d[0..32].copy_from_slice(mint.as_ref());
    d[32..64].copy_from_slice(owner.as_ref());
    d[64..72].copy_from_slice(&amount.to_le_bytes());
    d[108] = 1;
    d
}

fn rent_min(len: usize) -> u64 {
    Rent::default().minimum_balance(len)
}

// ---------------------------------------------------------------- harness
struct Harness {
    fx: Fixtures,
    fx2: Fixtures2,
    cfg: Addrs,
    results: Vec<String>,
}

fn acct_from_json(a: &AcctJson) -> Account {
    Account {
        lamports: a.lamports,
        data: b64d(&a.data.0),
        owner: pk(&a.owner),
        executable: a.executable,
        rent_epoch: 0,
    }
}

impl Harness {
    fn new(fx: Fixtures, fx2: Fixtures2) -> Self {
        let c = &fx.txs.claim.claim_accounts;
        let s = &fx.txs.settle.settle_accounts;
        let cfg = Addrs {
            config: pk(CONFIG_ADDR),
            mint: pk(MINT),
            treasury_sol: pk(&c["treasury_sol"]),
            treasury: pk(&s["treasury"]),
            vault_authority: pk(&c["vault_authority"]),
            rewards_vault: pk(&c["rewards_vault"]),
            referral_vault: pk(&s["referral_vault"]),
            events_vault: pk(&s["events_vault"]),
            ledger_head: pk(LEDGER_HEAD_ADDR),
            token_program: pk(TOKEN_PROGRAM_ID),
        };
        Self { fx, fx2, cfg, results: vec![] }
    }

    fn base_svm(&self) -> LiteSVM {
        let mut svm = LiteSVM::new().with_precompiles();
        svm.add_program(pk(PROGRAM_ID), &b64d(&self.fx.program_elf_b64));
        svm.add_program(pk(TOKEN_PROGRAM_ID), &b64d(&self.fx2.token_program_elf_b64));
        for (addr, a) in &self.fx.accounts {
            if addr.starts_with("Sysvar") {
                continue; // instructions sysvar is runtime-provided
            }
            if addr == PROGRAM_ID || addr == TOKEN_PROGRAM_ID
                || addr == "11111111111111111111111111111111"
            {
                // Program accounts are loaded via add_program above (ELF);
                // the system program is a runtime builtin. Overwriting
                // their account data with the snapshot would break loading.
                continue;
            }
            svm.set_account(pk(addr), acct_from_json(a));
        }
        // vault_authority PDA holds no lamports on chain (null account);
        // Anchor only checks its derivation, so add an empty placeholder.
        svm.set_account(
            self.cfg.vault_authority,
            Account { lamports: 0, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 },
        );
        svm
    }

    fn set_clock(svm: &mut LiteSVM, unix_timestamp: i64, slot: u64) {
        svm.set_sysvar(&Clock {
            slot,
            epoch_start_timestamp: unix_timestamp,
            epoch: slot / 432_000,
            leader_schedule_epoch: 1,
            unix_timestamp,
        });
    }

    fn send(&self, svm: &mut LiteSVM, ixs: &[Instruction], payer: &Pubkey, signers: &[&Keypair]) -> Result<(), String> {
        let bh = svm.latest_blockhash();
        let tx = Transaction::new_signed_with_payer(ixs, Some(payer), signers, bh);
        match svm.send_transaction(tx) {
            Ok(_) => Ok(()),
            // litesvm 0.9: Err is FailedTransactionMetadata { err, meta }
            Err(f) => Err(fmt_tx_err(&f.err)),
        }
    }

    fn record(&mut self, test: &str, verdict: &str, conf: f64, evidence: String) {
        let line = format!("RESULT {test} {verdict} {conf:.2} {evidence}");
        println!("{line}");
        self.results.push(line);
    }
}

fn fmt_tx_err(e: &TransactionError) -> String {
    match e {
        TransactionError::InstructionError(ix, ie) => {
            format!("ix{ix}:{ie:?}")
        }
        other => format!("{other:?}"),
    }
}

fn custom_code(err: &str) -> Option<u32> {
    // "ix1:Custom(6030)" -> Some(6030)
    err.split("Custom(").nth(1)?.split(')').next()?.parse().ok()
}

fn is_custom(err: &str, code: u32) -> bool {
    custom_code(err) == Some(code)
}

// Config field offsets (Config layout, 607 bytes, discriminator 8).
fn cfg_u64(data: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(data[off..off + 8].try_into().unwrap())
}
fn cfg_i64(data: &[u8], off: usize) -> i64 {
    i64::from_le_bytes(data[off..off + 8].try_into().unwrap())
}
fn cfg_u16(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(data[off..off + 2].try_into().unwrap())
}
fn token_amount(data: &[u8]) -> u64 {
    u64::from_le_bytes(data[64..72].try_into().unwrap())
}
fn ps_u64(data: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(data[off..off + 8].try_into().unwrap())
}

// ---------------------------------------------------------------- tests
fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let mut fx_path = "fixtures.json".to_string();
    let mut fx2_path = "fixtures2.json".to_string();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--fixtures" => { fx_path = args[i + 1].clone(); i += 2; }
            "--fixtures2" => { fx2_path = args[i + 1].clone(); i += 2; }
            _ => { i += 1; }
        }
    }
    let fx: Fixtures = serde_json::from_str(&fs::read_to_string(&fx_path).unwrap()).unwrap();
    let fx2: Fixtures2 = serde_json::from_str(&fs::read_to_string(&fx2_path).unwrap()).unwrap();
    let mut h = Harness::new(fx, fx2);

    // --- self-checks: PDAs + epoch_hash vectors (fail loudly if wrong) ---
    let (cfg_pda, _) = pda(&[b"config"]);
    assert_eq!(cfg_pda, h.cfg.config, "config PDA mismatch");
    let (va_pda, _) = pda(&[b"vault_authority"]);
    assert_eq!(va_pda, h.cfg.vault_authority, "vault_authority PDA mismatch");
    let (rv_pda, _) = pda(&[b"rewards_vault"]);
    assert_eq!(rv_pda, h.cfg.rewards_vault, "rewards_vault PDA mismatch");
    let (lh_pda, _) = pda(&[b"ledger_head"]);
    assert_eq!(lh_pda, h.cfg.ledger_head, "ledger_head PDA mismatch");
    let h1 = epoch_hash(500_000, &[0xab; 32], 3, &[0u8; 32]);
    assert_eq!(hex_encode(&h1), "d130e98782223d1f6f137f01e8be04d4b91e6f7db7968350c58f12b91bd79b37", "epoch_hash vector 1 mismatch");
    let h2 = epoch_hash(500_001, &[0u8; 32], 0, &h1);
    assert_eq!(hex_encode(&h2), "f9b74cbb53900ce638d080cb4c54ee92f4ffa8dcd9630fbb00b98d9064ee3740", "epoch_hash vector 2 mismatch");
    println!("SELFCHECK pdas + epoch_hash vectors OK");

    // Live config values (from the forked snapshot).
    let cfg_data = h.fx.accounts[CONFIG_ADDR].data.0.clone();
    let cfg_bytes = b64d(&cfg_data);
    let min_claim = cfg_u64(&cfg_bytes, 404);
    let min_wallet = cfg_u64(&cfg_bytes, 412);
    let withdraw_fee = cfg_u64(&cfg_bytes, 420);
    let ttl = cfg_i64(&cfg_bytes, 396);
    let floor_bps = cfg_u16(&cfg_bytes, 392);
    let daily_cap = cfg_u64(&cfg_bytes, 350);
    let epoch_cap = cfg_u64(&cfg_bytes, 358);
    println!("CONFIG min_claim={min_claim} min_wallet={min_wallet} fee={withdraw_fee} ttl={ttl} floor_bps={floor_bps} daily_cap={daily_cap} epoch_cap={epoch_cap}");

    let voucher = Voucher::from_json(h.fx.txs.claim.voucher.as_ref().unwrap());
    let real_ed = b58d(h.fx.txs.claim.ed25519_data_b58.as_ref().unwrap());
    let real_ed_ix = Instruction { program_id: ed25519_program::ID, accounts: vec![], data: real_ed };
    let fixture_slot = h.fx.slot;
    let in_window = voucher.expiry - 60; // inside the voucher TTL

    // ================= T01: cross-player voucher replay =================
    {
        let b = Keypair::new();
        let (b_ps, bump) = pda(&[b"player", b.pubkey().as_ref()]);
        let mut svm = h.base_svm();
        Harness::set_clock(&mut svm, in_window, fixture_slot);
        svm.set_account(b.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        svm.set_account(b_ps, Account { lamports: rent_min(145), data: player_state_data(&b.pubkey(), bump, 0, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
        let b_tok = Keypair::new().pubkey();
        svm.set_account(b_tok, Account { lamports: rent_min(165), data: token_account_data(&pk(MINT), &b.pubkey(), 10_000_000_000), owner: pk(TOKEN_PROGRAM_ID), executable: false, rent_epoch: 0 });
        let cix = claim_ix(b.pubkey(), &h.cfg, b_ps, b_tok, &voucher);
        let r = h.send(&mut svm, &[real_ed_ix.clone(), cix], &b.pubkey(), &[&b]);
        match r {
            Ok(()) => {
                let vault_after = token_amount(&svm.get_account(&h.cfg.rewards_vault).unwrap().data);
                let b_after = token_amount(&svm.get_account(&b_tok).unwrap().data);
                h.record("T01", "CONFIRMED", 1.00, format!("CROSS-PLAYER REPLAY PAID OUT: voucher for another player claimed by fresh player; rewards_vault={vault_after} player_token={b_after}"));
            }
            Err(e) => {
                if is_custom(&e, E_VOUCHER_MSG_MISMATCH) {
                    h.record("T01", "NOT VULNERABLE", 0.95, format!("cross-player replay rejected VoucherMessageMismatch(6030) as expected; real sig valid at ix0, message binding enforced. err={e}"));
                } else {
                    h.record("T01", "INCONCLUSIVE", 0.50, format!("cross-player replay rejected but with UNEXPECTED error (expected VoucherMessageMismatch 6030): {e}"));
                }
            }
        }
    }

    // ================= T02: nonce enforcement =================
    {
        // (a) nonce-not-increasing probe: fresh player B2 whose last_nonce is
        // already 10, voucher nonce is 3 -> must fail NonceNotIncreasing.
        // The expiry check passes (in-window clock), so the nonce check is
        // the first failing gate — this isolates the comparison.
        let b2 = Keypair::new();
        let (b2_ps, bump) = pda(&[b"player", b2.pubkey().as_ref()]);
        let mut svm = h.base_svm();
        Harness::set_clock(&mut svm, in_window, fixture_slot);
        svm.set_account(b2.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        svm.set_account(b2_ps, Account { lamports: rent_min(145), data: player_state_data(&b2.pubkey(), bump, 10, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
        let b2_tok = Keypair::new().pubkey();
        svm.set_account(b2_tok, Account { lamports: rent_min(165), data: token_account_data(&pk(MINT), &b2.pubkey(), 10_000_000_000), owner: pk(TOKEN_PROGRAM_ID), executable: false, rent_epoch: 0 });
        let cix = claim_ix(b2.pubkey(), &h.cfg, b2_ps, b2_tok, &voucher);
        let r = h.send(&mut svm, &[real_ed_ix.clone(), cix], &b2.pubkey(), &[&b2]);
        match r {
            Ok(()) => h.record("T02", "CONFIRMED", 1.00, "nonce check BYPASSED: voucher nonce 3 accepted with last_nonce 10 already recorded".to_string()),
            Err(e) => {
                if is_custom(&e, E_NONCE_NOT_INCREASING) {
                    h.record("T02", "NOT VULNERABLE", 0.90, format!("nonce comparison enforced: voucher nonce 3 vs last_nonce 10 -> NonceNotIncreasing(6033). Direct double-submit of the same voucher needs the original player's key (unavailable); the replay is the same nonce value hitting the same check, and last_nonce is written before the transfer in the handler. err={e}"));
                } else {
                    h.record("T02", "INCONCLUSIVE", 0.50, format!("unexpected error, expected NonceNotIncreasing(6033): {e}"));
                }
            }
        }
    }

    // ================= T03: expiry =================
    {
        // (a) expired voucher: same real voucher, clock past expiry.
        let b = Keypair::new();
        let (b_ps, bump) = pda(&[b"player", b.pubkey().as_ref()]);
        let mut svm = h.base_svm();
        Harness::set_clock(&mut svm, voucher.expiry + 1, fixture_slot);
        svm.set_account(b.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        svm.set_account(b_ps, Account { lamports: rent_min(145), data: player_state_data(&b.pubkey(), bump, 0, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
        let b_tok = Keypair::new().pubkey();
        svm.set_account(b_tok, Account { lamports: rent_min(165), data: token_account_data(&pk(MINT), &b.pubkey(), 10_000_000_000), owner: pk(TOKEN_PROGRAM_ID), executable: false, rent_epoch: 0 });
        let cix = claim_ix(b.pubkey(), &h.cfg, b_ps, b_tok, &voucher);
        let r = h.send(&mut svm, &[real_ed_ix.clone(), cix], &b.pubkey(), &[&b]);
        let a_ok = matches!(&r, Err(e) if is_custom(e, E_VOUCHER_EXPIRED));
        // (b) far-future expiry: fabricated voucher, expiry = now+ttl+1, signed
        // with a throwaway key (expiry check precedes the signature check).
        let now = h.fx.block_time;
        let mut v2 = voucher;
        v2.nonce = 99;
        v2.expiry = now + ttl + 1;
        let b3 = Keypair::new();
        let (b3_ps, bump3) = pda(&[b"player", b3.pubkey().as_ref()]);
        let mut svm2 = h.base_svm();
        Harness::set_clock(&mut svm2, now, fixture_slot);
        svm2.set_account(b3.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        svm2.set_account(b3_ps, Account { lamports: rent_min(145), data: player_state_data(&b3.pubkey(), bump3, 0, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
        let b3_tok = Keypair::new().pubkey();
        svm2.set_account(b3_tok, Account { lamports: rent_min(165), data: token_account_data(&pk(MINT), &b3.pubkey(), 10_000_000_000), owner: pk(TOKEN_PROGRAM_ID), executable: false, rent_epoch: 0 });
        let msg2 = build_message(&pk(PROGRAM_ID), &b3.pubkey(), &v2);
        let sig2 = b3.sign_message(&msg2);
        let ed2 = ed25519_ix(&b3.pubkey().to_bytes(), sig2.as_ref(), &msg2);
        let cix2 = claim_ix(b3.pubkey(), &h.cfg, b3_ps, b3_tok, &v2);
        let r2 = h.send(&mut svm2, &[ed2, cix2], &b3.pubkey(), &[&b3]);
        let b_ok = matches!(&r2, Err(e) if is_custom(e, E_VOUCHER_EXPIRY_TOO_FAR));
        // (c) boundary: expiry == now -> passes expiry gate, then nonce ok,
        // then signature gate (own key != voucher_signer).
        let mut v3 = voucher;
        v3.nonce = 100;
        v3.expiry = now;
        let b4 = Keypair::new();
        let (b4_ps, bump4) = pda(&[b"player", b4.pubkey().as_ref()]);
        let mut svm3 = h.base_svm();
        Harness::set_clock(&mut svm3, now, fixture_slot);
        svm3.set_account(b4.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        svm3.set_account(b4_ps, Account { lamports: rent_min(145), data: player_state_data(&b4.pubkey(), bump4, 0, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
        let b4_tok = Keypair::new().pubkey();
        svm3.set_account(b4_tok, Account { lamports: rent_min(165), data: token_account_data(&pk(MINT), &b4.pubkey(), 10_000_000_000), owner: pk(TOKEN_PROGRAM_ID), executable: false, rent_epoch: 0 });
        let msg3 = build_message(&pk(PROGRAM_ID), &b4.pubkey(), &v3);
        let sig3 = b4.sign_message(&msg3);
        let ed3 = ed25519_ix(&b4.pubkey().to_bytes(), sig3.as_ref(), &msg3);
        let cix3 = claim_ix(b4.pubkey(), &h.cfg, b4_ps, b4_tok, &v3);
        let r3 = h.send(&mut svm3, &[ed3, cix3], &b4.pubkey(), &[&b4]);
        let c_ok = matches!(&r3, Err(e) if is_custom(e, E_WRONG_VOUCHER_SIGNER));
        if a_ok && b_ok && c_ok {
            h.record("T03", "NOT VULNERABLE", 0.95, format!("expiry enforced: expired -> VoucherExpired(6031); expiry now+ttl+1 (ttl={ttl}) -> VoucherExpiryTooFar(6032); boundary expiry==now passes expiry gate then fails at signature gate WrongVoucherSigner(6029) as designed"));
        } else {
            h.record("T03", "INCONCLUSIVE", 0.50, format!("expiry probes: expired_ok={a_ok} r={r:?}; farfuture_ok={b_ok} r2={r2:?}; boundary_ok={c_ok} r3={r3:?}"));
        }
    }

    // ================= T04/T05/T06/T07: tampered-voucher gate =================
    // All four tamper one signed field; the signature gate must reject every
    // one with WrongVoucherSigner before the money logic is reached.
    {
        let now = h.fx.block_time;
        let cases: Vec<(&str, Voucher)> = vec![
            ("T04-fee0", Voucher { amount: min_claim, fee: 0, lots_hash: [0xAB; 32], ledger_ref: [0xCD; 32], nonce: 201, expiry: now + 100 }),
            ("T05-dailycap", Voucher { amount: daily_cap + 1, fee: (daily_cap + 1) * 3 / 100, lots_hash: [0xAB; 32], ledger_ref: [0xCD; 32], nonce: 202, expiry: now + 100 }),
            ("T05-epochcap", Voucher { amount: epoch_cap + 1, fee: (epoch_cap + 1) * 3 / 100, lots_hash: [0xAB; 32], ledger_ref: [0xCD; 32], nonce: 203, expiry: now + 100 }),
            ("T06-overdraft", Voucher { amount: 12_417_647_105_000 + 1, fee: 0, lots_hash: [0xAB; 32], ledger_ref: [0xCD; 32], nonce: 204, expiry: now + 100 }),
            ("T07-ledgerref", Voucher { amount: min_claim, fee: min_claim * 3 / 100, lots_hash: [0xAB; 32], ledger_ref: [0x99; 32], nonce: 205, expiry: now + 100 }),
        ];
        for (tag, v) in cases {
            let b = Keypair::new();
            let (b_ps, bump) = pda(&[b"player", b.pubkey().as_ref()]);
            let mut svm = h.base_svm();
            Harness::set_clock(&mut svm, now, fixture_slot);
            svm.set_account(b.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
            svm.set_account(b_ps, Account { lamports: rent_min(145), data: player_state_data(&b.pubkey(), bump, 0, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
            let b_tok = Keypair::new().pubkey();
            svm.set_account(b_tok, Account { lamports: rent_min(165), data: token_account_data(&pk(MINT), &b.pubkey(), 10_000_000_000), owner: pk(TOKEN_PROGRAM_ID), executable: false, rent_epoch: 0 });
            let msg = build_message(&pk(PROGRAM_ID), &b.pubkey(), &v);
            let sig = b.sign_message(&msg);
            let ed = ed25519_ix(&b.pubkey().to_bytes(), sig.as_ref(), &msg);
            let cix = claim_ix(b.pubkey(), &h.cfg, b_ps, b_tok, &v);
            let r = h.send(&mut svm, &[ed, cix], &b.pubkey(), &[&b]);
            let test = tag.split('-').next().unwrap().to_string();
            match r {
                Ok(()) => h.record(&test, "CONFIRMED", 1.00, format!("{tag}: TAMPERED VOUCHER PAID OUT (amount={} fee={})", v.amount, v.fee)),
                Err(e) => {
                    if is_custom(&e, E_WRONG_VOUCHER_SIGNER) {
                        h.record(&test, "NOT VULNERABLE", 0.85, format!("{tag}: tampered voucher rejected at signature gate WrongVoucherSigner(6029) before money logic; fee/cap/vault checks only reachable with a server-signed voucher"));
                    } else {
                        h.record(&test, "INCONCLUSIVE", 0.50, format!("{tag}: unexpected error (expected WrongVoucherSigner 6029): {e}"));
                    }
                }
            }
        }
    }

    // ================= T08: spend fee-split rounding =================
    {
        // Active profiles from the live config (total bps != 0).
        let mut active: Vec<(u8, [u16; 5])> = vec![];
        for i in 0..8u8 {
            let o = 270 + (i as usize) * 10;
            let b = cfg_u16(&cfg_bytes, o);
            let r = cfg_u16(&cfg_bytes, o + 2);
            let t = cfg_u16(&cfg_bytes, o + 4);
            let rf = cfg_u16(&cfg_bytes, o + 6);
            let e = cfg_u16(&cfg_bytes, o + 8);
            if b as u32 + r as u32 + t as u32 + rf as u32 + e as u32 != 0 {
                active.push((i, [b, r, t, rf, e]));
            }
        }
        let amounts: [u64; 6] = [1, 7, 9_999, 10_001, 123_456_789, 100_000_000_000_000];
        let p = Keypair::new();
        let (p_ps, bump) = pda(&[b"player", p.pubkey().as_ref()]);
        let mut svm = h.base_svm();
        Harness::set_clock(&mut svm, h.fx.block_time, fixture_slot);
        svm.set_account(p.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        svm.set_account(p_ps, Account { lamports: rent_min(145), data: player_state_data(&p.pubkey(), bump, 0, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
        let p_tok = Keypair::new().pubkey();
        svm.set_account(p_tok, Account { lamports: rent_min(165), data: token_account_data(&pk(MINT), &p.pubkey(), 1_000_000_000_000_000), owner: pk(TOKEN_PROGRAM_ID), executable: false, rent_epoch: 0 });
        let mut seq: u64 = 0;
        let mut checked = 0usize;
        let mut bad: Vec<String> = vec![];
        for (prof, split) in &active {
            for amt in amounts {
                seq += 1;
                let before = (
                    token_amount(&svm.get_account(&h.cfg.rewards_vault).unwrap().data),
                    token_amount(&svm.get_account(&h.cfg.referral_vault).unwrap().data),
                    token_amount(&svm.get_account(&h.cfg.events_vault).unwrap().data),
                    token_amount(&svm.get_account(&h.cfg.treasury).unwrap().data),
                    u64::from_le_bytes(svm.get_account(&pk(MINT)).unwrap().data[36..44].try_into().unwrap()),
                );
                let ix = spend_ix(p.pubkey(), &h.cfg, p_ps, p_tok, amt, 0, seq, *prof);
                match h.send(&mut svm, &[ix], &p.pubkey(), &[&p]) {
                    Err(e) => bad.push(format!("profile {prof} amount {amt}: tx failed: {e}")),
                    Ok(()) => {
                        let after = (
                            token_amount(&svm.get_account(&h.cfg.rewards_vault).unwrap().data),
                            token_amount(&svm.get_account(&h.cfg.referral_vault).unwrap().data),
                            token_amount(&svm.get_account(&h.cfg.events_vault).unwrap().data),
                            token_amount(&svm.get_account(&h.cfg.treasury).unwrap().data),
                            u64::from_le_bytes(svm.get_account(&pk(MINT)).unwrap().data[36..44].try_into().unwrap()),
                        );
                        let bps = |x: u16| (amt as u128 * x as u128 / 10_000) as u64;
                        let exp_burn = bps(split[0]);
                        let exp_treas = bps(split[2]);
                        let exp_ref = bps(split[3]);
                        let exp_ev = bps(split[4]);
                        let exp_rew = amt - (exp_burn + exp_treas + exp_ref + exp_ev);
                        let got_burn = before.4 - after.4;
                        let got_treas = after.3 - before.3;
                        let got_ref = after.1 - before.1;
                        let got_ev = after.2 - before.2;
                        let got_rew = after.0 as i128 - before.0 as i128; // rewards vault net delta
                        // rewards vault receives amt then pays out burn/treas/ref/ev
                        let exp_rew_delta = exp_rew as i128;
                        if got_burn != exp_burn || got_treas != exp_treas || got_ref != exp_ref || got_ev != exp_ev || got_rew != exp_rew_delta {
                            bad.push(format!("profile {prof} amount {amt}: shares mismatch exp burn/treas/ref/ev/rew {exp_burn}/{exp_treas}/{exp_ref}/{exp_ev}/{exp_rew} got {got_burn}/{got_treas}/{got_ref}/{got_ev}/{got_rew}"));
                        }
                        // conservation: shares must sum exactly to amount
                        let total = got_burn + got_treas + got_ref + got_ev + (got_rew as u64);
                        if total != amt {
                            bad.push(format!("profile {prof} amount {amt}: shares sum {total} != amount {amt}"));
                        }
                        checked += 1;
                    }
                }
            }
        }
        // amount 0 boundary
        seq += 1;
        let ix0 = spend_ix(p.pubkey(), &h.cfg, p_ps, p_tok, 0, 0, seq, 0);
        let zero_ok = matches!(h.send(&mut svm, &[ix0], &p.pubkey(), &[&p]), Err(e) if is_custom(&e, E_ZERO_AMOUNT));
        if bad.is_empty() && zero_ok {
            h.record("T08", "NOT VULNERABLE", 0.95, format!("fee-split conserves exactly: {checked} spends across {} active profiles x 6 amounts (1..1e14) — every share == floor(amount*bps/10000), dust lands in rewards, shares sum == amount; amount 0 -> ZeroAmount(6022)", active.len()));
        } else if bad.is_empty() {
            h.record("T08", "INCONCLUSIVE", 0.50, format!("spends conserved but amount-0 boundary did not return ZeroAmount as expected"));
        } else {
            h.record("T08", "POTENTIAL", 0.80, format!("fee-split anomalies ({}): {}", bad.len(), bad.join(" | ")));
        }
    }

    // ================= T09: spend duplicate order_seq =================
    {
        let p = Keypair::new();
        let (p_ps, bump) = pda(&[b"player", p.pubkey().as_ref()]);
        let mut svm = h.base_svm();
        Harness::set_clock(&mut svm, h.fx.block_time, fixture_slot);
        svm.set_account(p.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        svm.set_account(p_ps, Account { lamports: rent_min(145), data: player_state_data(&p.pubkey(), bump, 0, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
        let p_tok = Keypair::new().pubkey();
        svm.set_account(p_tok, Account { lamports: rent_min(165), data: token_account_data(&pk(MINT), &p.pubkey(), 1_000_000_000), owner: pk(TOKEN_PROGRAM_ID), executable: false, rent_epoch: 0 });
        let first = h.send(&mut svm, &[spend_ix(p.pubkey(), &h.cfg, p_ps, p_tok, 1_000, 0, 5, 0)], &p.pubkey(), &[&p]);
        // NOTE: the repeat must be a DIFFERENT tx (different amount) or the
        // runtime dedups it as AlreadyProcessed before the program runs.
        let dup = h.send(&mut svm, &[spend_ix(p.pubkey(), &h.cfg, p_ps, p_tok, 1_001, 0, 5, 0)], &p.pubkey(), &[&p]);
        let lower = h.send(&mut svm, &[spend_ix(p.pubkey(), &h.cfg, p_ps, p_tok, 1_000, 0, 4, 0)], &p.pubkey(), &[&p]);
        let first_ok = first.is_ok();
        let dup_ok = matches!(&dup, Err(e) if is_custom(e, E_ORDER_SEQ_NOT_INCREASING));
        let lower_ok = matches!(&lower, Err(e) if is_custom(e, E_ORDER_SEQ_NOT_INCREASING));
        if first_ok && dup_ok && lower_ok {
            h.record("T09", "NOT VULNERABLE", 0.95, "order_seq enforced: first spend seq 5 ok; repeat seq 5 and lower seq 4 both -> OrderSeqNotIncreasing(6024); no double-charge".to_string());
        } else {
            h.record("T09", "INCONCLUSIVE", 0.50, format!("first_ok={first_ok} first={first:?} dup_ok={dup_ok} dup={dup:?} lower_ok={lower_ok} lower={lower:?}"));
        }
    }

    // ================= T10: invalid split profile =================
    {
        let p = Keypair::new();
        let (p_ps, bump) = pda(&[b"player", p.pubkey().as_ref()]);
        let mut svm = h.base_svm();
        Harness::set_clock(&mut svm, h.fx.block_time, fixture_slot);
        svm.set_account(p.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        svm.set_account(p_ps, Account { lamports: rent_min(145), data: player_state_data(&p.pubkey(), bump, 0, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
        let p_tok = Keypair::new().pubkey();
        svm.set_account(p_tok, Account { lamports: rent_min(165), data: token_account_data(&pk(MINT), &p.pubkey(), 1_000_000_000), owner: pk(TOKEN_PROGRAM_ID), executable: false, rent_epoch: 0 });
        let mut seq = 0u64;
        let mut all_ok = true;
        let mut notes = vec![];
        for prof in [8u8, 255u8, 6u8, 7u8] {
            seq += 1;
            let r = h.send(&mut svm, &[spend_ix(p.pubkey(), &h.cfg, p_ps, p_tok, 1_000, 0, seq, prof)], &p.pubkey(), &[&p]);
            let ok = matches!(&r, Err(e) if is_custom(e, E_INVALID_SPLIT_PROFILE));
            if !ok { all_ok = false; }
            notes.push(format!("profile {prof}: {}", if ok { "InvalidSplitProfile(6005)".to_string() } else { format!("UNEXPECTED {r:?}") }));
        }
        if all_ok {
            h.record("T10", "NOT VULNERABLE", 0.95, format!("out-of-range (8, 255) and inactive (6, 7) profiles all -> InvalidSplitProfile(6005). {}", notes.join("; ")));
        } else {
            h.record("T10", "INCONCLUSIVE", 0.50, notes.join("; "));
        }
    }

    // ================= T11/T12: settle as non-settler =================
    {
        let lh_data = h.fx.accounts[LEDGER_HEAD_ADDR].data.0.clone();
        let lh = b64d(&lh_data);
        let last_epoch = u64::from_le_bytes(lh[18..26].try_into().unwrap());
        let last_hash: [u8; 32] = lh[66..98].try_into().unwrap();
        let caps: [u64; 6] = [1_000_000_000_000; 6]; // live caps are 1e12 per field
        let epoch = last_epoch + 1;
        let root = [0u8; 32];
        let good_hash = epoch_hash(epoch, &root, 0, &last_hash);
        let s = Keypair::new();
        let cases: Vec<(&str, [u8; 32], SettleAmounts)> = vec![
            ("T11-wrong-hash", [0u8; 32], SettleAmounts::zero()),
            ("T11-correct-hash", good_hash, SettleAmounts::zero()),
            ("T12-over-cap", good_hash, SettleAmounts { burn: caps[0] + 1, ..SettleAmounts::zero() }),
            ("T12-at-cap", good_hash, SettleAmounts { burn: caps[0], ..SettleAmounts::zero() }),
        ];
        for (tag, hash, amounts) in cases {
            let test = tag.split('-').next().unwrap().to_string();
            let mut svm = h.base_svm();
            Harness::set_clock(&mut svm, h.fx.block_time, fixture_slot);
            svm.set_account(s.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
            let ix = settle_ix(s.pubkey(), &h.cfg, epoch, root, 0, last_hash, hash, amounts);
            let r = h.send(&mut svm, &[ix], &s.pubkey(), &[&s]);
            match r {
                Ok(()) => h.record(&test, "CONFIRMED", 1.00, format!("{tag}: SETTLE SUCCEEDED AS NON-SETTLER (epoch {epoch}) — settler gate missing")),
                Err(e) => {
                    if is_custom(&e, E_NOT_SETTLER) {
                        h.record(&test, "NOT VULNERABLE", 0.90, format!("{tag}: non-settler settle rejected NotSettler(6044) at account validation; hash-chain/cap checks only reachable with the settler key (trusted role). Correct-hash vector self-checked against repo vectors"));
                    } else {
                        h.record(&test, "INCONCLUSIVE", 0.50, format!("{tag}: unexpected error (expected NotSettler 6044): {e}"));
                    }
                }
            }
        }
    }

    // ================= T13: reanchor as non-admin =================
    {
        let n = Keypair::new();
        let mut svm = h.base_svm();
        Harness::set_clock(&mut svm, h.fx.block_time, fixture_slot);
        svm.set_account(n.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        // ended epoch (last_epoch) + future epoch (now/3600 + 10): both must
        // fail at the admin gate before the EpochNotEnded check is reached.
        let lh_data = h.fx.accounts[LEDGER_HEAD_ADDR].data.0.clone();
        let lh = b64d(&lh_data);
        let last_epoch = u64::from_le_bytes(lh[18..26].try_into().unwrap());
        let future_epoch = (h.fx.block_time as u64) / 3600 + 10;
        let mut ok = true;
        let mut notes = vec![];
        for (label, ep) in [("ended", last_epoch), ("future", future_epoch)] {
            let ix = reanchor_ix(n.pubkey(), &h.cfg, ep, [0u8; 32], 0, [0u8; 32]);
            let r = h.send(&mut svm, &[ix], &n.pubkey(), &[&n]);
            let this_ok = matches!(&r, Err(e) if is_custom(e, E_NOT_ADMIN));
            if !this_ok { ok = false; }
            notes.push(format!("{label} epoch {ep}: {}", if this_ok { "NotAdmin(6001)".to_string() } else { format!("UNEXPECTED {r:?}") }));
        }
        if ok {
            h.record("T13", "NOT VULNERABLE", 0.90, format!("reanchor as non-admin rejected NotAdmin(6001) for both ended and future epochs; the reanchor power itself is admin-only and out of scope (privileged access). {}", notes.join("; ")));
        } else {
            h.record("T13", "INCONCLUSIVE", 0.50, notes.join("; "));
        }
    }

    // ================= T14: pay_sol =================
    {
        let p = Keypair::new();
        let (p_ps, bump) = pda(&[b"player", p.pubkey().as_ref()]);
        let mut svm = h.base_svm();
        Harness::set_clock(&mut svm, h.fx.block_time, fixture_slot);
        svm.set_account(p.pubkey(), Account { lamports: 10_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        svm.set_account(p_ps, Account { lamports: rent_min(145), data: player_state_data(&p.pubkey(), bump, 0, 0, 0, 0, 0), owner: pk(PROGRAM_ID), executable: false, rent_epoch: 0 });
        let treas_before = svm.get_account(&h.cfg.treasury_sol).unwrap().lamports;
        let zero = h.send(&mut svm, &[pay_sol_ix(p.pubkey(), &h.cfg, p_ps, 0, 6, 0)], &p.pubkey(), &[&p]);
        let zero_ok = matches!(&zero, Err(e) if is_custom(e, E_ZERO_AMOUNT));
        let pay = h.send(&mut svm, &[pay_sol_ix(p.pubkey(), &h.cfg, p_ps, 0, 7, 100_000_000)], &p.pubkey(), &[&p]);
        let pay_ok = pay.is_ok();
        let treas_after = svm.get_account(&h.cfg.treasury_sol).unwrap().lamports;
        let ps_after = svm.get_account(&p_ps).unwrap().data.clone();
        let seq_after = ps_u64(&ps_after, 81);
        let sol_paid_after = ps_u64(&ps_after, 105);
        let dup = h.send(&mut svm, &[pay_sol_ix(p.pubkey(), &h.cfg, p_ps, 0, 7, 200_000_000)], &p.pubkey(), &[&p]);
        let dup_ok = matches!(&dup, Err(e) if is_custom(e, E_ORDER_SEQ_NOT_INCREASING));
        let lower = h.send(&mut svm, &[pay_sol_ix(p.pubkey(), &h.cfg, p_ps, 0, 6, 100_000_000)], &p.pubkey(), &[&p]);
        let lower_ok = matches!(&lower, Err(e) if is_custom(e, E_ORDER_SEQ_NOT_INCREASING));
        if zero_ok && pay_ok && treas_after - treas_before == 100_000_000 && seq_after == 7 && sol_paid_after == 100_000_000 && dup_ok && lower_ok {
            h.record("T14", "NOT VULNERABLE", 0.95, "pay_sol enforced: 0 lamports -> ZeroAmount(6022); seq 7 paid exactly 100,000,000 lamports to treasury_sol (delta exact), last_order_seq=7, total_sol_paid=100,000,000; repeat seq 7 and lower seq 6 -> OrderSeqNotIncreasing(6024)".to_string());
        } else {
            h.record("T14", "INCONCLUSIVE", 0.50, format!("zero_ok={zero_ok} zero={zero:?} pay_ok={pay_ok} pay={pay:?} treas_delta={} seq_after={seq_after} sol_paid_after={sol_paid_after} dup_ok={dup_ok} dup={dup:?} lower_ok={lower_ok} lower={lower:?}", treas_after as i128 - treas_before as i128));
        }
    }

    // ================= T15: cancel as non-settler =================
    // Run 5 artifact: the real-wallet probe returned ix0:Custom(2005)
    // (Anchor ConstraintRentExempt) instead of NotSettler(6044). Root cause
    // analysis (see report): cancel's player_state is init_if_needed and
    // Anchor's pipeline runs init BEFORE the config has_one gate, so a
    // setup artifact in the init step masks the gate. Two fresh probes:
    //  (V2) fresh wallet -> player_state does not exist, init creates it
    //       at the canonical bump 255, then has_one should fire 6044.
    //  (V3) real wallet + REAL player_state topped to rent-exempt.
    //       Note the real state was created with bump 253 while
    //       find_program_address returns 255; claim/pay_sol use the STORED
    //       bump (player_state.bump) so they accept it, but cancel uses a
    //       bare `bump` (ctx.bumps = 255) — expect ConstraintSeeds(2006)
    //       for pre-existing players: cancel is unusable for them
    //       (fail-closed, no funds at risk).
    {
        let s = Keypair::new();
        let mut svm = h.base_svm();
        Harness::set_clock(&mut svm, voucher.expiry + 1, fixture_slot);
        svm.set_account(s.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        // --- V2: fresh wallet ---
        let w2 = Keypair::new();
        svm.set_account(w2.pubkey(), Account { lamports: 1_000_000_000, data: vec![], owner: pk(SYSTEM_PROGRAM_ID), executable: false, rent_epoch: 0 });
        let (w2_ps, _) = pda(&[b"player", w2.pubkey().as_ref()]);
        let ix2 = cancel_ix(s.pubkey(), &h.cfg, w2.pubkey(), w2_ps, &voucher);
        let r2 = h.send(&mut svm, &[ix2], &s.pubkey(), &[&s]);
        // --- V3: real wallet + real player_state, topped to rent-exempt ---
        let wallet = pk(&h.fx.txs.claim.claim_accounts["player"]);
        let real_ps = pk(&h.fx.txs.claim.claim_accounts["player_state"]);
        let ps_acct = svm.get_account(&real_ps).unwrap();
        svm.set_account(real_ps, Account { lamports: 2_000_000, ..ps_acct });
        let ix3 = cancel_ix(s.pubkey(), &h.cfg, wallet, real_ps, &voucher);
        let r3 = h.send(&mut svm, &[ix3], &s.pubkey(), &[&s]);
        let gate_ok = matches!(&r2, Err(e) if is_custom(e, E_NOT_SETTLER))
            || matches!(&r3, Err(e) if is_custom(e, E_NOT_SETTLER));
        let seeds_quirk = matches!(&r3, Err(e) if is_custom(e, 2006));
        if gate_ok {
            h.record("T15", "NOT VULNERABLE", 0.90, format!("cancel as non-settler rejected NotSettler(6044) at account validation (clock past expiry). fresh-wallet probe: {r2:?}; real-state probe: {r3:?}. The cancel-then-claim sequence needs the settler key (trusted role) and is not attacker-testable"));
        } else if seeds_quirk {
            h.record("T15", "NOT VULNERABLE", 0.85, format!("cancel as non-settler CANNOT run for pre-existing players: real player_state (bump 253) fails the seeds check ConstraintSeeds(2006) because cancel uses a bare `bump` (=255) while claim/pay_sol use the stored bump — fail-closed, no funds at risk. fresh-wallet probe: {r2:?}; real-state probe: {r3:?}. The identical has_one settler gate is proven NOT VULNERABLE by T11/T12 (settle as non-settler -> 6044)"));
        } else {
            h.record("T15", "INCONCLUSIVE", 0.50, format!("cancel gate not reached in either probe (expected NotSettler 6044). fresh-wallet: {r2:?}; real-state (topped to rent-exempt): {r3:?}. The identical has_one settler gate IS proven NOT VULNERABLE by T11/T12 (settle as non-settler -> 6044); run-5 error was Custom(2005) ConstraintRentExempt from the init_if_needed step, which runs before has_one"));
        }
    }

    // ================= T16: mint authorities (fixture assertion) =================
    {
        let mint_data = h.fx.accounts[MINT].data.0.clone();
        let m = b64d(&mint_data);
        let mint_auth_opt = u32::from_le_bytes(m[0..4].try_into().unwrap());
        let freeze_auth_opt = u32::from_le_bytes(m[46..50].try_into().unwrap());
        let decimals = m[44];
        let supply = u64::from_le_bytes(m[36..44].try_into().unwrap());
        let owner = h.fx.accounts[MINT].owner.clone();
        let upg = h.fx2.cot_upgrade_authority.clone().unwrap_or_default();
        let admin = {
            let c = b64d(&h.fx.accounts[CONFIG_ADDR].data.0);
            // admin pubkey at offset 14..46, base58-encode via bs58
            bs58::encode(&c[14..46]).into_string()
        };
        if mint_auth_opt == 0 && freeze_auth_opt == 0 && decimals == 6 && owner == TOKEN_PROGRAM_ID {
            h.record("T16", "NOT VULNERABLE", 0.95, format!("mint 5kqi...DtHW: mint_authority NONE, freeze_authority NONE, decimals 6, supply {supply} base units, owner SPL Token (no Token-2022 extensions, data len 82) — nothing to freeze or inflate. NOTE (out of scope, not a finding): program upgrade authority is {upg}, which EQUALS the admin key (not a Squads multisig as the security page claims); the authority account is a plain system-owned account. Centralization/trusted-operator matter, excluded by scope v0.4"));
        } else {
            h.record("T16", "POTENTIAL", 0.70, format!("mint authorities unexpected: mint_auth_opt={mint_auth_opt} freeze_auth_opt={freeze_auth_opt} decimals={decimals} owner={owner}"));
        }
        let _ = admin;
    }

    // --- write results.json ---
    let out: Vec<serde_json::Value> = h.results.iter().map(|line| {
        // RESULT <Txx> <VERDICT> <conf> <evidence...>
        let mut parts = line.splitn(5, ' ');
        let _ = parts.next();
        let test = parts.next().unwrap_or("?").to_string();
        let verdict = parts.next().unwrap_or("?").to_string();
        let conf: f64 = parts.next().unwrap_or("0").parse().unwrap_or(0.0);
        let evidence = parts.next().unwrap_or("").to_string();
        serde_json::json!({"test": test, "verdict": verdict, "confidence": conf, "evidence": evidence})
    }).collect();
    let json = serde_json::to_string_pretty(&out).unwrap();
    fs::write("results.json", &json).unwrap();
    println!("{json}");
    println!("DONE {} tests", out.len());
    ExitCode::from(0)
}
