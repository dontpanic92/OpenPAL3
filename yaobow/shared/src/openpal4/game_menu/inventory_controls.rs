use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{
        ControlKind, UiEvent, UiLayeredPointer, UiNode, UiNodeInspection, UiPointer, UiRect,
        UiTree, UiTreeFrame,
    },
};

use super::{NativeLayout, Rect};
use crate::openpal4::{
    comdef::IPal4MenuState,
    menu_state::Pal4MenuState,
    native_ui::{MenuFrameContext, Sprite, hit_button},
};

const PROPERTY: [&str; 6] = [
    "NewProp",
    "PropCure",
    "Attack",
    "Auxiliary",
    "PropMaterial",
    "PropScenario",
];
const EQUIPMENT: [&str; 6] = [
    "BtnEquipmentClass5",
    "BtnEquipmentClass0",
    "BtnEquipmentClass1",
    "BtnEquipmentClass2",
    "BtnEquipmentClass3",
    "BtnEquipmentClass4",
];
const SLOTS: [&str; 6] = [
    "ImageRoleEquip1",
    "ImageRoleEquip4",
    "ImageRoleEquip2",
    "ImageRoleEquip3",
    "ImageRoleEquip5",
    "ImageRoleEquip6",
];

const LEFT: u32 = PROPERTY.len() as u32;
const RIGHT: u32 = LEFT + 1;
const FIRST_SLOT: u32 = RIGHT + 1;

pub(super) enum InventoryClick {
    Filter(i32),
    ChangeRole(i32),
    Unequip(i32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct EquippedSlot {
    id: i32,
    handle: Option<u64>,
}

struct CategorySelector {
    title: UiTree,
    titles: [Sprite; PROPERTY.len()],
}

impl CategorySelector {
    fn new(property: &NativeLayout, equipment: &NativeLayout) -> Self {
        property.image("PropertyClassImage", 0, "zi0", "wupin");
        equipment.image("PropertyClassImage", 0, "zi0", "zhuangbei");
        let r = property.rect("PropertyText");
        Self {
            title: UiTree::from_roots(vec![UiNode::new(
                0,
                "InventoryCategoryTitle",
                UiRect::new(r.x, r.y, r.w, r.h),
                ControlKind::Static,
            )]),
            titles: [
                "xinzenga",
                "huifu",
                "gongjiwupin",
                "fuzhuwuping",
                "cailiao",
                "juqing",
            ]
            .map(|image| property.sprite("zi0", image)),
        }
    }

    fn nodes(art: &NativeLayout, equipment: bool) -> impl Iterator<Item = UiNode> + '_ {
        let names = if equipment { EQUIPMENT } else { PROPERTY };
        names
            .into_iter()
            .enumerate()
            .map(|(i, name)| hit_button(i as u32, name, art.rect(name)))
    }
}

struct EquippedSlots {
    bounds: [Rect; SLOTS.len()],
    bindings: [Option<EquippedSlot>; SLOTS.len()],
}

impl EquippedSlots {
    fn new(art: &NativeLayout) -> Self {
        Self {
            bounds: SLOTS.map(|name| art.rect(name)),
            bindings: [None; SLOTS.len()],
        }
    }

    fn nodes(&self) -> impl Iterator<Item = UiNode> + '_ {
        SLOTS
            .into_iter()
            .zip(self.bounds)
            .enumerate()
            .map(|(i, (name, bounds))| hit_button(FIRST_SLOT + i as u32, name, bounds))
    }

    fn bind(&mut self, nodes: &mut [UiNode], game: &ComRc<IPal4MenuState>, role: i32) {
        let handles = game.inner::<Pal4MenuState>().equipped_handles(role);
        for (i, ((node, previous), handle)) in nodes
            .iter_mut()
            .zip(&mut self.bindings)
            .zip(handles)
            .enumerate()
        {
            let id = game.equipped_item(role, i as i32);
            node.enabled = i != 0 && id > 0;
            let current = node.enabled.then_some(EquippedSlot { id, handle });
            if *previous != current {
                // Version both tracked copies and legacy slots without a handle.
                node.set_binding_key(Some(node.binding_key().unwrap_or(0).wrapping_add(1)));
                *previous = current;
            }
        }
    }
}

pub(super) struct EquipmentControlsState {
    pub(super) role: i32,
    pub(super) header: i32,
    pub(super) focused_slot: i32,
}

pub(super) struct InventoryControlsFrame {
    pub(super) list_pointer: UiPointer,
    pub(super) controls_pointer: UiPointer,
    pub(super) click: Option<InventoryClick>,
    pub(super) hovered_slot: Option<i32>,
    pub(super) frame: UiTreeFrame,
}

pub(super) struct InventoryControls {
    property: UiTree,
    equipment: UiTree,
    categories: CategorySelector,
    slots: EquippedSlots,
    pointer: UiLayeredPointer,
}

impl InventoryControls {
    pub(super) fn tree(&self, equipment: bool) -> &UiTree {
        if equipment {
            &self.equipment
        } else {
            &self.property
        }
    }

    pub(super) fn new(property: &NativeLayout, equipment: &NativeLayout) -> Self {
        let categories = CategorySelector::new(property, equipment);
        let slots = EquippedSlots::new(equipment);
        let arrows = [(LEFT, "BtnLeftArrow"), (RIGHT, "BtnRightArrow")]
            .into_iter()
            .map(|(id, name)| hit_button(id, name, equipment.rect(name)));
        Self {
            property: UiTree::from_roots(CategorySelector::nodes(property, false).collect()),
            equipment: UiTree::from_roots(
                CategorySelector::nodes(equipment, true)
                    .chain(arrows)
                    .chain(slots.nodes())
                    .collect(),
            ),
            categories,
            slots,
            pointer: UiLayeredPointer::default(),
        }
    }

    pub(super) fn paint_category_title(
        &mut self,
        frame: MenuFrameContext<'_>,
        category: i32,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        let title = &mut self.categories.title;
        let sprite = self.categories.titles.get((category + 1) as usize);
        let node = &mut title.roots_mut()[0];
        node.visible = sprite.is_some_and(|sprite| sprite.texture() != 0);
        node.visual = sprite.map(Sprite::to_ui_visual).unwrap_or_default();
        let resolved = title.artwork_frame(frame.origin, frame.scale, None, None);
        title.paint_frame(frame.ui, &resolved);
        if let Some(nodes) = inspection {
            *nodes = title.inspect_frame(&resolved);
        }
    }

    pub(super) fn reset(&mut self) {
        self.property.reset_pointer();
        self.equipment.reset_pointer();
        self.pointer = UiLayeredPointer::default();
    }

    pub(super) fn update(
        &mut self,
        ui: &ComRc<IUiHost>,
        pointer: UiPointer,
        game: &ComRc<IPal4MenuState>,
        category: i32,
        equipment: Option<EquipmentControlsState>,
        pointer_moved: bool,
    ) -> InventoryControlsFrame {
        let tree = if let Some(state) = &equipment {
            self.slots.bind(
                &mut self.equipment.roots_mut()[FIRST_SLOT as usize..],
                game,
                state.role,
            );
            &mut self.equipment
        } else {
            &mut self.property
        };
        for node in tree.roots_mut() {
            node.set_selected(node.id < LEFT && node.id as i32 - 1 == category);
            node.focused = equipment.as_ref().is_some_and(|state| match node.id {
                LEFT => state.header == 1,
                RIGHT => state.header == 2,
                id if id >= FIRST_SLOT => (id - FIRST_SLOT) as i32 == state.focused_slot,
                _ => false,
            });
        }
        let over = tree
            .pointer_target([0.; 2], 1., pointer.x, pointer.y)
            .is_some();
        let (list_pointer, controls_pointer) = self.pointer.route(pointer, over);
        let (frame, events) = tree.update_frame(ui, [0.; 2], [1.; 2], controls_pointer, None);
        let hovered_slot = tree.roots().iter().find_map(|node| {
            (node.id >= FIRST_SLOT && frame.root_control_state(node).hovered)
                .then(|| (node.id - FIRST_SLOT) as i32)
        });
        if hovered_slot.is_some() && pointer_moved {
            for node in tree
                .roots_mut()
                .iter_mut()
                .filter(|node| node.id >= FIRST_SLOT)
            {
                node.focused = false;
            }
        }
        let click = if controls_pointer.released {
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
        InventoryControlsFrame {
            list_pointer,
            controls_pointer,
            click,
            hovered_slot,
            frame,
        }
    }
}
