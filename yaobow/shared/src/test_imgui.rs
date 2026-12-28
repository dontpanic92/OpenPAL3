use std::{
    ops::{Deref, DerefMut},
    sync::{Mutex, MutexGuard},
};

static ACTIVE_CONTEXT: Mutex<()> = Mutex::new(());

pub(crate) struct TestContext {
    // Drop the active ImGui context before allowing another test to create one.
    context: imgui::Context,
    _guard: MutexGuard<'static, ()>,
}

pub(crate) fn context() -> TestContext {
    let guard = ACTIVE_CONTEXT
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    TestContext {
        context: imgui::Context::create(),
        _guard: guard,
    }
}

impl Deref for TestContext {
    type Target = imgui::Context;

    fn deref(&self) -> &Self::Target {
        &self.context
    }
}

impl DerefMut for TestContext {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.context
    }
}
