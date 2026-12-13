use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use tempfile::tempdir;

use crate::aaak::{AaakCodec, AaakMeta};
use crate::core::{
    config::Config,
    db::Database,
    types::{BootstrapEvidenceArgs, Drawer, SourceType, TaxonomyEntry},
    utils::{build_drawer_id, route_room_from_taxonomy},
};
use crate::embed::{ConfiguredEmbedderFactory, Embedder, EmbedderFactory};
use crate::ingest::normalize::CURRENT_NORMALIZE_VERSION;
use crate::search::search;

const BENCH_WING: &str = "longmemeval";
const DEFAULT_TOP_K: usize = 50;
const METRIC_KS: [usize; 6] = [1, 3, 5, 10, 30, 50];
const ROOM_KEYWORDS: &str = "\
technical:code python function bug error api database server deploy git test debug refactor
planning:plan roadmap milestone deadline priority sprint backlog scope requirement spec
decisions:decided chose picked switched migrated replaced trade-off alternative option approach
personal:family friend birthday vacation hobby health feeling love home weekend
knowledge:learn study degree school university course research paper book reading";

type MetricMap = BTreeMap<usize, (f64, f64)>;
type MetricAccum = BTreeMap<usize, Vec<(f64, f64)>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum BenchMode {
    Raw,
    Aaak,
    Rooms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LongMemEvalGranularity {
    Session,
    Turn,
}

#[derive(Debug, Clone)]
pub struct LongMemEvalArgs {
    pub data_file: PathBuf,
    pub mode: BenchMode,
    pub granularity: LongMemEvalGranularity,
    pub limit: usize,
    pub skip: usize,
    pub top_k: usize,
    pub out: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
struct Turn {
    role: String,
    content: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Entry {
    question_id: String,
    question_type: String,
    question: String,
    #[serde(deserialize_with = "deserialize_answer")]
    answer: String,
    haystack_sessions: Vec<Vec<Turn>>,
    haystack_session_ids: Vec<String>,
    haystack_dates: Vec<String>,
    answer_session_ids: Vec<String>,
}

fn deserialize_answer<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    match Value::deserialize(d)? {
        Value::String(s) => Ok(s),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        other => Err(serde::de::Error::custom(format!(
            "unsupported answer value: {other}"
        ))),
    }
}

struct CorpusItem {
    corpus_id: String,
    original_text: String,
    retrieval_text: String,
    timestamp: String,
    drawer_id: String,
}

struct BenchmarkSummary {
    mode: BenchMode,
    granularity: LongMemEvalGranularity,
    question_count: usize,
    elapsed_secs: f64,
    session: MetricMap,
    turn: MetricMap,
    per_type: BTreeMap<String, MetricMap>,
}

pub async fn run_longmemeval_command(config: &Config, args: LongMemEvalArgs) -> Result<()> {
    if args.top_k == 0 {
        bail!("--top-k must be greater than 0");
    }
    let entries = load_entries(&args.data_file, args.limit, args.skip)?;
    let embedder = ConfiguredEmbedderFactory::new(config.clone())
        .build()
        .await
        .context("failed to initialize embedder for LongMemEval benchmark")?;
    let (summary, logs) = run_benchmark_with_embedder(&*embedder, &entries, &args).await?;
    print_summary(&summary);
    if let Some(out) = args.out.as_deref() {
        if let Some(p) = out.parent()
            && !p.as_os_str().is_empty()
        {
            fs::create_dir_all(p)
                .with_context(|| format!("failed to create results directory {}", p.display()))?;
        }
        let body = logs
            .iter()
            .map(|e| serde_json::to_string(e).context("failed to serialize LongMemEval log entry"))
            .collect::<Result<Vec<_>>>()?
            .join("\n");
        fs::write(out, body)
            .with_context(|| format!("failed to write LongMemEval results to {}", out.display()))?;
        println!("results_log: {}", out.display());
    }
    Ok(())
}

fn load_entries(path: &Path, limit: usize, skip: usize) -> Result<Vec<Entry>> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read LongMemEval data from {}", path.display()))?;
    let mut entries: Vec<Entry> = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse LongMemEval JSON {}", path.display()))?;
    if skip > 0 {
        entries = entries.into_iter().skip(skip).collect();
    }
    if limit > 0 {
        entries.truncate(limit);
    }
    Ok(entries)
}

async fn run_benchmark_with_embedder<E: Embedder + ?Sized>(
    embedder: &E,
    entries: &[Entry],
    args: &LongMemEvalArgs,
) -> Result<(BenchmarkSummary, Vec<Value>)> {
    let ks: Vec<usize> = METRIC_KS.into_iter().filter(|k| *k <= args.top_k).collect();
    let started = Instant::now();
    let scratch = tempdir().context("failed to create benchmark scratch directory")?;
    let (mut sess_acc, mut turn_acc) = (MetricAccum::new(), MetricAccum::new());
    let mut per_type = BTreeMap::<String, MetricAccum>::new();
    let mut logs = Vec::with_capacity(entries.len());

    for (idx, entry) in entries.iter().enumerate() {
        let db_path = scratch.path().join(format!("q-{idx}.db"));
        let db = Database::open(&db_path)
            .with_context(|| format!("failed to open benchmark database {}", db_path.display()))?;
        if args.mode == BenchMode::Rooms {
            for (room, kws) in ROOM_KEYWORDS.lines().filter_map(|l| l.split_once(':')) {
                let te = TaxonomyEntry {
                    wing: BENCH_WING.into(),
                    room: room.into(),
                    display_name: Some(room.into()),
                    keywords: kws.split_whitespace().map(str::to_string).collect(),
                };
                db.upsert_taxonomy_entry(&te)
                    .with_context(|| format!("failed to install benchmark taxonomy room {room}"))?;
            }
        }
        let items = build_corpus(entry, args.granularity, args.mode);
        if items.is_empty() {
            continue;
        }
        ingest_corpus(&db, embedder, &items, args.mode).await?;
        let results = search(&db, embedder, &entry.question, None, None, args.top_k)
            .await
            .with_context(|| format!("search failed for question {}", entry.question_id))?;
        let idx_map: BTreeMap<&str, usize> = items
            .iter()
            .enumerate()
            .map(|(i, it)| (it.drawer_id.as_str(), i))
            .collect();
        let mut seen = BTreeSet::new();
        let rankings: Vec<usize> = results
            .iter()
            .filter_map(|r| idx_map.get(r.drawer_id.as_str()).copied())
            .chain(0..items.len())
            .filter(|&i| seen.insert(i))
            .collect();
        let (sess_m, turn_m) = score_entry(entry, &rankings, &items, &ks);
        let qt_acc = per_type.entry(entry.question_type.clone()).or_default();
        for &k in &ks {
            if let Some(&v) = sess_m.get(&k) {
                sess_acc.entry(k).or_default().push(v);
                qt_acc.entry(k).or_default().push(v);
            }
            if let Some(&v) = turn_m.get(&k) {
                turn_acc.entry(k).or_default().push(v);
            }
        }
        logs.push(build_log_entry(
            entry, &items, &rankings, &sess_m, &turn_m, args.top_k,
        ));
    }
    let summary = BenchmarkSummary {
        mode: args.mode,
        granularity: args.granularity,
        question_count: logs.len(),
        elapsed_secs: started.elapsed().as_secs_f64(),
        session: avg_metrics(&sess_acc),
        turn: avg_metrics(&turn_acc),
        per_type: per_type
            .into_iter()
            .map(|(k, v)| (k, avg_metrics(&v)))
            .collect(),
    };
    Ok((summary, logs))
}

fn build_corpus(entry: &Entry, gran: LongMemEvalGranularity, mode: BenchMode) -> Vec<CorpusItem> {
    let codec = AaakCodec::default();
    let mut items = Vec::new();
    let mut push = |corpus_id: String, original_text: String, timestamp: String| {
        let retrieval_text = if mode == BenchMode::Aaak {
            let meta = AaakMeta {
                wing: BENCH_WING.into(),
                room: "benchmark".into(),
                date: timestamp.clone(),
                source: corpus_id.clone(),
            };
            codec.encode(&original_text, &meta).document.to_string()
        } else {
            original_text.clone()
        };
        let drawer_id = build_drawer_id(
            BENCH_WING,
            None,
            &format!("{}\n{corpus_id}\n{retrieval_text}", items.len()),
        );
        items.push(CorpusItem {
            corpus_id,
            original_text,
            retrieval_text,
            timestamp,
            drawer_id,
        });
    };
    for ((session, sid), date) in entry
        .haystack_sessions
        .iter()
        .zip(&entry.haystack_session_ids)
        .zip(&entry.haystack_dates)
    {
        let turns: Vec<&str> = session
            .iter()
            .filter(|t| t.role == "user")
            .map(|t| t.content.as_str())
            .collect();
        match gran {
            LongMemEvalGranularity::Session if !turns.is_empty() => {
                push(sid.clone(), turns.join("\n"), date.clone())
            }
            LongMemEvalGranularity::Turn => {
                for (i, t) in turns.into_iter().enumerate() {
                    push(format!("{sid}_turn_{i}"), t.into(), date.clone());
                }
            }
            _ => {}
        }
    }
    items
}

async fn ingest_corpus<E: Embedder + ?Sized>(
    db: &Database,
    embedder: &E,
    items: &[CorpusItem],
    mode: BenchMode,
) -> Result<()> {
    let texts: Vec<&str> = items.iter().map(|i| i.retrieval_text.as_str()).collect();
    let vectors = embedder
        .embed(&texts)
        .await
        .context("failed to embed benchmark corpus")?;
    let taxonomy = if mode == BenchMode::Rooms {
        db.taxonomy_entries()
            .context("failed to load rooms taxonomy for benchmark ingest")?
    } else {
        Vec::new()
    };
    for (item, vec) in items.iter().zip(&vectors) {
        let room = (mode == BenchMode::Rooms)
            .then(|| route_room_from_taxonomy(&item.original_text, BENCH_WING, &taxonomy));
        let mut drawer = Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
            id: item.drawer_id.clone(),
            content: item.retrieval_text.clone(),
            wing: BENCH_WING.into(),
            room,
            source_file: Some(format!("longmemeval://{}", item.corpus_id)),
            source_type: SourceType::Conversation,
            added_at: item.timestamp.clone(),
            chunk_index: Some(0),
            importance: 0,
        });
        drawer.normalize_version = CURRENT_NORMALIZE_VERSION;
        db.insert_drawer(&drawer)
            .with_context(|| format!("failed to insert drawer {}", item.drawer_id))?;
        db.insert_vector(&item.drawer_id, vec)
            .with_context(|| format!("failed to insert vector for {}", item.drawer_id))?;
    }
    Ok(())
}

fn score_entry(
    entry: &Entry,
    rankings: &[usize],
    items: &[CorpusItem],
    ks: &[usize],
) -> (MetricMap, MetricMap) {
    let cids: Vec<String> = items.iter().map(|i| i.corpus_id.clone()).collect();
    let sids: Vec<String> = cids
        .iter()
        .map(|id| {
            id.split_once("_turn_")
                .map_or(id.as_str(), |(s, _)| s)
                .into()
        })
        .collect();
    let ans_s: BTreeSet<&str> = entry
        .answer_session_ids
        .iter()
        .map(String::as_str)
        .collect();
    let ans_t: BTreeSet<&str> = cids
        .iter()
        .zip(&sids)
        .filter(|(_, s)| ans_s.contains(s.as_str()))
        .map(|(c, _)| c.as_str())
        .collect();
    let (mut sm, mut tm) = (MetricMap::new(), MetricMap::new());
    for &k in ks {
        let (sa, _, sn) = evaluate_retrieval(rankings, &ans_s, &sids, k);
        let (ta, _, tn) = evaluate_retrieval(rankings, &ans_t, &cids, k);
        sm.insert(k, (sa, sn));
        tm.insert(k, (ta, tn));
    }
    (sm, tm)
}

fn avg_metrics(acc: &MetricAccum) -> MetricMap {
    acc.iter()
        .map(|(&k, vals)| {
            let n = vals.len().max(1) as f64;
            let (sr, sn) = vals
                .iter()
                .fold((0.0, 0.0), |(r, n_), &(a, b)| (r + a, n_ + b));
            (k, (sr / n, sn / n))
        })
        .collect()
}

fn build_log_entry(
    entry: &Entry,
    items: &[CorpusItem],
    rankings: &[usize],
    sess: &MetricMap,
    turn: &MetricMap,
    top_k: usize,
) -> Value {
    let to_map = |m: &MetricMap| -> BTreeMap<String, f64> {
        m.iter()
            .flat_map(|(&k, &(r, n))| {
                [(format!("recall_any@{k}"), r), (format!("ndcg_any@{k}"), n)]
            })
            .collect()
    };
    let ranked: Vec<Value> = rankings.iter().take(top_k.min(items.len())).map(|&i| {
        let text: String = items[i].original_text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(500).collect();
        json!({ "corpus_id": items[i].corpus_id, "text": text, "timestamp": items[i].timestamp })
    }).collect();
    json!({
        "question_id": entry.question_id,
        "question_type": entry.question_type,
        "question": entry.question,
        "answer": entry.answer,
        "retrieval_results": { "query": entry.question, "ranked_items": ranked, "metrics": { "session": to_map(sess), "turn": to_map(turn) } },
    })
}

fn print_summary(s: &BenchmarkSummary) {
    let mode = match s.mode {
        BenchMode::Raw => "raw",
        BenchMode::Aaak => "aaak",
        BenchMode::Rooms => "rooms",
    };
    let gran = match s.granularity {
        LongMemEvalGranularity::Session => "session",
        LongMemEvalGranularity::Turn => "turn",
    };
    println!(
        "\n============================================================\n  mempal × LongMemEval\n============================================================\n  Questions:   {}\n  Mode:        {mode}\n  Granularity: {gran}\n  Time:        {:.1}s",
        s.question_count, s.elapsed_secs
    );
    for (title, m) in [
        ("SESSION-LEVEL METRICS:", &s.session),
        ("TURN-LEVEL METRICS:", &s.turn),
    ] {
        println!("\n  {title}");
        for (&k, &(r, n)) in m {
            println!("    Recall@{k:2}: {r:.3}    NDCG@{k:2}: {n:.3}");
        }
    }
    if !s.per_type.is_empty() {
        println!("\n  QUESTION TYPES (session Recall@5 / Recall@10 / NDCG@10):");
        for (qt, m) in &s.per_type {
            let (r5, _) = m.get(&5).copied().unwrap_or_default();
            let (r10, n10) = m.get(&10).copied().unwrap_or_default();
            println!("    {qt}: R@5={r5:.3} R@10={r10:.3} NDCG@10={n10:.3}");
        }
    }
}

fn dcg(rels: &[f64], k: usize) -> f64 {
    rels.iter()
        .take(k)
        .enumerate()
        .map(|(i, r)| r / ((i + 2) as f64).log2())
        .sum()
}

fn evaluate_retrieval(
    rankings: &[usize],
    correct: &BTreeSet<&str>,
    cids: &[String],
    k: usize,
) -> (f64, f64, f64) {
    let top: BTreeSet<&str> = rankings.iter().take(k).map(|&i| cids[i].as_str()).collect();
    let rels: Vec<f64> = rankings
        .iter()
        .take(k)
        .map(|&i| f64::from(correct.contains(cids[i].as_str())))
        .collect();
    let mut ideal = rels.clone();
    ideal.sort_by(|l, r| r.partial_cmp(l).unwrap_or(std::cmp::Ordering::Equal));
    let idcg = dcg(&ideal, k);
    let any = f64::from(correct.iter().any(|id| top.contains(id)));
    let all = f64::from(correct.iter().all(|id| top.contains(id)));
    (
        any,
        all,
        if idcg == 0.0 {
            0.0
        } else {
            dcg(&rels, k) / idcg
        },
    )
}

pub fn default_top_k() -> usize {
    DEFAULT_TOP_K
}

#[cfg(test)]
mod tests {
    use super::*;
    use LongMemEvalGranularity::{Session, Turn as GranTurn};

    struct TestEmbedder;
    #[async_trait::async_trait]
    impl Embedder for TestEmbedder {
        async fn embed(
            &self,
            texts: &[&str],
        ) -> std::result::Result<Vec<Vec<f32>>, crate::embed::EmbedError> {
            Ok(texts
                .iter()
                .map(|t| {
                    let mut v = vec![0.0_f32; 384];
                    for tok in t
                        .split(|c: char| !c.is_alphanumeric())
                        .filter(|s| !s.is_empty())
                    {
                        let h = tok.to_ascii_lowercase().bytes().fold(0usize, |a, b| {
                            a.wrapping_mul(33).wrapping_add(usize::from(b))
                        });
                        v[h % 384] += 1.0;
                    }
                    v
                })
                .collect())
        }
        fn dimensions(&self) -> usize {
            384
        }
        fn name(&self) -> &str {
            "test"
        }
    }

    fn mk_entry(sessions: &[&[(&str, &str)]], sids: &[&str], ans: &[&str]) -> Entry {
        let to_vec = |xs: &[&str]| xs.iter().map(|s| (*s).into()).collect();
        Entry {
            question_id: "q-1".into(),
            question_type: "decision".into(),
            question: "Which auth provider did the user decide to use?".into(),
            answer: "Clerk".into(),
            haystack_sessions: sessions
                .iter()
                .map(|s| {
                    s.iter()
                        .map(|&(r, c)| Turn {
                            role: r.into(),
                            content: c.into(),
                        })
                        .collect()
                })
                .collect(),
            haystack_session_ids: to_vec(sids),
            haystack_dates: to_vec(&["2026-04-08", "2026-04-09"]),
            answer_session_ids: to_vec(ans),
        }
    }

    #[tokio::test]
    async fn longmemeval_corpus_metrics_and_benchmark() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("longmemeval.json");
        fs::write(&path, r#"[{"question_id":"q-1","question_type":"multi-session","question":"How many?","answer":3,"answer_session_ids":["a1"],"haystack_dates":["2023/02/15"],"haystack_session_ids":["s1"],"haystack_sessions":[[{"role":"user","content":"Pick up three shirts."}]]}]"#).unwrap();
        let entries = load_entries(&path, 0, 0).unwrap();
        assert!(entries.len() == 1 && entries[0].answer == "3");

        let cids = ["sess_other", "sess_auth", "sess_third"].map(str::to_string);
        let (any, all, ndcg) =
            evaluate_retrieval(&[1, 0, 2], &BTreeSet::from(["sess_auth"]), &cids, 1);
        assert!(any == 1.0 && all == 1.0 && (ndcg - 1.0).abs() < f64::EPSILON);

        for (sids, txt) in [
            (["sess_1", "sess_2"], "Pick up three shirts from the store."),
            (
                ["sess_dup", "sess_dup"],
                "Remember the pickup is at the downtown store.",
            ),
        ] {
            let e = mk_entry(&[&[("user", txt)], &[("user", txt)]], &sids, &[sids[0]]);
            let items = build_corpus(&e, Session, BenchMode::Raw);
            assert!(items.len() == 2 && items[0].drawer_id != items[1].drawer_id);
        }
        let sample = mk_entry(
            &[
                &[
                    (
                        "user",
                        "We decided to use Clerk for auth because pricing was better.",
                    ),
                    ("assistant", "I will note the auth choice."),
                ],
                &[("user", "Deployment notes for Render and Postgres.")],
            ],
            &["sess_auth", "sess_deploy"],
            &["sess_auth"],
        );
        let s = build_corpus(&sample, Session, BenchMode::Raw);
        assert!(
            s.len() == 2
                && s[0].corpus_id == "sess_auth"
                && s[0].original_text.contains("We decided to use Clerk")
        );
        let t = build_corpus(&sample, GranTurn, BenchMode::Raw);
        assert!(
            t.len() == 2
                && t[0].corpus_id == "sess_auth_turn_0"
                && t[1].corpus_id == "sess_deploy_turn_0"
        );
        let a = build_corpus(&sample, Session, BenchMode::Aaak);
        assert!(
            a[0].retrieval_text.starts_with("V1|longmemeval|benchmark|")
                && a[0].retrieval_text.contains("Clerk")
        );

        for mode in [BenchMode::Raw, BenchMode::Rooms] {
            let args = LongMemEvalArgs {
                data_file: PathBuf::from("unused.json"),
                mode,
                granularity: Session,
                limit: 0,
                skip: 0,
                top_k: 5,
                out: None,
            };
            let (summary, logs) =
                run_benchmark_with_embedder(&TestEmbedder, std::slice::from_ref(&sample), &args)
                    .await
                    .unwrap();
            assert!(summary.question_count == 1 && logs.len() == 1);
            assert_eq!(summary.session.get(&1).map(|v| v.0), Some(1.0));
            assert_eq!(
                logs[0]["retrieval_results"]["metrics"]["session"]["recall_any@1"],
                1.0
            );
        }
    }
}
