#![allow(dead_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use async_trait::async_trait;
use mempal::core::anchor;
use mempal::core::db::Database;
use mempal::core::types::{
    AnchorKind, BootstrapEvidenceArgs, Drawer, KnowledgeCard, KnowledgeEvidenceLink,
    KnowledgeEvidenceRole, KnowledgeStatus, KnowledgeTier, MemoryDomain, MemoryKind, SourceType,
};
use mempal::embed::{Embedder, EmbedderFactory};
use mempal::mcp::MempalMcpServer;
use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::TempDir;

pub const VEC3: &[f32] = &[0.1, 0.2, 0.3];

pub fn vec384(val: f32) -> Vec<f32> {
    vec![val; 384]
}
pub fn mempal_bin() -> &'static str {
    env!("CARGO_BIN_EXE_mempal")
}
pub fn stdout_str(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
pub fn stderr_str(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}
pub fn svec(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

pub fn assert_ok(o: &Output) {
    assert!(
        o.status.success(),
        "cmd failed ({:?})\nstdout:\n{}\nstderr:\n{}",
        o.status.code(),
        stdout_str(o),
        stderr_str(o)
    );
}

pub fn split_args(cmd: &str) -> Vec<String> {
    let (mut out, mut cur, mut q, mut has) = (Vec::new(), String::new(), false, false);
    for ch in cmd.chars() {
        match ch {
            '\'' => (q, has) = (!q, true),
            c if c.is_whitespace() && !q => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    assert!(!q, "unterminated quote in cmd: {cmd}");
    if has {
        out.push(cur);
    }
    out
}

pub fn jget<'a>(v: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(v, |cur, seg| {
        seg.parse::<usize>().map_or_else(|_| &cur[seg], |i| &cur[i])
    })
}

pub fn assert_json(v: &Value, expected: Value) {
    for (path, exp) in expected.as_object().expect("assert_json expects object") {
        assert_eq!(jget(v, path), exp, "mismatch at {path} in {v}");
    }
}

pub fn assert_has(haystack: &str, needles: &[&str]) {
    for pat in needles {
        assert!(haystack.contains(pat), "missing {pat:?} in:\n{haystack}");
    }
}

#[derive(Clone)]
pub struct StubEmbedder(pub Vec<f32>);

impl StubEmbedder {
    pub fn d3() -> Self {
        Self(VEC3.to_vec())
    }
    pub fn d384() -> Self {
        Self(vec384(0.25))
    }
}

#[async_trait]
impl Embedder for StubEmbedder {
    async fn embed(&self, texts: &[&str]) -> mempal::embed::Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|_| self.0.clone()).collect())
    }
    fn dimensions(&self) -> usize {
        self.0.len()
    }
    fn name(&self) -> &str {
        "stub"
    }
}

#[derive(Clone)]
pub struct StubEmbedderFactory(pub Vec<f32>);

#[async_trait]
impl EmbedderFactory for StubEmbedderFactory {
    async fn build(&self) -> mempal::embed::Result<Box<dyn Embedder>> {
        Ok(Box::new(StubEmbedder(self.0.clone())))
    }
}

pub fn new_db() -> (TempDir, Database) {
    let tmp = TempDir::new().expect("tempdir");
    let db = Database::open(&tmp.path().join("palace.db")).expect("open db");
    (tmp, db)
}

pub fn setup_mcp_server(vec: Vec<f32>) -> (TempDir, Database, MempalMcpServer) {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("palace.db");
    let db = Database::open(&db_path).expect("open db");
    let server = MempalMcpServer::new_with_factory(db_path, Arc::new(StubEmbedderFactory(vec)));
    (tmp, db, server)
}

pub struct CliHome {
    pub dir: TempDir,
}

impl CliHome {
    pub fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        fs::create_dir_all(dir.path().join(".mempal")).expect("create .mempal");
        Self { dir }
    }
    pub fn bare() -> Self {
        Self {
            dir: TempDir::new().expect("tempdir"),
        }
    }
    pub fn with_db() -> (Self, Database) {
        let home = Self::new();
        let db = home.db();
        (home, db)
    }
    pub fn path(&self) -> &Path {
        self.dir.path()
    }
    pub fn db_path(&self) -> PathBuf {
        self.path().join(".mempal/palace.db")
    }
    pub fn db(&self) -> Database {
        Database::open(&self.db_path()).expect("open cli db")
    }
    pub fn setup_repo(&self, name: &str) -> PathBuf {
        let repo = self.path().join(name);
        fs::create_dir_all(repo.join(".git")).expect("create fake git repo");
        repo
    }
    pub fn write_config(&self, content: &str) {
        let dir = self.path().join(".mempal");
        fs::create_dir_all(&dir).expect("create .mempal");
        fs::write(dir.join("config.toml"), content).expect("write config.toml");
    }
    pub fn write_db_config(&self, db_path: &Path) {
        self.write_config(&format!("db_path = \"{}\"\n", db_path.display()));
    }
    pub fn write_api_config(&self, endpoint: &str) {
        let cur = fs::read_to_string(self.path().join(".mempal/config.toml")).unwrap_or_default();
        let kept = cur.split("\n[embed]").next().unwrap_or("");
        let pre = if kept.trim_start().starts_with("[embed]") || kept.trim().is_empty() {
            String::new()
        } else {
            format!("{}\n", kept.trim_end())
        };
        self.write_config(&format!(
            "{pre}[embed]\nbackend = \"api\"\napi_endpoint = \"{endpoint}\"\napi_model = \"test-model\"\n"
        ));
    }
    pub fn run(&self, args: &[&str]) -> Output {
        self.run_opts(args, None, &[])
    }
    pub fn run_opts(&self, args: &[&str], cwd: Option<&Path>, envs: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(mempal_bin());
        cmd.args(args).env("HOME", self.path());
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.output().expect("run mempal")
    }
    pub fn run_stdin(&self, args: &[&str], stdin_data: &str) -> Output {
        let mut child = Command::new(mempal_bin())
            .args(args)
            .env("HOME", self.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn mempal");
        child
            .stdin
            .as_mut()
            .expect("in")
            .write_all(stdin_data.as_bytes())
            .expect("write stdin");
        child.wait_with_output().expect("wait mempal")
    }
    pub fn ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert_ok(&o);
        stdout_str(&o)
    }
    pub fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).expect("parse cli json")
    }
    pub fn err(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert!(
            !o.status.success(),
            "expected failure for {args:?}\nstdout:\n{}\nstderr:\n{}",
            stdout_str(&o),
            stderr_str(&o)
        );
        stderr_str(&o)
    }
    pub fn run_s(&self, cmd: &str) -> Output {
        let owned = split_args(cmd);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        self.run(&refs)
    }
    pub fn ok_s(&self, cmd: &str) -> String {
        let o = self.run_s(cmd);
        assert_ok(&o);
        stdout_str(&o)
    }
    pub fn json_s(&self, cmd: &str) -> Value {
        serde_json::from_str(&self.ok_s(cmd)).expect("parse cli json")
    }
    pub fn err_s(&self, cmd: &str) -> String {
        let owned = split_args(cmd);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        self.err(&refs)
    }
    pub fn ok_has(&self, cmd: &str, needle: &str) -> String {
        let out = self.ok_s(cmd);
        assert!(
            out.contains(needle),
            "cmd={cmd} missing {needle:?} in:\n{out}"
        );
        out
    }
    pub fn err_has(&self, cmd: &str, needle: &str) {
        let err = self.err_s(cmd);
        assert!(
            err.contains(needle),
            "cmd={cmd} missing {needle:?} in:\n{err}"
        );
    }
    pub fn run_with_embed(&self, expected: &str, vec: Vec<f32>, args: &[&str]) -> Output {
        let (endpoint, handle) = start_embedding_stub(1, 1, expected, false, vec);
        self.write_api_config(&endpoint);
        let out = self.run(args);
        handle.join().expect("join embedding stub");
        out
    }
    pub fn ok_embed_s(&self, expected: &str, vec: Vec<f32>, cmd: &str) -> String {
        let owned = split_args(cmd);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        let out = self.run_with_embed(expected, vec, &refs);
        assert_ok(&out);
        stdout_str(&out)
    }
    pub fn install_fake_bin(&self, subdir: &str, bin_name: &str, script: &str) -> String {
        let bin_dir = self.path().join(subdir);
        fs::create_dir_all(&bin_dir).expect("create fake bin dir");
        let bin_path = bin_dir.join(bin_name);
        fs::write(&bin_path, script).expect("write fake bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&bin_path).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&bin_path, perms).expect("chmod");
        }
        format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }
}

fn read_http_request(stream: &mut TcpStream) -> String {
    let (mut req, mut buf) = (Vec::new(), [0_u8; 1024]);
    let header_end = loop {
        let n = stream.read(&mut buf).expect("read embedding request");
        assert!(n > 0, "embedding request closed before headers complete");
        req.extend_from_slice(&buf[..n]);
        if let Some(idx) = req.windows(4).position(|w| w == b"\r\n\r\n") {
            break idx + 4;
        }
    };
    let len = String::from_utf8_lossy(&req[..header_end])
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while req.len() < header_end + len {
        let n = stream.read(&mut buf).expect("read embedding body");
        assert!(n > 0, "embedding request closed before body complete");
        req.extend_from_slice(&buf[..n]);
    }
    String::from_utf8_lossy(&req[..header_end + len]).into_owned()
}

pub fn start_embedding_stub(
    requests: usize,
    expected_inputs: usize,
    expected_text: &str,
    substring_match: bool,
    vector: Vec<f32>,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let expected_text = expected_text.to_string();
    let handle = thread::spawn(move || {
        for _ in 0..requests {
            let (mut stream, _) = (0..100)
                .find_map(|_| match listener.accept() {
                    Ok(c) => Some(c),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(50));
                        None
                    }
                    Err(e) => panic!("accept: {e}"),
                })
                .expect("embedding stub timed out");
            stream.set_nonblocking(false).expect("blocking");
            let req = read_http_request(&mut stream);
            let (headers, body) = req.split_once("\r\n\r\n").expect("http");
            assert_eq!(headers.lines().next(), Some("POST /v1/embeddings HTTP/1.1"));
            let payload: Value = serde_json::from_str(body).expect("body json");
            assert_eq!(payload["model"], "test-model");
            let input = payload["input"].as_array().expect("input");
            assert_eq!(input.len(), expected_inputs);
            if substring_match {
                assert!(
                    input
                        .iter()
                        .any(|v| v.as_str().is_some_and(|s| s.contains(&expected_text))),
                    "expected {expected_text:?} in {input:?}"
                );
            } else {
                assert_eq!(input[0], expected_text);
            }
            let data: Vec<_> = input
                .iter()
                .map(|_| json!({"embedding": &vector}))
                .collect();
            let body = serde_json::to_string(&json!({"data": data})).expect("ser");
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).expect("write resp");
        }
    });
    (format!("http://{addr}/v1/embeddings"), handle)
}

pub fn evidence_drawer(id: &str, content: &str, room: &str) -> Drawer {
    let mut d = Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
        id: id.into(),
        content: content.into(),
        wing: "mempal".into(),
        room: Some(room.into()),
        source_file: Some(format!("tests://{room}/{id}")),
        source_type: SourceType::Manual,
        added_at: "1710000000".into(),
        chunk_index: Some(0),
        importance: 2,
    });
    d.normalize_version = 1;
    d
}

pub fn knowledge_drawer(
    id: &str,
    room: &str,
    tier: KnowledgeTier,
    status: KnowledgeStatus,
    statement: &str,
    content: &str,
) -> Drawer {
    let mut d = evidence_drawer(id, content, room);
    d.source_file = Some(format!("knowledge://project/{room}/{id}"));
    d.importance = 3;
    d.memory_kind = MemoryKind::Knowledge;
    d.provenance = None;
    d.statement = Some(statement.into());
    d.tier = Some(tier);
    d.status = Some(status);
    d.supporting_refs = vec!["drawer_supporting".into()];
    d
}

pub fn knowledge_card(
    id: &str,
    tier: KnowledgeTier,
    status: KnowledgeStatus,
    field: &str,
    statement: &str,
) -> KnowledgeCard {
    KnowledgeCard {
        id: id.into(),
        statement: statement.into(),
        content: format!("Content for {id}."),
        tier,
        status,
        domain: MemoryDomain::Project,
        field: field.into(),
        anchor_kind: AnchorKind::Repo,
        anchor_id: anchor::LEGACY_REPO_ANCHOR_ID.into(),
        parent_anchor_id: None,
        scope_constraints: None,
        trigger_hints: None,
        created_at: "1710000000".into(),
        updated_at: "1710000000".into(),
    }
}

pub fn evidence_link(
    id: &str,
    card_id: &str,
    evidence_drawer_id: &str,
    role: KnowledgeEvidenceRole,
) -> KnowledgeEvidenceLink {
    KnowledgeEvidenceLink {
        id: id.into(),
        card_id: card_id.into(),
        evidence_drawer_id: evidence_drawer_id.into(),
        role,
        note: None,
        created_at: "1710000000".into(),
    }
}

pub fn insert_with_vec(db: &Database, drawer: &Drawer, vec: &[f32]) {
    db.insert_drawer(drawer).expect("insert drawer");
    db.insert_vector(&drawer.id, vec).expect("insert vector");
}

pub fn table_count(db: &Database, table: &str) -> i64 {
    db.conn()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .expect("count")
}

pub fn create_legacy_db(path: &Path, version: u32) -> Connection {
    assert!(
        (4..=7).contains(&version),
        "unsupported legacy version {version}"
    );
    let conn = Connection::open(path).expect("open legacy db");
    let extra = if version >= 5 {
        ", memory_kind TEXT NOT NULL CHECK(memory_kind IN ('evidence','knowledge')) DEFAULT 'evidence', domain TEXT NOT NULL CHECK(domain IN ('project','agent','skill','global')) DEFAULT 'project', field TEXT NOT NULL DEFAULT 'general', anchor_kind TEXT NOT NULL CHECK(anchor_kind IN ('global','repo','worktree')) DEFAULT 'repo', anchor_id TEXT NOT NULL DEFAULT 'repo://legacy', parent_anchor_id TEXT, provenance TEXT CHECK(provenance IN ('runtime','research','human')), statement TEXT, tier TEXT CHECK(tier IN ('qi','shu','dao_ren','dao_tian')), status TEXT CHECK(status IN ('candidate','promoted','canonical','demoted','retired')), supporting_refs TEXT NOT NULL DEFAULT '[]', counterexample_refs TEXT NOT NULL DEFAULT '[]', teaching_refs TEXT NOT NULL DEFAULT '[]', verification_refs TEXT NOT NULL DEFAULT '[]', scope_constraints TEXT, trigger_hints TEXT"
    } else {
        ""
    };
    let norm = if version >= 7 {
        ", normalize_version INTEGER NOT NULL DEFAULT 1"
    } else {
        ""
    };
    let tunnels = if version >= 6 {
        "CREATE TABLE tunnels (id TEXT PRIMARY KEY, left_wing TEXT NOT NULL, left_room TEXT, right_wing TEXT NOT NULL, right_room TEXT, label TEXT NOT NULL, created_at TEXT NOT NULL, created_by TEXT, deleted_at TEXT); CREATE INDEX idx_tunnels_left ON tunnels(left_wing, left_room) WHERE deleted_at IS NULL; CREATE INDEX idx_tunnels_right ON tunnels(right_wing, right_room) WHERE deleted_at IS NULL;"
    } else {
        ""
    };
    let fts = if version <= 6 {
        "CREATE INDEX idx_drawers_wing ON drawers(wing); CREATE INDEX idx_drawers_wing_room ON drawers(wing, room); CREATE INDEX idx_drawers_deleted_at ON drawers(deleted_at); CREATE INDEX idx_triples_subject ON triples(subject); CREATE INDEX idx_triples_object ON triples(object); CREATE VIRTUAL TABLE drawers_fts USING fts5(content, content='drawers', content_rowid='rowid'); CREATE TRIGGER drawers_ai AFTER INSERT ON drawers BEGIN INSERT INTO drawers_fts(rowid, content) VALUES (new.rowid, new.content); END; CREATE TRIGGER drawers_au_softdelete AFTER UPDATE OF deleted_at ON drawers WHEN new.deleted_at IS NOT NULL AND old.deleted_at IS NULL BEGIN INSERT INTO drawers_fts(drawers_fts, rowid, content) VALUES ('delete', old.rowid, old.content); END;"
    } else {
        ""
    };
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = ON; CREATE TABLE drawers (id TEXT PRIMARY KEY, content TEXT NOT NULL, wing TEXT NOT NULL, room TEXT, source_file TEXT, source_type TEXT NOT NULL CHECK(source_type IN ('project','conversation','manual')), added_at TEXT NOT NULL, chunk_index INTEGER, deleted_at TEXT, importance INTEGER DEFAULT 0{extra}{norm}); CREATE TABLE triples (id TEXT PRIMARY KEY, subject TEXT NOT NULL, predicate TEXT NOT NULL, object TEXT NOT NULL, valid_from TEXT, valid_to TEXT, confidence REAL DEFAULT 1.0, source_drawer TEXT REFERENCES drawers(id)); CREATE TABLE taxonomy (wing TEXT NOT NULL, room TEXT NOT NULL DEFAULT '', display_name TEXT, keywords TEXT, PRIMARY KEY (wing, room)); {tunnels}{fts}PRAGMA user_version = {version};"
    ))
    .expect("apply legacy schema");
    conn
}

pub fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub fn read_toml(path: &Path) -> toml::Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    toml::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

pub fn workspace_members(root: &Path) -> Vec<String> {
    read_toml(&root.join("Cargo.toml"))["workspace"]["members"]
        .as_array()
        .expect("workspace.members")
        .iter()
        .map(|v| v.as_str().expect("member").into())
        .collect()
}

pub fn collect_files(dir: &Path, ext: Option<&str>, out: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
    if dir.is_file() {
        out.push(dir.to_path_buf());
        return;
    }
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()))
        .map(|e| e.expect("entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_files(&path, ext, out);
        } else if ext.is_none_or(|want| path.extension().and_then(|e| e.to_str()) == Some(want)) {
            out.push(path);
        }
    }
}
