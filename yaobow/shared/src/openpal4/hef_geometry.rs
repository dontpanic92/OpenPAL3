use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    comdef::{IComponent, IComponentImpl, IEntity},
    math::Vec3,
};

use super::comdef::IPal4HefHookGeometry;

pub(crate) struct Pal4HefHookGeometry {
    positions: RefCell<Option<Rc<[Vec3]>>>,
}

ComObject_Pal4HefHookGeometry!(super::Pal4HefHookGeometry);

impl super::comdef::IPal4HefHookGeometryImpl for Pal4HefHookGeometry {}

impl IComponentImpl for Pal4HefHookGeometry {
    fn on_loading(&self) {}
    fn on_updating(&self, _: f32) {}
    fn on_unloading(&self) {}
}

impl Pal4HefHookGeometry {
    pub(crate) fn set_static_positions(hook: &ComRc<IEntity>, positions: Option<Rc<[Vec3]>>) {
        if let Some(component) = hook.get_component(IPal4HefHookGeometry::uuid()) {
            *component.inner::<Self>().positions.borrow_mut() = positions;
        } else {
            let component = ComRc::<IPal4HefHookGeometry>::from_object(Self {
                positions: RefCell::new(positions),
            });
            hook.add_component(
                IPal4HefHookGeometry::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
        }
    }

    pub(super) fn static_positions(hook: &ComRc<IEntity>) -> Option<Rc<[Vec3]>> {
        hook.get_component(IPal4HefHookGeometry::uuid())?
            .inner::<Self>()
            .positions
            .borrow()
            .clone()
    }
}
