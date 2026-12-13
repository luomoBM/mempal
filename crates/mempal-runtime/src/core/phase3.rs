use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{
    anchor,
    types::{AnchorKind, Provenance, RuntimeAdoptionEvent, RuntimeAdoptionSignal},
    utils::{build_bootstrap_drawer_id_from_parts, evidence_identity_parts, trim_non_empty},
};
use crate::dto;

dto! {
    #[derive(PartialEq, Serialize)]
    struct RuntimeAdoptionRecordPlan {
        writes: bool, record_command: Vec<String>, record_payload: Value,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct RuntimeAdoptionRecordQualityReport {
        writes: bool, valid: bool, quality: String, errors: Vec<String>, warnings: Vec<String>,
    }
    #[derive(PartialEq, Serialize)]
    struct RuntimeAdoptionCheckedRecordReport {
        writes: bool, blocked: bool, record_quality: RuntimeAdoptionRecordQualityReport,
        event: Option<RuntimeAdoptionEvent>,
    }
    #[derive(PartialEq, Serialize)]
    struct RuntimeAdoptionCaptureReport {
        writes: bool, execute: bool, surface: String, outcome: String,
        record_plan: RuntimeAdoptionRecordPlan, record_quality: RuntimeAdoptionRecordQualityReport,
        record_checked: Option<RuntimeAdoptionCheckedRecordReport>,
    }
    #[derive(PartialEq)]
    struct EvaluatorAdviceInput {
        evaluator_id: String, subject_kind: String, subject_id: String, proposed_action: String,
        evidence_refs: Vec<String>, counterexample_refs: Vec<String>,
        risk_notes: Vec<String>, note: Option<String>,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct CardContextDefaultProposalReport {
        writes: bool, candidate: String, proposal_ready: bool, decision: String,
        readiness: Phase3ReadinessReport, rollback_criteria: Vec<String>, reasons: Vec<String>,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct CardContextRollbackControlReport {
        writes: bool, candidate: String, execute: bool, rollback_required: bool, applied: bool,
        include_cards_default_before: bool, include_cards_default_after: bool,
        review: RuntimeAdoptionReviewReport, reasons: Vec<String>,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct RuntimeAdoptionReviewFilters {
        track: Option<String>, feature: Option<String>, signal: Option<String>, limit: usize,
    }
    #[derive(PartialEq, Eq, Default, Serialize)]
    struct RuntimeAdoptionSignalCounts {
        total: usize, used: usize, accepted: usize, rejected: usize,
        misses: usize, rollbacks: usize, contradictions: usize, neutral: usize,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct RuntimeAdoptionFeatureReview { feature: String, stats: RuntimeAdoptionSignalCounts }
    #[derive(PartialEq, Eq, Serialize)]
    struct RuntimeAdoptionReviewReport {
        writes: bool, filters: RuntimeAdoptionReviewFilters, total: usize,
        stats: RuntimeAdoptionSignalCounts, features: Vec<RuntimeAdoptionFeatureReview>,
        conclusion: String, reasons: Vec<String>,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct Phase3ReadinessReport {
        writes: bool, candidate: String, ready: bool, decision: String,
        required_track: String, required_feature: String,
        review: RuntimeAdoptionReviewReport, reasons: Vec<String>,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct ResearchEvidenceDrawerPlan {
        drawer_id: String, finding_index: usize, source_file: String,
        created: bool, skipped: bool, #[serde(skip)] content: String,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct ResearchCandidateInsightPlan {
        statement: String, supporting_refs: Vec<String>, suggested_command: Vec<String>,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct ResearchIngestPlanReport {
        valid: bool, writes: bool, report_id: String, title: String,
        source_count: usize, finding_count: usize, candidate_insight_count: usize,
        planned_evidence_count: usize, created_count: usize, skipped_count: usize,
        errors: Vec<String>, evidence_drawers: Vec<ResearchEvidenceDrawerPlan>,
        candidate_insights: Vec<ResearchCandidateInsightPlan>,
    }
    #[derive(Default, PartialEq)]
    struct RuntimeAdoptionRecordPlanInput {
        id: Option<String>, track: String, signal: String, feature: String,
        query: Option<String>, context_hash: Option<String>, card_id: Option<String>,
        evaluator_id: Option<String>, research_report_id: Option<String>,
        note: Option<String>, metadata: Option<Value>,
    }
    #[derive(PartialEq)]
    struct RuntimeAdoptionCaptureInput {
        id: Option<String>, surface: String, outcome: String,
        query: Option<String>, context_hash: Option<String>, card_id: Option<String>,
        evaluator_id: Option<String>, research_report_id: Option<String>,
        note: Option<String>, metadata: Option<Value>,
    }
}

fn csv(s: &str) -> Vec<String> {
    s.split(',').map(str::to_string).collect()
}

fn pick(cond: bool, t: &str, f: &str) -> String {
    if cond { t } else { f }.into()
}

fn card_context_review(
    events: &[RuntimeAdoptionEvent],
    signal: Option<&str>,
) -> RuntimeAdoptionReviewReport {
    review_runtime_adoption_events(
        events,
        RuntimeAdoptionReviewFilters {
            track: Some("card_context".into()),
            feature: Some("include_cards".into()),
            signal: signal.map(str::to_string),
            limit: 10_000,
        },
    )
}

pub fn runtime_adoption_guidance() -> Value {
    let signals: Vec<Value> = "\
used|record when guidance was actually consumed during a task
accepted|record when the consumed guidance materially helped the outcome
rejected|record when guidance was considered and intentionally not followed
miss|record when useful guidance should have appeared but did not
rollback|record when behavior was reverted because guidance degraded the outcome
contradiction|record when guidance conflicted with stronger evidence or instructions
neutral|record when guidance was consumed but had no clear outcome impact"
        .lines()
        .filter_map(|l| l.split_once('|'))
        .map(|(signal, when)| json!({ "signal": signal, "when": when }))
        .collect();
    let tracks: Vec<Value> = "\
runtime_adoption|general agent-runtime behavior evidence|context_pack,skill_selection
card_context|card-aware context affected or should have affected behavior|include_cards
card_embedding|linked-evidence card retrieval missed statement-level matches|card_statement_recall
evaluator|evaluator advice affected or should have affected a lifecycle decision|advisory_gate
research_adapter|external research report validation or ingestion planning affected behavior|research_validate_plan,research_ingest_plan"
        .lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '|');
            Some(json!({ "track": p.next()?, "when": p.next()?, "feature_examples": csv(p.next()?) }))
        })
        .collect();
    json!({
        "version": 1,
        "recording_rule": "record only concrete runtime outcomes, not speculation",
        "required_fields": ["track", "signal", "feature"],
        "optional_fields": ["query", "context_hash", "card_id", "evaluator_id", "research_report_id", "note", "metadata"],
        "signals": signals,
        "tracks": tracks,
    })
}

pub fn runtime_adoption_instrumentation_policy() -> Value {
    let mode = |mode: &str, description: &str, requires_execute: bool| json!({ "mode": mode, "description": description, "requires_execute": requires_execute, "requires_checked_capture": true });
    json!({
        "version": 1,
        "writes": false,
        "default_mode": "manual_only",
        "allowed_modes": [
            mode("manual_only", "agents explicitly call guidance, capture, or record_checked after observing a concrete runtime outcome", false),
            mode("opt_in_wrapper", "a user-enabled wrapper may prepare capture inputs around a tool call, but writes still require execute=true and checked capture quality gates", true),
        ],
        "forbidden_modes": ["implicit_background_capture", "silent_event_append", "quality_gate_bypass"],
        "requirements": [
            "live instrumentation is opt-in; users must have an opt-out before any capture is written",
            "wrappers must preserve source surface, outcome, query/context identifiers, and relevant metadata",
            "writes must go through existing capture or record_checked quality gates",
        ],
        "rollback_requirements": [
            "rollback criteria must be recorded before any future default-on instrumentation proposal",
            "rollback signals must be captured when instrumentation degrades task behavior or creates noisy evidence",
        ],
    })
}

pub fn prepare_runtime_adoption_record(
    i: RuntimeAdoptionRecordPlanInput,
) -> RuntimeAdoptionRecordPlan {
    let mut cmd = csv("mempal,phase3,adoption,record");
    let mut payload = Map::from_iter([("action".into(), json!("record"))]);
    for (key, val) in [
        ("track", Some(i.track)),
        ("signal", Some(i.signal)),
        ("feature", Some(i.feature)),
        ("query", i.query),
        ("context_hash", i.context_hash),
        ("card_id", i.card_id),
        ("evaluator_id", i.evaluator_id),
        ("research_report_id", i.research_report_id),
        ("note", i.note),
        ("id", i.id),
    ] {
        if let Some(v) = val {
            cmd.extend([format!("--{}", key.replace('_', "-")), v.clone()]);
            payload.insert(key.into(), Value::String(v));
        }
    }
    if let Some(m) = i.metadata {
        cmd.extend(["--metadata-json".into(), m.to_string()]);
        payload.insert("metadata".into(), m);
    }
    RuntimeAdoptionRecordPlan {
        writes: false,
        record_command: cmd,
        record_payload: Value::Object(payload),
    }
}

pub fn capture_runtime_adoption_record_input(
    i: RuntimeAdoptionCaptureInput,
) -> Result<RuntimeAdoptionRecordPlanInput, String> {
    let (track, feature) = match i.surface.trim() {
        "card-context" | "card_context" => ("card_context", "include_cards"),
        "card-embedding" | "card_embedding" => ("card_embedding", "card_statement_recall"),
        "research-adapter" | "research_adapter" => ("research_adapter", "research_ingest_plan"),
        "evaluator" => ("evaluator", "advisory_gate"),
        "runtime-context" | "runtime_context" => ("runtime_adoption", "context_pack"),
        "skill-selection" | "skill_selection" => ("runtime_adoption", "skill_selection"),
        other => return Err(format!("unsupported adoption capture surface: {other}")),
    };
    let out = i.outcome.trim();
    let signal = RuntimeAdoptionSignal::parse(out)
        .ok_or_else(|| format!("unsupported adoption capture outcome: {out}"))?
        .as_str()
        .into();
    Ok(RuntimeAdoptionRecordPlanInput {
        id: i.id,
        track: track.into(),
        signal,
        feature: feature.into(),
        query: i.query,
        context_hash: i.context_hash,
        card_id: i.card_id,
        evaluator_id: i.evaluator_id,
        research_report_id: i.research_report_id,
        note: i.note,
        metadata: i.metadata,
    })
}

pub fn prepare_runtime_adoption_capture(
    surface: String,
    outcome: String,
    execute: bool,
    input: RuntimeAdoptionRecordPlanInput,
) -> RuntimeAdoptionCaptureReport {
    let record_quality = check_runtime_adoption_record(&input);
    let record_plan = prepare_runtime_adoption_record(input);
    RuntimeAdoptionCaptureReport {
        writes: false,
        execute,
        surface,
        outcome,
        record_plan,
        record_quality,
        record_checked: None,
    }
}

pub fn evaluator_advice(input: EvaluatorAdviceInput) -> Result<Value, String> {
    let req = |k: &str, v: &str| match v.trim() {
        "" => Err(format!("{k} is required")),
        t => Ok(t.to_string()),
    };
    let (evaluator_id, subject_kind, subject_id, proposed_action) = (
        req("evaluator-id", &input.evaluator_id)?,
        req("subject-kind", &input.subject_kind)?,
        req("subject-id", &input.subject_id)?,
        req("proposed-action", &input.proposed_action)?,
    );
    let (evidence_refs, counterexample_refs, risk_notes) = (
        trim_non_empty(&input.evidence_refs),
        trim_non_empty(&input.counterexample_refs),
        trim_non_empty(&input.risk_notes),
    );
    let requires_human_review = subject_kind == "dao_tian" && proposed_action.contains("canonical");
    let mut reasons = vec![
        "evaluator output is advisory-only and has no lifecycle authority",
        "deterministic promotion gates remain required before lifecycle changes",
    ];
    if requires_human_review {
        reasons.push("dao_tian canonicalization requires human review");
    }
    let (recommendation, extra) = match (
        !counterexample_refs.is_empty() || !risk_notes.is_empty(),
        evidence_refs.is_empty(),
        requires_human_review,
    ) {
        (true, _, _) => (
            "do_not_promote",
            Some("counterexample refs or risk notes block supportive recommendation"),
        ),
        (_, true, _) => (
            "needs_evidence",
            Some("supporting evidence refs are required before promotion advice"),
        ),
        (_, _, true) => ("requires_human_review", None),
        _ => (
            "advisory_support",
            Some("supporting evidence refs are present and no risk blockers were supplied"),
        ),
    };
    reasons.extend(extra);
    let meta = json!({
        "subject_kind": subject_kind, "subject_id": subject_id,
        "proposed_action": proposed_action, "recommendation": recommendation,
    });
    let adoption_capture = prepare_runtime_adoption_record(RuntimeAdoptionRecordPlanInput {
        track: "evaluator".into(),
        signal: "used".into(),
        feature: "advisory_gate".into(),
        query: Some(format!("{subject_kind}:{subject_id} {proposed_action}")),
        evaluator_id: Some(evaluator_id.clone()),
        note: input.note,
        metadata: Some(meta),
        ..Default::default()
    });
    Ok(json!({
        "writes": false, "evaluator_id": evaluator_id, "subject_kind": subject_kind,
        "subject_id": subject_id, "proposed_action": proposed_action,
        "recommendation": recommendation, "lifecycle_authority": false,
        "deterministic_gate_required": true, "requires_human_review": requires_human_review,
        "evidence_refs": evidence_refs, "counterexample_refs": counterexample_refs,
        "risk_notes": risk_notes, "reasons": reasons, "adoption_capture": adoption_capture,
    }))
}

pub fn card_context_default_proposal(
    events: &[RuntimeAdoptionEvent],
    rollback_criteria: Vec<String>,
) -> CardContextDefaultProposalReport {
    let readiness = card_context_default_readiness(events);
    let rollback_criteria = trim_non_empty(&rollback_criteria);
    let proposal_ready = readiness.ready && !rollback_criteria.is_empty();
    let mut reasons = vec![
        if readiness.ready {
            "card context default readiness threshold satisfied"
        } else {
            "card context default readiness threshold not satisfied"
        }
        .into(),
        if rollback_criteria.is_empty() {
            "rollback criteria are required before default-on proposal"
        } else {
            "explicit rollback criteria are present"
        }
        .into(),
    ];
    if proposal_ready {
        reasons.push("proposal is eligible for a future default-on spec".into());
    }
    CardContextDefaultProposalReport {
        writes: false,
        candidate: "card-context".into(),
        proposal_ready,
        decision: pick(
            proposal_ready,
            "eligible_for_default_on_spec",
            "keep_opt_in",
        ),
        readiness,
        rollback_criteria,
        reasons,
    }
}

pub fn card_context_rollback_control(
    events: &[RuntimeAdoptionEvent],
    include_cards_default: bool,
    execute: bool,
) -> CardContextRollbackControlReport {
    let review = card_context_review(events, Some("rollback"));
    let rollback_required = review.stats.rollbacks > 0;
    let applied = execute && rollback_required && include_cards_default;
    let r2 = if !execute {
        "execute=false leaves config unchanged"
    } else if applied {
        "card context default disabled by rollback control"
    } else if !include_cards_default {
        "card context default already disabled"
    } else {
        "rollback not required; config unchanged"
    };
    let r1 = pick(
        rollback_required,
        "rollback evidence exists for card_context/include_cards",
        "no rollback evidence exists for card_context/include_cards",
    );
    CardContextRollbackControlReport {
        writes: applied,
        candidate: "card-context".into(),
        execute,
        rollback_required,
        applied,
        include_cards_default_before: include_cards_default,
        include_cards_default_after: include_cards_default && !applied,
        review,
        reasons: vec![r1, r2.into()],
    }
}

pub fn check_runtime_adoption_record(
    i: &RuntimeAdoptionRecordPlanInput,
) -> RuntimeAdoptionRecordQualityReport {
    let blank = |v: &Option<String>| v.as_deref().is_none_or(|s| s.trim().is_empty());
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    if i.feature.trim().is_empty() {
        errors.push("feature must not be empty".into());
    }
    let concrete = matches!(
        i.signal.as_str(),
        "accepted" | "rejected" | "miss" | "rollback" | "contradiction"
    );
    if concrete && blank(&i.query) && blank(&i.note) {
        warnings
            .push("missing concrete outcome context: provide note or query for this signal".into());
    }
    let missing_ref = match i.track.as_str() {
        "card_context" | "card_embedding" if blank(&i.card_id) => Some("card_id for card-related"),
        "evaluator" if blank(&i.evaluator_id) => Some("evaluator_id for evaluator"),
        "research_adapter" if blank(&i.research_report_id) => {
            Some("research_report_id for research adapter")
        }
        _ => None,
    };
    if let Some(m) = missing_ref {
        warnings.push(format!("missing {m} adoption evidence"));
    }
    let quality = if !errors.is_empty() {
        "invalid"
    } else if !warnings.is_empty() {
        "warning"
    } else {
        "ready"
    };
    RuntimeAdoptionRecordQualityReport {
        writes: false,
        valid: errors.is_empty(),
        quality: quality.into(),
        errors,
        warnings,
    }
}

pub fn should_write_checked_record(
    q: &RuntimeAdoptionRecordQualityReport,
    allow_warnings: bool,
) -> bool {
    q.valid && (q.quality == "ready" || (allow_warnings && q.quality == "warning"))
}

pub fn review_runtime_adoption_events(
    events: &[RuntimeAdoptionEvent],
    filters: RuntimeAdoptionReviewFilters,
) -> RuntimeAdoptionReviewReport {
    let mut stats = RuntimeAdoptionSignalCounts::default();
    let mut by_feature = BTreeMap::<String, RuntimeAdoptionSignalCounts>::new();
    for ev in events.iter().filter(|e| {
        filters
            .signal
            .as_deref()
            .is_none_or(|s| e.signal.as_str() == s)
    }) {
        stats.record(&ev.signal);
        by_feature
            .entry(ev.feature.clone())
            .or_default()
            .record(&ev.signal);
    }
    let features = by_feature
        .into_iter()
        .map(|(feature, stats)| RuntimeAdoptionFeatureReview { feature, stats })
        .collect();
    let neg = stats.rejected + stats.misses + stats.contradictions;
    let (conclusion, reason) = if stats.total == 0 {
        (
            "no_evidence",
            "no runtime adoption events match the requested filters",
        )
    } else if stats.rollbacks > 0 {
        (
            "rollback_risk",
            "rollback evidence exists for this adoption surface",
        )
    } else if stats.accepted > 0 && stats.accepted >= neg {
        (
            "positive",
            "accepted evidence is at least as strong as negative evidence",
        )
    } else {
        ("mixed", "evidence is present but not clearly positive")
    };
    RuntimeAdoptionReviewReport {
        writes: false,
        filters,
        total: stats.total,
        stats,
        features,
        conclusion: conclusion.into(),
        reasons: vec![reason.into()],
    }
}

impl RuntimeAdoptionSignalCounts {
    pub(crate) fn record(&mut self, signal: &RuntimeAdoptionSignal) {
        self.total += 1;
        match signal {
            RuntimeAdoptionSignal::Used => self.used += 1,
            RuntimeAdoptionSignal::Accepted => self.accepted += 1,
            RuntimeAdoptionSignal::Rejected => self.rejected += 1,
            RuntimeAdoptionSignal::Miss => self.misses += 1,
            RuntimeAdoptionSignal::Rollback => self.rollbacks += 1,
            RuntimeAdoptionSignal::Contradiction => self.contradictions += 1,
            RuntimeAdoptionSignal::Neutral => self.neutral += 1,
        }
    }

    pub fn from_events<'a>(events: impl IntoIterator<Item = &'a RuntimeAdoptionEvent>) -> Self {
        let mut s = Self::default();
        for ev in events {
            s.record(&ev.signal);
        }
        s
    }
}

pub fn card_context_default_readiness(events: &[RuntimeAdoptionEvent]) -> Phase3ReadinessReport {
    let review = card_context_review(events, None);
    let s = &review.stats;
    let mut reasons = Vec::new();
    for (bad, msg) in [
        (
            s.accepted < 3,
            "insufficient accepted evidence for include_cards default",
        ),
        (
            s.rollbacks > 0,
            "rollback evidence blocks card context default readiness",
        ),
        (
            s.contradictions > 0,
            "contradiction evidence requires review before defaulting",
        ),
        (
            s.accepted < s.rejected + s.misses,
            "negative evidence outweighs accepted evidence",
        ),
    ] {
        if bad {
            reasons.push(msg.into());
        }
    }
    let ready = reasons.is_empty();
    if ready {
        reasons.push("card context default readiness threshold satisfied".into());
    }
    Phase3ReadinessReport {
        writes: false,
        candidate: "card-context-default".into(),
        ready,
        decision: pick(ready, "eligible_for_future_default_spec", "keep_opt_in"),
        required_track: "card_context".into(),
        required_feature: "include_cards".into(),
        review,
        reasons,
    }
}

pub fn build_research_ingest_plan_from_value(value: &Value) -> ResearchIngestPlanReport {
    let mut errors = Vec::new();
    let mut req_str = |k: &str| {
        extract_first_str(value, &[k])
            .map(str::to_string)
            .unwrap_or_else(|| {
                errors.push(format!("{k} is required"));
                String::new()
            })
    };
    let (report_id, title) = (req_str("report_id"), req_str("title"));
    let arr = |k: &str| {
        value
            .get(k)
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    let (sources, findings, candidates) =
        (arr("sources"), arr("findings"), arr("candidate_insights"));
    for (name, items) in [("sources", sources), ("findings", findings)] {
        if items.is_empty() {
            errors.push(format!("{name} must contain at least one item"));
        }
    }
    let sources_json = value
        .get("sources")
        .and_then(|v| serde_json::to_string_pretty(v).ok())
        .unwrap_or_else(|| "[]".into());
    let parts = evidence_identity_parts(
        "research",
        &AnchorKind::Repo,
        anchor::LEGACY_REPO_ANCHOR_ID,
        None,
        &Provenance::Research,
    );
    let evidence_drawers: Vec<_> = findings
        .iter()
        .enumerate()
        .map(|(idx, f)| {
            let summary = extract_first_str(f, &["summary", "statement", "content", "text"])
                .map(str::to_string)
                .unwrap_or_else(|| serde_json::to_string(f).unwrap_or_else(|_| f.to_string()));
            let raw = serde_json::to_string_pretty(f).unwrap_or_else(|_| f.to_string());
            let content = format!(
                "# Research finding: {title}\n\nreport_id: {report_id}\nfinding_index: {idx}\n\nsummary: {summary}\n\nsources:\n```json\n{sources_json}\n```\n\nraw_finding:\n```json\n{raw}\n```\n"
            );
            let drawer_id = build_bootstrap_drawer_id_from_parts("mempal", Some("research"), &content, parts);
            ResearchEvidenceDrawerPlan {
                drawer_id,
                finding_index: idx,
                source_file: format!("research://{report_id}#finding-{idx}"),
                created: false,
                skipped: false,
                content,
            }
        })
        .collect();
    let refs: Vec<_> = evidence_drawers
        .iter()
        .map(|p| p.drawer_id.clone())
        .collect();
    let candidate_insights = candidates
        .iter()
        .filter_map(|c| extract_first_str(c, &["statement", "summary", "content", "text"]))
        .map(|stmt| {
            let mut cmd = csv("mempal,knowledge,distill,--tier,qi,--statement");
            cmd.extend([stmt, "--content", stmt, "--field", "research"].map(str::to_string));
            for r in &refs {
                cmd.extend(["--supporting-ref".into(), r.clone()]);
            }
            ResearchCandidateInsightPlan {
                statement: stmt.into(),
                supporting_refs: refs.clone(),
                suggested_command: cmd,
            }
        })
        .collect();
    ResearchIngestPlanReport {
        valid: errors.is_empty(),
        writes: false,
        report_id,
        title,
        source_count: sources.len(),
        finding_count: findings.len(),
        candidate_insight_count: candidates.len(),
        planned_evidence_count: evidence_drawers.len(),
        created_count: 0,
        skipped_count: 0,
        errors,
        evidence_drawers,
        candidate_insights,
    }
}

fn extract_first_str<'a>(value: &'a Value, fields: &[&str]) -> Option<&'a str> {
    let non_empty = |v: &'a Value| v.as_str().map(str::trim).filter(|s| !s.is_empty());
    non_empty(value).or_else(|| {
        fields
            .iter()
            .find_map(|f| value.get(*f).and_then(non_empty))
    })
}
