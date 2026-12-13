use std::collections::BTreeMap;

use serde::Serialize;

use crate::core::{
    phase3::RuntimeAdoptionSignalCounts, slugs::adoption_track_slug, types::RuntimeAdoptionEvent,
};

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeAdoptionAnalyticsReport {
    pub writes: bool,
    pub total_events: usize,
    pub groups: Vec<RuntimeAdoptionAnalyticsGroup>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeAdoptionAnalyticsGroup {
    pub track: String,
    pub feature: String,
    pub total: usize,
    pub used: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub misses: usize,
    pub rollbacks: usize,
    pub contradictions: usize,
    pub neutral: usize,
    pub recommendation: String,
}

pub fn build_runtime_adoption_analytics(
    events: &[RuntimeAdoptionEvent],
) -> RuntimeAdoptionAnalyticsReport {
    let mut by_key = BTreeMap::<(&'static str, &str), Vec<&RuntimeAdoptionEvent>>::new();
    for event in events {
        by_key
            .entry((adoption_track_slug(&event.track), event.feature.as_str()))
            .or_default()
            .push(event);
    }
    let groups = by_key
        .into_iter()
        .map(|((track, feature), group_events)| {
            let c = RuntimeAdoptionSignalCounts::from_events(group_events);
            let recommendation = if c.rollbacks > 0 || c.contradictions > 0 {
                "review_before_default_change"
            } else if c.misses > c.accepted {
                "investigate_misses"
            } else if c.rejected > c.accepted {
                "observe_or_rollback"
            } else if c.accepted >= 3 && c.rejected <= c.accepted {
                "candidate_for_workflow_hardening"
            } else {
                "observe_more_evidence"
            };
            RuntimeAdoptionAnalyticsGroup {
                track: track.into(),
                feature: feature.into(),
                total: c.total,
                used: c.used,
                accepted: c.accepted,
                rejected: c.rejected,
                misses: c.misses,
                rollbacks: c.rollbacks,
                contradictions: c.contradictions,
                neutral: c.neutral,
                recommendation: recommendation.into(),
            }
        })
        .collect();
    RuntimeAdoptionAnalyticsReport {
        writes: false,
        total_events: events.len(),
        groups,
    }
}
