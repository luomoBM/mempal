mod common;

use std::fs;
use std::path::PathBuf;

use common::{
    CliHome, assert_has, assert_json, evidence_drawer, evidence_link, insert_with_vec,
    knowledge_card, start_embedding_stub, vec384,
};
use mempal::core::config::Config;
use mempal::core::db::Database;
use mempal::core::types::{
    KnowledgeEvidenceRole::Supporting, KnowledgeStatus::Promoted, KnowledgeTier::Shu, MemoryKind,
    Provenance, RuntimeAdoptionEvent, RuntimeAdoptionFilter, RuntimeAdoptionSignal,
    RuntimeAdoptionTrack,
};
use serde_json::{Value, json};
use tempfile::TempDir;

struct Phase3(CliHome);

impl Phase3 {
    fn new() -> Self {
        Self(CliHome::new())
    }
    fn ok(&self, cmd: &str) -> String {
        self.0.ok_s(&format!("phase3 {cmd}"))
    }
    fn err(&self, cmd: &str) -> String {
        self.0.err_s(&format!("phase3 {cmd}"))
    }
    fn err_has(&self, cmd: &str, needle: &str) {
        self.0.err_has(&format!("phase3 {cmd}"), needle);
    }
    fn json(&self, cmd: &str) -> Value {
        self.0.json_s(&format!("phase3 {cmd} --format json"))
    }
    fn check(&self, cmd: &str, expected: Value) -> Value {
        let v = self.json(cmd);
        assert_json(&v, expected);
        v
    }
    fn record_accepted(&self, prefix: &str, count: usize) {
        for i in 0..count {
            self.ok(&format!("adoption record --id {prefix}_{i} --track card_context --signal accepted --feature include_cards --query 'skill trigger context'"));
        }
    }
    fn record_signals(&self, pairs: &[(&str, &str)]) {
        for (id, sig) in pairs {
            self.ok(&format!("adoption record --id {id} --track card_context --signal {sig} --feature include_cards"));
        }
    }
    fn record_rollback(&self, id: &str) {
        self.ok(&format!("adoption record --id {id} --track card_context --signal rollback --feature include_cards --note 'reverted card context default'"));
    }
    fn events(&self) -> Vec<RuntimeAdoptionEvent> {
        self.0
            .db()
            .list_runtime_adoption_events(&RuntimeAdoptionFilter::default(), 10)
            .expect("ev")
    }
    fn set_cards_default(&self, enabled: bool) {
        self.0
            .write_config(&format!("[context]\ninclude_cards_default = {enabled}\n"));
    }
    fn cards_default(&self) -> bool {
        Config::load_from(&self.0.path().join(".mempal/config.toml"))
            .expect("cfg")
            .context
            .include_cards_default
    }
    fn write_report(&self, name: &str, body: &str) -> PathBuf {
        let p = self.0.path().join(name);
        fs::write(&p, body).expect("write report");
        p
    }
    fn insert_card(&self, id: &str) {
        let mut c = knowledge_card(
            id,
            Shu,
            Promoted,
            "general",
            &format!("Statement for {id}."),
        );
        c.anchor_id = "repo://mempal".into();
        self.0.db().insert_knowledge_card(&c).expect("card");
    }
}

fn has_str(v: &Value, needle: &str) -> bool {
    v.as_array()
        .expect("a")
        .iter()
        .any(|x| x.as_str().is_some_and(|s| s.contains(needle)))
}

#[test]
fn test_runtime_adoption_event_roundtrip_db() {
    let tmp = TempDir::new().expect("tempdir");
    let db = Database::open(&tmp.path().join("palace.db")).expect("open db");
    assert_eq!(db.schema_version().expect("schema"), 9);

    let event = RuntimeAdoptionEvent {
        id: "adoption_test".into(),
        track: RuntimeAdoptionTrack::RuntimeAdoption,
        signal: RuntimeAdoptionSignal::Accepted,
        feature: "context-pack".into(),
        query: Some("how should the agent choose skills?".into()),
        context_hash: Some("ctx123".into()),
        card_id: None,
        evaluator_id: None,
        research_report_id: None,
        note: Some("agent used the context pack".into()),
        metadata: Some(json!({"source": "test"})),
        created_at: "1777710000".into(),
    };
    db.insert_runtime_adoption_event(&event).expect("insert");
    let filter = RuntimeAdoptionFilter {
        track: Some(RuntimeAdoptionTrack::RuntimeAdoption),
        feature: Some("context-pack".into()),
    };
    assert_eq!(
        db.list_runtime_adoption_events(&filter, 10).expect("list"),
        vec![event]
    );
}

#[test]
fn test_cli_phase3_stats_gates_and_readiness() {
    let empty = Phase3::new();
    let blocked = empty.check(
        "readiness card-context-default",
        json!({"writes": false, "ready": false, "decision": "keep_opt_in"}),
    );
    assert!(
        has_str(&blocked["reasons"], "insufficient accepted evidence") && empty.events().is_empty()
    );
    empty.check(
        "gate card-embeddings",
        json!({"ready": false, "stats.misses": 0}),
    );
    empty.check(
        "gate evaluator-api",
        json!({"candidate": "evaluator-api", "ready": false, "required_track": "evaluator"}),
    );

    let p = Phase3::new();
    p.record_accepted("card_context_accept", 3);
    p.check(
        "adoption stats --track card_context",
        json!({"accepted": 3, "rollbacks": 0}),
    );
    p.check(
        "gate card-context-default",
        json!({"ready": true, "required_track": "card_context"}),
    );
    p.check("readiness card-context-default", json!({"writes": false, "ready": true, "decision": "eligible_for_future_default_spec", "review.stats.accepted": 3}));
    assert_eq!(p.events().len(), 3);

    p.record_signals(&[("readiness_rollback_1", "rollback")]);
    let rb = p.check(
        "readiness card-context-default",
        json!({"ready": false, "decision": "keep_opt_in"}),
    );
    assert!(has_str(&rb["reasons"], "rollback evidence"));
}

#[test]
fn test_cli_phase3_default_proposal_and_opt_in_boundary() {
    let p = Phase3::new();
    p.check(
        "default-proposal card-context --rollback-criterion 'rollback on contradiction'",
        json!({"proposal_ready": false, "readiness.ready": false}),
    );

    let db = p.0.db();
    insert_with_vec(
        &db,
        &evidence_drawer(
            "drawer_default_off_evidence",
            "card context evidence",
            "phase3",
        ),
        &vec384(0.25),
    );
    drop(db);
    p.insert_card("card_default_off");
    let link = evidence_link(
        "link_off",
        "card_default_off",
        "drawer_default_off_evidence",
        Supporting,
    );
    p.0.db()
        .insert_knowledge_evidence_link(&link)
        .expect("link");
    p.record_accepted("proposal_accept", 3);

    let no_rb = p.check(
        "default-proposal card-context",
        json!({"proposal_ready": false}),
    );
    assert!(has_str(&no_rb["reasons"], "rollback criteria are required"));

    p.check("default-proposal card-context --rollback-criterion 'rollback on contradiction or user-visible degradation'", json!({"writes": false, "candidate": "card-context", "proposal_ready": true, "decision": "eligible_for_default_on_spec", "readiness.ready": true}));
    assert_eq!(p.events().len(), 3);

    let ctx: Value = serde_json::from_str(&p.0.ok_embed_s(
        "card-aware",
        vec384(0.25),
        "context card-aware --format json",
    ))
    .expect("ctx");
    let has_card = ctx["sections"]
        .as_array()
        .expect("s")
        .iter()
        .flat_map(|s| s["items"].as_array().expect("i"))
        .any(|i| i["card_id"] == "card_default_off");
    assert!(!has_card, "cards should remain opt-in by default");
}

#[test]
fn test_cli_phase3_default_and_rollback_controls() {
    let p = Phase3::new();
    let enable =
        "default-control card-context --enable --rollback-criterion 'disable if rollbacks appear'";
    p.check(
        enable,
        json!({"applied": false, "include_cards_default": false}),
    );
    assert!(!p.cards_default());

    p.record_accepted("control_accept", 3);
    p.check(
        enable,
        json!({"applied": true, "include_cards_default": true}),
    );
    assert!(p.cards_default());
    assert!(
        fs::read_to_string(p.0.path().join(".mempal/config.toml"))
            .expect("cfg")
            .contains("include_cards_default = true")
    );

    let p_dis = Phase3::new();
    p_dis.set_cards_default(true);
    p_dis.check(
        "default-control card-context --disable",
        json!({"applied": true, "include_cards_default": false}),
    );
    assert!(!p_dis.cards_default() && p_dis.events().is_empty());

    let p_rb = Phase3::new();
    p_rb.set_cards_default(true);
    p_rb.check(
        "rollback-control card-context --execute",
        json!({"writes": false, "rollback_required": false, "applied": false}),
    );
    assert!(p_rb.cards_default());

    p_rb.record_rollback("rollback_1");
    p_rb.check(
        "rollback-control card-context",
        json!({"writes": false, "rollback_required": true, "applied": false}),
    );
    assert!(p_rb.cards_default());
    p_rb.check(
        "rollback-control card-context --execute",
        json!({"writes": true, "rollback_required": true, "applied": true}),
    );
    assert!(!p_rb.cards_default() && p_rb.events().len() == 1);
    p_rb.check(
        "rollback-control card-context --execute",
        json!({"writes": false, "rollback_required": true, "applied": false}),
    );
    assert!(!p_rb.cards_default());
}

#[test]
fn test_cli_phase3_adoption_guidance_policy_and_prepare_record() {
    let p = Phase3::new();
    let g = p.check("adoption guidance", json!({"version": 1, "recording_rule": "record only concrete runtime outcomes, not speculation"}));
    for field in ["track", "signal", "feature"] {
        assert!(
            g["required_fields"]
                .as_array()
                .expect("rf")
                .iter()
                .any(|f| f == field)
        );
    }
    let sigs = g["signals"].as_array().expect("sig");
    assert!(
        sigs.iter().any(|s| s["signal"] == "used"
            && s["when"].as_str().expect("w").contains("actually consumed"))
    );
    assert!(
        sigs.iter()
            .any(|s| s["signal"] == "rollback"
                && s["when"].as_str().expect("w").contains("reverted"))
    );
    assert!(g["tracks"].as_array().expect("tr").iter().any(|t| {
        t["track"] == "card_context"
            && t["feature_examples"]
                .as_array()
                .expect("fe")
                .iter()
                .any(|f| f == "include_cards")
    }));
    assert_has(
        &p.ok("adoption guidance"),
        &[
            "version=1",
            "recording_rule=record only concrete runtime outcomes, not speculation",
            "signal=used",
            "track=card_context",
        ],
    );

    let pol = p.check(
        "adoption instrumentation-policy",
        json!({"writes": false, "version": 1, "default_mode": "manual_only"}),
    );
    assert!(
        pol["allowed_modes"]
            .as_array()
            .expect("am")
            .iter()
            .any(|m| m["mode"] == "opt_in_wrapper"
                && m["requires_execute"] == true
                && m["requires_checked_capture"] == true)
    );
    assert!(
        pol["forbidden_modes"]
            .as_array()
            .expect("fm")
            .iter()
            .any(|m| m == "implicit_background_capture")
    );
    assert!(
        has_str(&pol["requirements"], "opt-out")
            && has_str(&pol["rollback_requirements"], "rollback")
    );

    let plan = p.check("adoption prepare-record --track card_context --signal accepted --feature include_cards --query 'skill trigger'", json!({"writes": false, "record_payload.action": "record", "record_payload.track": "card_context", "record_payload.signal": "accepted", "record_payload.feature": "include_cards", "record_payload.query": "skill trigger"}));
    assert_eq!(
        plan["record_command"].as_array().expect("cmd")[..4],
        [
            json!("mempal"),
            json!("phase3"),
            json!("adoption"),
            json!("record")
        ]
    );
    assert_has(
        &p.ok("adoption prepare-record --track card_context --signal used --feature include_cards"),
        &[
            "writes=false",
            "mempal phase3 adoption record",
            "action=record",
        ],
    );
    assert!(p.events().is_empty());
}

#[test]
fn test_cli_phase3_adoption_capture_and_wrap() {
    let p = Phase3::new();
    let dry = p.check("adoption capture --surface card-context --outcome accepted --card-id card_1 --query 'skill trigger' --note 'card helped'", json!({"writes": false, "execute": false, "surface": "card-context", "outcome": "accepted", "record_plan.writes": false, "record_quality.quality": "ready", "record_plan.record_payload.track": "card_context", "record_plan.record_payload.signal": "accepted", "record_plan.record_payload.feature": "include_cards"}));
    assert!(dry["record_checked"].is_null() && p.events().is_empty());

    p.check("adoption capture --surface card-context --outcome accepted --execute", json!({"writes": false, "execute": true, "record_quality.quality": "warning", "record_checked.writes": false, "record_checked.blocked": true}));
    assert!(p.events().is_empty());

    p.insert_card("card_1");
    p.check("adoption capture --surface card-context --outcome accepted --card-id card_1 --query 'skill trigger' --note 'card helped' --execute", json!({"writes": true, "execute": true, "record_checked.writes": true, "record_checked.blocked": false, "record_checked.record_quality.quality": "ready"}));
    assert_eq!(
        (p.events().len(), p.events()[0].feature.as_str()),
        (1, "include_cards")
    );

    let w = Phase3::new();
    assert_json(&w.0.json_s("phase3 adoption wrap --surface runtime-context --query 'context pack' --format json -- sh -c 'printf wrapper-child; exit 0'"), json!({"writes": false, "execute": false, "child_exit_code": 0, "child_stdout": "wrapper-child", "outcome": "accepted", "capture.record_quality.quality": "ready"}));

    let w_fail =
        w.0.run_s("phase3 adoption wrap --surface runtime-context --format json -- sh -c 'exit 7'");
    assert_eq!(w_fail.status.code(), Some(7));
    assert_json(
        &serde_json::from_slice(&w_fail.stdout).expect("json"),
        json!({"writes": false, "child_exit_code": 7, "outcome": "rejected"}),
    );

    assert_json(
        &w.0.json_s(
            "phase3 adoption wrap --surface card-context --execute --format json -- sh -c 'exit 0'",
        ),
        json!({"writes": false, "capture.record_quality.quality": "warning", "capture.record_checked.blocked": true}),
    );
    assert!(w.events().is_empty());

    assert_json(&w.0.json_s("phase3 adoption wrap --surface runtime-context --query 'context pack' --note 'wrapper helped' --execute --format json -- sh -c 'exit 0'"), json!({"writes": true, "capture.record_checked.blocked": false}));
    let we = w.events();
    assert_eq!(
        (we.len(), &we[0].signal),
        (1, &RuntimeAdoptionSignal::Accepted)
    );
}

#[test]
fn test_cli_phase3_check_record_record_checked_review_and_analytics() {
    let p = Phase3::new();
    let ok = p.check("adoption check-record --track card_context --signal accepted --feature include_cards --query 'skill trigger' --card-id card_1 --note 'card evidence helped'", json!({"writes": false, "valid": true, "quality": "ready"}));
    assert!(ok["errors"].as_array().expect("e").is_empty());

    let warn = p.check(
        "adoption check-record --track card_context --signal accepted --feature include_cards",
        json!({"writes": false, "valid": true, "quality": "warning"}),
    );
    assert!(
        has_str(&warn["warnings"], "concrete outcome context")
            && has_str(&warn["warnings"], "card_id")
    );

    let inv = p.check(
        "adoption check-record --track card_context --signal accepted --feature '   '",
        json!({"writes": false, "valid": false, "quality": "invalid"}),
    );
    assert!(has_str(&inv["errors"], "feature must not be empty"));

    let blk_w = p.check(
        "adoption record-checked --track card_context --signal accepted --feature include_cards",
        json!({"writes": false, "blocked": true, "record_quality.quality": "warning"}),
    );
    assert!(blk_w["event"].is_null());

    let blk_i = p.check("adoption record-checked --track card_context --signal accepted --feature '   ' --allow-warnings", json!({"writes": false, "blocked": true, "record_quality.quality": "invalid"}));
    assert!(blk_i["event"].is_null() && p.events().is_empty());

    let wr_ok = p.check("adoption record-checked --track runtime_adoption --signal accepted --feature context_pack --query 'skill trigger' --note 'context guidance helped'", json!({"writes": true, "blocked": false, "record_quality.quality": "ready"}));
    assert!(wr_ok["event"]["id"].as_str().expect("id").len() > 8);

    let wr_w = p.check("adoption record-checked --track card_context --signal accepted --feature include_cards --allow-warnings", json!({"writes": true, "blocked": false, "record_quality.quality": "warning"}));
    assert!(wr_w["event"]["id"].as_str().expect("id").len() > 8 && p.events().len() == 2);

    let rev = Phase3::new();
    rev.check(
        "adoption review --track evaluator",
        json!({"writes": false, "total": 0, "conclusion": "no_evidence"}),
    );
    assert!(rev.events().is_empty());

    rev.record_signals(&[
        ("r_a1", "accepted"),
        ("r_a2", "accepted"),
        ("r_r1", "rejected"),
    ]);
    rev.check("adoption review --track card_context", json!({"writes": false, "total": 3, "stats.accepted": 2, "stats.rejected": 1, "features.0.feature": "include_cards"}));
    assert_eq!(rev.events().len(), 3);
    rev.check(
        "adoption review --track card_context --signal accepted",
        json!({"total": 2, "stats.accepted": 2, "stats.rejected": 0}),
    );

    let ana = rev.check("adoption analytics", json!({"writes": false}));
    let grp = ana["groups"]
        .as_array()
        .expect("g")
        .iter()
        .find(|g| g["feature"] == "include_cards")
        .expect("grp");
    assert_json(grp, json!({"accepted": 2, "rejected": 1}));
    assert!(
        grp["recommendation"]
            .as_str()
            .unwrap_or_default()
            .contains("observe")
    );
    assert_has(
        &rev.ok("adoption analytics --format plain"),
        &["adoption analytics", "include_cards", "accepted=2"],
    );
}

#[test]
fn test_cli_phase3_evaluator_advise_and_research_plans() {
    let p = Phase3::new();
    p.check("evaluator advise --evaluator-id eval_policy --subject-kind dao_ren --subject-id k1 --proposed-action promote --evidence-ref e1 --evidence-ref e2", json!({"writes": false, "lifecycle_authority": false, "deterministic_gate_required": true, "recommendation": "advisory_support", "adoption_capture.record_payload.track": "evaluator", "adoption_capture.record_payload.feature": "advisory_gate"}));
    let dt = p.check("evaluator advise --evaluator-id eval_policy --subject-kind dao_tian --subject-id k1 --proposed-action canonical --evidence-ref e1", json!({"requires_human_review": true, "recommendation": "requires_human_review"}));
    assert!(has_str(
        &dt["reasons"],
        "dao_tian canonicalization requires human review"
    ));
    p.check("evaluator advise --evaluator-id eval_policy --subject-kind dao_ren --subject-id k1 --proposed-action promote", json!({"recommendation": "needs_evidence"}));
    p.check("evaluator advise --evaluator-id eval_policy --subject-kind dao_ren --subject-id k1 --proposed-action promote --evidence-ref e1 --counterexample-ref c1 --risk-note 'contradiction risk'", json!({"recommendation": "do_not_promote"}));
    assert!(p.events().is_empty());

    let bad = p.write_report("bad.json", "{}");
    let bad_s = bad.to_str().expect("utf8");
    assert_has(
        &p.ok(&format!("research-validate-plan '{bad_s}'")),
        &[
            "valid=false",
            "error=report_id is required",
            "error=sources must contain at least one item",
        ],
    );
    let ing_bad = p.check(
        &format!("research-ingest-plan '{bad_s}' --execute"),
        json!({"valid": false, "writes": false}),
    );
    assert!(
        has_str(&ing_bad["errors"], "report_id is required")
            && p.0.db().top_drawers(10).expect("d").is_empty()
    );

    let r1 = p.write_report("r1.json", &json!({"report_id": "research_001", "title": "Agent memory retrieval notes", "sources": [{"id": "src_1", "url": "https://example.invalid/report"}], "findings": [{"summary": "Research findings must enter memory as evidence first."}], "candidate_insights": [{"statement": "measure before defaulting cards"}]}).to_string());
    let r1_s = r1.to_str().expect("utf8");
    p.check(
        &format!("research-validate-plan '{r1_s}'"),
        json!({"valid": true, "source_count": 1, "candidate_insight_count": 1}),
    );
    let dry = p.check(&format!("research-ingest-plan '{r1_s}'"), json!({"valid": true, "writes": false, "planned_evidence_count": 1, "candidate_insight_count": 1, "candidate_insights.0.suggested_command.0": "mempal"}));
    assert_eq!(
        (
            dry["evidence_drawers"].as_array().expect("d").len(),
            dry["candidate_insights"].as_array().expect("c").len()
        ),
        (1, 1)
    );
    assert!(p.0.db().top_drawers(10).expect("d").is_empty());

    let r2 = p.write_report("r2.json", &json!({"report_id": "research_p67_002", "title": "Research adapter evidence", "sources": [{"id": "src_1", "url": "https://example.invalid/a"}], "findings": [{"summary": "First finding becomes research evidence."}, {"summary": "Second finding becomes research evidence."}], "candidate_insights": []}).to_string());
    let r2_s = r2.to_str().expect("utf8");
    let (endpoint, handle) = start_embedding_stub(1, 2, "research evidence.", true, vec384(0.25));
    p.0.write_api_config(&endpoint);
    let ex1 = p.check(
        &format!("research-ingest-plan '{r2_s}' --execute"),
        json!({"valid": true, "writes": true, "created_count": 2, "skipped_count": 0}),
    );
    handle.join().expect("join embedding stub");
    let drawers = ex1["evidence_drawers"].as_array().expect("d");
    let db = p.0.db();
    assert_eq!(
        (drawers.len(), db.top_drawers(10).expect("d").len()),
        (2, 2)
    );
    for d in drawers {
        let s = db
            .get_drawer(d["drawer_id"].as_str().expect("id"))
            .expect("g")
            .expect("e");
        assert_eq!(
            (s.memory_kind, s.provenance, s.tier, s.status),
            (MemoryKind::Evidence, Some(Provenance::Research), None, None)
        );
    }
    p.check(
        &format!("research-ingest-plan '{r2_s}' --execute"),
        json!({"created_count": 0, "skipped_count": 2}),
    );
    assert_eq!(p.0.db().top_drawers(10).expect("d").len(), 2);
}

#[test]
fn test_cli_phase3_rejects_invalid_inputs_and_formats() {
    let p = Phase3::new();
    let r = p.write_report("r3.json", &json!({"report_id": "research_p67_003", "title": "Research", "sources": [{"url": "https://example.invalid/a"}], "findings": [{"summary": "Finding."}]}).to_string());
    let r_cmd = format!(
        "research-ingest-plan '{}' --format yaml",
        r.to_str().expect("utf8")
    );

    p.err_has(
        "readiness unknown --format json",
        "unsupported phase3 readiness candidate",
    );
    p.err_has(
        "default-proposal unknown --format json",
        "unsupported phase3 default proposal candidate",
    );
    p.err_has(
        "default-control unknown --enable --rollback-criterion r --format json",
        "unsupported phase3 default-control candidate",
    );
    assert!(!p.0.path().join(".mempal/config.toml").exists());
    p.err_has(
        "rollback-control unknown --execute --format json",
        "unsupported phase3 rollback-control candidate",
    );
    assert!(!p.0.path().join(".mempal/config.toml").exists());
    p.err_has(
        "adoption guidance --format yaml",
        "unsupported phase3 adoption format",
    );
    p.err_has(
        "adoption instrumentation-policy --format yaml",
        "unsupported phase3 adoption format",
    );
    p.err_has(
        "adoption prepare-record --track invalid --signal accepted --feature x",
        "unsupported runtime adoption track",
    );
    p.err_has(
        "adoption record --track invalid --signal accepted --feature x",
        "unsupported runtime adoption track",
    );
    p.err_has(
        "adoption capture --surface unknown --outcome accepted",
        "unsupported adoption capture surface",
    );
    p.err_has(
        "evaluator advise --subject-kind dao_ren --subject-id k1 --proposed-action promote",
        "evaluator-id is required",
    );
    p.err_has(&r_cmd, "unsupported phase3 research ingest format");

    let missing_child = p.err("adoption wrap --surface runtime-context");
    assert!(
        missing_child.contains("required") || missing_child.contains("command"),
        "{missing_child}"
    );
}
