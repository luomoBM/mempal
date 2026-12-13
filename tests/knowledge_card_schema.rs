mod common;

use common::{create_legacy_db, evidence_drawer, new_db, table_count};
use mempal::core::db::Database;
use rusqlite::params;
use tempfile::TempDir;

fn has_obj(db: &Database, kind: &str, name: &str) -> bool {
    db.conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type=?1 AND name=?2)",
            [kind, name],
            |r| r.get(0),
        )
        .expect("sqlite_master")
}

fn raw_card(
    db: &Database,
    id: &str,
    tier: &str,
    st: &str,
    dom: &str,
    anc: &str,
) -> rusqlite::Result<usize> {
    db.conn().execute(
        "INSERT INTO knowledge_cards (id, statement, content, tier, status, domain, field, anchor_kind, anchor_id, created_at, updated_at)
         VALUES (?1, 'Use evidence before assertion.', 'Knowledge card body.', ?2, ?3, ?4, 'epistemics', ?5, 'repo://mempal', '1710000000', '1710000000')",
        params![id, tier, st, dom, anc],
    )
}

fn raw_link(db: &Database, id: &str, cid: &str, did: &str, role: &str) -> rusqlite::Result<usize> {
    db.conn().execute(
        "INSERT INTO knowledge_evidence_links (id, card_id, evidence_drawer_id, role, created_at) VALUES (?1, ?2, ?3, ?4, '1710000000')",
        params![id, cid, did, role],
    )
}

fn raw_event(db: &Database, id: &str, cid: &str, kind: &str) -> rusqlite::Result<usize> {
    db.conn().execute(
        "INSERT INTO knowledge_events (id, card_id, event_type, reason, created_at) VALUES (?1, ?2, ?3, 'because evidence supports it', '1710000000')",
        params![id, cid, kind],
    )
}

#[test]
fn test_schema_v9_tables_indexes_and_v7_migration() {
    let (_tmp, db) = new_db();
    assert_eq!(db.schema_version().expect("schema"), 9);
    let new_tables = [
        "knowledge_cards",
        "knowledge_evidence_links",
        "knowledge_events",
        "runtime_adoption_events",
    ];
    for t in new_tables {
        assert!(has_obj(&db, "table", t), "{t}");
    }
    for idx in [
        "idx_knowledge_cards_tier_status",
        "idx_knowledge_cards_domain_field",
        "idx_knowledge_cards_anchor",
        "idx_knowledge_evidence_links_card",
        "idx_knowledge_evidence_links_evidence",
        "idx_knowledge_events_card_created_at",
    ] {
        assert!(has_obj(&db, "index", idx), "{idx}");
    }

    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("palace.db");
    let conn = create_legacy_db(&db_path, 7);
    conn.execute_batch(
        "INSERT INTO drawers (id, content, wing, room, source_file, source_type, added_at, chunk_index, importance, provenance)
         VALUES ('drawer_ev_001', 'existing evidence', 'mempal', 'phase2', 'tests://evidence', 'manual', '1710000000', 0, 3, 'human');
         INSERT INTO triples (id, subject, predicate, object, source_drawer) VALUES ('triple_001', 'mempal', 'has_phase', 'phase2', 'drawer_ev_001');
         INSERT INTO taxonomy (wing, room, display_name, keywords) VALUES ('mempal', 'phase2', 'Phase 2', '[\"knowledge\"]');
         INSERT INTO tunnels (id, left_wing, left_room, right_wing, right_room, label, created_at) VALUES ('tunnel_001', 'mempal', 'phase2', 'mempal', 'bootstrap', 'phase links', '1710000000');",
    )
    .expect("seed v7");
    drop(conn);

    let m = Database::open(&db_path).expect("migrate v7");
    assert_eq!(
        (
            m.schema_version().expect("v"),
            m.drawer_count().expect("d"),
            m.triple_count().expect("t")
        ),
        (9, 1, 1)
    );
    assert_eq!(
        (table_count(&m, "taxonomy"), table_count(&m, "tunnels")),
        (1, 1)
    );
    for t in new_tables {
        assert_eq!(table_count(&m, t), 0, "{t}");
    }
}

#[test]
fn test_knowledge_card_link_and_event_constraints_and_append_only() {
    let (_tmp, db) = new_db();
    for (id, tier, st, dom, anc) in [
        ("c_bad_tier", "bad", "promoted", "project", "repo"),
        ("c_bad_status", "shu", "bad", "project", "repo"),
        ("c_bad_domain", "shu", "promoted", "bad", "repo"),
        ("c_bad_anchor", "shu", "promoted", "project", "bad"),
    ] {
        assert!(raw_card(&db, id, tier, st, dom, anc).is_err(), "{id}");
    }

    raw_card(&db, "card_1", "shu", "promoted", "project", "repo").expect("card");
    db.insert_drawer(&evidence_drawer("drawer_ev_1", "evidence body", "phase2"))
        .expect("ev");

    assert!(
        raw_link(
            &db,
            "l_bad_role",
            "card_1",
            "drawer_missing",
            "invalid_role"
        )
        .is_err()
    );
    assert!(raw_link(&db, "l_missing", "card_1", "drawer_missing", "supporting").is_err());
    raw_link(&db, "l_1", "card_1", "drawer_ev_1", "supporting").expect("first link");
    assert!(raw_link(&db, "l_dup", "card_1", "drawer_ev_1", "supporting").is_err());
    raw_link(&db, "l_ver", "card_1", "drawer_ev_1", "verification").expect("different role");

    assert!(raw_event(&db, "e_bad_type", "card_1", "invalid_event").is_err());
    assert!(raw_event(&db, "e_missing_card", "card_missing", "created").is_err());
    raw_event(&db, "e_ok", "card_1", "created").expect("insert event");
    assert!(
        db.conn()
            .execute(
                "UPDATE knowledge_events SET reason = 'mutated' WHERE id = 'e_ok'",
                []
            )
            .is_err()
    );
    assert!(
        db.conn()
            .execute("DELETE FROM knowledge_events WHERE id = 'e_ok'", [])
            .is_err()
    );
    assert_eq!(table_count(&db, "knowledge_events"), 1);
}
