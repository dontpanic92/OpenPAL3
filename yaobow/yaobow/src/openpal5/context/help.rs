use common::store_ext::StoreExt2;
use radiance::ui::{
    ImmediateWindowOptions, UiEvent, UiFont, UiPointer, UiRect, UiSprite, UiSurface, UiTree,
};
use shared::GameType;

use super::Pal5ScriptContext;
use super::ui::{script_button_state, script_overlay_node, script_window_pointer};
use crate::openpal5::ui::xml::{LayoutVariant, local_rect, required_f32, required_u32};

struct HelpButton {
    rect: UiRect,
    pictures: [u32; 4],
    sound: Option<u32>,
}

struct HelpNavigation {
    previous: HelpButton,
    next: HelpButton,
    number: UiRect,
    font_size: f32,
}

struct HelpLayout {
    reference: [f32; 2],
    plane: UiRect,
    background: Option<u32>,
    picture: UiRect,
    close: HelpButton,
    navigation: Option<HelpNavigation>,
}

pub(super) struct HelpDialog {
    layout: HelpLayout,
    pictures: Vec<u32>,
    page: usize,
    tree: UiTree,
}

const BACKGROUND: u32 = 0;
const PAGE: u32 = 1;
const PREVIOUS: u32 = 2;
const NEXT: u32 = 3;
const NUMBER: u32 = 4;
const CLOSE: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HelpAction {
    Previous,
    Next,
    Close,
}

struct HelpArt {
    background: Option<UiSprite>,
    page: Option<UiSprite>,
    previous: [Option<UiSprite>; 4],
    next: [Option<UiSprite>; 4],
    close: [Option<UiSprite>; 4],
}

impl HelpDialog {
    fn new(layout: HelpLayout, pictures: Vec<u32>) -> Self {
        let mut nodes = Vec::with_capacity(6);
        if layout.background.is_some() {
            nodes.push(script_overlay_node(
                BACKGROUND,
                "Help frame",
                layout.plane,
                false,
            ));
        }
        nodes.push(script_overlay_node(
            PAGE,
            "Help page",
            layout.picture,
            false,
        ));
        if let Some(nav) = &layout.navigation {
            nodes.extend([
                script_overlay_node(PREVIOUS, "Previous page", nav.previous.rect, true),
                script_overlay_node(NEXT, "Next page", nav.next.rect, true),
                script_overlay_node(NUMBER, "Page number", nav.number, false),
            ]);
        }
        nodes.push(script_overlay_node(
            CLOSE,
            "Close help",
            layout.close.rect,
            true,
        ));
        Self {
            layout,
            pictures,
            page: 0,
            tree: UiTree::from_roots(nodes),
        }
    }

    fn present(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
        art: &HelpArt,
    ) -> Option<HelpAction> {
        for (id, enabled) in [
            (PREVIOUS, self.page > 0),
            (NEXT, self.page + 1 < self.pictures.len()),
        ] {
            if let Some(node) = self.tree.node_mut(id) {
                node.set_enabled(enabled);
            }
        }
        let number = self.layout.navigation.as_ref().map(|nav| {
            let text = (self.page + 1).to_string();
            let [w, h] = surface.measure_text_with_font(
                UiFont::Current,
                Some(nav.font_size * scale),
                0.,
                &text,
            );
            (text, nav.font_size, [w / scale, h / scale])
        });
        let (frame, events) = self
            .tree
            .update_frame(surface, origin, [scale; 2], pointer, None);
        self.tree
            .paint_frame_scoped(surface, &frame, &|scope, ctx| {
                let state = script_button_state(ctx);
                let sprite = match ctx.id {
                    BACKGROUND => art.background,
                    PAGE => art.page,
                    PREVIOUS => art.previous[state],
                    NEXT => art.next[state],
                    CLOSE => art.close[state],
                    NUMBER => {
                        if let Some((text, size, [w, h])) = &number {
                            let bounds = scope.local_bounds();
                            let position = [(bounds.width - w) * 0.5, (bounds.height - h) * 0.5];
                            scope.text(UiFont::Current, position, Some(*size), [1.; 4], text);
                        }
                        None
                    }
                    _ => unreachable!("unknown help dialog node"),
                };
                if let Some(sprite) = sprite {
                    scope.sprite(sprite, scope.local_bounds());
                }
            });
        events.iter().find_map(|event| match event {
            UiEvent::Clicked { id: PREVIOUS, .. } => Some(HelpAction::Previous),
            UiEvent::Clicked { id: NEXT, .. } => Some(HelpAction::Next),
            UiEvent::Clicked { id: CLOSE, .. } => Some(HelpAction::Close),
            _ => None,
        })
    }
}

impl Pal5ScriptContext {
    pub(super) fn script_picture_modal_open(&self) -> bool {
        self.picture_dialog.is_some() || self.help_dialog.is_some()
    }

    pub fn ui_show_help_dialog(&mut self, argument: f64) {
        let Some(id) = super::title_arg(argument) else {
            log::warn!("PAL5: invalid ShowHelpDlg({argument})");
            return;
        };
        let id = id as f32 as i32;
        let prequel = self.game == GameType::PAL5Q;
        let vfs = self.asset_loader.vfs();
        let stem = if prequel { "HelpWindow" } else { "Help" };
        let [w, h] = self.ui.frame_input().viewport.size;
        let suffix = LayoutVariant::for_display(w, h).suffix();
        let layout = vfs
            .read_to_end(format!("/UI/{stem}{suffix}.xml"))
            .or_else(|_| vfs.read_to_end(format!("/UI/{stem}.xml")))
            .ok()
            .and_then(|raw| parse_layout(&raw, prequel));
        let Some(layout) = layout else {
            log::warn!("PAL5: unable to open ShowHelpDlg without valid {stem} layout");
            return;
        };
        let pictures = if prequel {
            vfs.read_to_end("/Config/Data/help.xml")
                .ok()
                .and_then(|raw| parse_topic(&raw, id))
        } else {
            u32::try_from(id)
                .ok()
                .filter(|&pic| pic != 0)
                .map(|pic| vec![pic])
        };
        let Some(pictures) = pictures else {
            log::warn!("PAL5: ShowHelpDlg could not resolve help ID {id}");
            return;
        };
        let factory = self.component_factory.as_ref();
        if self
            .ui_atlas
            .sprite_frame(vfs, factory, layout.close.pictures[0])
            .is_none()
        {
            log::warn!("PAL5: unable to open ShowHelpDlg({id}) without its return button");
            return;
        }
        if self
            .ui_atlas
            .sprite_frame(vfs, factory, pictures[0])
            .is_none()
        {
            log::warn!("PAL5: missing ShowHelpDlg picture {}", pictures[0]);
        }
        self.help_dialog = Some(HelpDialog::new(layout, pictures));
    }

    pub(super) fn update_help_dialog(&mut self) {
        let Some(dialog) = &mut self.help_dialog else {
            return;
        };
        let input = self.ui.frame_input();
        let display = input.viewport.size;
        let layout = &dialog.layout;
        let scale = (display[0] / layout.reference[0]).min(display[1] / layout.reference[1]);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [
            ((display[0] - layout.plane.width * scale) * 0.5).trunc(),
            ((display[1] - layout.plane.height * scale) * 0.5).trunc(),
        ];
        let vfs = self.asset_loader.vfs();
        let factory = self.component_factory.as_ref();
        let mut sprites = Vec::with_capacity(14);
        let mut load = |pic| self.ui_atlas.bind_sprite(vfs, factory, pic, &mut sprites);
        let background = layout.background.and_then(&mut load);
        let page = load(dialog.pictures[dialog.page]);
        let (previous, next) = layout
            .navigation
            .as_ref()
            .map_or(([None; 4], [None; 4]), |nav| {
                (
                    nav.previous.pictures.map(&mut load),
                    nav.next.pictures.map(&mut load),
                )
            });
        let art = HelpArt {
            background,
            page,
            previous,
            next,
            close: layout.close.pictures.map(load),
        };
        let mut action = None;
        let opts = ImmediateWindowOptions::fullscreen_overlay(display);
        self.ui
            .with_immediate_window("pal5_script_help", opts, |ui| {
                let pointer = script_window_pointer(ui, input.pointer, true);
                action = ui.with_native_game_font(|| {
                    ui.with_window_sprite_table_surface(&sprites, |surface| {
                        dialog.present(surface, origin, scale, pointer, &art)
                    })
                });
            });
        let Some(action) = action else { return };
        let sound = match action {
            HelpAction::Previous => {
                dialog.page -= 1;
                dialog
                    .layout
                    .navigation
                    .as_ref()
                    .and_then(|nav| nav.previous.sound)
            }
            HelpAction::Next => {
                dialog.page += 1;
                dialog
                    .layout
                    .navigation
                    .as_ref()
                    .and_then(|nav| nav.next.sound)
            }
            HelpAction::Close => dialog.layout.close.sound,
        };
        if action == HelpAction::Close {
            self.help_dialog = None;
        } else {
            let picture = dialog.pictures[dialog.page];
            if self.ui_atlas.sprite_frame(vfs, factory, picture).is_none() {
                log::warn!("PAL5: missing ShowHelpDlg picture {picture}");
            }
        }
        if let Some(sound) = sound {
            self.global_play_sound(f64::from(sound), 100.0);
        }
    }
}

fn parse_layout(raw: &[u8], prequel: bool) -> Option<HelpLayout> {
    let (xml, _) = encoding_rs::GBK.decode_without_bom_handling(raw);
    let doc = roxmltree::Document::parse(&xml).ok()?;
    let find = |name| doc.descendants().find(|node| node.has_tag_name(name));
    let child = |name| {
        find("Plane")?
            .children()
            .find(|node| node.has_tag_name(name))
    };
    let control_rect = |name| local_rect(&child(name)?).ok();
    let mut plane = local_rect(&find("Plane")?).ok()?;
    plane.x = 0.0;
    plane.y = 0.0;
    let button = |name| {
        let node = child(name)?;
        let pic = |attr| required_u32(&node, attr).ok();
        Some(HelpButton {
            rect: local_rect(&node).ok()?,
            pictures: [
                pic("NormalPic")?,
                pic("MouseOnPic")?,
                pic("MouseDownPic")?,
                pic("DisablePic")?,
            ],
            sound: pic("DownSound"),
        })
    };
    let (reference, background, navigation) = if prequel {
        let root = local_rect(&find("Planedimian")?).ok()?;
        let back = required_u32(&find("Plane")?, "NormalPic").ok()?;
        let navigation = HelpNavigation {
            previous: button("ButtonLeft")?,
            next: button("ButtonRight")?,
            number: control_rect("LabelNomber")?,
            font_size: required_f32(&child("LabelNomber")?, "CapFontSize").ok()?,
        };
        ([root.width, root.height], Some(back), Some(navigation))
    } else {
        ([1024.0, 768.0], None, None)
    };
    Some(HelpLayout {
        reference,
        plane,
        background,
        picture: control_rect("LabelPicshow")?,
        close: button(if prequel {
            "ButtonReturn"
        } else {
            "Buttonreturn"
        })?,
        navigation,
    })
}

fn parse_topic(raw: &[u8], id: i32) -> Option<Vec<u32>> {
    let (xml, _) = encoding_rs::GBK.decode_without_bom_handling(raw);
    let doc = roxmltree::Document::parse(&xml).ok()?;
    let row = doc.root_element().children().find(|node| {
        node.has_tag_name("row") && node.attribute("id").and_then(|id| id.parse().ok()) == Some(id)
    })?;
    let count = row.attribute("数量")?.parse::<usize>().ok()?;
    if !(1..=8).contains(&count) {
        return None;
    }
    (1..=count)
        .map(|index| {
            let attr = format!("图片id{index}");
            row.attribute(attr.as_str())?
                .parse::<u32>()
                .ok()
                .filter(|&pic| pic != 0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::ui::UiTextureId;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn retained_ui_acceptance_pal5q_help_paints_outgoing_page_before_navigation() {
        let button = |x| HelpButton {
            rect: UiRect::new(x, 60., 15., 15.),
            pictures: [0; 4],
            sound: None,
        };
        let mut dialog = HelpDialog::new(
            HelpLayout {
                reference: [100., 80.],
                plane: UiRect::new(0., 0., 100., 80.),
                background: Some(1),
                picture: UiRect::new(0., 0., 100., 60.),
                close: button(80.),
                navigation: Some(HelpNavigation {
                    previous: button(0.),
                    next: button(60.),
                    number: UiRect::new(30., 60., 20., 15.),
                    font_size: 12.,
                }),
            },
            vec![2, 3],
        );
        let (recording, surface) = RecordingUiHost::create();
        let sprite = |id| Some(UiSprite::new(UiTextureId(id), [0., 0., 1., 1.]));
        let mut art = HelpArt {
            background: sprite(1),
            page: sprite(2),
            previous: [10, 11, 12, 13].map(sprite),
            next: [20, 21, 22, 23].map(sprite),
            close: [30, 31, 32, 33].map(sprite),
        };
        let origin = [10., 20.];
        let scale = 2.;
        let frame = |dialog: &mut HelpDialog, art: &HelpArt, pointer| {
            recording.calls.borrow_mut().clear();
            let action = dialog.present(&surface, origin, scale, pointer, art);
            let calls = recording.calls.borrow();
            let draws = calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TintedImageRect { texture_com_id, .. } => Some(*texture_com_id),
                    UiCall::TextAt { s, .. } => s.parse::<i32>().ok().map(|page| -page),
                    _ => None,
                })
                .collect::<Vec<_>>();
            (action, draws)
        };
        fn release([x, y]: [f32; 2]) -> UiPointer {
            UiPointer {
                x,
                y,
                released: true,
                ..Default::default()
            }
        }
        let previous = [25., 150.];
        assert_eq!(
            frame(&mut dialog, &art, UiPointer::new(previous, true, true)).0,
            None
        );
        assert_eq!(
            frame(&mut dialog, &art, release(previous)),
            (None, vec![1, 2, 13, 20, -1, 30])
        );

        let next = [145., 150.];
        assert_eq!(
            frame(&mut dialog, &art, UiPointer::new(next, true, true)),
            (None, vec![1, 2, 13, 22, -1, 30])
        );
        assert_eq!(
            frame(&mut dialog, &art, release(next)),
            (Some(HelpAction::Next), vec![1, 2, 13, 21, -1, 30])
        );
        dialog.page += 1;
        art.page = sprite(3);
        assert_eq!(
            frame(&mut dialog, &art, UiPointer::disabled()),
            (None, vec![1, 3, 10, 23, -2, 30])
        );
    }

    #[test]
    fn help_topic_obeys_authored_count_and_picture_order() {
        let (xml, _, _) = encoding_rs::GBK.encode(
            r#"<data>
                <row id="5" 数量="2" 图片id1="4502" 图片id2="4514" 图片id3="4503"/>
                <row id="6" 数量="2" 图片id1="4503" 图片id2=""/>
            </data>"#,
        );
        assert_eq!(parse_topic(&xml, 5), Some(vec![4502, 4514]));
        assert_eq!(parse_topic(&xml, 6), None);
        assert_eq!(parse_topic(&xml, 4502), None);
    }

    #[test]
    fn help_layout_keeps_controls_relative_to_the_centered_plane() {
        let layout = parse_layout(
            br#"<Head><Planedimian Width="1440" Height="900">
                <Plane Left="298" Top="151" Width="800" Height="598" NormalPic="13136">
                    <LabelPicshow Width="800" Height="598"/>
                    <ButtonReturn Left="731" Top="544" Width="40" Height="40"
                                  NormalPic="2855" MouseOnPic="2856" MouseDownPic="2856" DisablePic="2855"/>
                    <ButtonLeft Left="320" Top="546" Width="38" Height="33"
                                NormalPic="12030" MouseOnPic="12031" MouseDownPic="12032" DisablePic="12033"/>
                    <ButtonRight Left="450" Top="546" Width="38" Height="33"
                                 NormalPic="12026" MouseOnPic="12027" MouseDownPic="12028" DisablePic="12029"/>
                    <LabelNomber Left="365" Top="546" Width="80" Height="35" CapFontSize="18"/>
                </Plane>
            </Planedimian></Head>"#,
            true,
        )
        .unwrap();
        assert_eq!([layout.plane.x, layout.plane.y], [0.0, 0.0]);
        assert_eq!([layout.close.rect.x, layout.close.rect.y], [731.0, 544.0]);
        assert_eq!(layout.navigation.unwrap().next.pictures[3], 12029);
    }
}
