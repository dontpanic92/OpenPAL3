use crosscom::ComRc;

use super::{MenuPreview, NativeLayout, Rect};
use crate::openpal4::comdef::{IPal4MenuShell, IPal4MenuState};
use crate::openpal4::native_ui::{MenuFrameContext, NativePainter, NativeTextBlock, Sprite};

pub(super) struct ItemDetails {
    property: [NativeTextBlock; 2],
    equipment: [NativeTextBlock; 2],
    role_name: NativeTextBlock,
    role_names: [Sprite; 4],
}

impl ItemDetails {
    pub(super) fn new(property: &NativeLayout, equipment: &NativeLayout) -> Self {
        Self {
            property: [
                NativeTextBlock::from_layout(property, "PropertyDescription", 10.),
                NativeTextBlock::from_layout(property, "PropertyProp", 10.),
            ],
            equipment: [
                NativeTextBlock::from_layout(equipment, "StaticDescription", 9.),
                NativeTextBlock::from_layout(equipment, "StaticProperty", 9.),
            ],
            role_name: NativeTextBlock::from_layout(equipment, "StaticRoleName", 0.),
            role_names: ["yuntianhe", "hanlingsha", "liumengli", "murongziying"]
                .map(|image| equipment.sprite("zi0", image)),
        }
    }

    pub(super) fn paint_role_name(
        &self,
        painter: NativePainter<'_>,
        game: &ComRc<IPal4MenuState>,
        role: i32,
    ) {
        if let Some(sprite) = self.role_names.get(role as usize) {
            if sprite.texture() != 0 {
                painter.sprite(sprite, self.role_name.bounds);
            } else {
                self.role_name.paint(painter, game.member_name(role));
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
    ) {
        if item > 0 {
            let [description, effect] = if equipment {
                &self.equipment
            } else {
                &self.property
            };
            let painter = frame.painter();
            description.paint(painter, game.item_description(item));
            let effect_text = if equipment && retained {
                (0..6)
                    .find(|&slot| game.equipped_item(role, slot) == item)
                    .map(|slot| game.equipped_item_effect(role, slot))
                    .unwrap_or_else(|| game.item_effect(item))
            } else {
                game.item_effect(item)
            };
            effect.paint(painter, effect_text);
        }
        if equipment {
            shell.equipment_stats(
                frame.ui.clone(),
                role,
                item,
                retained,
                frame.origin[0],
                frame.origin[1],
                frame.scale,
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
