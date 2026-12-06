//! The context model the host assembles reads the Provider record's live route
//! for a selection saved before the route fact existed, so counting and
//! sending judge the unchanged route the same way.
use super::indexed::{OLD_OFFICIAL_SELECTION, replay_request};
use super::*;
use dim_agent_capabilities::context_model::ProductContextModel;
use dim_agent_capabilities::host::ResolveContextModel;
use dim_app_server::provider::{ProviderRouteCell, RouteContextModel};

#[tokio::test]
async fn the_route_context_model_reads_the_live_route_for_a_pre_upgrade_selection() {
    let home = temp_home("route-context");
    let (root, provider) = provider_root(&home).await;
    let cancel = CancellationToken::new();
    let id = "00000000-0000-4000-8000-000000003001";
    let mut config = input(
        id,
        "https://api.deepseek.com",
        StaticAuth::Anonymous,
        None,
        "route-context",
        100,
    );
    config.connection.driver_kind = "openai-responses".into();
    let mut entry = model("deepseek-flash", 100);
    entry.capabilities.context_window = Some(4_000);
    config.models = vec![entry];
    provider.create(config, &cancel).await.unwrap();

    let cell = ProviderRouteCell::default();
    let owner = provider.clone();
    cell.set(Arc::new(move |provider_id, model_id, cancel| {
        let owner = owner.clone();
        Box::pin(async move { owner.official_route(&provider_id, &model_id, &cancel).await })
    }));
    let model = RouteContextModel::new(Arc::new(ProductContextModel), cell);
    let old: dim_agent_types::ModelSelection =
        serde_json::from_str(OLD_OFFICIAL_SELECTION).unwrap();
    let request = replay_request(&old);
    let facts = model
        .resolve(request.clone(), cancel.clone())
        .await
        .unwrap();
    assert!(
        facts.count_tokens(&request) > facts.threshold_tokens(),
        "the live route counts the record the pre-upgrade selection hands back"
    );
    drop(root);
}
