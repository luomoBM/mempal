//! Delivery receipts for the P8 cowork pair-push channel (P116).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::inbox::{self, InboxError};
use super::peek::Tool;

pub const MAX_RECEIPT_EVENTS: usize = 400;
pub const EVENT_QUEUED: &str = "queued";
pub const EVENT_DRAINED: &str = "drained";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiptEvent {
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub from: String,
    pub to: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub injected_as: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_runtime: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DrainMeta {
    pub injected_as: String,
    pub hook_runtime: Option<String>,
    pub drained_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MessageReceiptState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub from: String,
    pub to: String,
    pub queued_at: Option<String>,
    pub drained_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub injected_as: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook_runtime: Option<String>,
    pub status: String,
}

pub fn receipts_path(home: &Path, cwd: &Path) -> Result<PathBuf, InboxError> {
    let enc = inbox::encode_project_identity(&inbox::project_identity(cwd))?;
    Ok(home
        .join("cowork-inbox/receipts")
        .join(format!("{enc}.jsonl")))
}

pub fn append_event(home: &Path, cwd: &Path, event: &ReceiptEvent) -> Result<(), InboxError> {
    let _guard = acquire_receipts_lock(home, cwd);
    append_event_assuming_locked(home, cwd, event)
}

pub(crate) fn acquire_receipts_lock(
    home: &Path,
    cwd: &Path,
) -> Option<crate::ingest::lock::IngestLock> {
    let key = format!(
        "receipts-{}",
        crate::ingest::lock::source_key(&receipts_path(home, cwd).ok()?)
    );
    crate::ingest::lock::acquire_source_lock(home, &key, std::time::Duration::from_secs(5)).ok()
}

pub(crate) fn append_event_assuming_locked(
    home: &Path,
    cwd: &Path,
    event: &ReceiptEvent,
) -> Result<(), InboxError> {
    let path = receipts_path(home, cwd)?;
    let mut events = load_events(home, cwd)?;
    events.push(event.clone());
    if events.len() > MAX_RECEIPT_EVENTS {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p)?;
        }
        let lines = events[events.len() - MAX_RECEIPT_EVENTS..]
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<Vec<_>, _>>()?;
        fs::write(&path, format!("{}\n", lines.join("\n")))?;
    } else {
        inbox::append_raw_line(&path, &serde_json::to_string(event)?)?;
    }
    Ok(())
}

pub fn load_events(home: &Path, cwd: &Path) -> Result<Vec<ReceiptEvent>, InboxError> {
    load_events_with_completeness(home, cwd).map(|(events, _)| events)
}

pub(crate) fn load_events_with_completeness(
    home: &Path,
    cwd: &Path,
) -> Result<(Vec<ReceiptEvent>, bool), InboxError> {
    Ok(inbox::read_jsonl_tolerant(&receipts_path(home, cwd)?)?)
}

fn mk_state(
    base: &ReceiptEvent,
    queued_at: Option<String>,
    drained: Option<&ReceiptEvent>,
    status: &str,
) -> MessageReceiptState {
    MessageReceiptState {
        message_id: base.message_id.clone(),
        from: base.from.clone(),
        to: base.to.clone(),
        queued_at,
        drained_at: drained.map(|e| e.at.clone()),
        injected_as: drained.and_then(|e| e.injected_as.clone()),
        hook_runtime: drained.and_then(|e| e.hook_runtime.clone()),
        status: status.into(),
    }
}

pub fn message_states(home: &Path, cwd: &Path) -> Result<Vec<MessageReceiptState>, InboxError> {
    let events = load_events(home, cwd)?;
    let mut in_flight: HashMap<String, Vec<(&'static str, String, String)>> = HashMap::new();
    for target in [Tool::Claude, Tool::Codex] {
        let (msgs, _) = inbox::read_jsonl_tolerant::<inbox::InboxMessage>(&inbox::inbox_path(
            home, target, cwd,
        )?)?;
        for m in msgs {
            if let Some(id) = m.message_id {
                in_flight
                    .entry(id)
                    .or_default()
                    .push((target.dir_name(), m.from, m.pushed_at));
            }
        }
    }
    let (mut queued, mut drained) = (HashMap::<_, Vec<_>>::new(), HashMap::<_, Vec<_>>::new());
    for ev in &events {
        match ev.event.as_str() {
            EVENT_QUEUED => queued.entry(ev.message_id.clone()).or_default().push(ev),
            EVENT_DRAINED => drained.entry(ev.message_id.clone()).or_default().push(ev),
            _ => {}
        }
    }
    let (mut states, mut leftover) = (Vec::new(), Vec::new());
    for (id, q_evs) in queued {
        let mut d_it = drained.remove(&id).unwrap_or_default().into_iter();
        let mut live = id
            .as_ref()
            .and_then(|k| in_flight.remove(k))
            .unwrap_or_default();
        for q in q_evs {
            let d = d_it.next();
            let status = if d.is_some() {
                "drained"
            } else if live.pop().is_some() {
                "pending"
            } else {
                "lost"
            };
            states.push(mk_state(q, Some(q.at.clone()), d, status));
        }
        states.extend(d_it.map(|d| mk_state(d, None, Some(d), "drained")));
        if let Some(id) = id {
            leftover.extend(live.into_iter().map(|e| (id.clone(), e)));
        }
    }
    for d_evs in drained.into_values() {
        states.extend(
            d_evs
                .into_iter()
                .map(|d| mk_state(d, None, Some(d), "drained")),
        );
    }
    let orphans = in_flight
        .into_iter()
        .flat_map(|(id, v)| v.into_iter().map(move |e| (id.clone(), e)));
    for (id, (to, from, at)) in orphans.chain(leftover) {
        states.push(MessageReceiptState {
            message_id: Some(id),
            from,
            to: to.into(),
            queued_at: Some(at),
            drained_at: None,
            injected_as: None,
            hook_runtime: None,
            status: "pending".into(),
        });
    }
    states.sort_by(|a, b| {
        b.queued_at.cmp(&a.queued_at).then_with(|| {
            (
                &a.message_id,
                &a.from,
                &a.to,
                &a.drained_at,
                &a.status,
                &a.injected_as,
                &a.hook_runtime,
            )
                .cmp(&(
                    &b.message_id,
                    &b.from,
                    &b.to,
                    &b.drained_at,
                    &b.status,
                    &b.injected_as,
                    &b.hook_runtime,
                ))
        })
    });
    Ok(states)
}

pub fn record_drained(
    home: &Path,
    target: Tool,
    cwd: &Path,
    messages: &[inbox::InboxMessage],
    meta: &DrainMeta,
) {
    for m in messages {
        let ev = ReceiptEvent {
            event: EVENT_DRAINED.into(),
            message_id: m.message_id.clone(),
            from: m.from.clone(),
            to: target.dir_name().into(),
            at: meta.drained_at.clone(),
            injected_as: Some(meta.injected_as.clone()),
            hook_runtime: meta.hook_runtime.clone(),
        };
        let _ = append_event(home, cwd, &ev);
    }
}

#[cfg(test)]
mod tests {
    use super::super::inbox::tests::TestEnv;
    use super::*;
    use Tool::{Claude, Codex};
    use std::collections::HashSet;
    use std::sync::Barrier;

    fn ts(n: u64) -> String {
        format!("2026-07-26T00:00:{n:02}Z")
    }
    fn append(env: &TestEnv, kind: &str, id: &str, at: String, inj: Option<&str>) {
        let e = ReceiptEvent {
            event: kind.into(),
            message_id: Some(id.into()),
            from: "claude".into(),
            to: "codex".into(),
            at,
            injected_as: inj.map(str::to_string),
            hook_runtime: None,
        };
        append_event(env.home.path(), &env.repo, &e).unwrap();
    }
    fn drain_rec(
        env: &TestEnv,
        t: Tool,
        as_: &str,
        rt: Option<&str>,
        at: &str,
    ) -> Vec<inbox::InboxMessage> {
        let msgs = env.drain(t);
        let meta = DrainMeta {
            injected_as: as_.into(),
            hook_runtime: rt.map(str::to_string),
            drained_at: at.into(),
        };
        record_drained(env.home.path(), t, &env.repo, &msgs, &meta);
        msgs
    }
    fn events(env: &TestEnv) -> Vec<ReceiptEvent> {
        load_events(env.home.path(), &env.repo).unwrap()
    }
    fn states(env: &TestEnv) -> Vec<MessageReceiptState> {
        message_states(env.home.path(), &env.repo).unwrap()
    }

    #[test]
    fn receipts_lifecycle_states_and_edge_cases() {
        let a = inbox::build_message_id("2026-07-26T00:00:00Z", "claude", "hello");
        assert_eq!(
            a,
            inbox::build_message_id("2026-07-26T00:00:00Z", "claude", "hello")
        );
        assert_ne!(
            a,
            inbox::build_message_id("2026-07-26T00:00:00Z", "claude", "other")
        );
        assert!(a.starts_with("msg_") && a.len() == 16);

        let env = TestEnv::new();
        let out = env.push_rec(Claude, Codex, "handoff body", &ts(0));
        let mid = Some(out.message_id.as_str());
        assert!(out.message_id.starts_with("msg_") && out.inbox_size_after > 0);
        let evs = events(&env);
        assert!(
            evs.len() == 1 && evs[0].event == EVENT_QUEUED && evs[0].message_id.as_deref() == mid
        );
        assert!(evs[0].from == "claude" && evs[0].to == "codex" && evs[0].at == ts(0));

        let msgs = drain_rec(
            &env,
            Codex,
            "codex-hook-json",
            Some("codex UserPromptSubmit"),
            &ts(5),
        );
        assert!(msgs.len() == 1 && msgs[0].message_id.as_deref() == mid);
        let dr: Vec<_> = events(&env)
            .into_iter()
            .filter(|e| e.event == EVENT_DRAINED)
            .collect();
        assert!(dr.len() == 1 && dr[0].message_id.as_deref() == mid && dr[0].at == ts(5));
        assert_eq!(dr[0].injected_as.as_deref(), Some("codex-hook-json"));
        assert_eq!(
            dr[0].hook_runtime.as_deref(),
            Some("codex UserPromptSubmit")
        );

        let leg = TestEnv::new();
        leg.write_inbox(Codex, "{\"pushed_at\":\"2026-07-01T00:00:00Z\",\"from\":\"claude\",\"content\":\"old style\"}\n");
        let lm = drain_rec(&leg, Codex, "plain", None, &ts(9));
        assert!(lm.len() == 1 && lm[0].content == "old style" && lm[0].message_id.is_none());
        let ld: Vec<_> = events(&leg)
            .into_iter()
            .filter(|e| e.event == EVENT_DRAINED)
            .collect();
        assert!(ld.len() == 1 && ld[0].message_id.is_none());

        let env = TestEnv::new();
        let pending = env.push_rec(Claude, Codex, "pending message", &ts(0));
        let drained = env.push_rec(Codex, Claude, "drained message", &ts(1));
        drain_rec(&env, Claude, "plain", None, &ts(2));
        let lost = env.push_rec(Claude, Codex, "lost message", &ts(3));
        fs::remove_file(env.path(Codex)).unwrap();
        let pending2 = env.push_rec(Claude, Codex, "pending message", &ts(4));
        let st = states(&env);
        let by = |id: &str| {
            st.iter()
                .find(|s| s.message_id.as_deref() == Some(id))
                .unwrap()
        };
        assert_eq!(by(&pending2.message_id).status, "pending");
        let d_st = by(&drained.message_id);
        assert!(d_st.status == "drained" && d_st.injected_as.as_deref() == Some("plain"));
        assert!(by(&lost.message_id).status == "lost" && by(&pending.message_id).status == "lost");
        let order: Vec<_> = st.iter().filter_map(|s| s.queued_at.clone()).collect();
        let mut sorted = order.clone();
        sorted.sort_by(|a, b| b.cmp(a));
        assert_eq!(order, sorted);

        let ord = TestEnv::new();
        for id in [
            "msg_h", "msg_c", "msg_f", "msg_a", "msg_g", "msg_d", "msg_b", "msg_e",
        ] {
            append(&ord, EVENT_QUEUED, id, ts(0), None);
        }
        let ids: Vec<_> = states(&ord)
            .into_iter()
            .map(|s| s.message_id.unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "msg_a", "msg_b", "msg_c", "msg_d", "msg_e", "msg_f", "msg_g", "msg_h"
            ]
        );

        let dup = TestEnv::new();
        let x = dup.push_rec(Claude, Codex, "same body", &ts(0));
        let y = dup.push_rec(Claude, Codex, "same body", &ts(0));
        assert_ne!(x.message_id, y.message_id);
        assert_eq!(drain_rec(&dup, Codex, "plain", None, &ts(1)).len(), 2);
        let ds = states(&dup);
        assert!(ds.len() == 2 && ds.iter().all(|s| s.status == "drained"));

        let ms = TestEnv::new();
        for n in 0..2 {
            append(&ms, EVENT_QUEUED, "msg_dup", ts(n), None);
            append(&ms, EVENT_DRAINED, "msg_dup", ts(n + 2), Some("plain"));
        }
        let mstates = states(&ms);
        assert!(mstates.len() == 2 && mstates.iter().all(|s| s.status == "drained"));

        let orph = TestEnv::new();
        orph.write_inbox(Codex, "{\"pushed_at\":\"2026-07-26T03:00:00Z\",\"from\":\"claude\",\"content\":\"receipt write failed\",\"message_id\":\"msg_orphan000001\"}\n");
        let os = states(&orph);
        assert!(os.len() == 1 && os[0].status == "pending" && os[0].to == "codex");
        assert_eq!(os[0].message_id.as_deref(), Some("msg_orphan000001"));
        assert_eq!(os[0].queued_at.as_deref(), Some("2026-07-26T03:00:00Z"));

        let ext = TestEnv::new();
        ext.write_inbox(Codex, "{\"pushed_at\":\"2026-07-27T01:00:00Z\",\"from\":\"claude\",\"content\":\"a\",\"message_id\":\"msg_dup2\"}\n{\"pushed_at\":\"2026-07-27T01:00:01Z\",\"from\":\"claude\",\"content\":\"b\",\"message_id\":\"msg_dup2\"}\n");
        append(
            &ext,
            EVENT_QUEUED,
            "msg_dup2",
            "2026-07-27T01:00:00Z".into(),
            None,
        );
        let es = states(&ext);
        assert!(es.len() == 2 && es.iter().all(|s| s.status == "pending"));

        let bad = TestEnv::new();
        append(&bad, EVENT_QUEUED, "msg_unreadable", ts(0), None);
        fs::create_dir_all(bad.path(Codex)).unwrap();
        assert!(message_states(bad.home.path(), &bad.repo).is_err());
    }

    #[test]
    fn rotation_fallback_ids_and_concurrency() {
        let env = TestEnv::new();
        for i in 0..(MAX_RECEIPT_EVENTS + 25) {
            let at = format!("2026-07-26T01:{:02}:{:02}Z", i / 60, i % 60);
            append(&env, EVENT_QUEUED, &format!("msg_{i:012}"), at, None);
        }
        let evs = events(&env);
        assert_eq!(evs.len(), MAX_RECEIPT_EVENTS);
        let last_want = format!("msg_{:012}", MAX_RECEIPT_EVENTS + 24);
        assert_eq!(
            evs.last().unwrap().message_id.as_deref(),
            Some(last_want.as_str())
        );

        for (dir_case, at, body) in [
            (true, "2026-07-27T00:10:00Z", "incomplete used-id snapshot"),
            (false, "2026-07-27T00:11:00Z", "malformed used-id snapshot"),
        ] {
            let c = TestEnv::new();
            let rp = receipts_path(c.home.path(), &c.repo).unwrap();
            if dir_case {
                fs::create_dir_all(&rp).unwrap();
            } else {
                fs::create_dir_all(rp.parent().unwrap()).unwrap();
                fs::write(&rp, "{not valid receipt json}\n").unwrap();
            }
            let base = inbox::build_message_id(at, "claude", body);
            let out = c.push_rec(Claude, Codex, body, at);
            assert!(out.message_id != base && out.message_id.starts_with(&format!("{base}-u")));
        }

        #[cfg(unix)]
        {
            let env = TestEnv::new();
            std::thread::scope(|s| {
                for t in 0..8 {
                    let env = &env;
                    s.spawn(move || {
                        for n in 0..60 {
                            let id = format!("msg_t{t:02}n{n:03}");
                            let at = format!("2026-07-26T04:{t:02}:{n:02}Z");
                            append(env, EVENT_QUEUED, &id, at, None);
                        }
                    });
                }
            });
            assert_eq!(events(&env).len(), MAX_RECEIPT_EVENTS);
        }
        for (break_lock, body) in [
            (false, "identical burst"),
            (true, "identical unlocked burst"),
        ] {
            let env = TestEnv::new();
            if break_lock {
                fs::write(env.home.path().join("locks"), "not a directory").unwrap();
            }
            let bar = Barrier::new(16);
            let ids: HashSet<_> = std::thread::scope(|s| {
                let hs: Vec<_> = (0..16)
                    .map(|_| {
                        s.spawn(|| {
                            bar.wait();
                            env.push_rec(Claude, Codex, body, "2026-07-27T00:00:00Z")
                                .message_id
                        })
                    })
                    .collect();
                hs.into_iter().map(|h| h.join().unwrap()).collect()
            });
            assert_eq!(ids.len(), 16, "{ids:?}");
        }
    }
}
