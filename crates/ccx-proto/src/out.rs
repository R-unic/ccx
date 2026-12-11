//! Lines we write to the CLI's stdin. Each returns one JSON line without the trailing newline.

use serde_json::{json, Value};

/// A user turn. `{"type":"user","message":{"role":"user","content":[{"type":"text","text":"…"}]}}`
pub fn user_message(text: &str) -> String {
    json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":text}]}}).to_string()
}

/// A user turn with image attachments: image blocks first (the API's `{"type":"image","source":{"type":"base64",..}}`),
/// then the text. `images` are `(media_type, base64 data)`.
pub fn user_message_with_images(text: &str, images: &[(String, String)]) -> String {
    if images.is_empty() {
        return user_message(text);
    }
    let mut content: Vec<Value> = images.iter().map(|(mt, data)| json!({"type":"image","source":{"type":"base64","media_type":mt,"data":data}})).collect();
    content.push(json!({"type":"text","text":text}));
    json!({"type":"user","message":{"role":"user","content":content}}).to_string()
}

pub fn interrupt(request_id: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"interrupt"}}).to_string()
}

/// Detach a running Bash call (Ctrl+B): the call returns a normal `tool_result` at once and the command keeps running,
/// its output going to a file. `None` backgrounds every running call. Verified against the real CLI (V4.2).
pub fn background_tasks(request_id: &str, tool_use_id: Option<&str>) -> String {
    let mut request = json!({"subtype":"background_tasks"});
    if let Some(id) = tool_use_id {
        request["tool_use_id"] = id.into();
    }
    json!({"type":"control_request","request_id":request_id,"request":request}).to_string()
}

/// Stop one running background task (a shell command or an agent), named by its id in `background_tasks_changed`.
/// The CLI tells Claude it was stopped; an unknown id is an error response.
pub fn stop_task(request_id: &str, task_id: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"stop_task","task_id":task_id}}).to_string()
}

/// Ask the CLI to name the session from `description` (it uses a small model). With `persist` the name is appended to
/// the session file as an `ai-title` line, like the interactive CLI does. The answer is a `control_response` with
/// `{"title": "..."}`. In SDK mode the CLI never titles a session on its own; the host has to ask.
pub fn generate_session_title(request_id: &str, description: &str, persist: bool) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"generate_session_title","description":description,"persist":persist}}).to_string()
}

/// Ask for the `/context` breakdown (system prompt, tools, memory files, skills, messages, buffer, free space).
/// `summary` answers from the last response's usage and local estimates; `full` makes a token-count API call per
/// category. Verified against CLI 2.1.337; the answer is a `control_response` with `categories`.
pub fn get_context_usage(request_id: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"get_context_usage","detail":"summary"}}).to_string()
}

/// Ask for every MCP server and its status now. The answer is a `control_response` with `mcpServers`.
pub fn mcp_status(request_id: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"mcp_status"}}).to_string()
}

/// Disconnect (`enabled: false`) or reconnect one MCP server. The CLI saves the choice for the project, so later
/// sessions there start with it. Verified against CLI 2.1.337; an unknown name is an error response.
pub fn mcp_toggle(request_id: &str, server: &str, enabled: bool) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"mcp_toggle","serverName":server,"enabled":enabled}}).to_string()
}

/// Say that this host shows held messages from other sessions to a person: they then carry a preview, and wait for an
/// answer ([`decide_held_peer_message`]) instead of expiring. Verified against CLI 2.1.337.
pub fn show_held_messages(request_id: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"set_peer_delivery","shows_held_messages":true}}).to_string()
}

/// A person's answer to a held message. Send it only for their own press.
pub fn decide_held_peer_message(request_id: &str, hold_id: &str, deliver: bool) -> String {
    let decision = if deliver { "deliver" } else { "drop" };
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"decide_held_peer_message","hold_id":hold_id,"decision":decision}}).to_string()
}

/// Rename the session, which also renames it for other sessions. The CLI saves it as the session's own title.
pub fn rename_session(request_id: &str, title: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"rename_session","title":title}}).to_string()
}

pub fn initialize(request_id: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"initialize"}}).to_string()
}

/// Allow once. `updated_input` must be the original tool input (the CLI re-validates it).
pub fn permission_allow(request_id: &str, updated_input: &Value) -> String {
    json!({"type":"control_response","response":{"subtype":"success","request_id":request_id,
        "response":{"behavior":"allow","updatedInput":updated_input}}})
    .to_string()
}

/// Allow and also apply permission updates (the CLI's own `permission_suggestions`, forwarded untouched), which is
/// how "allow for this session" works. With no updates this is identical to [`permission_allow`].
pub fn permission_allow_with(request_id: &str, updated_input: &Value, updated_permissions: &[Value]) -> String {
    if updated_permissions.is_empty() {
        return permission_allow(request_id, updated_input);
    }
    json!({"type":"control_response","response":{"subtype":"success","request_id":request_id,
        "response":{"behavior":"allow","updatedInput":updated_input,"updatedPermissions":updated_permissions}}})
    .to_string()
}

pub fn permission_deny(request_id: &str, message: &str) -> String {
    json!({"type":"control_response","response":{"subtype":"success","request_id":request_id,
        "response":{"behavior":"deny","message":message}}})
    .to_string()
}

/// Live model change, verified against the real CLI (fixtures/claude/set_options.jsonl). Takes effect on the next turn.
pub fn set_model(request_id: &str, model: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"set_model","model":model}}).to_string()
}

/// Live permission-mode change (`default`, `acceptEdits`, `plan`). Verified; takes effect on the next turn.
/// Turn Remote Control (continue this session from claude.ai or the phone app) on or off for the running process.
/// The success reply carries `session_url`; progress then arrives as `system/bridge_state` events.
pub fn remote_control(request_id: &str, enabled: bool) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"remote_control","enabled":enabled}}).to_string()
}

/// Turn fast mode on or off for the running process (`apply_flag_settings` with `fastMode`). Takes effect on the next request.
pub fn set_fast_mode(request_id: &str, on: bool) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"apply_flag_settings","settings":{"fastMode":on}}}).to_string()
}

pub fn set_permission_mode(request_id: &str, mode: &str) -> String {
    json!({"type":"control_request","request_id":request_id,"request":{"subtype":"set_permission_mode","mode":mode}}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_blocks_precede_the_text_and_no_images_is_the_plain_message() {
        assert_eq!(user_message_with_images("hi", &[]), user_message("hi"));
        let v: Value = serde_json::from_str(&user_message_with_images("hi", &[("image/png".into(), "AAAA".into())])).unwrap();
        let c = &v["message"]["content"];
        assert_eq!(c[0]["type"], "image");
        assert_eq!(c[0]["source"], json!({"type":"base64","media_type":"image/png","data":"AAAA"}));
        assert_eq!(c[1], json!({"type":"text","text":"hi"}));
    }

    #[test]
    fn background_tasks_names_the_call_or_all_of_them() {
        let v: Value = serde_json::from_str(&background_tasks("r1", Some("toolu_1"))).unwrap();
        assert_eq!(v["request"], json!({"subtype":"background_tasks","tool_use_id":"toolu_1"}));
        let v: Value = serde_json::from_str(&background_tasks("r2", None)).unwrap();
        assert_eq!(v["request"], json!({"subtype":"background_tasks"}));
    }

    #[test]
    fn stop_task_names_the_task() {
        let v: Value = serde_json::from_str(&stop_task("r1", "b1")).unwrap();
        assert_eq!(v["request"], json!({"subtype":"stop_task","task_id":"b1"}));
    }

    #[test]
    fn fast_mode_is_an_apply_flag_settings_request() {
        let v: Value = serde_json::from_str(&set_fast_mode("r1", true)).unwrap();
        assert_eq!(v["request"], json!({"subtype":"apply_flag_settings","settings":{"fastMode":true}}));
    }
}
