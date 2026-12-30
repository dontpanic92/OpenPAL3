use crosscom::ComRc;
use radiance::ui::{ControlKind, UiNode, UiNodeInspection, UiRect, UiTree, UiVisual};

use super::{MenuPreview, NativeLayout, Rect};
use crate::openpal4::comdef::{IPal4MenuShell, IPal4MenuState};
use crate::openpal4::{
    menu_shell::{Pal4MenuShell, PreparedEquipmentStats},
    native_ui::{MenuFrameContext, NativeTextBlock, Sprite, paint_region},
};

struct PreparedTextDetails {
    tree: UiTree,
    blocks: [NativeTextBlock; 2],
    texts: [String; 2],
}

pub(super) struct PreparedItemDetails {
    text: Option<PreparedTextDetails>,
    equipment: Option<PreparedEquipmentStats>,
}

pub(super) struct PreparedItemHeading {
    pub(super) tree: UiTree,
    text: Option<(NativeTextBlock, String)>,
}

impl PreparedItemHeading {
    pub(super) fn artwork(tree: UiTree) -> Self {
        Self { tree, text: None }
    }

    pub(super) fn paint(
        &self,
        frame: MenuFrameContext<'_>,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        let resolved = self
            .tree
            .artwork_frame(frame.origin, frame.scale, None, None);
        self.tree.paint_frame_with(frame.ui, &resolved, &|_, ctx| {
            if let Some((block, text)) = &self.text {
                block.paint_retained(frame.ui, ctx, text);
            }
        });
        if let Some(nodes) = inspection {
            self.tree.append_inspection(&resolved, nodes);
        }
    }
}

fn detail_tree([description, effect]: [NativeTextBlock; 2]) -> UiTree {
    let mut group = UiNode::new(2, "InventoryDetails", UiRect::default(), ControlKind::Panel);
    group.children = vec![
        paint_region(0, "InventoryDescription", description.bounds),
        paint_region(1, "InventoryEffect", effect.bounds),
    ];
    UiTree::from_roots(vec![group])
}

pub(super) struct ItemDetails {
    property: [NativeTextBlock; 2],
    equipment: [NativeTextBlock; 2],
    role_name: NativeTextBlock,
    role_names: [Sprite; 4],
    role_tree: UiTree,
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
        let detail_trees = [property_blocks, equipment_blocks].map(detail_tree);
        Self {
            property: property_blocks,
            equipment: equipment_blocks,
            role_tree: UiTree::from_roots(vec![paint_region(
                0,
                "EquipmentRoleName",
                role_name.bounds,
            )]),
            role_name,
            role_names: ["yuntianhe", "hanlingsha", "liumengli", "murongziying"]
                .map(|image| equipment.sprite("zi0", image)),
            detail_trees,
        }
    }

    pub(super) fn prepare_role_name(
        &self,
        game: &ComRc<IPal4MenuState>,
        role: i32,
    ) -> Option<PreparedItemHeading> {
        self.role_names.get(role as usize).map(|sprite| {
            let artwork = sprite.texture() != 0;
            let text = (!artwork).then(|| (self.role_name, game.member_name(role).to_owned()));
            let mut tree = self.role_tree.clone();
            let node = &mut tree.roots_mut()[0];
            node.visual = if artwork {
                sprite.to_ui_visual()
            } else {
                UiVisual::None
            };
            node.custom_paint = !artwork;
            PreparedItemHeading { tree, text }
        })
    }

    pub(super) fn prepare(
        &self,
        game: &ComRc<IPal4MenuState>,
        shell: &ComRc<IPal4MenuShell>,
        equipment: bool,
        role: i32,
        item: i32,
        retained: bool,
    ) -> PreparedItemDetails {
        let text = (item > 0).then(|| {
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
            PreparedTextDetails {
                tree: self.detail_trees[usize::from(equipment)].clone(),
                blocks: *blocks,
                texts: [description, effect_text.to_owned()],
            }
        });
        let equipment = equipment.then(|| {
            shell
                .inner::<Pal4MenuShell>()
                .prepare_equipment_presentation(role, item, retained)
        });
        PreparedItemDetails { text, equipment }
    }
}

impl PreparedItemDetails {
    pub(super) fn paint(
        &self,
        frame: MenuFrameContext<'_>,
        details: Option<&mut Vec<UiNodeInspection>>,
        stats: Option<&mut Vec<UiNodeInspection>>,
    ) {
        if let Some(PreparedTextDetails {
            tree,
            blocks,
            texts,
        }) = &self.text
        {
            let resolved = tree.artwork_frame(frame.origin, frame.scale, None, None);
            tree.paint_frame_with(frame.ui, &resolved, &|_, ctx| {
                let index = ctx.id as usize;
                blocks[index].paint_retained(frame.ui, ctx, &texts[index]);
            });
            if let Some(nodes) = details {
                tree.append_inspection(&resolved, nodes);
            }
        }
        if let Some(equipment) = &self.equipment {
            equipment.paint(frame.ui, frame.origin, frame.scale, stats);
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

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::ui::UiPointer;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn prepared_detail_group_can_be_replayed_and_hidden() {
        let bounds = Rect {
            x: 30.,
            y: 40.,
            w: 200.,
            h: 60.,
        };
        let blocks = [
            NativeTextBlock::new(bounds, 1, 9.),
            NativeTextBlock::new(Rect { y: 100., ..bounds }, 1, 9.),
        ];
        let mut prepared = PreparedItemDetails {
            text: Some(PreparedTextDetails {
                tree: detail_tree(blocks),
                blocks,
                texts: ["description".into(), "effect".into()],
            }),
            equipment: None,
        };
        let (recording, ui) = RecordingUiHost::create();
        let frame = MenuFrameContext {
            ui: &ui,
            origin: [120., 0.],
            scale: 1.2,
            pointer: UiPointer::disabled(),
            clock: 0.,
        };
        prepared.paint(frame, None, None);
        let expected = std::mem::take(&mut *recording.calls.borrow_mut());
        for text in ["description", "effect"] {
            assert!(
                expected
                    .iter()
                    .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == text))
            );
        }
        prepared.paint(frame, None, None);
        assert_eq!(std::mem::take(&mut *recording.calls.borrow_mut()), expected);
        prepared.text.as_mut().unwrap().tree.root_mut().visible = false;
        prepared.paint(frame, None, None);
        assert!(recording.calls.borrow().is_empty());
    }
}
