//! Integration tests for P12 stage-1 mind-model bootstrap schema/core work.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

#[cfg(feature = "rest")]
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header::CONTENT_TYPE},
};
#[cfg(feature = "rest")]
use common::StubEmbedderFactory;
use common::{
    CliHome, StubEmbedder, VEC3, assert_json, assert_ok, create_legacy_db, evidence_drawer,
    insert_with_vec, knowledge_drawer, new_db, setup_mcp_server, svec, vec384,
};
use mempal::aaak::{AaakCodec, AaakDocument};
use mempal::core::types::{
    AnchorKind::{Global as GKind, Repo, Worktree},
    BootstrapIdentityParts, Drawer,
    KnowledgeStatus::{Candidate, Canonical, Demoted, Promoted, Retired},
    KnowledgeTier::{DaoRen, DaoTian, Qi, Shu},
    MemoryDomain::{Agent, Global as GDom, Project, Skill},
    MemoryKind::{Evidence, Knowledge},
    Provenance, SourceType, TriggerHints,
};
use mempal::core::utils::{
    build_bootstrap_drawer_id_from_parts_with_source_file, build_drawer_id, knowledge_source_file,
};
use mempal::core::{anchor, db::Database, protocol::MEMORY_PROTOCOL};
use mempal::ingest::{IngestOptions, ingest_file_with_options};
use mempal::knowledge_distill::{DistillPlan, DistillRequest, commit_distill, prepare_distill};
use mempal::knowledge_gate::evaluate_gate_by_id;
use mempal::knowledge_lifecycle::{PromoteRequest, promote_knowledge};
use mempal::search::{SearchFilters, SearchOptions, search_with_options};
use serde_json::{Value, json};
use tempfile::TempDir;
#[cfg(feature = "rest")]
use tower::ServiceExt;

#[cfg(feature = "rest")]
fn setup_rest() -> (
    TempDir,
    Database,
    mempal::mcp::MempalMcpServer,
    mempal::api::ApiState,
) {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("palace.db");
    let db = Database::open(&db_path).expect("open db");
    let factory = std::sync::Arc::new(StubEmbedderFactory(VEC3.to_vec()));
    let server = mempal::mcp::MempalMcpServer::new_with_factory(db_path.clone(), factory.clone());
    (
        tmp,
        db,
        server,
        mempal::api::ApiState::new(db_path, factory),
    )
}

#[cfg(feature = "rest")]
async fn post_rest(state: mempal::api::ApiState, payload: Value) -> (StatusCode, Value) {
    let body = Body::from(serde_json::to_vec(&payload).expect("ser"));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/ingest")
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .expect("req");
    let resp = mempal::api::router(state).oneshot(req).await.expect("resp");
    let st = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("body");
    (st, serde_json::from_slice(&bytes).expect("json"))
}

fn drawer_id(d: &Drawer, src: Option<&str>) -> String {
    let parts = BootstrapIdentityParts {
        memory_kind: &d.memory_kind,
        domain: &d.domain,
        field: &d.field,
        anchor_kind: &d.anchor_kind,
        anchor_id: &d.anchor_id,
        parent_anchor_id: d.parent_anchor_id.as_deref(),
        provenance: d.provenance.as_ref(),
        statement: d.statement.as_deref(),
        tier: d.tier.as_ref(),
        status: d.status.as_ref(),
        supporting_refs: &d.supporting_refs,
        counterexample_refs: &d.counterexample_refs,
        teaching_refs: &d.teaching_refs,
        verification_refs: &d.verification_refs,
        scope_constraints: d.scope_constraints.as_deref(),
        trigger_hints: d.trigger_hints.as_ref(),
    };
    build_bootstrap_drawer_id_from_parts_with_source_file(
        &d.wing,
        d.room.as_deref(),
        &d.content,
        parts,
        src,
    )
}

fn expected_ev_id(room: &str, body: &str, st: &SourceType, src: Option<&str>) -> String {
    let def = anchor::bootstrap_defaults(st);
    let mut d = evidence_drawer("tmp", body, room);
    d.field = def.field;
    d.anchor_kind = def.anchor_kind;
    d.anchor_id = def.anchor_id;
    d.parent_anchor_id = def.parent_anchor_id;
    d.provenance = Some(def.provenance);
    drawer_id(&d, src)
}

fn expected_mcp_runtime_ev_id(room: &str, body: &str, src: Option<&str>) -> String {
    let def = anchor::bootstrap_defaults(&SourceType::Manual);
    let mut d = evidence_drawer("tmp", body, room);
    d.field = def.field;
    d.anchor_kind = def.anchor_kind;
    d.anchor_id = def.anchor_id;
    d.parent_anchor_id = def.parent_anchor_id;
    d.provenance = Some(Provenance::Runtime);
    drawer_id(&d, src)
}

fn init_git_repo(path: &Path) {
    Command::new("git")
        .arg("init")
        .current_dir(path)
        .output()
        .expect("init");
    fs::write(path.join("README.md"), "seed\n").expect("seed");
    Command::new("git")
        .args(["add", "README.md"])
        .current_dir(path)
        .output()
        .expect("add");
    let commit = [
        "-c",
        "user.name=Test",
        "-c",
        "user.email=t@e.com",
        "commit",
        "-m",
        "init",
    ];
    Command::new("git")
        .args(commit)
        .current_dir(path)
        .output()
        .expect("commit");
}

fn ev(id: &str, content: &str) -> Drawer {
    let mut d = evidence_drawer(id, content, "bootstrap");
    d.source_file = Some(format!("tests://{id}"));
    d.added_at = "1710009999".into();
    d.anchor_id = format!("repo://{id}");
    d
}

fn kn(id: &str, stmt: &str, content: &str) -> Drawer {
    let mut d = knowledge_drawer(id, "bootstrap", Shu, Promoted, stmt, content);
    d.added_at = "1710009999".into();
    d.importance = 2;
    d.anchor_id = format!("repo://{id}");
    d.supporting_refs = svec(&["drawer_ev_search_source"]);
    d
}

fn kn_m(id: &str, stmt: &str, body: &str, f: impl FnOnce(&mut Drawer)) -> Drawer {
    let mut d = kn(id, stmt, body);
    f(&mut d);
    d
}

fn get_d(db: &Database, id: &str) -> Drawer {
    db.get_drawer(id).expect("get").expect("exists")
}

fn cli_search(home: &CliHome, q: &str, flag: &str, val: &str) -> Vec<Value> {
    let cmd = format!("search '{q}' --wing mempal --room bootstrap {flag} {val} --top-k 5 --json");
    serde_json::from_str(&home.ok_embed_s(q, vec384(0.25), &cmd)).expect("cli search json")
}

fn distill_req(stmt: &str, body: &str, tier: &str, sup: &[&str]) -> DistillRequest {
    DistillRequest {
        statement: stmt.into(),
        content: body.into(),
        tier: tier.into(),
        supporting_refs: svec(sup),
        wing: "mempal".into(),
        room: "bootstrap".into(),
        domain: "skill".into(),
        field: "debugging".into(),
        cwd: None,
        scope_constraints: None,
        counterexample_refs: vec![],
        teaching_refs: vec![],
        trigger_hints: None,
        importance: 3,
        dry_run: false,
    }
}

async fn search_ids(
    db: &Database,
    q: &str,
    f: impl FnOnce(&mut SearchFilters),
    k: usize,
) -> Vec<String> {
    let mut filters = SearchFilters::default();
    f(&mut filters);
    let opts = SearchOptions {
        filters,
        with_neighbors: false,
    };
    let res = search_with_options(
        db,
        &StubEmbedder::d3(),
        q,
        Some("mempal"),
        Some("bootstrap"),
        opts,
        k,
    )
    .await
    .expect("s");
    res.into_iter().map(|r| r.drawer_id).collect()
}

fn check_cli_kn_filter(tok: &str, flag: &str, val: &str, ft: fn(&mut Drawer), fd: fn(&mut Drawer)) {
    let (h, db) = CliHome::with_db();
    insert_with_vec(&db, &kn_m("tgt", "tgt", tok, ft), &vec384(0.25));
    insert_with_vec(&db, &kn_m("dist", "dist", tok, fd), &vec384(0.25));
    let res = cli_search(&h, tok, flag, val);
    assert_eq!(res.len(), 1, "{tok}");
    assert_eq!(res[0]["drawer_id"], "tgt", "{tok}");
}

fn check_wake(d: Drawer, cmd: &str, must: &str, forbid: &str) {
    let (h, db) = CliHome::with_db();
    db.insert_drawer(&d).expect("insert");
    let raw = h.ok_s(cmd);
    if cmd.ends_with("protocol") {
        assert_eq!(raw.trim(), MEMORY_PROTOCOL);
        return;
    }
    let text = if cmd.ends_with("aaak") {
        AaakCodec::default().decode(&AaakDocument::parse(raw.trim()).expect("aaak"))
    } else {
        raw
    };
    if !must.is_empty() {
        assert!(text.contains(must), "missing {must:?} in {text}");
    }
    if !forbid.is_empty() {
        assert!(!text.contains(forbid), "unexpected {forbid:?} in {text}");
    }
}

#[test]
fn test_migration_backfills_legacy_drawers_with_bootstrap_defaults() {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("palace.db");
    let conn = create_legacy_db(&db_path, 4);
    let sql = "INSERT INTO drawers (id, content, wing, room, source_file, source_type, added_at, chunk_index, importance) VALUES (?1, ?2, 'mempal', 'bootstrap', ?3, ?4, ?5, ?6, ?7)";
    conn.execute(
        sql,
        (
            "drawer_legacy_001",
            "Legacy evidence body",
            "docs/specs/legacy.md",
            "project",
            "1710000000",
            0_i64,
            4_i32,
        ),
    )
    .expect("l1");
    conn.execute(
        sql,
        (
            "drawer_legacy_002",
            "Legacy conversation note",
            "session://legacy",
            "conversation",
            "1710000001",
            1_i64,
            1_i32,
        ),
    )
    .expect("l2");
    conn.execute(
        sql,
        (
            "drawer_legacy_003",
            "Legacy manual note",
            "manual://legacy",
            "manual",
            "1710000002",
            2_i64,
            2_i32,
        ),
    )
    .expect("l3");
    drop(conn);

    let db = Database::open(&db_path).expect("migrate db");
    assert_eq!(db.schema_version().expect("schema"), 9);

    let d1 = get_d(&db, "drawer_legacy_001");
    assert_eq!(d1.memory_kind, Evidence);
    assert_eq!(d1.domain, Project);
    assert_eq!(d1.field, "general");
    assert_eq!(d1.anchor_kind, Repo);
    assert_eq!(d1.anchor_id, "repo://legacy");
    assert_eq!(d1.parent_anchor_id, None);
    assert_eq!(d1.provenance, Some(Provenance::Research));
    assert!(d1.statement.is_none() && d1.tier.is_none() && d1.status.is_none());
    assert!(d1.scope_constraints.is_none() && d1.trigger_hints.is_none());
    assert!(d1.supporting_refs.is_empty() && d1.counterexample_refs.is_empty());
    assert!(d1.teaching_refs.is_empty() && d1.verification_refs.is_empty());

    for id in ["drawer_legacy_002", "drawer_legacy_003"] {
        let d = get_d(&db, id);
        assert_eq!(d.memory_kind, Evidence);
        assert_eq!(d.provenance, Some(Provenance::Human));
    }
}

#[test]
fn test_insert_load_roundtrip_and_malformed_list_rejection() {
    let (_tmp, db) = new_db();
    let drawer = kn_m(
        "drawer_knowledge_roundtrip",
        "Typed drawers persist structured metadata.",
        "Detailed rationale body",
        |d| {
            d.source_file = Some("knowledge://project/bootstrap/typed-drawer".into());
            d.added_at = "1710002000".into();
            d.importance = 3;
            d.anchor_id = anchor::LEGACY_REPO_ANCHOR_ID.into();
            d.provenance = Some(Provenance::Human);
            d.supporting_refs = svec(&["drawer_ev_001", "drawer_ev_002"]);
            d.counterexample_refs = svec(&["drawer_cex_001"]);
            d.verification_refs = svec(&["drawer_verify_001"]);
            d.scope_constraints = Some("Task 1 only".into());
            d.trigger_hints = Some(TriggerHints {
                intent_tags: svec(&["schema", "bootstrap"]),
                workflow_bias: svec(&["tdd"]),
                tool_needs: svec(&["cargo-check"]),
            });
        },
    );
    db.insert_drawer(&drawer).expect("insert");

    let top = db
        .top_drawers(5)
        .expect("top")
        .into_iter()
        .find(|c| c.id == drawer.id)
        .expect("top");
    for loaded in [get_d(&db, &drawer.id), top] {
        assert_eq!(loaded.supporting_refs, drawer.supporting_refs);
        assert_eq!(loaded.counterexample_refs, drawer.counterexample_refs);
        assert_eq!(loaded.trigger_hints, drawer.trigger_hints);
    }

    for (id, prov) in [
        ("drawer_prov_rt", Provenance::Runtime),
        ("drawer_prov_res", Provenance::Research),
    ] {
        let mut d = evidence_drawer(id, "prov body", "bootstrap");
        d.provenance = Some(prov.clone());
        db.insert_drawer(&d).expect("prov");
        assert_eq!(get_d(&db, id).provenance, Some(prov));
    }

    let bad_sql = "INSERT INTO drawers (id, content, wing, source_type, added_at, importance, memory_kind, domain, field, anchor_kind, anchor_id, provenance, supporting_refs, counterexample_refs, teaching_refs, verification_refs) VALUES ('drawer_bad_json', 'bad payload', 'mempal', 'manual', '1710003000', 0, 'evidence', 'project', ?1, 'repo', ?2, 'human', '[\"ok\", 42]', '[]', '[]', '[]')";
    db.conn()
        .execute(
            bad_sql,
            (anchor::DEFAULT_FIELD, anchor::LEGACY_REPO_ANCHOR_ID),
        )
        .expect("malformed");
    let msg = db
        .get_drawer("drawer_bad_json")
        .expect_err("malformed")
        .to_string();
    assert!(msg.contains("JSON") || msg.contains("list"), "{msg}");
}

#[tokio::test]
async fn test_mcp_and_file_ingest_bootstrap_defaults_and_anchors() {
    let (tmp, db, server) = setup_mcp_server(VEC3.to_vec());

    let p1 = json!({"content": "Bootstrap evidence body", "wing": "mempal", "room": "bootstrap", "source": "notes://bootstrap", "importance": 2});
    let d1 = get_d(
        &db,
        &server
            .ingest_json_for_test(p1)
            .await
            .expect("ingest")
            .drawer_id,
    );
    assert_eq!(d1.memory_kind, Evidence);
    assert_eq!(d1.domain, Project);
    assert_eq!(d1.field, "general");
    assert_eq!(d1.provenance, Some(Provenance::Runtime));
    assert!(d1.statement.is_none() && d1.tier.is_none() && d1.status.is_none());

    let content = "Default MCP identity body";
    let p2 = json!({"content": content, "wing": "mempal", "room": "identity"});
    let r2 = server.ingest_json_for_test(p2).await.expect("r2");
    assert_eq!(
        r2.drawer_id,
        expected_mcp_runtime_ev_id("identity", content, None)
    );
    assert_ne!(
        r2.drawer_id,
        build_drawer_id("mempal", Some("identity"), content)
    );

    let p3 = json!({"content": "Evidence ignores knowledge fields", "wing": "mempal", "memory_kind": "knowledge", "tier": "qi", "statement": "ignored"});
    let d_ev = get_d(
        &db,
        &server.ingest_json_for_test(p3).await.expect("ev").drawer_id,
    );
    assert_eq!(d_ev.memory_kind, Evidence);
    assert!(d_ev.tier.is_none() && d_ev.status.is_none() && d_ev.statement.is_none());

    let repo_root = tmp.path().join("repo");
    fs::create_dir_all(&repo_root).expect("mkdir repo");
    init_git_repo(&repo_root);
    let wt = tmp.path().join("repo-worktree");
    let wt_args = [
        "worktree",
        "add",
        "-b",
        "mind-model-bootstrap",
        wt.to_str().expect("u"),
    ];
    assert_ok(
        &Command::new("git")
            .args(wt_args)
            .current_dir(&repo_root)
            .output()
            .expect("wt"),
    );
    let p_wt =
        json!({"content": "Git anchored evidence", "wing": "mempal", "cwd": wt.to_string_lossy()});
    let d_wt = get_d(
        &db,
        &server
            .ingest_json_for_test(p_wt)
            .await
            .expect("wt")
            .drawer_id,
    );
    assert_eq!(d_wt.anchor_kind, Worktree);
    assert_eq!(
        d_wt.anchor_id,
        format!("worktree://{}", wt.canonicalize().expect("c").display())
    );
    let repo_git = format!(
        "repo://{}",
        repo_root.join(".git").canonicalize().expect("c").display()
    );
    assert_eq!(d_wt.parent_anchor_id.as_deref(), Some(repo_git.as_str()));

    let standalone = tmp.path().join("standalone");
    fs::create_dir_all(&standalone).expect("mkdir");
    let p_ng = json!({"content": "Standalone anchored evidence", "wing": "mempal", "cwd": standalone.to_string_lossy()});
    let d_ng = get_d(
        &db,
        &server
            .ingest_json_for_test(p_ng)
            .await
            .expect("ng")
            .drawer_id,
    );
    assert_eq!(d_ng.anchor_kind, Worktree);
    assert_eq!(d_ng.parent_anchor_id, None);
    assert_eq!(
        d_ng.anchor_id,
        format!(
            "worktree://{}",
            standalone.canonicalize().expect("c").display()
        )
    );

    let (ftmp, fdb) = new_db();
    let file = ftmp.path().join("identity-note.md");
    let fcontent = "File ingest should use bootstrap evidence identity.";
    fs::write(&file, fcontent).expect("write");
    let opts = IngestOptions {
        room: Some("identity"),
        source_root: file.parent(),
        ..Default::default()
    };
    let stats = ingest_file_with_options(&fdb, &StubEmbedder::d3(), &file, "mempal", opts)
        .await
        .expect("ingest");
    let fexp = expected_ev_id(
        "identity",
        fcontent,
        &SourceType::Project,
        Some("identity-note.md"),
    );
    assert_eq!(stats.chunks, 1);
    assert_ne!(fexp, build_drawer_id("mempal", Some("identity"), fcontent));
    assert!(fdb.get_drawer(&fexp).expect("g").is_some());
}

#[cfg(feature = "rest")]
#[tokio::test]
async fn test_rest_ingest_default_evidence_drawer_id_matches_mcp() {
    let (_tmp, _db, server, state) = setup_rest();
    let content = "REST default identity body";
    let (st, body) = post_rest(
        state,
        json!({"content": content, "wing": "mempal", "room": "identity"}),
    )
    .await;
    let p = json!({"content": content, "wing": "mempal", "room": "identity", "dry_run": true});
    let mcp = server.ingest_json_for_test(p).await.expect("mcp");
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(
        body["drawer_id"],
        expected_ev_id("identity", content, &SourceType::Manual, None)
    );
    assert_eq!(
        mcp.drawer_id,
        expected_mcp_runtime_ev_id("identity", content, None)
    );
    assert_ne!(body["drawer_id"], mcp.drawer_id);
    assert_ne!(
        body["drawer_id"],
        build_drawer_id("mempal", Some("identity"), content)
    );
}

#[cfg(feature = "rest")]
#[tokio::test]
async fn test_rest_after_mcp_default_ingest_reuses_existing_bootstrap_drawer() {
    let (_tmp, db, server, state) = setup_rest();
    let content = "Shared default identity body";
    let p = json!({"content": content, "wing": "mempal", "room": "identity"});
    let mcp = server.ingest_json_for_test(p.clone()).await.expect("mcp");
    let (st, body) = post_rest(state, p).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(
        db.get_drawer(&mcp.drawer_id)
            .expect("g")
            .expect("mcp")
            .provenance,
        Some(Provenance::Runtime)
    );
    let rest_id = body["drawer_id"].as_str().expect("rest id");
    assert_eq!(
        db.get_drawer(rest_id).expect("g").expect("rest").provenance,
        Some(Provenance::Human)
    );
    assert_eq!(db.drawer_count().expect("c"), 2);
}

#[cfg(feature = "rest")]
#[tokio::test]
async fn test_rest_ingest_does_not_claim_typed_field_parity() {
    let (_tmp, db, _server, state) = setup_rest();
    let content = "REST typed fields remain ignored";
    let p = json!({"content": content, "wing": "mempal", "room": "identity", "memory_kind": "knowledge", "statement": "ignored", "tier": "shu", "status": "promoted", "supporting_refs": ["drawer_ev_001"]});
    let (st, body) = post_rest(state, p).await;
    let expected = expected_ev_id("identity", content, &SourceType::Manual, None);
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(body["drawer_id"], expected);
    let d = get_d(&db, &expected);
    assert_eq!(d.memory_kind, Evidence);
    assert!(d.statement.is_none() && d.tier.is_none() && d.status.is_none());
}

#[test]
fn test_p13b_does_not_rewrite_existing_drawer_ids_and_anchor_separation() {
    let (_tmp, db) = new_db();
    let db_path = db.path().to_path_buf();
    let content = "Legacy drawer id must survive P13B unchanged.";
    let old_id = build_drawer_id("mempal", Some("identity"), content);
    let new_id = expected_ev_id("identity", content, &SourceType::Manual, None);
    assert_ne!(old_id, new_id);

    let mut drawer = evidence_drawer(&old_id, content, "identity");
    drawer.source_file = Some("legacy://p13b".into());
    drawer.added_at = "1710004000".into();
    drawer.importance = 0;
    db.insert_drawer(&drawer).expect("insert");
    drop(db);

    let reopened = Database::open(&db_path).expect("reopen");
    assert!(reopened.get_drawer(&old_id).expect("old").is_some());
    assert!(reopened.get_drawer(&new_id).expect("new").is_none());

    let (_tmp2, db2) = new_db();
    let mk_anchored = |aid: &str, is_kn: bool| {
        let mut d = if is_kn {
            let mut k = knowledge_drawer(
                "tmp",
                "identity",
                Shu,
                Promoted,
                "stmt",
                "Same content anchor-local",
            );
            k.supporting_refs = svec(&["drawer_ev_001"]);
            k
        } else {
            evidence_drawer("tmp", "Same content anchor-local", "identity")
        };
        d.anchor_id = aid.into();
        d.id = drawer_id(&d, None);
        d
    };
    let da = mk_anchored("repo://anchor-one", false);
    let db_d = mk_anchored("repo://anchor-two", false);
    let dk = mk_anchored("repo://anchor-two", true);
    assert!(da.id != db_d.id && db_d.id != dk.id);
    for d in [&da, &db_d, &dk] {
        db2.insert_drawer(d).expect("insert anchored");
    }
    assert_eq!(db2.drawer_count().expect("count"), 3);
    assert_eq!(get_d(&db2, &da.id).anchor_id, "repo://anchor-one");
    assert_eq!(get_d(&db2, &db_d.id).anchor_id, "repo://anchor-two");
    assert_eq!(get_d(&db2, &dk.id).memory_kind, Knowledge);
}

#[test]
fn test_knowledge_bootstrap_identity_sensitivity_and_order_insensitivity() {
    let mut base = knowledge_drawer(
        "tmp",
        "identity",
        Shu,
        Promoted,
        "Debug by reproducing before patching.",
        "Governed identity body",
    );
    base.domain = Skill;
    base.field = "debugging".into();
    base.anchor_id = "repo://identity".into();
    base.parent_anchor_id = Some("repo://parent".into());
    base.supporting_refs = svec(&["drawer_ev_001", "drawer_ev_002"]);
    base.counterexample_refs = svec(&["drawer_cex_001", "drawer_cex_002"]);
    base.teaching_refs = svec(&["drawer_teach_001", "drawer_teach_002"]);
    base.verification_refs = svec(&["drawer_verify_001", "drawer_verify_002"]);
    base.scope_constraints = Some("Rust code only".into());
    base.trigger_hints = Some(TriggerHints {
        intent_tags: svec(&["debug", "identity"]),
        workflow_bias: svec(&["tdd", "review"]),
        tool_needs: svec(&["cargo-test", "clippy"]),
    });
    let base_id = drawer_id(&base, None);

    type DrawerMut = fn(&mut Drawer);
    let mutators: [(&str, DrawerMut); 15] = [
        ("memory_kind", |d| d.memory_kind = Evidence),
        ("domain", |d| d.domain = GDom),
        ("field", |d| d.field = "testing".into()),
        ("anchor_kind", |d| d.anchor_kind = Worktree),
        ("anchor_id", |d| d.anchor_id = "repo://other".into()),
        ("parent_anchor_id", |d| {
            d.parent_anchor_id = Some("repo://other-parent".into())
        }),
        ("statement", |d| {
            d.statement = Some("Patch only after reproduction.".into())
        }),
        ("tier", |d| d.tier = Some(DaoRen)),
        ("status", |d| d.status = Some(Candidate)),
        ("supporting_refs", |d| d.supporting_refs.clear()),
        ("counterexample_refs", |d| d.counterexample_refs.clear()),
        ("teaching_refs", |d| d.teaching_refs.clear()),
        ("verification_refs", |d| d.verification_refs.clear()),
        ("scope_constraints", |d| {
            d.scope_constraints = Some("Python code only".into())
        }),
        ("trigger_hints", |d| {
            d.trigger_hints.as_mut().expect("h").intent_tags[1] = "different".into()
        }),
    ];
    for (name, mutate) in mutators {
        let mut v = base.clone();
        mutate(&mut v);
        assert_ne!(base_id, drawer_id(&v, None), "{name}");
    }

    let mut re = base.clone();
    for l in [
        &mut re.supporting_refs,
        &mut re.counterexample_refs,
        &mut re.teaching_refs,
        &mut re.verification_refs,
    ] {
        l.reverse();
    }
    let h = re.trigger_hints.as_mut().expect("hints");
    for l in [&mut h.intent_tags, &mut h.workflow_bias, &mut h.tool_needs] {
        l.reverse();
    }
    assert_eq!(base_id, drawer_id(&re, None));
}

#[test]
fn test_knowledge_validation_anchor_domain_refs_and_synthetic_uri() {
    let (_tmp, db) = new_db();
    db.insert_drawer(&evidence_drawer("drawer_ev_001", "ev body", "bootstrap"))
        .expect("ev");

    let err = anchor::validate_anchor_domain(&Project, &GKind).expect_err("global/project");
    assert!(err.contains("global") && err.contains("domain"), "{err}");
    let mut bad_d = evidence_drawer("drawer_bad_global", "body", "bootstrap");
    bad_d.anchor_kind = GKind;
    bad_d.anchor_id = "global://all".into();
    let db_err = db.insert_drawer(&bad_d).expect_err("db reject").to_string();
    assert!(
        db_err.contains("global") && db_err.contains("domain"),
        "{db_err}"
    );

    let exp_err = anchor::validate_explicit_anchor(&Worktree, "/tmp/repo")
        .expect_err("malformed")
        .to_string();
    assert!(
        exp_err.contains("invalid explicit anchor") && exp_err.contains("worktree://"),
        "{exp_err}"
    );

    let stmt = "Debug by reproducing before patching.";
    let body = "Start from a concrete reproduction, then isolate scope before patching.";
    let plan =
        prepare_distill(&db, distill_req(stmt, body, "dao_ren", &["drawer_ev_001"])).expect("plan");
    let DistillPlan::Create(prepared) = plan else {
        panic!("expected Create plan")
    };
    let out = commit_distill(&db, *prepared, VEC3).expect("commit");
    let d = get_d(&db, &out.drawer_id);
    assert_eq!(d.memory_kind, Knowledge);
    assert_eq!(d.domain, Skill);
    assert_eq!(d.field, "debugging");
    assert_eq!(d.tier, Some(DaoRen));
    assert_eq!(d.status, Some(Candidate));
    assert_eq!(d.statement.as_deref(), Some(stmt));
    assert_eq!(d.content, body);
    assert_ne!(d.statement.as_deref(), Some(d.content.as_str()));
    assert_eq!(d.supporting_refs, svec(&["drawer_ev_001"]));
    assert!(
        d.source_file
            .expect("uri")
            .starts_with("knowledge://skill/debugging/dao_ren/")
    );
    let dt_uri = knowledge_source_file(&Skill, "debugging", &DaoTian, stmt);
    assert!(dt_uri.starts_with("knowledge://skill/debugging/dao_tian/"));

    let check_err = |req: DistillRequest, p1: &str, p2: &str| {
        let msg = prepare_distill(&db, req).expect_err("reject").to_string();
        assert!(msg.contains(p1) && msg.contains(p2), "{msg}");
    };
    check_err(
        distill_req("", body, "dao_ren", &["drawer_ev_001"]),
        "statement",
        "",
    );
    check_err(
        distill_req(stmt, body, "dao_ren", &[]),
        "supporting_refs",
        "",
    );
    check_err(
        distill_req(stmt, body, "dao_ren", &["not-a-drawer-id"]),
        "supporting_refs",
        "drawer",
    );
    let mut r_c = distill_req(stmt, "bad c", "dao_ren", &["drawer_ev_001"]);
    r_c.counterexample_refs = svec(&["not-a-drawer-id"]);
    check_err(r_c, "counterexample_refs", "drawer");
    let mut r_t = distill_req(stmt, "bad t", "dao_ren", &["drawer_ev_001"]);
    r_t.teaching_refs = svec(&["not-a-drawer-id"]);
    check_err(r_t, "teaching_refs", "drawer");
    check_err(
        distill_req(
            "Evidence precedes assertion.",
            "Canonical policy",
            "dao_tian",
            &["drawer_ev_001"],
        ),
        "dao_ren or qi",
        "",
    );

    let prom = PromoteRequest {
        drawer_id: out.drawer_id,
        status: "promoted".into(),
        verification_refs: svec(&["not-a-drawer-id"]),
        reason: "bad".into(),
        reviewer: None,
        allow_counterexamples: false,
        enforce_gate: false,
    };
    assert!(
        promote_knowledge(&db, prom)
            .expect_err("bad ver")
            .to_string()
            .contains("drawer")
    );

    let dt_d = kn_m(
        "drawer_dt_check",
        "Evidence precedes assertion.",
        "policy",
        |d| {
            d.tier = Some(DaoTian);
            d.status = Some(Canonical);
        },
    );
    db.insert_drawer(&dt_d).expect("insert dt");
    let dt_gate = evaluate_gate_by_id(&db, "drawer_dt_check", Some("candidate"), None, false)
        .expect_err("dt")
        .to_string();
    assert!(
        dt_gate.contains("dao_tian")
            && dt_gate.contains("canonical")
            && dt_gate.contains("demoted"),
        "{dt_gate}"
    );
}

#[tokio::test]
async fn test_search_exposes_metadata_and_filters_all_dimensions() {
    let (_tmp, db, server) = setup_mcp_server(VEC3.to_vec());
    let raw = "Raw knowledge body: preserve this exact content even when statement differs.";
    let stmt = "Promote the normalized statement, not the stored body.";
    insert_with_vec(&db, &kn("drawer_search_knowledge", stmt, raw), VEC3);

    let q1 = json!({"query": "preserve exact content", "wing": "mempal", "room": "bootstrap", "top_k": 5});
    let r = server.search_json_for_test(q1).await.expect("search");
    let h = r.results.first().expect("hit");
    assert_eq!(h.drawer_id, "drawer_search_knowledge");
    assert_eq!(h.content, raw);
    assert_ne!(h.content, stmt);
    assert_eq!(h.memory_kind, "knowledge");
    assert_eq!(h.domain, "project");
    assert_eq!(h.field, anchor::DEFAULT_FIELD);
    assert_eq!(h.statement.as_deref(), Some(stmt));
    assert_eq!(h.tier.as_deref(), Some("shu"));
    assert_eq!(h.status.as_deref(), Some("promoted"));
    assert_eq!(h.anchor_kind, "repo");
    assert_eq!(h.anchor_id, "repo://drawer_search_knowledge");
    assert_eq!(h.parent_anchor_id, None);

    let (_t2, db2, srv2) = setup_mcp_server(VEC3.to_vec());
    insert_with_vec(
        &db2,
        &ev("drawer_search_evidence", "alpha alpha alpha evidence body"),
        &[0.1, 0.2, 0.3],
    );
    insert_with_vec(
        &db2,
        &kn(
            "drawer_search_knowledge_shu",
            "Shu stmt",
            "alpha alpha knowledge shu body",
        ),
        &[0.2, 0.2, 0.3],
    );
    let qi = kn_m(
        "drawer_search_knowledge_qi",
        "Qi stmt",
        "alpha knowledge qi body",
        |d| {
            d.tier = Some(Qi);
            d.status = Some(Candidate);
        },
    );
    insert_with_vec(&db2, &qi, &[0.3, 0.2, 0.3]);

    let q2 = json!({"query": "alpha", "wing": "mempal", "room": "bootstrap", "top_k": 3});
    let unfilt: Vec<_> = srv2
        .search_json_for_test(q2)
        .await
        .expect("u")
        .results
        .into_iter()
        .map(|x| x.drawer_id)
        .collect();
    assert_eq!(
        unfilt,
        vec![
            "drawer_search_evidence",
            "drawer_search_knowledge_shu",
            "drawer_search_knowledge_qi"
        ]
    );
    assert_eq!(
        search_ids(
            &db2,
            "alpha",
            |f| f.memory_kind = Some("knowledge".into()),
            3
        )
        .await,
        vec!["drawer_search_knowledge_shu", "drawer_search_knowledge_qi"]
    );
    assert_eq!(
        search_ids(
            &db2,
            "alpha",
            |f| {
                f.memory_kind = Some("knowledge".into());
                f.tier = Some("shu".into());
            },
            3
        )
        .await,
        vec!["drawer_search_knowledge_shu"]
    );

    let (_t3, db3) = new_db();
    let mk = |id: &str, tok: &str, f: fn(&mut Drawer)| {
        kn_m(id, id, tok, |d| {
            d.domain = Skill;
            d.field = "debugging".into();
            f(d);
        })
    };
    let fixtures = [
        mk("d_dom_skill", "domain focus", |_| {}),
        mk("d_dom_agent", "domain focus", |d| d.domain = Agent),
        mk("d_fld_debug", "field focus", |_| {}),
        mk("d_fld_tool", "field focus", |d| d.field = "tooling".into()),
        mk("d_st_prom", "status focus", |_| {}),
        mk("d_st_ret", "status focus", |d| d.status = Some(Retired)),
        mk("d_anc_repo", "anchor focus", |d| {
            d.anchor_kind = Repo;
            d.anchor_id = "repo://filter".into();
        }),
        mk("d_anc_wt", "anchor focus", |d| {
            d.anchor_kind = Worktree;
            d.anchor_id = "worktree:///tmp/filter".into();
        }),
    ];
    for (idx, d) in fixtures.iter().enumerate() {
        insert_with_vec(&db3, d, &[0.1 + idx as f32, 0.2, 0.3]);
    }
    let check_dim =
        |q: &'static str, f: fn(&mut SearchFilters), yes: &'static str, no: &'static str| {
            let db_ref = &db3;
            async move {
                let ids = search_ids(db_ref, q, f, 5).await;
                assert!(
                    ids.iter().any(|x| x == yes) && !ids.iter().any(|x| x == no),
                    "{q}: {ids:?}"
                );
            }
        };
    check_dim(
        "domain focus",
        |f| f.domain = Some("skill".into()),
        "d_dom_skill",
        "d_dom_agent",
    )
    .await;
    check_dim(
        "field focus",
        |f| f.field = Some("debugging".into()),
        "d_fld_debug",
        "d_fld_tool",
    )
    .await;
    check_dim(
        "status focus",
        |f| f.status = Some("promoted".into()),
        "d_st_prom",
        "d_st_ret",
    )
    .await;
    check_dim(
        "anchor focus",
        |f| f.anchor_kind = Some("repo".into()),
        "d_anc_repo",
        "d_anc_wt",
    )
    .await;
}

#[test]
fn test_cli_search_json_metadata_and_individual_filters() {
    let (home, db) = CliHome::with_db();
    let target = kn_m(
        "drawer_cli_metadata",
        "CLI statement stays separate.",
        "cli metadata focus cli metadata focus",
        |d| {
            d.domain = Skill;
            d.field = "debugging".into();
            d.anchor_id = "repo://cli-metadata".into();
        },
    );
    insert_with_vec(&db, &target, &vec384(0.25));
    let results = cli_search(
        &home,
        "cli metadata focus cli metadata focus",
        "--memory-kind",
        "knowledge",
    );
    assert_eq!(results.len(), 1);
    assert_json(
        &results[0],
        json!({"drawer_id": "drawer_cli_metadata", "content": target.content, "memory_kind": "knowledge", "domain": "skill", "field": "debugging", "statement": "CLI statement stays separate.", "tier": "shu", "status": "promoted", "anchor_kind": "repo", "anchor_id": "repo://cli-metadata"}),
    );
    assert!(results[0]["parent_anchor_id"].is_null());

    let (hm, dbm) = CliHome::with_db();
    insert_with_vec(&dbm, &kn("t_mk", "t_mk", "memorykindtoken"), &vec384(0.25));
    insert_with_vec(&dbm, &ev("d_mk", "memorykindtoken"), &vec384(0.25));
    let rmk = cli_search(&hm, "memorykindtoken", "--memory-kind", "knowledge");
    assert_eq!(rmk.len(), 1);
    assert_eq!(rmk[0]["drawer_id"], "t_mk");

    check_cli_kn_filter(
        "domaintoken",
        "--domain",
        "skill",
        |d| d.domain = Skill,
        |d| d.domain = Agent,
    );
    check_cli_kn_filter(
        "fieldtoken",
        "--field",
        "debugging",
        |d| d.field = "debugging".into(),
        |d| d.field = "tooling".into(),
    );
    check_cli_kn_filter(
        "tiertoken",
        "--tier",
        "shu",
        |_| {},
        |d| {
            d.tier = Some(Qi);
            d.status = Some(Candidate);
        },
    );
    check_cli_kn_filter(
        "statustoken",
        "--status",
        "promoted",
        |_| {},
        |d| d.status = Some(Retired),
    );
    check_cli_kn_filter(
        "anchortoken",
        "--anchor-kind",
        "repo",
        |d| d.anchor_id = "repo://t".into(),
        |d| {
            d.anchor_kind = Worktree;
            d.anchor_id = "worktree:///tmp/d".into();
        },
    );
}

#[test]
fn test_wake_up_modes_statement_fallback_tokens_boundaries_and_order() {
    let w = "wake-up";
    check_wake(
        kn("d_kn", "Debug by reproducing.", "Long rationale body."),
        w,
        "Debug by reproducing.",
        "Long rationale body.",
    );
    check_wake(
        ev("d_ev", "Observed test failure."),
        w,
        "Observed test failure.",
        "",
    );
    check_wake(
        kn("d_fb", "   ", "Fallback rationale body."),
        w,
        "Fallback rationale body.",
        "",
    );
    check_wake(
        kn(
            "d_tok",
            "Short wake text",
            "This longer rationale body should not drive the token estimate anymore.",
        ),
        w,
        "estimated_tokens: 3",
        "",
    );
    check_wake(
        kn("d_p", "Protocol ignores stmt.", "Protocol ignores content."),
        "wake-up --format protocol",
        "",
        "",
    );
    check_wake(
        kn(
            "d_a",
            "Use short statement for AAAK.",
            "Long rationale body should not be encoded.",
        ),
        "wake-up --format aaak",
        "Use short statement for AAAK.",
        "Long rationale body should not be encoded.",
    );

    for cmd in [w, "wake-up --format aaak"] {
        let (h, db) = CliHome::with_db();
        let d1 = kn_m(
            "d_high",
            "Evidence precedes assertion.",
            "Universal rationale.",
            |d| {
                d.importance = 5;
                d.added_at = "1710011002".into();
                d.tier = Some(DaoTian);
                d.status = Some(Canonical);
            },
        );
        let d2 = kn_m("d_low", "Use cargo check.", "Domain rationale.", |d| {
            d.importance = 1;
            d.added_at = "1710011001".into();
            d.tier = Some(Qi);
        });
        db.insert_drawer(&d1).expect("d1");
        db.insert_drawer(&d2).expect("d2");
        let raw = h.ok_s(cmd);
        let text = if cmd.ends_with("aaak") {
            AaakCodec::default().decode(&AaakDocument::parse(raw.trim()).expect("aaak"))
        } else {
            assert!(raw.contains("## L0") && raw.contains("## L1"));
            assert!(raw.find("d_high").expect("h") < raw.find("d_low").expect("l"));
            raw
        };
        assert!(text.contains("Evidence precedes assertion.") && text.contains("Use cargo check."));
        for heading in ["## dao_tian", "## dao_ren", "## shu", "## qi"] {
            assert!(!text.contains(heading), "unexpected heading {heading}");
        }
    }
}

#[tokio::test]
async fn test_default_search_excludes_demoted_and_retired_and_populates_provenance() {
    let (_tmp, db) = new_db();
    let mut ev_runtime = ev("d_ev_rt", "lifecycle stopbleed token");
    ev_runtime.provenance = Some(Provenance::Runtime);
    let mut ev_research = ev("d_ev_rs", "lifecycle stopbleed token");
    ev_research.provenance = Some(Provenance::Research);
    let kn_promoted = kn(
        "d_kn_prom",
        "Active rule.",
        "lifecycle stopbleed token promoted",
    );
    let kn_demoted = kn_m(
        "d_kn_dem",
        "Demoted rule.",
        "lifecycle stopbleed token demoted",
        |d| d.status = Some(Demoted),
    );
    let kn_retired = kn_m(
        "d_kn_ret",
        "Retired rule.",
        "lifecycle stopbleed token retired",
        |d| d.status = Some(Retired),
    );
    for d in [
        &ev_runtime,
        &ev_research,
        &kn_promoted,
        &kn_demoted,
        &kn_retired,
    ] {
        insert_with_vec(&db, d, VEC3);
    }

    let default_hits = search_with_options(
        &db,
        &StubEmbedder::d3(),
        "lifecycle stopbleed token",
        None,
        None,
        SearchOptions::default(),
        10,
    )
    .await
    .expect("default search");
    let default_ids: Vec<&str> = default_hits.iter().map(|r| r.drawer_id.as_str()).collect();
    assert!(default_ids.contains(&"d_ev_rt"));
    assert!(default_ids.contains(&"d_ev_rs"));
    assert!(default_ids.contains(&"d_kn_prom"));
    assert!(!default_ids.contains(&"d_kn_dem"));
    assert!(!default_ids.contains(&"d_kn_ret"));

    let rt_hit = default_hits
        .iter()
        .find(|r| r.drawer_id == "d_ev_rt")
        .expect("rt");
    assert_eq!(rt_hit.provenance, Some(Provenance::Runtime));
    let rs_hit = default_hits
        .iter()
        .find(|r| r.drawer_id == "d_ev_rs")
        .expect("rs");
    assert_eq!(rs_hit.provenance, Some(Provenance::Research));
    let kn_hit = default_hits
        .iter()
        .find(|r| r.drawer_id == "d_kn_prom")
        .expect("kn");
    assert_eq!(kn_hit.provenance, None);

    let demoted_ids = search_ids(
        &db,
        "lifecycle stopbleed token",
        |f| f.status = Some("demoted".into()),
        10,
    )
    .await;
    assert_eq!(demoted_ids, vec!["d_kn_dem"]);

    let retired_ids = search_ids(
        &db,
        "lifecycle stopbleed token",
        |f| f.status = Some("retired".into()),
        10,
    )
    .await;
    assert_eq!(retired_ids, vec!["d_kn_ret"]);
}

#[test]
fn test_cli_provenance_backfill_and_cowork_capture_runtime_provenance() {
    let (home, db) = CliHome::with_db();
    let mut d_codex = ev("d_bf_codex", "codex manual note");
    d_codex.source_file = Some("codex-stop-hook".into());
    d_codex.provenance = Some(Provenance::Human);
    let mut d_none = ev("d_bf_none", "synthetic manual note");
    d_none.source_file = None;
    d_none.provenance = Some(Provenance::Human);
    let mut d_custom = ev("d_bf_custom", "custom manual note");
    d_custom.source_file = Some("meeting-notes.md".into());
    d_custom.provenance = Some(Provenance::Human);
    let mut d_conv = ev("d_bf_conv", "imported conversation");
    d_conv.source_type = SourceType::Conversation;
    d_conv.source_file = Some("transcript.json".into());
    d_conv.provenance = Some(Provenance::Human);
    for d in [&d_codex, &d_none, &d_custom, &d_conv] {
        insert_with_vec(&db, d, &vec384(0.25));
    }

    let dry: Value =
        serde_json::from_str(&home.ok_s("provenance backfill --format json")).expect("dry json");
    assert_json(
        &dry,
        json!({"dry_run": true, "all_manual": false, "matched": 2, "updated": 0, "total_manual_human_evidence": 3}),
    );
    assert!(!home.path().join(".mempal/audit.jsonl").exists());

    let conflict_err = home.err_s("provenance backfill --dry-run --execute");
    assert!(
        conflict_err.contains("cannot be used with"),
        "{conflict_err}"
    );

    let exec: Value =
        serde_json::from_str(&home.ok_s("provenance backfill --execute --format json"))
            .expect("exec json");
    assert_json(
        &exec,
        json!({"dry_run": false, "all_manual": false, "matched": 2, "updated": 2, "total_manual_human_evidence": 3}),
    );
    assert_eq!(
        get_d(&db, "d_bf_codex").provenance,
        Some(Provenance::Runtime)
    );
    assert_eq!(
        get_d(&db, "d_bf_none").provenance,
        Some(Provenance::Runtime)
    );
    assert_eq!(
        get_d(&db, "d_bf_custom").provenance,
        Some(Provenance::Human)
    );
    assert_eq!(get_d(&db, "d_bf_conv").provenance, Some(Provenance::Human));

    let audit_raw = fs::read_to_string(home.path().join(".mempal/audit.jsonl")).expect("audit");
    let audit_last: Value =
        serde_json::from_str(audit_raw.lines().last().expect("line")).expect("audit json");
    assert_json(
        &audit_last,
        json!({"command": "provenance_backfill", "details.all_manual": false, "details.matched": 2, "details.updated": 2}),
    );

    let exec_all: Value = serde_json::from_str(
        &home.ok_s("provenance backfill --execute --all-manual --format json"),
    )
    .expect("exec all json");
    assert_json(
        &exec_all,
        json!({"dry_run": false, "all_manual": true, "matched": 1, "updated": 1, "total_manual_human_evidence": 1}),
    );
    assert_eq!(
        get_d(&db, "d_bf_custom").provenance,
        Some(Provenance::Runtime)
    );
    assert_eq!(get_d(&db, "d_bf_conv").provenance, Some(Provenance::Human));

    let cap_out = home.ok_s(&format!(
        "cowork-capture --cwd {} --summary-source handoff --execute --format json",
        home.path().display()
    ));
    let cap: Value = serde_json::from_str(&cap_out).expect("cap json");
    let cap_id = cap["drawer_id"].as_str().expect("cap drawer_id");
    assert_eq!(get_d(&db, cap_id).provenance, Some(Provenance::Runtime));
}
