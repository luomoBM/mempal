use std::env;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use crate::core::db::CURRENT_SCHEMA_VERSION;
use crate::dto;

pub const REQUIRED_MCP_TOOLS: &[&str] = &[
    "mempal_search",
    "mempal_context",
    "mempal_resume",
    "mempal_ingest",
    "mempal_cowork",
    "mempal_admin",
];
pub const CONTEXT_MODES: &[&str] = &["pack", "brief"];
pub const ADMIN_ACTIONS: &[&str] = &["status", "doctor", "delete"];
pub const COWORK_ACTIONS: &[&str] = &["peek_partner", "session_peek", "push"];

dto! {
    #[derive(Serialize)]
    struct DoctorReport {
        current_version: String, supported_schema_version: u32,
        db: DoctorDbReport, install: DoctorInstallReport,
        warnings: Vec<String>, recommendations: Vec<String>,
    }
    #[derive(Serialize)]
    struct DoctorDbReport {
        path: String, exists: bool, schema_version: Option<u32>,
        compatible: bool, error: Option<String>,
    }
    #[derive(Serialize)]
    struct DoctorInstallReport {
        current_exe: Option<String>, path_mempal: Option<String>,
        path_matches_current_exe: Option<bool>,
    }
}

pub fn build_doctor_report(db_path: &Path) -> DoctorReport {
    let db = inspect_db(db_path);
    let current_exe = env::current_exe().ok();
    let path_mempal = env::var_os("PATH").and_then(|p| {
        env::split_paths(&p)
            .map(|d| d.join("mempal"))
            .find(|c| c.is_file())
    });
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let path_matches_current_exe = current_exe
        .as_deref()
        .zip(path_mempal.as_deref())
        .map(|(l, r)| canon(l) == canon(r));
    let install = DoctorInstallReport {
        current_exe: current_exe.map(|p| p.display().to_string()),
        path_mempal: path_mempal.map(|p| p.display().to_string()),
        path_matches_current_exe,
    };
    let mut warnings = Vec::new();
    let mut recommendations = vec![
        "Run `mempal doctor --format json` after installing or upgrading mempal.".into(),
        "If PATH points at an older binary, restart the MCP client after updating PATH.".into(),
    ];
    if db.exists && !db.compatible {
        warnings.push(format!(
            "database schema is not compatible with this binary: found {:?}, supported {}",
            db.schema_version, CURRENT_SCHEMA_VERSION
        ));
        recommendations.push("Install a mempal binary that supports this palace.db schema.".into());
    }
    if let Some(error) = db.error.as_deref() {
        warnings.push(format!("database schema could not be inspected: {error}"));
    }
    if install.path_matches_current_exe == Some(false) {
        warnings.push("PATH resolves mempal to a different executable than this process".into());
        recommendations.push("Check `which mempal` and restart long-lived MCP clients.".into());
    }
    if install.path_mempal.is_none() {
        warnings.push("PATH does not contain a mempal executable".into());
    }
    DoctorReport {
        current_version: env!("CARGO_PKG_VERSION").into(),
        supported_schema_version: CURRENT_SCHEMA_VERSION,
        db,
        install,
        warnings,
        recommendations,
    }
}

fn inspect_db(db_path: &Path) -> DoctorDbReport {
    let exists = db_path.exists();
    let (schema_version, compatible, error) = if !exists {
        (None, true, None)
    } else {
        match Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|c| c.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0)))
        {
            Ok(v) => (Some(v), v <= CURRENT_SCHEMA_VERSION, None),
            Err(e) => (None, false, Some(e.to_string())),
        }
    };
    DoctorDbReport {
        path: db_path.display().to_string(),
        exists,
        schema_version,
        compatible,
        error,
    }
}
