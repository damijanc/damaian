//! Engines for tests that script a model and are not about setups.

use workspace_engine::{Config, WorkspaceEngine};

/// An engine that does not ask the model for a project's setup before checks
/// (spec 122), so that the requests a test scripts are the ones it is about.
/// `setup_step.rs` and `setup_failures.rs` cover what the step does.
pub fn without_setup_step(config: Config) -> WorkspaceEngine {
    let mut engine = WorkspaceEngine::new(config);
    engine.chat_orchestrator.disable_setup_step_for_tests();
    engine
}
