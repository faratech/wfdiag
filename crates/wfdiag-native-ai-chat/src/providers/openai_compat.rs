//! Shared `/v1/chat/completions` client for every OpenAI-compatible target:
//! cloud `OpenAI` chat, the user-configured custom endpoint (`OpenRouter`, Groq,
//! Gemini's compat layer, …), Ollama, and Foundry Local chat.
//!
//! Generic providers do NOT serve `/v1/responses`, so chat AND one-shots both
//! go through chat completions. No token cap is sent: `OpenAI`'s current models reject the
//! legacy `max_tokens` while several compat servers don't know
//! `max_completion_tokens` — prompts are budgeted on our side instead.

use super::{
    ChatMessage, ChatRequest, ChatRole, ChatTurn, FinishReason, ResolvedProviderConfig, ToolCall,
    ToolSpec,
};
use crate::ai_service::AIProvider;
use async_openai::{
    Client,
    config::OpenAIConfig,
    types::chat::{
        ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls,
        ChatCompletionRequestAssistantMessage, ChatCompletionRequestAssistantMessageContent,
        ChatCompletionRequestMessage, ChatCompletionRequestSystemMessage,
        ChatCompletionRequestSystemMessageContent, ChatCompletionRequestToolMessage,
        ChatCompletionRequestToolMessageContent, ChatCompletionRequestUserMessage,
        ChatCompletionRequestUserMessageContent, ChatCompletionTool, ChatCompletionTools,
        CreateChatCompletionRequestArgs, FinishReason as OpenAIFinishReason, FunctionCall,
        FunctionObject, ReasoningEffort,
    },
};
use futures::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

/// Map provider-neutral messages onto chat-completions request messages.
pub(crate) fn to_openai_messages(
    system: Option<&str>,
    messages: &[ChatMessage],
) -> Vec<ChatCompletionRequestMessage> {
    let mut out = Vec::with_capacity(messages.len() + 1);
    if let Some(system) = system.filter(|s| !s.is_empty()) {
        out.push(ChatCompletionRequestMessage::System(
            ChatCompletionRequestSystemMessage {
                content: ChatCompletionRequestSystemMessageContent::Text(system.to_string()),
                name: None,
            },
        ));
    }
    for message in messages {
        match message.role {
            ChatRole::System => out.push(ChatCompletionRequestMessage::System(
                ChatCompletionRequestSystemMessage {
                    content: ChatCompletionRequestSystemMessageContent::Text(
                        message.content.clone(),
                    ),
                    name: None,
                },
            )),
            ChatRole::User => out.push(ChatCompletionRequestMessage::User(
                ChatCompletionRequestUserMessage {
                    content: ChatCompletionRequestUserMessageContent::Text(message.content.clone()),
                    name: None,
                },
            )),
            ChatRole::Assistant => {
                let tool_calls = if message.tool_calls.is_empty() {
                    None
                } else {
                    Some(
                        message
                            .tool_calls
                            .iter()
                            .map(|call| {
                                ChatCompletionMessageToolCalls::Function(
                                    ChatCompletionMessageToolCall {
                                        id: call.id.clone(),
                                        function: FunctionCall {
                                            name: call.name.clone(),
                                            arguments: call.arguments.to_string(),
                                        },
                                    },
                                )
                            })
                            .collect(),
                    )
                };
                out.push(ChatCompletionRequestMessage::Assistant(
                    ChatCompletionRequestAssistantMessage {
                        content: if message.content.is_empty() {
                            None
                        } else {
                            Some(ChatCompletionRequestAssistantMessageContent::Text(
                                message.content.clone(),
                            ))
                        },
                        tool_calls,
                        ..Default::default()
                    },
                ));
            }
            ChatRole::Tool => out.push(ChatCompletionRequestMessage::Tool(
                ChatCompletionRequestToolMessage {
                    content: ChatCompletionRequestToolMessageContent::Text(message.content.clone()),
                    tool_call_id: message.tool_call_id.clone().unwrap_or_default(),
                },
            )),
        }
    }
    out
}

/// Map provider-neutral tool specs onto chat-completions function tools.
pub(crate) fn to_openai_tools(tools: &[ToolSpec], strict: bool) -> Vec<ChatCompletionTools> {
    tools
        .iter()
        .map(|tool| {
            ChatCompletionTools::Function(ChatCompletionTool {
                function: FunctionObject {
                    name: tool.name.clone(),
                    description: Some(tool.description.clone()),
                    // The strict transform lives HERE, in the one transport
                    // that requires it: nullable-ize optional properties and
                    // list every property in `required`. The canonical specs
                    // stay single-typed so providers with typed-enum schemas
                    // (Gemini) receive shapes they accept, and non-OpenAI
                    // compat servers keep the untouched wire shape.
                    parameters: Some(if strict {
                        strict_strictify(&tool.parameters)
                    } else {
                        tool.parameters.clone()
                    }),
                    strict: strict.then_some(true),
                },
            })
        })
        .collect()
}

/// `OpenAI` strict mode requires `additionalProperties: false` and every
/// property in `required`. Optional values are expressed as a nullable type
/// array, which only this transport ever sees.
pub(crate) fn strict_strictify(parameters: &Value) -> Value {
    let mut schema = parameters.clone();
    let existing_required: Vec<String> = schema
        .get("required")
        .and_then(Value::as_array)
        .map_or_default(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect()
        });
    let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) else {
        return schema;
    };
    let mut required = existing_required;
    for (name, property) in properties.iter_mut() {
        let already_nullable = property
            .get("type")
            .and_then(Value::as_array)
            .is_some_and(|types| types.iter().any(|t| t.as_str() == Some("null")));
        if !already_nullable
            && required.iter().all(|entry| entry != name)
            && let Some(base) = property
                .get("type")
                .and_then(Value::as_str)
                .map(str::to_string)
        {
            property["type"] = json!([base, "null"]);
        }
        if !required.iter().any(|entry| entry == name) {
            required.push(name.clone());
        }
    }
    schema["required"] = json!(required);
    schema
}

/// GPT-5.6 function tools on Chat Completions require effective reasoning
/// `none`. Keep this scoped to `OpenAI`: compatibility servers may reject the
/// field even when a user-defined model happens to share the same prefix.
fn requires_none_reasoning(provider: AIProvider, model: &str, has_tools: bool) -> bool {
    provider == AIProvider::OpenAI && has_tools && model.starts_with("gpt-5.6")
}

fn openai_config(provider: AIProvider, cfg: &ResolvedProviderConfig) -> OpenAIConfig {
    let mut config = OpenAIConfig::new();
    match cfg.api_key.as_deref().filter(|k| !k.is_empty()) {
        Some(key) => config = config.with_api_key(key),
        // Local servers ignore the key but the Authorization header must parse
        None if provider != AIProvider::OpenAI => config = config.with_api_key("not-needed"),
        None => {}
    }
    if let Some(endpoint) = cfg.endpoint.as_deref() {
        config = config.with_api_base(format!("{endpoint}/v1"));
    }
    config
}

fn client_for(provider: AIProvider, cfg: &ResolvedProviderConfig) -> Client<OpenAIConfig> {
    Client::build(
        wfdiag_native_ai_provider::shared_http_client().clone(),
        openai_config(provider, cfg),
    )
}

fn shared_one_shot_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        wfdiag_native_ai_provider::http_client_builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("static reqwest client configuration")
    })
}

/// One-shots have no outer turn deadline to bound them (unlike `chat_stream`,
/// which owns the 180 s turn budget), so the transport itself carries the same
/// 120 s cap as the native Anthropic/Gemini/DeepSeek one-shot requests.
/// Without it, a server that accepts the connection and never responds hangs
/// the analysis/fix-plan worker until the user cancels.
fn one_shot_client(provider: AIProvider, cfg: &ResolvedProviderConfig) -> Client<OpenAIConfig> {
    Client::build(
        shared_one_shot_http_client().clone(),
        openai_config(provider, cfg),
    )
}

fn map_finish(reason: OpenAIFinishReason, has_tool_calls: bool) -> FinishReason {
    match reason {
        OpenAIFinishReason::ToolCalls | OpenAIFinishReason::FunctionCall => FinishReason::ToolUse,
        OpenAIFinishReason::Length => FinishReason::MaxTokens,
        OpenAIFinishReason::ContentFilter => FinishReason::Refusal,
        // Some compat servers report "stop" even when tool calls are present
        OpenAIFinishReason::Stop if has_tool_calls => FinishReason::ToolUse,
        OpenAIFinishReason::Stop => FinishReason::Stop,
    }
}

fn require_one_shot_text(
    finish: Option<OpenAIFinishReason>,
    refusal: Option<&str>,
    content: Option<String>,
) -> Result<String, String> {
    if let Some(refusal) = refusal.filter(|text| !text.trim().is_empty()) {
        return Err(format!("The model declined to answer: {refusal}"));
    }
    match finish {
        Some(OpenAIFinishReason::Stop) => content
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| "The model completed without returning any text".to_string()),
        Some(OpenAIFinishReason::Length) => {
            Err("The model response was truncated before completion".to_string())
        }
        Some(OpenAIFinishReason::ContentFilter) => {
            Err("The model response was blocked by content filtering".to_string())
        }
        Some(OpenAIFinishReason::ToolCalls | OpenAIFinishReason::FunctionCall) => {
            Err("The model unexpectedly requested a tool during one-shot analysis".to_string())
        }
        None => Err("The model response ended without a finish reason".to_string()),
    }
}

fn finish_streamed_turn(
    provider: AIProvider,
    text: String,
    refusal: String,
    finish: Option<OpenAIFinishReason>,
    pending: BTreeMap<u32, (Option<String>, String, String)>,
    actual_models: Vec<String>,
) -> Result<ChatTurn, String> {
    let finish = finish
        .ok_or_else(|| format!("{provider} stream ended without a terminal finish reason"))?;
    let mut tool_calls = Vec::with_capacity(pending.len());
    for (index, (id, name, arguments)) in pending.into_values().enumerate() {
        if name.trim().is_empty() {
            return Err(format!("{provider} returned a tool call without a name"));
        }
        let id = match id.filter(|id| !id.trim().is_empty()) {
            Some(id) => id,
            None if provider == AIProvider::OpenAI => {
                return Err("OpenAI returned a tool call without an id".to_string());
            }
            None => format!("{name}#{index}"),
        };
        // A tool that takes no arguments may be streamed with an empty
        // argument string; read that as `{}`, like the other providers do.
        let arguments = if arguments.trim().is_empty() {
            "{}"
        } else {
            arguments.as_str()
        };
        let arguments: serde_json::Value = serde_json::from_str(arguments).map_err(|error| {
            format!("{provider} returned invalid JSON arguments for {name}: {error}")
        })?;
        if !arguments.is_object() {
            return Err(format!(
                "{provider} returned non-object arguments for {name}"
            ));
        }
        tool_calls.push(ToolCall {
            id,
            name,
            arguments,
        });
    }

    let finished = if refusal.trim().is_empty() {
        map_finish(finish, !tool_calls.is_empty())
    } else {
        FinishReason::Refusal
    };
    if finished == FinishReason::Refusal && refusal.trim().is_empty() {
        return Err(format!(
            "{provider} blocked the response with content filtering"
        ));
    }
    if text.trim().is_empty() && tool_calls.is_empty() && finished != FinishReason::Refusal {
        return Err(format!("{provider} completed without text or tool calls"));
    }
    Ok(ChatTurn {
        text: if finished == FinishReason::Refusal && text.trim().is_empty() {
            refusal
        } else {
            text
        },
        tool_calls,
        finished,
        actual_models,
        provider_replay: None,
    })
}

fn friendly_error(
    provider: AIProvider,
    cfg: &ResolvedProviderConfig,
    error: impl std::fmt::Display,
) -> String {
    let detail = error.to_string();
    let hint = if mid_stream_close(&detail) {
        local_server_closed_hint(provider, cfg.model.as_deref().unwrap_or_default())
    } else if detail.contains("401") || detail.contains("Unauthorized") {
        " Check the API key in Settings.".to_string()
    } else if detail.contains("404") || detail.contains("model_not_found") {
        " Check that the configured model name exists on this endpoint.".to_string()
    } else if detail.contains("429") {
        " Rate limit exceeded — wait a moment and retry.".to_string()
    } else {
        String::new()
    };
    format!("{provider} error: {detail}.{hint}")
}

/// A transport failure while the response body was already streaming.
///
/// Foundry Local is the known offender: its streaming endpoint commits
/// `200 text/event-stream` and *then* throws an unhandled server-side
/// exception when the requested model is not loaded, so Kestrel closes the
/// chunked body and the client sees a bare decode error with no status to
/// react to.
fn mid_stream_close(detail: &str) -> bool {
    detail.contains("error decoding response body") || detail.contains("connection closed")
}

/// What the user can actually do when a local server dies mid-stream.
fn local_server_closed_hint(provider: AIProvider, model: &str) -> String {
    match provider {
        AIProvider::FoundryLocal if model.is_empty() => {
            " The Foundry Local service closed the connection before responding — the \
             requested model is probably not downloaded yet; 'foundry model list' shows what \
             is downloaded."
                .to_string()
        }
        AIProvider::FoundryLocal => format!(
            " The Foundry Local service closed the connection before responding — model \
             '{model}' is probably not downloaded yet. Run 'foundry model download {model}' \
             or pick a downloaded model in Settings."
        ),
        AIProvider::Ollama if model.is_empty() => {
            " The Ollama server closed the connection before responding — the requested \
             model is probably not pulled yet."
                .to_string()
        }
        AIProvider::Ollama => format!(
            " The Ollama server closed the connection before responding — model '{model}' is \
             probably not pulled yet ('ollama pull {model}')."
        ),
        _ => " The server closed the connection before completing the response.".to_string(),
    }
}

/// One-shot analysis through chat completions (system + single user message).
pub async fn one_shot(
    provider: AIProvider,
    cfg: &ResolvedProviderConfig,
    system: &str,
    prompt: &str,
) -> Result<String, String> {
    let request = ChatRequest {
        system: Some(system.to_string()),
        messages: vec![ChatMessage::user(prompt)],
        tools: Vec::new(),
        max_tokens: None,
    };
    let client = one_shot_client(provider, cfg);
    let chat_request = CreateChatCompletionRequestArgs::default()
        .model(cfg.model_or_err(provider)?)
        .messages(to_openai_messages(
            request.system.as_deref(),
            &request.messages,
        ))
        .build()
        .map_err(|e| format!("Failed to build request: {e}"))?;

    let response = client
        .chat()
        .create(chat_request)
        .await
        .map_err(|e| friendly_error(provider, cfg, e))?;

    let choice = response
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| format!("{provider} returned no completion choices"))?;
    require_one_shot_text(
        choice.finish_reason,
        choice.message.refusal.as_deref(),
        choice.message.content,
    )
}

/// Streaming chat with optional tools. Text deltas go through `tx`; tool-call
/// fragments are accumulated by index and returned complete in the final turn.
pub async fn chat_stream(
    provider: AIProvider,
    cfg: &ResolvedProviderConfig,
    req: &ChatRequest,
    tx: mpsc::Sender<String>,
) -> Result<ChatTurn, String> {
    let client = client_for(provider, cfg);
    let mut args = CreateChatCompletionRequestArgs::default();
    let model = cfg.model_or_err(provider)?;
    args.model(model)
        .messages(to_openai_messages(req.system.as_deref(), &req.messages));
    let include_tools = if provider == AIProvider::Ollama && !req.tools.is_empty() {
        let endpoint = cfg.endpoint_or_err(provider)?;
        let model = cfg.model_or_err(provider)?;
        // A transient capability-probe failure must not abort the whole turn
        // (owner decision on #396): degrade to tool-less for this turn.
        // Only successes are cached, so the next turn re-probes.
        super::ollama::model_supports_tools(endpoint, model)
            .await
            .unwrap_or(false)
    } else {
        true
    };
    if !req.tools.is_empty() && include_tools {
        args.tools(to_openai_tools(&req.tools, provider == AIProvider::OpenAI));
        if requires_none_reasoning(provider, model, true) {
            args.reasoning_effort(ReasoningEffort::None);
        }
    }
    let chat_request = args
        .build()
        .map_err(|e| format!("Failed to build request: {e}"))?;

    let mut stream = client
        .chat()
        .create_stream(chat_request)
        .await
        .map_err(|e| friendly_error(provider, cfg, e))?;

    let mut text = String::new();
    let mut finish: Option<OpenAIFinishReason> = None;
    let mut refusal = String::new();
    let mut actual_models = Vec::new();
    // index -> (id, name, accumulated argument JSON fragments)
    let mut pending: BTreeMap<u32, (Option<String>, String, String)> = BTreeMap::new();
    let mut response_bytes = 0;

    while let Some(item) = stream.next().await {
        let chunk = item.map_err(|e| friendly_error(provider, cfg, e))?;
        super::sse::charge_response_bytes(&mut response_bytes, chunk.model.len())?;
        if !chunk.model.trim().is_empty()
            && !actual_models.iter().any(|model| model == &chunk.model)
        {
            actual_models.push(chunk.model.clone());
        }
        let Some(choice) = chunk.choices.into_iter().next() else {
            continue;
        };
        if let Some(content) = choice.delta.content
            && !content.is_empty()
        {
            super::sse::charge_response_bytes(&mut response_bytes, content.len())?;
            text.push_str(&content);
            // try_send keeps SSE consumption non-blocking like the other
            // transports: a blocking send would park this future forever if
            // the engine ever stops draining mid-turn (see sse.rs).
            let _ = tx.try_send(content);
            // Yield so the engine's `biased` `select!` drains the 256-slot
            // delta channel instead of dropping chunks during fast local bursts.
            tokio::task::yield_now().await;
        }
        if let Some(delta) = choice.delta.refusal
            && !delta.is_empty()
        {
            // Accumulate only: the engine re-emits refusals as a single
            // "The provider refused this request: …" message, so streaming
            // these deltas too would show the text twice.
            super::sse::charge_response_bytes(&mut response_bytes, delta.len())?;
            refusal.push_str(&delta);
        }
        if let Some(fragments) = choice.delta.tool_calls {
            for fragment in fragments {
                // Charge even empty/new records so fabricated indexes cannot
                // build an unbounded map without emitting argument text.
                super::sse::charge_response_bytes(&mut response_bytes, 64)?;
                let entry = pending.entry(fragment.index).or_default();
                if let Some(id) = fragment.id {
                    super::sse::charge_response_bytes(&mut response_bytes, id.len())?;
                    entry.0 = Some(id);
                }
                if let Some(function) = fragment.function {
                    if let Some(name) = function.name {
                        super::sse::charge_response_bytes(&mut response_bytes, name.len())?;
                        entry.1.push_str(&name);
                    }
                    if let Some(arguments) = function.arguments {
                        super::sse::charge_response_bytes(&mut response_bytes, arguments.len())?;
                        entry.2.push_str(&arguments);
                    }
                }
            }
        }
        if let Some(reason) = choice.finish_reason {
            finish = Some(reason);
        }
    }

    finish_streamed_turn(provider, text, refusal, finish, pending, actual_models)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_tools_nullable_optional_properties_and_require_them_all() {
        // The canonical specs are single-typed (Gemini-safe); the OpenAI
        // strict transform must nullable-ize optional properties and list
        // every property in required, or the request 400s before any turn.
        let catalog = crate::bounded_tools::BoundedToolCatalog::new(vec![], vec![]);
        for spec in catalog.specs() {
            let strict = strict_strictify(&spec.parameters);
            let properties = strict["properties"].as_object().expect("props object");
            let required: std::collections::BTreeSet<&str> = strict["required"]
                .as_array()
                .expect("required list")
                .iter()
                .map(|value| value.as_str().expect("required entries are strings"))
                .collect();
            for name in properties.keys() {
                assert!(
                    required.contains(name.as_str()),
                    "{}: strict mode would 400 - {name:?} is not required",
                    spec.name
                );
            }
        }
    }

    use serde_json::json;

    fn spec() -> ToolSpec {
        ToolSpec {
            name: "run_diagnostic".into(),
            description: "Run a diagnostic".into(),
            parameters: json!({"type": "object", "properties": {"task_id": {"type": "string"}}}),
        }
    }

    #[test]
    fn gpt_5_6_openai_tools_require_none_reasoning() {
        assert!(requires_none_reasoning(
            AIProvider::OpenAI,
            "gpt-5.6-sol",
            true
        ));
        assert!(requires_none_reasoning(
            AIProvider::OpenAI,
            "gpt-5.6-terra",
            true
        ));
        assert!(!requires_none_reasoning(
            AIProvider::OpenAI,
            "gpt-5.6-luna",
            false
        ));
        assert!(!requires_none_reasoning(
            AIProvider::CustomOpenAI,
            "gpt-5.6-sol",
            true
        ));
    }

    #[test]
    fn messages_map_to_wire_roles_with_tool_round_trip() {
        let messages = vec![
            ChatMessage::user("check my disk"),
            ChatMessage::assistant_with_tools(
                "",
                vec![ToolCall {
                    id: "call_1".into(),
                    name: "run_diagnostic".into(),
                    arguments: json!({"task_id": "logical_disk"}),
                }],
            ),
            ChatMessage::tool_result("call_1", "run_diagnostic", "C: 80% free"),
            ChatMessage::assistant("Your disk is fine."),
        ];
        let wire = serde_json::to_value(to_openai_messages(Some("be brief"), &messages)).unwrap();
        let arr = wire.as_array().unwrap();

        assert_eq!(arr[0]["role"], "system");
        assert_eq!(arr[0]["content"], "be brief");
        assert_eq!(arr[1]["role"], "user");
        // Assistant tool-call turn: no content key, function call serialized
        assert_eq!(arr[2]["role"], "assistant");
        assert_eq!(arr[2]["tool_calls"][0]["type"], "function");
        assert_eq!(arr[2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(
            arr[2]["tool_calls"][0]["function"]["name"],
            "run_diagnostic"
        );
        // Tool result correlates by tool_call_id
        assert_eq!(arr[3]["role"], "tool");
        assert_eq!(arr[3]["tool_call_id"], "call_1");
        assert_eq!(arr[3]["content"], "C: 80% free");
        assert_eq!(arr[4]["role"], "assistant");
        assert_eq!(arr[4]["content"], "Your disk is fine.");
    }

    #[test]
    fn tools_serialize_as_function_declarations() {
        let wire = serde_json::to_value(to_openai_tools(&[spec()], true)).unwrap();
        assert_eq!(wire[0]["type"], "function");
        assert_eq!(wire[0]["function"]["name"], "run_diagnostic");
        assert_eq!(wire[0]["function"]["parameters"]["type"], "object");
        assert_eq!(wire[0]["function"]["strict"], true);
    }

    #[test]
    fn finish_reason_maps_tool_calls_and_server_quirks() {
        assert_eq!(
            map_finish(OpenAIFinishReason::ToolCalls, true),
            FinishReason::ToolUse
        );
        assert_eq!(
            map_finish(OpenAIFinishReason::Length, false),
            FinishReason::MaxTokens
        );
        // Compat servers sometimes say "stop" while still returning tool calls
        assert_eq!(
            map_finish(OpenAIFinishReason::Stop, true),
            FinishReason::ToolUse
        );
        assert_eq!(
            map_finish(OpenAIFinishReason::Stop, false),
            FinishReason::Stop
        );
    }

    #[test]
    fn a_tool_streamed_with_empty_arguments_gets_an_empty_object() {
        let mut pending = BTreeMap::new();
        pending.insert(
            0,
            (
                Some("call_1".into()),
                "get_scan_summary".into(),
                String::new(),
            ),
        );
        let turn = finish_streamed_turn(
            AIProvider::CustomOpenAI,
            String::new(),
            String::new(),
            Some(OpenAIFinishReason::ToolCalls),
            pending,
            Vec::new(),
        )
        .unwrap();
        assert_eq!(turn.tool_calls.len(), 1);
        assert_eq!(turn.tool_calls[0].arguments, serde_json::json!({}));
    }

    #[test]
    fn rejects_malformed_tool_arguments_and_missing_terminal_reason() {
        let mut pending = BTreeMap::new();
        pending.insert(
            0,
            (
                Some("call_1".into()),
                "run_diagnostic".into(),
                "{not json".into(),
            ),
        );
        assert!(
            finish_streamed_turn(
                AIProvider::OpenAI,
                String::new(),
                String::new(),
                Some(OpenAIFinishReason::ToolCalls),
                pending,
                Vec::new(),
            )
            .unwrap_err()
            .contains("invalid JSON")
        );
        assert!(
            finish_streamed_turn(
                AIProvider::OpenAI,
                "partial".into(),
                String::new(),
                None,
                BTreeMap::new(),
                Vec::new(),
            )
            .unwrap_err()
            .contains("terminal finish reason")
        );
    }

    #[test]
    fn refusal_is_not_an_empty_success() {
        let turn = finish_streamed_turn(
            AIProvider::OpenAI,
            String::new(),
            "I cannot help with that.".into(),
            Some(OpenAIFinishReason::Stop),
            BTreeMap::new(),
            vec!["gpt-5.6-sol".into()],
        )
        .unwrap();
        assert_eq!(turn.finished, FinishReason::Refusal);
        assert_eq!(turn.text, "I cannot help with that.");
        assert_eq!(turn.actual_models, vec!["gpt-5.6-sol"]);
    }

    fn config_with(model: &str) -> ResolvedProviderConfig {
        ResolvedProviderConfig {
            chatgpt_session: None,
            endpoint: Some("http://127.0.0.1:61341".into()),
            model: Some(model.into()),
            ..Default::default()
        }
    }

    const FOUNDRY_MID_STREAM_CLOSE: &str =
        "stream failed: EventStream error: Transport error: error decoding response body";

    #[test]
    fn foundry_mid_stream_close_points_at_the_model_download() {
        let message = friendly_error(
            AIProvider::FoundryLocal,
            &config_with("phi-4-mini"),
            FOUNDRY_MID_STREAM_CLOSE,
        );
        assert!(message.contains("closed the connection"));
        assert!(message.contains("foundry model download phi-4-mini"));
        // The raw chain stays in the message for support diagnostics.
        assert!(message.contains("error decoding response body"));
    }

    #[test]
    fn ollama_mid_stream_close_suggests_a_pull() {
        let message = friendly_error(
            AIProvider::Ollama,
            &config_with("qwen3:8b"),
            FOUNDRY_MID_STREAM_CLOSE,
        );
        assert!(message.contains("closed the connection"));
        assert!(message.contains("ollama pull qwen3:8b"));
    }

    #[test]
    fn cloud_mid_stream_close_stays_generic_and_other_hints_survive() {
        let cfg = config_with("gpt-5.6-sol");
        let generic = friendly_error(AIProvider::OpenAI, &cfg, FOUNDRY_MID_STREAM_CLOSE);
        assert!(generic.contains("closed the connection"));
        assert!(!generic.contains("download") && !generic.contains("pull"));
        let auth = friendly_error(AIProvider::OpenAI, &cfg, "401 Unauthorized");
        assert!(auth.contains("Check the API key in Settings."));
    }

    #[test]
    fn mid_stream_close_hints_survive_an_unresolved_model_name() {
        let message = friendly_error(
            AIProvider::FoundryLocal,
            &ResolvedProviderConfig::default(),
            FOUNDRY_MID_STREAM_CLOSE,
        );
        assert!(message.contains("foundry model list"));
        assert!(!message.contains("download ''"));
    }
}
