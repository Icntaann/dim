use crate::{
    error::EventHubError,
    model::{
        DeclareRequest, ListRequest, SubscribeRequest, UnsubscribeRequest, validate_declaration,
    },
    state::InstanceState,
    store::{Store, Subscription},
};
use rutis::Ctx;
use rutis_bridge::session::HostDispatch;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(crate) struct Shared {
    pub(crate) ctx: Ctx,
    pub(crate) activity: Arc<dim_app_server::ProcessActivity>,
    pub(crate) sessions: Arc<dyn HostDispatch>,
    pub(crate) state: Arc<InstanceState>,
    pub(crate) store: Arc<Store>,
    pub(crate) stop: CancellationToken,
}

impl Shared {
    pub(crate) async fn declare(
        &self,
        ctx: &Ctx,
        request: DeclareRequest,
    ) -> Result<(), EventHubError> {
        validate_declaration(&request)?;
        self.state.catalog().declare(ctx, &request)
    }

    pub(crate) fn sources(&self) -> Value {
        json!({ "sources": self.state.catalog().report() })
    }

    pub(crate) fn subscriptions(&self, request: ListRequest) -> Value {
        let subscriptions: Vec<Subscription> = self
            .store
            .read()
            .into_iter()
            .filter(|subscription| {
                request
                    .session_id
                    .as_deref()
                    .is_none_or(|session_id| subscription.target.session_id == session_id)
            })
            .collect();
        json!({ "subscriptions": subscriptions })
    }

    pub(crate) async fn default_branch(&self, session_id: &str) -> Result<String, EventHubError> {
        match crate::publish::sessions(
            self.sessions.as_ref(),
            "defaultBranchId",
            json!({ "sessionId": session_id }),
        )
        .await
        {
            Ok(Ok(Some(value))) => value["defaultBranchId"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| {
                    EventHubError::transport("the sessions service answered no default branch")
                }),
            Ok(Ok(None)) => Err(EventHubError::transport(
                "the sessions service answered no default branch",
            )),
            Ok(Err(failure)) => Err(EventHubError::new(
                crate::error::sessions_code(&failure.code),
                failure.message,
            )),
            Err(message) => Err(EventHubError::transport(message)),
        }
    }

    pub(crate) async fn remove_session(&self, session_id: &str) {
        let _session = self.state.session_lock(session_id).await;
        let target = session_id.to_owned();
        let result = self
            .store
            .change(move |document| {
                let before = document.subscriptions.len();
                document
                    .subscriptions
                    .retain(|subscription| subscription.target.session_id != target);
                Ok((document.subscriptions.len() != before, ()))
            })
            .await;
        if let Err(error) = result {
            tracing::warn!(%error, session_id, "EventHub could not remove a deleted Session's subscriptions");
        }
    }

    pub(crate) async fn session_deleted(&self, session_id: &str) {
        self.remove_session(session_id).await;
    }

    pub(crate) async fn subscribe(
        self: &Arc<Self>,
        origin: crate::model::Origin,
        request: SubscribeRequest,
    ) -> Result<Value, EventHubError> {
        dim_app_server::ProcessActivity::keep_typed(&self.activity, &self.ctx, || {
            crate::subscribe::subscribe(self, origin, request)
        })
        .await
        .map_err(admission_error)?
    }

    pub(crate) async fn unsubscribe(
        self: &Arc<Self>,
        request: UnsubscribeRequest,
    ) -> Result<Value, EventHubError> {
        dim_app_server::ProcessActivity::keep_typed(&self.activity, &self.ctx, || {
            crate::subscribe::unsubscribe(self, &request.subscription_id)
        })
        .await
        .map_err(admission_error)?
    }
}

pub(crate) fn admission_error(error: dim_app_server::ProcessActivityError) -> EventHubError {
    match error {
        dim_app_server::ProcessActivityError::Paused { message } => {
            EventHubError::new("service_reloading", message)
        }
        dim_app_server::ProcessActivityError::Cancelled { message } => {
            EventHubError::new("cancelled", message)
        }
        dim_app_server::ProcessActivityError::WorkFailed { message, .. } => {
            EventHubError::failed(message)
        }
    }
}
