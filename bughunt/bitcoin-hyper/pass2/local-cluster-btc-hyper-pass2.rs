//! Bitcoin Hyper Pass 2 — local 2-validator cluster checks (T01/T05/T07/T16).
//!
//! Runs against a 2-validator `LocalCluster` built from this exact checkout
//! (pinned commit 5c1a5821, 32 ms slots). No network beyond localhost, no
//! live chain, no real funds: all keypairs are throwaways funded from the
//! cluster funding keypair.
//!
//! T01: 128 txs all touching ONE hot payer account (mutually conflicting,
//!       forcing the direct worker's batch-split loop into per-tx calls)
//!      vs 128 txs from 128 DISJOINT payers. Measure confirm latency +
//!      slots-to-confirm-all; a conflicting flood that stalls inclusion
//!      while disjoint txs land fast is the hypothesized DoS.
//! T05: same-size batch submitted to the NON-LEADER validator's RPC vs the
//!      LEADER's RPC; the forwarding window at 32 ms slots is ~64 ms, so
//!      a missed window shows up as extra slots to confirm.
//! T07/T16: every submitted signature must resolve to confirmed-or-errored
//!      inside the blockhash window; a tx that silently vanishes (dropped
//!      by the direct worker with no live forwarding copy) fails the test.

use {
    solana_local_cluster::{
        integration_tests::{DEFAULT_CLUSTER_LAMPORTS, DEFAULT_NODE_STAKE},
        local_cluster::LocalCluster,
    },
    solana_rpc_client::rpc_client::RpcClient,
    solana_rpc_client_api::config::RpcSendTransactionConfig,
    solana_sdk::{
        commitment_config::CommitmentConfig, pubkey::Pubkey,
        signature::{Keypair, Signature, Signer}, system_transaction,
    },
    solana_streamer::socket::SocketAddrSpace,
    std::{
        collections::HashMap,
        time::{Duration, Instant},
    },
};

const N: usize = 128;

fn new_cluster() -> LocalCluster {
    LocalCluster::new_with_equal_stakes(
        2,
        DEFAULT_CLUSTER_LAMPORTS,
        DEFAULT_NODE_STAKE,
        SocketAddrSpace::Unspecified,
    )
}

fn entry_rpc(cluster: &LocalCluster) -> RpcClient {
    RpcClient::new_with_commitment(
        format!("http://{}", cluster.entry_point_info.rpc().unwrap()),
        CommitmentConfig::processed(),
    )
}

fn other_rpc(cluster: &LocalCluster) -> RpcClient {
    let entry = cluster.entry_point_info.rpc().unwrap();
    for v in cluster.validators.values() {
        let addr = v.info.contact_info.rpc().unwrap();
        if addr != entry {
            return RpcClient::new_with_commitment(
                format!("http://{addr}"),
                CommitmentConfig::processed(),
            );
        }
    }
    panic!("second validator has no distinct RPC address");
}

/// Wait until the cluster's slot advances by at least `delta` from now.
fn wait_slots(rpc: &RpcClient, delta: u64, timeout: Duration) {
    let start = rpc.get_slot().unwrap();
    let deadline = Instant::now() + timeout;
    loop {
        let slot = rpc.get_slot().unwrap();
        if slot >= start + delta {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "slot did not advance {delta} within {timeout:?} (start {start}, now {slot})"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Submit all txs, then poll until every signature resolves.
/// Returns (confirmed, errored, missing, latencies_ms, slots_elapsed).
fn submit_and_track(
    rpc: &RpcClient,
    txs: &[solana_sdk::transaction::Transaction],
    slot_rpc: &RpcClient,
) -> (usize, usize, usize, Vec<u128>, u64) {
    // Slot window is measured on slot_rpc (the leader's view) because a
    // lagging non-leader validator reports a stale slot, which would inflate
    // the measured span with its own catch-up lag, not forwarding delay.
    let slot_start = slot_rpc.get_slot().unwrap();
    let mut sigs: Vec<Signature> = Vec::with_capacity(txs.len());
    let t0 = Instant::now();
    let mut submit_ms: HashMap<Signature, u128> = HashMap::new();
    for tx in txs {
        let sig = rpc
            .send_transaction_with_config(
                tx,
                RpcSendTransactionConfig {
                    skip_preflight: true,
                    ..RpcSendTransactionConfig::default()
                },
            )
            .unwrap_or_else(|e| panic!("send failed for {}: {e}", tx.signatures[0]));
        submit_ms.insert(sig, t0.elapsed().as_millis());
        sigs.push(sig);
    }
    let submit_done = t0.elapsed();
    let mut confirmed: HashMap<Signature, u128> = HashMap::new();
    let mut errored: Vec<Signature> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    while confirmed.len() + errored.len() < sigs.len() {
        assert!(
            Instant::now() < deadline,
            "60s blockhash window expired with {} unresolved",
            sigs.len() - confirmed.len() - errored.len()
        );
        let statuses = rpc.get_signature_statuses(&sigs).unwrap().value;
        for (sig, st) in sigs.iter().zip(statuses.iter()) {
            if confirmed.contains_key(sig) || errored.contains(sig) {
                continue;
            }
            if let Some(st) = st {
                if st.err.is_none() {
                    confirmed.insert(*sig, t0.elapsed().as_millis());
                } else {
                    errored.push(*sig);
                }
            }
        }
        if confirmed.len() + errored.len() < sigs.len() {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let slot_end = slot_rpc.get_slot().unwrap();
    let mut lat: Vec<u128> = confirmed
        .iter()
        .map(|(sig, done)| done.saturating_sub(*submit_ms.get(sig).unwrap_or(&0)))
        .collect();
    lat.sort_unstable();
    println!(
        "tracked {} txs: confirmed={} errored={} missing={} submit_wall={:?} slots={}->{}",
        sigs.len(),
        confirmed.len(),
        errored.len(),
        sigs.len() - confirmed.len() - errored.len(),
        submit_done,
        slot_start,
        slot_end,
    );
    (
        confirmed.len(),
        errored.len(),
        sigs.len() - confirmed.len() - errored.len(),
        lat,
        slot_end - slot_start,
    )
}

fn median(v: &[u128]) -> u128 {
    if v.is_empty() {
        return 0;
    }
    v[v.len() / 2]
}

#[test]
fn test_conflicting_vs_disjoint_inclusion() {
    let cluster = new_cluster();
    let rpc = entry_rpc(&cluster);
    wait_slots(&rpc, 5, Duration::from_secs(60));

    // Slot-rate characterization (T11 side evidence): slots per wall second.
    let s0 = rpc.get_slot().unwrap();
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_secs(10));
    let s1 = rpc.get_slot().unwrap();
    let slots_per_sec = (s1 - s0) as f64 / t0.elapsed().as_secs_f64();
    println!("slot rate: {slots_per_sec:.1} slots/s (32ms target = 31.25)");

    // Fund one hot payer + 128 disjoint payers.
    let hot = Keypair::new();
    let fund_hot = system_transaction::transfer(
        &cluster.funding_keypair,
        &hot.pubkey(),
        10_000_000_000,
        rpc.get_latest_blockhash().unwrap(),
    );
    rpc.send_and_confirm_transaction(&fund_hot).unwrap();
    let mut payers: Vec<Keypair> = Vec::with_capacity(N);
    for _ in 0..N {
        let p = Keypair::new();
        let fund = system_transaction::transfer(
            &cluster.funding_keypair,
            &p.pubkey(),
            50_000_000,
            rpc.get_latest_blockhash().unwrap(),
        );
        rpc.send_and_confirm_transaction(&fund).unwrap();
        payers.push(p);
    }

    // Batch A: 128 mutually-conflicting txs (same hot payer).
    let bh = rpc.get_latest_blockhash().unwrap();
    let conflicting: Vec<_> = (0..N)
        .map(|_| {
            system_transaction::transfer(
                &hot,
                &Pubkey::new_unique(),
                1_000,
                bh,
            )
        })
        .collect();
    let (c_conf, c_err, c_miss, c_lat, c_slots) = submit_and_track(&rpc, &conflicting, &rpc);
    println!(
        "CONFLICTING: confirmed={c_conf} errored={c_err} missing={c_miss} \
         median_lat={}ms max_lat={}ms slots={c_slots}",
        median(&c_lat),
        c_lat.last().copied().unwrap_or(0),
    );

    // Batch B: 128 disjoint txs (distinct payers, no shared writable account).
    let bh = rpc.get_latest_blockhash().unwrap();
    let disjoint: Vec<_> = payers
        .iter()
        .map(|p| system_transaction::transfer(p, &Pubkey::new_unique(), 1_000, bh))
        .collect();
    let (d_conf, d_err, d_miss, d_lat, d_slots) = submit_and_track(&rpc, &disjoint, &rpc);
    println!(
        "DISJOINT: confirmed={d_conf} errored={d_err} missing={d_miss} \
         median_lat={}ms max_lat={}ms slots={d_slots}",
        median(&d_lat),
        d_lat.last().copied().unwrap_or(0),
    );

    // T07/T16 invariant: nothing may silently vanish.
    assert_eq!(c_miss, 0, "conflicting batch lost {c_miss} txs (drop w/o forward)");
    assert_eq!(d_miss, 0, "disjoint batch lost {d_miss} txs");
    assert_eq!(c_conf, N, "conflicting batch: only {c_conf}/{N} confirmed");
    assert_eq!(d_conf, N, "disjoint batch: only {d_conf}/{N} confirmed");

    // T01 verdict: conflicting flood must not stall inclusion vs disjoint.
    // Liveness is the invariant (asserted above: 0 missing, all confirmed).
    // The latency ratio / slot gap is a MEASUREMENT, not a verdict: same-account
    // txs serialize by Solana's account-lock model, so a gap is expected and
    // cannot isolate the direct worker without a central-scheduler control arm.
    // Fail only on a genuine stall: conflicting batch taking >60 slots.
    let ratio = median(&c_lat) as f64 / median(&d_lat).max(1) as f64;
    println!("T01: conflicting/disjoint median latency ratio = {ratio:.2}x");
    assert!(
        c_slots <= 60,
        "T01 STALL: conflicting batch took {c_slots} slots to confirm all {N} txs"
    );
    println!("T01 PASS: conflicting flood lands (ratio {ratio:.2}x, {c_slots} slots)");
}

#[test]
fn test_non_leader_forwarding_latency() {
    let cluster = new_cluster();
    let leader_rpc = entry_rpc(&cluster);
    let other = other_rpc(&cluster);
    wait_slots(&leader_rpc, 5, Duration::from_secs(60));

    // Label which RPC is the current leader right now. Validator identity
    // comes from the validator keypair (ContactInfo has no id field here).
    let slot = leader_rpc.get_slot().unwrap();
    let leaders = leader_rpc.get_slot_leaders(slot, 4).unwrap();
    let entry_rpc_addr = cluster.entry_point_info.rpc().unwrap();
    let mut rpc_to_identity: HashMap<std::net::SocketAddr, Pubkey> = HashMap::new();
    for v in cluster.validators.values() {
        rpc_to_identity.insert(
            v.info.contact_info.rpc().unwrap(),
            v.info.keypair.pubkey(),
        );
    }
    let entry_id = rpc_to_identity[&entry_rpc_addr];
    let entry_is_leader = leaders.first() == Some(&entry_id);
    println!("entry_is_leader={entry_is_leader} leaders={leaders:?} (slot {slot})");
    let (to_leader, to_non_leader) = if entry_is_leader {
        (&leader_rpc, &other)
    } else {
        (&other, &leader_rpc)
    };

    let mk_batch = |rpc: &RpcClient| -> Vec<solana_sdk::transaction::Transaction> {
        let bh = rpc.get_latest_blockhash().unwrap();
        (0..32)
            .map(|_| {
                system_transaction::transfer(
                    &cluster.funding_keypair,
                    &Pubkey::new_unique(),
                    1_000,
                    bh,
                )
            })
            .collect()
    };
    let (l_conf, _l_err, l_miss, l_lat, l_slots) = submit_and_track(to_leader, &mk_batch(to_leader), to_leader);
    println!(
        "LEADER: confirmed={l_conf} missing={l_miss} median_lat={}ms slots={l_slots}",
        median(&l_lat)
    );
    let (n_conf, _n_err, n_miss, n_lat, n_slots) = submit_and_track(to_non_leader, &mk_batch(to_non_leader), to_leader);
    println!(
        "NON-LEADER: confirmed={n_conf} missing={n_miss} median_lat={}ms slots={n_slots}",
        median(&n_lat)
    );
    assert_eq!(l_miss, 0, "leader batch lost txs");
    assert_eq!(n_miss, 0, "non-leader batch lost txs (forwarding drop)");
    assert_eq!(l_conf, 32);
    assert_eq!(n_conf, 32);
    // T05 verdict: forwarded txs must not need >5 extra slots vs leader-direct.
    assert!(
        n_slots <= l_slots + 5,
        "T05 STALL: non-leader batch took {n_slots} slots vs leader {l_slots}"
    );
    println!("T05 PASS: non-leader forwarding within 5 slots of leader-direct");
}
