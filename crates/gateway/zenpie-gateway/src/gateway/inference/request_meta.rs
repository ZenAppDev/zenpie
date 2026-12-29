use std::borrow::Cow;

use axum::body::Bytes;
use deser::de::{Deserialize, Sink, SinkHandle};
use deser::{Atom, Error, ErrorKind, State};
use zenpie_x::json::Value;

#[derive(Debug, Clone, Default)]
pub(crate) struct InboundRequestMeta {
    pub(crate) model: Option<String>,
    pub(crate) stream: bool,
    pub(crate) service_tier: Option<String>,
    pub(crate) prompt_cache_key: Option<String>,
    pub(crate) metadata_session_id: Option<String>,
    pub(crate) max_tokens: Option<u64>,
    pub(crate) max_completion_tokens: Option<u64>,
    pub(crate) max_output_tokens: Option<u64>,
    pub(crate) gen_max_output_tokens: Option<u64>,
    pub(crate) gen_max_output_tokens_snake: Option<u64>,
    pub(crate) has_thinking_budget: bool,
    pub(crate) inbound_effort: Option<String>,
    pub(crate) tools_len: usize,
    pub(crate) gemini_tools_count: usize,
    pub(crate) prompt_snippet: String,
}

impl InboundRequestMeta {
    pub(crate) fn request_max_tokens(&self) -> Option<u64> {
        self.max_tokens
            .or(self.max_output_tokens)
            .or(self.max_completion_tokens)
            .or(self.gen_max_output_tokens)
            .or(self.gen_max_output_tokens_snake)
    }

    pub(crate) fn needs_token_clamp(&self, cap: u64) -> bool {
        let caps = [
            self.max_tokens,
            self.max_completion_tokens,
            self.max_output_tokens,
            self.gen_max_output_tokens,
            self.gen_max_output_tokens_snake,
        ];
        caps.iter().any(Option::is_some)
            && (caps.into_iter().flatten().any(|v| v > cap) || self.has_thinking_budget)
    }
}

pub(crate) fn parse_inbound_request_meta(bytes: &[u8]) -> Result<InboundRequestMeta, String> {
    zenpie_x::json::from_slice::<InboundRequestMeta>(bytes).map_err(|e| e.to_string())
}

fn push_snippet(out: &mut String, text: &str, sep: &str) {
    if text.is_empty() || out.len() >= 512 {
        return;
    }
    if !out.is_empty() {
        out.push_str(sep);
    }
    let rem = 512usize.saturating_sub(out.len());
    let mut end = text.len().min(rem);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&text[..end]);
}

fn clean_effort_str(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "default")
}

fn format_thinking_budget_effort(budget: i64) -> Option<String> {
    if budget == 0 {
        Some("off".to_string())
    } else if budget < 0 {
        Some("auto".to_string())
    } else if budget >= 1000 {
        Some(format!("budget:{}k", budget / 1000))
    } else {
        Some(format!("budget:{budget}"))
    }
}

struct IgnoreSink;

impl<'de> Sink<'de> for IgnoreSink {
    fn atom(&mut self, _atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(SinkHandle::arena(IgnoreSink, state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(SinkHandle::arena(IgnoreSink, state))
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("any ignored value")
    }
}

fn ignore_handle<'a, 'de>(state: &mut State) -> SinkHandle<'a, 'de> {
    SinkHandle::arena(IgnoreSink, state)
}

struct AnyStr(Option<String>);

struct AnyStrSink<'a>(&'a mut Option<AnyStr>);

impl<'de> Sink<'de> for AnyStrSink<'_> {
    fn atom(&mut self, atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.0 = Some(AnyStr(match atom {
            Atom::Str(s) => Some(s.into_owned()),
            _ => None,
        }));
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.0 = Some(AnyStr(None));
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.0 = Some(AnyStr(None));
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("optional string")
    }
}

impl<'de> Deserialize<'de> for AnyStr {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(AnyStrSink(out), state)
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("optional string")
    }
}

struct AnyBool(Option<bool>);

struct AnyBoolSink<'a>(&'a mut Option<AnyBool>);

impl<'de> Sink<'de> for AnyBoolSink<'_> {
    fn atom(&mut self, atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.0 = Some(AnyBool(match atom {
            Atom::Bool(b) => Some(b),
            _ => None,
        }));
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.0 = Some(AnyBool(None));
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.0 = Some(AnyBool(None));
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("optional bool")
    }
}

impl<'de> Deserialize<'de> for AnyBool {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(AnyBoolSink(out), state)
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("optional bool")
    }
}

struct AnyNum(Option<u64>, Option<i64>);

struct AnyNumSink<'a>(&'a mut Option<AnyNum>);

impl<'de> Sink<'de> for AnyNumSink<'_> {
    fn atom(&mut self, atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.0 = Some(match atom {
            Atom::U64(v) => AnyNum(Some(v), i64::try_from(v).ok()),
            Atom::I64(v) => AnyNum(u64::try_from(v).ok(), Some(v)),
            _ => AnyNum(None, None),
        });
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.0 = Some(AnyNum(None, None));
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.0 = Some(AnyNum(None, None));
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("optional integer")
    }
}

impl<'de> Deserialize<'de> for AnyNum {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(AnyNumSink(out), state)
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("optional integer")
    }
}

#[derive(Default)]
struct ThinkingField {
    has_budget: bool,
    effort: Option<String>,
}

struct ThinkingSink<'a> {
    out: &'a mut Option<ThinkingField>,
    in_map: bool,
    key: Option<String>,
    has_budget: bool,
    kind: Option<AnyStr>,
    effort: Option<AnyStr>,
    budget_tokens: Option<AnyNum>,
    include_thoughts: Option<AnyBool>,
    thinking_level: Option<AnyStr>,
    thinking_budget: Option<AnyNum>,
    resolved_kind: Option<String>,
    resolved_effort_raw: Option<String>,
    resolved_budget_tokens: Option<i64>,
    resolved_include_thoughts: Option<bool>,
    resolved_thinking_level: Option<String>,
    resolved_thinking_budget: Option<i64>,
}

impl<'a> ThinkingSink<'a> {
    fn new(out: &'a mut Option<ThinkingField>) -> Self {
        Self {
            out,
            in_map: false,
            key: None,
            has_budget: false,
            kind: None,
            effort: None,
            budget_tokens: None,
            include_thoughts: None,
            thinking_level: None,
            thinking_budget: None,
            resolved_kind: None,
            resolved_effort_raw: None,
            resolved_budget_tokens: None,
            resolved_include_thoughts: None,
            resolved_thinking_level: None,
            resolved_thinking_budget: None,
        }
    }

    fn flush(&mut self) {
        if let Some(v) = self.kind.take() {
            self.resolved_kind = clean_effort_str(v.0);
        }
        if let Some(v) = self.effort.take() {
            self.resolved_effort_raw = clean_effort_str(v.0);
        }
        if let Some(n) = self.budget_tokens.take() {
            self.has_budget |= n.0.is_some();
            if n.1.is_some() {
                self.resolved_budget_tokens = n.1;
            }
        }
        if let Some(b) = self.include_thoughts.take()
            && let Some(flag) = b.0
        {
            self.resolved_include_thoughts = Some(flag);
        }
        if let Some(v) = self.thinking_level.take() {
            self.resolved_thinking_level = clean_effort_str(v.0);
        }
        if let Some(n) = self.thinking_budget.take() {
            self.has_budget |= n.1.is_some_and(|v| v > 0);
            if n.1.is_some() {
                self.resolved_thinking_budget = n.1;
            }
        }
    }
}

impl<'de> Sink<'de> for ThinkingSink<'_> {
    fn atom(&mut self, _atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(ThinkingField::default());
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(ThinkingField::default());
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        self.in_map = true;
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        self.flush();
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        self.key = None;
        Ok(String::deserialize_into(&mut self.key, state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        match self.key.take().as_deref() {
            Some("type") => Ok(AnyStr::deserialize_into(&mut self.kind, state)),
            Some("effort") => Ok(AnyStr::deserialize_into(&mut self.effort, state)),
            Some("budget_tokens") => Ok(AnyNum::deserialize_into(&mut self.budget_tokens, state)),
            Some("includeThoughts" | "include_thoughts") => {
                Ok(AnyBool::deserialize_into(&mut self.include_thoughts, state))
            }
            Some("thinkingLevel" | "thinking_level") => {
                Ok(AnyStr::deserialize_into(&mut self.thinking_level, state))
            }
            Some("thinkingBudget" | "thinking_budget") => {
                Ok(AnyNum::deserialize_into(&mut self.thinking_budget, state))
            }
            _ => Ok(ignore_handle(state)),
        }
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        self.flush();
        if !self.in_map {
            return Ok(());
        }
        let effort = if let Some(ty) = self.resolved_kind.as_deref() {
            match ty {
                "disabled" => Some("off".to_string()),
                "adaptive" => self
                    .resolved_effort_raw
                    .take()
                    .or_else(|| Some("auto".to_string())),
                "enabled" => self
                    .resolved_effort_raw
                    .take()
                    .or_else(|| {
                        self.resolved_budget_tokens
                            .and_then(format_thinking_budget_effort)
                    })
                    .or_else(|| Some("auto".to_string())),
                _ => None,
            }
        } else if self.resolved_include_thoughts == Some(false) {
            Some("off".to_string())
        } else if let Some(lvl) = self.resolved_thinking_level.take() {
            Some(lvl)
        } else if let Some(tb) = self.resolved_thinking_budget {
            format_thinking_budget_effort(tb)
        } else if self.resolved_include_thoughts == Some(true) {
            Some("auto".to_string())
        } else {
            self.resolved_effort_raw.take().or_else(|| {
                self.resolved_budget_tokens
                    .and_then(format_thinking_budget_effort)
            })
        };
        *self.out = Some(ThinkingField {
            has_budget: self.has_budget,
            effort,
        });
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("thinking object")
    }
}

impl<'de> Deserialize<'de> for ThinkingField {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(ThinkingSink::new(out), state)
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("thinking object")
    }
}

#[derive(Default)]
struct SubObj {
    session_id: Option<String>,
    effort: Option<String>,
    max_output_camel: Option<u64>,
    max_output_snake: Option<u64>,
    has_thinking_budget: bool,
    thinking_effort: Option<String>,
}

struct SubObjSink<'a> {
    out: &'a mut Option<SubObj>,
    in_map: bool,
    key: Option<String>,
    acc: SubObj,
    slot_str: Option<AnyStr>,
    slot_str_kind: u8,
    slot_num: Option<AnyNum>,
    slot_num_kind: u8,
    slot_thinking: Option<ThinkingField>,
}

impl<'a> SubObjSink<'a> {
    fn new(out: &'a mut Option<SubObj>) -> Self {
        Self {
            out,
            in_map: false,
            key: None,
            acc: SubObj::default(),
            slot_str: None,
            slot_str_kind: 0,
            slot_num: None,
            slot_num_kind: 0,
            slot_thinking: None,
        }
    }

    fn flush(&mut self) {
        if let Some(v) = self.slot_str.take() {
            match self.slot_str_kind {
                1 => {
                    self.acc.session_id =
                        v.0.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                }
                2 => self.acc.effort = clean_effort_str(v.0),
                _ => {}
            }
            self.slot_str_kind = 0;
        }
        if let Some(n) = self.slot_num.take() {
            match self.slot_num_kind {
                1 => self.acc.has_thinking_budget |= n.0.is_some(),
                2 => self.acc.has_thinking_budget |= n.1.is_some_and(|v| v > 0),
                3 => self.acc.max_output_camel = n.0,
                4 => self.acc.max_output_snake = n.0,
                _ => {}
            }
            self.slot_num_kind = 0;
        }
        if let Some(tf) = self.slot_thinking.take() {
            self.acc.has_thinking_budget |= tf.has_budget;
            if self.acc.thinking_effort.is_none() {
                self.acc.thinking_effort = tf.effort;
            }
        }
    }
}

impl<'de> Sink<'de> for SubObjSink<'_> {
    fn atom(&mut self, _atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(SubObj::default());
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(SubObj::default());
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        self.in_map = true;
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        self.flush();
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        self.key = None;
        Ok(String::deserialize_into(&mut self.key, state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        match self.key.take().as_deref() {
            Some("session_id") => {
                self.slot_str_kind = 1;
                Ok(AnyStr::deserialize_into(&mut self.slot_str, state))
            }
            Some("effort") => {
                self.slot_str_kind = 2;
                Ok(AnyStr::deserialize_into(&mut self.slot_str, state))
            }
            Some("budget_tokens") => {
                self.slot_num_kind = 1;
                Ok(AnyNum::deserialize_into(&mut self.slot_num, state))
            }
            Some("thinkingBudget" | "thinking_budget") => {
                self.slot_num_kind = 2;
                Ok(AnyNum::deserialize_into(&mut self.slot_num, state))
            }
            Some("maxOutputTokens") => {
                self.slot_num_kind = 3;
                Ok(AnyNum::deserialize_into(&mut self.slot_num, state))
            }
            Some("max_output_tokens") => {
                self.slot_num_kind = 4;
                Ok(AnyNum::deserialize_into(&mut self.slot_num, state))
            }
            Some("thinkingConfig" | "thinking_config") => Ok(ThinkingField::deserialize_into(
                &mut self.slot_thinking,
                state,
            )),
            _ => Ok(ignore_handle(state)),
        }
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        self.flush();
        if self.in_map {
            *self.out = Some(std::mem::take(&mut self.acc));
        }
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("nested object")
    }
}

impl<'de> Deserialize<'de> for SubObj {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(SubObjSink::new(out), state)
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("nested object")
    }
}

struct SeqLen(Option<usize>);

struct SeqLenSink<'a> {
    out: &'a mut Option<SeqLen>,
    in_seq: bool,
    count: usize,
}

impl<'de> Sink<'de> for SeqLenSink<'_> {
    fn atom(&mut self, _atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(SeqLen(None));
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(SeqLen(None));
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        self.in_seq = true;
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if self.in_seq {
            self.count += 1;
        }
        Ok(ignore_handle(state))
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        if self.in_seq {
            *self.out = Some(SeqLen(Some(self.count)));
        }
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("sequence length")
    }
}

impl<'de> Deserialize<'de> for SeqLen {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(
            SeqLenSink {
                out,
                in_seq: false,
                count: 0,
            },
            state,
        )
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("sequence length")
    }
}

struct ToolEntry(usize);

struct ToolEntrySink<'a> {
    out: &'a mut Option<ToolEntry>,
    in_map: bool,
    key: Option<String>,
    non_empty: bool,
    decl_count: Option<usize>,
    slot_len: Option<SeqLen>,
}

impl<'de> Sink<'de> for ToolEntrySink<'_> {
    fn atom(&mut self, _atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(ToolEntry(0));
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(ToolEntry(0));
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        self.in_map = true;
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if let Some(len) = self.slot_len.take()
            && self.decl_count.is_none()
        {
            self.decl_count = len.0;
        }
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        self.non_empty = true;
        self.key = None;
        Ok(String::deserialize_into(&mut self.key, state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        if matches!(
            self.key.take().as_deref(),
            Some("functionDeclarations" | "function_declarations")
        ) {
            Ok(SeqLen::deserialize_into(&mut self.slot_len, state))
        } else {
            Ok(ignore_handle(state))
        }
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        if let Some(len) = self.slot_len.take()
            && self.decl_count.is_none()
        {
            self.decl_count = len.0;
        }
        if self.in_map {
            *self.out = Some(ToolEntry(
                self.decl_count.unwrap_or(usize::from(self.non_empty)),
            ));
        }
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("tool entry")
    }
}

impl<'de> Deserialize<'de> for ToolEntry {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(
            ToolEntrySink {
                out,
                in_map: false,
                key: None,
                non_empty: false,
                decl_count: None,
                slot_len: None,
            },
            state,
        )
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("tool entry")
    }
}

#[derive(Default)]
struct ToolsSummary {
    len: usize,
    gemini_count: usize,
}

struct ToolsSummarySink<'a> {
    out: &'a mut Option<ToolsSummary>,
    in_seq: bool,
    len: usize,
    gemini_count: usize,
    slot: Option<ToolEntry>,
}

impl<'de> Sink<'de> for ToolsSummarySink<'_> {
    fn atom(&mut self, _atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(ToolsSummary::default());
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(ToolsSummary::default());
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        self.in_seq = true;
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if let Some(e) = self.slot.take() {
            self.len += 1;
            self.gemini_count += e.0;
        }
        if !self.in_seq {
            return Ok(ignore_handle(state));
        }
        Ok(ToolEntry::deserialize_into(&mut self.slot, state))
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        if let Some(e) = self.slot.take() {
            self.len += 1;
            self.gemini_count += e.0;
        }
        if self.in_seq {
            *self.out = Some(ToolsSummary {
                len: self.len,
                gemini_count: self.gemini_count,
            });
        }
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("tools array")
    }
}

impl<'de> Deserialize<'de> for ToolsSummary {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(
            ToolsSummarySink {
                out,
                in_seq: false,
                len: 0,
                gemini_count: 0,
                slot: None,
            },
            state,
        )
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("tools array")
    }
}

struct ContentPart(String);

struct ContentPartSink<'a> {
    out: &'a mut Option<ContentPart>,
    in_map: bool,
    key: Option<String>,
    text: String,
    slot: Option<AnyStr>,
}

impl<'de> Sink<'de> for ContentPartSink<'_> {
    fn atom(&mut self, _atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(ContentPart(String::new()));
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(ContentPart(String::new()));
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        self.in_map = true;
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if let Some(AnyStr(Some(s))) = self.slot.take() {
            push_snippet(&mut self.text, &s, " ");
        }
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        self.key = None;
        Ok(String::deserialize_into(&mut self.key, state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        if self.key.take().as_deref() == Some("text") {
            Ok(AnyStr::deserialize_into(&mut self.slot, state))
        } else {
            Ok(ignore_handle(state))
        }
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        if let Some(AnyStr(Some(s))) = self.slot.take() {
            push_snippet(&mut self.text, &s, " ");
        }
        if self.in_map {
            *self.out = Some(ContentPart(std::mem::take(&mut self.text)));
        }
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("content part")
    }
}

impl<'de> Deserialize<'de> for ContentPart {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(
            ContentPartSink {
                out,
                in_map: false,
                key: None,
                text: String::new(),
                slot: None,
            },
            state,
        )
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("content part")
    }
}

struct TextSnippet(String);

struct TextSnippetSink<'a> {
    out: &'a mut Option<TextSnippet>,
    in_seq: bool,
    acc: String,
    slot: Option<ContentPart>,
}

impl<'de> Sink<'de> for TextSnippetSink<'_> {
    fn atom(&mut self, atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        let mut s = String::new();
        if let Atom::Str(v) = atom {
            push_snippet(&mut s, &v, " ");
        }
        *self.out = Some(TextSnippet(s));
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(TextSnippet(String::new()));
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        self.in_seq = true;
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if let Some(p) = self.slot.take() {
            push_snippet(&mut self.acc, &p.0, " ");
        }
        if !self.in_seq || self.acc.len() >= 512 {
            return Ok(ignore_handle(state));
        }
        Ok(ContentPart::deserialize_into(&mut self.slot, state))
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        if let Some(p) = self.slot.take() {
            push_snippet(&mut self.acc, &p.0, " ");
        }
        if self.in_seq {
            *self.out = Some(TextSnippet(std::mem::take(&mut self.acc)));
        }
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("text or content array")
    }
}

impl<'de> Deserialize<'de> for TextSnippet {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(
            TextSnippetSink {
                out,
                in_seq: false,
                acc: String::new(),
                slot: None,
            },
            state,
        )
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("text or content array")
    }
}

struct MessageSnippet(String);

struct MessageSnippetSink<'a> {
    out: &'a mut Option<MessageSnippet>,
    in_map: bool,
    key: Option<String>,
    content: String,
    slot: Option<TextSnippet>,
}

impl<'de> Sink<'de> for MessageSnippetSink<'_> {
    fn atom(&mut self, _atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(MessageSnippet(String::new()));
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(MessageSnippet(String::new()));
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        self.in_map = true;
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if let Some(t) = self.slot.take() {
            self.content = t.0;
        }
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        self.key = None;
        Ok(String::deserialize_into(&mut self.key, state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if !self.in_map {
            return Ok(ignore_handle(state));
        }
        if self.key.take().as_deref() == Some("content") {
            Ok(TextSnippet::deserialize_into(&mut self.slot, state))
        } else {
            Ok(ignore_handle(state))
        }
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        if let Some(t) = self.slot.take() {
            self.content = t.0;
        }
        if self.in_map {
            *self.out = Some(MessageSnippet(std::mem::take(&mut self.content)));
        }
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("message object")
    }
}

impl<'de> Deserialize<'de> for MessageSnippet {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(
            MessageSnippetSink {
                out,
                in_map: false,
                key: None,
                content: String::new(),
                slot: None,
            },
            state,
        )
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("message object")
    }
}

struct MessagesSnippet(Vec<String>);

struct MessagesSnippetSink<'a> {
    out: &'a mut Option<MessagesSnippet>,
    in_seq: bool,
    seen: usize,
    acc: Vec<String>,
    slot: Option<MessageSnippet>,
}

impl<'de> Sink<'de> for MessagesSnippetSink<'_> {
    fn atom(&mut self, _atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(MessagesSnippet(Vec::new()));
        Ok(())
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        *self.out = Some(MessagesSnippet(Vec::new()));
        Ok(())
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        self.in_seq = true;
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        Ok(ignore_handle(state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        if let Some(m) = self.slot.take()
            && !m.0.is_empty()
        {
            self.acc.push(m.0);
        }
        if !self.in_seq || self.seen >= 2 {
            return Ok(ignore_handle(state));
        }
        self.seen += 1;
        Ok(MessageSnippet::deserialize_into(&mut self.slot, state))
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        if let Some(m) = self.slot.take()
            && !m.0.is_empty()
        {
            self.acc.push(m.0);
        }
        if self.in_seq {
            *self.out = Some(MessagesSnippet(std::mem::take(&mut self.acc)));
        }
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("messages array")
    }
}

impl<'de> Deserialize<'de> for MessagesSnippet {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(
            MessagesSnippetSink {
                out,
                in_seq: false,
                seen: 0,
                acc: Vec::with_capacity(2),
                slot: None,
            },
            state,
        )
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("messages array")
    }
}

struct RootSink<'a> {
    out: &'a mut Option<InboundRequestMeta>,
    key: Option<String>,
    meta: InboundRequestMeta,
    system_text: Option<String>,
    instructions_text: Option<String>,
    msg_texts: Vec<String>,
    direct_effort: Option<String>,
    reasoning_obj_effort: Option<String>,
    output_config_effort: Option<String>,
    thinking_effort: Option<String>,
    enable_thinking: Option<bool>,
    top_thinking_budget: Option<i64>,
    gen_thinking_effort: Option<String>,
    slot_str: Option<AnyStr>,
    slot_str_kind: u8,
    slot_bool: Option<AnyBool>,
    slot_bool_kind: u8,
    slot_num: Option<AnyNum>,
    slot_num_kind: u8,
    slot_sub: Option<SubObj>,
    slot_sub_kind: u8,
    slot_thinking: Option<ThinkingField>,
    slot_tools: Option<ToolsSummary>,
    slot_sys: Option<TextSnippet>,
    slot_msgs: Option<MessagesSnippet>,
}

impl<'a> RootSink<'a> {
    fn new(out: &'a mut Option<InboundRequestMeta>) -> Self {
        Self {
            out,
            key: None,
            meta: InboundRequestMeta::default(),
            system_text: None,
            instructions_text: None,
            msg_texts: Vec::new(),
            direct_effort: None,
            reasoning_obj_effort: None,
            output_config_effort: None,
            thinking_effort: None,
            enable_thinking: None,
            top_thinking_budget: None,
            gen_thinking_effort: None,
            slot_str: None,
            slot_str_kind: 0,
            slot_bool: None,
            slot_bool_kind: 0,
            slot_num: None,
            slot_num_kind: 0,
            slot_sub: None,
            slot_sub_kind: 0,
            slot_thinking: None,
            slot_tools: None,
            slot_sys: None,
            slot_msgs: None,
        }
    }

    fn flush(&mut self) {
        if let Some(v) = self.slot_str.take() {
            match self.slot_str_kind {
                1 => self.meta.model = v.0,
                2 => {
                    self.meta.service_tier =
                        v.0.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                }
                3 => {
                    self.meta.prompt_cache_key =
                        v.0.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                }
                4 => self.direct_effort = clean_effort_str(v.0),
                5 => {
                    if let Some(s) = v.0
                        && !s.is_empty()
                    {
                        self.instructions_text = Some(s);
                    }
                }
                _ => {}
            }
            self.slot_str_kind = 0;
        }
        if let Some(b) = self.slot_bool.take() {
            match self.slot_bool_kind {
                1 => self.meta.stream = b.0.unwrap_or(false),
                2 => self.enable_thinking = b.0.or(self.enable_thinking),
                _ => {}
            }
            self.slot_bool_kind = 0;
        }
        if let Some(n) = self.slot_num.take() {
            match self.slot_num_kind {
                1 => self.meta.max_tokens = n.0,
                2 => self.meta.max_completion_tokens = n.0,
                3 => self.meta.max_output_tokens = n.0,
                4 => {
                    self.meta.has_thinking_budget |= n.1.is_some_and(|v| v > 0);
                    if n.1.is_some() {
                        self.top_thinking_budget = n.1;
                    }
                }
                _ => {}
            }
            self.slot_num_kind = 0;
        }
        if let Some(sub) = self.slot_sub.take() {
            match self.slot_sub_kind {
                1 => {
                    if let Some(sid) = sub.session_id {
                        self.meta.metadata_session_id = Some(sid);
                    }
                }
                2 => {
                    if self.reasoning_obj_effort.is_none() {
                        self.reasoning_obj_effort = sub.effort;
                    }
                }
                3 => {
                    if self.output_config_effort.is_none() {
                        self.output_config_effort = sub.effort;
                    }
                }
                4 => {
                    self.meta.gen_max_output_tokens =
                        sub.max_output_camel.or(self.meta.gen_max_output_tokens);
                    self.meta.gen_max_output_tokens_snake = sub
                        .max_output_snake
                        .or(self.meta.gen_max_output_tokens_snake);
                    self.meta.has_thinking_budget |= sub.has_thinking_budget;
                    if self.gen_thinking_effort.is_none() {
                        self.gen_thinking_effort = sub.thinking_effort;
                    }
                }
                _ => {}
            }
            self.slot_sub_kind = 0;
        }
        if let Some(tf) = self.slot_thinking.take() {
            self.meta.has_thinking_budget |= tf.has_budget;
            if self.thinking_effort.is_none() {
                self.thinking_effort = tf.effort;
            }
        }
        if let Some(t) = self.slot_tools.take() {
            self.meta.tools_len = t.len;
            self.meta.gemini_tools_count = t.gemini_count;
        }
        if let Some(sys) = self.slot_sys.take() {
            self.system_text = Some(sys.0);
        }
        if let Some(msgs) = self.slot_msgs.take() {
            self.msg_texts = msgs.0;
        }
    }
}

impl<'de> Sink<'de> for RootSink<'_> {
    fn atom(&mut self, atom: Atom<'_>, _state: &mut State) -> Result<(), Error> {
        Err(atom.unexpected_error("a JSON object"))
    }

    fn seq(&mut self, _state: &mut State) -> Result<(), Error> {
        Err(Error::new(
            ErrorKind::InvalidType,
            "unexpected sequence, expected a JSON object",
        ))
    }

    fn map(&mut self, _state: &mut State) -> Result<(), Error> {
        Ok(())
    }

    fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        self.flush();
        self.key = None;
        Ok(String::deserialize_into(&mut self.key, state))
    }

    fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
        match self.key.take().as_deref() {
            Some("model") => {
                self.slot_str_kind = 1;
                Ok(AnyStr::deserialize_into(&mut self.slot_str, state))
            }
            Some("stream") => {
                self.slot_bool_kind = 1;
                Ok(AnyBool::deserialize_into(&mut self.slot_bool, state))
            }
            Some("service_tier") => {
                self.slot_str_kind = 2;
                Ok(AnyStr::deserialize_into(&mut self.slot_str, state))
            }
            Some("prompt_cache_key") => {
                self.slot_str_kind = 3;
                Ok(AnyStr::deserialize_into(&mut self.slot_str, state))
            }
            Some("metadata") => {
                self.slot_sub_kind = 1;
                Ok(SubObj::deserialize_into(&mut self.slot_sub, state))
            }
            Some("reasoning_effort") => {
                self.slot_str_kind = 4;
                Ok(AnyStr::deserialize_into(&mut self.slot_str, state))
            }
            Some("reasoning") if self.reasoning_obj_effort.is_none() => {
                self.slot_sub_kind = 2;
                Ok(SubObj::deserialize_into(&mut self.slot_sub, state))
            }
            Some("output_config") if self.output_config_effort.is_none() => {
                self.slot_sub_kind = 3;
                Ok(SubObj::deserialize_into(&mut self.slot_sub, state))
            }
            Some("enable_thinking") => {
                self.slot_bool_kind = 2;
                Ok(AnyBool::deserialize_into(&mut self.slot_bool, state))
            }
            Some("max_tokens") => {
                self.slot_num_kind = 1;
                Ok(AnyNum::deserialize_into(&mut self.slot_num, state))
            }
            Some("max_completion_tokens") => {
                self.slot_num_kind = 2;
                Ok(AnyNum::deserialize_into(&mut self.slot_num, state))
            }
            Some("max_output_tokens") => {
                self.slot_num_kind = 3;
                Ok(AnyNum::deserialize_into(&mut self.slot_num, state))
            }
            Some("thinking_budget") => {
                self.slot_num_kind = 4;
                Ok(AnyNum::deserialize_into(&mut self.slot_num, state))
            }
            Some("thinking") => Ok(ThinkingField::deserialize_into(
                &mut self.slot_thinking,
                state,
            )),
            Some("generationConfig" | "generation_config") => {
                self.slot_sub_kind = 4;
                Ok(SubObj::deserialize_into(&mut self.slot_sub, state))
            }
            Some("tools") => Ok(ToolsSummary::deserialize_into(&mut self.slot_tools, state)),
            Some("system") => Ok(TextSnippet::deserialize_into(&mut self.slot_sys, state)),
            Some("instructions") => {
                self.slot_str_kind = 5;
                Ok(AnyStr::deserialize_into(&mut self.slot_str, state))
            }
            Some("messages") => Ok(MessagesSnippet::deserialize_into(
                &mut self.slot_msgs,
                state,
            )),
            _ => Ok(ignore_handle(state)),
        }
    }

    fn finish(&mut self, _state: &mut State) -> Result<(), Error> {
        self.flush();
        let enable_thinking_effort = match self.enable_thinking {
            Some(false) => Some("off".to_string()),
            Some(true) => self
                .top_thinking_budget
                .filter(|&b| b > 0)
                .and_then(format_thinking_budget_effort)
                .or_else(|| Some("auto".to_string())),
            None => self
                .top_thinking_budget
                .and_then(format_thinking_budget_effort),
        };
        self.meta.inbound_effort = self
            .direct_effort
            .take()
            .or_else(|| self.reasoning_obj_effort.take())
            .or_else(|| self.output_config_effort.take())
            .or_else(|| self.thinking_effort.take())
            .or(enable_thinking_effort)
            .or_else(|| self.gen_thinking_effort.take());
        let mut snippet = String::with_capacity(128);
        if let Some(s) = self.system_text.take().filter(|s| !s.is_empty()) {
            push_snippet(&mut snippet, &s, "\n");
        } else if let Some(inst) = self.instructions_text.take() {
            push_snippet(&mut snippet, &inst, "\n");
        }
        for m in std::mem::take(&mut self.msg_texts) {
            push_snippet(&mut snippet, &m, "\n");
        }
        snippet.make_ascii_lowercase();
        self.meta.prompt_snippet = snippet;
        *self.out = Some(std::mem::take(&mut self.meta));
        Ok(())
    }

    fn expecting(&self) -> Cow<'_, str> {
        Cow::Borrowed("a JSON object")
    }
}

impl<'de> Deserialize<'de> for InboundRequestMeta {
    fn deserialize_into<'out>(
        out: &'out mut Option<Self>,
        state: &mut State,
    ) -> SinkHandle<'out, 'de> {
        SinkHandle::arena(RootSink::new(out), state)
    }

    fn expecting() -> Cow<'static, str> {
        Cow::Borrowed("a JSON object")
    }
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn scan_json_string(bytes: &[u8], start: usize) -> Option<(usize, bool)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    let mut escaped = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                escaped = true;
                i += 2;
            }
            b'"' => return Some((i + 1, escaped)),
            _ => i += 1,
        }
    }
    None
}

fn scan_json_value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let i = skip_ws(bytes, start);
    let b = *bytes.get(i)?;
    match b {
        b'"' => scan_json_string(bytes, i).map(|(end, _)| end),
        b'{' | b'[' => {
            let mut depth = 1usize;
            let mut pos = i + 1;
            while pos < bytes.len() && depth > 0 {
                match bytes[pos] {
                    b'"' => pos = scan_json_string(bytes, pos)?.0,
                    b'{' | b'[' => {
                        depth += 1;
                        pos += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        pos += 1;
                    }
                    _ => pos += 1,
                }
            }
            (depth == 0).then_some(pos)
        }
        _ => {
            let mut pos = i;
            while pos < bytes.len()
                && !matches!(
                    bytes[pos],
                    b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']'
                )
            {
                pos += 1;
            }
            (pos > i).then_some(pos)
        }
    }
}

pub(crate) fn splice_top_level_fields(raw: &Bytes, updates: &[(&str, Vec<u8>)]) -> Bytes {
    if updates.is_empty() {
        return raw.clone();
    }
    let bytes = raw.as_ref();
    let Some(open) = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .filter(|&p| bytes[p] == b'{')
    else {
        return raw.clone();
    };
    let mut pos = skip_ws(bytes, open + 1);
    let is_empty = bytes.get(pos) == Some(&b'}');
    let mut replacements: Vec<(usize, usize, usize)> = Vec::new();
    let mut matched = vec![false; updates.len()];
    let mut fallback = false;
    if !is_empty {
        loop {
            pos = skip_ws(bytes, pos);
            let Some((key_end, escaped)) = scan_json_string(bytes, pos) else {
                fallback = true;
                break;
            };
            if escaped {
                fallback = true;
                break;
            }
            let key = &bytes[pos + 1..key_end - 1];
            let colon = skip_ws(bytes, key_end);
            if bytes.get(colon) != Some(&b':') {
                fallback = true;
                break;
            }
            let val_start = skip_ws(bytes, colon + 1);
            let Some(val_end) = scan_json_value_end(bytes, val_start) else {
                fallback = true;
                break;
            };
            if let Some(idx) = updates.iter().position(|(k, _)| k.as_bytes() == key) {
                if matched[idx] {
                    fallback = true;
                    break;
                }
                matched[idx] = true;
                replacements.push((val_start, val_end, idx));
            }
            let next = skip_ws(bytes, val_end);
            match bytes.get(next) {
                Some(b',') => pos = next + 1,
                Some(b'}') => break,
                _ => {
                    fallback = true;
                    break;
                }
            }
        }
    }
    if fallback {
        let Ok(mut v @ Value::Object(_)) = zenpie_x::json::from_slice::<Value>(bytes) else {
            return raw.clone();
        };
        if let Value::Object(ref mut map) = v {
            for (k, val_bytes) in updates {
                if let Ok(parsed) = zenpie_x::json::from_slice::<Value>(val_bytes) {
                    map.insert((*k).to_string(), parsed);
                }
            }
        }
        return Bytes::from(zenpie_x::json::to_vec(&v).unwrap_or_else(|_| raw.to_vec()));
    }
    replacements.sort_by_key(|(start, _, _)| *start);
    let mut out = Vec::with_capacity(bytes.len() + updates.len() * 24);
    out.extend_from_slice(&bytes[..open + 1]);
    let mut inserted_any = false;
    for (idx, (k, val_bytes)) in updates.iter().enumerate() {
        if !matched[idx] {
            if inserted_any {
                out.push(b',');
            }
            out.push(b'"');
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(br#"":"#);
            out.extend_from_slice(val_bytes);
            inserted_any = true;
        }
    }
    if inserted_any && !is_empty {
        out.push(b',');
    }
    let mut cursor = open + 1;
    for (vs, ve, idx) in replacements {
        out.extend_from_slice(&bytes[cursor..vs]);
        out.extend_from_slice(&updates[idx].1);
        cursor = ve;
    }
    out.extend_from_slice(&bytes[cursor..]);
    Bytes::from(out)
}

pub(crate) fn splice_top_level_model(raw: &Bytes, eff_model: &str) -> Bytes {
    let Ok(encoded_model) = zenpie_x::json::to_vec(&eff_model) else {
        return raw.clone();
    };
    splice_top_level_fields(raw, &[("model", encoded_model)])
}
