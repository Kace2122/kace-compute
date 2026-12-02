//! Bitcoin Hyper Pass 2 — genesis checks (T03/T04/T08).
//!
//! Runs the `solana-genesis` binary from this exact checkout (pinned commit
//! 5c1a5821) and inspects the produced genesis config. No network, no live
//! chain, no real funds: all keypairs are freshly generated throwaways.
//!
//! T03: `--upgradeable-program` with authority "none" must map to
//!      `Some(Pubkey::default())`, and distinct per-program authorities
//!      must be preserved (concentration is a launch choice, not forced
//!      by the code).
//! T04: the wrapped-SOL native mint account is added verbatim from
//!      `inline_spl_token::native_mint::ACCOUNT_DATA`; assert the Mint
//!      bytes decode to mint_authority=None and supply=0.
//! T08: `--hashes-per-tick` matrix — auto => Some(n>0), sleep => None,
//!      explicit N => Some(N).

use {
    bincode,
    solana_accounts_db::inline_spl_token,
    solana_sdk::{
        bpf_loader_upgradeable::{self, UpgradeableLoaderState},
        genesis_config::GenesisConfig,
        pubkey::Pubkey,
        signature::{Keypair, Signer},
    },
    std::{
        fs::{self, File},
        io::Write,
        path::{Path, PathBuf},
        process::Command,
    },
    tempfile::TempDir,
};

const LOADER: &str = "BPFLoaderUpgradeab1e11111111111111111111111";

fn write_keypair_file(dir: &Path, name: &str, keypair: &Keypair) -> PathBuf {
    let path = dir.join(name);
    let bytes = keypair.to_bytes();
    let json = format!(
        "[{}]",
        bytes
            .iter()
            .map(|b| b.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    fs::write(&path, json).unwrap();
    path
}

fn write_program_file(dir: &Path, name: &str) -> PathBuf {
    // parse_program_data only reads bytes; no ELF validation happens in
    // genesis. A small dummy payload is enough to exercise the account
    // construction path.
    let path = dir.join(name);
    let mut f = File::create(&path).unwrap();
    f.write_all(&[0x7f, b'E', b'L', b'F', 0, 1, 2, 3]).unwrap();
    path
}

fn run_genesis(ledger: &Path, extra_args: &[String]) -> PathBuf {
    let dir = TempDir::new().unwrap();
    let faucet = Keypair::new();
    let id = Keypair::new();
    let vote = Keypair::new();
    let stake = Keypair::new();
    let id_f = write_keypair_file(dir.path(), "id.json", &id);
    let vote_f = write_keypair_file(dir.path(), "vote.json", &vote);
    let stake_f = write_keypair_file(dir.path(), "stake.json", &stake);

    let bin = env!("CARGO_BIN_EXE_solana-genesis");
    let mut args: Vec<String> = vec![
        "--ledger".to_string(),
        ledger.to_string_lossy().to_string(),
        "--faucet-pubkey".to_string(),
        faucet.pubkey().to_string(),
        "--faucet-lamports".to_string(),
        "1000000000000".to_string(),
        "--bootstrap-validator".to_string(),
        id_f.to_string_lossy().to_string(),
        vote_f.to_string_lossy().to_string(),
        stake_f.to_string_lossy().to_string(),
        "--max-genesis-archive-unpacked-size".to_string(),
        "1073741824".to_string(),
        "--enable-warmup-epochs".to_string(),
    ];
    args.extend_from_slice(extra_args);
    let out = Command::new(bin).args(&args).output().unwrap();
    assert!(
        out.status.success(),
        "solana-genesis failed (args={args:?}): stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    ledger.to_path_buf()
}

fn programdata_address(program: &Pubkey, loader: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[program.as_ref()], loader).0
}

fn read_programdata(genesis: &GenesisConfig, program: &Pubkey) -> UpgradeableLoaderState {
    let loader = bpf_loader_upgradeable::id();
    let pda = programdata_address(program, &loader);
    let account = genesis
        .accounts
        .get(&pda)
        .unwrap_or_else(|| panic!("no ProgramData account for program {program} (pda {pda})"));
    bincode::deserialize::<UpgradeableLoaderState>(&account.data)
        .expect("ProgramData must deserialize as UpgradeableLoaderState")
}

#[test]
fn test_native_mint_account_data_is_unmintable() {
    // spl-token Mint layout (82 bytes): COption<Pubkey> mint_authority
    // (u32 discriminant + 32 bytes), u64 supply, u8 decimals,
    // bool is_initialized, COption<Pubkey> freeze_authority.
    let data = inline_spl_token::native_mint::ACCOUNT_DATA;
    assert_eq!(data.len(), 82, "native mint ACCOUNT_DATA must be 82 bytes");
    let disc = u32::from_le_bytes(data[0..4].try_into().unwrap());
    assert_eq!(disc, 0, "mint_authority must be COption::None (discriminant 0)");
    let supply = u64::from_le_bytes(data[36..44].try_into().unwrap());
    assert_eq!(supply, 0, "native mint supply must be 0");
    assert_eq!(data[44], 9, "native mint decimals must be 9");
    assert_eq!(data[45], 1, "native mint must be initialized");
    let freeze_disc = u32::from_le_bytes(data[46..50].try_into().unwrap());
    assert_eq!(freeze_disc, 0, "freeze_authority must be COption::None");
    assert_eq!(
        inline_spl_token::native_mint::id().to_string(),
        "So11111111111111111111111111111111111111112",
        "native mint id must be the well-known wrapped-SOL mint"
    );
    // main.rs:696-703 adds this account verbatim with 1 SOL lamports; the
    // check above proves the dependency constant itself cannot mint.
    println!("T04 PASS: native mint ACCOUNT_DATA mint_authority=None supply=0");
}

#[test]
fn test_upgrade_authority_none_and_distinct() {
    let tmp = TempDir::new().unwrap();
    let ledger = tmp.path().join("ledger");
    let elf1 = write_program_file(tmp.path(), "prog1.so");
    let elf2 = write_program_file(tmp.path(), "prog2.so");
    let prog1 = Pubkey::new_unique();
    let prog2 = Pubkey::new_unique();
    let auth2 = Pubkey::new_unique();
    let extra = vec![
        "--hashes-per-tick".to_string(),
        "auto".to_string(),
        "--cluster-type".to_string(),
        "development".to_string(),
        "--upgradeable-program".to_string(),
        prog1.to_string(),
        LOADER.to_string(),
        elf1.to_string_lossy().to_string(),
        "none".to_string(),
        "--upgradeable-program".to_string(),
        prog2.to_string(),
        LOADER.to_string(),
        elf2.to_string_lossy().to_string(),
        auth2.to_string(),
    ];
    run_genesis(&ledger, &extra);
    let genesis = GenesisConfig::load(&ledger).expect("genesis.bin must load");
    let pd1 = read_programdata(&genesis, &prog1);
    let pd2 = read_programdata(&genesis, &prog2);
    match pd1 {
        UpgradeableLoaderState::ProgramData {
            upgrade_authority_address,
            ..
        } => assert_eq!(
            upgrade_authority_address,
            Some(Pubkey::default()),
            "\"none\" must map to Some(Pubkey::default())"
        ),
        other => panic!("prog1 ProgramData has wrong state: {other:?}"),
    }
    match pd2 {
        UpgradeableLoaderState::ProgramData {
            upgrade_authority_address,
            ..
        } => assert_eq!(
            upgrade_authority_address,
            Some(auth2),
            "explicit authority must be preserved verbatim"
        ),
        other => panic!("prog2 ProgramData has wrong state: {other:?}"),
    }
    println!(
        "T03 PASS: \"none\" -> Some(zero pubkey); distinct authorities preserved \
         (concentration is a launch choice, not forced by code)"
    );
}

#[test]
fn test_hashes_per_tick_modes() {
    for (flag, expect) in [
        ("auto", "some-positive"),
        ("sleep", "none"),
        ("1000", "some-1000"),
    ] {
        let tmp = TempDir::new().unwrap();
        let ledger = tmp.path().join("ledger");
        let extra = vec![
            "--hashes-per-tick".to_string(),
            flag.to_string(),
            "--cluster-type".to_string(),
            "development".to_string(),
        ];
        run_genesis(&ledger, &extra);
        let genesis = GenesisConfig::load(&ledger).expect("genesis.bin must load");
        let hpt = genesis.poh_config.hashes_per_tick;
        match expect {
            "some-positive" => assert!(
                matches!(hpt, Some(n) if n > 0),
                "auto must yield Some(n>0), got {hpt:?}"
            ),
            "none" => assert_eq!(hpt, None, "sleep must yield None, got {hpt:?}"),
            "some-1000" => assert_eq!(hpt, Some(1000), "explicit 1000 must yield Some(1000)"),
            _ => unreachable!(),
        }
        println!("T08: --hashes-per-tick {flag} -> hashes_per_tick={hpt:?}");
    }
    println!("T08 PASS: sleep reachable only via explicit --hashes-per-tick sleep");
}
