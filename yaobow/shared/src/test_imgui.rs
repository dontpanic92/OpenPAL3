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

#[allow(dead_code)]
pub(crate) struct TestUiManager {
    manager: radiance::radiance::UiManager,
    _guard: MutexGuard<'static, ()>,
}

#[allow(dead_code)]
pub(crate) fn ui_manager() -> TestUiManager {
    let guard = ACTIVE_CONTEXT
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let manager = radiance::radiance::UiManager::new_headless();
    manager.prepare_headless_frame([800., 600.]);
    TestUiManager {
        manager,
        _guard: guard,
    }
}

impl TestUiManager {
    pub(crate) fn with_io<R>(&self, body: impl FnOnce(&mut imgui::Io) -> R) -> R {
        let context = self.manager.imgui_context();
        let mut guard = context.context_mut();
        body(guard.io_mut())
    }

    pub(crate) fn frame<R>(
        &self,
        delta_sec: f32,
        body: impl FnOnce(&radiance::radiance::UiManager) -> R,
    ) -> R {
        let result = std::cell::RefCell::new(None);
        let mut body = Some(body);
        self.manager.update(delta_sec, |_| {
            let f = body.take().unwrap();
            *result.borrow_mut() = Some(f(&self.manager));
        });
        result.into_inner().unwrap()
    }
}

impl Deref for TestUiManager {
    type Target = radiance::radiance::UiManager;

    fn deref(&self) -> &Self::Target {
        &self.manager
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
