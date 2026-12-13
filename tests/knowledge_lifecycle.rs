mod common;

use std::fs;

use common::{
    CliHome, StubEmbedder, assert_json, evidence_drawer, insert_with_vec, knowledge_drawer, svec,
    vec384,
};
use mempal::context::{ContextRequest, assemble_context};
use mempal::core::anchor;
use mempal::core::db::Database;
use mempal::core::types::{
    AnchorKind::{self, Global as GKind, Repo, Worktree},
    Drawer,
    KnowledgeStatus::{self, Candidate, Canonical, Demoted, Promoted},
    KnowledgeTier::{self, DaoRen, DaoTian, Qi, Shu},
    MemoryDomain::{self, Global as GDom, Project},
    MemoryKind,
};
use rusqlite::params;
use serde_json::{Value, json};

fn seed_ev(db: &Database, id: &str, body: &str) {
    let mut d = evidence_drawer(id, body, "lifecycle");
    d.source_file = Some(format!("/tmp/{id}.md"));
    d.added_at = "1713000000".into();
    insert_with_vec(db, &d, &vec384(0.1));
}

fn seed_kn(
    db: &Database,
    id: &str,
    tier: KnowledgeTier,
    st: KnowledgeStatus,
    stmt: &str,
    body: &str,
) {
    let mut d = knowledge_drawer(id, "lifecycle", tier, st, stmt, body);
    d.added_at = "1713000000".into();
    d.importance = 4;
    insert_with_vec(db, &d, &vec384(0.1));
}

fn seed_kn_r(
    db: &Database,
    id: &str,
    tier: KnowledgeTier,
    st: KnowledgeStatus,
    refs: [&[&str]; 4],
) {
    let mut d = knowledge_drawer(id, "lifecycle", tier, st, id, id);
    d.added_at = "1713000000".into();
    d.importance = 4;
    d.supporting_refs = svec(refs[0]);
    d.counterexample_refs = svec(refs[1]);
    d.teaching_refs = svec(refs[2]);
    d.verification_refs = svec(refs[3]);
    insert_with_vec(db, &d, &vec384(0.1));
}

fn seed_anc(
    db: &Database,
    id: &str,
    st: KnowledgeStatus,
    dom: MemoryDomain,
    kind: AnchorKind,
    aid: &str,
    parent: Option<&str>,
) {
    let mut d = knowledge_drawer(
        id,
        "lifecycle",
        Shu,
        st,
        &format!("{id} stmt"),
        &format!("{id} body"),
    );
    d.domain = dom;
    d.anchor_kind = kind;
    d.anchor_id = aid.into();
    d.parent_anchor_id = parent.map(str::to_string);
    insert_with_vec(db, &d, &vec384(0.1));
}

async fn context_ids(home: &CliHome, db: &Database, query: &str) -> Vec<String> {
    let req = ContextRequest {
        query: query.into(),
        domain: Project,
        field: anchor::DEFAULT_FIELD.into(),
        cwd: home.path().to_path_buf(),
        include_evidence: false,
        include_cards: false,
        max_items: 12,
        dao_tian_limit: 1,
        include_distill_suggestions: false,
    };
    let pack = assemble_context(db, &StubEmbedder(vec384(0.1)), req)
        .await
        .expect("ctx");
    pack.sections
        .into_iter()
        .flat_map(|s| s.items)
        .map(|i| i.drawer_id)
        .collect()
}

fn get_d(db: &Database, id: &str) -> Drawer {
    db.get_drawer(id).expect("g").expect("e")
}
fn vec_rows(db: &Database, id: &str) -> i64 {
    db.conn()
        .query_row(
            "SELECT COUNT(*) FROM drawer_vectors WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .expect("vec")
}
fn audit_lines(home: &CliHome) -> Vec<String> {
    fs::read_to_string(home.path().join(".mempal/audit.jsonl"))
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default()
}
fn last_audit(home: &CliHome) -> Value {
    serde_json::from_str(audit_lines(home).last().expect("audit")).expect("audit json")
}
fn table_total(db: &Database) -> i64 {
    db.conn()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |r| r.get(0),
        )
        .expect("tables")
}
fn parse_id(out: &str) -> String {
    out.split_whitespace()
        .find_map(|p| p.strip_prefix("drawer_id="))
        .expect("drawer_id")
        .into()
}
fn find_entry(v: &Value, pred: impl Fn(&Value) -> bool) -> &Value {
    v.as_array()
        .expect("array")
        .iter()
        .find(|e| pred(e))
        .expect("entry")
}

#[test]
fn test_cli_knowledge_publish_anchor_transitions_and_rejections() {
    let (home, db) = CliHome::with_db();
    seed_anc(
        &db,
        "d_wt",
        Promoted,
        Project,
        Worktree,
        "worktree:///tmp/publish-worktree",
        Some("repo://parent"),
    );
    let before = get_d(&db, "d_wt");
    let vecs_b = vec_rows(&db, "d_wt");
    let audit_b = audit_lines(&home).len();
    let schema_b = db.schema_version().expect("s");
    let tables_b = table_total(&db);

    home.ok_has(
        "knowledge publish-anchor d_wt --to repo --reason 'share stable rule'",
        "published d_wt: worktree:worktree:///tmp/publish-worktree -> repo:repo://parent",
    );
    let after = get_d(&db, "d_wt");
    assert_eq!(after.anchor_kind, Repo);
    assert_eq!(after.anchor_id, "repo://parent");
    assert_eq!(after.parent_anchor_id, None);
    assert_eq!(after.content, before.content);
    assert_eq!(after.statement, before.statement);
    assert_eq!(after.status, before.status);
    assert_eq!(after.supporting_refs, before.supporting_refs);
    assert_eq!(vec_rows(&db, "d_wt"), vecs_b);
    assert_eq!(audit_lines(&home).len(), audit_b + 1);
    assert_eq!(db.schema_version().expect("s"), schema_b);
    assert_eq!(table_total(&db), tables_b);
    assert_eq!(last_audit(&home)["command"], "knowledge_publish_anchor");

    seed_anc(
        &db,
        "d_glob",
        Canonical,
        GDom,
        Repo,
        "repo://global-ready",
        None,
    );
    home.ok_s("knowledge publish-anchor d_glob --to global --target-anchor-id global://epistemics --reason 'global law' --reviewer human");
    let g = get_d(&db, "d_glob");
    assert_eq!(g.anchor_kind, GKind);
    assert_eq!(g.anchor_id, "global://epistemics");
    assert_json(
        &last_audit(&home),
        json!({"command": "knowledge_publish_anchor", "details.reviewer": "human"}),
    );

    seed_ev(&db, "d_ev", "evidence");
    seed_anc(
        &db,
        "d_skip",
        Promoted,
        GDom,
        Worktree,
        "worktree:///tmp/skip",
        Some("repo://parent"),
    );
    seed_anc(
        &db,
        "d_cand",
        Candidate,
        Project,
        Worktree,
        "worktree:///tmp/cand",
        Some("repo://parent"),
    );
    seed_anc(&db, "d_inv", Promoted, GDom, Repo, "repo://inv", None);

    home.err_has(
        "knowledge publish-anchor d_skip --to global --target-anchor-id global://x --reason skip",
        "worktree -> global publication is not allowed",
    );
    home.err_has(
        "knowledge publish-anchor d_ev --to repo --reason bad",
        "knowledge anchor publication requires a knowledge drawer",
    );
    home.err_has(
        "knowledge publish-anchor d_cand --to repo --reason bad",
        "publish-anchor requires promoted or canonical knowledge",
    );
    home.err_has(
        "knowledge publish-anchor d_inv --to global --reason missing",
        "--target-anchor-id is required for global publication",
    );
    home.err_has(
        "knowledge publish-anchor d_inv --to repo --target-anchor-id global://wrong --reason bad",
        "expected prefix repo://",
    );

    let u = get_d(&db, "d_skip");
    assert_eq!(u.anchor_kind, Worktree);
    assert_eq!(u.anchor_id, "worktree:///tmp/skip");
    assert_eq!(u.parent_anchor_id.as_deref(), Some("repo://parent"));
}

#[tokio::test]
async fn test_cli_knowledge_promote_demote_audit_and_rejections() {
    let (home, db) = CliHome::with_db();
    seed_ev(&db, "drawer_verify", "validated lifecycle evidence");
    seed_ev(&db, "drawer_cex", "contradicted lifecycle evidence");
    seed_kn(
        &db,
        "drawer_kn",
        DaoRen,
        Candidate,
        "Use lifecycle gates.",
        "lifecycle promote candidate",
    );
    seed_kn(
        &db,
        "drawer_kn_norev",
        DaoRen,
        Candidate,
        "Accept real evidence.",
        "accepted evidence lifecycle",
    );
    seed_kn(
        &db,
        "drawer_other_kn",
        Qi,
        Candidate,
        "Not evidence.",
        "wrong kind",
    );
    seed_kn(
        &db,
        "drawer_dt",
        DaoTian,
        Canonical,
        "Evidence precedes assertion.",
        "dao tian",
    );

    let schema_b = db.schema_version().expect("s");
    assert_eq!(vec_rows(&db, "drawer_kn"), 1);

    home.err_has("knowledge promote drawer_kn --status promoted --verification-ref not_a_drawer --reason bad", "lifecycle refs must contain drawer ids");
    home.err_has("knowledge promote drawer_kn --status promoted --verification-ref drawer_other_kn --reason bad", "lifecycle refs must point to evidence drawers");
    home.err_has("knowledge promote drawer_verify --status promoted --verification-ref drawer_verify --reason bad", "knowledge lifecycle requires a knowledge drawer");
    home.err_has("knowledge promote drawer_dt --status promoted --verification-ref drawer_verify --reason bad", "dao_tian only allows canonical or demoted");
    assert_eq!(get_d(&db, "drawer_kn").status, Some(Candidate));

    home.ok_s("knowledge promote drawer_kn --status promoted --verification-ref drawer_verify --reason 'validated in test' --reviewer human");
    let promoted = get_d(&db, "drawer_kn");
    assert_eq!(promoted.status, Some(Promoted));
    assert_eq!(promoted.verification_refs, svec(&["drawer_verify"]));
    assert_eq!(db.schema_version().expect("s"), schema_b);
    assert_eq!(vec_rows(&db, "drawer_kn"), 1);
    assert_json(
        &last_audit(&home),
        json!({"command": "knowledge_promote", "details.drawer_id": "drawer_kn", "details.old_status": "candidate", "details.new_status": "promoted", "details.verification_refs.0": "drawer_verify", "details.reason": "validated in test", "details.reviewer": "human"}),
    );
    assert!(
        context_ids(&home, &db, "lifecycle promote")
            .await
            .contains(&"drawer_kn".into())
    );

    home.ok_s("knowledge promote drawer_kn_norev --status promoted --verification-ref drawer_verify --reason validated");
    assert_eq!(get_d(&db, "drawer_kn_norev").status, Some(Promoted));

    home.err_has("knowledge demote drawer_kn --status demoted --evidence-ref drawer_missing --reason bad --reason-type contradicted", "ref drawer not found");
    assert_eq!(get_d(&db, "drawer_kn").status, Some(Promoted));

    home.ok_s("knowledge demote drawer_kn --status demoted --evidence-ref drawer_cex --reason 'contradicted in test' --reason-type contradicted");
    let demoted = get_d(&db, "drawer_kn");
    assert_eq!(demoted.status, Some(Demoted));
    assert_eq!(demoted.counterexample_refs, svec(&["drawer_cex"]));
    assert!(
        !context_ids(&home, &db, "lifecycle promote")
            .await
            .contains(&"drawer_kn".into())
    );
}

#[test]
fn test_cli_knowledge_gate_policy_and_field_taxonomy() {
    let (home, db) = CliHome::with_db();
    for id in [
        "drawer_sup_a",
        "drawer_sup_b",
        "drawer_sup_c",
        "drawer_ver_a",
        "drawer_ver_b",
        "drawer_teach",
        "drawer_cex",
    ] {
        seed_ev(&db, id, &format!("evidence {id}"));
    }
    let s1 = &["drawer_sup_a"][..];
    let s2 = &["drawer_sup_a", "drawer_sup_b"][..];
    let s3 = &["drawer_sup_a", "drawer_sup_b", "drawer_sup_c"][..];
    let v1 = &["drawer_ver_a"][..];
    let v2 = &["drawer_ver_a", "drawer_ver_b"][..];
    seed_kn_r(&db, "drawer_dr_ok", DaoRen, Candidate, [s2, &[], &[], v1]);
    seed_kn_r(
        &db,
        "drawer_dr_nover",
        DaoRen,
        Candidate,
        [s2, &[], &[], &[]],
    );
    seed_kn_r(
        &db,
        "drawer_dt",
        DaoTian,
        Canonical,
        [s3, &[], &["drawer_teach"], v2],
    );
    seed_kn_r(&db, "drawer_shu", Shu, Promoted, [s1, &[], &[], v1]);
    seed_kn_r(
        &db,
        "drawer_qi_cex",
        Qi,
        Candidate,
        [s1, &["drawer_cex"], &[], v1],
    );
    seed_kn_r(
        &db,
        "drawer_bad_ref",
        DaoRen,
        Candidate,
        [&["drawer_shu"], &[], &[], v1],
    );

    let schema_b = db.schema_version().expect("s");
    let audit_b = audit_lines(&home).len();
    home.ok_has("knowledge gate drawer_dr_ok", "allowed=true");
    assert_eq!(get_d(&db, "drawer_dr_ok").status, Some(Candidate));
    assert_eq!(audit_lines(&home).len(), audit_b);
    assert_eq!(db.schema_version().expect("s"), schema_b);
    assert_eq!(vec_rows(&db, "drawer_dr_ok"), 1);

    let nover = home.json_s("knowledge gate drawer_dr_nover --format json");
    assert_eq!(nover["allowed"], false);
    assert!(
        nover["reasons"]
            .as_array()
            .expect("r")
            .iter()
            .any(|r| r.as_str().expect("s").contains("verification"))
    );

    let no_rev = home.ok_has("knowledge gate drawer_dt", "allowed=false");
    assert!(no_rev.contains("reviewer"));
    assert_eq!(
        home.json_s("knowledge gate drawer_dt --reviewer human --format json")["allowed"],
        true
    );

    assert_json(
        &home.json_s("knowledge gate drawer_shu --target-status promoted --format json"),
        json!({"allowed": true, "evidence_counts.supporting": 1, "evidence_counts.verification": 1}),
    );
    let qi_blk = home.json_s("knowledge gate drawer_qi_cex --format json");
    assert_eq!(qi_blk["allowed"], false);
    assert!(
        qi_blk["reasons"]
            .as_array()
            .expect("r")
            .iter()
            .any(|r| r.as_str().expect("s").contains("counterexample"))
    );
    assert_eq!(
        home.json_s("knowledge gate drawer_qi_cex --allow-counterexamples --format json")["allowed"],
        true
    );

    home.err_has(
        "knowledge gate drawer_sup_a",
        "knowledge gate requires a knowledge drawer",
    );
    home.err_has(
        "knowledge gate drawer_bad_ref",
        "gate refs must point to evidence drawers",
    );
    home.err_has(
        "knowledge gate drawer_dt --target-status promoted",
        "dao_tian only allows canonical or demoted",
    );
    home.err_has(
        "knowledge policy --format yaml",
        "unsupported policy format",
    );
    home.err_has(
        "field-taxonomy --format yaml",
        "unsupported field taxonomy format",
    );

    let pol = home.json_s("knowledge policy --format json");
    let dt = find_entry(&pol, |e| {
        e["tier"] == "dao_tian" && e["target_status"] == "canonical"
    });
    assert_json(
        dt,
        json!({"requirements.min_supporting_refs": 3, "requirements.min_verification_refs": 2, "requirements.min_teaching_refs": 1, "requirements.reviewer_required": true}),
    );
    let dr = find_entry(&pol, |e| {
        e["tier"] == "dao_ren" && e["target_status"] == "promoted"
    });
    assert_json(
        dr,
        json!({"requirements.min_supporting_refs": 2, "requirements.min_verification_refs": 1}),
    );
    let pol_plain = home.ok_has("knowledge policy", "dao_tian -> canonical");
    assert!(pol_plain.contains("reviewer_required=true"));

    let tax = home.json_s("field-taxonomy --format json");
    for field in [
        "general",
        "epistemics",
        "software-engineering",
        "tooling",
        "diary",
    ] {
        let _ = find_entry(&tax, |e| e["field"] == field);
    }
    let epi = find_entry(&tax, |e| e["field"] == "epistemics");
    assert!(
        epi["domains"]
            .as_array()
            .expect("d")
            .iter()
            .any(|d| d == "global")
    );
    let tax_plain = home.ok_has("field-taxonomy", "epistemics");
    assert!(tax_plain.contains("domains="));
}

#[tokio::test]
async fn test_cli_knowledge_distill_candidate_dry_run_hints_audit_and_rejections() {
    let (home, db) = CliHome::with_db();
    seed_ev(&db, "drawer_evidence", "evidence first observation");
    let baseline = db.drawer_count().expect("count");

    let dry = "knowledge distill --statement 'Dry run candidate' --content 'This should not be written.' --tier qi --supporting-ref drawer_evidence --dry-run";
    assert_eq!(parse_id(&home.ok_s(dry)), parse_id(&home.ok_s(dry)));
    assert_eq!(db.drawer_count().expect("count"), baseline);

    home.err_has("knowledge distill --statement 'Universal law' --content 'No candidate dao_tian.' --tier dao_tian --supporting-ref drawer_evidence", "distill only allows candidate dao_ren or qi");
    let _ = home.err_s(
        "knowledge distill --statement 'Missing refs' --content 'Fail before write.' --tier qi",
    );
    assert_eq!(db.drawer_count().expect("count"), baseline);

    let schema_b = db.schema_version().expect("s");
    let body = "Use cited evidence before asserting project facts.";
    let cmd = format!(
        "knowledge distill --statement 'Prefer evidence first' --content '{body}' --tier dao_ren --supporting-ref drawer_evidence"
    );
    let drawer_id = parse_id(&home.ok_embed_s(body, vec384(0.1), &cmd));
    let d = get_d(&db, &drawer_id);
    assert_eq!(d.memory_kind, MemoryKind::Knowledge);
    assert_eq!(d.status, Some(Candidate));
    assert_eq!(d.tier, Some(DaoRen));
    assert_eq!(d.supporting_refs, svec(&["drawer_evidence"]));
    assert!(
        !context_ids(&home, &db, "evidence first")
            .await
            .contains(&drawer_id)
    );
    assert_eq!(db.schema_version().expect("s"), schema_b);
    assert_json(
        &last_audit(&home),
        json!({"command": "knowledge_distill", "details.status": "candidate", "details.tier": "dao_ren", "details.supporting_refs.0": "drawer_evidence"}),
    );

    let hbody = "Reproduce failures before changing code.";
    let hcmd = format!(
        "knowledge distill --statement 'Reproduce before patching' --content '{hbody}' --tier qi --supporting-ref drawer_evidence --intent-tag debugging --workflow-bias reproduce-first --tool-need cargo-test"
    );
    let hints = get_d(&db, &parse_id(&home.ok_embed_s(hbody, vec384(0.1), &hcmd)))
        .trigger_hints
        .expect("hints");
    assert_eq!(hints.intent_tags, svec(&["debugging"]));
    assert_eq!(hints.workflow_bias, svec(&["reproduce-first"]));
    assert_eq!(hints.tool_needs, svec(&["cargo-test"]));
}
