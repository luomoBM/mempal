use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{
    anchor,
    slugs::adoption_signal_slug,
    types::{AnchorKind, Provenance, RuntimeAdoptionEvent, RuntimeAdoptionSignal},
    utils::{build_bootstrap_drawer_id_from_parts, evidence_identity_parts},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeAdoptionGuidance {
    pub version: u32,
    pub recording_rule: String,
    pub required_fields: Vec<String>,
    pub optional_fields: Vec<String>,
    pub signals: Vec<RuntimeAdoptionSignalGuidance>,
    pub tracks: Vec<RuntimeAdoptionTrackGuidance>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeAdoptionSignalGuidance {
    pub signal: String,
    pub when: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeAdoptionTrackGuidance {
    pub track: String,
    pub when: String,
    pub feature_examples: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeAdoptionInstrumentationPolicy {
    pub version: u32,
    pub writes: bool,
    pub default_mode: String,
    pub allowed_modes: Vec<RuntimeAdoptionInstrumentationMode>,
    pub forbidden_modes: Vec<String>,
    pub requirements: Vec<String>,
    pub rollback_requirements: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeAdoptionInstrumentationMode {
    pub mode: String,
    pub description: String,
    pub requires_execute: bool,
    pub requires_checked_capture: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuntimeAdoptionRecordPlan {
    pub writes: bool,
    pub record_command: Vec<String>,
    pub record_payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeAdoptionRecordQualityReport {
    pub writes: bool,
    pub valid: bool,
    pub quality: String,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuntimeAdoptionCheckedRecordReport {
    pub writes: bool,
    pub blocked: bool,
    pub record_quality: RuntimeAdoptionRecordQualityReport,
    pub event: Option<RuntimeAdoptionEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuntimeAdoptionCaptureReport {
    pub writes: bool,
    pub execute: bool,
    pub surface: String,
    pub outcome: String,
    pub record_plan: RuntimeAdoptionRecordPlan,
    pub record_quality: RuntimeAdoptionRecordQualityReport,
    pub record_checked: Option<RuntimeAdoptionCheckedRecordReport>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatorAdviceInput {
    pub evaluator_id: String,
    pub subject_kind: String,
    pub subject_id: String,
    pub proposed_action: String,
    pub evidence_refs: Vec<String>,
    pub counterexample_refs: Vec<String>,
    pub risk_notes: Vec<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvaluatorAdviceReport {
    pub writes: bool,
    pub evaluator_id: String,
    pub subject_kind: String,
    pub subject_id: String,
    pub proposed_action: String,
    pub recommendation: String,
    pub lifecycle_authority: bool,
    pub deterministic_gate_required: bool,
    pub requires_human_review: bool,
    pub evidence_refs: Vec<String>,
    pub counterexample_refs: Vec<String>,
    pub risk_notes: Vec<String>,
    pub reasons: Vec<String>,
    pub adoption_capture: RuntimeAdoptionRecordPlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CardContextDefaultProposalReport {
    pub writes: bool,
    pub candidate: String,
    pub proposal_ready: bool,
    pub decision: String,
    pub readiness: Phase3ReadinessReport,
    pub rollback_criteria: Vec<String>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CardContextRollbackControlReport {
    pub writes: bool,
    pub candidate: String,
    pub execute: bool,
    pub rollback_required: bool,
    pub applied: bool,
    pub include_cards_default_before: bool,
    pub include_cards_default_after: bool,
    pub review: RuntimeAdoptionReviewReport,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeAdoptionReviewFilters {
    pub track: Option<String>,
    pub feature: Option<String>,
    pub signal: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct RuntimeAdoptionSignalCounts {
    pub total: usize,
    pub used: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub misses: usize,
    pub rollbacks: usize,
    pub contradictions: usize,
    pub neutral: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeAdoptionFeatureReview {
    pub feature: String,
    pub stats: RuntimeAdoptionSignalCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeAdoptionReviewReport {
    pub writes: bool,
    pub filters: RuntimeAdoptionReviewFilters,
    pub total: usize,
    pub stats: RuntimeAdoptionSignalCounts,
    pub features: Vec<RuntimeAdoptionFeatureReview>,
    pub conclusion: String,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Phase3ReadinessReport {
    pub writes: bool,
    pub candidate: String,
    pub ready: bool,
    pub decision: String,
    pub required_track: String,
    pub required_feature: String,
    pub review: RuntimeAdoptionReviewReport,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResearchEvidenceDrawerPlan {
    pub drawer_id: String,
    pub finding_index: usize,
    pub source_file: String,
    pub created: bool,
    pub skipped: bool,
    #[serde(skip)]
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResearchCandidateInsightPlan {
    pub statement: String,
    pub supporting_refs: Vec<String>,
    pub suggested_command: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResearchIngestPlanReport {
    pub valid: bool,
    pub writes: bool,
    pub report_id: String,
    pub title: String,
    pub source_count: usize,
    pub finding_count: usize,
    pub candidate_insight_count: usize,
    pub planned_evidence_count: usize,
    pub created_count: usize,
    pub skipped_count: usize,
    pub errors: Vec<String>,
    pub evidence_drawers: Vec<ResearchEvidenceDrawerPlan>,
    pub candidate_insights: Vec<ResearchCandidateInsightPlan>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuntimeAdoptionRecordPlanInput {
    pub id: Option<String>,
    pub track: String,
    pub signal: String,
    pub feature: String,
    pub query: Option<String>,
    pub context_hash: Option<String>,
    pub card_id: Option<String>,
    pub evaluator_id: Option<String>,
    pub research_report_id: Option<String>,
    pub note: Option<String>,
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeAdoptionCaptureInput {
    pub id: Option<String>,
    pub surface: String,
    pub outcome: String,
    pub query: Option<String>,
    pub context_hash: Option<String>,
    pub card_id: Option<String>,
    pub evaluator_id: Option<String>,
    pub research_report_id: Option<String>,
    pub note: Option<String>,
    pub metadata: Option<Value>,
}

fn csv(s: &str) -> Vec<String> {
    s.split(',').map(str::to_string).collect()
}
fn lines(s: &str) -> Vec<String> {
    s.split('\n').map(str::to_string).collect()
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

pub fn runtime_adoption_guidance() -> RuntimeAdoptionGuidance {
    let signals = "\
used|record when guidance was actually consumed during a task
accepted|record when the consumed guidance materially helped the outcome
rejected|record when guidance was considered and intentionally not followed
miss|record when useful guidance should have appeared but did not
rollback|record when behavior was reverted because guidance degraded the outcome
contradiction|record when guidance conflicted with stronger evidence or instructions
neutral|record when guidance was consumed but had no clear outcome impact"
        .lines()
        .filter_map(|l| l.split_once('|'))
        .map(|(s, w)| RuntimeAdoptionSignalGuidance {
            signal: s.into(),
            when: w.into(),
        })
        .collect();
    let tracks = "\
runtime_adoption|general agent-runtime behavior evidence|context_pack,skill_selection
card_context|card-aware context affected or should have affected behavior|include_cards
card_embedding|linked-evidence card retrieval missed statement-level matches|card_statement_recall
evaluator|evaluator advice affected or should have affected a lifecycle decision|advisory_gate
research_adapter|external research report validation or ingestion planning affected behavior|research_validate_plan,research_ingest_plan"
        .lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '|');
            Some(RuntimeAdoptionTrackGuidance { track: p.next()?.into(), when: p.next()?.into(), feature_examples: csv(p.next()?) })
        })
        .collect();
    RuntimeAdoptionGuidance {
        version: 1,
        recording_rule: "record only concrete runtime outcomes, not speculation".into(),
        required_fields: csv("track,signal,feature"),
        optional_fields: csv(
            "query,context_hash,card_id,evaluator_id,research_report_id,note,metadata",
        ),
        signals,
        tracks,
    }
}

pub fn runtime_adoption_instrumentation_policy() -> RuntimeAdoptionInstrumentationPolicy {
    let mode = |m: &str, d: &str, ex: bool| RuntimeAdoptionInstrumentationMode {
        mode: m.into(),
        description: d.into(),
        requires_execute: ex,
        requires_checked_capture: true,
    };
    RuntimeAdoptionInstrumentationPolicy {
        version: 1,
        writes: false,
        default_mode: "manual_only".into(),
        allowed_modes: vec![
            mode(
                "manual_only",
                "agents explicitly call guidance, capture, or record_checked after observing a concrete runtime outcome",
                false,
            ),
            mode(
                "opt_in_wrapper",
                "a user-enabled wrapper may prepare capture inputs around a tool call, but writes still require execute=true and checked capture quality gates",
                true,
            ),
        ],
        forbidden_modes: csv("implicit_background_capture,silent_event_append,quality_gate_bypass"),
        requirements: lines(
            "live instrumentation is opt-in; users must have an opt-out before any capture is written\n\
             wrappers must preserve source surface, outcome, query/context identifiers, and relevant metadata\n\
             writes must go through existing capture or record_checked quality gates",
        ),
        rollback_requirements: lines(
            "rollback criteria must be recorded before any future default-on instrumentation proposal\n\
             rollback signals must be captured when instrumentation degrades task behavior or creates noisy evidence",
        ),
    }
}

pub fn prepare_runtime_adoption_record(
    i: RuntimeAdoptionRecordPlanInput,
) -> RuntimeAdoptionRecordPlan {
    let mut cmd = csv("mempal,phase3,adoption,record");
    let mut payload = Map::from_iter([("action".into(), json!("record"))]);
    for (flag, key, val) in [
        ("--track", "track", Some(i.track)),
        ("--signal", "signal", Some(i.signal)),
        ("--feature", "feature", Some(i.feature)),
        ("--query", "query", i.query),
        ("--context-hash", "context_hash", i.context_hash),
        ("--card-id", "card_id", i.card_id),
        ("--evaluator-id", "evaluator_id", i.evaluator_id),
        (
            "--research-report-id",
            "research_report_id",
            i.research_report_id,
        ),
        ("--note", "note", i.note),
        ("--id", "id", i.id),
    ] {
        if let Some(v) = val {
            cmd.extend([flag.into(), v.clone()]);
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
    let signal = match i.outcome.trim() {
        s @ ("used" | "accepted" | "rejected" | "miss" | "rollback" | "contradiction"
        | "neutral") => s.into(),
        other => return Err(format!("unsupported adoption capture outcome: {other}")),
    };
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

pub fn evaluator_advice(input: EvaluatorAdviceInput) -> Result<EvaluatorAdviceReport, String> {
    let req = |k: &str, v: &str| {
        let t = v.trim();
        (!t.is_empty())
            .then(|| t.to_string())
            .ok_or_else(|| format!("{k} is required"))
    };
    let evaluator_id = req("evaluator-id", &input.evaluator_id)?;
    let subject_kind = req("subject-kind", &input.subject_kind)?;
    let subject_id = req("subject-id", &input.subject_id)?;
    let proposed_action = req("proposed-action", &input.proposed_action)?;
    let evidence_refs = normalize_non_empty(input.evidence_refs);
    let counterexample_refs = normalize_non_empty(input.counterexample_refs);
    let risk_notes = normalize_non_empty(input.risk_notes);
    let requires_human_review = subject_kind == "dao_tian" && proposed_action.contains("canonical");
    let mut reasons = lines(
        "evaluator output is advisory-only and has no lifecycle authority\n\
         deterministic promotion gates remain required before lifecycle changes",
    );
    if requires_human_review {
        reasons.push("dao_tian canonicalization requires human review".into());
    }
    let (rec, extra) = if !counterexample_refs.is_empty() || !risk_notes.is_empty() {
        (
            "do_not_promote",
            Some("counterexample refs or risk notes block supportive recommendation"),
        )
    } else if evidence_refs.is_empty() {
        (
            "needs_evidence",
            Some("supporting evidence refs are required before promotion advice"),
        )
    } else if requires_human_review {
        ("requires_human_review", None)
    } else {
        (
            "advisory_support",
            Some("supporting evidence refs are present and no risk blockers were supplied"),
        )
    };
    if let Some(r) = extra {
        reasons.push(r.into());
    }
    let recommendation = rec.to_string();
    let meta = json!({ "subject_kind": subject_kind, "subject_id": subject_id, "proposed_action": proposed_action, "recommendation": recommendation });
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
    Ok(EvaluatorAdviceReport {
        writes: false,
        evaluator_id,
        subject_kind,
        subject_id,
        proposed_action,
        recommendation,
        lifecycle_authority: false,
        deterministic_gate_required: true,
        requires_human_review,
        evidence_refs,
        counterexample_refs,
        risk_notes,
        reasons,
        adoption_capture,
    })
}

pub fn card_context_default_proposal(
    events: &[RuntimeAdoptionEvent],
    rollback_criteria: Vec<String>,
) -> CardContextDefaultProposalReport {
    let readiness = card_context_default_readiness(events);
    let rollback_criteria = normalize_non_empty(rollback_criteria);
    let proposal_ready = readiness.ready && !rollback_criteria.is_empty();
    let mut reasons = vec![
        pick(
            readiness.ready,
            "card context default readiness threshold satisfied",
            "card context default readiness threshold not satisfied",
        ),
        pick(
            rollback_criteria.is_empty(),
            "rollback criteria are required before default-on proposal",
            "explicit rollback criteria are present",
        ),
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
    CardContextRollbackControlReport {
        writes: applied,
        candidate: "card-context".into(),
        execute,
        rollback_required,
        applied,
        include_cards_default_before: include_cards_default,
        include_cards_default_after: include_cards_default && !applied,
        review,
        reasons: vec![
            pick(
                rollback_required,
                "rollback evidence exists for card_context/include_cards",
                "no rollback evidence exists for card_context/include_cards",
            ),
            r2.into(),
        ],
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
    if matches!(
        i.signal.as_str(),
        "accepted" | "rejected" | "miss" | "rollback" | "contradiction"
    ) && blank(&i.query)
        && blank(&i.note)
    {
        warnings
            .push("missing concrete outcome context: provide note or query for this signal".into());
    }
    match i.track.as_str() {
        "card_context" | "card_embedding" if blank(&i.card_id) => {
            warnings.push("missing card_id for card-related adoption evidence".into())
        }
        "evaluator" if blank(&i.evaluator_id) => {
            warnings.push("missing evaluator_id for evaluator adoption evidence".into())
        }
        "research_adapter" if blank(&i.research_report_id) => warnings
            .push("missing research_report_id for research adapter adoption evidence".into()),
        _ => {}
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
    let filtered: Vec<&RuntimeAdoptionEvent> = events
        .iter()
        .filter(|e| {
            filters
                .signal
                .as_deref()
                .is_none_or(|sig| adoption_signal_slug(&e.signal) == sig)
        })
        .collect();
    let stats = RuntimeAdoptionSignalCounts::from_events(filtered.iter().copied());
    let mut by_feature = BTreeMap::<String, Vec<&RuntimeAdoptionEvent>>::new();
    for ev in filtered {
        by_feature.entry(ev.feature.clone()).or_default().push(ev);
    }
    let features = by_feature
        .into_iter()
        .map(|(feature, evs)| RuntimeAdoptionFeatureReview {
            feature,
            stats: RuntimeAdoptionSignalCounts::from_events(evs),
        })
        .collect();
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
    } else if stats.accepted > 0
        && stats.accepted >= stats.rejected + stats.misses + stats.contradictions
    {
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
    pub fn from_events<'a>(events: impl IntoIterator<Item = &'a RuntimeAdoptionEvent>) -> Self {
        let mut s = Self::default();
        for ev in events {
            s.total += 1;
            match ev.signal {
                RuntimeAdoptionSignal::Used => s.used += 1,
                RuntimeAdoptionSignal::Accepted => s.accepted += 1,
                RuntimeAdoptionSignal::Rejected => s.rejected += 1,
                RuntimeAdoptionSignal::Miss => s.misses += 1,
                RuntimeAdoptionSignal::Rollback => s.rollbacks += 1,
                RuntimeAdoptionSignal::Contradiction => s.contradictions += 1,
                RuntimeAdoptionSignal::Neutral => s.neutral += 1,
            }
        }
        s
    }
}

pub fn card_context_default_readiness(events: &[RuntimeAdoptionEvent]) -> Phase3ReadinessReport {
    let review = card_context_review(events, None);
    let s = &review.stats;
    let mut reasons: Vec<String> = [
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
    ]
    .into_iter()
    .filter(|(bad, _)| *bad)
    .map(|(_, msg)| msg.into())
    .collect();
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
        value
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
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
            .map(Vec::as_slice)
            .unwrap_or(&[])
    };
    let (sources, findings, candidates) =
        (arr("sources"), arr("findings"), arr("candidate_insights"));
    if sources.is_empty() {
        errors.push("sources must contain at least one item".into());
    }
    if findings.is_empty() {
        errors.push("findings must contain at least one item".into());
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
            ResearchEvidenceDrawerPlan { drawer_id, finding_index: idx, source_file: format!("research://{report_id}#finding-{idx}"), created: false, skipped: false, content }
        })
        .collect();

    let supporting_refs: Vec<String> = evidence_drawers
        .iter()
        .map(|p| p.drawer_id.clone())
        .collect();
    let candidate_insights = candidates
        .iter()
        .filter_map(|c| extract_first_str(c, &["statement", "summary", "content", "text"]))
        .map(|stmt| {
            let mut cmd = csv("mempal,knowledge,distill,--tier,qi,--statement");
            cmd.extend([
                stmt.into(),
                "--content".into(),
                stmt.into(),
                "--field".into(),
                "research".into(),
            ]);
            for r in &supporting_refs {
                cmd.extend(["--supporting-ref".into(), r.clone()]);
            }
            ResearchCandidateInsightPlan {
                statement: stmt.into(),
                supporting_refs: supporting_refs.clone(),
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

fn normalize_non_empty(values: Vec<String>) -> Vec<String> {
    values
        .into_iter()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

fn extract_first_str<'a>(value: &'a Value, fields: &[&str]) -> Option<&'a str> {
    let non_empty = |v: &'a Value| v.as_str().map(str::trim).filter(|s| !s.is_empty());
    non_empty(value).or_else(|| {
        fields
            .iter()
            .find_map(|f| value.get(*f).and_then(non_empty))
    })
}
