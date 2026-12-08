use crate::storage::SessionStore;
use dim_agent_capabilities::{
    methods::{Interruption, MethodCall, MethodDecl, RpcError, SessionMethods, params},
    prompt_sources::{self, PromptSourcesBranch},
    timeline_tree::TimelineTree,
};
use dim_agent_runtime::{LineCall, Names, ReplyLanguage, RouteError, SessionScope};
use dim_agent_types::ROOT_BRANCH_ID;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(crate) const NAMESPACE: &str = "session.language";
const UNAVAILABLE: &str = "language_unavailable";
const FAILED: &str = "language_failed";

pub(crate) struct SessionLanguagePlugin {
    tree: Key<TimelineTree>,
    scope: Key<SessionScope>,
    methods: Key<SessionMethods>,
    store: Option<Key<SessionStore>>,
}
impl SessionLanguagePlugin {
    pub(crate) fn new(names: &Names<'_>, stored: bool) -> Result<Self, Error> {
        Ok(Self {
            tree: names.key()?,
            scope: names.key()?,
            methods: names.key()?,
            store: stored.then(|| names.key()).transpose()?,
        })
    }
}
impl DynPlugin for SessionLanguagePlugin {
    fn name(&self) -> &str {
        "SessionLanguage"
    }
    fn injects(&self) -> Vec<TypeKey> {
        let mut injects = vec![self.tree.erase(), self.scope.erase(), self.methods.erase()];
        if let Some(store) = &self.store {
            injects.push(store.erase());
        }
        injects
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let scope = ctx.require_at(&self.scope)?;
            let methods = ctx.require_at(&self.methods)?;
            let store = match &self.store {
                Some(key) => Some(ctx.require_at(key)?),
                None => None,
            };
            methods.register(
                ctx,
                NAMESPACE,
                vec![
                    MethodDecl::new("session.language.get", false, Interruption::Report),
                    MethodDecl::new("session.language.update", true, Interruption::Report),
                ],
                Arc::new(move |call, cancel, _| {
                    let tree = tree.clone();
                    let scope = scope.clone();
                    let store = store.clone();
                    let MethodCall { method, params, .. } = call;
                    Box::pin(async move {
                        match method.as_str() {
                            "session.language.get" => read(&scope).await,
                            _ => change(&tree, &scope, store.as_deref(), params, cancel).await,
                        }
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

async fn read(scope: &SessionScope) -> Result<Value, RpcError> {
    let language = cell(scope)?.language();
    let _guard = language.gate().await;
    Ok(language_value(language.get().language))
}

async fn change(
    tree: &TimelineTree,
    scope: &SessionScope,
    store: Option<&SessionStore>,
    value: Value,
    cancel: CancellationToken,
) -> Result<Value, RpcError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Params {
        session_id: String,
        language: Change,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Clear {
        action: ClearAction,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum ClearAction {
        Clear,
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Change {
        Clear(Clear),
        Code(ReplyLanguage),
    }
    let Params {
        session_id,
        language,
    } = params(value)?;
    let language = match language {
        Change::Clear(Clear {
            action: ClearAction::Clear,
        }) => None,
        Change::Code(code) => Some(code),
    };
    let language_cell = cell(scope)?.language();
    let _guard = language_cell.gate().await;
    if let Some(store) = store {
        store
            .set_session_language(&session_id, language)
            .await
            .map_err(|error| RpcError::app(-32000, FAILED, error.to_string()))?;
    }
    let applied = language_cell.replace(language);
    let adoption = adopt_language(scope, ROOT_BRANCH_ID);
    let outcome = tokio::select! {
        result = adoption => {
            crate::connection::configuration_outcome(result?)?
        }
        _ = cancel.cancelled() => return Err(RpcError::interrupted()),
    };
    for info in tree.directory().lines {
        if info.info.id == ROOT_BRANCH_ID {
            continue;
        }
        let adoption = adopt_language(scope, &info.info.id);
        let result = tokio::select! {
            result = adoption => result,
            _ = cancel.cancelled() => return Err(RpcError::interrupted()),
        };
        if let Err(error) = result {
            tracing::warn!(
                error = ?error,
                branch = %info.info.id,
                "the reply language was not adopted on a loaded branch"
            );
        }
    }
    let mut answer = language_value(applied);
    answer["outcome"] = json!(outcome);
    Ok(answer)
}

fn cell(scope: &SessionScope) -> Result<Arc<PromptSourcesBranch>, RpcError> {
    match dim_agent_runtime::line_owner::<PromptSourcesBranch>(scope, ROOT_BRANCH_ID) {
        Ok(service) => Ok(service),
        Err(RouteError::SessionClosing(_)) => Err(RpcError::closed()),
        Err(_) => Err(RpcError::app(
            -32000,
            UNAVAILABLE,
            "This Session's prompt sources are unavailable",
        )),
    }
}

async fn adopt_language(
    scope: &SessionScope,
    line: &str,
) -> Result<dim_agent_runtime::ConfigureOutcome, RpcError> {
    let update = prompt_sources::language_update();
    let language = cell(scope)?.language();
    let value = language.get().language;
    let adoption = dim_agent_capabilities::prompt::PromptAdoption {
        model: update.model,
        sources: update
            .sources
            .into_iter()
            .map(|target| {
                let entry = prompt_sources::language_entry(value, target.scope.clone());
                dim_agent_capabilities::prompt::PromptSourceAdoption { target, entry }
            })
            .collect(),
    };
    let reply = scope
        .line_call(LineCall::new(
            line,
            "prompt",
            "adoptSources",
            vec![serde_json::to_value(&adoption).expect("an adoption is data")],
        ))
        .await?;
    serde_json::from_value(reply.unwrap_or_default())
        .map_err(|error| RpcError::app(-32603, "configure", error.to_string()))
}

fn language_value(language: Option<ReplyLanguage>) -> Value {
    json!({ "language": language.map(ReplyLanguage::code) })
}
