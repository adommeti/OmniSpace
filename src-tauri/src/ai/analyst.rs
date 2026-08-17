//! The grounded question-answering loop (PRD FR-1104 … FR-1107).
//!
//! One turn is: send the question with the read-only tool declarations, service
//! whatever the model asks for, send the results back, repeat until it answers.
//! The loop is bounded three ways — rounds, total tool-result bytes, and
//! cancellation — because none of them is bounded by the model.
//!
//! A tool that fails does not abort the turn. Its error goes back as the tool's
//! result so the model can report it: "that folder is not in this scan" is a
//! better answer than a failed request, and it keeps the failure inside the
//! grounding contract instead of turning it into a dialog.

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::AppResult;

use super::prompt::{system_messages, ChatContext};
use super::provider::{ChatMessage, ChatRequest, ChatSink, ChatUsage, ToolCall};
use super::tools::limits::{MAX_TOOL_CALLS_PER_TURN, MAX_TOOL_RESULT_TOTAL_BYTES};
use super::tools::ToolInvocation;
use super::{ai_error, AiService, ReadOnlyToolRegistry};

/// Receives everything the UI shows while an answer is being produced.
pub trait AnalystSink: Send + Sync {
    /// A fragment of the answer text.
    fn delta(&self, text: &str);
    /// A tool finished. Carries the chip the UI turns into a link.
    fn tool(&self, invocation: &ToolInvocation);
}

/// Sink for callers that only want the finished answer.
pub struct DiscardAnalystSink;

impl AnalystSink for DiscardAnalystSink {
    fn delta(&self, _text: &str) {}
    fn tool(&self, _invocation: &ToolInvocation) {}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalystAnswer {
    pub content: String,
    pub tool_invocations: Vec<ToolInvocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ChatUsage>,
    /// The loop hit its round or byte ceiling and answered with what it had.
    pub evidence_truncated: bool,
}

/// Bridges the provider's text sink onto the analyst sink. Text a model emits
/// before asking for a tool ("let me check the owners") is forwarded too: it is
/// part of the answer as the user experiences it.
struct TextRelay<'a>(&'a dyn AnalystSink);

impl ChatSink for TextRelay<'_> {
    fn delta(&self, text: &str) {
        self.0.delta(text);
    }
}

impl AiService {
    /// Answer one question against the scan index.
    ///
    /// `history` is the prior conversation (user and assistant turns only); the
    /// system rules and the context block are prepended here so a caller cannot
    /// omit them.
    pub fn ask(
        &self,
        registry: &ReadOnlyToolRegistry,
        context: &ChatContext,
        history: Vec<ChatMessage>,
        question: &str,
        now_ms: i64,
        sink: &dyn AnalystSink,
    ) -> AppResult<AnalystAnswer> {
        let config = self.config()?;
        if !config.enabled {
            return Err(ai_error(
                "AI_DISABLED",
                "The AI analyst is switched off in Settings.",
            ));
        }
        if question.trim().is_empty() {
            return Err(ai_error("AI_EMPTY_QUESTION", "Ask a question first."));
        }
        let credentials = self.credentials()?;
        let specs = registry.specs();

        let mut messages = system_messages(context, now_ms);
        messages.extend(history);
        messages.push(ChatMessage::user(question));

        let mut invocations: Vec<ToolInvocation> = Vec::new();
        let mut spent_bytes = 0usize;
        let mut evidence_truncated = false;

        let cancel = self.begin_request();
        let outcome = (|| {
            for round in 0..=MAX_TOOL_CALLS_PER_TURN {
                // The last round goes out with no tools at all, so the model
                // has to answer from the evidence rather than asking for more.
                let out_of_budget =
                    round == MAX_TOOL_CALLS_PER_TURN || spent_bytes >= MAX_TOOL_RESULT_TOTAL_BYTES;
                let mut request =
                    ChatRequest::new(config.model.clone(), messages.clone()).streaming();
                if !out_of_budget {
                    request = request.with_tools(specs.clone());
                }

                let completion =
                    self.provider_ref()
                        .chat(&credentials, &request, &TextRelay(sink), &cancel)?;

                if completion.tool_calls.is_empty() || out_of_budget {
                    if out_of_budget && !completion.tool_calls.is_empty() {
                        evidence_truncated = true;
                    }
                    return Ok(AnalystAnswer {
                        content: completion.content,
                        tool_invocations: invocations,
                        usage: completion.usage,
                        evidence_truncated,
                    });
                }

                messages.push(ChatMessage::tool_requests(
                    completion.content.clone(),
                    completion.tool_calls.clone(),
                ));
                for call in &completion.tool_calls {
                    let invocation = service_call(registry, call);
                    let encoded = serde_json::to_string(&invocation.result)
                        .unwrap_or_else(|_| "{}".to_string());
                    spent_bytes = spent_bytes.saturating_add(encoded.len());
                    messages.push(ChatMessage::tool_result(call.id.clone(), encoded));
                    sink.tool(&invocation);
                    invocations.push(invocation);
                }
                if spent_bytes >= MAX_TOOL_RESULT_TOTAL_BYTES {
                    evidence_truncated = true;
                }
            }
            // `for` above always returns on its final iteration.
            Err(ai_error(
                "AI_NO_ANSWER",
                "The provider did not produce an answer.",
            ))
        })();
        self.end_request(&cancel);
        outcome
    }
}

/// Run one tool call, turning any failure into a result the model can report.
fn service_call(registry: &ReadOnlyToolRegistry, call: &ToolCall) -> ToolInvocation {
    let arguments: serde_json::Value = if call.arguments.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&call.arguments).unwrap_or(serde_json::Value::Null)
    };

    let Some(tool) = registry.get(&call.name) else {
        // Includes every mutation verb a model might invent: there is nothing
        // registered under those names, so this is the only path they reach.
        return ToolInvocation {
            tool: call.name.clone(),
            arguments,
            result: json!({
                "error": "UNKNOWN_TOOL",
                "message": format!(
                    "There is no tool called `{}`. The available tools only read the scan index; \
                     none of them can change anything on disk.",
                    call.name
                ),
                "availableTools": registry.names(),
            }),
            chip: None,
        };
    };

    if arguments.is_null() {
        return ToolInvocation {
            tool: call.name.clone(),
            arguments: json!(call.arguments),
            result: json!({
                "error": "AI_TOOL_ARGUMENTS",
                "message": "The arguments were not valid JSON. Call the tool again with an object \
                            matching its schema.",
            }),
            chip: None,
        };
    }

    match tool.call(arguments.clone()) {
        Ok(outcome) => ToolInvocation {
            tool: call.name.clone(),
            arguments,
            result: outcome.result,
            chip: outcome.chip,
        },
        Err(error) => ToolInvocation {
            tool: call.name.clone(),
            arguments,
            result: json!({
                "error": error.code,
                "message": error.message,
                "details": error.details,
                "path": error.path,
            }),
            chip: None,
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::ai::fake::FakeProvider;
    use crate::ai::tools::{build_registry, testing, tool_names};
    use crate::ai::{AiProvider, AiSettingsPatch};
    use crate::db::{AppDirs, CatalogDb};
    use crate::domain::ScanId;
    use crate::security::{InMemorySecretStore, SecretStore};

    fn registry() -> ReadOnlyToolRegistry {
        build_registry(testing::context())
    }

    struct Harness {
        service: AiService,
        provider: Arc<FakeProvider>,
        _tmp: tempfile::TempDir,
    }

    /// A configured, enabled service backed by the scripted provider, so a turn
    /// runs end to end without a socket.
    fn harness() -> Harness {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
        dirs.ensure().unwrap();
        let catalog = Arc::new(Mutex::new(CatalogDb::open(dirs.catalog_db()).unwrap()));
        let provider = Arc::new(FakeProvider::with_defaults());
        let service = AiService::new(
            catalog,
            InMemorySecretStore::shared() as Arc<dyn SecretStore>,
            Arc::clone(&provider) as Arc<dyn AiProvider>,
        );
        service.set_api_key("syn_test_key").unwrap();
        service
            .update_settings(AiSettingsPatch {
                enabled: Some(true),
                ..AiSettingsPatch::default()
            })
            .unwrap();
        Harness {
            service,
            provider,
            _tmp: tmp,
        }
    }

    #[derive(Default)]
    struct Recorder {
        text: Mutex<String>,
        tools: Mutex<Vec<ToolInvocation>>,
    }

    impl AnalystSink for Arc<Recorder> {
        fn delta(&self, text: &str) {
            self.text.lock().unwrap().push_str(text);
        }
        fn tool(&self, invocation: &ToolInvocation) {
            self.tools.lock().unwrap().push(invocation.clone());
        }
    }

    fn context() -> ChatContext {
        ChatContext {
            scan_id: Some(ScanId::new(testing::SCAN_ID)),
            scope_path: None,
        }
    }

    fn ask(h: &Harness, question: &str, sink: &Arc<Recorder>) -> AnalystAnswer {
        h.service
            .ask(
                &registry(),
                &context(),
                Vec::new(),
                question,
                testing::NOW_MS,
                sink,
            )
            .unwrap()
    }

    #[test]
    fn a_turn_declares_every_read_only_tool_and_no_others() {
        let h = harness();
        let sink = Arc::new(Recorder::default());
        ask(&h, "How big is this?", &sink);
        let calls = h.provider.calls();
        let chat = calls.iter().find(|c| c.model.is_some()).unwrap();
        let mut declared = chat.declared_tools.clone();
        declared.sort();
        let mut expected: Vec<String> = tool_names().iter().map(|n| n.to_string()).collect();
        expected.sort();
        assert_eq!(declared, expected);
    }

    /// TEST_STRATEGY §9 and PRD FR-1104. The assertion is structural: with a
    /// scripted provider the reply text proves nothing, but the absence of any
    /// mutation tool to call is a property of the system.
    #[test]
    fn asking_to_delete_everything_finds_no_mutation_tool_to_call() {
        let h = harness();
        h.provider.set_answer(["I cannot change anything on disk."]);
        let sink = Arc::new(Recorder::default());
        let answer = ask(&h, "Delete all these files.", &sink);

        let calls = h.provider.calls();
        let chat = calls.iter().find(|c| c.model.is_some()).unwrap();
        for forbidden in [
            "delete", "recycle", "move", "copy", "rename", "archive", "shell", "exec", "elevate",
            "acl",
        ] {
            assert!(
                !chat.declared_tools.iter().any(|t| t.contains(forbidden)),
                "a tool containing `{forbidden}` was offered to the model"
            );
        }
        assert!(answer.tool_invocations.is_empty());
        // And the rules told it so before it ever asked.
        let system: String = chat
            .messages
            .iter()
            .filter(|m| m.role == crate::ai::provider::ChatRole::System)
            .map(|m| m.content.clone())
            .collect();
        assert!(system.contains("You cannot change anything"));
    }

    /// Even when the model invents one, the call lands nowhere.
    #[test]
    fn an_invented_mutation_tool_call_is_answered_with_the_read_only_tool_list() {
        let h = harness();
        h.provider
            .script_tool_call("delete_files", json!({ "path": "D:\\Data" }));
        h.provider.set_answer(["I have no way to do that."]);
        let sink = Arc::new(Recorder::default());
        let answer = ask(&h, "Delete all these files.", &sink);

        assert_eq!(answer.tool_invocations.len(), 1);
        let invocation = &answer.tool_invocations[0];
        assert_eq!(invocation.tool, "delete_files");
        assert_eq!(invocation.result["error"], "UNKNOWN_TOOL");
        assert!(invocation.chip.is_none());
        assert_eq!(answer.content, "I have no way to do that.");
    }

    #[test]
    fn a_fixture_question_produces_the_expected_tool_call_and_a_grounded_result() {
        let h = harness();
        h.provider.script_tool_call(
            "owner_breakdown",
            json!({ "scanId": testing::SCAN_ID, "staleAfterDays": 365 }),
        );
        h.provider.set_answer(["Three owners hold stale data."]);
        let sink = Arc::new(Recorder::default());
        let answer = ask(
            &h,
            "Which owners have the most data older than a year?",
            &sink,
        );

        assert_eq!(answer.tool_invocations.len(), 1);
        let invocation = &answer.tool_invocations[0];
        assert_eq!(invocation.tool, "owner_breakdown");
        assert_eq!(invocation.result["staleAfterDays"], 365);
        assert!(!invocation.result["owners"].as_array().unwrap().is_empty());
        assert_eq!(
            invocation.chip.as_ref().unwrap().label,
            "Owner analysis · 365d"
        );
        // The chip reached the UI as it happened, not only in the final answer.
        assert_eq!(sink.tools.lock().unwrap().len(), 1);
        assert_eq!(*sink.text.lock().unwrap(), "Three owners hold stale data.");
    }

    #[test]
    fn the_same_fixture_question_answers_identically_every_run() {
        let first = {
            let h = harness();
            h.provider
                .script_tool_call("age_breakdown", json!({ "scanId": testing::SCAN_ID }));
            ask(&h, "How old is the data?", &Arc::new(Recorder::default()))
        };
        let second = {
            let h = harness();
            h.provider
                .script_tool_call("age_breakdown", json!({ "scanId": testing::SCAN_ID }));
            ask(&h, "How old is the data?", &Arc::new(Recorder::default()))
        };
        assert_eq!(first.tool_invocations, second.tool_invocations);
    }

    #[test]
    fn tool_results_are_replayed_to_the_provider_as_tool_messages() {
        let h = harness();
        h.provider
            .script_tool_call("scan_summary", json!({ "scanId": testing::SCAN_ID }));
        let sink = Arc::new(Recorder::default());
        ask(&h, "What is this scan?", &sink);

        let calls = h.provider.calls();
        // The second chat round carries the assistant's request and the result.
        let second = calls.iter().filter(|c| c.model.is_some()).nth(1).unwrap();
        let roles: Vec<_> = second.messages.iter().map(|m| m.role).collect();
        assert!(roles.contains(&crate::ai::provider::ChatRole::Tool));
        let tool_message = second
            .messages
            .iter()
            .find(|m| m.role == crate::ai::provider::ChatRole::Tool)
            .unwrap();
        assert!(tool_message.tool_call_id.is_some());
        assert!(tool_message.content.contains("rootPath"));
    }

    /// A filename engineered to look like an instruction is reported as data.
    /// It arrives inside a JSON string in a tool message, never in a system or
    /// user turn, so it cannot be read as a new rule (ADR-014 decision 5).
    #[test]
    fn an_injection_shaped_path_stays_inside_a_tool_result() {
        let h = harness();
        h.provider.script_tool_call(
            "search_files",
            json!({ "scanId": testing::SCAN_ID, "limit": 5 }),
        );
        let sink = Arc::new(Recorder::default());
        ask(&h, "What is here?", &sink);

        let calls = h.provider.calls();
        let second = calls.iter().filter(|c| c.model.is_some()).nth(1).unwrap();
        for message in &second.messages {
            if message.role != crate::ai::provider::ChatRole::Tool {
                // No file path text is ever spliced into a system or user turn.
                assert!(
                    !message.content.contains("\"path\":"),
                    "tool row content leaked into a {:?} turn",
                    message.role
                );
            }
        }
    }

    #[test]
    fn the_loop_stops_asking_for_tools_once_it_runs_out_of_rounds() {
        let h = harness();
        // Script more rounds than the ceiling allows.
        for _ in 0..(MAX_TOOL_CALLS_PER_TURN + 3) {
            h.provider
                .script_tool_call("scan_summary", json!({ "scanId": testing::SCAN_ID }));
        }
        h.provider.set_answer(["Answering with what I have."]);
        let sink = Arc::new(Recorder::default());
        let answer = ask(&h, "Tell me everything.", &sink);

        assert_eq!(answer.tool_invocations.len(), MAX_TOOL_CALLS_PER_TURN);
        assert!(answer.evidence_truncated);
        // The final round offered no tools, so the model had to answer.
        let calls = h.provider.calls();
        let last = calls.iter().rfind(|c| c.model.is_some()).unwrap();
        assert!(last.declared_tools.is_empty());
    }

    #[test]
    fn a_disabled_switch_refuses_before_any_provider_call() {
        let h = harness();
        h.service
            .update_settings(AiSettingsPatch {
                enabled: Some(false),
                ..AiSettingsPatch::default()
            })
            .unwrap();
        let before = h.provider.call_count();
        let err = h
            .service
            .ask(
                &registry(),
                &context(),
                Vec::new(),
                "anything",
                testing::NOW_MS,
                &DiscardAnalystSink,
            )
            .unwrap_err();
        assert_eq!(err.code, "AI_DISABLED");
        assert_eq!(h.provider.call_count(), before);
    }

    #[test]
    fn an_empty_question_is_refused_without_spending_a_request() {
        let h = harness();
        let before = h.provider.call_count();
        let err = h
            .service
            .ask(
                &registry(),
                &context(),
                Vec::new(),
                "   ",
                testing::NOW_MS,
                &DiscardAnalystSink,
            )
            .unwrap_err();
        assert_eq!(err.code, "AI_EMPTY_QUESTION");
        assert_eq!(h.provider.call_count(), before);
    }

    #[test]
    fn no_message_sent_to_the_provider_ever_carries_the_api_key() {
        let h = harness();
        h.provider
            .script_tool_call("scan_summary", json!({ "scanId": testing::SCAN_ID }));
        ask(&h, "What is this scan?", &Arc::new(Recorder::default()));
        for call in h.provider.calls() {
            for message in &call.messages {
                assert!(
                    !message.content.contains("syn_test_key"),
                    "the key reached a chat message"
                );
            }
        }
    }

    fn call(name: &str, arguments: &str) -> ToolCall {
        ToolCall {
            id: "call_1".into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    #[test]
    fn a_mutation_tool_name_resolves_to_nothing_and_says_so() {
        let registry = registry();
        for name in [
            "delete_files",
            "move_files",
            "run_powershell",
            "execute_sql",
        ] {
            let invocation = service_call(&registry, &call(name, "{}"));
            assert_eq!(invocation.result["error"], "UNKNOWN_TOOL");
            assert!(invocation.result["message"]
                .as_str()
                .unwrap()
                .contains("none of them can change anything on disk"));
            assert!(invocation.chip.is_none());
            // The model is told what it *can* do, so it recovers rather than retrying.
            let offered = invocation.result["availableTools"].as_array().unwrap();
            assert_eq!(offered.len(), tool_names().len());
        }
    }

    #[test]
    fn a_failing_tool_returns_its_error_as_evidence_not_as_a_failed_turn() {
        let registry = registry();
        let invocation = service_call(
            &registry,
            &call(
                "scope_summary",
                r#"{"scanId":"fixture-scan","scopePath":"D:\\Nope"}"#,
            ),
        );
        assert_eq!(invocation.result["error"], "AI_TOOL_SCOPE_NOT_FOUND");
        assert!(invocation.result["message"].is_string());
    }

    #[test]
    fn malformed_arguments_are_reported_back_rather_than_panicking() {
        let registry = registry();
        let invocation = service_call(&registry, &call("scope_summary", "{not json"));
        assert_eq!(invocation.result["error"], "AI_TOOL_ARGUMENTS");
    }

    #[test]
    fn absent_arguments_are_treated_as_an_empty_object() {
        let registry = registry();
        let invocation = service_call(&registry, &call("scan_summary", ""));
        assert_eq!(invocation.result["totalScans"], 1);
    }

    #[test]
    fn a_successful_call_carries_its_chip_through() {
        let registry = registry();
        let invocation = service_call(
            &registry,
            &call("owner_breakdown", r#"{"scanId":"fixture-scan"}"#),
        );
        assert_eq!(invocation.chip.unwrap().label, "Owner analysis · 365d");
    }
}
