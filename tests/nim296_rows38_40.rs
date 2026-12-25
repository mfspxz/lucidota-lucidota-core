//! NIM-296 rows 38/39/40 (C1+C2): fleet fencing, evidence gate,
//! correction chain.
use lucidota_core::correction::CorrectionStore;
use lucidota_core::fleet::*;
use lucidota_core::gate::*;
use chrono::Utc;

#[test]
fn c1_r038_claim_complete_with_current_epoch() {
    let mut s = Supervisor::new(60);
    let tok = s.register("d1");
    s.enqueue("t1", "payload");
    let claim = s.claim_at("d1", Some(tok), Utc::now()).unwrap();
    assert_eq!(claim.id, "t1");
    assert!(s.complete("d1", Some(tok), "t1"));
    assert_eq!(s.queue_depth(), 0);
}
#[test]
fn c2_r038_stale_epoch_cannot_claim_complete_or_heartbeat() {
    let mut s = Supervisor::new(60);
    let old = s.register("d1");
    s.enqueue("t1", "payload");
    let claim = s.claim_at("d1", Some(old), Utc::now()).unwrap();
    let new = s.reregister("d1");
    assert_ne!(old, new);
    assert!(!s.complete("d1", Some(old), &claim.id), "stale owner completes nothing");
    assert!(s.claim_at("d1", Some(old), Utc::now()).is_none());
    assert!(s.claim_at("d1", None, Utc::now()).is_none(), "no token once epoch exists");
    let hb = Heartbeat::now("d1", Role::Worker, DaemonState::Running, 1).with_owner(old);
    assert!(s.heartbeat(hb).is_err());
    // New incarnation can claim the released task.
    assert!(s.claim_at("d1", Some(new), Utc::now()).is_some());
}

#[test]
fn c1_r039_host_resolved_evidence_proves() {
    let dir = std::env::temp_dir().join(format!("nim296-gate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("evidence.txt");
    std::fs::write(&f, b"evidence bytes").unwrap();
    let claim = Claim::new("thing happened").with_evidence(EvidenceRef::unverified(f.to_str().unwrap()));
    let resolver = FileEvidenceResolver { observer: "test-host".into() };
    assert_eq!(evaluate_resolved(&claim, &resolver).verdict, Verdict::Proven);
}
#[test]
fn c2_r039_caller_asserted_verified_never_proves() {
    let claim = Claim::new("trust me").with_evidence(EvidenceRef::verified("/nonexistent/path/xyz"));
    assert_eq!(evaluate(&claim).verdict, Verdict::Unknown);
    let resolver = FileEvidenceResolver { observer: "test-host".into() };
    assert_eq!(evaluate_resolved(&claim, &resolver).verdict, Verdict::Unknown);
    let bare = Claim::new("no evidence at all");
    let v = evaluate(&bare);
    assert_eq!(v.verdict, Verdict::Unknown);
    assert!(v.claim_laundering_suspect);
}

fn tmp_store(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("nim296-corr-{tag}-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}
#[test]
fn c1_r040_seed_chain_verifies_and_append_extends() {
    let path = tmp_store("c1");
    let mut store = CorrectionStore::open(&path).unwrap();
    assert!(store.verify_chain());
    let n = store.list().len();
    assert!(n >= 10);
    store.add("test rule", "discipline", "nim296").unwrap();
    assert_eq!(store.list().len(), n + 1);
    assert_eq!(store.list().last().unwrap().id, n as u64);
    let reopened = CorrectionStore::open(&path).unwrap();
    assert!(reopened.verify_chain());
    assert!(store.add("", "discipline", "x").is_err());
    let _ = std::fs::remove_file(&path);
}
#[test]
fn c2_r040_tampered_or_reordered_chain_refused_on_open() {
    let path = tmp_store("c2");
    {
        let mut store = CorrectionStore::open(&path).unwrap();
        store.add("rule one", "discipline", "nim296").unwrap();
    }
    let raw = std::fs::read_to_string(&path).unwrap();
    // Tamper rule text.
    std::fs::write(&path, raw.replacen("rule one", "rule 0ne", 1)).unwrap();
    assert!(CorrectionStore::open(&path).is_err(), "tampered chain must refuse");
    // Reorder lines (id != position).
    let mut lines: Vec<&str> = raw.lines().collect();
    lines.swap(0, 1);
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    assert!(CorrectionStore::open(&path).is_err(), "reordered chain must refuse");
    // Torn tail refused on append path via open chain check / add.
    std::fs::write(&path, format!("{raw}{{\"id\":99")).unwrap();
    assert!(CorrectionStore::open(&path).is_err());
    let _ = std::fs::remove_file(&path);
}
