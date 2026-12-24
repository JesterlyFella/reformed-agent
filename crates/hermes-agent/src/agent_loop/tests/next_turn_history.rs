//! A host that sends a run's result back as the next turn's history, as the
//! interactive CLI does, must not collect that run's prompt and hints.

use super::*;
use futures::stream::{self, BoxStream, StreamExt};
use hermes_core::JsonSchema;

const HOST_RULE: &str = "Answer in French.";
const SUMMARY: &str = "[Conversation summary] The bridge opens in May.";

/// Keeps each request and answers it.
#[derive(Default)]
struct RecordingProvider(Mutex<Vec<Vec<Message>>>);

impl RecordingProvider {
    fn keep(&self, messages: &[Message]) {
        self.0.lock().unwrap().push(messages.to_vec());
    }

    fn last_request(&self) -> Vec<Message> {
        self.0.lock().unwrap().last().cloned().unwrap()
    }
}

#[async_trait::async_trait]
impl LlmProvider for RecordingProvider {
    async fn chat_completion(
        &self,
        messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        _model: Option<&str>,
        _extra_body: Option<&Value>,
    ) -> Result<LlmResponse, AgentError> {
        self.keep(messages);
        Ok(LlmResponse {
            message: Message::assistant("d'accord"),
            usage: None,
            model: "fixture".into(),
            finish_reason: Some("stop".into()),
        })
    }

    fn chat_completion_stream(
        &self,
        messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        _model: Option<&str>,
        _extra_body: Option<&Value>,
    ) -> BoxStream<'static, Result<StreamChunk, AgentError>> {
        self.keep(messages);
        stream::iter([Ok(StreamChunk {
            delta: Some(hermes_core::StreamDelta {
                content: Some("d'accord".into()),
                tool_calls: None,
                extra: None,
            }),
            finish_reason: Some("stop".into()),
            usage: None,
        })])
        .boxed()
    }
}

fn terminal_tool() -> ToolSchema {
    ToolSchema::new("terminal", "Run a command", JsonSchema::new("object"))
}

fn config(home: &tempfile::TempDir) -> AgentConfig {
    AgentConfig {
        hermes_home: Some(home.path().to_string_lossy().into_owned()),
        isolated: true,
        skip_memory: true,
        skip_context_files: true,
        platform: Some("cli".into()),
        code_index_enabled: false,
        ..AgentConfig::default()
    }
}

fn summary() -> Message {
    let mut summary = Message::system(SUMMARY);
    summary.name = Some("reformed_context_summary".into());
    summary
}

fn count(messages: &[Message], wanted: impl Fn(&Message) -> bool) -> usize {
    messages.iter().filter(|m| wanted(m)).count()
}

/// Sends `history` and one more user message, as the app does, and returns the
/// request with the history to send next.
async fn next_turn(
    config: AgentConfig,
    mut history: Vec<Message>,
    question: &str,
    streaming: bool,
) -> (Vec<Message>, Vec<Message>) {
    let provider = Arc::new(RecordingProvider::default());
    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), provider.clone());
    history.push(Message::user(question));
    let tools = Some(vec![terminal_tool()]);
    let result = if streaming {
        agent
            .run_stream(history, tools, Some(Box::new(|_| {})))
            .await
    } else {
        agent.run(history, tools).await
    };
    (provider.last_request(), result.unwrap().messages)
}

#[tokio::test]
async fn each_turn_sends_one_prompt_and_one_copy_of_its_hints() {
    let hint = terminal_command_system_hint(&[terminal_tool()]).unwrap();
    for streaming in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let mut history = vec![Message::system(HOST_RULE), summary()];
        for turn in 1..=3 {
            // The prompt differs from turn to turn, as its date and memory do.
            let soul = format!("Identity of turn {turn}.");
            std::fs::write(home.path().join("SOUL.md"), &soul).unwrap();
            let question = format!("Question {turn}?");
            let (request, result) = next_turn(config(&home), history, &question, streaming).await;

            assert!(request[0].content.as_deref().unwrap().starts_with(&soul));
            assert_eq!(request[1], Message::system(HOST_RULE));
            assert_eq!(request[2], summary());
            let texts: Vec<_> = request[3..]
                .iter()
                .map(|m| m.content.as_deref().unwrap())
                .collect();
            let expected: Vec<String> = (1..turn)
                .flat_map(|t| [format!("Question {t}?"), "d'accord".into()])
                .chain([question, hint.into()])
                .collect();
            assert_eq!(texts, expected, "turn {turn}, streaming {streaming}");
            history = result;
        }
    }
}

#[tokio::test]
async fn a_saved_session_with_old_copies_loses_them() {
    let home = tempfile::tempdir().unwrap();
    let start = vec![Message::system(HOST_RULE), summary()];
    let (_, mut saved) = next_turn(config(&home), start, "Question 1?", false).await;
    let hint = terminal_command_system_hint(&[terminal_tool()]).unwrap();
    for day in ["Monday", "Tuesday"] {
        saved.insert(
            0,
            Message::system(format!(
                "Old identity.\n\nConversation started: {day}\nModel: old\n\nSession ID: saved"
            )),
        );
        saved.push(Message::user(day));
        saved.push(Message::system(hint));
        saved.push(Message::assistant("bien"));
    }

    let (request, _) = next_turn(config(&home), saved, "Question 2?", false).await;

    assert_eq!(count(&request, is_built_system_prompt), 1);
    assert!(is_built_system_prompt(&request[0]));
    assert_eq!(count(&request, |m| m.content.as_deref() == Some(hint)), 1);
    assert_eq!(count(&request, |m| m.role == MessageRole::System), 4);
    assert_eq!(count(&request, |m| m.role == MessageRole::User), 4);
    assert_eq!(request[1..3], [Message::system(HOST_RULE), summary()]);
}

#[tokio::test]
async fn a_prompt_without_a_date_is_not_repeated_either() {
    let home = tempfile::tempdir().unwrap();
    let minimal = || AgentConfig {
        prompt_profile: PromptProfile::Minimal,
        ..config(&home)
    };
    let (first, history) = next_turn(minimal(), Vec::new(), "Question 1?", false).await;
    assert!(!is_built_system_prompt(&first[0]));
    let (second, _) = next_turn(minimal(), history, "Question 2?", false).await;
    assert_eq!(count(&second, |m| *m == first[0]), 1);
}

#[test]
fn a_built_prompt_is_told_from_other_messages() {
    let home = tempfile::tempdir().unwrap();
    let built = |platform: &str, provider: &str| {
        let config = AgentConfig {
            platform: Some(platform.into()),
            provider: Some(provider.into()),
            pass_session_id: true,
            session_id: Some("session-1".into()),
            ..config(&home)
        };
        let agent = AgentLoop::new(
            config,
            Arc::new(ToolRegistry::new()),
            Arc::new(RecordingProvider::default()),
        );
        agent.resolve_initial_system_prompt("", &[]).0
    };
    for platform in ["cli", "telegram", "email", "sms", "other"] {
        for provider in ["openai", "alibaba"] {
            let prompt = built(platform, provider);
            assert!(prompt.contains("\n\nSession ID: session-1"));
            assert!(
                is_built_system_prompt(&Message::system(&prompt)),
                "{platform}, {provider}"
            );
            assert!(!is_built_system_prompt(&Message::user(&prompt)));
            // The prompt merged with a host's own instructions.
            let merged = format!("{prompt}\n\n{HOST_RULE}");
            assert!(!is_built_system_prompt(&Message::system(merged)));
        }
    }

    let mut empty = Message::system("");
    empty.content = None;
    assert!(!is_built_system_prompt(&empty));
    assert!(!is_built_system_prompt(&Message::system(HOST_RULE)));
    let dated = Message::system("Conversation started: Monday");
    assert!(!is_built_system_prompt(&dated));
}
