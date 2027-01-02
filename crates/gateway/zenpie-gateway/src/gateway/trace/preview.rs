//! In-flight content lives with the registration, never in request.phase events.
//! A slow inspection cannot write into a later request reusing the same ID.
use std::sync::{Arc, Weak};

use zenpie_x::json::{Value, json};

use super::{InFlightGuard, InFlightRegistry, build_phase_payload, lock_unpoison};
use crate::gateway::{Shared, pipeline};

/// A request keeps the version at registration, even if capture is later
/// turned back on. Only a clone may observe changes with a mutable cursor.
#[derive(Debug, Clone)]
pub(crate) struct PreviewPermit(tokio::sync::watch::Receiver<()>);

impl PreviewPermit {
    pub(crate) fn active(&self) -> bool {
        matches!(self.0.has_changed(), Ok(false))
    }

    pub(crate) async fn revoked(mut self) {
        let _ = self.0.changed().await;
    }
}

impl Shared {
    pub(crate) fn clear_previews(&self) {
        self.inflight.revoke_previews();
        self.browser_images.clear();
    }
}

#[derive(Default, Clone)]
pub(crate) struct LiveDetail {
    breakdown: Option<Arc<Value>>,
    inbound: Option<Arc<Value>>,
    output: Arc<Vec<Value>>,
}

pub(crate) struct Publisher {
    registry: Weak<InFlightRegistry>,
    preview: PreviewPermit,
    request_id: String,
    seq: u64,
}

impl InFlightGuard {
    pub(crate) fn publisher(&self) -> Publisher {
        Publisher {
            registry: Arc::downgrade(&self.registry),
            preview: self.preview.clone(),
            request_id: self.request_id.clone(),
            seq: self.seq,
        }
    }

    pub(crate) fn publish_output(&self, sections: Vec<Value>) {
        if let Some(entry) = lock_unpoison(&self.registry.entries).get_mut(&self.request_id)
            && self.seq == entry.seq
            && self.preview.active()
        {
            entry.detail.output = Arc::new(sections);
        }
    }
}

impl Publisher {
    pub(crate) fn inspect(
        &self,
        s: &Shared,
        secrets: &[&str],
        breakdown: Option<&Value>,
        sections: Option<&Value>,
    ) {
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        let clean = |v: &Value| {
            let mut copy = v.clone();
            pipeline::redact_value_in_place(&s.keypools, secrets, &mut copy);
            Arc::new(copy)
        };
        let tokens = breakdown
            .and_then(|b| b["tokens"].as_u64())
            .filter(|n| *n > 0);
        let breakdown = breakdown.map(clean);
        let inbound = sections.map(clean);
        let payload = {
            let mut map = lock_unpoison(&registry.entries);
            let Some(entry) = map.get_mut(&self.request_id).filter(|e| e.seq == self.seq) else {
                return;
            };
            entry.detail.breakdown = breakdown;
            entry.detail.inbound = inbound.filter(|_| self.preview.active());
            entry.req.input_tokens_est = tokens;
            (tokens.is_some() && registry.should_emit())
                .then(|| build_phase_payload(&entry.req, None, None, s.now_ms()))
        };
        if let Some(payload) = payload {
            registry.emit(payload);
        }
    }
}

impl InFlightRegistry {
    pub(crate) fn preview_permit(&self) -> PreviewPermit {
        PreviewPermit(self.preview_changes.subscribe())
    }

    fn revoke_previews(&self) {
        let mut entries = lock_unpoison(&self.entries);
        self.preview_changes.send_replace(());
        for entry in entries.values_mut() {
            entry.detail.inbound = None;
            entry.detail.output = Arc::default();
        }
    }

    pub(crate) fn live_detail(&self, id: &str) -> Option<LiveDetail> {
        lock_unpoison(&self.entries)
            .get(id)
            .map(|e| e.detail.clone())
    }
}

impl LiveDetail {
    fn has_content(&self) -> bool {
        self.inbound
            .as_deref()
            .and_then(Value::as_array)
            .is_some_and(|v| !v.is_empty())
            || !self.output.is_empty()
    }

    pub(crate) fn summary(&self, id: &str, capture: bool) -> Value {
        let has_preview = capture && self.has_content();
        json!({
            "available": true, "found": true, "has_preview": has_preview,
            "trace": {"request_id": id, "context_breakdown": self.breakdown.as_deref()}
        })
    }

    pub(crate) fn preview(
        &self,
        id: &str,
        kind: Option<&str>,
        name: Option<&str>,
        tag: Option<&str>,
    ) -> Value {
        if !self.has_content() {
            return json!({"available":false, "request_id":id, "sections":[], "pieces":[]});
        }
        let matches = |field: &Value, query: Option<&str>| {
            query.is_none_or(|q| q.is_empty() || field.as_str() == Some(q))
        };
        let sections: Vec<_> = self
            .inbound
            .as_deref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(self.output.iter())
            .filter(|s| {
                matches(&s["kind"], kind)
                    && matches(&s["item_name"], name)
                    && matches(&s["tag"], tag)
            })
            .collect();
        let pieces: Vec<_> = sections
            .iter()
            .filter_map(|s| s["pieces"].as_array())
            .flatten()
            .collect();
        json!({"available":true, "request_id":id, "sections":sections, "pieces":pieces})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenpie_api::{InFlightRequest, TraceDetailDto, TracePreviewDto};

    #[tokio::test]
    async fn clearing_content_revokes_old_publishers_but_preserves_estimates() {
        let gw = crate::gateway::state::test_support::new_test_gateway("preview-revoke", false);
        let s = &gw.shared;
        let set_capture = |enabled: bool| {
            let mut edit = s.begin_config_edit("test.preview");
            edit.config
                .plugin_settings
                .entry("observer-usage".into())
                .or_default()
                .insert("default".into(), json!({"capture_prompt_preview":enabled}));
            edit.commit().expect("update test recorder");
        };
        set_capture(true);
        let guard = s.inflight.register(InFlightRequest {
            request_id: "old".into(),
            ..Default::default()
        });
        let publisher = guard.publisher();
        let write = || {
            let section = json!({"kind":"arguments","pieces":[{"text":"private"}]});
            publisher.inspect(s, &[], Some(&json!({"tokens":31})), Some(&json!([section])));
            guard.publish_output(vec![section]);
        };
        let read = || s.inflight.live_detail("old").expect("active");
        write();
        assert_eq!(read().summary("old", true)["has_preview"], true);
        set_capture(false);
        assert!(!guard.preview.active());
        assert_eq!(read().preview("old", None, None, None)["available"], false);
        set_capture(true);
        assert!(!guard.preview.active());
        assert!(s.inflight.preview_permit().active());
        assert_eq!(read().summary("old", true)["has_preview"], false);
        write();
        assert_eq!(
            read().preview("old", None, None, None)["sections"],
            json!([])
        );
        assert_eq!(s.inflight.snapshot()[0].input_tokens_est, Some(31));
    }

    #[tokio::test]
    async fn detail_is_scoped_to_a_single_registration_and_never_broadcast() {
        let gw = crate::gateway::state::test_support::new_test_gateway("live-detail", false);
        let s = &gw.shared;
        let req = InFlightRequest {
            request_id: "r".to_string(),
            ..Default::default()
        };
        let first = s.inflight.register(req.clone());
        let publisher = first.publisher();
        let sections = json!([{"kind":"chat", "item_name":"1","tag":"turn",
            "pieces":[{"role":"user","text":"hi test-credential"}]}]);
        publisher.inspect(
            s,
            &["test-credential"],
            Some(&json!({"tokens":12})),
            Some(&sections),
        );
        let snapshot = s.inflight.snapshot();
        assert_eq!(snapshot[0].input_tokens_est, Some(12));
        assert_eq!(snapshot[0].input_tokens, None);
        let event = build_phase_payload(&snapshot[0], None, None, 3).to_string();
        assert!(!event.contains("hi ") && !event.contains("credential"));
        let detail = s.inflight.live_detail("r").expect("detail");
        let dto: TraceDetailDto =
            zenpie_x::json::from_value(detail.summary("r", true)).expect("summary");
        assert!(dto.has_preview);
        assert_eq!(detail.summary("r", false)["has_preview"], false);
        let value = detail.preview("r", Some("chat"), None, None);
        assert!(!value.to_string().contains("credential"));
        let dto: TracePreviewDto = zenpie_x::json::from_value(value).expect("preview");
        assert_eq!(dto.sections[0].pieces[0].text, "hi ••••");
        assert_eq!(
            detail.preview("r", Some("tools"), None, None)["sections"],
            json!([])
        );
        let next = s.inflight.register(req);
        publisher.inspect(s, &[], None, Some(&sections));
        drop(first);
        let fresh = s.inflight.live_detail("r").expect("replacement");
        assert_eq!(fresh.summary("r", true)["has_preview"], false);
        next.complete(true, 200, 5, 6);
        assert!(s.inflight.live_detail("r").is_none());
    }
}
