//! History usage across a route change: one Session keeps one accumulated
//! total, and a new configuration counts the retained history under the route
//! it sends on, not the route the configuration it replaced used.
use super::*;
use dim_agent_capabilities::{
    context_model::{ProductContextModel, window_facts_for_route},
    context_preparation::ContextPreparation,
    defaults,
    history::HistoryRenderer,
    summary_strategy::{ProductSummaryStrategyConfig, ProductSummaryStrategyPlugin},
};
use std::sync::Mutex;

const OFFICIAL_WINDOW: u64 = 32_000;
const SWITCHED_WINDOW: u64 = 4_000;
const OUTPUT: u64 = 100;
const RECORD_TEXT: usize = 16_000;

fn record() -> ProviderResponseOutput {
    ProviderResponseOutput {
        model_id: "small".into(),
        endpoint: "https://api.deepseek.com/responses".into(),
        items: vec![
            serde_json::json!({
                "type": "message",
                "id": "m",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "x".repeat(RECORD_TEXT)}]
            })
            .as_object()
            .unwrap()
            .clone(),
        ],
    }
}

fn text_part(value: &str) -> MessagePart {
    MessagePart::Text {
        provider_metadata: None,
        text: value.into(),
        start_time: None,
        end_time: None,
    }
}

struct Driver {
    requests: Mutex<Vec<Arc<ModelRequest>>>,
}
impl Default for Driver {
    fn default() -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
        }
    }
}
impl ModelDriver for Driver {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let first = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(request);
            requests.len() == 1
        };
        Box::pin(async move {
            let mut chunks = vec![Ok(ModelChunk::MessageStart {
                message_id: "reply".into(),
            })];
            if first {
                chunks.push(Ok(ModelChunk::ProviderResponse(record())));
            }
            let text = if first { "first" } else { "next" };
            chunks.push(Ok(ModelChunk::Text(text.into())));
            chunks.push(Ok(ModelChunk::TextEnd));
            chunks.push(Ok(ModelChunk::Content(vec![text_part(text)])));
            chunks.push(Ok(ModelChunk::MessageStop {
                message_id: "reply".into(),
                reason: ModelStopReason::EndTurn,
            }));
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

fn selection(model_id: &str, provider_web_search: bool, window: u64) -> ModelSelection {
    let capabilities = ModelCapabilities {
        provider_web_search,
        ..ModelCapabilities::with_limits(window, OUTPUT)
    };
    ModelSelection {
        provider_id: "fixture".into(),
        model_id: model_id.into(),
        capability_snapshot: Some(ModelCapabilitySnapshot {
            target: ModelId {
                provider_id: "fixture".into(),
                model_id: model_id.into(),
            },
            capabilities,
            reasoning: None,
            service_tier: None,
        }),
        config: None,
        metadata: None,
    }
}

struct Local;
impl ResolveModelConnection for Local {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async {
            Ok(ResolvedModelConnection {
                connection: ModelConnection::Local,
                failure_policy: None,
                recovery: None,
            })
        })
    }
}

async fn route_session(
    driver: Arc<dyn ModelDriver>,
    model: ModelSelection,
) -> (MinimalHost, Session) {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(Arc::new(
            ProductContextModel,
        )))))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        )
        .require_feature(Feature::new("ProductSummaryStrategy").session(
            "ProductSummaryStrategy",
            |names| {
                Ok(Box::new(ProductSummaryStrategyPlugin::new(
                    names,
                    ProductSummaryStrategyConfig::default(),
                )?))
            },
        ));
    defaults::tool_host(&mut builder, Arc::new(MockTools));
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(EmptyPromptHost),
        Some(ConfigureUpdate {
            sources: Vec::new(),
            model: Some(model),
        }),
    );
    let agent = MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(driver))?;
        root.provide(ProviderConnectionResolver(Arc::new(Local)))?;
        Ok(())
    })
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    (agent, session)
}

async fn usage(session: &Session) -> dim_agent_capabilities::context_preparation::ContextUsage {
    session
        .service::<ContextPreparation>("main")
        .unwrap()
        .usage(CancellationToken::new())
        .await
        .unwrap()
}

async fn completions(session: &Session) -> usize {
    chain_events(session, "main", ..)
        .await
        .unwrap()
        .iter()
        .filter(|event| {
            matches!(
                &event.kind,
                EventKind::ContextCompaction(data)
                    if matches!(data.outcome, ContextCompactionResult::Completed { .. })
            )
        })
        .count()
}

/// The retained assistant message carrying the record, from the same
/// projection the budget counts.
async fn recorded_message(session: &Session) -> Message {
    use dim_agent_capabilities::history::{context_messages, project_context_history};
    let through = session.sequence("main").unwrap();
    let context = HistoryRenderer::default()
        .context(session.line_of("main").unwrap().timeline(), through)
        .await
        .unwrap();
    let history = project_context_history(&context).unwrap();
    context_messages(&context, &history)
        .into_iter()
        .find(|message| message.response_output.is_some())
        .map(Arc::unwrap_or_clone)
        .expect("the first turn stores its record on the assistant message")
}

fn route_counter(window: u64, official: bool) -> Arc<dyn ContextModel> {
    let request = ModelRequest::new("fixture", "small", vec![]);
    window_facts_for_route(window, OUTPUT as f64, &request, official)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_change_recounts_history_usage_under_the_new_route() {
    let driver = Arc::new(Driver::default());
    let (agent, session) =
        route_session(driver.clone(), selection("small", true, OFFICIAL_WINDOW)).await;
    session
        .submit("question".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let official = usage(&session).await;
    assert!(
        official.estimated_input_tokens > 0.,
        "the official route reports its accumulated usage"
    );

    let recorded = recorded_message(&session).await;
    let plain = Message {
        response_output: None,
        ..recorded.clone()
    };
    let counter_model = route_counter(OFFICIAL_WINDOW, true);
    let counter = counter_model.contribution_counter().unwrap();
    let record_tokens = {
        let with = counter.message(&recorded).serialized_bytes;
        let without = counter.message(&plain).serialized_bytes;
        (with - without) as f64 / 4.
    };
    assert!(
        record_tokens > 0.,
        "the record is larger than the reply's own content, so the official route counts it"
    );

    session
        .configure(
            ConfigureUpdate {
                sources: Vec::new(),
                model: Some(selection("large", false, SWITCHED_WINDOW)),
            },
            "main",
        )
        .await
        .unwrap();
    let switched = usage(&session).await;
    assert_eq!(
        switched.estimated_input_tokens,
        official.estimated_input_tokens - record_tokens,
        "the new route's usage is the retained history counted without the record"
    );
    assert!(
        switched.estimated_input_tokens < switched.threshold_tokens,
        "the retained conversation fits the new route's trigger"
    );
    assert!(
        official.estimated_input_tokens > switched.threshold_tokens,
        "counting the record would cross the new route's trigger"
    );

    let completed = completions(&session).await;
    session
        .submit("again".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(
        completions(&session).await,
        completed,
        "a turn under the new route is not pushed into compaction by a record it does not send"
    );
    let budget = chain_events(&session, "main", ..)
        .await
        .unwrap()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ContextBudget(data) => Some(data.estimated_input_tokens),
            _ => None,
        })
        .expect("the prepared turn records its budget");
    assert!(
        budget < switched.threshold_tokens,
        "the request omits the record, so its budget stays below the trigger"
    );
    let switched_after = usage(&session).await;

    session
        .configure(
            ConfigureUpdate {
                sources: Vec::new(),
                model: Some(selection("small", true, OFFICIAL_WINDOW)),
            },
            "main",
        )
        .await
        .unwrap();
    let back = usage(&session).await;
    assert_eq!(
        back.estimated_input_tokens,
        switched_after.estimated_input_tokens + record_tokens,
        "selecting the official route again counts the record it hands back"
    );
    drop(agent);
}
