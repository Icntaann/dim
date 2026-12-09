mod clock;
mod document;
mod engine;
mod loops;
mod methods;
mod runs;
mod session;
mod watch;

#[cfg(feature = "testing")]
pub mod testing;

use dim_agent_runtime::{AgentBuilder, Names};
use rutis::host::DynPlugin;

pub use document::ScheduleDocument;
pub use loops::{LOOPS_FILE, Loop, LoopState, Loops};
pub use methods::{ScheduleJobs, SchedulerPlugin};
pub use runs::{RUNS_FILE, SchedulerError};
pub use session::SchedulerSession;

pub fn install(builder: &mut AgentBuilder) {
    install_with(builder, SchedulerTexts::default()).expect("the built-in texts are valid");
}

#[derive(Clone, Debug)]
pub struct SchedulerTexts {
    pub description: String,
}

impl Default for SchedulerTexts {
    fn default() -> Self {
        Self {
            description: session::DESCRIPTION.into(),
        }
    }
}

pub fn install_with(builder: &mut AgentBuilder, texts: SchedulerTexts) -> Result<(), String> {
    install_inner(builder, texts, SchedulerPlugin::new)
}

#[cfg(feature = "testing")]
pub fn install_with_testing(
    builder: &mut AgentBuilder,
    texts: SchedulerTexts,
    options: testing::TestingOptions,
) -> Result<(), String> {
    install_inner(builder, texts, move |names, texts| {
        SchedulerPlugin::new_with_testing(names, texts, options.clone())
    })
}

fn install_inner(
    builder: &mut AgentBuilder,
    texts: SchedulerTexts,
    make: impl Fn(&Names<'_>, std::sync::Arc<SchedulerTexts>) -> rutis::Result<SchedulerPlugin>
    + Send
    + Sync
    + 'static,
) -> Result<(), String> {
    let texts = std::sync::Arc::new(texts);
    builder
        .catalog_mut()
        .register_shared(dim_agent_runtime::names::name_of::<ScheduleJobs>())
        .register_shared(dim_agent_runtime::names::name_of::<Loops>());
    let deliveries = methods::DeliveryHolds::default();
    let host_deliveries = deliveries.clone();
    builder.plugin(move |names| {
        Ok(Box::new(methods::SchedulerDeliveryHost::new(
            names,
            host_deliveries.clone(),
        )?) as Box<dyn DynPlugin>)
    });
    builder.optional_plugin(move |names| {
        let mut plugin = make(names, texts.clone())?;
        plugin.deliveries = deliveries.clone();
        Ok(Box::new(plugin) as Box<dyn DynPlugin>)
    });
    Ok(())
}
