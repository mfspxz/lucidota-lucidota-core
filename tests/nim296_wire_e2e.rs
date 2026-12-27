//! nim296 rows 38–41 production-E2E + wire-consumer: the real `lucid`
//! binary, one gate command through argv and stdin-JSONL transports
//! with equal stable receipt hash, comparator mutation, denials
//! (gate Unknown, blank-evidence handoff, stale fleet epoch),
//! malformed line survival, and SIGKILL restart over the durable
//! correction chain.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_lucid")
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("lucid-wire-e2e-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn call(store: &PathBuf, req: &Value) -> (bool, Value) {
    let out = Command::new(bin())
        .args(["call", "--store", store.to_str().unwrap(), "--input", &req.to_string()])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("stdout not JSON: {}", String::from_utf8_lossy(&out.stdout)));
    (out.status.success(), v)
}

fn serve(store: &PathBuf) -> Child {
    Command::new(bin())
        .args(["serve", "--store", store.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

fn roundtrip(child: &mut Child, lines: &[String]) -> Vec<Value> {
    let stdin = child.stdin.as_mut().unwrap();
    for l in lines {
        writeln!(stdin, "{l}").unwrap();
    }
    stdin.flush().unwrap();
    let mut reader = BufReader::new(child.stdout.as_mut().unwrap());
    lines
        .iter()
        .map(|_| {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        })
        .collect()
}

#[test]
fn gate_command_two_transports_equal_receipt() {
    let dir = tmpdir("gate");
    let store = dir.join("corrections.jsonl");
    let evidence = dir.join("evidence.txt");
    std::fs::write(&evidence, b"measured bytes").unwrap();
    let req = json!({"op": "gate", "input": {
        "claim": "evidence file exists",
        "evidence": [evidence.to_str().unwrap()],
    }});

    let (ok, argv_resp) = call(&store, &req);
    assert!(ok, "{argv_resp}");
    assert_eq!(argv_resp["verdict"], "Proven");

    let mut child = serve(&store);
    let stdin_resp = roundtrip(&mut child, &[req.to_string()]).pop().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(stdin_resp["ok"], true, "{stdin_resp}");
    assert_eq!(argv_resp["output"], stdin_resp["output"]);
    assert_eq!(argv_resp["receipt_hash"], stdin_resp["receipt_hash"]);

    // Comparator mutation: different claim, different receipt.
    let mutated = json!({"op": "gate", "input": {
        "claim": "a different claim entirely",
        "evidence": [evidence.to_str().unwrap()],
    }});
    let (_, m) = call(&store, &mutated);
    assert_ne!(m["receipt_hash"], argv_resp["receipt_hash"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn denials_are_receipted() {
    let dir = tmpdir("denied");
    let store = dir.join("corrections.jsonl");

    // Gate with no evidence: Unknown + laundering suspect, nonzero exit.
    let (ok, v) = call(&store, &json!({"op": "gate", "input": {"claim": "trust me"}}));
    assert!(!ok, "{v}");
    assert_eq!(v["verdict"], "Unknown");
    assert_eq!(v["error"]["claim_laundering_suspect"], true, "{v}");
    assert!(v["receipt_hash"].as_str().unwrap().starts_with("sha256:"));

    // Blank-evidence handoff denied; real evidence hands off unsigned.
    let (ok, v) = call(&store, &json!({"op": "receipt.handoff", "input": {
        "worker": "w1", "task": "t", "evidence": ["", "   "]}}));
    assert!(!ok);
    assert_eq!(v["verdict"], "Denied", "{v}");
    let (ok, v) = call(&store, &json!({"op": "receipt.handoff", "input": {
        "worker": "w1", "task": "t", "evidence": ["cargo test: ok"]}}));
    assert!(ok, "{v}");
    assert_eq!(v["output"]["signed"], false, "honestly unsigned: {v}");

    // Malformed stdin line rejected, loop survives.
    let mut child = serve(&store);
    let resps = roundtrip(&mut child, &[
        "not json".to_string(),
        json!({"op": "correct.verify", "input": {}}).to_string(),
    ]);
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(resps[0]["verdict"], "Rejected");
    assert_eq!(resps[1]["output"]["valid"], true, "{:?}", resps[1]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fleet_epoch_fencing_over_serve() {
    let dir = tmpdir("fleet");
    let store = dir.join("corrections.jsonl");
    let mut child = serve(&store);
    let resps = roundtrip(&mut child, &[
        json!({"op": "fleet.register", "input": {"daemon": "d1"}}).to_string(),
        json!({"op": "fleet.enqueue", "input": {"id": "t1", "payload": "p"}}).to_string(),
        // Stale epoch claim denied.
        json!({"op": "fleet.claim", "input": {"daemon": "d1", "epoch": 99}}).to_string(),
        json!({"op": "fleet.claim", "input": {"daemon": "d1", "epoch": 1}}).to_string(),
        // Re-register: epoch 2, stale complete denied, current completes.
        json!({"op": "fleet.register", "input": {"daemon": "d1"}}).to_string(),
        json!({"op": "fleet.complete", "input": {"daemon": "d1", "epoch": 1, "task": "t1"}})
            .to_string(),
    ]);
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(resps[0]["output"]["epoch"], 1, "{:?}", resps[0]);
    assert_eq!(resps[2]["verdict"], "Denied", "{:?}", resps[2]);
    assert_eq!(resps[3]["output"]["task"], "t1", "{:?}", resps[3]);
    assert_eq!(resps[4]["output"]["epoch"], 2, "{:?}", resps[4]);
    assert_eq!(resps[5]["verdict"], "Denied", "stale owner completes nothing: {:?}", resps[5]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sigkill_restart_correction_chain_persists() {
    let dir = tmpdir("restart");
    let store = dir.join("corrections.jsonl");
    let mut child = serve(&store);
    let resp = roundtrip(&mut child, &[
        json!({"op": "correct.add", "input": {
            "rule": "lane I restart rule", "category": "discipline",
            "source": "nim296-wire-e2e"}})
        .to_string(),
    ])
    .pop()
    .unwrap();
    assert_eq!(resp["ok"], true, "{resp}");
    child.kill().unwrap(); // SIGKILL
    child.wait().unwrap();

    let mut child = serve(&store);
    let resps = roundtrip(&mut child, &[
        json!({"op": "correct.find", "input": {"query": "restart rule"}}).to_string(),
        json!({"op": "correct.verify", "input": {}}).to_string(),
    ]);
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        resps[0]["output"]["corrections"].as_array().unwrap().len(),
        1,
        "{:?}",
        resps[0]
    );
    assert_eq!(resps[1]["output"]["valid"], true, "{:?}", resps[1]);
    let _ = std::fs::remove_dir_all(&dir);
}
