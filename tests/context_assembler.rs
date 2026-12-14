mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::{
    CliHome, StubEmbedder, assert_json, evidence_drawer, evidence_link, insert_with_vec,
    knowledge_card, knowledge_drawer, new_db, setup_mcp_server, svec, vec384,
};
use mempal::context::{
    ContextPack, ContextRequest, assemble_context, assemble_context_with_vector,
};
use mempal::core::anchor;
use mempal::core::db::Database;
use mempal::core::types::{
    AnchorKind::{Global as GKind, Worktree},
    Drawer,
    KnowledgeEvidenceRole::Supporting,
    KnowledgeStatus::{self, Candidate, Canonical, Demoted, Promoted, Retired},
    KnowledgeTier::{self, DaoRen, DaoTian, Qi, Shu},
    MemoryDomain::{Global as GDom, Project, Skill},
    TriggerHints,
};
use serde_json::{Value, json};

fn mk_req(query: &str, cwd: &Path, f: impl FnOnce(&mut ContextRequest)) -> ContextRequest {
    let mut r = ContextRequest {
        query: query.into(),
        domain: Project,
        field: "general".into(),
        cwd: cwd.to_path_buf(),
        include_evidence: false,
        include_cards: false,
        max_items: 12,
        dao_tian_limit: 1,
        include_distill_suggestions: false,
    };
    f(&mut r);
    r
}

async fn ctx(
    db: &Database,
    query: &str,
    cwd: &Path,
    f: impl FnOnce(&mut ContextRequest),
) -> ContextPack {
    assemble_context(db, &StubEmbedder::d384(), mk_req(query, cwd, f))
        .await
        .expect("ctx")
}

fn seed(db: &Database, d: &Drawer) {
    insert_with_vec(db, d, &vec384(0.25));
}
fn seed_kn(
    db: &Database,
    id: &str,
    tier: KnowledgeTier,
    st: KnowledgeStatus,
    stmt: &str,
    body: &str,
) {
    seed(db, &knowledge_drawer(id, "context", tier, st, stmt, body));
}
fn seed_ev(db: &Database, id: &str, body: &str) {
    seed(db, &evidence_drawer(id, body, "context"));
}
fn seed_ev_f(db: &Database, id: &str, field: &str) {
    let mut d = evidence_drawer(id, "evidence content", "context");
    d.field = field.into();
    seed(db, &d);
}
fn seed_kn_f(db: &Database, id: &str, field: &str) {
    let mut d = knowledge_drawer(
        id,
        "context",
        DaoRen,
        Promoted,
        "promoted statement",
        "promoted content",
    );
    d.field = field.into();
    seed(db, &d);
}
fn seed_card_ev(db: &Database, cid: &str, ev_id: &str, stmt: &str) {
    seed_ev(db, ev_id, "card evidence source");
    db.insert_knowledge_card(&knowledge_card(cid, Shu, Promoted, "general", stmt))
        .expect("card");
    db.insert_knowledge_evidence_link(&evidence_link(
        &format!("link_{cid}"),
        cid,
        ev_id,
        Supporting,
    ))
    .expect("link");
}
fn run_ctx_json(home: &CliHome, q: &str, extra: &str) -> Value {
    let out = home.ok_embed_s(
        q,
        vec384(0.25),
        &format!("context '{q}' {extra} --format json"),
    );
    serde_json::from_str(&out).expect("json")
}
fn json_items(v: &Value) -> Vec<&Value> {
    v["sections"]
        .as_array()
        .expect("s")
        .iter()
        .flat_map(|s| s["items"].as_array().expect("i"))
        .collect()
}
fn sec_ids<'a>(pack: &'a ContextPack, name: &str) -> Vec<&'a str> {
    pack.sections
        .iter()
        .find(|s| s.name == name)
        .expect(name)
        .items
        .iter()
        .map(|i| i.drawer_id.as_str())
        .collect()
}
fn table_names(db: &Database) -> Vec<String> {
    let sql =
        "SELECT name FROM sqlite_master WHERE type IN ('table', 'virtual table') ORDER BY name";
    let mut s = db.conn().prepare(sql).expect("p");
    s.query_map([], |r| r.get(0))
        .expect("q")
        .collect::<Result<_, _>>()
        .expect("c")
}

#[tokio::test]
async fn test_context_groups_knowledge_by_tier_order_and_dao_tian_caps() {
    let (tmp, db) = new_db();
    seed_kn(
        &db,
        "drawer_qi",
        Qi,
        Promoted,
        "Use cargo test for verification.",
        "qi body debug failing build",
    );
    seed_kn(
        &db,
        "drawer_shu",
        Shu,
        Promoted,
        "Reproduce before patching.",
        "shu body debug failing build",
    );
    seed_kn(
        &db,
        "drawer_dao_ren",
        DaoRen,
        Promoted,
        "Software changes need executable feedback.",
        "dao ren body debug failing build",
    );
    seed_kn(
        &db,
        "drawer_dao_tian",
        DaoTian,
        Canonical,
        "Evidence precedes assertion.",
        "dao tian body debug failing build",
    );
    seed_kn(
        &db,
        "drawer_dao_tian_two",
        DaoTian,
        Canonical,
        "Claims need source-backed verification.",
        "dao tian two debug failing build",
    );

    let pack = ctx(&db, "debug failing build", tmp.path(), |_| {}).await;
    let names: Vec<_> = pack.sections.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["dao_tian", "dao_ren", "shu", "qi"]);
    assert_eq!(pack.sections[0].items.len(), 1);
    for s in &pack.sections {
        assert!(!s.items[0].drawer_id.is_empty() && !s.items[0].source_file.is_empty());
    }

    let capped = ctx(&db, "debug", tmp.path(), |r| {
        r.max_items = 1;
        r.dao_tian_limit = 2;
    })
    .await;
    assert_eq!(
        capped.sections.iter().map(|s| s.items.len()).sum::<usize>(),
        1
    );
}

#[tokio::test]
async fn test_context_prefers_worktree_anchor_before_repo_and_global() {
    let (tmp, db) = new_db();
    let repo_path = tmp.path().join("repo");
    fs::create_dir_all(&repo_path).expect("repo");
    Command::new("git")
        .arg("init")
        .current_dir(&repo_path)
        .output()
        .expect("git init");
    let derived = anchor::derive_anchor_from_cwd(Some(&repo_path)).expect("derive");

    let mut wt = knowledge_drawer(
        "drawer_worktree",
        "context",
        Shu,
        Promoted,
        "Worktree-local rule.",
        "local experiment worktree",
    );
    wt.anchor_kind = Worktree;
    wt.anchor_id = derived.anchor_id;
    wt.parent_anchor_id = derived.parent_anchor_id.clone();
    let mut repo = knowledge_drawer(
        "drawer_repo",
        "context",
        Shu,
        Promoted,
        "Repo rule.",
        "local experiment repo",
    );
    repo.anchor_id = derived.parent_anchor_id.expect("repo anchor");
    let mut global = knowledge_drawer(
        "drawer_global",
        "context",
        Shu,
        Promoted,
        "Global rule.",
        "local experiment global",
    );
    global.domain = GDom;
    global.anchor_kind = GKind;
    global.anchor_id = "global://default".into();
    for d in [&wt, &repo, &global] {
        seed(&db, d);
    }

    let pack = ctx(&db, "local experiment", &repo_path, |r| r.max_items = 3).await;
    assert_eq!(
        sec_ids(&pack, "shu"),
        vec!["drawer_worktree", "drawer_repo", "drawer_global"]
    );
}

#[tokio::test]
async fn test_context_statement_statuses_and_evidence_defaults() {
    let (tmp, db) = new_db();
    seed_kn(
        &db,
        "drawer_stmt",
        Shu,
        Promoted,
        "Reproduce before patching.",
        "Long rationale explaining why.",
    );
    for (id, st) in [
        ("drawer_candidate", Candidate),
        ("drawer_demoted", Demoted),
        ("drawer_retired", Retired),
        ("drawer_canonical", Canonical),
    ] {
        seed_kn(&db, id, Shu, st, id, "debug status body");
    }
    seed_kn(
        &db,
        "drawer_qi",
        Qi,
        Promoted,
        "Use cargo test.",
        "observed failure qi",
    );
    seed_ev(&db, "drawer_evidence", "observed failure");

    let pack = ctx(&db, "observed failure", tmp.path(), |_| {}).await;
    assert_eq!(pack.query, "observed failure");
    assert!(pack.sections.iter().all(|s| s.name != "evidence"));
    let ids = sec_ids(&pack, "shu");
    assert!(ids.contains(&"drawer_stmt") && ids.contains(&"drawer_canonical"));
    for inactive in ["drawer_candidate", "drawer_demoted", "drawer_retired"] {
        assert!(!ids.contains(&inactive));
    }
    let shu = pack.sections.iter().find(|s| s.name == "shu").expect("shu");
    let stmt_item = shu
        .items
        .iter()
        .find(|i| i.drawer_id == "drawer_stmt")
        .expect("stmt");
    assert!(
        stmt_item.text.contains("Reproduce before patching.")
            && !stmt_item.text.contains("Long rationale")
    );

    let with_ev = ctx(&db, "observed failure", tmp.path(), |r| {
        r.include_evidence = true
    })
    .await;
    let last = with_ev.sections.last().expect("last");
    assert_eq!(last.name, "evidence");
    assert_eq!(last.items[0].text, "observed failure");
}

#[tokio::test]
async fn test_context_cards_opt_in_and_active_citations() {
    let (tmp, db) = new_db();
    seed_ev(&db, "drawer_card_evidence", "card evidence source");
    for (id, st) in [
        ("card_promoted", Promoted),
        ("card_canonical", Canonical),
        ("card_candidate", Candidate),
        ("card_demoted", Demoted),
        ("card_retired", Retired),
    ] {
        db.insert_knowledge_card(&knowledge_card(
            id,
            Shu,
            st,
            "general",
            &format!("Statement for {id}."),
        ))
        .expect("card");
    }
    db.insert_knowledge_evidence_link(&evidence_link(
        "link_card_promoted_supporting",
        "card_promoted",
        "drawer_card_evidence",
        Supporting,
    ))
    .expect("link");

    let def = ctx(&db, "card", tmp.path(), |_| {}).await;
    assert!(
        def.sections
            .iter()
            .flat_map(|s| &s.items)
            .all(|i| i.card_id.is_none())
    );

    let with_cards = ctx(&db, "card", tmp.path(), |r| r.include_cards = true).await;
    let items: Vec<_> = with_cards
        .sections
        .iter()
        .flat_map(|s| &s.items)
        .filter(|i| i.card_id.is_some())
        .collect();
    let ids: Vec<_> = items.iter().filter_map(|i| i.card_id.as_deref()).collect();
    assert!(ids.contains(&"card_promoted") && ids.contains(&"card_canonical"));
    for inactive in ["card_candidate", "card_demoted", "card_retired"] {
        assert!(!ids.contains(&inactive));
    }
    let p = items
        .iter()
        .find(|i| i.card_id.as_deref() == Some("card_promoted"))
        .expect("promoted");
    assert_eq!(p.drawer_id, "card_promoted");
    assert_eq!(p.source_file, "knowledge-card://card_promoted");
    assert_eq!(p.evidence_citations.len(), 1);
    let c = &p.evidence_citations[0];
    assert_eq!(c.evidence_drawer_id, "drawer_card_evidence");
    assert_eq!(c.role, Supporting);
    assert_eq!(c.source_file, "tests://context/drawer_card_evidence");
}

#[test]
fn test_cli_context_include_cards_config_and_flag_matrix() {
    for (cfg_default, extra, expect_present, check_citations) in [
        (None, "--include-cards", true, true),
        (Some(false), "", false, false),
        (Some(true), "", true, false),
        (Some(true), "--no-include-cards", false, false),
    ] {
        let (home, db) = CliHome::with_db();
        if let Some(val) = cfg_default {
            home.write_config(&format!("[context]\ninclude_cards_default = {val}\n"));
        }
        seed_card_ev(
            &db,
            "card_cli",
            "drawer_card_ev",
            "Card-aware context statement.",
        );
        let value = run_ctx_json(&home, "card-aware", extra);
        let found = json_items(&value)
            .into_iter()
            .find(|i| i["card_id"] == "card_cli");
        assert_eq!(
            found.is_some(),
            expect_present,
            "cfg={cfg_default:?} extra={extra}"
        );
        if check_citations {
            assert_json(
                found.expect("card"),
                json!({"text": "Card-aware context statement.", "evidence_citations.0.evidence_drawer_id": "drawer_card_ev", "evidence_citations.0.role": "supporting", "evidence_citations.0.source_file": "tests://context/drawer_card_ev"}),
            );
        }
    }
}

#[test]
fn test_cli_context_json_shape_dao_tian_limits_and_boundaries() {
    let (home, db) = CliHome::with_db();
    let mut trigger = knowledge_drawer(
        "drawer_trigger",
        "context",
        Shu,
        Promoted,
        "Debug by reproducing.",
        "debug trigger body",
    );
    trigger.trigger_hints = Some(TriggerHints {
        intent_tags: svec(&["debugging"]),
        workflow_bias: svec(&["tdd"]),
        tool_needs: svec(&["cargo-test"]),
    });
    seed(&db, &trigger);
    seed_kn(
        &db,
        "drawer_dt_1",
        DaoTian,
        Canonical,
        "Evidence precedes assertion.",
        "debug universal one",
    );
    seed_kn(
        &db,
        "drawer_dt_2",
        DaoTian,
        Canonical,
        "Claims need verification.",
        "debug universal two",
    );
    seed_kn(
        &db,
        "drawer_dr",
        DaoRen,
        Promoted,
        "Executable feedback.",
        "debug domain principle",
    );

    let value = run_ctx_json(&home, "debug", "");
    assert_json(
        &value,
        json!({"query": "debug", "domain": "project", "field": "general"}),
    );
    assert!(value["anchors"].is_array() && value["sections"].is_array());
    let item = json_items(&value)
        .into_iter()
        .find(|i| i["drawer_id"] == "drawer_trigger")
        .expect("trigger");
    assert_json(
        item,
        json!({"source_file": "knowledge://project/context/drawer_trigger", "text": "Debug by reproducing.", "tier": "shu", "status": "promoted", "anchor_kind": "repo", "trigger_hints.intent_tags.0": "debugging"}),
    );
    assert!(item["anchor_id"].is_string());

    let zero = run_ctx_json(&home, "debug", "--dao-tian-limit 0");
    let z_names: Vec<_> = zero["sections"]
        .as_array()
        .expect("s")
        .iter()
        .map(|s| s["name"].as_str().expect("n"))
        .collect();
    assert!(!z_names.contains(&"dao_tian") && z_names.contains(&"dao_ren"));

    let two = run_ctx_json(&home, "debug", "--dao-tian-limit 2");
    let dt = two["sections"]
        .as_array()
        .expect("s")
        .iter()
        .find(|s| s["name"] == "dao_tian")
        .expect("dt");
    assert_eq!(dt["items"].as_array().expect("i").len(), 2);

    let (empty_home, empty_db) = CliHome::with_db();
    assert_eq!(empty_db.schema_version().expect("schema"), 9);
    let before_tables = table_names(&empty_db);
    assert_eq!(
        run_ctx_json(&empty_home, "no such topic", "")["sections"]
            .as_array()
            .expect("s")
            .len(),
        0
    );
    let _ = empty_home.ok_embed_s("debug", vec384(0.25), "context debug");
    assert_eq!(empty_db.schema_version().expect("schema"), 9);
    assert_eq!(table_names(&empty_db), before_tables);

    let err = empty_home.err_s("context debug --max-items 0");
    assert!(
        err.contains("--max-items") && err.contains("greater than 0"),
        "{err}"
    );
}

#[tokio::test]
async fn test_context_domain_field_custom_and_wildcard_filters() {
    let (tmp, db) = new_db();
    let seed_df = |id: &str, dom, field: &str, tier, stmt: &str, body: &str| {
        let mut d = knowledge_drawer(id, "context", tier, Promoted, stmt, body);
        d.domain = dom;
        d.field = field.into();
        seed(&db, &d);
    };
    seed_df(
        "drawer_skill_debugging",
        Skill,
        "debugging",
        Shu,
        "Skill debugging rule.",
        "debug",
    );
    seed_df(
        "drawer_project_debugging",
        Project,
        "debugging",
        Shu,
        "Project debugging rule.",
        "debug",
    );
    seed_df(
        "drawer_skill_writing",
        Skill,
        "writing",
        Shu,
        "Skill writing rule.",
        "debug",
    );
    seed_df(
        "drawer_compiler_design",
        Project,
        "compiler-design",
        DaoRen,
        "Preserve source intent.",
        "compiler design custom field",
    );

    let skill_pack = ctx(&db, "debug", tmp.path(), |r| {
        r.domain = Skill;
        r.field = "debugging".into();
    })
    .await;
    assert_eq!(sec_ids(&skill_pack, "shu"), vec!["drawer_skill_debugging"]);
    let custom_pack = ctx(&db, "compiler design", tmp.path(), |r| {
        r.field = "compiler-design".into()
    })
    .await;
    assert_eq!(
        custom_pack.sections[0].items[0].drawer_id,
        "drawer_compiler_design"
    );

    let (tmp2, db2) = new_db();
    for f in ["general", "debugging"] {
        seed_kn_f(&db2, &format!("drawer_kn_{f}"), f);
        seed_ev_f(&db2, &format!("drawer_ev_{f}"), f);
        db2.insert_knowledge_card(&knowledge_card(
            &format!("card_{f}"),
            Shu,
            Promoted,
            f,
            &format!("{f} card"),
        ))
        .expect("c");
    }

    let run_field = |field: &str| -> Vec<String> {
        let req = mk_req("promoted content", tmp2.path(), |r| {
            r.field = field.into();
            r.include_evidence = true;
            r.include_cards = true;
        });
        let pack = assemble_context_with_vector(&db2, req, &vec384(0.25)).expect("ctx");
        pack.sections
            .into_iter()
            .flat_map(|s| s.items)
            .map(|i| i.drawer_id)
            .collect()
    };
    assert_eq!(
        run_field("debugging"),
        vec![
            "drawer_kn_debugging",
            "card_debugging",
            "drawer_ev_debugging"
        ]
    );
    let wild = run_field("*");
    for id in [
        "drawer_kn_general",
        "drawer_kn_debugging",
        "card_general",
        "card_debugging",
        "drawer_ev_general",
        "drawer_ev_debugging",
    ] {
        assert!(
            wild.iter().any(|x| x == id),
            "field=* missing {id}: {wild:?}"
        );
    }
}

#[tokio::test]
async fn test_context_distill_signal_behaviors() {
    let (tmp, db) = new_db();
    async fn d_ctx(db: &Database, p: &Path) -> ContextPack {
        ctx(db, "debug", p, |r| r.include_distill_suggestions = true).await
    }
    assert!(d_ctx(&db, tmp.path()).await.distill_suggestions.is_empty());

    for i in 0..4 {
        seed_ev_f(&db, &format!("drawer_auth_{i}"), "auth");
    }
    assert!(d_ctx(&db, tmp.path()).await.distill_suggestions.is_empty());

    seed_ev_f(&db, "drawer_auth_4", "auth");
    let schema_b = db.schema_version().expect("schema");
    let total_b: i64 = db
        .scope_counts()
        .expect("counts")
        .into_iter()
        .map(|(_, _, c)| c)
        .sum();
    let enabled = d_ctx(&db, tmp.path()).await;
    let sugg = enabled
        .distill_suggestions
        .iter()
        .find(|s| s.field == "auth")
        .expect("auth");
    assert_eq!(sugg.evidence_count, 5);
    assert_eq!(sugg.suggested_tier, "dao_ren");
    assert!(!sugg.sample_evidence_drawer_ids.is_empty());
    assert_eq!(db.schema_version().expect("schema"), schema_b);
    assert_eq!(
        db.scope_counts()
            .expect("counts")
            .into_iter()
            .map(|(_, _, c)| c)
            .sum::<i64>(),
        total_b
    );

    let disabled = ctx(&db, "debug", tmp.path(), |_| {}).await;
    assert!(
        disabled.distill_suggestions.is_empty()
            && disabled.sections.len() == enabled.sections.len()
    );

    seed_kn_f(&db, "drawer_auth_k", "auth");
    assert!(
        !d_ctx(&db, tmp.path())
            .await
            .distill_suggestions
            .iter()
            .any(|s| s.field == "auth")
    );

    let (tmp2, db2) = new_db();
    for (field, n) in [("f9", 9), ("f8", 8), ("f7", 7), ("f6", 6), ("f5", 5)] {
        for i in 0..n {
            seed_ev_f(&db2, &format!("drawer_{field}_{i}"), field);
        }
    }
    let ranked = d_ctx(&db2, tmp2.path()).await;
    assert_eq!(ranked.distill_suggestions.len(), 3);
    assert_eq!(
        ranked
            .distill_suggestions
            .iter()
            .map(|s| s.evidence_count)
            .collect::<Vec<_>>(),
        vec![9, 8, 7]
    );
    assert_eq!(ranked.distill_suggestions[0].field, "f9");
}

#[tokio::test]
async fn test_cli_and_mcp_context_distill_suggestions_boundary() {
    let (home, db) = CliHome::with_db();
    for i in 0..5 {
        seed_ev_f(&db, &format!("drawer_auth_{i}"), "auth");
    }
    let cli = run_ctx_json(&home, "debug", "");
    assert!(
        cli["distill_suggestions"]
            .as_array()
            .expect("sugg")
            .iter()
            .any(|s| s["field"] == "auth")
    );

    let (tmp, mcp_db, server) = setup_mcp_server(vec384(0.25));
    for i in 0..5 {
        seed_ev_f(&mcp_db, &format!("drawer_auth_{i}"), "auth");
    }
    let runtime = ctx(&mcp_db, "debug", tmp.path(), |r| {
        r.include_distill_suggestions = true
    })
    .await;
    assert!(
        runtime
            .distill_suggestions
            .iter()
            .any(|s| s.field == "auth")
    );
    let online = server
        .context_json_for_test(json!({"query": "debug"}))
        .await
        .expect("online mcp");
    assert!(
        online.distill_suggestions.is_empty(),
        "P122: online MCP mempal_context disables distill_suggestions"
    );
}

#[test]
fn test_context_evidence_relevance_floor_per_source_cap_and_provenance() {
    use mempal::core::types::Provenance;

    let (tmp, db) = new_db();
    let mut high = evidence_drawer("ev_high", "architecture design notes", "context");
    high.provenance = Some(Provenance::Runtime);
    insert_with_vec(&db, &high, &[0.95, 0.31225, 0.0]);

    let mut noise = evidence_drawer("ev_noise", "completely unrelated cooking recipe", "context");
    noise.provenance = Some(Provenance::Research);
    insert_with_vec(&db, &noise, &[0.0, 1.0, 0.0]);

    let mut fts_hit = evidence_drawer(
        "ev_fts_exact",
        "exact querytoken match despite orthogonal vector",
        "context",
    );
    fts_hit.provenance = Some(Provenance::Human);
    insert_with_vec(&db, &fts_hit, &[0.0, 1.0, 0.0]);

    let pack = assemble_context_with_vector(
        &db,
        mk_req("querytoken", tmp.path(), |r| {
            r.include_evidence = true;
            r.max_items = 10;
        }),
        &[1.0, 0.0, 0.0],
    )
    .expect("ctx");
    let ev_sec = pack
        .sections
        .iter()
        .find(|s| s.name == "evidence")
        .expect("evidence section");
    let ev_ids: Vec<&str> = ev_sec.items.iter().map(|i| i.drawer_id.as_str()).collect();
    assert!(ev_ids.contains(&"ev_high"), "missing high-sim: {ev_ids:?}");
    assert!(ev_ids.contains(&"ev_fts_exact"), "missing fts: {ev_ids:?}");
    assert!(
        !ev_ids.contains(&"ev_noise"),
        "orthogonal noise must be filtered: {ev_ids:?}"
    );
    let high_item = ev_sec
        .items
        .iter()
        .find(|i| i.drawer_id == "ev_high")
        .expect("high item");
    assert_eq!(high_item.provenance, Some(Provenance::Runtime));
    let fts_item = ev_sec
        .items
        .iter()
        .find(|i| i.drawer_id == "ev_fts_exact")
        .expect("fts item");
    assert_eq!(fts_item.provenance, Some(Provenance::Human));

    let (tmp2, db2) = new_db();
    for i in 0..5 {
        let mut d = evidence_drawer(&format!("long_{i}"), &format!("topic chunk {i}"), "docs");
        d.source_file = Some("long.md".into());
        d.chunk_index = Some(i);
        insert_with_vec(&db2, &d, &[1.0, 0.0, 0.0]);
    }
    let mut other = evidence_drawer("other_0", "topic chunk other", "docs");
    other.source_file = Some("other.md".into());
    other.chunk_index = Some(0);
    insert_with_vec(&db2, &other, &[0.99, 0.14106, 0.0]);

    let capped = assemble_context_with_vector(
        &db2,
        mk_req("topic chunk", tmp2.path(), |r| {
            r.include_evidence = true;
            r.max_items = 6;
        }),
        &[1.0, 0.0, 0.0],
    )
    .expect("capped ctx");
    let capped_ev = capped
        .sections
        .iter()
        .find(|s| s.name == "evidence")
        .expect("evidence");
    let long_count = capped_ev
        .items
        .iter()
        .filter(|i| i.source_file == "long.md")
        .count();
    assert_eq!(long_count, 2, "per-source cap should keep at most 2 chunks");
    assert!(
        capped_ev.items.iter().any(|i| i.source_file == "other.md"),
        "other.md should not be starved by long.md"
    );

    // Regression: max_items > 48 must not panic on clamp(min > max).
    let wide = assemble_context_with_vector(
        &db2,
        mk_req("topic chunk", tmp2.path(), |r| {
            r.include_evidence = true;
            r.max_items = 49;
        }),
        &[1.0, 0.0, 0.0],
    )
    .expect("wide ctx");
    assert!(!wide.sections.is_empty());
}

#[test]
fn test_context_fts_hit_does_not_suppress_strong_vector_evidence_or_manual_agent_drawers() {
    let (tmp, db) = new_db();
    let mut fts_exact = evidence_drawer("ev_fts_1", "exactmarker worktree hit", "context");
    fts_exact.source_file = Some("codex".into());
    fts_exact.chunk_index = Some(0);
    insert_with_vec(&db, &fts_exact, &[1.0, 0.0, 0.0]);

    // Pure-vector hits with sim = 0.82 (cos(theta)=0.82 -> sin=sqrt(1-0.82^2)=0.57236)
    // sharing manual source_file="codex" and chunk_index=Some(0) must survive both
    // the FTS hit's sim=1.0 and the per-source multi-chunk cap.
    for i in 0..3 {
        let mut d = evidence_drawer(
            &format!("ev_vec_{i}"),
            &format!("semantic architecture decision {i}"),
            "context",
        );
        d.source_file = Some("codex".into());
        d.chunk_index = Some(0);
        insert_with_vec(&db, &d, &[0.82, 0.57236, 0.0]);
    }

    let pack = assemble_context_with_vector(
        &db,
        mk_req("exactmarker", tmp.path(), |r| {
            r.include_evidence = true;
            r.max_items = 10;
        }),
        &[1.0, 0.0, 0.0],
    )
    .expect("ctx");
    let ev_ids: Vec<&str> = pack
        .sections
        .iter()
        .find(|s| s.name == "evidence")
        .expect("evidence")
        .items
        .iter()
        .map(|i| i.drawer_id.as_str())
        .collect();
    assert_eq!(
        ev_ids.len(),
        4,
        "FTS hit sim=1.0 must not drop sim=0.82 vector hits and single-chunk manual drawers must not collapse: {ev_ids:?}"
    );

    // active_knowledge_card_count ignores draft/candidate/demoted/retired cards.
    assert_eq!(db.active_knowledge_card_count().expect("active count"), 0);
}
