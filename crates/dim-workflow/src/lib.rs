//! Workflow definitions and run records for the native Workflow owner.
//!
//! This crate owns the external script definition boundary, the run archive and
//! the native Workflow owner: [`script_owner`] is the process owner and
//! [`script_session`] the Session tool. The steps modules ([`definition`],
//! [`store`], [`engine`], [`catalog`], [`document`], [`owner`], [`session`] and
//! [`script`]) are the design this one replaces and still compile.

pub mod catalog;
pub mod definition;
pub mod document;
pub mod engine;
pub mod owner;
pub mod run_archive;
pub mod script;
pub mod script_definition;
pub mod script_engine;
pub mod script_events;
pub mod script_owner;
pub mod script_report;
pub mod script_run;
pub mod script_session;
pub mod script_stage;
pub mod session;
mod storage;
pub mod store;

pub use catalog::{Catalog, CatalogError, SaveRequest};
pub use definition::{
    Definition, DefinitionError, Execution, Parameter, Parameters, Policy, Schema, ScriptLanguage,
    Stage as DefinitionStage, Step, Target,
};
pub use document::{DefinitionEntry, DefinitionSource, WorkflowDocument};
pub use script_owner::{
    Caller, ControlAction, RunAction, RunReply, RunRequest, WorkflowError, WorkflowRuns, install,
};
pub use store::{Run, RunState, RunStore, Stage, StageState, StoreError};
