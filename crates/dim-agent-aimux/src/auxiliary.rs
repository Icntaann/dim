use crate::AimuxModels;
use dim_agent_capabilities::auxiliary_model::{self, AuxiliaryTarget};
use dim_agent_capabilities::host::{
    AuxiliaryError, AuxiliaryErrorCode, AuxiliaryReply, AuxiliaryRequest, CompleteAuxiliary,
    ModelHost, ResolveModelConnection,
};
use dim_agent_types::ModelId;
use std::{future::Future, pin::Pin, sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;

pub(crate) struct ConfiguredAuxiliary {
    pub(crate) models: Arc<AimuxModels>,
    pub(crate) connection: Arc<dyn ResolveModelConnection>,
    pub(crate) host: Arc<ModelHost>,
}

impl CompleteAuxiliary for ConfiguredAuxiliary {
    fn complete(
        &self,
        model: ModelId,
        request: AuxiliaryRequest,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<AuxiliaryReply, AuxiliaryError>> + Send + '_>> {
        Box::pin(async move {
            auxiliary_model::check(&request)?;
            let started = Instant::now();
            let result = match self.models.get(&model.provider_id, &model.model_id) {
                Ok(entry) => {
                    let target = AuxiliaryTarget {
                        model: model.clone(),
                        config: entry.defaults.clone(),
                        capability_snapshot: None,
                    };
                    auxiliary_model::complete(
                        &self.host,
                        self.connection.as_ref(),
                        target,
                        request,
                        &cancel,
                    )
                    .await
                }
                Err(_) => Err(unavailable()),
            };
            auxiliary_model::record(&model, started, result.as_ref());
            result
        })
    }
}

fn unavailable() -> AuxiliaryError {
    AuxiliaryError {
        code: AuxiliaryErrorCode::ModelUnavailable,
        message: "Model is unavailable".into(),
    }
}
