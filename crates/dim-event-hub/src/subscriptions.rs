use crate::{
    error::EventHubError,
    hub::Shared,
    model::{ListRequest, Origin, SubscribeRequest, SubscribeTarget, UnsubscribeRequest},
    subscribe::subscription_unknown,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionCall {
    pub session_id: String,
    pub types: Vec<String>,
    #[serde(default, rename = "match")]
    pub matches: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub mode: Option<dim_agent_types::InputMode>,
    #[serde(default)]
    pub branch_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnsubscribeCall {
    pub session_id: String,
    pub subscription_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListCall {
    pub session_id: String,
}

pub struct EventSubscriptions {
    shared: Arc<Shared>,
}

impl EventSubscriptions {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    pub fn sources(&self) -> Value {
        self.shared.sources()
    }

    pub async fn subscribe(&self, call: SubscriptionCall) -> Result<Value, EventHubError> {
        self.shared
            .subscribe(
                Origin::Tool,
                SubscribeRequest {
                    types: call.types,
                    matches: call.matches,
                    target: SubscribeTarget {
                        session_id: call.session_id,
                        branch_id: call.branch_id,
                    },
                    mode: call.mode,
                },
            )
            .await
    }

    pub async fn unsubscribe(&self, call: UnsubscribeCall) -> Result<Value, EventHubError> {
        let belongs = self.shared.store.read().into_iter().any(|subscription| {
            subscription.id == call.subscription_id
                && subscription.target.session_id == call.session_id
        });
        if !belongs {
            return Err(subscription_unknown(&call.subscription_id));
        }
        self.shared
            .unsubscribe(UnsubscribeRequest {
                subscription_id: call.subscription_id,
            })
            .await
    }

    pub fn list(&self, call: ListCall) -> Value {
        self.shared.subscriptions(ListRequest {
            session_id: Some(call.session_id),
        })
    }
}
