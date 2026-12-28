use radiance::ui::{UiEvent, UiPointer, UiSurface, UiTree};

use super::{EQUIPMENT, NativeLayout, PROPERTY, SLOTS, hit_button};

const LEFT: u32 = PROPERTY.len() as u32;
const RIGHT: u32 = LEFT + 1;
const FIRST_SLOT: u32 = RIGHT + 1;

pub(super) enum InventoryClick {
    Filter(i32),
    ChangeRole(i32),
    Unequip(i32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct EquippedSlot {
    pub(super) id: i32,
    pub(super) handle: Option<u64>,
}

pub(super) struct InventoryControls {
    property: UiTree,
    equipment: UiTree,
    slots: [Option<EquippedSlot>; SLOTS.len()],
}

impl InventoryControls {
    pub(super) fn new(property: &NativeLayout, equipment: &NativeLayout) -> Self {
        let build = |art: &NativeLayout, names: &[&str]| {
            UiTree::from_roots(
                names
                    .iter()
                    .enumerate()
                    .map(|(i, &name)| hit_button(i as u32, name, art.rect(name)))
                    .collect(),
            )
        };
        Self {
            property: build(property, &PROPERTY),
            equipment: build(
                equipment,
                &[&EQUIPMENT[..], &["BtnLeftArrow", "BtnRightArrow"], &SLOTS].concat(),
            ),
            slots: [None; SLOTS.len()],
        }
    }

    pub(super) fn reset(&mut self) {
        self.property.reset_pointer();
        self.equipment.reset_pointer();
    }

    pub(super) fn update(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
        equipment: Option<[EquippedSlot; SLOTS.len()]>,
    ) -> (bool, Option<InventoryClick>) {
        let tree = if let Some(items) = equipment {
            for (i, ((node, previous), item)) in self.equipment.roots_mut()[FIRST_SLOT as usize..]
                .iter_mut()
                .zip(&mut self.slots)
                .zip(items)
                .enumerate()
            {
                node.enabled = i != 0 && item.id > 0;
                let current = node.enabled.then_some(item);
                if *previous != current {
                    // Version both tracked copies and legacy slots without a handle.
                    node.binding_key = Some(node.binding_key.unwrap_or(0).wrapping_add(1));
                    *previous = current;
                }
            }
            &mut self.equipment
        } else {
            &mut self.property
        };
        let over = tree
            .pointer_target(origin, scale, pointer.x, pointer.y)
            .is_some();
        let (_, events) = tree.update_frame(surface, origin, [scale; 2], pointer, None);
        let click = if pointer.released {
            events.into_iter().find_map(|event| match event {
                UiEvent::Clicked { id: LEFT, .. } => Some(InventoryClick::ChangeRole(-1)),
                UiEvent::Clicked { id: RIGHT, .. } => Some(InventoryClick::ChangeRole(1)),
                UiEvent::Clicked { id, .. } if id < LEFT => {
                    Some(InventoryClick::Filter(id as i32 - 1))
                }
                UiEvent::Clicked { id, .. } if id >= FIRST_SLOT => {
                    Some(InventoryClick::Unequip((id - FIRST_SLOT) as i32))
                }
                _ => None,
            })
        } else {
            None
        };
        (over, click)
    }
}
