use std::collections::BTreeMap;

use serde::Serialize;

use crate::core::{phase3::RuntimeAdoptionSignalCounts, types::RuntimeAdoptionEvent};
use crate::dto;

dto! {
    #[derive(Serialize)]
    struct RuntimeAdoptionAnalyticsReport {
        writes: bool, total_events: usize, groups: Vec<RuntimeAdoptionAnalyticsGroup>,
    }
    #[derive(Serialize)]
    struct RuntimeAdoptionAnalyticsGroup {
        track: String, feature: String,
        #[serde(flatten)] counts: RuntimeAdoptionSignalCounts,
        recommendation: String,
    }
}

pub fn build_runtime_adoption_analytics(
    events: &[RuntimeAdoptionEvent],
) -> RuntimeAdoptionAnalyticsReport {
    let mut by_key = BTreeMap::<(&'static str, &str), RuntimeAdoptionSignalCounts>::new();
    for ev in events {
        by_key
            .entry((ev.track.as_str(), ev.feature.as_str()))
            .or_default()
            .record(&ev.signal);
    }
    let groups = by_key
        .into_iter()
        .map(|((track, feature), counts)| {
            let recommendation = if counts.rollbacks > 0 || counts.contradictions > 0 {
                "review_before_default_change"
            } else if counts.misses > counts.accepted {
                "investigate_misses"
            } else if counts.rejected > counts.accepted {
                "observe_or_rollback"
            } else if counts.accepted >= 3 && counts.rejected <= counts.accepted {
                "candidate_for_workflow_hardening"
            } else {
                "observe_more_evidence"
            };
            RuntimeAdoptionAnalyticsGroup {
                track: track.into(),
                feature: feature.into(),
                counts,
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
