use std::cell::RefCell;

use crosscom::ComRc;
use radiance::ui::{UiNodeInspection, UiTree, UiVisual};

use super::{MenuPreview, NativeLayout, Rect};
use crate::openpal4::comdef::{IPal4MenuShell, IPal4MenuState};
use crate::openpal4::{
    menu_shell::Pal4MenuShell,
    native_ui::{MenuFrameContext, NativeTextBlock, Sprite, paint_region},
};

pub(super) struct ItemDetails {
    property: [NativeTextBlock; 2],
    equipment: [NativeTextBlock; 2],
    role_name: NativeTextBlock,
    role_names: [Sprite; 4],
    role_tree: RefCell<UiTree>,
    detail_trees: [UiTree; 2],
}

impl ItemDetails {
    pub(super) fn new(property: &NativeLayout, equipment: &NativeLayout) -> Self {
        let property_blocks = [
            NativeTextBlock::from_layout(property, "PropertyDescription", 10.),
            NativeTextBlock::from_layout(property, "PropertyProp", 10.),
        ];
        let equipment_blocks = [
            NativeTextBlock::from_layout(equipment, "StaticDescription", 9.),
            NativeTextBlock::from_layout(equipment, "StaticProperty", 9.),
        ];
        let role_name = NativeTextBlock::from_layout(equipment, "StaticRoleName", 0.);
        let detail_trees = [&property_blocks, &equipment_blocks].map(|[description, effect]| {
            UiTree::from_roots(vec![
                paint_region(0, "InventoryDescription", description.bounds),
                paint_region(1, "InventoryEffect", effect.bounds),
            ])
        });
        Self {
            property: property_blocks,
            equipment: equipment_blocks,
            role_tree: RefCell::new(UiTree::from_roots(vec![paint_region(
                0,
                "EquipmentRoleName",
                role_name.bounds,
            )])),
            role_name,
            role_names: ["yuntianhe", "hanlingsha", "liumengli", "murongziying"]
                .map(|image| equipment.sprite("zi0", image)),
            detail_trees,
        }
    }

    pub(super) fn paint_role_name(
        &self,
        frame: MenuFrameContext<'_>,
        game: &ComRc<IPal4MenuState>,
        role: i32,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        if let Some(sprite) = self.role_names.get(role as usize) {
            let artwork = sprite.texture() != 0;
            let text = (!artwork).then(|| game.member_name(role).to_owned());
            let mut tree = self.role_tree.borrow_mut();
            let node = &mut tree.roots_mut()[0];
            node.visual = if artwork {
                sprite.to_ui_visual()
            } else {
                UiVisual::None
            };
            node.custom_paint = !artwork;
            let resolved = tree.artwork_frame(frame.origin, frame.scale, None, None);
            tree.paint_frame_with(frame.ui, &resolved, &|_, ctx| {
                if let Some(text) = &text {
                    self.role_name.paint_retained(frame.ui, ctx, text);
                }
            });
            if let Some(nodes) = inspection {
                nodes.extend(tree.inspect_frame(&resolved));
            }
        }
    }

    pub(super) fn paint(
        &self,
        frame: MenuFrameContext<'_>,
        game: &ComRc<IPal4MenuState>,
        shell: &ComRc<IPal4MenuShell>,
        equipment: bool,
        role: i32,
        item: i32,
        retained: bool,
        details: Option<&mut Vec<UiNodeInspection>>,
        stats: Option<&mut Vec<UiNodeInspection>>,
    ) {
        if item > 0 {
            let blocks = if equipment {
                &self.equipment
            } else {
                &self.property
            };
            let description = game.item_description(item).to_owned();
            let effect_text = if equipment && retained {
                (0..6)
                    .find(|&slot| game.equipped_item(role, slot) == item)
                    .map(|slot| game.equipped_item_effect(role, slot))
                    .unwrap_or_else(|| game.item_effect(item))
            } else {
                game.item_effect(item)
            };
            let texts = [description, effect_text.to_owned()];
            let tree = &self.detail_trees[usize::from(equipment)];
            let resolved = tree.artwork_frame(frame.origin, frame.scale, None, None);
            tree.paint_frame_with(frame.ui, &resolved, &|_, ctx| {
                let index = ctx.id as usize;
                blocks[index].paint_retained(frame.ui, ctx, &texts[index]);
            });
            if let Some(nodes) = details {
                nodes.extend(tree.inspect_frame(&resolved));
            }
        }
        if equipment {
            shell.inner::<Pal4MenuShell>().paint_equipment_stats(
                frame.ui,
                role,
                item,
                retained,
                frame.origin,
                frame.scale,
                stats,
            );
        }
    }
}

pub(super) struct InventoryPreview {
    property: Rect,
    equipment: Rect,
}

impl InventoryPreview {
    pub(super) fn new(property: &NativeLayout, equipment: &NativeLayout, toolbar_top: f32) -> Self {
        let area = |art: &NativeLayout, panel: &str, bottom| {
            let label = art.rect("PropertyClassImage");
            let panel = art.rect(panel);
            Rect {
                x: label.x + label.w,
                y: 0.,
                w: panel.x - label.x - label.w,
                h: bottom,
            }
        };
        Self {
            property: area(property, "PropertyWindow", toolbar_top),
            equipment: area(equipment, "PanelList", equipment.rect("touxiang").y),
        }
    }

    pub(super) fn resolve(&self, equipment: bool, item: i32) -> Option<MenuPreview> {
        if item <= 0 {
            return Some(MenuPreview::Reset);
        }
        let area = if equipment {
            self.equipment
        } else {
            self.property
        };
        (area.w > 0. && area.h > 0.).then_some(MenuPreview::Show { item, area })
    }
}
