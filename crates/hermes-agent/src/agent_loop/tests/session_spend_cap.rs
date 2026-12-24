/// Each request: 60,000 Haiku prompt tokens, $0.006.
struct SixMilliDollarHaiku {
    calls: std::sync::atomic::AtomicUsize,
    /// The model name a non-streamed reply carries.
    reply_model: &'static str,
}

fn six_milli_dollar_usage() -> UsageStats {
    UsageStats {
        prompt_tokens: 60_000,
        total_tokens: 60_000,
        ..UsageStats::default()
    }
}

#[async_trait::async_trait]
impl LlmProvider for SixMilliDollarHaiku {
    async fn chat_completion(
        &self,
        _messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        _model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> Result<hermes_core::LlmResponse, AgentError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(hermes_core::LlmResponse {
            message: Message::assistant("done"),
            usage: Some(six_milli_dollar_usage()),
            model: self.reply_model.to_string(),
            finish_reason: Some("end_turn".to_string()),
        })
    }

    fn chat_completion_stream(
        &self,
        _messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        _model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> futures::stream::BoxStream<'static, Result<StreamChunk, AgentError>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        futures::StreamExt::boxed(futures::stream::iter(vec![
            Ok(StreamChunk {
                delta: Some(hermes_core::StreamDelta {
                    content: Some("done".to_string()),
                    tool_calls: None,
                    extra: None,
                }),
                finish_reason: None,
                usage: None,
            }),
            Ok(StreamChunk {
                delta: None,
                finish_reason: Some("stop".into()),
                usage: Some(six_milli_dollar_usage()),
            }),
        ]))
    }
}

fn capped_haiku_agent(cap: f64) -> (AgentLoop, Arc<SixMilliDollarHaiku>, tempfile::TempDir) {
    capped_agent(cap, "anthropic:claude-haiku-5-5", "claude-haiku-5-5")
}

fn capped_agent(
    cap: f64,
    requested: &str,
    reply_model: &'static str,
) -> (AgentLoop, Arc<SixMilliDollarHaiku>, tempfile::TempDir) {
    let mut config = AgentConfig {
        model: requested.to_string(),
        skip_memory: true,
        skip_context_files: true,
        max_cost_usd: Some(cap),
        ..AgentConfig::default()
    };
    let home = isolate_route_learning_home(&mut config);
    let provider = Arc::new(SixMilliDollarHaiku {
        calls: std::sync::atomic::AtomicUsize::new(0),
        reply_model,
    });
    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), provider.clone());
    (agent, provider, home)
}

#[tokio::test]
async fn a_reply_with_no_listed_price_costs_at_least_what_the_requested_model_does() {
    const HAIKU: &str = "anthropic:claude-haiku-5-5";
    const OPUS: &str = "anthropic:claude-opus-5-6";
    for (requested, reply, expected) in [
        (HAIKU, "fixture-unlisted-version", 0.006),
        (HAIKU, "unknown", 0.006),
        // The name alone suggests $2.50 a million, less than Opus's listed $4.
        (OPUS, "fixture-sonnet-next", 0.24),
        // A listed reply keeps its own price, and a model with no price stays free.
        (OPUS, "claude-haiku-5-5", 0.006),
        ("fixture-local", "fixture-local", 0.0),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (mut agent, _, _home) = capped_agent(0.005, requested, reply);
        agent.config.session_id = Some("fixture".into());
        let agent = agent.with_session_budget_root(root.path().into());
        let result = agent.run(vec![Message::user("one")], None).await.unwrap();
        let spent = result.session_cost_usd.unwrap_or(0.0);
        assert!((spent - expected).abs() < 1e-9, "{requested}, {reply}: {spent}");
        assert_eq!(tripped(&result), expected > 0.005, "{requested}, {reply}");
        let saved = crate::SessionPersistence::new(root.path()).session_spend_usd("fixture");
        assert!((saved.unwrap() - expected).abs() < 1e-9, "{requested}, {reply}");
    }
}

fn tripped(result: &AgentResult) -> bool {
    result.messages.iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|text| text.starts_with("Cost guard tripped"))
    })
}

#[tokio::test]
async fn a_named_budget_survives_two_runs_and_a_process_restart() {
    const CHILD: &str = "HERMES_SYNTHETIC_BUDGET_TEST_STEP";
    const ROOT: &str = "HERMES_SYNTHETIC_BUDGET_TEST_ROOT";
    if let Ok(step) = std::env::var(CHILD) {
        let home = std::path::PathBuf::from(std::env::var_os(ROOT).unwrap());
        let (mut agent, provider, _isolated) = capped_haiku_agent(0.01);
        agent.config.session_id = Some("fixture".into());
        let agent = agent.with_session_budget_root(home.clone());
        let prompt = vec![Message::user("fabricated turn")];
        let result = if step == "second" {
            agent.run_stream(prompt, None, Some(Box::new(|_| {}))).await
        } else {
            agent.run(prompt, None).await
        }
        .unwrap();
        assert_eq!(tripped(&result), step != "first");
        let delta = result.session_cost_usd.unwrap();
        assert!((delta - if step == "third" { 0.0 } else { 0.006 }).abs() < 1e-9);
        assert_eq!(
            provider.calls.load(std::sync::atomic::Ordering::SeqCst),
            usize::from(step != "third")
        );
        let store = crate::SessionPersistence::new(home);
        let total = store.session_spend_usd("fixture").unwrap();
        assert!((total - if step == "first" { 0.006 } else { 0.012 }).abs() < 1e-9);
        assert_eq!(store.session_spend_usd("different-session").unwrap(), 0.0);
        if step == "third" {
            store.reset_session_spend("fixture").unwrap();
            assert_eq!(store.session_spend_usd("fixture").unwrap(), 0.0);
        }
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let thread = std::thread::current();
    for step in ["first", "second", "third"] {
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread.name().unwrap(), "--nocapture"])
            .env(CHILD, step)
            .env(ROOT, root.path())
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{step}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
}

#[tokio::test]
async fn the_cost_cap_counts_what_earlier_runs_of_the_session_spent() {
    let (agent, _provider, _home) = capped_haiku_agent(0.01);
    let first = agent
        .run(vec![Message::user("one")], None)
        .await
        .expect("first run");
    assert!(first.finished_naturally, "$0.006 is under the $0.01 cap");
    let first_cost = first.session_cost_usd.expect("priced");

    agent.set_session_spent_usd(first_cost);
    let second = agent
        .run(vec![Message::user("two")], None)
        .await
        .expect("second run");
    assert!(
        !second.finished_naturally,
        "$0.006 earlier plus $0.006 now passes the $0.01 cap"
    );
    assert!(tripped(&second));
    let second_cost = second.session_cost_usd.expect("priced");
    assert!(
        (second_cost - 0.006).abs() < 1e-9,
        "a run reports its own spend, not the session's: {second_cost}"
    );
}

#[tokio::test]
async fn a_rejected_attempt_preserves_confirmed_spend_and_unblocks_the_next_request() {
    let home = tempfile::tempdir().unwrap();
    let (mut agent, _, _config_home) = capped_haiku_agent(0.03);
    agent.config.session_id = Some("fixture".into());
    let agent = agent.with_session_budget_root(home.path().into());
    let store = crate::SessionPersistence::new(home.path());
    let held = store.lock_session_budget("fixture").unwrap();
    assert!(store.reset_session_spend("fixture").is_err());
    drop(held);
    agent.run(vec![Message::user("one")], None).await.unwrap();
    assert!(agent
        .metered_completion("fixture-model", async {
            Err(AgentError::AuthFailed("fixture rejection".into()))
        })
        .await
        .is_err());
    assert!((store.session_spend_usd("fixture").unwrap() - 0.006).abs() < 1e-9);
    agent.run(vec![Message::user("two")], None).await.unwrap();
    assert!((store.session_spend_usd("fixture").unwrap() - 0.012).abs() < 1e-9);
}

/// An agent with a spend cap whose provider answers the first request with `first` and the rest
/// with a $0.006 reply.
async fn capped_agent_on_a_server(
    first: &'static str,
) -> (AgentLoop, crate::SessionPersistence, [tempfile::TempDir; 2]) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut first = Some(first.to_string());
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 65536];
            let _ = socket.read(&mut request).await;
            let reply = first.take().unwrap_or_else(|| {
                let body = json!({
                    "model": "claude-haiku-5-5",
                    "choices": [{
                        "message": {"role": "assistant", "content": "done"},
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": 60_000,
                        "completion_tokens": 0,
                        "total_tokens": 60_000
                    }
                })
                .to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                )
            });
            socket.write_all(reply.as_bytes()).await.unwrap();
            let _ = socket.shutdown().await;
        }
    });
    let mut config = AgentConfig {
        model: "anthropic:claude-haiku-5-5".into(),
        session_id: Some("fixture".into()),
        skip_memory: true,
        skip_context_files: true,
        max_cost_usd: Some(0.03),
        ..AgentConfig::default()
    };
    config.retry.base_delay_ms = 1;
    let home = isolate_route_learning_home(&mut config);
    let root = tempfile::tempdir().unwrap();
    let provider = crate::provider::GenericProvider::new(url, "fixture-key", "claude-haiku-5-5");
    let agent = AgentLoop::new(config, Arc::new(ToolRegistry::new()), Arc::new(provider))
        .with_session_budget_root(root.path().into());
    let store = crate::SessionPersistence::new(root.path());
    (agent, store, [home, root])
}

#[tokio::test]
async fn a_request_the_server_refused_does_not_block_a_capped_session() {
    for status in ["429 Too Many Requests", "503 Service Unavailable"] {
        let reply = format!("HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: 0\r\n\r\n");
        let (agent, store, _dirs) = capped_agent_on_a_server(reply.leak()).await;
        let result = agent.run(vec![Message::user("one")], None).await;
        let result = result.unwrap_or_else(|e| panic!("{status}: {e}"));
        assert!(result.finished_naturally, "{status}");
        let spent = store.session_spend_usd("fixture").unwrap();
        assert!((spent - 0.006).abs() < 1e-9, "{status}: {spent}");
    }

    // A refusal that ends the turn leaves the session open for the next prompt.
    let refused = "HTTP/1.1 400 Bad Request\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";
    let (agent, store, _dirs) = capped_agent_on_a_server(refused).await;
    let error = agent
        .run_stream(vec![Message::user("one")], None, Some(Box::new(|_| {})))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("400 Bad Request"), "{error}");
    agent.run(vec![Message::user("two")], None).await.unwrap();
    assert!((store.session_spend_usd("fixture").unwrap() - 0.006).abs() < 1e-9);
}

#[tokio::test]
async fn a_reply_that_may_have_been_charged_keeps_a_capped_session_pending() {
    for reply in [
        // Cut off in the body, not JSON, and an error inside a 200 reply.
        "HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"model\":\"",
        "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 8\r\n\r\nnot json",
        "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 30\r\n\r\n{\"error\":\"API error 503 busy\"}",
    ] {
        let (agent, store, _dirs) = capped_agent_on_a_server(reply).await;
        assert!(agent.run(vec![Message::user("one")], None).await.is_err(), "{reply}");
        let next = store.begin_budget_request("fixture").unwrap_err();
        assert!(next.to_string().contains("unconfirmed spend"), "{reply}: {next}");
    }
}

#[tokio::test]
async fn a_bedrock_refusal_settles_and_another_failure_stays_pending() {
    for (message, settles) in [
        ("Bedrock API error 500: busy", true),
        ("Bedrock model overloaded: busy", true),
        ("Bedrock Converse request failed: connection reset", false),
        ("Bedrock response read failed: API error 500", false),
    ] {
        let home = tempfile::tempdir().unwrap();
        let (mut agent, _, _config_home) = capped_haiku_agent(0.03);
        agent.config.session_id = Some("fixture".into());
        let agent = agent.with_session_budget_root(home.path().into());
        let store = crate::SessionPersistence::new(home.path());
        assert_eq!(store.session_spend_usd("fixture").unwrap(), 0.0);
        let failed = async { Err(AgentError::LlmApi(message.into())) };
        assert!(agent.metered_completion("fixture-model", failed).await.is_err());
        assert_eq!(store.begin_budget_request("fixture").is_ok(), settles, "{message}");
    }
}

#[tokio::test]
async fn a_failed_charge_blocks_another_request_until_explicit_reset() {
    use std::sync::atomic::Ordering;
    let home = tempfile::tempdir().unwrap();
    let store = crate::SessionPersistence::new(home.path());
    assert_eq!(store.session_spend_usd("fixture").unwrap(), 0.0);
    let conn = rusqlite::Connection::open(store.db_path()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_charge BEFORE UPDATE OF spent_usd ON sessions
        BEGIN SELECT RAISE(ABORT, 'synthetic write failure'); END;",
    )
    .unwrap();
    let (mut agent, provider, _isolated) = capped_haiku_agent(0.01);
    agent.config.session_id = Some("fixture".into());
    let agent = agent.with_session_budget_root(home.path().into());
    assert!(agent.run(vec![Message::user("one")], None).await.is_err());
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    conn.execute_batch("DROP TRIGGER reject_charge").unwrap();
    let err = agent
        .run(vec![Message::user("two")], None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unconfirmed spend"));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    let running = store.lock_session_budget("fixture").unwrap();
    assert!(store.reset_session_spend("fixture").is_err());
    drop(running);
    store.reset_session_spend("fixture").unwrap();
    assert!(
        agent
            .run(vec![Message::user("new budget")], None)
            .await
            .unwrap()
            .finished_naturally
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_streamed_run_counts_what_earlier_runs_of_the_session_spent() {
    let (agent, _provider, _home) = capped_haiku_agent(0.01);
    agent.set_session_spent_usd(0.006);
    let result = agent
        .run_stream(vec![Message::user("two")], None, Some(Box::new(|_| {})))
        .await
        .expect("streamed run");
    assert!(!result.finished_naturally);
    assert!(tripped(&result));
}

#[tokio::test]
async fn gemini_streams_charge_the_session_cap_at_the_model_rate() {
    // The stream fixture reports 60,000 prompt tokens without a quoted cost.
    for (model, usd) in [("gemini-4-neon", 0.18), ("gemini-helium", 0.09)] {
        let (mut agent, provider, home) = capped_haiku_agent(0.08);
        agent.config.model = model.into();
        agent.config.provider = Some("google".into());
        agent.config.session_id = Some("fixture".into());
        let agent = agent.with_session_budget_root(home.path().into());
        let result = agent
            .run_stream(vec![Message::user("test")], None, Some(Box::new(|_| {})))
            .await
            .unwrap();
        assert!((result.session_cost_usd.unwrap() - usd).abs() < 1e-9, "{model}");
        assert!(tripped(&result), "{model}");
        let refused = agent.run(vec![Message::user("next")], None).await.unwrap();
        assert!(tripped(&refused), "{model}");
        assert_eq!(provider.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn a_session_already_at_its_cap_makes_no_request() {
    use std::sync::atomic::Ordering;

    let (agent, provider, _home) = capped_haiku_agent(0.01);
    agent.set_session_spent_usd(0.01);
    let result = agent
        .run(vec![Message::user("three")], None)
        .await
        .expect("refused run");
    let streamed = agent
        .run_stream(vec![Message::user("four")], None, Some(Box::new(|_| {})))
        .await
        .expect("refused streamed run");

    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    for refused in [&result, &streamed] {
        assert!(!refused.finished_naturally);
        assert_eq!(refused.total_turns, 0);
        assert!(tripped(refused));
        assert_eq!(refused.session_cost_usd, Some(0.0));
    }
}

struct PartialUsageStallProvider;

#[async_trait::async_trait]
impl LlmProvider for PartialUsageStallProvider {
    async fn chat_completion(
        &self,
        _messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        _model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> Result<hermes_core::LlmResponse, AgentError> {
        unreachable!("test exercises streaming interrupt path")
    }

    fn chat_completion_stream(
        &self,
        _messages: &[Message],
        _tools: &[ToolSchema],
        _max_tokens: Option<u32>,
        _temperature: Option<f64>,
        _model: Option<&str>,
        _extra_body: Option<&serde_json::Value>,
    ) -> futures::stream::BoxStream<'static, Result<StreamChunk, AgentError>> {
        use futures::StreamExt;
        let chunk = Ok(StreamChunk {
            delta: Some(hermes_core::StreamDelta {
                content: Some("partial".to_string()),
                tool_calls: None,
                extra: None,
            }),
            finish_reason: None,
            usage: Some(six_milli_dollar_usage()),
        });
        futures::stream::once(async move { chunk })
            .chain(futures::stream::pending())
            .boxed()
    }
}

#[tokio::test]
async fn a_stream_interrupt_propagates_budget_charge_failure() {
    let home = tempfile::tempdir().unwrap();
    let store = crate::SessionPersistence::new(home.path());
    assert_eq!(store.session_spend_usd("fixture").unwrap(), 0.0);
    let conn = rusqlite::Connection::open(store.db_path()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_charge BEFORE UPDATE OF spent_usd ON sessions
        BEGIN SELECT RAISE(ABORT, 'synthetic write failure'); END;",
    )
    .unwrap();
    let mut config = AgentConfig {
        model: "anthropic:claude-haiku-5-5".to_string(),
        session_id: Some("fixture".into()),
        skip_memory: true,
        skip_context_files: true,
        max_cost_usd: Some(0.05),
        ..AgentConfig::default()
    };
    let _isolated = isolate_route_learning_home(&mut config);
    let agent = AgentLoop::new(
        config,
        Arc::new(ToolRegistry::new()),
        Arc::new(PartialUsageStallProvider),
    )
    .with_session_budget_root(home.path().into());
    let interrupt = agent.interrupt.clone();
    let err = agent
        .run_stream(
            vec![Message::user("interrupt with usage")],
            None,
            Some(Box::new(move |_| interrupt.interrupt(None))),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("synthetic write failure"),
        "expected budget charge failure on stream interrupt, got: {err}"
    );
}
