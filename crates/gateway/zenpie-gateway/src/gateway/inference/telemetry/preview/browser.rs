//! Browser input can contain credentials without a field called "password".
//! Apply the same rules to direct MCP calls, generated calls and replayed turns.
use std::borrow::Cow;
use zenpie_x::json::{Value, json};

fn tool(name: &str) -> &str {
    let name = name.trim();
    let name = name.rsplit_once("::").map_or(name, |(_, n)| n);
    name.rsplit_once("__").map_or(name, |(_, n)| n).trim()
}

/// Only known action identifiers may appear in status broadcasts and durable hop labels.
pub(in crate::gateway::inference) fn browser_action(args: &Value) -> Option<&str> {
    const ACTIONS: &[&str] = &[
        "tabs",
        "tab_new",
        "tab_select",
        "tab_close",
        "browsers",
        "use_browser",
        "navigate",
        "back",
        "forward",
        "reload",
        "snapshot",
        "click",
        "type",
        "press",
        "hover",
        "select",
        "scroll",
        "drag",
        "upload",
        "wait",
        "screenshot",
        "evaluate",
        "text",
        "console",
        "dialog",
        "record_start",
        "record_stop",
        "run",
    ];
    args["action"].as_str().filter(|s| ACTIONS.contains(s))
}

fn mask_arguments(value: &mut Value) {
    let Value::Object(fields) = value else {
        *value = json!("••••");
        return;
    };
    for (key, v) in fields {
        match key.as_str() {
            "url" => {
                let url = v.as_str().unwrap_or_default();
                *v = match url.split_once("://") {
                    Some((scheme @ ("http" | "https"), rest)) => {
                        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
                        let host = host.rsplit('@').next().unwrap_or_default();
                        json!(format!("{scheme}://{host}"))
                    }
                    _ => json!("••••"),
                };
            }
            "text" | "textGone" | "values" | "promptText" | "key" | "paths" | "script" | "code"
            | "args" | "session" => *v = json!("••••"),
            _ => {}
        }
    }
}

pub(super) fn safe_arguments<'a>(name: &str, text: &'a str) -> Cow<'a, str> {
    let kind = tool(name);
    if !matches!(kind, "browser" | "zenpie_call_tool") {
        return super::safe_text(text);
    }
    let Ok(mut value) = zenpie_x::json::from_str::<Value>(text) else {
        // The protocol inspector may have clipped a long input mid-string.
        return Cow::Borrowed("••••");
    };
    // The hub also accepts an encoded object and trims the nested tool name.
    if let Some(raw) = value.as_str() {
        let Ok(inner) = zenpie_x::json::from_str::<Value>(raw) else {
            return Cow::Borrowed("••••");
        };
        value = inner;
    }
    if kind == "browser" {
        mask_arguments(&mut value);
    } else if value["name"].as_str().is_some_and(|n| tool(n) == "browser")
        && let Some(args) = value.get_mut("arguments")
    {
        if let Some(raw) = args.as_str() {
            *args = zenpie_x::json::from_str(raw).unwrap_or(Value::Null);
        }
        mask_arguments(args);
    }
    super::mask_fields(&mut value);
    Cow::Owned(value.to_string())
}

pub(in crate::gateway::inference) fn mask_browser_calls(sections: &mut Value) {
    for section in sections.as_array_mut().into_iter().flatten() {
        for piece in section
            .get_mut("pieces")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if piece["role"] == "call"
                && let (Some(name), Some(text)) = (piece["name"].as_str(), piece["text"].as_str())
                && matches!(tool(name), "browser" | "zenpie_call_tool")
            {
                piece["text"] = Value::String(safe_arguments(name, text).into_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{OutputPreview, mcp_section};
    use super::*;

    #[test]
    fn browser_previews_hide_private_input_across_direct_streamed_and_replayed_calls() {
        let input = json!({"action":"type","ref":"e42","text":"private-value"});
        assert_eq!(browser_action(&input), Some("type"));
        assert_eq!(browser_action(&json!({"action":"private-value"})), None);
        let direct = mcp_section("arguments", "browser", &input);
        assert_eq!(direct["pieces"][0]["size"], input.to_string().len());
        let mut stream = OutputPreview::default();
        stream.observe(&json!({"type":"content_block_start",
            "content_block":{"type":"tool_use", "name":"mcp__zenpie__browser", "input":input}}));
        let mut replay = json!([{"kind":"chat","pieces":[
            {"role":"call","name":"zenpie_call_tool","text":json!({
                "name":"tool:tools-browser::browser", "arguments":input.to_string()
            }).to_string()},
            {"role":"user","text":"hello"}
        ]}]);
        mask_browser_calls(&mut replay);
        assert_eq!(replay[0]["pieces"][1]["text"], "hello");
        for payload in [direct, Value::Array(stream.sections()), replay] {
            let text = payload.to_string();
            assert!(text.contains("e42") && text.contains("type"));
            assert!(!text.contains("private-value"));
        }
        assert_eq!(input["text"], "private-value");
        for target in [
            "browser ",
            " tool:tools-browser::browser ",
            "mcp__zenpie__browser\t",
        ] {
            for arguments in [input.clone(), json!(input.to_string())] {
                let wrapped = json!({"name": target, "arguments": arguments}).to_string();
                let shown = safe_arguments("zenpie_call_tool", &wrapped);
                assert!(!shown.contains("private-value"));
                assert!(shown.contains("e42"));
            }
        }
        let mut wrapper = OutputPreview::default();
        let nested = json!({"name":"browser ", "arguments":input}).to_string();
        wrapper.observe(&json!({"type":"response.output_item.added","item":{
            "type":"function_call","name":"zenpie_call_tool","arguments":nested
        }}));
        let wrapped_preview = wrapper.sections();
        assert_eq!(wrapped_preview.len(), 1);
        assert!(!wrapped_preview[0].to_string().contains("private-value"));
        for raw in [
            r#"{"action":"run","code":"private-value","args":["private-value"]}"#,
            r#"{"action":"navigate","url":"https://test.invalid/private-value?q=private-value"}"#,
            r#"{"action":"type","text":"private-value"#,
        ] {
            assert!(!safe_arguments("browser", raw).contains("private-value"));
        }
    }

    #[test]
    fn browser_estimates_count_full_text_without_binary_data() {
        use super::super::browser_usage;
        let image = json!({"type":"image","mimeType":"image/png","data":"untallied"});
        let call = browser_usage("screenshot".into(), 7, &json!({"content":[image]}));
        assert_eq!(call.argument_tokens_est, 7);
        assert_eq!(call.image_count, 1);
        assert_eq!(call.result_tokens_est, None);
        let content = json!({"content":[{"type":"text","text":"t".repeat(9000)}, image, {"type":"text","text":"abcd"}]});
        let call = browser_usage("snapshot".into(), 8, &content);
        assert_eq!(call.result_tokens_est, Some(2252));
        assert_eq!(call.image_count, 1);
        assert_eq!(
            mcp_section("results", "browser", &content)["pieces"][0]["size"],
            9005
        );
    }

    #[test]
    fn screenshot_results_include_format_only() {
        let image = json!({"type":"image","mimeType":"image/png","data":"not-previewed"});
        let preview = mcp_section("results", "browser", &json!({"content":[image]}));
        assert_eq!(preview["pieces"], json!([{"role":"image", "text":"PNG"}]));
        let mixed = mcp_section(
            "results",
            "browser",
            &json!({"content":[{"type":"text","text":"page"}, image]}),
        );
        assert_eq!(mixed["pieces"][0]["text"], "page");
        assert_eq!(mixed["pieces"][1]["role"], "image");
        assert!(!mixed.to_string().contains("not-previewed"));
    }
}
