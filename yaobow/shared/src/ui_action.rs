use crosscom::{ComRc, IAction, IActionImpl};

struct UiAction(Box<dyn Fn()>);

ComObject_UiAction!(super::UiAction);

impl IActionImpl for UiAction {
    fn invoke(&self) {
        (self.0)();
    }
}

pub fn ui_action(body: impl Fn() + 'static) -> ComRc<IAction> {
    ComRc::from_object(UiAction(Box::new(body)))
}
