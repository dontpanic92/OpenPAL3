use crosscom::{ComRc, IAction, IActionImpl};

pub(crate) struct Pal4UiAction(Box<dyn Fn()>);

ComObject_Pal4UiAction!(super::Pal4UiAction);

impl IActionImpl for Pal4UiAction {
    fn invoke(&self) {
        (self.0)();
    }
}

pub(crate) fn ui_action(body: impl Fn() + 'static) -> ComRc<IAction> {
    ComRc::from_object(Pal4UiAction(Box::new(body)))
}
