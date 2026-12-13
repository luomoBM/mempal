mod common;

use common::{
    CliHome, VEC3, create_legacy_db, evidence_drawer, insert_with_vec, new_db, setup_mcp_server,
    table_count,
};
use mempal::core::db::Database;
use mempal::core::types::{SourceType, TunnelEndpoint};
use serde_json::json;
use tempfile::TempDir;

fn ep(wing: &str, room: &str) -> TunnelEndpoint {
    TunnelEndpoint {
        wing: wing.into(),
        room: Some(room.into()),
    }
}

fn seed_drawer(db: &Database, id: &str, wing: &str, room: &str, body: &str, with_vec: bool) {
    let mut d = evidence_drawer(id, body, room);
    d.wing = wing.into();
    d.source_file = Some(format!("{wing}-{room}.md"));
    d.source_type = SourceType::Project;
    d.importance = 0;
    if with_vec {
        insert_with_vec(db, &d, VEC3);
    } else {
        db.insert_drawer(&d).expect("insert drawer");
    }
}

#[test]
fn test_schema_v5_to_v6_migration_preserves_data() {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("palace.db");
    let conn = create_legacy_db(&db_path, 5);
    conn.execute_batch(
        "INSERT INTO drawers (id, content, wing, room, source_file, source_type, added_at, chunk_index, deleted_at, importance, provenance)
         VALUES ('drawer_001', 'content 1', 'mempal', 'auth', 'a.md', 'project', '1710000001', 0, NULL, 1, 'research'),
                ('drawer_002', 'content 2', 'robrix2', 'matrix', 'b.md', 'project', '1710000002', 0, NULL, 2, 'research');
         INSERT INTO triples (id, subject, predicate, object) VALUES ('triple_001', 'mempal', 'relates_to', 'robrix2');",
    )
    .expect("seed v5");
    drop(conn);

    let db = Database::open(&db_path).expect("migrate v5 db");
    assert_eq!(db.schema_version().expect("s"), 9);
    assert_eq!(db.drawer_count().expect("d"), 2);
    assert_eq!(db.triple_count().expect("t"), 1);
    assert_eq!(table_count(&db, "tunnels"), 0);
    let norm: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM drawers WHERE normalize_version = 1",
            [],
            |r| r.get(0),
        )
        .expect("norm");
    assert_eq!(norm, 2);
}

#[test]
fn test_add_tunnel_dedup_unordered_and_self_rejected() {
    let (_tmp, db) = new_db();
    let (left, right) = (ep("mempal", "auth"), ep("robrix2", "matrix"));

    let err = db
        .create_tunnel(&left, &left, "self", Some("codex"))
        .expect_err("self-link");
    assert!(err.to_string().contains("self-link"));
    assert_eq!(table_count(&db, "tunnels"), 0);

    let first = db
        .create_tunnel(&left, &right, "both handle user auth", Some("codex"))
        .expect("first");
    let second = db
        .create_tunnel(&right, &left, "duplicate label ignored", Some("claude"))
        .expect("dup");
    assert_eq!(first.id, second.id);
    assert_eq!(table_count(&db, "tunnels"), 1);
}

#[test]
fn test_delete_explicit_tunnel_soft_delete() {
    let (_tmp, db) = new_db();
    let tunnel = db
        .create_tunnel(
            &ep("mempal", "auth"),
            &ep("robrix2", "matrix"),
            "both handle user auth",
            Some("codex"),
        )
        .expect("create");
    assert!(db.delete_explicit_tunnel(&tunnel.id).expect("delete"));
    let deleted_at: Option<String> = db
        .conn()
        .query_row(
            "SELECT deleted_at FROM tunnels WHERE id = ?1",
            [&tunnel.id],
            |r| r.get(0),
        )
        .expect("deleted_at");
    assert!(deleted_at.is_some());
    assert!(db.list_explicit_tunnels(None).expect("list").is_empty());
}

#[test]
fn test_add_list_and_follow_explicit_tunnels() {
    let (_tmp, db) = new_db();
    let t1 = db
        .create_tunnel(
            &ep("mempal", "auth"),
            &ep("robrix2", "matrix-routing"),
            "both handle user auth",
            Some("codex"),
        )
        .expect("t1");
    let listed = db
        .list_explicit_tunnels(Some("mempal"))
        .expect("list mempal");
    assert_eq!(
        (
            listed.len(),
            listed[0].id.as_str(),
            listed[0].label.as_str()
        ),
        (1, t1.id.as_str(), "both handle user auth")
    );

    db.create_tunnel(
        &ep("mempal", "auth"),
        &ep("octos", "login"),
        "auth-related",
        Some("codex"),
    )
    .expect("t2");
    db.create_tunnel(
        &ep("robrix2", "matrix-routing"),
        &ep("hermes-agent", "sso"),
        "auth-related",
        Some("codex"),
    )
    .expect("t3");

    let hop1: Vec<_> = db
        .follow_explicit_tunnels(&ep("mempal", "auth"), 1)
        .expect("f1")
        .into_iter()
        .map(|h| (h.endpoint.wing, h.endpoint.room, h.hop))
        .collect();
    assert!(hop1.contains(&("robrix2".into(), Some("matrix-routing".into()), 1)));
    assert!(hop1.contains(&("octos".into(), Some("login".into()), 1)));

    let hop2 = db
        .follow_explicit_tunnels(&ep("mempal", "auth"), 2)
        .expect("f2");
    assert!(hop2.iter().any(|h| h.endpoint.wing == "hermes-agent"
        && h.endpoint.room.as_deref() == Some("sso")
        && h.hop == 2));
}

#[test]
fn test_delete_passive_tunnel_rejected() {
    let (home, db) = CliHome::with_db();
    seed_drawer(
        &db,
        "drawer_passive_001",
        "mempal",
        "matrix-routing",
        "mempal matrix-routing",
        false,
    );
    seed_drawer(
        &db,
        "drawer_passive_002",
        "robrix2",
        "matrix-routing",
        "robrix2 matrix-routing",
        false,
    );

    let passive = home.ok_s("tunnels list --kind passive");
    let passive_id = passive
        .split_whitespace()
        .find(|p| p.starts_with("passive_"))
        .expect("id")
        .trim_end_matches(':');
    assert!(
        home.err(&["tunnels", "delete", passive_id])
            .contains("passive")
    );
}

#[tokio::test]
async fn test_search_tunnel_hints_merges_passive_and_explicit() {
    let (_tmp, db, server) = setup_mcp_server(VEC3.to_vec());
    seed_drawer(
        &db,
        "drawer_search_mempal_auth",
        "mempal",
        "auth",
        "auth search target",
        true,
    );
    seed_drawer(
        &db,
        "drawer_search_octos_auth",
        "octos",
        "auth",
        "other passive auth",
        true,
    );
    db.create_tunnel(
        &ep("mempal", "auth"),
        &ep("robrix2", "matrix-routing"),
        "both handle auth routing",
        Some("codex"),
    )
    .expect("tunnel");

    let resp = server
        .search_json_for_test(json!({"query": "auth search target", "wing": "mempal", "top_k": 1}))
        .await
        .expect("search");
    let res = resp.results.first().expect("result");
    assert!(
        res.tunnel_hints.contains(&"octos".into())
            && res.tunnel_hints.contains(&"robrix2:matrix-routing".into())
    );
}

#[test]
fn test_cli_tunnels_add_list_follow_delete() {
    let home = CliHome::new();
    let add = home.ok_s(
        "tunnels add --left mempal:auth --right robrix2:matrix --label 'both handle user auth'",
    );
    let tid = add
        .split_whitespace()
        .find(|p| p.starts_with("tunnel_"))
        .expect("tid")
        .to_string();

    assert!(
        home.ok_s("tunnels list --kind explicit")
            .contains("both handle user auth")
    );
    assert!(
        home.ok_s("tunnels follow --from mempal:auth --hops 1")
            .contains("robrix2:matrix")
    );
    home.ok(&["tunnels", "delete", &tid]);
    assert!(!home.ok_s("tunnels list --kind explicit").contains(&tid));
}
