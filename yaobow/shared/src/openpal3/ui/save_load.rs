use crosscom::ComRc;

use super::canvas::{Canvas, Pointer, two, variant};
use crate::openpal3::comdef::{IPal3MenuState, IPal3SaveSlots};

const ROOT: &str = "ui/GameMainUI/System/";

pub(super) struct Browser {
    pub slots: Option<ComRc<IPal3SaveSlots>>,
    pub saving: bool,
    pub confirmation: i32,
    pub feedback: String,
    first: i32,
    held: i32,
    selected: i32,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            slots: None,
            saving: false,
            confirmation: 0,
            feedback: String::new(),
            first: 0,
            held: -1,
            selected: 0,
        }
    }
}

impl Browser {
    pub fn begin(&mut self, slots: ComRc<IPal3SaveSlots>, saving: bool) {
        self.slots = Some(slots);
        self.saving = saving;
        self.first = 0;
        self.held = -1;
        self.confirmation = 0;
        self.feedback.clear();
        self.selected = 0;
    }

    pub fn paint(&mut self, c: &Canvas, standalone: bool, p: Pointer, blocked: bool) -> i32 {
        let Some(slots) = self.slots.clone() else {
            return 0;
        };
        let dx = if standalone { 68. } else { 0. };
        let top = if standalone { 62. } else { 40. };
        let bottom = if standalone { 526. } else { 500. };
        let modal = self.confirmation > 0;
        let interactive = !modal && !blocked;
        if blocked {
            self.held = -1;
        }
        let mut action = 0;
        c.clip([0., 0., 800., 600.], |c| {
            if standalone {
                c.blit("ui/Menu/JDHY/background.tga", 0., 0., 800., 600.);
            } else {
                c.blit(&format!("{ROOT}Frame.tga"), 670., 38., 114., 504.);
            }
            c.blit(
                &format!("{ROOT}TopBar.tga"),
                40. + dx,
                if standalone { 46. } else { 23. },
                584.,
                18.,
            );
            c.blit(&format!("{ROOT}BottomBar.tga"), 41. + dx, bottom, 583., 35.);
            if !standalone {
                let save = interactive && p.over(146., 5., 119., 32.);
                let load = interactive && p.over(398., 5., 119., 32.);
                c.blit(
                    &format!(
                        "{ROOT}{}",
                        if self.saving {
                            "Saveon.tga"
                        } else if save {
                            "Save1.tga"
                        } else {
                            "Save0.tga"
                        }
                    ),
                    146.,
                    5.,
                    119.,
                    32.,
                );
                c.blit(
                    &format!(
                        "{ROOT}{}",
                        if !self.saving {
                            "Loadon.tga"
                        } else if load {
                            "Load1.tga"
                        } else {
                            "Load0.tga"
                        }
                    ),
                    398.,
                    5.,
                    119.,
                    32.,
                );
                if interactive && p.button(&mut self.held, 100, save) {
                    self.saving = true;
                    self.feedback.clear();
                }
                if interactive && p.button(&mut self.held, 101, load) {
                    self.saving = false;
                    self.feedback.clear();
                }
            }
            let maximum = (slots.slot_count() - 5).max(0);
            if interactive && p.over(12. + dx, top, 650., bottom - top) {
                let wheel = c.ui.mouse_wheel();
                if wheel > 0. {
                    self.first -= 1;
                }
                if wheel < 0. {
                    self.first += 1;
                }
            }
            let uy = if standalone { 62. } else { 38. };
            let dy = if standalone { 527. } else { 503. };
            let up = interactive && p.over(634. + dx, uy, 25., 28.);
            let down = interactive && p.over(634. + dx, dy, 25., 28.);
            if interactive && p.button(&mut self.held, 102, up) {
                self.first -= 5;
            }
            if interactive && p.button(&mut self.held, 103, down) {
                self.first += 5;
            }
            self.first = self.first.clamp(0, maximum);
            c.blit(
                &format!("{ROOT}pgup{}.tga", variant(up, p.down)),
                634. + dx,
                uy,
                25.,
                28.,
            );
            c.blit(
                &format!("{ROOT}pgdw{}.tga", variant(down, p.down)),
                634. + dx,
                dy,
                25.,
                28.,
            );
            c.clip([12. + dx, top, 621. + dx, bottom], |c| {
                for row in 0..5 {
                    let slot = self.first + row + 1;
                    if slot > slots.slot_count() {
                        continue;
                    }
                    let x = 12. + dx;
                    let y = top + f64::from(row) * 92.;
                    let over = interactive && p.over(x, y, 609., 92.) && p.y < bottom;
                    let status = slots.status(slot);
                    let enabled = self.saving || status == 1;
                    c.blit(
                        &format!("{ROOT}Note{}.tga", variant(enabled && over, p.down)),
                        x,
                        y,
                        609.,
                        92.,
                    );
                    c.system_text(x + 29., y + 30., &slot.to_string(), false);
                    c.blit(
                        &format!("{ROOT}{}.tga", if self.saving { "cc" } else { "dq" }),
                        x + 62.,
                        y + 12.,
                        29.,
                        64.,
                    );
                    if status == 1 {
                        if interactive && over {
                            self.selected = slot;
                        }
                        for i in 0..5 {
                            let role = slots.member_role(slot, i);
                            if (0..5).contains(&role) {
                                let px = x + 96. + f64::from(i) * 58.;
                                c.blit(
                                    &format!(
                                        "{ROOT}{}.tga",
                                        ["jt", "xj", "lk", "zx", "cq"][role as usize]
                                    ),
                                    px,
                                    y + 12.,
                                    58.,
                                    64.,
                                );
                                c.system_text(
                                    px + 10.,
                                    y + 63.,
                                    &slots.role_level(slot, role).to_string(),
                                    false,
                                );
                            }
                        }
                        let seconds = slots.play_seconds(slot);
                        c.system_text(
                            x + 312.,
                            y + 6.,
                            &format!(
                                "{}:{}:{}",
                                two(seconds / 3600),
                                two((seconds / 60) % 60),
                                two(seconds % 60)
                            ),
                            false,
                        );
                        c.system_text(x + 312., y + 29., &slots.scene(slot), false);
                        c.system_text(
                            x + 312.,
                            y + 52.,
                            &format!("金钱 {}", slots.money(slot)),
                            false,
                        );
                        if self.selected == slot {
                            c.sprite(
                                slots.thumbnail(slot).as_ref(),
                                [x + 490., y + 12., x + 583., y + 81.],
                            );
                        }
                    } else {
                        c.system_text(
                            x + 312.,
                            y + 29.,
                            if status == 0 {
                                "空存档"
                            } else {
                                "存档损坏或不完整"
                            },
                            false,
                        );
                    }
                    if interactive && enabled && p.button(&mut self.held, slot, over) {
                        self.feedback.clear();
                        if self.saving && status != 0 {
                            self.confirmation = slot;
                        } else {
                            action = slot;
                        }
                    }
                }
            });
            let feedback = if self.feedback.is_empty() {
                format!(
                    "{} - {} / {}",
                    self.first + 1,
                    self.first + 5,
                    slots.slot_count()
                )
            } else {
                self.feedback.clone()
            };
            c.system_text(140. + dx, bottom + 7., &feedback, false);
            if standalone {
                let back = interactive && p.over(745., 537., 56., 63.);
                c.blit(
                    &format!("ui/Menu/Sub_Exit{}.tga", variant(back, p.down)),
                    745.,
                    537.,
                    56.,
                    64.,
                );
                if interactive && p.button(&mut self.held, 104, back) {
                    action = -1;
                }
            }
            if modal {
                paint_confirmation(c, p, &format!("覆盖存档 {}？", self.confirmation));
                if !blocked && p.button(&mut self.held, 105, confirmation_yes(p)) {
                    action = self.confirmation;
                    self.confirmation = 0;
                }
                if !blocked && p.button(&mut self.held, 106, confirmation_no(p)) {
                    self.confirmation = 0;
                }
            }
        });
        if !p.down {
            self.held = -1;
        }
        action
    }
}

pub(super) fn paint_confirmation(c: &Canvas, p: Pointer, message: &str) {
    let root = "ui/GameMainUI/MUIDialog/Normal/";
    c.blit(&format!("{root}DlgBackground.tga"), 250., 200., 308., 109.);
    c.blit(
        &format!("{root}Yes{}.tga", variant(confirmation_yes(p), p.down)),
        276.,
        277.,
        90.,
        26.,
    );
    c.blit(
        &format!("{root}No{}.tga", variant(confirmation_no(p), p.down)),
        442.,
        277.,
        90.,
        26.,
    );
    c.text(
        256.,
        206.,
        18.,
        [219. / 255., 219. / 255., 0., 1.],
        &format!("\n        {message}"),
    );
}

pub(super) fn confirmation_yes(p: Pointer) -> bool {
    p.over(276., 277., 90., 26.)
}
pub(super) fn confirmation_no(p: Pointer) -> bool {
    p.over(442., 277., 90., 26.)
}

pub(super) struct AudioControls {
    held: i32,
    grab: f64,
    origin: f64,
    changed: bool,
    feedback: String,
}

impl Default for AudioControls {
    fn default() -> Self {
        Self {
            held: -1,
            grab: 0.,
            origin: 0.,
            changed: false,
            feedback: String::new(),
        }
    }
}

impl AudioControls {
    pub fn finish(&mut self, game: &ComRc<IPal3MenuState>) {
        if self.changed {
            self.feedback = if game.save_audio_settings() {
                ""
            } else {
                "音量设置保存失败"
            }
            .into();
        }
        self.changed = false;
        self.held = -1;
    }

    pub fn paint(&mut self, c: &Canvas, game: &ComRc<IPal3MenuState>, p: Pointer, modal: bool) {
        if modal {
            self.finish(game);
        }
        for (name, x, y, w, h) in [
            ("MusicText", 684., 368., 55., 23.),
            ("MusicEffectText", 726., 105., 55., 23.),
            ("MusicBar", 698., 56., 18., 308.),
            ("MusicEffect", 744., 136., 18., 308.),
        ] {
            c.blit(&format!("{ROOT}{name}.tga"), x, y, w, h);
        }
        for i in 0..2 {
            let value = f64::from(if i == 0 {
                game.music_volume()
            } else {
                game.sound_volume()
            });
            let x = if i == 0 { 695. } else { 740. };
            let y = audio_thumb_y(value, i == 0);
            let over = p.over(x, y, 26., 30.);
            let track = p.over(x, if i == 0 { 56. } else { 136. }, 26., 308.);
            if !modal && p.press && (over || track) {
                self.held = i;
                self.grab = p.y;
                self.origin = if over {
                    value
                } else {
                    audio_volume_at(p.y - 15., i == 0)
                };
                self.changed = false;
                self.feedback.clear();
            }
            if self.held == i && !modal {
                let delta = (p.y - self.grab) / 273.;
                let next = (self.origin + if i == 0 { delta } else { -delta }).clamp(0., 1.);
                if next != value {
                    let accepted = if i == 0 {
                        game.set_music_volume(next as f32)
                    } else {
                        game.set_sound_volume(next as f32)
                    };
                    if accepted {
                        self.changed = true;
                    } else {
                        self.feedback = "音量设置不可用".into();
                    }
                }
                if p.release || !p.down {
                    self.finish(game);
                }
            }
            let current = f64::from(if i == 0 {
                game.music_volume()
            } else {
                game.sound_volume()
            });
            let art = if self.held == i {
                "2"
            } else if over && !modal {
                "1"
            } else {
                "0"
            };
            c.blit(
                &format!("ui/GameMainUI/Communal/Scroll/scrollbar{art}.tga"),
                x,
                audio_thumb_y(current, i == 0),
                26.,
                30.,
            );
        }
        if !self.feedback.is_empty() {
            c.system_text(610., 510., &self.feedback, true);
        }
    }
}

fn audio_thumb_y(volume: f64, music: bool) -> f64 {
    let value = volume.clamp(0., 1.);
    if music {
        61. + 273. * value
    } else {
        409. - 273. * value
    }
}

fn audio_volume_at(y: f64, music: bool) -> f64 {
    (if music {
        (y - 61.) / 273.
    } else {
        (409. - y) / 273.
    })
    .clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::comdef::IPal3SaveSlotsImpl;
    use radiance_scripting::{
        comdef::services::{ISprite, ISpriteImpl},
        services::ui_host_recording::{RecordingUiHost, UiCall},
    };

    struct Thumbnail;
    radiance_scripting::ComObject_Sprite!(super::Thumbnail);
    impl ISpriteImpl for Thumbnail {
        fn com_id(&self) -> i32 {
            -12345
        }
        fn width(&self) -> i32 {
            160
        }
        fn height(&self) -> i32 {
            120
        }
        fn u0(&self) -> f32 {
            0.
        }
        fn v0(&self) -> f32 {
            0.
        }
        fn u1(&self) -> f32 {
            1.
        }
        fn v1(&self) -> f32 {
            1.
        }
    }

    struct Slots;
    ComObject_Pal3SaveSlots!(super::Slots);

    impl IPal3SaveSlotsImpl for Slots {
        fn slot_count(&self) -> i32 {
            36
        }
        fn status(&self, slot: i32) -> i32 {
            match slot {
                1 | 36 => 1,
                2 => 2,
                _ => 0,
            }
        }
        fn scene(&self, _: i32) -> &str {
            "\u{74a7}\u{5c71}\u{5c71}\u{6d1e}\u{58f9}"
        }
        fn play_seconds(&self, _: i32) -> i32 {
            3661
        }
        fn money(&self, _: i32) -> i32 {
            42
        }
        fn member_role(&self, _: i32, _: i32) -> i32 {
            -1
        }
        fn role_level(&self, _: i32, _: i32) -> i32 {
            1
        }
        fn thumbnail(&self, slot: i32) -> Option<ComRc<ISprite>> {
            matches!(slot, 1 | 36).then(|| ComRc::from_object(Thumbnail))
        }
    }

    #[test]
    fn native_browser_pages_to_last_slot_blocks_bad_loads_and_confirms_overwrites() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let slots = ComRc::<IPal3SaveSlots>::from_object(Slots);
        let mut browser = Browser::default();
        browser.begin(slots.clone(), false);
        let click = |browser: &mut Browser, x, y| {
            assert_eq!(
                browser.paint(
                    &c,
                    false,
                    Pointer {
                        x,
                        y,
                        press: true,
                        release: false,
                        down: true
                    },
                    false
                ),
                0
            );
            browser.paint(
                &c,
                false,
                Pointer {
                    x,
                    y,
                    press: false,
                    release: true,
                    down: false,
                },
                false,
            )
        };
        assert_eq!(click(&mut browser, 100., 50.), 1);
        assert_eq!(click(&mut browser, 100., 140.), 0);
        assert_eq!(click(&mut browser, 100., 230.), 0);
        for _ in 0..7 {
            assert_eq!(click(&mut browser, 645., 515.), 0);
        }
        assert_eq!(browser.first, 31);
        assert_eq!(click(&mut browser, 100., 430.), 36);
        browser.begin(slots, true);
        assert_eq!(browser.first, 0);
        assert_eq!(click(&mut browser, 100., 140.), 0);
        assert_eq!(browser.confirmation, 2);
        assert_eq!(
            click(&mut browser, 100., 50.),
            0,
            "modal blocks background slots"
        );
        assert_eq!(click(&mut browser, 320., 290.), 2);
        assert_eq!(browser.confirmation, 0);
        assert_eq!(
            click(&mut browser, 100., 230.),
            3,
            "an empty save needs no overwrite prompt"
        );
        assert_eq!(click(&mut browser, 100., 50.), 0);
        assert_eq!(browser.confirmation, 1);
        assert_eq!(click(&mut browser, 480., 290.), 0);
        assert_eq!(browser.confirmation, 0);
    }

    #[test]
    fn save_browser_pages_to_slot_36_rejects_bad_loads_and_confirms_overwrites() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(1600, 600);
        let slots = ComRc::<IPal3SaveSlots>::from_object(Slots);
        let c = Canvas::fitted(&ui, None).unwrap();
        let browser = std::cell::RefCell::new(Browser::default());
        browser.borrow_mut().begin(slots.clone(), false);
        let frame = |standalone: bool, x, y, press, release, down| {
            recorder.calls.borrow_mut().clear();
            browser.borrow_mut().paint(
                &c,
                standalone,
                Pointer {
                    x,
                    y,
                    press,
                    release,
                    down,
                },
                false,
            )
        };
        let click = |standalone, x, y| {
            assert_eq!(frame(standalone, x, y, true, false, true), 0);
            frame(standalone, x, y, false, true, false)
        };
        frame(true, 0.0, 0.0, false, false, false);
        assert!(
            recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::TextAt { s, .. } if s == "\u{74a7}\u{5c71}\u{5c71}\u{6d1e}\u{58f9}")),
            "the shared browser must display localized slot metadata"
        );
        assert!(
            recorder
                .calls
                .borrow()
                .iter()
                .any(|c| matches!(c, UiCall::TextAt { s, .. } if s == "01:01:01"))
        );
        assert_eq!(click(true, 200.0, 82.0), 1);
        assert!(
            recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id: -12345, x0, y0, x1, y1, .. }
            if (*x0,*y0,*x1,*y1)==(970.,74.,1063.,143.))),
            "standalone previews use the original row's 93x69 rectangle and letterboxing"
        );
        assert_eq!(click(true, 200.0, 174.0), 0);
        assert_eq!(click(true, 200.0, 266.0), 0);
        frame(true, 200.0, 82.0, true, false, true);
        assert_eq!(frame(true, 40.0, 82.0, false, true, false), 0);
        for _ in 0..8 {
            assert_eq!(click(true, 710.0, 540.0), 0);
        }
        assert_eq!(click(true, 200.0, 450.0), 36);
        assert_eq!(click(true, 760.0, 560.0), -1);

        browser.borrow_mut().begin(slots, true);
        assert_eq!(click(false, 200.0, 60.0), 0);
        assert!(
            recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id: -12345, x0, y0, x1, y1, .. }
            if (*x0,*y0,*x1,*y1)==(902.,52.,995.,121.))),
            "in-game save previews must use the same row-relative geometry"
        );
        assert_eq!(browser.borrow().confirmation, 1);
        recorder.set_mouse_wheel(-1.0);
        assert_eq!(click(false, 487.0, 290.0), 0);
        recorder.set_mouse_wheel(0.0);
        assert_eq!(
            browser.borrow().first,
            0,
            "the modal consumes wheel input, including its closing frame"
        );
        assert_eq!(browser.borrow().confirmation, 0);
        assert_eq!(
            frame(false, 487.0, 290.0, false, true, false),
            0,
            "the confirmation release must not activate the save row underneath"
        );
        recorder.set_mouse_wheel(-1.0);
        frame(false, 200.0, 244.0, false, false, false);
        assert_eq!(
            browser.borrow().first,
            1,
            "normal scrolling resumes after the modal closes"
        );
        recorder.set_mouse_wheel(1.0);
        frame(false, 200.0, 244.0, false, false, false);
        recorder.set_mouse_wheel(0.0);
        click(false, 200.0, 60.0);
        assert_eq!(click(false, 321.0, 290.0), 1);
        assert_eq!(click(false, 200.0, 244.0), 3);
        click(false, 200.0, 152.0);
        assert_eq!(browser.borrow().confirmation, 2);
        click(false, 487.0, 290.0);
        click(false, 450.0, 20.0);
        assert_eq!(click(false, 200.0, 152.0), 0);
        assert_eq!(click(false, 200.0, 60.0), 1);
    }
}
