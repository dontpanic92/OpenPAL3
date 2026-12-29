use crosscom::ComRc;
use radiance::comdef::IUiHost;

use super::{MenuFrameContext, NativeLayout, Rect, ui_action};
use crate::openpal4::comdef::{IPal4MenuShell, IPal4MenuState};
use crate::openpal4::native_ui::Sprite;

struct TextField {
    bounds: Rect,
    font: i32,
    spacing: f32,
}

impl TextField {
    fn new(art: &NativeLayout, name: &str, spacing: f32) -> Self {
        Self {
            bounds: art.rect(name),
            font: if art.property(name, "Font") == "systemBold" {
                0
            } else {
                1
            },
            spacing,
        }
    }

    fn paint(&self, ui: &ComRc<IUiHost>, text: &str, [ox, oy]: [f32; 2], scale: f32) {
        let r = self.bounds;
        if r.w <= 0. || r.h <= 0. {
            return;
        }
        let font = self.font;
        let spacing = self.spacing;
        let paint_ui = ui.clone();
        let text = text.to_owned();
        ui.clip_rect(
            ox + r.x * scale,
            oy + r.y * scale,
            ox + (r.x + r.w) * scale,
            oy + (r.y + r.h) * scale,
            ui_action(move || {
                paint_ui.text_at_native_sc(
                    font,
                    ox + r.x * scale,
                    oy + r.y * scale,
                    13. * scale,
                    r.w * scale,
                    spacing * scale,
                    0.,
                    0.,
                    0.,
                    1.,
                    &text,
                )
            }),
        );
    }
}

pub(super) struct ItemDetails {
    property: [TextField; 2],
    equipment: [TextField; 2],
    role_name: TextField,
    role_names: [Sprite; 4],
}

impl ItemDetails {
    pub(super) fn new(property: &NativeLayout, equipment: &NativeLayout) -> Self {
        Self {
            property: [
                TextField::new(property, "PropertyDescription", 10.),
                TextField::new(property, "PropertyProp", 10.),
            ],
            equipment: [
                TextField::new(equipment, "StaticDescription", 9.),
                TextField::new(equipment, "StaticProperty", 9.),
            ],
            role_name: TextField::new(equipment, "StaticRoleName", 0.),
            role_names: ["yuntianhe", "hanlingsha", "liumengli", "murongziying"]
                .map(|image| equipment.sprite("zi0", image)),
        }
    }

    pub(super) fn paint_role_name(
        &self,
        ui: &ComRc<IUiHost>,
        game: &ComRc<IPal4MenuState>,
        role: i32,
        [ox, oy]: [f32; 2],
        scale: f32,
    ) {
        if let Some(sprite) = self.role_names.get(role as usize) {
            if sprite.texture() != 0 {
                sprite.draw(ui, self.role_name.bounds, ox, oy, scale);
            } else {
                self.role_name
                    .paint(ui, game.member_name(role), [ox, oy], scale);
            }
        }
    }

    pub(super) fn paint(
        &self,
        ui: &ComRc<IUiHost>,
        game: &ComRc<IPal4MenuState>,
        shell: &ComRc<IPal4MenuShell>,
        equipment: bool,
        role: i32,
        item: i32,
        retained: bool,
        origin: [f32; 2],
        scale: f32,
    ) {
        if item > 0 {
            let [description, effect] = if equipment {
                &self.equipment
            } else {
                &self.property
            };
            description.paint(ui, game.item_description(item), origin, scale);
            let effect_text = if equipment && retained {
                (0..6)
                    .find(|&slot| game.equipped_item(role, slot) == item)
                    .map(|slot| game.equipped_item_effect(role, slot))
                    .unwrap_or_else(|| game.item_effect(item))
            } else {
                game.item_effect(item)
            };
            effect.paint(ui, effect_text, origin, scale);
        }
        if equipment {
            shell.equipment_stats(
                ui.clone(),
                role,
                item,
                retained,
                origin[0],
                origin[1],
                scale,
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

    pub(super) fn paint(
        &self,
        frame: MenuFrameContext<'_>,
        shell: &ComRc<IPal4MenuShell>,
        equipment: bool,
        item: i32,
    ) {
        let MenuFrameContext {
            ui,
            origin,
            scale,
            pointer,
            clock,
        } = frame;
        if item <= 0 {
            shell.reset_preview();
            return;
        }
        let area = if equipment {
            self.equipment
        } else {
            self.property
        };
        if area.w > 0. && area.h > 0. {
            shell.preview(
                ui.clone(),
                item,
                origin[0],
                origin[1],
                scale,
                pointer.x,
                pointer.y,
                pointer.clicked,
                pointer.down,
                clock,
                area.x,
                area.y,
                area.w,
                area.h,
            );
        }
    }
}
