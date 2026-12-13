// P109 acceptance: cross-project list + fuzzy resume against the global DB.

mod common;

use common::{evidence_drawer, knowledge_drawer, new_db};
use mempal::core::types::{
    AnchorKind::Worktree, Drawer, KnowledgeStatus::Candidate, KnowledgeTier::DaoRen,
};
use mempal::projects::{ResumeResolution, list_projects, resume_project};

fn worktree_ev(id: &str, wing: &str, path: &str, ts: &str) -> Drawer {
    Drawer {
        wing: wing.into(),
        added_at: ts.into(),
        importance: 3,
        anchor_kind: Worktree,
        anchor_id: format!("worktree://{path}"),
        ..evidence_drawer(id, &format!("decision recorded for {wing}"), "work")
    }
}

fn candidate_kn(id: &str, wing: &str, stmt: &str) -> Drawer {
    Drawer {
        wing: wing.into(),
        added_at: "1710000500".into(),
        anchor_kind: Worktree,
        anchor_id: format!("worktree:///Work/{wing}"),
        ..knowledge_drawer(
            id,
            "work",
            DaoRen,
            Candidate,
            stmt,
            "candidate knowledge body",
        )
    }
}

#[test]
fn test_list_projects_and_fuzzy_resume_resolutions() {
    let (_t1, db) = new_db();
    db.insert_drawer(&worktree_ev(
        "d_alpha_1",
        "alpha",
        "/Work/alpha",
        "1710000001",
    ))
    .expect("a");
    db.insert_drawer(&worktree_ev("d_beta_1", "beta", "/Work/beta", "1710000002"))
        .expect("b");
    let projects = list_projects(&db).expect("list");
    let alpha = projects.iter().find(|p| p.wing == "alpha").expect("alpha");
    let beta = projects.iter().find(|p| p.wing == "beta").expect("beta");
    assert_eq!(
        (
            alpha.path.as_deref(),
            beta.path.as_deref(),
            alpha.total,
            alpha.evidence
        ),
        (Some("/Work/alpha"), Some("/Work/beta"), 1, 1)
    );

    let (_t2, db2) = new_db();
    db2.insert_drawer(&worktree_ev(
        "d_auth_1",
        "auth-service",
        "/Work/auth-service",
        "1710000010",
    ))
    .expect("e");
    db2.insert_drawer(&candidate_kn("k_auth_1", "auth-service", "auth uses JWT"))
        .expect("k");
    match resume_project(&db2, "auth", 5, 5).expect("resume") {
        ResumeResolution::Resolved(pack) => {
            assert_eq!(
                (pack.wing.as_str(), pack.path.as_deref()),
                ("auth-service", Some("/Work/auth-service"))
            );
            assert!(
                !pack.recent_evidence.is_empty() && pack.next_step.contains("/Work/auth-service")
            );
        }
        other => panic!("expected resolved, got {other:?}"),
    }

    let (_t3, db3) = new_db();
    db3.insert_drawer(&worktree_ev(
        "d_a1",
        "agentchat-alpha",
        "/Work/agentchat-alpha",
        "1710000020",
    ))
    .expect("a");
    db3.insert_drawer(&worktree_ev(
        "d_b1",
        "agentchat-beta",
        "/Work/agentchat-beta",
        "1710000021",
    ))
    .expect("b");
    assert!(
        matches!(resume_project(&db3, "agentchat", 5, 5).expect("r"), ResumeResolution::Ambiguous { candidates, .. } if candidates.len() == 2)
    );

    let (_t4, db4) = new_db();
    db4.insert_drawer(&worktree_ev("d_only", "solo", "/Work/solo", "1710000030"))
        .expect("s");
    assert!(
        matches!(resume_project(&db4, "nonexistent", 5, 5).expect("r"), ResumeResolution::NotFound { available, .. } if available.contains(&"solo".into()))
    );
}
